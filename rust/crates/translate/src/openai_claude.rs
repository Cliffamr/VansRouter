//! Port of `request/{openai-to-claude,claude-to-openai}.js` and
//! `response/{openai-to-claude,claude-to-openai}.js`.

use crate::concerns::*;
use std::collections::HashSet;
use vr_core::js::{self, *};
use vr_core::tables::capabilities;
use vr_core::{jsre, obj};

const CLAUDE_SYSTEM_PROMPT: &str = "You are Claude Code, Anthropic's official CLI for Claude.";

/// `extractTextContent(content, separator)`
pub fn extract_text_content(content: &Value, sep: &str) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(a) => {
            let texts: Vec<Value> = a.iter().filter(|c| c.g("type").s() == "text").map(|c| c.g("text").clone()).collect();
            js::join(&texts, sep)
        }
        _ => String::new(),
    }
}
fn is_http(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}
fn base64_source(kind: &str, mime: &str, data: &str) -> Value {
    json!({ "type": kind, "source": { "type": "base64", "media_type": mime, "data": data } })
}
fn image_block(url: &str) -> Option<Value> {
    match parse_data_uri(url) {
        Some((mime, data)) => Some(base64_source("image", mime, data)),
        None if is_http(url) => Some(json!({ "type": "image", "source": { "type": "url", "url": url } })),
        None => None,
    }
}

// ── OpenAI → Claude request ─────────────────────────────────────────────────

fn convert_tool_result_content(content: Option<&Value>) -> Option<Value> {
    let Some(Value::Array(list)) = content else { return content.cloned() };
    let mut parts = vec![];
    for part in list {
        match part.g("type").s() {
            "text" if part.g("text").t() => parts.push(json!({ "type": "text", "text": part.g("text") })),
            "image_url" => parts.extend(image_block(part.g("image_url").g("url").s())),
            "image" if part.g("source").t() => parts.push(json!({ "type": "image", "source": part.g("source") })),
            _ => {}
        }
    }
    if parts.is_empty() { content.cloned() } else { Some(Value::Array(parts)) }
}
fn tool_result_block(id: Option<&Value>, content: Option<Value>, source: &Value) -> Value {
    let is_error = source.g("is_error") == &Value::Bool(true) || source.g("status").s() == "error";
    obj! { "type": "tool_result", "tool_use_id": U(id), "content": M(content), "is_error": is_error }
}
fn content_blocks(msg: &Value) -> Vec<Value> {
    let mut blocks = vec![];
    let text = |t: &Value| json!({ "type": "text", "text": t });
    match msg.g("role").s() {
        "tool" => blocks.push(tool_result_block(msg.opt("tool_call_id"), convert_tool_result_content(msg.opt("content")), msg)),
        "user" => match msg.g("content") {
            Value::String(s) if !s.is_empty() => blocks.push(text(msg.g("content"))),
            Value::Array(parts) => {
                for part in parts {
                    match part.g("type").s() {
                        "text" if part.g("text").t() => blocks.push(text(part.g("text"))),
                        "tool_result" => blocks.push(tool_result_block(part.opt("tool_use_id"), part.opt("content").cloned(), part)),
                        "image_url" => blocks.extend(image_block(part.g("image_url").g("url").s())),
                        "image" if part.g("source").t() => blocks.push(json!({ "type": "image", "source": part.g("source") })),
                        "file" if part.g("file").t() => {
                            if let Some((mime @ "application/pdf", data)) = parse_data_uri(part.g("file").g("file_data").s()) {
                                blocks.push(base64_source("document", mime, data));
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        },
        "assistant" => {
            if msg.g("reasoning_content").nes().is_some() {
                blocks.push(json!({ "type": "thinking", "thinking": msg.g("reasoning_content") }));
            }
            match msg.g("content") {
                Value::Array(parts) => {
                    for part in parts {
                        match part.g("type").s() {
                            "text" if part.g("text").t() => blocks.push(text(part.g("text"))),
                            "tool_use" => blocks.push(obj! { "type": "tool_use", "id": U(part.opt("id")), "name": U(part.opt("name")), "input": U(part.opt("input")) }),
                            "thinking" => blocks.push(omit(part, &["cache_control"])),
                            _ => {}
                        }
                    }
                }
                Value::String(s) if !s.is_empty() => blocks.push(text(msg.g("content"))),
                _ => {}
            }
            for tc in msg.g("tool_calls").arr() {
                if tc.g("type").s() != "function" {
                    continue;
                }
                let f = tc.g("function");
                let args = f.opt("arguments");
                let input = match args {
                    Some(Value::String(a)) => Some(js::parse_ok(a).unwrap_or_else(|| a.clone().into())),
                    a => a.cloned(),
                };
                blocks.push(obj! { "type": "tool_use", "id": U(tc.opt("id")), "name": js::opt_to_string(f.opt("name")), "input": M(input) });
            }
        }
        _ => {}
    }
    blocks
}
fn convert_tool_choice(choice: &Value, fitted: &[(String, String)]) -> Value {
    if choice.s() == "required" {
        return json!({ "type": "any" });
    }
    if choice.objlike() {
        let name = choice.g("function").g("name");
        if name.t() {
            let fit = fitted.iter().find(|(o, _)| name.as_str() == Some(o)).map(|(_, f)| Value::from(f.clone()));
            return json!({ "type": "tool", "name": fit.unwrap_or_else(|| name.clone()) });
        }
        if matches!(choice.g("type").s(), "auto" | "any" | "tool" | "none") {
            return choice.clone();
        }
    }
    json!({ "type": "auto" })
}
/// `openaiToClaudeRequest(model, body, stream)`
pub fn openai_to_claude_request(model: &str, body: &mut Value, stream: bool) -> Value {
    let ceiling = capabilities("", model).g("maxOutput").num().filter(|m| *m != 0.0).unwrap_or(DEFAULT_MAX_TOKENS);
    let mut out = obj! { "model": model, "max_tokens": adjust_max_tokens(body, ceiling), "stream": stream, "temperature": U(body.opt("temperature")) };
    let mut messages: Vec<Value> = vec![];
    let mut system: Vec<String> = vec![];
    if let Value::Array(list) = body.g("messages") {
        system.extend(list.iter().filter(|m| m.g("role").s() == "system").map(|m| extract_text_content(m.g("content"), "\n")));
        let mut role = "";
        let mut parts: Vec<Value> = vec![];
        fn flush(messages: &mut Vec<Value>, role: &str, parts: &mut Vec<Value>) {
            if !role.is_empty() && !parts.is_empty() {
                messages.push(json!({ "role": role, "content": std::mem::take(parts) }));
            }
        }
        for msg in list.iter().filter(|m| m.g("role").s() != "system") {
            let new_role = if matches!(msg.g("role").s(), "user" | "tool") { "user" } else { "assistant" };
            let blocks = content_blocks(msg);
            let has = |k: &str| blocks.iter().any(|b| b.g("type").s() == k);
            let tool_use = has("tool_use");
            if has("tool_result") {
                let (results, other): (Vec<Value>, Vec<Value>) = blocks.into_iter().partition(|b| b.g("type").s() == "tool_result");
                flush(&mut messages, role, &mut parts);
                messages.push(json!({ "role": "user", "content": results }));
                if !other.is_empty() {
                    role = new_role;
                    parts.extend(other);
                }
                continue;
            }
            if role != new_role {
                flush(&mut messages, role, &mut parts);
                role = new_role;
            }
            parts.extend(blocks);
            if tool_use {
                flush(&mut messages, role, &mut parts);
            }
        }
        flush(&mut messages, role, &mut parts);
        if let Some(m) = messages.iter_mut().rev().find(|m| m.g("role").s() == "assistant" && !m.g("content").arr().is_empty()) {
            let block = items_mut(m, "content").iter_mut().rev().find(|b| matches!(b.g("type").s(), "text" | "tool_use" | "tool_result" | "image"));
            if let Some(b) = block {
                b.set("cache_control", json!({ "type": "ephemeral" }));
            }
        }
    }
    out.set("messages", messages);

    let format = body.g("response_format");
    match format.g("type").s() {
        "json_schema" if format.g("json_schema").g("schema").t() => system.push(format!(
            "You must respond with valid JSON that strictly follows this JSON schema:\n```json\n{}\n```\nRespond ONLY with the JSON object, no other text.",
            js::stringify_pretty(format.g("json_schema").g("schema"))
        )),
        "json_object" => system.push("You must respond with valid JSON. Respond ONLY with a JSON object, no other text.".into()),
        _ => {}
    }
    let mut blocks = vec![json!({ "type": "text", "text": CLAUDE_SYSTEM_PROMPT })];
    if !system.is_empty() {
        blocks.push(json!({ "type": "text", "text": system.join("\n"), "cache_control": { "type": "ephemeral", "ttl": "1h" } }));
    }
    out.set("system", blocks);

    let mut names = map::new();
    let mut fitted: Vec<(String, String)> = vec![];
    let mut hosted_last = false;
    if let Value::Array(list) = body.g("tools") {
        let mut taken: HashSet<String> = HashSet::new();
        let mut tools: Vec<Value> = Vec::with_capacity(list.len());
        for tool in list {
            hosted_last = tool.g("type").t() && tool.g("type").s() != "function";
            if hosted_last {
                tools.push(tool.clone());
                continue;
            }
            let data = nullish(tool.g("function"), tool);
            let original = js::opt_to_string(data.opt("name"));
            let name = fit_tool_name(&original, TOOL_NAME_MAX_LENGTH, &taken);
            taken.insert(name.clone());
            if name != original {
                fitted.retain(|(o, _)| *o != original);
                fitted.push((original.clone(), name.clone()));
            }
            map::set(&mut names, name.clone(), data.opt("name").cloned().unwrap_or(Value::Null));
            let schema = [data.g("parameters"), data.g("input_schema")].into_iter().find(|v| v.t()).cloned();
            tools.push(json!({
                "name": name,
                "description": or(data.g("description"), &Value::from("")),
                "input_schema": schema.unwrap_or_else(|| json!({ "type": "object", "properties": {}, "required": [] })),
            }));
        }
        if let Some(last) = tools.last_mut() {
            last.set("cache_control", json!({ "type": "ephemeral", "ttl": "1h" }));
        }
        out.set("tools", tools);
    }
    if body.g("tool_choice").t() {
        out.set("tool_choice", convert_tool_choice(body.g("tool_choice"), &fitted));
    }
    for e in map::entries(body.g("_toolNameMap")) {
        map::set(&mut names, e.at(0).clone(), e.at(1).clone());
    }
    if map::size(&names) > 0 {
        out.set("_toolNameMap", names);
    }
    if hosted_last {
        // The JS shares this object with the client's body.
        items_mut(body, "tools").last_mut().unwrap().set("cache_control", json!({ "type": "ephemeral", "ttl": "1h" }));
    }
    out
}

// ── OpenAI → Claude stream ──────────────────────────────────────────────────

fn sanitize_tool_args(name: &Value, args: &str) -> String {
    let Some(mut parsed) = js::parse_ok(args) else { return args.into() };
    let Value::String(name) = name else { return args.into() };
    if name.strip_prefix("proxy_").unwrap_or(name) == "Read" {
        if !parsed.objlike() {
            return args.into();
        }
        sanitize_read_args(&mut parsed);
    }
    js::stringify(&parsed)
}
fn sanitize_read_args(a: &mut Value) {
    if jsre!(r"^\d+$").test(a.g("limit").s()) {
        let v = js::to_number(a.g("limit"));
        a.set("limit", js::n(v));
    }
    if jsre!(r"^-?\d+$").test(a.g("offset").s()) {
        let v = js::to_number(a.g("offset"));
        a.set("offset", js::n(v));
    }
    if let Some(l) = a.g("limit").num() {
        if l > 2000.0 {
            a.set("limit", 2000);
        }
        if l < 1.0 {
            a.del("limit");
        }
    }
    if a.g("offset").num().is_some_and(|o| o < 0.0) {
        a.set("offset", 0);
    }
    let pages_ok = a.g("file_path").s().to_lowercase().ends_with(".pdf") && jsre!(r"^\d+(?:-\d+)?$").test(a.g("pages").s());
    if a.has("pages") && !pages_ok {
        a.del("pages");
    }
}
fn stop_thinking(state: &mut Value, out: &mut Vec<Value>) {
    if state.g("thinkingBlockStarted").t() {
        out.push(obj! { "type": "content_block_stop", "index": U(state.opt("thinkingBlockIndex")) });
        state.set("thinkingBlockStarted", false);
    }
}
fn stop_text(state: &mut Value, out: &mut Vec<Value>) {
    if state.g("textBlockStarted").t() && !state.g("textBlockClosed").t() {
        state.set("textBlockClosed", true);
        out.push(obj! { "type": "content_block_stop", "index": U(state.opt("textBlockIndex")) });
        state.set("textBlockStarted", false);
    }
}
/// `state[key]++`, returning the old value.
pub fn post_increment(state: &mut Value, key: &str) -> Value {
    // `null` stands for `NaN`, left by an earlier increment of `undefined`.
    let v = opt_to_number(state.opt(key).filter(|v| !v.is_null()));
    state.set(key, js::n(v + 1.0));
    js::n(v)
}
/// `openaiToClaudeResponse(chunk, state)`
pub fn openai_to_claude_response(chunk: &Value, state: &mut Value) -> Option<Vec<Value>> {
    let choice = chunk.g("choices").at(0);
    if !choice.t() {
        return None;
    }
    let mut out = vec![];
    let delta = choice.g("delta");
    let usage = chunk.g("usage");
    if usage.objlike() {
        let n = |v: &Value| v.num().unwrap_or(0.0);
        let details = usage.g("prompt_tokens_details");
        let (read, create) = (n(details.g("cached_tokens")), n(details.g("cache_creation_tokens")));
        let mut u = json!({ "input_tokens": js::n(n(usage.g("prompt_tokens")) - read - create), "output_tokens": js::n(n(usage.g("completion_tokens"))) });
        if read > 0.0 {
            u.set("cache_read_input_tokens", js::n(read));
        }
        if create > 0.0 {
            u.set("cache_creation_input_tokens", js::n(create));
        }
        state.set("usage", u);
    }
    if !state.g("messageStartSent").t() {
        state.set("messageStartSent", true);
        let id = chunk.g("id").s().replacen("chatcmpl-", "", 1);
        let mut id: Value = if id.is_empty() { format!("msg_{}", now_ms()).into() } else { id.into() };
        if id.s() == "chat" || js::len(id.s()) < 8 {
            let ext = chunk.g("extend_fields");
            id = [ext.g("requestId"), ext.g("traceId")].into_iter().find(|v| v.t()).cloned().unwrap_or_else(|| format!("msg_{}", now_ms()).into());
        }
        let model = if chunk.g("model").t() { chunk.g("model").clone() } else { "unknown".into() };
        state.set("messageId", id.clone());
        state.set("model", model.clone());
        state.set("nextBlockIndex", 0);
        out.push(json!({ "type": "message_start", "message": {
            "id": id, "type": "message", "role": "assistant", "model": model, "content": [],
            "stop_reason": null, "stop_sequence": null, "usage": { "input_tokens": 0, "output_tokens": 0 },
        }}));
    }
    let reasoning = extract_reasoning_text(delta);
    if !reasoning.is_empty() {
        stop_text(state, &mut out);
        if !state.g("thinkingBlockStarted").t() {
            let i = post_increment(state, "nextBlockIndex");
            state.set("thinkingBlockIndex", i.clone());
            state.set("thinkingBlockStarted", true);
            out.push(json!({ "type": "content_block_start", "index": i, "content_block": { "type": "thinking", "thinking": "" } }));
        }
        out.push(obj! { "type": "content_block_delta", "index": U(state.opt("thinkingBlockIndex")), "delta": json!({ "type": "thinking_delta", "thinking": reasoning }) });
    }
    if delta.g("content").t() {
        stop_thinking(state, &mut out);
        if !state.g("textBlockStarted").t() {
            let i = post_increment(state, "nextBlockIndex");
            state.set("textBlockIndex", i.clone());
            state.set("textBlockStarted", true);
            state.set("textBlockClosed", false);
            out.push(json!({ "type": "content_block_start", "index": i, "content_block": { "type": "text", "text": "" } }));
        }
        out.push(obj! { "type": "content_block_delta", "index": U(state.opt("textBlockIndex")), "delta": json!({ "type": "text_delta", "text": delta.g("content") }) });
    }
    for tc in delta.g("tool_calls").arr() {
        let idx = nullish(tc.g("index"), &json!(0)).clone();
        let f = tc.g("function");
        if tc.g("id").t() && !map::has(state.g("toolCalls"), &idx) {
            stop_thinking(state, &mut out);
            stop_text(state, &mut out);
            let i = post_increment(state, "nextBlockIndex");
            let name = if f.g("name").t() { f.g("name").clone() } else { "".into() };
            if let Some(calls) = state.gm("toolCalls") {
                map::set(calls, idx.clone(), json!({ "id": tc.g("id"), "name": name, "blockIndex": i }));
            }
            let shown: Value = name.as_str().and_then(|n| n.strip_prefix("proxy_")).map(Value::from).unwrap_or(name);
            out.push(json!({ "type": "content_block_start", "index": i, "content_block": { "type": "tool_use", "id": tc.g("id"), "name": shown, "input": {} } }));
        }
        if f.g("arguments").t() && map::get(state.g("toolCalls"), &idx).t() {
            if !state.g("toolArgBuffers").t() {
                state.set("toolArgBuffers", map::new());
            }
            let buffers = state.gm("toolArgBuffers").unwrap();
            let add = js::to_string(f.g("arguments"));
            match map::get_mut(buffers, &idx) {
                Some(Value::String(s)) => s.push_str(&add),
                _ => map::set(buffers, idx, add),
            }
        }
    }
    let finish = choice.g("finish_reason");
    if finish.t() {
        stop_thinking(state, &mut out);
        stop_text(state, &mut out);
        for e in map::entries(state.g("toolCalls")) {
            let (idx, info) = (e.at(0), e.at(1));
            if let Some(b) = map::get(state.g("toolArgBuffers"), idx).and_then(|b| b.nes()) {
                let json = sanitize_tool_args(info.g("name"), b);
                out.push(json!({ "type": "content_block_delta", "index": info.g("blockIndex"), "delta": { "type": "input_json_delta", "partial_json": json } }));
            }
            out.push(json!({ "type": "content_block_stop", "index": info.g("blockIndex") }));
        }
        state.set("finishReason", finish.clone());
        let usage = if state.g("usage").t() { state.g("usage").clone() } else { json!({ "input_tokens": 0, "output_tokens": 0 }) };
        out.push(json!({ "type": "message_delta", "delta": { "stop_reason": to_claude_stop(finish) }, "usage": usage }));
        out.push(json!({ "type": "message_stop" }));
    }
    (!out.is_empty()).then_some(out)
}

// ── Claude → OpenAI request ─────────────────────────────────────────────────

fn strip_billing_header(text: &Value) -> String {
    jsre!(r"^x-anthropic-billing-header:[^\n]*(?:\r?\n)?", "i").replace(text.s(), "").into_owned()
}
fn system_reminder(content: &Value) -> String {
    let parts: Vec<String> = match content {
        Value::Array(a) => a.iter().filter(|c| c.g("type").s() == "text").map(|c| text_or_empty(c.g("text"))).filter(|t| !t.is_empty()).collect(),
        c => c.nes().map(String::from).into_iter().collect(),
    };
    let text = parts.join("\n");
    if js::trim(&text).is_empty() { String::new() } else { format!("<instructions>\n{text}\n</instructions>") }
}
fn convert_claude_message(msg: &mut Value, keep_cache: bool) -> Vec<Value> {
    if msg.g("content").is_object() {
        let c = msg.take_key("content");
        msg.set("content", vec![c]);
    }
    if msg.g("role").s() == "system" {
        let text = system_reminder(msg.g("content"));
        return if text.is_empty() { vec![] } else { vec![json!({ "role": "user", "content": text })] };
    }
    let role = if matches!(msg.g("role").s(), "user" | "tool") { "user" } else { "assistant" };
    let blocks = match msg.g("content") {
        Value::String(_) => return vec![json!({ "role": role, "content": msg.g("content") })],
        Value::Array(a) => a,
        _ => return vec![],
    };
    let (mut parts, mut calls, mut results) = (vec![], vec![], vec![]);
    for b in blocks {
        let source = b.g("source");
        let uri = || encode_data_uri(source.opt("media_type"), source.opt("data"));
        match b.g("type").s() {
            "text" => {
                let mut p = obj! { "type": "text", "text": U(b.opt("text")) };
                if keep_cache && b.g("cache_control").t() {
                    p.set("cache_control", b.g("cache_control").clone());
                }
                parts.push(p);
            }
            "image" if source.g("type").s() == "base64" => parts.push(json!({ "type": "image_url", "image_url": { "url": uri() } })),
            "document" if source.g("type").s() == "base64" => parts.push(json!({ "type": "file", "file": { "file_data": uri() } })),
            "tool_use" => {
                let input = if b.g("input").t() { js::stringify(b.g("input")) } else { "{}".into() };
                calls.push(obj! { "id": U(b.opt("id")), "type": "function", "function": obj! { "name": U(b.opt("name")), "arguments": input } });
            }
            "tool_result" => {
                let content = match b.g("content") {
                    Value::String(s) => s.clone(),
                    c @ Value::Array(_) => Some(extract_text_content(c, "\n")).filter(|t| !t.is_empty()).unwrap_or_else(|| js::stringify(c)),
                    c if c.t() => js::stringify(c),
                    _ => String::new(),
                };
                results.push(obj! { "role": "tool", "tool_call_id": U(b.opt("tool_use_id")), "content": content });
            }
            _ => {}
        }
    }
    let empty = blocks.is_empty();
    if !results.is_empty() {
        if !parts.is_empty() {
            results.push(json!({ "role": "user", "content": collapse_text_parts(parts, keep_cache) }));
        }
        return results;
    }
    if !calls.is_empty() {
        let mut m = json!({ "role": "assistant" });
        if !parts.is_empty() {
            m.set("content", collapse_text_parts(parts, keep_cache));
        }
        m.set("tool_calls", calls);
        return vec![m];
    }
    if !parts.is_empty() {
        return vec![json!({ "role": role, "content": collapse_text_parts(parts, keep_cache) })];
    }
    if empty { vec![json!({ "role": role, "content": "" })] } else { vec![] }
}
/// Answer every tool call the client left without a result.
fn fill_missing_results(messages: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::with_capacity(messages.len());
    let mut it = messages.into_iter().peekable();
    while let Some(msg) = it.next() {
        let ids: Vec<Option<Value>> = if msg.g("role").s() == "assistant" { msg.g("tool_calls").arr().iter().map(|tc| tc.opt("id").cloned()).collect() } else { vec![] };
        out.push(msg);
        if ids.is_empty() {
            continue;
        }
        let mut seen: Vec<Value> = vec![];
        while let Some(next) = it.next_if(|m| m.g("role").s() == "tool" && m.g("tool_call_id").t()) {
            seen.push(next.g("tool_call_id").clone());
            out.push(next);
        }
        let missing = ids.into_iter().filter(|id| !id.as_ref().is_some_and(|i| seen.contains(i)));
        out.extend(missing.map(|id| obj! { "role": "tool", "tool_call_id": M(id), "content": "[No response received]" }));
    }
    out
}
/// `claudeToOpenAIRequest(model, body, stream, credentials, { preserveCacheControl })`
pub fn claude_to_openai_request(model: &str, body: &mut Value, stream: bool, keep_cache: bool) -> Value {
    let mut messages: Vec<Value> = vec![];
    let system = body.g("system");
    if system.t() {
        let content: Value = match system {
            Value::Array(blocks) if keep_cache && blocks.iter().any(|s| s.g("cache_control").t()) => {
                let mut parts: Vec<Value> = vec![];
                for b in blocks {
                    let text = strip_billing_header(b.g("text"));
                    let cache = b.g("cache_control");
                    if !text.is_empty() {
                        let mut p = json!({ "type": "text", "text": text });
                        if cache.t() {
                            p.set("cache_control", cache.clone());
                        }
                        parts.push(p);
                    } else if let Some(last) = parts.last_mut().filter(|_| cache.t()) {
                        last.set("cache_control", cache.clone());
                    }
                }
                if parts.iter().any(|p| p.g("cache_control").t()) {
                    Value::Array(parts)
                } else {
                    parts.iter().map(|p| p.g("text").s()).collect::<Vec<_>>().join("\n").into()
                }
            }
            Value::Array(blocks) => blocks.iter().map(|s| strip_billing_header(s.g("text"))).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n").into(),
            s => strip_billing_header(s).into(),
        };
        if content.is_array() || content.t() {
            messages.push(json!({ "role": "system", "content": content }));
        }
    }
    for msg in items_mut(body, "messages") {
        messages.extend(convert_claude_message(msg, keep_cache));
    }
    let mut out = json!({ "model": model, "messages": fill_missing_results(messages), "stream": stream });
    if body.g("max_tokens").t() {
        out.set("max_tokens", adjust_max_tokens(body, DEFAULT_MAX_TOKENS));
    }
    out.set_opt("temperature", body.opt("temperature").cloned());
    if let Value::Array(tools) = body.g("tools") {
        let tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                let schema = if t.g("input_schema").t() { t.g("input_schema").clone() } else { json!({ "type": "object", "properties": {} }) };
                obj! { "type": "function", "function": obj! { "name": U(t.opt("name")), "description": text_or_empty(t.g("description")), "parameters": schema } }
            })
            .collect();
        out.set("tools", tools);
    }
    let choice = body.g("tool_choice");
    if choice.t() {
        let c = match choice {
            Value::String(_) => choice.clone(),
            _ => match choice.g("type").s() {
                "any" => "required".into(),
                "tool" => obj! { "type": "function", "function": obj! { "name": U(choice.opt("name")) } },
                _ => "auto".into(),
            },
        };
        out.set("tool_choice", c);
    }
    let effort = body.opt("reasoning_effort").or(body.g("output_config").opt("effort")).or(body.g("reasoning").opt("effort"));
    if let Some(e) = effort {
        out.set("reasoning_effort", e.clone());
    }
    if let Some(r) = body.opt("reasoning") {
        out.set("reasoning", r.clone());
    }
    out
}

// ── Claude → OpenAI stream ──────────────────────────────────────────────────

fn claude_chunk(state: &Value, delta: Value, finish: impl Into<Value>) -> Value {
    build_chunk(format!("chatcmpl-{}", js::opt_to_string(state.opt("messageId"))), now_s(), state.opt("model"), delta, finish)
}
fn no_tool_calls(state: &Value) -> bool {
    map::size(state.g("toolCalls")) == 0
}
fn stream_usage(input: f64, output: f64, read: f64, create: f64) -> Value {
    let prompt = input + read + create;
    let mut u = json!({
        "prompt_tokens": js::n(prompt), "completion_tokens": js::n(output), "total_tokens": js::n(prompt + output),
        "input_tokens": js::n(input), "output_tokens": js::n(output),
    });
    if read > 0.0 {
        u.set("cache_read_input_tokens", js::n(read));
    }
    if create > 0.0 {
        u.set("cache_creation_input_tokens", js::n(create));
    }
    u
}
fn emit_placeholder(state: &mut Value, out: &mut Vec<Value>) {
    if !state.g("hasEmittedContent").t() && no_tool_calls(state) {
        out.push(claude_chunk(state, json!({ "content": "\n" }), Value::Null));
        state.set("hasEmittedContent", true);
    }
}
/// `claudeToOpenAIResponse(chunk, state)`
pub fn claude_to_openai_response(chunk: &Value, state: &mut Value) -> Option<Vec<Value>> {
    let mut out = vec![];
    match chunk.g("type").s() {
        "message_start" => {
            let m = chunk.g("message");
            state.set("messageId", if m.g("id").t() { m.g("id").clone() } else { format!("msg_{}", now_ms()).into() });
            state.set_opt("model", m.opt("model").cloned());
            state.set("toolCallIndex", 0);
            let u = m.g("usage");
            if u.objlike() {
                let n = |k: &str| u.g(k).num().unwrap_or(0.0);
                state.set("usage", stream_usage(n("input_tokens"), 0.0, n("cache_read_input_tokens"), n("cache_creation_input_tokens")));
            }
            out.push(claude_chunk(state, json!({ "role": "assistant" }), Value::Null));
        }
        "content_block_start" => {
            let block = chunk.g("content_block");
            match block.g("type").s() {
                "server_tool_use" => state.set_opt("serverToolBlockIndex", chunk.opt("index").cloned()),
                "text" => state.set("textBlockStarted", true),
                "tool_use" => {
                    let i = post_increment(state, "toolCallIndex");
                    let name = map::get(state.g("toolNameMap"), block.g("name")).filter(|v| v.t()).or(block.opt("name")).cloned();
                    let call = obj! { "index": i, "id": U(block.opt("id")), "type": "function", "function": obj! { "name": M(name), "arguments": "" } };
                    if let Some(calls) = state.gm("toolCalls") {
                        map::set(calls, chunk.g("index").clone(), call.clone());
                    }
                    out.push(claude_chunk(state, json!({ "tool_calls": [call] }), Value::Null));
                }
                _ => {}
            }
        }
        "content_block_delta" if chunk.opt("index") != state.opt("serverToolBlockIndex") => {
            let d = chunk.g("delta");
            match d.g("type").s() {
                "text_delta" if d.g("text").t() => {
                    state.set("hasEmittedContent", true);
                    out.push(claude_chunk(state, json!({ "content": d.g("text") }), Value::Null));
                }
                "thinking_delta" if d.g("thinking").t() => out.push(claude_chunk(state, reasoning_delta(d.g("thinking"), false), Value::Null)),
                "input_json_delta" if d.g("partial_json").t() => {
                    let json = d.g("partial_json");
                    let call = state.gm("toolCalls").and_then(|c| map::get_mut(c, chunk.g("index")));
                    if let Some(call) = call.filter(|c| c.t()) {
                        let args = format!("{}{}", call.g("function").g("arguments").s(), js::to_string(json));
                        call.gm("function").unwrap().set("arguments", args);
                        let piece = obj! { "index": U(call.opt("index")), "id": U(call.opt("id")), "function": json!({ "arguments": json }) };
                        out.push(claude_chunk(state, json!({ "tool_calls": [piece] }), Value::Null));
                    }
                }
                _ => {}
            }
        }
        "content_block_stop" => {
            if chunk.opt("index") == state.opt("serverToolBlockIndex") {
                state.set("serverToolBlockIndex", -1);
            } else {
                state.set("textBlockStarted", false);
                state.set("thinkingBlockStarted", false);
            }
        }
        "message_delta" => {
            let u = chunk.g("usage");
            if u.objlike() {
                let prev = state.g("usage");
                let n = |k: &str| u.g(k).num().unwrap_or_else(|| if prev.g(k).t() { js::to_number(prev.g(k)) } else { 0.0 });
                let output = u.g("output_tokens").num().unwrap_or(0.0);
                let next = stream_usage(n("input_tokens"), output, n("cache_read_input_tokens"), n("cache_creation_input_tokens"));
                state.set("usage", next);
            }
            let delta = chunk.g("delta");
            let reason = delta.g("stop_reason");
            if reason.t() {
                let finish = to_openai_finish(reason, "claude");
                state.set("finishReason", finish.clone());
                let note = delta.g("stop_details").g("explanation");
                if reason.s() == "refusal" && note.t() {
                    out.push(claude_chunk(state, json!({ "content": note }), Value::Null));
                    state.set("hasEmittedContent", true);
                }
                emit_placeholder(state, &mut out);
                let mut last = claude_chunk(state, json!({}), finish);
                if state.g("usage").t() {
                    last.set("usage", to_openai_usage(state.g("usage"), "claude"));
                }
                out.push(last);
                state.set("finishReasonSent", true);
            }
        }
        "message_stop" if !state.g("finishReasonSent").t() => {
            let finish = if state.g("finishReason").t() {
                state.g("finishReason").clone()
            } else if no_tool_calls(state) {
                "stop".into()
            } else {
                "tool_calls".into()
            };
            emit_placeholder(state, &mut out);
            let mut last = claude_chunk(state, json!({}), finish);
            let u = state.g("usage");
            if u.objlike() {
                let n = |k: &str| if u.g(k).t() { js::to_number(u.g(k)) } else { 0.0 };
                let (i, o) = (n("input_tokens"), n("output_tokens"));
                last.set("usage", json!({ "prompt_tokens": js::n(i), "completion_tokens": js::n(o), "total_tokens": js::n(i + o) }));
            }
            out.push(last);
            state.set("finishReasonSent", true);
        }
        _ => {}
    }
    (!out.is_empty()).then_some(out)
}
