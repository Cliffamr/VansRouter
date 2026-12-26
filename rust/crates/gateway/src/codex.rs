//! ChatGPT accounts through the Codex backend: port of `executors/codex.js`.
//!
//! Node sends these requests as "codex_cli_rs", with that program's version and
//! the instructions it begins with. Here they go out under the name of this
//! program; only when the client is Codex itself, its own name is passed on.
//! Because nobody has tried this with a real account, Node serves Codex unless
//! `VANSROUTER_NODE_PROVIDERS` says otherwise (see `executor::is_native`).

use crate::executor::{pause, send, Ready, Request, Sending, Thrown, Upstream};
use crate::http::{self, Headers};
use crate::log;
use crate::media;
use crate::state::App;
use tokio_util::sync::CancellationToken;
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::{jsre, obj, tables};
use vr_engine::fallback::retry_for;
use vr_translate::session::resolve_session_identity;

const ALIAS: &str = "cx";
const INSTRUCTIONS: &str = "You are a helpful assistant.";
const AT_CAPACITY: &str = "Selected model is at capacity. Please try a different model.";
/// How much of an answer is read before it is passed on, to see an early error.
const PEEK: usize = 256 * 1024;
const HOSTED: [&str; 10] = [
    "image_generation", "web_search", "web_search_preview", "file_search", "computer", "computer_use_preview", "code_interpreter", "mcp", "local_shell", "tool_search",
];
const ALLOWED: [&str; 14] = [
    "model", "input", "instructions", "tools", "tool_choice", "stream", "store", "reasoning", "service_tier", "include", "prompt_cache_key", "client_metadata", "text", "parallel_tool_calls",
];

/// What this program calls itself there.
pub const NAME: &str = "vansrouter";
pub fn serves(provider: &str) -> bool {
    provider == "codex"
}

// ── request ─────────────────────────────────────────────────────────────────

/// Models that take tools and instructions as the first items of the input.
fn is_lite(model: &str) -> bool {
    let base = jsre!(r"\([^()]+\)\s*$").replace(model, "");
    tables::provider_models(ALIAS).iter().any(|m| m.g("id").s() == base && m.g("responsesLite") == &Value::Bool(true))
}
fn upstream_id(model: &str) -> String {
    tables::model_upstream_id(ALIAS, model, &NULL)
}
fn has_search(tools: &Value) -> bool {
    tools.arr().iter().any(|t| t.g("type") == "web_search")
}
fn message(role: &str, text: &str) -> Value {
    obj! { "type": "message", "role": role, "content": Value::from(vec![obj! { "type": "input_text", "text": text }]) }
}

/// `stripCodexUnsupportedPatterns(schema)`: the backend knows no `\p{…}`.
fn without_patterns(v: &mut Value) {
    match v {
        Value::Array(list) => list.iter_mut().for_each(without_patterns),
        Value::Object(o) => {
            o.retain(|k, v| k != "pattern" || !v.as_str().is_some_and(|p| jsre!(r"(^|[^\\])(\\\\)*\\[pP]\{").test(p)));
            for (k, v) in o.iter_mut() {
                match v {
                    Value::Object(of) if k == "properties" => of.values_mut().for_each(without_patterns),
                    v => without_patterns(v),
                }
            }
        }
        _ => {}
    }
}
/// A tool as the backend wants it, or `None`. Also gives the names that can be chosen.
fn tool(mut t: Value, names: &mut Vec<String>) -> Option<Value> {
    if !js::is_obj(&t) {
        return None;
    }
    let kind = t.g("type").s().to_owned();
    if kind == "namespace" {
        for own in t.gm("tools").and_then(|l| l.arr_mut()).into_iter().flatten() {
            let name = js::head(js::trim(own.g("name").s()), 128).into_owned();
            if !name.is_empty() {
                names.push(name);
            }
            if let Some(schema) = own.gm("parameters").filter(|p| js::is_obj(p)) {
                without_patterns(schema);
            }
        }
        return Some(t);
    }
    if kind != "function" {
        let hosted = HOSTED.contains(&kind.as_str()) && !t.g("function").t() && !t.g("name").is_string();
        return (kind == "custom" || hosted).then_some(t);
    }
    let inner = Some(t.g("function")).filter(|f| js::is_obj(f)).unwrap_or(&NULL);
    let text = |key: &str| t.g(key).as_str().or(inner.g(key).as_str()).unwrap_or_default();
    let name = js::trim(text("name"));
    if name.is_empty() {
        return None;
    }
    let schema = [t.g("parameters"), inner.g("parameters")].into_iter().find(|p| js::is_obj(p)).cloned();
    let mut schema = schema.unwrap_or_else(|| obj! { "type": "object", "properties": js::empty() });
    without_patterns(&mut schema);
    names.push(name.to_owned());
    let mut out = obj! { "type": "function", "name": js::head(name, 128).into_owned() };
    if !text("description").is_empty() {
        out.set("description", text("description"));
    }
    out.set("parameters", schema);
    if let Some(strict) = [t.g("strict"), inner.g("strict")].into_iter().find(|s| s.is_boolean()) {
        out.set("strict", strict.clone());
    }
    Some(out)
}
fn tools(body: &mut Value) {
    let Some(Value::Array(all)) = body.gm("tools").map(Value::take) else { return };
    let mut names = vec![];
    let all: Vec<Value> = all.into_iter().filter_map(|t| tool(t, &mut names)).collect();
    body.set("tools", all);
    let choice = body.g("tool_choice");
    let wanted = js::trim(choice.g("name").s());
    if js::is_obj(choice) && choice.g("type") == "function" && !names.iter().any(|n| n == wanted) {
        body.del("tool_choice");
    }
}
/// `normalizeReasoningEffort(model, value)`
fn effort(model: &str, wanted: &Value) -> Value {
    let levels = tables::thinking_levels("codex", model).unwrap_or_default();
    let Some(value) = wanted.as_str() else { return wanted.clone() };
    let given = if (value == "ultra" && jsre!(r"gpt-5\.6-(sol|terra)", "i").test(model)) || levels.contains(&value) {
        value
    } else if is_lite(model) && matches!(value, "none" | "minimal") {
        "low"
    } else if value == "ultra" && levels.contains(&"max") {
        "max"
    } else if matches!(value, "max" | "ultra") {
        "xhigh"
    } else {
        value
    };
    given.into()
}

/// `prefetchImages(body)`
async fn pictures(app: &App, body: &mut Value) {
    let parts = body.gm("input").and_then(|l| l.arr_mut()).into_iter().flatten().filter_map(|i| i.gm("content").and_then(|c| c.arr_mut())).flatten();
    let load = parts.filter(|p| p.g("type") == "image_url").map(|part| async move {
        let link = part.g("image_url");
        let url = link.as_str().unwrap_or(link.g("url").s()).to_owned();
        if url.is_empty() {
            return;
        }
        let detail = js::or(link.g("detail"), &"auto".into()).clone();
        let own = if url.starts_with("data:") { None } else { media::fetch_image(&app.http, &url).await };
        let url = own.map_or(url, |(mime, data)| format!("data:{mime};base64,{data}"));
        *part = obj! { "type": "input_image", "image_url": url, "detail": detail };
    });
    futures_util::future::join_all(load).await;
}
fn session(r: &Request<'_>, body: &Value) -> String {
    resolve_session_identity(r.credentials.g("rawHeaders"), body, r.credentials.g("connectionId").s(), r.credentials.g("providerSpecificData").g("workspaceId"), "codex").0
}

pub struct Prepared {
    pub url: String,
    pub headers: Headers,
    pub sending: Sending,
}
/// `transformRequest`, `buildUrl` and `buildHeaders`.
pub async fn prepare(app: &App, r: &Request<'_>) -> Prepared {
    let mut body = r.body.clone();
    pictures(app, &mut body).await;
    let compact = body.g("_compact").t();
    body.del("_compact");
    let session = session(r, &body);
    let lite = transform(r.model, &mut body, &session);
    let base = tables::provider(r.provider).g("baseUrl").s();
    Prepared { url: if compact { format!("{base}/compact") } else { base.to_owned() }, headers: headers(r, lite, &session), sending: Sending::of(body) }
}
/// Whether the model takes the short form.
fn transform(model: &str, body: &mut Value, session: &str) -> bool {
    let blank = || Value::from(vec![message("user", "...")]);
    match body.g("input") {
        Value::String(s) => {
            let text = if js::trim(s).is_empty() { "...".to_owned() } else { s.clone() };
            body.set("input", vec![message("user", &text)]);
        }
        Value::Array(a) if a.is_empty() => body.set("input", blank()),
        _ => {}
    }
    let asked = if body.g("model").t() { js::to_string(body.g("model")) } else { model.to_owned() };
    let sent = upstream_id(&asked);
    let knows_lite = is_lite(&sent);
    let mut had_prefix = false;
    let search_inside = body.g("input").arr().iter().any(|i| i.g("type") == "additional_tools" && has_search(i.g("tools")));
    if knows_lite && body.g("input").is_array() && (has_search(body.g("tools")) || search_inside) {
        // The search is not for the short form: its tools move to the usual place.
        let key = |t: &Value| format!("{}:{}", js::opt_to_string(t.opt("type")), js::or(t.g("name"), t.g("function").g("name")).s());
        let mut all = body.g("tools").arr().to_vec();
        for t in body.g("input").arr().iter().filter(|i| i.g("type") == "additional_tools").flat_map(|i| i.g("tools").arr()) {
            if !all.iter().any(|a| key(a) == key(t)) {
                all.push(t.clone());
            }
        }
        body.set("tools", all);
        had_prefix = body.g("input").arr().iter().any(|i| i.g("type") == "additional_tools");
        if let Some(input) = body.gm("input").and_then(|i| i.arr_mut()) {
            input.retain(|i| i.g("type") != "additional_tools");
        }
    }
    let lite = knows_lite && !has_search(body.g("tools"));
    if !body.g("input").t() || (body.g("input").is_array() && body.g("input").arr().is_empty()) {
        body.set("input", blank());
    }
    if let Some(input) = body.gm("input").and_then(|i| i.arr_mut()) {
        // The backend keeps nothing: what refers to earlier answers has to go.
        let stored = |s: &str| jsre!("^(rs|fc|resp|msg)_").test(s);
        input.retain(|i| !i.as_str().is_some_and(stored) && i.g("type") != "item_reference");
        for item in input.iter_mut().filter(|i| js::is_obj(i)) {
            if item.g("role") == "system" && (!item.g("type").t() || item.g("type") == "message") {
                item.set("role", "developer");
            }
            let kept = lite && item.g("role") == "developer" && item.g("id").s().starts_with("msg_");
            if item.g("id").as_str().is_some_and(stored) && !kept {
                item.del("id");
            }
        }
    }
    tools(body);
    body.set("stream", true);
    let has_instructions = !js::trim(body.g("instructions").s()).is_empty();
    if !lite && !had_prefix && !has_instructions {
        body.set("instructions", INSTRUCTIONS);
    }
    body.set("store", false);
    if !body.g("prompt_cache_key").t() && !session.is_empty() {
        body.set("prompt_cache_key", session);
    }
    body.set("model", sent.as_str());
    if lite {
        let mut input = match body.gm("input").map(Value::take) {
            Some(Value::Array(a)) => a,
            other => vec![other.unwrap_or_default()],
        };
        if !input.iter().any(|i| i.g("type") == "additional_tools") {
            let own = Some(body.g("tools")).filter(|t| t.is_array()).cloned().unwrap_or_else(|| Value::from(Vec::<Value>::new()));
            let begin = if has_instructions { body.g("instructions").s() } else { INSTRUCTIONS };
            input.splice(..0, [obj! { "type": "additional_tools", "role": "developer", "tools": own }, message("developer", begin)]);
        }
        body.set("input", input);
        body.set("instructions", "");
        body.set("tools", Value::Null);
        if !body.g("tool_choice").t() {
            body.set("tool_choice", "auto");
        }
        body.set("parallel_tool_calls", false);
    } else {
        body.del("parallel_tool_calls");
    }
    let mut own_effort = None;
    for level in ["none", "minimal", "low", "medium", "high", "xhigh"] {
        if sent.ends_with(&format!("-{level}")) {
            own_effort = Some(level);
            body.set("model", sent.replacen(&format!("-{level}"), "", 1));
            break;
        }
    }
    let name = body.g("model").s().to_owned();
    if body.g("reasoning").t() {
        let level = body.g("reasoning").g("effort");
        let level = if level.is_null() { None } else { Some(effort(&name, level)) };
        if let Some(reasoning) = body.gm("reasoning") {
            reasoning.set_opt("effort", level);
            if !lite && !reasoning.g("summary").t() {
                reasoning.set("summary", "auto");
            }
        }
    } else {
        let usual = Value::from(own_effort.unwrap_or(if lite { "medium" } else { "low" }));
        let level = effort(&name, js::or(body.g("reasoning_effort"), &usual));
        body.set("reasoning", if lite { obj! { "effort": level } } else { obj! { "effort": level, "summary": "auto" } });
    }
    if let Some(reasoning) = body.gm("reasoning").filter(|_| lite) {
        reasoning.set("context", "all_turns");
    }
    let level = body.g("reasoning").g("effort");
    if level.t() && level != "none" {
        body.set("include", vec![Value::from("reasoning.encrypted_content")]);
    }
    if body.g("service_tier") == "fast" {
        body.set("service_tier", "priority");
    }
    if body.g("service_tier").t() && body.g("service_tier") != "priority" {
        body.del("service_tier");
    }
    if let Some(o) = body.as_object_mut() {
        o.retain(|k, _| ALLOWED.contains(&k.as_str()));
    }
    lite
}
fn headers(r: &Request<'_>, lite: bool, session: &str) -> Headers {
    let (raw, own) = (r.credentials.g("rawHeaders"), r.credentials.g("providerSpecificData"));
    let mut h: Headers = vec![("Content-Type".into(), "application/json".into())];
    let is_codex = |name: &str| raw.g(name).s().to_lowercase().starts_with("codex");
    if is_codex("originator") || is_codex("user-agent") {
        for (name, from) in [("originator", "originator"), ("User-Agent", "user-agent"), ("version", "version")] {
            if let Some(value) = raw.g(from).nes() {
                http::set(&mut h, name, value);
            }
        }
    }
    if http::get(&h, "originator").is_none() {
        http::set(&mut h, "originator", NAME);
    }
    if let Some(token) = r.credentials.g("accessToken").nes().or(r.credentials.g("apiKey").nes()) {
        http::set(&mut h, "Authorization", format!("Bearer {token}"));
    }
    if r.stream {
        http::set(&mut h, "Accept", "text/event-stream");
    }
    // Says in which form the tools come.
    if lite {
        http::set(&mut h, "x-openai-internal-codex-responses-lite", "true");
    }
    http::set(&mut h, "session_id", if session.is_empty() { "default" } else { session });
    if let Some(id) = ["workspaceId", "chatgptAccountId", "accountId"].iter().map(|k| own.g(k)).find(|v| v.t()).and_then(|v| v.as_str()) {
        http::set(&mut h, "ChatGPT-Account-ID", id);
    }
    h
}

// ── answer ──────────────────────────────────────────────────────────────────

enum Early {
    /// Nothing wrong so far.
    Fine,
    /// The backend is busy.
    Busy(&'static str, String),
    /// The model is, for this account.
    Full(String),
}
/// `_peekSseTransientError(response)`
async fn peek(up: &mut Upstream) -> Early {
    const OUTPUT: [&str; 4] = [
        "event: response.output_text.delta", "event: response.function_call_arguments.delta", "\"type\":\"response.output_text.delta\"", "\"type\":\"response.function_call_arguments.delta\"",
    ];
    let (mut read, mut all, mut seen) = (vec![], Vec::<u8>::new(), 0);
    let early = loop {
        if all.len() >= PEEK {
            break Early::Fine;
        }
        let Ok(Some(chunk)) = up.chunk().await else { break Early::Fine };
        all.extend_from_slice(&chunk);
        read.push(chunk);
        // What was looked at before cannot hold more than the start of a word.
        let text = String::from_utf8_lossy(&all[seen..]).to_lowercase();
        seen = all.len().saturating_sub(64);
        let any = |of: &[&'static str]| of.iter().find(|p| text.contains(**p)).copied();
        if let Some(hit) = any(&["selected model is at capacity", "model_at_capacity"]) {
            break Early::Full(complaint(&String::from_utf8_lossy(&all), hit));
        }
        if let Some(hit) = any(&["server_is_overloaded", "service_unavailable_error"]) {
            break Early::Busy(hit, complaint(&String::from_utf8_lossy(&all), hit));
        }
        if any(&OUTPUT).is_some() {
            break Early::Fine;
        }
    };
    if matches!(early, Early::Fine) {
        read.into_iter().rev().for_each(|chunk| up.unread(chunk));
    }
    early
}
/// `extractSseErrorMessage(text, fallback)`
fn complaint(text: &str, fallback: &str) -> String {
    fn inside(v: &Value, depth: u8) -> Option<&str> {
        if depth > 6 {
            return None;
        }
        match v {
            Value::Array(a) => a.iter().find_map(|v| inside(v, depth + 1)),
            Value::Object(o) => {
                let own = [v.g("message"), v.g("error").g("message"), v.g("response").g("error").g("message")];
                let own = own.into_iter().filter_map(|m| m.as_str()).find(|m| !js::trim(m).is_empty());
                own.or_else(|| o.values().find_map(|v| inside(v, depth + 1)))
            }
            _ => None,
        }
    }
    if let Some(m) = jsre!(r"Selected model is at capacity\. Please try a different model\.", "i").exec(text) {
        return text[m.start..].chars().take(AT_CAPACITY.len()).collect();
    }
    let data = text.split('\n').filter_map(|l| l.strip_prefix("data:")).filter_map(|d| js::parse(js::trim(d)).ok());
    data.into_iter().find_map(|v| inside(&v, 0).map(str::to_owned)).unwrap_or_else(|| fallback.to_owned())
}

/// `execute(args)`: the backend reports trouble inside an answer that began well.
pub async fn execute(app: &App, r: &Request<'_>, ready: &Ready, cancel: &CancellationToken) -> Result<Upstream, Thrown> {
    let retry = retry_for(503, tables::provider(r.provider).g("retry"), 0);
    let mut tried = 0;
    loop {
        let mut up = send(&app.http, r, ready, cancel).await?;
        if !up.ok() {
            return Ok(up);
        }
        let early = tokio::select! {
            () = cancel.cancelled() => return Err(Thrown::Aborted),
            early = peek(&mut up) => early,
        };
        let (hit, why) = match early {
            Early::Fine => return Ok(up),
            Early::Full(why) => {
                log::warn("RETRY", format!("CODEX | SSE account fallback \"{why}\""));
                return Ok(up.replaced(503, &refusal(&why)));
            }
            Early::Busy(hit, why) => (hit, why),
        };
        if tried >= retry.attempts {
            log::warn("RETRY", format!("CODEX | SSE overloaded \"{hit}\" — retries exhausted ({tried}/{})", retry.attempts));
            return Ok(up.replaced(503, &refusal(&why)));
        }
        tried += 1;
        log::debug("RETRY", || format!("CODEX | SSE \"{hit}\" retry {tried}/{} after {}s", retry.attempts, js::num_to_string(retry.delay_ms as f64 / 1000.0)));
        drop(up);
        pause(retry.delay_ms as u64, cancel).await?;
    }
}
fn refusal(why: &str) -> Value {
    obj! { "error": obj! { "message": why, "type": "server_error", "code": "service_unavailable" } }
}

/// `parseError(response, text)`: what to say when the plan is used up, and when
/// it is filled again.
pub fn used_up(status: u16, text: &str) -> Option<(String, i64)> {
    let said = js::parse(text).ok().filter(|_| status == 429)?;
    let error = said.g("error");
    if error.g("type") != "usage_limit_reached" {
        return None;
    }
    let now = js::now_ms();
    let above_zero = |key: &str| error.g(key).num().filter(|n| *n > 0.0);
    let at = above_zero("resets_at").map(|s| (s * 1000.0) as i64).filter(|ms| *ms > now);
    let until = at.or_else(|| above_zero("resets_in_seconds").map(|s| now + (s * 1000.0) as i64))?;
    Some((if error.g("message").t() { js::to_string(error.g("message")) } else { text.to_owned() }, until))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_the_backend_said() {
        assert_eq!(complaint("event: error\ndata: {\"type\":\"error\",\"error\":{\"code\":\"server_is_overloaded\",\"message\":\"Sibuk\"}}\n\n", "x"), "Sibuk");
        assert_eq!(complaint("data: {\"m\":\"SELECTED model is at capacity. Please try a different model.\"}", "x"), "SELECTED model is at capacity. Please try a different model.");
        assert_eq!(complaint("data: [DONE]\n", "server_is_overloaded"), "server_is_overloaded");
    }
    #[test]
    fn knows_when_the_plan_is_filled_again() {
        let now = js::now_ms();
        let (why, until) = used_up(429, &format!("{{\"error\":{{\"type\":\"usage_limit_reached\",\"message\":\"Habis\",\"resets_at\":{}}}}}", now / 1000 + 60)).unwrap();
        assert!(why == "Habis" && (58_000..=60_000).contains(&(until - now)));
        assert!(used_up(429, "{\"error\":{\"type\":\"usage_limit_reached\",\"resets_at\":5}}").is_none());
        assert!(used_up(500, "{\"error\":{\"type\":\"usage_limit_reached\",\"resets_in_seconds\":5}}").is_none());
    }
}
