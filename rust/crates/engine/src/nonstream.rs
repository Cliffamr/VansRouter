//! Port of `chatCore/nonStreamingHandler.js`, `chatCore/sseToJsonHandler.js`,
//! `transformer/streamToJsonConverter.js` and `utils/bypassHandler.js`:
//! complete JSON answers.

use crate::{error, guard, usage};
use vr_core::js::{self, *};
use vr_core::tables::detect_format;
use vr_core::{jsre, obj};
use vr_translate::concerns::{fuzzy_match_tool_name, openai_completion_to_claude_message, restore_claude_tool_names, restore_tool_names};
use vr_translate::ollama::ollama_body_to_openai;
use vr_translate::{init_state, sse, translate_response};

fn first_of(items: &[&Value], default: impl Into<Value>) -> Value {
    items.iter().find(|v| v.t()).map_or_else(|| default.into(), |v| (*v).clone())
}
fn num0(v: &Value) -> f64 {
    if v.t() { to_number(v) } else { 0.0 }
}
fn assistant(text: String, thinking: String, calls: Vec<Value>) -> Value {
    let mut m = json!({ "role": "assistant" });
    if !text.is_empty() {
        m.set("content", text);
    }
    if !thinking.is_empty() {
        m.set("reasoning_content", thinking);
    }
    if !calls.is_empty() {
        m.set("tool_calls", calls);
    } else if !m.has("content") {
        m.set("content", "");
    }
    m
}
fn text_add(to: &mut String, v: &Value) {
    to.push_str(&if v.is_string() { v.s().to_string() } else { to_string(v) });
}

fn gemini_to_openai(body: &Value) -> Option<Value> {
    let response = or(body.g("response"), body);
    let candidate = response.g("candidates").at(0);
    if !candidate.t() {
        return None;
    }
    let (mut text, mut thinking, mut calls) = (String::new(), String::new(), vec![]);
    for part in candidate.g("content").g("parts").arr() {
        if part.g("thought") == &Value::Bool(true) && part.g("text").t() {
            text_add(&mut thinking, part.g("text"));
        } else if part.has("text") {
            text_add(&mut text, part.g("text"));
        }
        let f = part.g("functionCall");
        if f.t() {
            let name = opt_to_string(f.opt("name"));
            let args = if f.g("args").t() { stringify(f.g("args")) } else { "{}".into() };
            calls.push(json!({
                "id": format!("call_{name}_{}_{}", now_ms(), calls.len()), "type": "function",
                "function": obj! { "name": U(f.opt("name")), "arguments": args },
            }));
        }
        let inline = or(part.g("inlineData"), part.g("inline_data"));
        if inline.g("data").t() {
            let mime = first_of(&[inline.g("mimeType"), inline.g("mime_type")], "image/png");
            text.push_str(&format!("\n![image](data:{};base64,{})\n", to_string(&mime), to_string(inline.g("data"))));
        }
    }
    let mut finish = first_of(&[candidate.g("finishReason")], "stop").s().to_lowercase();
    if finish == "stop" && !calls.is_empty() {
        finish = "tool_calls".into();
    }
    let created = if response.g("createTime").t() { date_value(response.g("createTime")) } else { Some(now_ms()) };
    let mut out = json!({
        "id": format!("chatcmpl-{}", to_string(&first_of(&[response.g("responseId")], now_ms()))), "object": "chat.completion",
        "created": created.map(|t| t.div_euclid(1000)), "model": first_of(&[response.g("modelVersion")], "gemini"),
        "choices": [{ "index": 0, "message": assistant(text, thinking, calls), "finish_reason": finish }],
    });
    let u = or(response.g("usageMetadata"), body.g("usageMetadata"));
    if u.t() {
        let thoughts = u.g("thoughtsTokenCount");
        out.set("usage", obj! {
            "prompt_tokens": n(num0(u.g("promptTokenCount")) + num0(thoughts)), "completion_tokens": first_of(&[u.g("candidatesTokenCount")], 0),
            "total_tokens": first_of(&[u.g("totalTokenCount")], 0),
            "completion_tokens_details": M((num0(thoughts) > 0.0).then(|| json!({ "reasoning_tokens": thoughts }))),
        });
    }
    Some(out)
}
fn claude_to_openai(body: &Value) -> Option<Value> {
    if body.g("choices").t() || (body.g("content").t() && !body.g("content").is_array()) {
        return None;
    }
    let (mut text, mut thinking, mut calls) = (String::new(), String::new(), vec![]);
    for block in body.g("content").arr() {
        match block.g("type").s() {
            "text" => {
                let raw = jsre!(r"^\s*```\s*json\s*\n?", "i").replace(block.g("text").s(), "").into_owned();
                text.push_str(&jsre!(r"\n?\s*```\s*$", "i").replace(&raw, ""));
            }
            "thinking" if block.g("thinking").t() => text_add(&mut thinking, block.g("thinking")),
            "tool_use" => {
                let input = if block.g("input").t() { stringify(block.g("input")) } else { "{}".into() };
                calls.push(obj! { "id": U(block.opt("id")), "type": "function", "function": obj! { "name": U(block.opt("name")), "arguments": input } });
            }
            _ => {}
        }
    }
    let finish = match first_of(&[body.g("stop_reason")], "stop") {
        Value::String(s) if s == "end_turn" => "stop".into(),
        Value::String(s) if s == "tool_use" => "tool_calls".into(),
        v => v,
    };
    let mut out = json!({
        "id": format!("chatcmpl-{}", to_string(&first_of(&[body.g("id")], now_ms()))), "object": "chat.completion", "created": now_s(),
        "model": first_of(&[body.g("model")], "claude"), "choices": [{ "index": 0, "message": assistant(text, thinking, calls), "finish_reason": finish }],
    });
    let u = body.g("usage");
    if u.t() {
        let input = first_of(&[u.g("prompt_tokens"), u.g("input_tokens")], 0);
        let output = first_of(&[u.g("completion_tokens"), u.g("output_tokens")], 0);
        let total = first_of(&[u.g("total_tokens")], n(to_number(&input) + to_number(&output)));
        out.set("usage", obj! {
            "prompt_tokens": input, "completion_tokens": output, "total_tokens": total,
            "completion_tokens_details": M(Some(u.g("completion_tokens_details").clone()).filter(|v| v.t())),
        });
    }
    Some(out)
}
/// `translateNonStreamingResponse(body, providerFormat, clientFormat, model)`;
/// `None` when the answer is handed on as it is.
pub fn translate(body: &Value, from: &str, to: &str, model: &Value) -> Option<Value> {
    if from == to {
        return None;
    }
    let openai = match from {
        "gemini" | "antigravity" | "gemini-cli" | "vertex" => gemini_to_openai(body),
        "claude" => claude_to_openai(body),
        "ollama" => Some(ollama_body_to_openai(body)),
        _ => None,
    };
    if to != "claude" {
        return openai;
    }
    let from = openai.as_ref().unwrap_or(body);
    if !from.g("choices").at(0).t() {
        return openai; // nothing to convert
    }
    Some(openai_completion_to_claude_message(from, or(model, from.g("model"))))
}

// ── event streams read as one answer ────────────────────────────────────────

const CONVERT_FAILED: &str = "Failed to convert streaming response to JSON";

/// `parseSSEToOpenAIResponse(raw, model, tools)`: `None` when there is no
/// event, `Err` with the provider's error object.
pub fn parse_sse(raw: &str, model: &str, tools: &[String]) -> Option<Result<Value, Value>> {
    let (mut chunks, mut failure) = (vec![], None);
    for line in raw.split('\n') {
        let Some(data) = trim(line).strip_prefix("data:").map(trim).filter(|d| !d.is_empty() && *d != "[DONE]") else { continue };
        if let Some(c) = parse_ok(data) {
            if c.g("error").t() {
                failure = Some(c.g("error").clone());
            } else {
                chunks.push(c);
            }
        }
    }
    if let Some(e) = failure {
        return Some(Err(e));
    }
    if chunks.iter().any(Value::is_null) {
        return Some(Err(json!({ "message": CONVERT_FAILED }))); // the JS version throws here
    }
    let first = chunks.first()?;
    let (mut text, mut thinking) = (String::new(), String::new());
    let mut calls: Vec<(Value, Value)> = vec![];
    let mut finish: Value = "stop".into();
    let mut usage_out = Value::Null;
    for chunk in &chunks {
        let choice = chunk.g("choices").at(0);
        let delta = choice.g("delta");
        text.push_str(delta.g("content").s());
        thinking.push_str(delta.g("reasoning_content").s());
        if choice.g("finish_reason").t() {
            finish = choice.g("finish_reason").clone();
        }
        if chunk.g("usage").objlike() {
            usage_out = chunk.g("usage").clone();
        }
        let resp = chunk.g("response");
        if !choice.t() && resp.t() {
            let candidate = resp.g("candidates").at(0);
            for part in candidate.g("content").g("parts").arr().iter().filter(|p| p.g("text").t()) {
                text_add(&mut text, part.g("text"));
                if part.g("thought").t() {
                    text_add(&mut thinking, part.g("text"));
                }
            }
            if let Some(f) = candidate.g("finishReason").nes() {
                finish = f.to_lowercase().into();
            }
            let u = or(resp.g("usageMetadata"), chunk.g("usageMetadata"));
            if u.t() && !usage_out.t() {
                let (p, c) = (first_of(&[u.g("promptTokenCount")], 0), first_of(&[u.g("candidatesTokenCount")], 0));
                let total = first_of(&[u.g("totalTokenCount")], n(to_number(&p) + to_number(&c)));
                usage_out = json!({
                    "prompt_tokens": p, "completion_tokens": c, "total_tokens": total,
                    "completion_tokens_details": { "reasoning_tokens": first_of(&[u.g("thoughtsTokenCount")], 0) },
                });
            }
        }
        for tc in delta.g("tool_calls").arr() {
            let index = nullish(tc.g("index"), &json!(0)).clone();
            let at = calls.iter().position(|(i, _)| *i == index).unwrap_or_else(|| {
                calls.push((index, json!({ "id": "", "type": "function", "function": { "name": "", "arguments": "" } })));
                calls.len() - 1
            });
            let call = &mut calls[at].1;
            if tc.g("id").t() {
                call.set("id", tc.g("id").clone());
            }
            for k in ["name", "arguments"] {
                let add = tc.g("function").g(k);
                if add.t() {
                    let f = call.gm("function").unwrap();
                    let joined = format!("{}{}", f.g(k).s(), to_string(add));
                    f.set(k, joined);
                }
            }
        }
    }
    let mut message = json!({ "role": "assistant", "content": if !text.is_empty() { text.into() } else if calls.is_empty() { "".into() } else { Value::Null } });
    if !thinking.is_empty() {
        message.set("reasoning_content", thinking);
    }
    if !calls.is_empty() {
        calls.sort_by(|a, b| to_number(&a.0).partial_cmp(&to_number(&b.0)).unwrap_or(std::cmp::Ordering::Equal));
        for (_, tc) in calls.iter_mut().filter(|_| !tools.is_empty()) {
            if let Some(name) = tc.g("function").g("name").nes().map(|n| fuzzy_match_tool_name(n, tools)) {
                tc.gm("function").unwrap().set("name", name);
            }
        }
        message.set("tool_calls", calls.into_iter().map(|(_, tc)| tc).collect::<Vec<_>>());
    }
    let mut out = json!({
        "id": first_of(&[first.g("id")], format!("chatcmpl-{}", now_ms())), "object": "chat.completion", "created": first_of(&[first.g("created")], now_s()),
        "model": first_of(&[first.g("model"), &model.into()], "unknown"), "choices": [{ "index": 0, "message": message, "finish_reason": finish }],
    });
    if usage_out.t() {
        out.set("usage", usage_out);
    }
    Some(Ok(out))
}
/// `convertResponsesStreamToJson(stream)` on the complete text.
pub fn responses_stream_to_json(raw: &str) -> Value {
    let (mut id, mut created, mut status) = (Value::Null, json!(now_s()), "in_progress");
    let mut items: Vec<(f64, Value)> = vec![];
    let mut out_usage = json!({ "input_tokens": 0, "output_tokens": 0, "total_tokens": 0 });
    for msg in raw.split("\n\n").filter(|m| !trim(m).is_empty()) {
        let field = |re: &'static vr_core::re::JsRegex| re.exec(msg).map(|m| trim(m.get(msg, 1)).to_string());
        let (Some(event), Some(data)) = (field(jsre!(r"^event:\s*(.+)$", "m")), field(jsre!(r"^data:\s*(.+)$", "m"))) else { continue };
        let Some(p) = parse_ok(&data).filter(|_| data != "[DONE]") else { continue };
        let r = p.g("response");
        match event.as_str() {
            "response.created" => {
                id = or(r.g("id"), &id).clone();
                created = or(r.g("created_at"), &created).clone();
            }
            "response.output_item.done" => {
                let at = p.g("output_index").num().unwrap_or(0.0);
                match items.iter_mut().find(|(i, _)| *i == at) {
                    Some(e) => e.1 = p.g("item").clone(),
                    None => items.push((at, p.g("item").clone())),
                }
            }
            "response.completed" | "response.done" => {
                status = "completed";
                let u = r.g("usage");
                if u.t() {
                    let pick = |a: &str, b: &str| nullish(nullish(u.g(a), u.g(b)), &json!(0)).clone();
                    let (i, o) = (pick("input_tokens", "prompt_tokens"), pick("output_tokens", "completion_tokens"));
                    let total = if u.g("total_tokens").is_null() { n(to_number(&i) + to_number(&o)) } else { u.g("total_tokens").clone() };
                    out_usage.set("input_tokens", i);
                    out_usage.set("output_tokens", o);
                    out_usage.set("total_tokens", total);
                    for k in ["input_tokens_details", "output_tokens_details"] {
                        if u.g(k).t() {
                            out_usage.set(k, u.g(k).clone());
                        }
                    }
                }
            }
            "response.failed" => status = "failed",
            _ => {}
        }
    }
    let last = items.iter().map(|(i, _)| *i).fold(-1.0, f64::max);
    let output: Vec<Value> = (0..=last as i64)
        .map(|i| {
            let item = items.iter().find(|(k, _)| *k == i as f64).map(|(_, v)| v.clone()).filter(|v| v.t());
            item.unwrap_or_else(|| json!({ "type": "message", "content": [], "role": "assistant" }))
        })
        .collect();
    json!({
        "id": if id.t() { id } else { format!("resp_{}_{}", now_ms(), random_base36(6)).into() }, "object": "response", "created_at": created,
        "status": status, "output": output, "usage": out_usage,
    })
}
/// `responsesUsageToOpenAI(usage)`
pub fn responses_usage_to_openai(u: &Value) -> Value {
    let pick = |a: &str, b: &str| nullish(nullish(u.g(a), u.g(b)), &json!(0)).clone();
    let (p, c) = (pick("input_tokens", "prompt_tokens"), pick("output_tokens", "completion_tokens"));
    let total = if u.g("total_tokens").is_null() { n(to_number(&p) + to_number(&c)) } else { u.g("total_tokens").clone() };
    json!({ "prompt_tokens": p, "completion_tokens": c, "total_tokens": total })
}

// ── finishing an answer ─────────────────────────────────────────────────────

/// A complete answer with what the logs need.
#[derive(Debug, Clone)]
pub struct Reply {
    pub json: Value,
    pub usage: Value,
    /// `response` of the request detail: content, thinking, finish_reason.
    pub summary: Value,
    /// Provider answer for the request detail; `Null` where JS stores none.
    pub provider_response: Value,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub status: u16,
    pub message: String,
}
impl Failure {
    fn bad_gateway(message: impl Into<String>) -> Self {
        Failure { status: 502, message: message.into() }
    }
    fn upstream(e: &Value) -> Self {
        let s = opt_to_number(e.opt("status"));
        let msg = or(e.g("message"), &NULL);
        Failure {
            status: if s.fract() == 0.0 && (400.0..=599.0).contains(&s) { s as u16 } else { 502 },
            message: if msg.t() { to_string(msg) } else { "Upstream SSE stream failed".into() },
        }
    }
}
pub struct Context<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    /// What the client speaks / what the provider speaks.
    pub source: &'a str,
    pub target: &'a str,
    /// Client request.
    pub body: &'a Value,
    pub tool_names: &'a Value,
    pub tools: &'a [String],
    /// Model name the client asked for, when the answer must carry it.
    pub client_model: Option<&'a str>,
}
fn requested_reasoning(b: &Value) -> bool {
    b.g("reasoning_effort").t()
        || b.g("thinking").g("type").t()
        || b.g("reasoning").t()
        || b.g("config").g("thinking").g("thinkingBudget").t()
        || b.g("reasoning_config").t()
}
/// `handleNonStreamingResponse`: from the provider's reply text to the JSON
/// for the client.
pub fn finish(c: &Context, content_type: &str, text: &str) -> Result<Reply, Failure> {
    let raw = if content_type.contains("text/event-stream") {
        match parse_sse(text, c.model, c.tools) {
            None => return Err(Failure::bad_gateway("Invalid SSE response for non-streaming request")),
            Some(Err(e)) => return Err(Failure::upstream(&e)),
            Some(Ok(v)) => v,
        }
    } else {
        parse(text).map_err(|_| Failure::bad_gateway(format!("Invalid JSON response from {}", c.provider)))?
    };
    let raw = error::unwrap_envelope(raw, c.provider).map_err(|(m, _)| Failure::bad_gateway(m))?;
    let raw = restore_claude_tool_names(raw, c.tool_names);
    let used = usage::extract_from_response(&raw);
    let (mut out, provider_response) = match translate(&raw, c.target, c.source, &c.model.into()) {
        Some(v) => (v, Some(raw)),
        None => (raw, None), // one object in the JS version: the log shows the repaired answer
    };
    if c.source == "claude" && c.target != "claude" {
        out = restore_claude_tool_names(out, c.tool_names);
    } else {
        tidy(c, &mut out);
    }
    let msg = out.g("choices").at(0).g("message");
    let block = |kind: &str| out.g("content").arr().iter().find(|b| b.g("type").s() == kind).map_or(&NULL, |b| b.g(if kind == "text" { "text" } else { "thinking" }));
    let summary = json!({
        "content": first_of(&[msg.g("content"), block("text")], ""), "thinking": first_of(&[msg.g("reasoning_content"), block("thinking")], Value::Null),
        "finish_reason": first_of(&[out.g("choices").at(0).g("finish_reason"), out.g("stop_reason")], "unknown"),
    });
    if let Some(m) = c.client_model.filter(|m| !m.is_empty() && out.is_object()) {
        out.set("model", m);
    }
    let provider_response = provider_response.unwrap_or_else(|| out.clone());
    restore_tool_names(&mut out, c.tool_names);
    Ok(Reply { json: out, usage: used, summary, provider_response })
}
/// Repairs on answers that keep the OpenAI (or the client's own) shape.
fn tidy(c: &Context, out: &mut Value) {
    if !out.is_object() {
        return;
    }
    if jsre!(r"kimi-k2\.", "i").test(c.model) {
        for choice in items_mut(out, "choices").iter_mut().filter(|ch| ch.g("message").g("role").s() == "assistant") {
            if let Some(m) = guard::normalize_kimi(choice.g("message")) {
                choice.set("message", m);
            }
        }
    }
    if let Some(choice) = items_mut(out, "choices").first_mut() {
        if !choice.g("message").g("tool_calls").arr().is_empty() && choice.g("finish_reason").s() != "tool_calls" {
            choice.set("finish_reason", "tool_calls");
        }
    }
    if !out.g("object").t() {
        out.set("object", "chat.completion");
    }
    if !out.g("created").t() {
        out.set("created", now_s());
    }
    out.del("prompt_filter_results");
    for choice in items_mut(out, "choices") {
        choice.del("content_filter_results");
    }
    if out.g("usage").t() {
        out.set("usage", usage::filter_for_format(&usage::add_buffer(out.g("usage")), c.source));
    }
    if out.g("choices").t() && !requested_reasoning(c.body) {
        for msg in items_mut(out, "choices").iter_mut().filter_map(|ch| ch.gm("message")).filter(|m| m.g("content").t()) {
            if msg.g("reasoning_content").t() {
                msg.del("reasoning_content");
            }
            if let Some(extra) = msg.gm("provider_specific_fields") {
                for k in ["reasoning_content", "reasoning"] {
                    if extra.g(k).t() {
                        extra.del(k);
                    }
                }
            }
        }
    }
}
fn message_text(item: &Value) -> &str {
    let parts = item.g("content").arr();
    let own = parts.iter().find(|c| c.g("type").s() == "output_text").and_then(|c| c.g("text").as_str());
    own.or_else(|| parts.iter().find_map(|c| c.g("text").as_str())).unwrap_or("")
}
/// `handleForcedSSEToJson`: the client wants JSON but the provider streamed.
/// `None` when the reply is not a stream.
pub fn from_forced_stream(c: &Context, content_type: &str, text: &str) -> Option<Result<Reply, Failure>> {
    let responses_provider = vr_core::tables::provider(c.provider).g("format").s() == "openai-responses";
    if !(content_type.contains("text/event-stream") || (content_type.is_empty() && responses_provider)) {
        return None;
    }
    if responses_provider || c.source == "openai-responses" {
        return Some(Ok(from_responses(c, responses_stream_to_json(text))));
    }
    let mut parsed = match parse_sse(text, c.model, c.tools) {
        None => return Some(Err(Failure::bad_gateway("Invalid SSE response for non-streaming request"))),
        Some(Err(e)) => return Some(Err(Failure::upstream(&e))),
        Some(Ok(v)) => v,
    };
    let used = if parsed.g("usage").t() { parsed.g("usage").clone() } else { json!({}) };
    let (choice, msg) = (parsed.g("choices").at(0), parsed.g("choices").at(0).g("message"));
    let summary = json!({
        "content": first_of(&[msg.g("content")], Value::Null), "thinking": first_of(&[msg.g("reasoning_content")], Value::Null),
        "finish_reason": first_of(&[choice.g("finish_reason")], "unknown"),
    });
    for msg in items_mut(&mut parsed, "choices").iter_mut().filter_map(|ch| ch.gm("message")) {
        if msg.g("reasoning_content").t() && msg.g("content").t() {
            msg.del("reasoning_content");
        }
    }
    if c.source == "claude" {
        parsed = restore_claude_tool_names(openai_completion_to_claude_message(&parsed, &c.model.into()), c.tool_names);
    }
    restore_tool_names(&mut parsed, c.tool_names);
    Some(Ok(Reply { json: parsed, usage: used, summary, provider_response: Value::Null }))
}
fn from_responses(c: &Context, r: Value) -> Reply {
    let used = responses_usage_to_openai(r.g("usage"));
    let messages: Vec<&Value> = r.g("output").arr().iter().filter(|i| i.g("type").s() == "message").collect();
    let text = messages.iter().rev().map(|m| message_text(m)).find(|t| !t.is_empty()).unwrap_or("").to_string();
    let summary = json!({
        "content": if messages.is_empty() { Value::Null } else { text.as_str().into() }, "thinking": null,
        "finish_reason": first_of(&[r.g("status")], "unknown"),
    });
    let reply = |mut json: Value| {
        restore_tool_names(&mut json, c.tool_names);
        Reply { json, usage: used.clone(), summary: summary.clone(), provider_response: Value::Null }
    };
    if c.source == "openai-responses" {
        return reply(r);
    }
    let (input, output) = (used.g("prompt_tokens").clone(), used.g("completion_tokens").clone());
    let total = n(to_number(&input) + to_number(&output));
    let calls: Vec<Value> = r.g("output").arr().iter().filter(|i| i.g("type").s() == "function_call").enumerate().map(|(i, item)| {
        let args = match item.g("arguments") {
            Value::String(s) => s.clone(),
            v if v.t() => stringify(v),
            _ => "{}".into(),
        };
        json!({
            "id": first_of(&[item.g("call_id")], format!("call_{}_{}_{i}", opt_to_string(item.opt("name")), now_ms())), "type": "function",
            "function": obj! { "name": U(item.opt("name")), "arguments": args },
        })
    }).collect();
    if matches!(c.source, "antigravity" | "gemini" | "gemini-cli") {
        return reply(json!({ "response": {
            "candidates": [{ "content": { "role": "model", "parts": [{ "text": text }] }, "finishReason": "STOP", "index": 0 }],
            "usageMetadata": { "promptTokenCount": input, "candidatesTokenCount": output, "totalTokenCount": total },
            "modelVersion": c.model, "responseId": first_of(&[r.g("id")], format!("resp_{}", now_ms())),
        } }));
    }
    let has_calls = !calls.is_empty();
    let content = if !text.is_empty() { text.as_str().into() } else if has_calls { Value::Null } else { "".into() };
    let message = obj! { "role": "assistant", "content": content, "tool_calls": M(has_calls.then(|| calls.into())) };
    let id = first_of(&[r.g("id")], format!("chatcmpl-{}", now_ms()));
    let model = first_of(&[r.g("model")], c.model);
    if c.source == "claude" {
        let openai = json!({
            "id": id, "model": model, "choices": [{ "index": 0, "message": message, "finish_reason": if has_calls { "tool_calls" } else { "stop" } }],
            "usage": { "prompt_tokens": input, "completion_tokens": output },
        });
        return reply(restore_claude_tool_names(openai_completion_to_claude_message(&openai, &c.model.into()), c.tool_names));
    }
    let finish = match r.g("status").s() {
        _ if has_calls => "tool_calls",
        "completed" | "done" | "" => "stop",
        s => s,
    };
    reply(json!({
        "id": id, "object": "chat.completion", "created": first_of(&[r.g("created_at")], now_s()), "model": model,
        "choices": [{ "index": 0, "message": message, "finish_reason": finish }],
        "usage": { "prompt_tokens": input, "completion_tokens": output, "total_tokens": total },
    }))
}

// ── answers without a provider ──────────────────────────────────────────────

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        c => join(&c.arr().iter().filter(|p| p.g("type").s() == "text").map(|p| p.g("text").clone()).collect::<Vec<_>>(), " "),
    }
}
/// `handleBypassRequest(…)`: housekeeping calls of the Claude CLI that need no
/// model. Returns `(is_stream, body)`.
pub fn bypass(body: &Value, model: &str, user_agent: &str, filter_naming: bool) -> Option<(bool, String)> {
    let messages = body.g("messages").arr();
    if !user_agent.contains("claude-cli") || messages.is_empty() {
        return None;
    }
    let first = text_of(messages[0].g("content"));
    let last = &messages[messages.len() - 1];
    let mut hit = (last.g("role").s() == "assistant" && last.g("content").at(0).g("text").s() == "{")
        || first == "Warmup"
        || (messages.len() == 1 && messages[0].g("role").s() == "user" && first == "count");
    if !hit {
        let users: Vec<String> = messages.iter().filter(|m| m.g("role").s() == "user").map(|m| text_of(m.g("content"))).collect();
        hit = users.join(" ").contains("Please write a 5-10 word title for the following conversation:");
    }
    let mut text = "CLI Command Execution: Clear Terminal".to_string();
    if !hit && filter_naming {
        let role = |r: &str| messages.iter().find(|m| m.g("role").s() == r).map(|m| text_of(m.g("content"))).unwrap_or_default();
        let system = Some(role("system")).filter(|s| !s.is_empty()).unwrap_or_else(|| text_of(body.g("system")));
        if system.contains("isNewTopic") {
            let user = role("user");
            let title: Vec<&str> = trim(&user).split(is_js_space).filter(|w| !w.is_empty()).take(3).collect();
            text = stringify(&json!({ "isNewTopic": true, "title": title.join(" ") }));
            hit = true;
        }
    }
    if !hit {
        return None;
    }
    let source = detect_format(body);
    let stream = body.opt("stream") != Some(&Value::Bool(false));
    let (id, created) = (format!("chatcmpl-{}", now_ms()), now_s());
    let counts = json!({ "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 });
    if !stream && source == "openai" {
        let done = json!({
            "id": id, "object": "chat.completion", "created": created, "model": model,
            "choices": [{ "index": 0, "message": { "role": "assistant", "content": text }, "finish_reason": "stop" }], "usage": counts,
        });
        return Some((false, stringify(&done)));
    }
    let mut state = init_state(source);
    state.set("model", model);
    let chunk = |delta: Value, finish: Value| {
        json!({ "id": id, "object": "chat.completion.chunk", "created": created, "model": model, "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }] })
    };
    let last = spread(&chunk(json!({}), "stop".into()), &json!({ "usage": counts }));
    let mut out = vec![];
    for c in [chunk(json!({ "role": "assistant", "content": text }), Value::Null), last, Value::Null] {
        out.extend(translate_response("openai", source, c, &mut state).unwrap_or_default().chunks);
    }
    if stream {
        return Some((true, out.iter().map(|c| sse(c, source)).collect::<String>() + crate::stream::DONE));
    }
    Some((false, stringify(&merge_chunks(out, source))))
}
/// `mergeChunksToResponse(chunks, format)`
fn merge_chunks(chunks: Vec<Value>, source: &str) -> Value {
    let find = |t: &str| chunks.iter().find(|c| c.g("type").s() == t).unwrap_or(&NULL);
    let start = find("message_start").g("message");
    if source != "claude" || !find("message_stop").t() || !start.t() {
        return chunks.last().cloned().unwrap_or(Value::Null);
    }
    let mut out = start.clone();
    let (a, b) = (start.g("usage"), find("message_delta").g("usage"));
    if a.t() || b.t() {
        let mut u = spread(&spread(&json!({}), a), b);
        for k in ["cache_read_input_tokens", "cache_creation_input_tokens", "input_tokens"] {
            u.set_opt(k, a.opt(k).cloned().or_else(|| u.opt(k).cloned()));
        }
        out.set("usage", u);
    }
    out
}
/// Length of a text the way JS counts it, for log lines.
pub fn length_of(v: &Value) -> usize {
    js::length(v)
}
