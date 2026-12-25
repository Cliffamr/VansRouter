//! Port of `open-sse/rtk/headroom.js`: hands the text of a request to an
//! external compression proxy and puts the shorter text back.
//!
//! The HTTP call belongs to the engine. `plan` says what to send, `apply`
//! writes the answer into the body.

use crate::responses::{openai_to_responses_request, responses_to_openai_request};
use vr_core::js::{self, *};
use vr_core::obj;

const TOOL_OUTPUT_MAX_DEPTH: usize = 8;

/// JSON pointer to a text inside the body.
type Path = String;

enum Kind {
    /// Plain-text tool results only.
    ToolOutput,
    /// Every text of the body, projected to chat messages. The name is used in
    /// error messages.
    Projection(&'static str),
    /// A Responses body translated to chat messages and back.
    Responses(Value),
    /// `body[key]` is sent and replaced as a whole.
    Whole(&'static str),
}
pub struct Plan {
    kind: Kind,
    pub messages: Value,
    targets: Vec<Option<Path>>,
}

/// Why nothing happened, and sizes before and after.
#[derive(Default)]
pub struct Diagnostics {
    pub reason: Option<String>,
    pub endpoint: Option<String>,
    pub before: Option<Value>,
    pub after: Option<Value>,
}
impl Diagnostics {
    pub fn fail(&mut self, reason: impl Into<String>) {
        if self.reason.as_deref().is_none_or(str::is_empty) {
            self.reason = Some(reason.into());
        }
    }
    pub fn to_json(&self) -> Value {
        obj! {
            "before": M(self.before.clone()), "endpoint": M(self.endpoint.clone().map(Value::from)),
            "after": M(self.after.clone()), "reason": M(self.reason.clone().map(Value::from)),
        }
    }
}

fn json_bytes(v: &Value) -> usize {
    js::to_utf8(&stringify(v)).len()
}
fn message_payload(body: &Value) -> Option<&Vec<Value>> {
    [body.g("messages"), body.g("input"), body.g("params").g("messages"), body.g("request").g("contents"), body.g("contents")]
        .into_iter()
        .find_map(|v| v.as_array())
}
/// `captureSizeSnapshot(body)`
pub fn size_snapshot(body: &Value) -> Value {
    let messages = message_payload(body);
    let is_tool = |m: &&Value| {
        matches!(m.g("role").s(), "tool" | "function")
            || length(m.g("tool_calls")) > 0
            || m.g("type").s() == "function_call_output"
            || m.g("parts").arr().iter().any(|p| p.g("functionResponse").t() || p.g("functionCall").t())
            || m.g("content").arr().iter().any(|p| matches!(p.g("type").s(), "tool_use" | "tool_result" | "tool-call" | "tool-result"))
    };
    let history: Vec<Value> = messages.into_iter().flatten().filter(is_tool).cloned().collect();
    let tools = or(or(body.g("tools"), body.g("params").g("tools")), body.g("request").g("tools"));
    json!({
        "bodyBytes": json_bytes(body),
        "messageBytes": messages.map_or(0, |m| json_bytes(&m.clone().into())),
        "toolSchemaBytes": if tools.t() { json_bytes(tools) } else { 2 },
        "toolHistoryBytes": json_bytes(&history.into()),
    })
}

fn unsafe_responses_input(body: &Value) -> bool {
    body.g("input").arr().iter().any(|i| i.is_object() && i.g("type").is_string() && i.g("type").s() != "message")
}

#[derive(Default)]
struct Collector {
    messages: Vec<Value>,
    targets: Vec<Option<Path>>,
}
impl Collector {
    fn add(&mut self, role: &Value, text: &Value, path: Path, extra: Value) {
        if text.is_string() {
            self.messages.push(spread(&json!({ "role": role, "content": text }), &extra));
            self.targets.push(Some(path));
        }
    }
    fn tool_calls(&mut self, calls: Vec<Value>) {
        self.messages.push(json!({ "role": "assistant", "content": "", "tool_calls": calls }));
        self.targets.push(None);
    }
    fn plan(self, kind: Kind) -> Plan {
        Plan { kind, messages: self.messages.into(), targets: self.targets }
    }
    fn visit_output(&mut self, v: &Value, path: Path, depth: usize) {
        if depth > TOOL_OUTPUT_MAX_DEPTH {
            return;
        }
        match v {
            Value::String(s) => {
                if !trim(s).is_empty() && !parse_ok(s).is_some() {
                    let id = format!("headroom-tool-{}", self.messages.len());
                    self.messages.push(json!({ "role": "tool", "tool_call_id": id, "content": s }));
                    self.targets.push(Some(path));
                }
            }
            Value::Array(a) => a.iter().enumerate().for_each(|(i, x)| self.visit_output(x, format!("{path}/{i}"), depth + 1)),
            Value::Object(_) => {
                if v.g("type").t() && !matches!(v.g("type").s(), "text" | "input_text") {
                    return;
                }
                for k in ["result", "output", "content", "text"] {
                    if let Some(x) = v.opt(k) {
                        self.visit_output(x, format!("{path}/{k}"), depth + 1);
                    }
                }
            }
            _ => {}
        }
    }
    /// Claude `content`: a string or a list of text blocks.
    fn claude_content(&mut self, role: &Value, v: &Value, path: Path, extra: Value) {
        if v.is_string() {
            return self.add(role, v, path, extra);
        }
        for (i, b) in v.arr().iter().enumerate().filter(|(_, b)| b.g("type").s() == "text") {
            self.add(role, b.g("text"), format!("{path}/{i}/text"), extra.clone());
        }
    }
}

fn tool_output(body: &Value, format: &str) -> Option<Plan> {
    let mut c = Collector::default();
    if format == "openai-responses" && unsafe_responses_input(body) {
        for (i, item) in body.g("input").arr().iter().enumerate().filter(|(_, x)| x.g("type").s() == "function_call_output") {
            c.visit_output(item.g("output"), format!("/input/{i}/output"), 0);
        }
    } else if matches!(format, "gemini" | "gemini-cli" | "antigravity" | "vertex") {
        let (base, contents) = if body.g("request").g("contents").t() { ("/request", body.g("request").g("contents")) } else { ("", body.g("contents")) };
        for (i, content) in contents.as_array()?.iter().enumerate() {
            for (j, part) in content.g("parts").arr().iter().enumerate().filter(|(_, p)| p.g("functionResponse").t()) {
                c.visit_output(part.g("functionResponse").g("response"), format!("{base}/contents/{i}/parts/{j}/functionResponse/response"), 0);
            }
        }
    } else {
        return None;
    }
    Some(c.plan(Kind::ToolOutput))
}
fn claude(body: &Value) -> Option<Plan> {
    let mut c = Collector::default();
    let messages = body.g("messages").as_array()?;
    c.claude_content(&"system".into(), body.g("system"), "/system".into(), json!({}));
    for (i, m) in messages.iter().enumerate() {
        let blocks = m.g("content").arr();
        let calls: Vec<Value> = blocks
            .iter()
            .filter(|b| b.g("type").s() == "tool_use")
            .map(|b| {
                let args = if b.g("input").t() { stringify(b.g("input")) } else { "{}".into() };
                obj! { "id": U(b.opt("id")), "type": "function", "function": obj! { "name": U(b.opt("name")), "arguments": args } }
            })
            .collect();
        if m.g("role").s() == "assistant" && !calls.is_empty() {
            c.tool_calls(calls);
        }
        c.claude_content(m.g("role"), m.g("content"), format!("/messages/{i}/content"), json!({}));
        for (j, b) in blocks.iter().enumerate().filter(|(_, b)| b.g("type").s() == "tool_result") {
            let extra = obj! { "tool_call_id": U(b.opt("tool_use_id")) };
            c.claude_content(&"tool".into(), b.g("content"), format!("/messages/{i}/content/{j}/content"), extra);
        }
    }
    c.targets.iter().any(Option::is_some).then(|| c.plan(Kind::Projection("Claude")))
}
fn commandcode(body: &Value) -> Option<Plan> {
    let params = body.g("params");
    let messages = params.g("messages").as_array()?;
    let mut c = Collector::default();
    c.add(&"system".into(), params.g("system"), "/params/system".into(), json!({}));
    for (i, m) in messages.iter().enumerate() {
        let parts = m.g("content").arr();
        let calls: Vec<Value> = parts
            .iter()
            .filter(|p| p.g("type").s() == "tool-call")
            .map(|p| {
                let args = if p.g("input").is_null() { "{}".into() } else { stringify(p.g("input")) };
                obj! { "id": U(p.opt("toolCallId")), "type": "function", "function": obj! { "name": U(p.opt("toolName")), "arguments": args } }
            })
            .collect();
        if m.g("role").s() == "assistant" && !calls.is_empty() {
            c.tool_calls(calls);
        }
        for (j, p) in parts.iter().enumerate() {
            let path = format!("/params/messages/{i}/content/{j}");
            if p.g("type").s() == "text" {
                c.add(m.g("role"), p.g("text"), format!("{path}/text"), json!({}));
            } else if p.g("type").s() == "tool-result" && p.g("output").g("type").s() == "text" {
                let extra = obj! { "tool_call_id": U(p.opt("toolCallId")), "name": U(p.opt("toolName")) };
                c.add(&"tool".into(), p.g("output").g("value"), format!("{path}/output/value"), extra);
            }
        }
    }
    (!c.messages.is_empty()).then(|| c.plan(Kind::Projection("CommandCode")))
}

/// Everything `compressWithHeadroom` does before the HTTP call. `None` means
/// there is nothing to send; the reason is in `diag`.
pub fn plan(body: &Value, format: &str, model: &str, diag: &mut Diagnostics) -> Option<Plan> {
    diag.before = Some(size_snapshot(body));
    if let Some(p) = tool_output(body, format) {
        if p.targets.is_empty() {
            diag.fail("no eligible plain-text tool output");
            return None;
        }
        return Some(p);
    }
    let reason = match format {
        "claude" => match claude(body) {
            Some(p) => return Some(p),
            None => "Claude request has no eligible text content".into(),
        },
        "openai-responses" => {
            let mut oai = responses_to_openai_request(body);
            if oai.g("messages").is_array() {
                let messages = oai.take_key("messages");
                let _ = model;
                return Some(Plan { kind: Kind::Responses(oai), messages, targets: vec![] });
            }
            "openai-responses request did not translate to messages[]".into()
        }
        "commandcode" => match commandcode(body) {
            Some(p) => return Some(p),
            None => "CommandCode request did not project to messages[]".into(),
        },
        _ => {
            if let Some(key) = ["messages", "input"].into_iter().find(|k| body.g(k).is_array()) {
                return Some(Plan { kind: Kind::Whole(key), messages: body.g(key).clone(), targets: vec![] });
            }
            format!("unsupported {} request shape", if format.is_empty() { "unknown" } else { format })
        }
    };
    diag.fail(reason);
    None
}
/// Request body for `POST <url>/v1/compress`.
pub fn payload(p: &Plan, model: &Value, compress_user_messages: bool) -> Value {
    let mut out = json!({ "messages": p.messages, "model": model });
    if compress_user_messages {
        out.set("config", json!({ "compress_user_messages": true }));
    }
    out
}

fn message_text(m: &Value) -> Option<String> {
    match m.g("content") {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => {
            let parts: Vec<&str> = a.iter().filter_map(|p| p.as_str().or(p.g("text").as_str())).collect();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        _ => None,
    }
}
fn put(body: &mut Value, updates: Vec<(&Path, String)>) {
    for (path, text) in updates {
        if let Some(t) = body.pointer_mut(path) {
            *t = text.into();
        }
    }
}
/// Everything after the HTTP call. Returns false when the answer was unusable
/// and the body is unchanged.
pub fn apply(p: &Plan, body: &mut Value, data: &Value, model: &str, diag: &mut Diagnostics) -> bool {
    let Some(answer) = data.g("messages").as_array() else {
        diag.fail("proxy response missing messages[]");
        return false;
    };
    let sent = p.messages.arr();
    let mut updates = vec![];
    match &p.kind {
        Kind::ToolOutput => {
            if answer.len() != sent.len() {
                diag.fail("proxy response did not match tool-output count");
                return false;
            }
            for ((got, want), path) in answer.iter().zip(sent).zip(&p.targets) {
                if got.g("role").s() != "tool" || got.g("tool_call_id") != want.g("tool_call_id") || !got.g("content").is_string() {
                    diag.fail("proxy response did not preserve tool-output IDs, order, roles or text");
                    return false;
                }
                let text = got.g("content").s();
                if !trim(text).is_empty() && len(text) < len(want.g("content").s()) {
                    updates.push((path.as_ref().unwrap(), text.to_string()));
                }
            }
            put(body, updates);
        }
        Kind::Projection(label) => {
            if answer.len() != sent.len() {
                diag.fail(format!("proxy response did not match {label} message count"));
                return false;
            }
            for ((got, want), path) in answer.iter().zip(sent).zip(&p.targets) {
                if !got.t() || got.opt("role") != want.opt("role") || got.opt("tool_call_id") != want.opt("tool_call_id") {
                    diag.fail(format!("proxy response did not preserve {label} message order"));
                    return false;
                }
                let Some(path) = path else { continue };
                match message_text(got).filter(|t| !trim(t).is_empty()) {
                    Some(t) => updates.push((path, t)),
                    None => {
                        diag.fail(format!("proxy response missing {label} text content"));
                        return false;
                    }
                }
            }
            put(body, updates);
        }
        Kind::Responses(oai) => {
            let mut oai = oai.clone();
            oai.del("input");
            oai.set("messages", answer.clone());
            let out = openai_to_responses_request(model, &oai);
            if out.g("input").is_array() {
                body.set("input", out.g("input").clone());
            }
        }
        Kind::Whole(key) => body.set(key, answer.clone()),
    }
    diag.after = Some(size_snapshot(body));
    true
}

/// `buildCompressEndpoint(url)`
pub fn endpoint(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(mut u) => {
            let path = u.path().strip_suffix('/').unwrap_or(u.path()).to_string();
            u.set_path(&format!("{path}/v1/compress"));
            u.set_fragment(None);
            u.to_string()
        }
        Err(_) => {
            let raw = url.split('#').next().unwrap_or("");
            let mut parts = raw.split('?');
            let (base, query) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            let out = format!("{}/v1/compress", base.strip_suffix('/').unwrap_or(base));
            if query.is_empty() { out } else { format!("{out}?{query}") }
        }
    }
}
/// `maskEndpoint(endpoint)`: safe to log.
pub fn mask_endpoint(endpoint: &str) -> String {
    match url::Url::parse(endpoint) {
        Ok(mut u) => {
            _ = u.set_username("");
            _ = u.set_password(None);
            u.set_query(None);
            u.set_fragment(None);
            u.to_string()
        }
        Err(_) => {
            let s = vr_core::jsre!(r"\/\/[^/@\s]+@").replace(endpoint, "//").into_owned();
            s.split(['?', '#']).next().unwrap_or("").to_string()
        }
    }
}
/// `scrubSensitiveUrlText(text)`
pub fn scrub_urls(text: &str) -> String {
    let s = vr_core::jsre!(r"\/\/[^/@\s]+@", "g").replace_all(text, "//").into_owned();
    vr_core::jsre!(r"(https?:\/\/[^\s?#]+)[?#][^\s)]*", "g").replace_all(&s, "$1").into_owned()
}

fn pct(part: f64, whole: f64, zero: &str) -> String {
    if whole > 0.0 { to_fixed(part / whole * 100.0, 1) } else { zero.into() }
}
/// `formatHeadroomLog(stats)`
pub fn format_log(stats: &Value) -> Option<String> {
    if !stats.t() {
        return None;
    }
    let n = |k: &str| if stats.g(k).t() { to_string(stats.g(k)) } else { "0".into() };
    let after = if stats.g("tokens_after").t() { format!(" after={}", n("tokens_after")) } else { String::new() };
    let pct = pct(to_number(or(stats.g("tokens_saved"), &json!(0))), to_number(or(stats.g("tokens_before"), &json!(0))), "0");
    Some(trim(&format!("reported token delta={} before={}{after} ({pct}%)", n("tokens_saved"), n("tokens_before"))).to_string())
}
/// `formatHeadroomSizeLog(diagnostics)`
pub fn format_size_log(before: Option<&Value>, after: Option<&Value>) -> String {
    let (Some(b), Some(a)) = (before.filter(|v| v.t()), after.filter(|v| v.t())) else { return String::new() };
    let n = |v: &Value, k: &str| v.opt(k).map_or("undefined".into(), to_string);
    let z = |v: &Value, k: &str| if v.g(k).t() { to_string(v.g(k)) } else { "0".into() };
    let effective = pct(to_number(b.g("bodyBytes")) - to_number(a.g("bodyBytes")), to_number(b.g("bodyBytes")), "0.0");
    format!(
        "body={}B→{}B messages={}B→{}B tools={}B→{}B toolHistory={}B→{}B effective={effective}%",
        n(b, "bodyBytes"), n(a, "bodyBytes"), n(b, "messageBytes"), n(a, "messageBytes"),
        z(b, "toolSchemaBytes"), z(a, "toolSchemaBytes"), z(b, "toolHistoryBytes"), z(a, "toolHistoryBytes"),
    )
}
/// `isHeadroomPhantomSavings`: the proxy claims savings the body does not show.
pub fn is_phantom_savings(stats: &Value, before: Option<&Value>, after: Option<&Value>, min_shrink: f64) -> bool {
    let saved = stats.g("tokens_saved");
    if !saved.t() || to_number(saved) <= 0.0 {
        return false;
    }
    ["bodyBytes", "messageBytes"].iter().all(|k| {
        let (b, a) = (before.map_or(0.0, |v| to_number(v.g(k))), after.map_or(0.0, |v| to_number(v.g(k))));
        b > 0.0 && a > 0.0 && a >= b * (1.0 - min_shrink)
    })
}
