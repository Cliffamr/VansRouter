//! Port of `translator/concerns/*`, `formats/openai.js`, `formats/maxTokens.js`
//! and the chunk helpers of `utils/streamHelpers.js`.

use std::collections::{HashMap, HashSet};
use vr_core::js::{self, *};
use vr_core::tables::capabilities;
use vr_core::{jsre, obj};

pub const DEFAULT_MAX_TOKENS: f64 = 64000.0;
pub const DEFAULT_MIN_TOKENS: f64 = 32000.0;
pub const TOOL_NAME_MAX_LENGTH: usize = 64;
pub const VALID_OPENAI_CONTENT_TYPES: [&str; 6] = ["text", "image_url", "image", "input_audio", "audio_url", "file"];

// ── tool calls (concerns/toolCall.js) ───────────────────────────────────────

/// Shorten a tool name to `max` characters with a numeric suffix, never
/// colliding with `taken`.
pub fn fit_tool_name(name: &str, max: usize, taken: &HashSet<String>) -> String {
    if js::len(name) <= max {
        return name.to_string();
    }
    for suffix in 1.. {
        let tail = format!("_{suffix}");
        let c = format!("{}{tail}", js::slice(name, 0, Some(max as isize - tail.len() as isize)));
        if !taken.contains(&c) {
            return c;
        }
    }
    unreachable!()
}

/// Fit over-long tool names and record the reverse map in `_toolNameMap`.
pub fn ensure_fitted_tool_names(body: &mut Value, max: usize) {
    let tools = body.g("tools").arr();
    if tools.is_empty() {
        return;
    }
    let mut taken: HashSet<String> =
        tools.iter().map(|t| or(t.g("function").g("name"), t.g("name"))).filter_map(|n| n.as_str()).filter(|n| js::len(n) <= max).map(String::from).collect();
    let mut fitted: HashMap<String, String> = HashMap::new();
    let mut names = map::new();
    for tool in items_mut(body, "tools") {
        let holder = if tool.g("function").t() { tool.gm("function").unwrap() } else { tool };
        let Some(raw) = holder.g("name").nes().map(String::from) else { continue };
        if js::len(&raw) > max {
            let f = fit_tool_name(&raw, max, &taken);
            taken.insert(f.clone());
            map::set(&mut names, f.clone(), raw.clone());
            holder.set("name", f.clone());
            fitted.insert(raw, f);
        }
    }
    if fitted.is_empty() {
        return;
    }
    let rename = |v: &mut Value| {
        if let Some(f) = v.g("name").nes().and_then(|n| fitted.get(n)) {
            let f = f.clone();
            v.set("name", f);
        }
    };
    if let Some(choice) = body.gm("tool_choice") {
        if let Some(f) = choice.gm("function") {
            rename(f);
        }
        rename(choice);
    }
    for msg in items_mut(body, "messages") {
        for tc in items_mut(msg, "tool_calls") {
            if let Some(f) = tc.gm("function") {
                rename(f);
            }
        }
        for block in items_mut(msg, "content") {
            if block.g("type").s() == "tool_use" {
                rename(block);
            }
        }
    }
    for item in items_mut(body, "input") {
        if item.g("type").s() == "function_call" {
            rename(item);
        }
    }
    if !body.g("_toolNameMap").t() {
        body.set("_toolNameMap", names);
    } else if let Some(m) = body.gm("_toolNameMap") {
        for e in map::entries(&names) {
            map::set(m, e.at(0).clone(), e.at(1).clone());
        }
    }
}

/// Streaming tool-call id used when the provider omits one.
pub fn fallback_tool_call_id(index: Option<&Value>) -> String {
    match index {
        None => format!("call_{}", now_ms()),
        Some(i) => format!("call_{}_{}", js::to_string(i), now_ms()),
    }
}
/// Client spelling of a tool name that was renamed on the wire.
pub fn restore_tool_name(state: &Value, name: &Value) -> Value {
    let raw = if name.t() { name.clone() } else { Value::from("") };
    let m = or(state.g("toolNameMap"), state.g("_toolNameMap"));
    map::get(m, &raw).cloned().unwrap_or(raw)
}
/// Deterministic tool-call id from its position.
pub fn generate_tool_call_id(msg: usize, tc: usize, name: &str) -> String {
    let suffix = if name.is_empty() { String::new() } else { format!("_{}", strip_id_chars(name)) };
    format!("call_msg{msg}_tc{tc}{suffix}")
}
fn strip_id_chars(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')).collect()
}
fn valid_tool_id(v: &Value) -> bool {
    let s = js::to_string(v);
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}
fn sanitize_tool_id(v: &Value) -> Option<String> {
    v.nes().map(strip_id_chars).filter(|s| !s.is_empty())
}
/// Give every tool call a valid id, a type and string arguments.
pub fn ensure_tool_call_ids(body: &mut Value) {
    for (i, msg) in items_mut(body, "messages").iter_mut().enumerate() {
        if msg.g("role").s() == "assistant" {
            for (j, tc) in items_mut(msg, "tool_calls").iter_mut().enumerate() {
                if !tc.g("id").t() || !valid_tool_id(tc.g("id")) {
                    let id = sanitize_tool_id(tc.g("id")).unwrap_or_else(|| generate_tool_call_id(i, j, tc.g("function").g("name").s()));
                    tc.set("id", id);
                }
                if !tc.g("type").t() {
                    tc.set("type", "function");
                }
                let args = tc.g("function").g("arguments");
                if args.t() && !args.is_string() {
                    let text = js::stringify(args);
                    tc.gm("function").unwrap().set("arguments", text);
                }
            }
        }
        if msg.g("role").s() == "tool" && msg.g("tool_call_id").t() && !valid_tool_id(msg.g("tool_call_id")) {
            let id = sanitize_tool_id(msg.g("tool_call_id")).unwrap_or_else(|| generate_tool_call_id(i, 0, ""));
            msg.set("tool_call_id", id);
        }
        for (k, block) in items_mut(msg, "content").iter_mut().enumerate() {
            match block.g("type").s() {
                "tool_use" if block.g("id").t() && !valid_tool_id(block.g("id")) => {
                    let id = sanitize_tool_id(block.g("id")).unwrap_or_else(|| generate_tool_call_id(i, k, block.g("name").s()));
                    block.set("id", id);
                }
                "tool_result" if block.g("tool_use_id").t() && !valid_tool_id(block.g("tool_use_id")) => {
                    let id = sanitize_tool_id(block.g("tool_use_id")).unwrap_or_else(|| generate_tool_call_id(i, k, ""));
                    block.set("tool_use_id", id);
                }
                _ => {}
            }
        }
    }
}
/// Ids of the tool calls an assistant message makes.
pub fn get_tool_call_ids(msg: &Value) -> Vec<Value> {
    if msg.g("role").s() != "assistant" {
        return vec![];
    }
    let calls = msg.g("tool_calls").arr().iter().map(|tc| tc.g("id"));
    let blocks = msg.g("content").arr().iter().filter(|b| b.g("type").s() == "tool_use").map(|b| b.g("id"));
    calls.chain(blocks).filter(|id| id.t()).cloned().collect()
}
pub fn has_tool_results(msg: &Value, ids: &[Value]) -> bool {
    if !msg.t() || ids.is_empty() {
        return false;
    }
    if msg.g("role").s() == "tool" && msg.g("tool_call_id").t() {
        return ids.contains(msg.g("tool_call_id"));
    }
    msg.g("role").s() == "user" && msg.g("content").arr().iter().any(|b| b.g("type").s() == "tool_result" && b.opt("tool_use_id").is_some_and(|id| ids.contains(id)))
}
pub fn extract_tool_names(tools: &Value) -> Vec<String> {
    tools.arr().iter().filter_map(|t| or(t.g("function").g("name"), t.g("name")).as_str()).filter(|n| !js::trim(n).is_empty()).map(String::from).collect()
}

const BAD_PREFIXES: [&str; 19] = [
    "functions.", "functions/", "functions_", "function.", "function/", "function_", "tools.", "tools/", "tools_", "tool.", "tool/", "tool_",
    "funcs.", "funcs/", "funcs_", "fn.", "fn/", "fn_", "mcp__",
];
const BARE_PREFIXES: [&str; 6] = ["functions", "function", "tools", "tool", "funcs", "fn"];
/// Correct a malformed tool name against the tools the client declared.
pub fn fuzzy_match_tool_name(candidate: &str, valid: &[String]) -> String {
    if candidate.is_empty() || valid.is_empty() || valid.iter().any(|v| v == candidate) {
        return candidate.to_string();
    }
    let lower = candidate.to_lowercase();
    let find = |name: &str| {
        let l = name.to_lowercase();
        valid.iter().find(|v| *v == name).or_else(|| valid.iter().find(|v| v.to_lowercase() == l)).filter(|v| !v.is_empty()).cloned()
    };
    if let Some(m) = valid.iter().find(|v| v.to_lowercase() == lower).filter(|v| !v.is_empty()) {
        return m.clone();
    }
    let (lc, ll) = (js::len(candidate), lower.as_str());
    for p in BAD_PREFIXES {
        if ll.starts_with(p) && lc > p.len() {
            if let Some(m) = find(&js::slice(candidate, p.len() as isize, None)) {
                return m;
            }
        }
    }
    for p in BARE_PREFIXES {
        if ll.starts_with(p) && lc > p.len() {
            let stripped = js::slice(candidate, p.len() as isize, None);
            if js::len(&stripped) >= 4 {
                if let Some(m) = find(&stripped) {
                    return m;
                }
            }
        }
    }
    if lc >= 4 {
        for name in valid {
            let ln = js::len(name);
            if ln < 4 || ln.abs_diff(lc) > (ln.min(lc) / 2).max(4) {
                continue;
            }
            let n = name.to_lowercase();
            if lower.contains(&n) || n.contains(&lower) {
                return name.clone();
            }
        }
    }
    candidate.to_string()
}
/// Insert empty tool results after an assistant turn whose calls got none.
pub fn fix_missing_tool_responses(body: &mut Value) {
    let Some(Value::Array(msgs)) = body.gm("messages") else { return };
    let msgs = std::mem::take(msgs);
    let missing: Vec<Vec<Value>> = msgs
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let ids = get_tool_call_ids(m);
            match msgs.get(i + 1) {
                Some(next) if !ids.is_empty() && next.t() && !has_tool_results(next, &ids) => ids,
                _ => vec![],
            }
        })
        .collect();
    let mut out = Vec::with_capacity(msgs.len());
    for (m, ids) in msgs.into_iter().zip(missing) {
        out.push(m);
        out.extend(ids.into_iter().map(|id| json!({ "role": "tool", "tool_call_id": id, "content": "" })));
    }
    body.set("messages", out);
}
/// Default `type: "custom"` on Claude tools that arrive without one.
pub fn default_claude_tool_type(tools: &Value) -> Value {
    match tools {
        Value::Array(a) => Value::Array(a.iter().map(|t| if t.g("type").t() { t.clone() } else { spread(t, &json!({ "type": "custom" })) }).collect()),
        _ => tools.clone(),
    }
}

// ── chunks (utils/streamHelpers.js) ─────────────────────────────────────────

/// Mint or reuse ids for streamed tool calls that open without one.
pub fn ensure_stream_tool_call_ids(chunk: &mut Value, seen: &mut Value) -> bool {
    let mut changed = false;
    for choice in items_mut(chunk, "choices") {
        let Some(delta) = choice.gm("delta") else { continue };
        for tc in items_mut(delta, "tool_calls") {
            if !tc.objlike() {
                continue;
            }
            let index = tc.opt("index").cloned();
            if tc.g("id").nes().is_some() {
                if let Some(i) = index {
                    map::set(seen, i, tc.g("id").clone());
                }
                continue;
            }
            let known = index.as_ref().and_then(|i| map::get(seen, i)).filter(|v| v.t()).cloned();
            let id = known.unwrap_or_else(|| fallback_tool_call_id(index.as_ref()).into());
            tc.set("id", id.clone());
            if let Some(i) = index {
                map::set(seen, i, id);
            }
            changed = true;
        }
    }
    changed
}
/// Client spelling for a tool name in one streamed Claude event.
pub fn restore_claude_tool_name(chunk: Value, names: &Value) -> Value {
    let block = chunk.g("content_block");
    if chunk.g("type").s() != "content_block_start" || block.g("type").s() != "tool_use" || !block.g("name").is_string() {
        return chunk;
    }
    let original = match map::get(names, block.g("name")) {
        Some(v) if v.t() => v.clone(),
        _ => match strip_ide_suffix(block.g("name").s()) {
            Some(n) => n.into(),
            None => return chunk,
        },
    };
    let mut chunk = chunk;
    chunk.gm("content_block").unwrap().set("name", original);
    chunk
}
/// The JS gateway drops a trailing `_ide` from tool names in Claude replies.
fn strip_ide_suffix(name: &str) -> Option<&str> {
    name.strip_suffix("_ide").filter(|n| !n.is_empty())
}
/// Same for the `content` of a complete Claude message.
pub fn restore_claude_tool_names(body: Value, names: &Value) -> Value {
    let mut body = body;
    for block in items_mut(&mut body, "content") {
        if block.g("type").s() != "tool_use" {
            continue;
        }
        let original = match map::get(names, block.g("name")) {
            Some(v) => Some(v.clone()),
            None => strip_ide_suffix(block.g("name").s()).map(Value::from),
        };
        if let Some(n) = original {
            block.set("name", n);
        }
    }
    body
}
/// `restoreToolNames(payload, map)`: undo wire renames in any response shape.
pub fn restore_tool_names(payload: &mut Value, names: &Value) {
    if map::size(names) == 0 {
        return;
    }
    fn fix(holder: &mut Value, names: &Value) {
        if let Some(n) = holder.g("name").as_str().and_then(|n| map::gets(names, n)).cloned() {
            holder.set("name", n);
        }
    }
    if let Value::Array(a) = payload {
        a.iter_mut().for_each(|p| restore_tool_names(p, names));
        return;
    }
    if payload.g("type").s() == "content_block_start" && payload.g("content_block").g("type").s() == "tool_use" {
        fix(payload.gm("content_block").unwrap(), names);
    }
    for b in items_mut(payload, "content") {
        if b.g("type").s() == "tool_use" {
            fix(b, names);
        }
    }
    for choice in items_mut(payload, "choices") {
        for holder in ["delta", "message"] {
            if let Some(h) = choice.gm(holder) {
                for call in items_mut(h, "tool_calls") {
                    if let Some(f) = call.gm("function") {
                        fix(f, names);
                    }
                }
            }
        }
    }
    for item in items_mut(payload, "output") {
        if item.g("type").s() == "function_call" {
            fix(item, names);
        }
    }
    if payload.g("item").g("type").s() == "function_call" {
        fix(payload.gm("item").unwrap(), names);
    }
}
pub fn has_valuable_content(chunk: &Value, format: &str) -> bool {
    let choice = chunk.g("choices").at(0);
    if format == "openai" && choice.g("delta").t() {
        let d = choice.g("delta");
        return d.g("content").t() || d.g("reasoning_content").t() || (d.g("tool_calls").t() && length(d.g("tool_calls")) > 0) || choice.g("finish_reason").t() || d.g("role").t();
    }
    if format == "claude" {
        let d = chunk.g("delta");
        return chunk.g("type").s() != "content_block_delta" || d.g("text").t() || d.g("thinking").t() || d.g("partial_json").t();
    }
    true
}
/// Replace placeholder completion ids some gateways send.
pub fn fix_invalid_id(parsed: &mut Value) -> bool {
    let id = parsed.g("id");
    if !id.t() || !(id.s() == "chat" || id.s() == "completion" || ((id.is_string() || id.is_array()) && js::length(id) < 8)) {
        return false;
    }
    let ext = parsed.g("extend_fields");
    let fallback = or(ext.g("requestId"), ext.g("traceId"));
    let fallback = if fallback.t() { js::to_string(fallback) } else { js::base36(now_ms() as u64) };
    parsed.set("id", format!("chatcmpl-{fallback}"));
    true
}
fn clean_usage_payload(p: &mut Value) {
    if !p.is_object() {
        return;
    }
    if p.opt("usage").is_some_and(Value::is_null) {
        p.del("usage");
    } else if p.g("usage").opt("perf_metrics").is_some_and(Value::is_null) {
        p.gm("usage").unwrap().del("perf_metrics");
    }
    if p.g("response").is_object() {
        clean_usage_payload(p.gm("response").unwrap());
    }
}
/// `formatSSE(data, format)`
pub fn format_sse(data: &Value, format: &str) -> String {
    if data.is_null() {
        return "data: null\n\n".into();
    }
    if data.g("done").t() {
        return "data: [DONE]\n\n".into();
    }
    if data.g("event").t() && data.g("data").t() {
        let mut d = data.g("data").clone();
        clean_usage_payload(&mut d);
        return format!("event: {}\ndata: {}\n\n", js::to_string(data.g("event")), js::stringify(&d));
    }
    let needs_cleaning = data.has("usage") || data.has("response");
    let body = if needs_cleaning {
        let mut d = data.clone();
        clean_usage_payload(&mut d);
        js::stringify(&d)
    } else {
        js::stringify(data)
    };
    if format == "claude" && data.g("type").t() {
        return format!("event: {}\ndata: {body}\n\n", js::to_string(data.g("type")));
    }
    format!("data: {body}\n\n")
}
/// `parseSSELine(line, format)`
pub fn parse_sse_line(line: &str, format: &str) -> Option<Value> {
    if line.is_empty() {
        return None;
    }
    if format == "ollama" || !line.starts_with('d') {
        let t = js::trim(line);
        return if t.starts_with('{') { js::parse_ok(t) } else { None };
    }
    let data = js::slice(line, 5, None);
    let data = js::trim(&data);
    if data == "[DONE]" {
        return Some(json!({ "done": true }));
    }
    js::parse_ok(data).filter(|v| !v.is_null())
}

// ── OpenAI shape (formats/openai.js, concerns/message.js, chunk.js) ─────────

/// Text-only parts become one string.
pub fn collapse_text_parts(parts: Vec<Value>, preserve_cache: bool) -> Value {
    let preserve = preserve_cache && parts.iter().any(|p| p.g("cache_control").t());
    if !preserve && parts.iter().all(|p| p.g("type").s() == "text") {
        let texts: Vec<Value> = parts.iter().map(|p| p.g("text").clone()).collect();
        return js::join(&texts, "\n").into();
    }
    Value::Array(parts)
}
fn empty_schema() -> Value {
    json!({ "type": "object", "properties": {} })
}
fn or_empty_schema(v: &Value) -> Value {
    if v.t() { v.clone() } else { empty_schema() }
}
/// `String(value || "")`
pub fn text_or_empty(v: &Value) -> String {
    if v.t() { js::to_string(v) } else { String::new() }
}
/// `filterToOpenAIFormat(body, { preserveCacheControl })`
pub fn filter_to_openai_format(body: &mut Value, keep_cache: bool) {
    let Some(Value::Array(messages)) = body.gm("messages") else { return };
    for msg in messages.iter_mut() {
        if msg.g("role").s() == "developer" {
            msg.set("role", "system");
        }
        if msg.g("role").s() == "tool" || (msg.g("role").s() == "assistant" && msg.g("tool_calls").t()) {
            continue;
        }
        let Value::Array(content) = msg.g("content") else { continue };
        let mut kept: Vec<Value> = content
            .iter()
            .filter(|b| {
                let t = b.g("type").s();
                VALID_OPENAI_CONTENT_TYPES.contains(&t) || t == "tool_result"
            })
            .map(|b| {
                let mut rest = omit(b, &["signature", "cache_control"]);
                if keep_cache && b.g("cache_control").t() {
                    rest.set("cache_control", b.g("cache_control").clone());
                }
                rest
            })
            .collect();
        if kept.is_empty() {
            kept.push(json!({ "type": "text", "text": "" }));
        }
        let cached = keep_cache && kept.iter().any(|b| b.g("cache_control").t());
        let content = if cached { Value::Array(kept) } else { collapse_text_parts(kept, false) };
        msg.set("content", content);
    }
    messages.retain(|msg| {
        if msg.g("role").s() == "tool" || (msg.g("role").s() == "assistant" && msg.g("tool_calls").t()) {
            return true;
        }
        match msg.g("content") {
            Value::String(s) => !js::trim(s).is_empty(),
            Value::Array(a) => a.iter().any(|b| b.g("type").s() != "text" || !js::trim(b.g("text").s()).is_empty()),
            _ => true,
        }
    });
    if let Value::Array(tools) = body.g("tools") {
        if tools.is_empty() {
            body.del("tools");
        } else {
            let mut out = Vec::with_capacity(tools.len());
            for tool in tools {
                if tool.g("type").s() == "function" && tool.g("function").t() {
                    out.push(tool.clone());
                } else if tool.g("name").t() && (tool.g("input_schema").t() || tool.g("description").t()) {
                    out.push(json!({ "type": "function", "function": {
                        "name": tool.g("name"), "description": text_or_empty(tool.g("description")), "parameters": or_empty_schema(tool.g("input_schema")),
                    }}));
                } else if let Value::Array(fns) = tool.g("functionDeclarations") {
                    out.extend(fns.iter().map(|f| {
                        json!({ "type": "function", "function": obj! {
                            "name": U(f.opt("name")), "description": text_or_empty(f.g("description")), "parameters": or_empty_schema(f.g("parameters")),
                        }})
                    }));
                } else if let Value::Array(nested) = tool {
                    out.extend(nested.iter().cloned());
                } else {
                    out.push(tool.clone());
                }
            }
            body.set("tools", out);
        }
    }
    let choice = body.g("tool_choice");
    if choice.objlike() {
        let next = match choice.g("type").s() {
            "auto" => Some("auto".into()),
            "any" => Some("required".into()),
            "tool" if choice.g("name").t() => Some(json!({ "type": "function", "function": { "name": choice.g("name") } })),
            _ => None,
        };
        if let Some(c) = next {
            body.set("tool_choice", c);
        }
    }
}
/// `adjustMaxTokens(body, ceiling)`
pub fn adjust_max_tokens(body: &Value, ceiling: f64) -> Value {
    let mut max = if body.g("max_tokens").t() { body.g("max_tokens").clone() } else { js::n(DEFAULT_MAX_TOKENS) };
    if !body.g("tools").arr().is_empty() && js::to_number(&max) < DEFAULT_MIN_TOKENS {
        max = js::n(DEFAULT_MIN_TOKENS);
    }
    let budget = body.g("thinking").g("budget_tokens");
    if budget.t() && js::to_number(&max) <= js::to_number(budget) {
        max = js::n(js::to_number(budget) + 1024.0);
    }
    if js::to_number(&max) > ceiling {
        max = js::n(ceiling);
    }
    max
}
/// `buildChunk({ id, created, model }, delta, finishReason)`
pub fn build_chunk(id: impl Into<Value>, created: impl Into<Value>, model: Option<&Value>, delta: Value, finish: impl Into<Value>) -> Value {
    obj! {
        "id": id, "object": "chat.completion.chunk", "created": created, "model": U(model),
        "choices": json!([{ "index": 0, "delta": delta, "finish_reason": finish.into() }]),
    }
}

// ── reasoning, finish reasons, usage ────────────────────────────────────────

pub fn reasoning_delta(text: &Value, with_role: bool) -> Value {
    if with_role { json!({ "role": "assistant", "reasoning_content": text }) } else { json!({ "reasoning_content": text }) }
}
/// First reasoning text a delta or message carries, whatever the field name.
pub fn extract_reasoning_text(d: &Value) -> String {
    for k in ["reasoning_content", "reasoning"] {
        if let Some(s) = d.g(k).nes() {
            return s.to_string();
        }
    }
    d.g("reasoning_details").arr().iter().map(|x| if let Value::String(s) = x { s.clone() } else { text_or_empty(or(x.g("text"), x.g("content"))) }).collect()
}
pub fn lift_reasoning_aliases(delta: &mut Value) {
    if delta.g("reasoning_content").nes().is_none() && delta.objlike() {
        let text = extract_reasoning_text(delta);
        if !text.is_empty() {
            delta.set("reasoning_content", text);
        }
    }
}
/// `toOpenAIFinish(reason, format)`
pub fn to_openai_finish(reason: &Value, format: &str) -> Value {
    let r = reason.s();
    match format {
        "claude" => match r {
            "max_tokens" => "length",
            "tool_use" => "tool_calls",
            "refusal" => "content_filter",
            _ => "stop",
        }
        .into(),
        "commandcode" => match r {
            "tool-calls" | "tool_use" => "tool_calls".into(),
            "content-filter" => "content_filter".into(),
            "error" => "stop".into(),
            _ if reason.t() => reason.clone(),
            _ => "stop".into(),
        },
        "gemini" => match js::to_string(reason).to_uppercase().as_str() {
            "MAX_TOKENS" => "length",
            "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" => "content_filter",
            _ => "stop",
        }
        .into(),
        "kiro" | "ollama" => match r {
            "tool_calls" | "tool_use" => "tool_calls",
            "length" | "max_tokens" => "length",
            _ => "stop",
        }
        .into(),
        _ if reason.t() => reason.clone(),
        _ => "stop".into(),
    }
}
/// `fromOpenAIFinish(reason, "claude")`
pub fn to_claude_stop(reason: &Value) -> &'static str {
    match reason.s() {
        "length" => "max_tokens",
        "tool_calls" => "tool_use",
        "content_filter" => "refusal",
        _ => "end_turn",
    }
}
#[derive(Default)]
pub struct Usage {
    pub prompt: f64,
    pub completion: f64,
    pub total: f64,
    pub cached: f64,
    pub cache_creation: f64,
    pub reasoning: f64,
}
/// `buildUsage(...)`
pub fn build_usage(u: Usage) -> Value {
    let mut out = json!({ "prompt_tokens": js::n(u.prompt), "completion_tokens": js::n(u.completion), "total_tokens": js::n(u.total) });
    if u.cached > 0.0 || u.cache_creation > 0.0 {
        let mut d = obj! {};
        if u.cached > 0.0 {
            d.set("cached_tokens", js::n(u.cached));
        }
        if u.cache_creation > 0.0 {
            d.set("cache_creation_tokens", js::n(u.cache_creation));
        }
        out.set("prompt_tokens_details", d);
    }
    if u.reasoning > 0.0 {
        out.set("completion_tokens_details", json!({ "reasoning_tokens": js::n(u.reasoning) }));
    }
    out
}
/// `toOpenAIUsage(raw, kind)`
pub fn to_openai_usage(raw: &Value, kind: &str) -> Value {
    if !raw.objlike() {
        return Value::Null;
    }
    let n = |k: &str| raw.g(k).num().unwrap_or(0.0);
    let u = match kind {
        "claude" => {
            let (read, create, output) = (n("cache_read_input_tokens"), n("cache_creation_input_tokens"), n("output_tokens"));
            let prompt = n("input_tokens") + read + create;
            Usage { prompt, completion: output, total: prompt + output, cached: read, cache_creation: create, ..Default::default() }
        }
        "gemini" => {
            let (prompt, thoughts, total) = (n("promptTokenCount"), n("thoughtsTokenCount"), n("totalTokenCount"));
            let mut candidates = n("candidatesTokenCount");
            if candidates == 0.0 && total > 0.0 {
                candidates = (total - prompt - thoughts).max(0.0);
            }
            Usage { prompt, completion: candidates + thoughts, total, cached: n("cachedContentTokenCount"), reasoning: thoughts, ..Default::default() }
        }
        "kiro" => {
            let (input, output) = (n("inputTokens"), n("outputTokens"));
            let cached = [n("cache_read_input_tokens"), n("cachedTokens"), n("cached_tokens")].into_iter().find(|v| *v != 0.0).unwrap_or(0.0);
            Usage { prompt: input, completion: output, total: input + output, cached, cache_creation: n("cache_creation_input_tokens"), ..Default::default() }
        }
        "ollama" => {
            let (input, output) = (n("prompt_eval_count"), n("eval_count"));
            Usage { prompt: input, completion: output, total: input + output, cached: n("prompt_eval_cached_count"), ..Default::default() }
        }
        "commandcode" => {
            let (input, output) = (n("inputTokens"), n("outputTokens"));
            let d = |k: &str| raw.g("inputTokenDetails").g(k).num().unwrap_or(0.0);
            let total = raw.g("totalTokens").num().unwrap_or(input + output);
            Usage { prompt: input, completion: output, total, cached: d("cacheReadTokens"), cache_creation: d("cacheWriteTokens"), ..Default::default() }
        }
        _ => return Value::Null,
    };
    build_usage(u)
}

/// `openAICompletionToClaudeMessage(body, model)`
pub fn openai_completion_to_claude_message(body: &Value, model: &Value) -> Value {
    let choice = body.g("choices").at(0);
    if !choice.t() {
        return body.clone();
    }
    let message = choice.g("message");
    let mut content: Vec<Value> = vec![];
    let reasoning = extract_reasoning_text(message);
    let extra = [message.g("reasoning_content"), message.g("provider_specific_fields").g("reasoning_content")];
    if !reasoning.is_empty() {
        content.push(json!({ "type": "thinking", "thinking": reasoning }));
    } else if let Some(r) = extra.into_iter().find(|v| v.t()) {
        content.push(json!({ "type": "thinking", "thinking": r }));
    }
    if let Some(t) = message.g("content").nes() {
        content.push(json!({ "type": "text", "text": t }));
    }
    for tc in message.g("tool_calls").arr() {
        let f = tc.g("function");
        let args = or(f.g("arguments"), tc.g("arguments"));
        let input = match args {
            a if !a.t() => json!({}),
            a if a.objlike() => a.clone(),
            a => js::parse_ok(&js::to_string(a)).unwrap_or_else(|| json!({})),
        };
        let name = or(f.g("name"), tc.g("name"));
        content.push(json!({
            "type": "tool_use",
            "id": if tc.g("id").t() { tc.g("id").clone() } else { format!("toolu_{}_{}", now_ms(), content.len()).into() },
            "name": if name.t() { name.clone() } else { "".into() },
            "input": input,
        }));
    }
    if content.is_empty() {
        content.push(json!({ "type": "text", "text": "" }));
    }
    let u = body.g("usage");
    let first = |a: &str, b: &str| [u.g(a), u.g(b)].into_iter().find(|v| !v.is_null()).cloned().unwrap_or(json!(0));
    let mut usage = json!({ "input_tokens": first("prompt_tokens", "input_tokens"), "output_tokens": first("completion_tokens", "output_tokens") });
    let cached = u.g("prompt_tokens_details").g("cached_tokens");
    if cached.t() {
        usage.set("cache_read_input_tokens", cached.clone());
    }
    let r = u.g("completion_tokens_details").g("reasoning_tokens");
    if r.t() {
        let sum = js::to_number(usage.g("output_tokens")) + js::to_number(r);
        usage.set("output_tokens", js::n(sum));
    }
    let id = text_or_empty(body.g("id"));
    let id = id.strip_prefix("chatcmpl-").unwrap_or(&id);
    let id = if id.is_empty() { now_ms().to_string() } else { id.to_string() };
    let model = [model, body.g("model")].into_iter().find(|m| m.t()).cloned().unwrap_or("unknown".into());
    json!({
        "id": format!("msg_{id}"), "type": "message", "role": "assistant", "model": model, "content": content,
        "stop_reason": to_claude_stop(choice.g("finish_reason")), "stop_sequence": null, "usage": usage,
    })
}

// ── images (concerns/image.js) ──────────────────────────────────────────────

pub fn encode_data_uri(mime: Option<&Value>, data: Option<&Value>) -> String {
    format!("data:{};base64,{}", js::opt_to_string(mime), js::opt_to_string(data))
}
/// `parseDataUri(url)` → `(mimeType, base64)`
pub fn parse_data_uri(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("data:")?;
    let (mime, data) = rest.split_once(';')?;
    let data = data.strip_prefix("base64,")?;
    (!mime.is_empty() && !data.is_empty()).then_some((mime, data))
}

// ── modalities (concerns/modality.js) ───────────────────────────────────────

fn placeholder(cap: &str, last: bool) -> &'static str {
    match (cap, last) {
        ("vision", true) => "[image omitted: model has no vision support]",
        ("audioInput", true) => "[audio omitted: model has no audio support]",
        (_, true) => "[file omitted: model has no document support]",
        ("vision", false) => "[Previous image omitted from context.]",
        ("audioInput", false) => "[Previous audio omitted from context.]",
        (_, false) => "[Previous file omitted from context.]",
    }
}
fn cap_for_mime(m: &str) -> Option<&'static str> {
    match m {
        _ if m.starts_with("image/") => Some("vision"),
        _ if m.starts_with("audio/") => Some("audioInput"),
        "application/pdf" => Some("pdf"),
        _ => None,
    }
}
fn strip_blocks(list: &mut Vec<Value>, caps: &Value, last: bool, cap_of: impl Fn(&Value) -> Option<&'static str>, note: impl Fn(&str) -> Value) {
    let mut removed: Vec<&str> = vec![];
    list.retain(|b| match cap_of(b) {
        Some(c) if caps.g(c) == &Value::Bool(false) => {
            if !removed.contains(&c) {
                removed.push(c);
            }
            false
        }
        _ => true,
    });
    list.extend(removed.into_iter().map(|c| note(placeholder(c, last))));
}
fn text_block(t: &str) -> Value {
    json!({ "type": "text", "text": t })
}
/// Replace content the model cannot read with a short note.
pub fn strip_unsupported_modalities(body: &mut Value, format: &str, caps: &Value) -> bool {
    let off = |k: &str| caps.g(k) == &Value::Bool(false);
    if !body.t() || !caps.t() || !(off("vision") || off("audioInput") || off("pdf")) {
        return false;
    }
    let gemini = |contents: &mut [Value]| {
        let n = contents.len();
        for (i, c) in contents.iter_mut().enumerate() {
            if let Some(Value::Array(parts)) = c.gm("parts") {
                let cap = |p: &Value| cap_for_mime(or(p.g("inlineData").g("mimeType"), p.g("fileData").g("mimeType")).s());
                strip_blocks(parts, caps, i + 1 == n, cap, |t| json!({ "text": t }));
            }
        }
    };
    match format {
        "claude" => {
            let msgs = items_mut(body, "messages");
            let n = msgs.len();
            for (i, m) in msgs.iter_mut().enumerate() {
                if let Some(Value::Array(c)) = m.gm("content") {
                    let cap = |b: &Value| match b.g("type").s() {
                        "image" => Some("vision"),
                        "document" => Some("pdf"),
                        _ => None,
                    };
                    strip_blocks(c, caps, i + 1 == n, cap, text_block);
                }
            }
        }
        "openai-responses" | "openai-response" | "codex" => {
            let items = items_mut(body, "input");
            let n = items.len();
            for (i, it) in items.iter_mut().enumerate() {
                if let Some(Value::Array(c)) = it.gm("content") {
                    let cap = |b: &Value| match b.g("type").s() {
                        "input_image" => Some("vision"),
                        "input_file" => Some("pdf"),
                        _ => None,
                    };
                    strip_blocks(c, caps, i + 1 == n, cap, |t| json!({ "type": "input_text", "text": t }));
                }
            }
        }
        "gemini" | "gemini-cli" | "vertex" => gemini(items_mut(body, "contents")),
        "antigravity" => {
            if let Some(r) = body.gm("request") {
                gemini(items_mut(r, "contents"));
            }
        }
        _ => {
            let msgs = items_mut(body, "messages");
            let n = msgs.len();
            for (i, m) in msgs.iter_mut().enumerate() {
                if off("vision") {
                    m.del("images");
                    for k in ["experimental_attachments", "attachments"] {
                        if let Some(Value::Array(a)) = m.gm(k) {
                            a.retain(|a| !or(a.g("contentType"), a.g("mediaType")).s().starts_with("image/") && !a.g("url").s().starts_with("data:image/"));
                        }
                    }
                }
                if let Some(Value::Array(c)) = m.gm("content") {
                    let cap = |b: &Value| match b.g("type").s() {
                        "image_url" | "image" => Some("vision"),
                        "input_audio" | "audio_url" => Some("audioInput"),
                        "file" => Some("pdf"),
                        _ => None,
                    };
                    strip_blocks(c, caps, i + 1 == n, cap, text_block);
                }
            }
        }
    }
    true
}

// ── per-provider parameter rules (concerns/paramSupport.js) ─────────────────

fn drop_keys(b: &mut Value, keys: &[&str]) {
    for k in keys {
        b.del(k);
    }
}
fn clamp_output(provider: &str, model: &str, body: &mut Value, cap: Option<f64>) {
    let model_max = capabilities(provider, model).g("maxOutput").num().filter(|m| *m > 0.0);
    let Some(ceiling) = [model_max, cap].into_iter().flatten().reduce(f64::min) else { return };
    for k in ["max_tokens", "max_completion_tokens", "max_output_tokens"] {
        if body.g(k).num().is_some_and(|v| v > ceiling) {
            body.set(k, js::n(ceiling));
        }
    }
}
/// `stripUnsupportedParams(provider, model, body)`
pub fn strip_unsupported_params(provider: &str, model: &str, body: &mut Value) {
    if model.is_empty() || !body.objlike() {
        return;
    }
    let is = |re: &vr_core::re::JsRegex| re.test(model);
    let claude = is(jsre!("claude", "i"));
    if claude {
        body.del("temperature");
    }
    match provider {
        "github" => {
            if is(jsre!(r"gpt-5\.4", "i")) {
                body.del("temperature");
            }
            if claude && !is(jsre!(r"claude.*(opus|sonnet).*4\.6", "i")) {
                drop_keys(body, &["thinking", "reasoning_effort"]);
            }
        }
        "kimchi" => {
            drop_keys(body, &["top_p", "presence_penalty", "frequency_penalty"]);
            if is(jsre!(r"kimi-k2\.(5|7)", "i")) {
                body.del("temperature");
            }
            if !is(jsre!("(kimi|minimax)", "i")) {
                drop_keys(body, &["reasoning_effort", "reasoning"]);
            }
        }
        "cloudflare-ai" => {
            for msg in items_mut(body, "messages") {
                if let Value::Array(c) = msg.g("content") {
                    let text: String = c.iter().filter(|b| b.g("type").s() == "text").map(|b| b.g("text").s()).collect();
                    msg.set("content", text);
                }
            }
        }
        "volcengine-ark" => {
            if is(jsre!("glm-5", "i")) {
                clamp_output(provider, model, body, None);
            }
            if is(jsre!("kimi", "i")) {
                clamp_output(provider, model, body, Some(32768.0));
            }
        }
        "groq" | "mistral" | "cerebras" => {
            for msg in items_mut(body, "messages") {
                if msg.g("role").s() == "assistant" {
                    drop_keys(msg, &["reasoning_content", "reasoning", "reasoning_details"]);
                }
            }
        }
        "nvidia" => {
            drop_keys(body, &["client_metadata", "prompt_cache_key", "service_tier", "anthropic_beta", "thinking_budget", "user_id", "custom_field"]);
            for msg in items_mut(body, "messages") {
                if msg.g("role").s() != "assistant" {
                    continue;
                }
                let Some(from) = msg.opt("reasoning").cloned() else { continue };
                let blank = match msg.g("reasoning_content") {
                    Value::Null => true,
                    Value::String(s) => js::trim(s).is_empty(),
                    _ => false,
                };
                if blank {
                    msg.set("reasoning_content", from);
                }
                msg.del("reasoning");
            }
        }
        "opencode-go" if is(jsre!("^deepseek", "i")) => {
            body.del("response_format");
        }
        "openai" => {
            if let Some(v) = body.opt("max_tokens").cloned() {
                if !body.has("max_completion_tokens") {
                    body.set("max_completion_tokens", v);
                }
                body.del("max_tokens");
            }
        }
        _ => {}
    }
}
