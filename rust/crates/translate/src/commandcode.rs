//! Port of `request/openai-to-commandcode.js` and
//! `response/commandcode-to-openai.js` (AI SDK v5 NDJSON events).

use crate::concerns::*;
use crate::openai_claude::post_increment;
use vr_core::js::{self, *};
use vr_core::obj;

fn session_uuid(session: &Value) -> String {
    if !session.t() {
        return js::uuid();
    }
    let h = js::sha256_hex(js::to_utf8(&js::to_string(session)).as_bytes());
    let variant = (u8::from_str_radix(&h[16..17], 16).unwrap() & 0x3) | 0x8;
    format!("{}-{}-4{}-{variant:x}{}-{}", &h[..8], &h[8..12], &h[13..16], &h[17..20], &h[20..32])
}
fn flatten_text(content: &Value) -> String {
    match content {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().filter_map(|p| p.as_str().or(p.g("text").as_str())).collect::<Vec<_>>().join("\n"),
        c => js::to_string(c),
    }
}
fn native_image(part: &Value) -> Option<Value> {
    let image = |url: String, mime: Value| Some(json!({ "type": "image", "image": url, "mimeType": mime }));
    match part.g("type").s() {
        "image_url" => {
            let i = part.g("image_url");
            let (mime, data) = parse_data_uri(if i.is_string() { i.s() } else { i.g("url").s() })?;
            image(format!("data:{mime};base64,{data}"), mime.into())
        }
        "image" => {
            let inline = part.g("image").s();
            if inline.starts_with("data:") {
                let mime = if part.g("mimeType").t() { part.g("mimeType").clone() } else { parse_data_uri(inline).map_or("image/png", |(m, _)| m).into() };
                return image(inline.into(), mime);
            }
            let source = part.g("source");
            if source.g("type").s() != "base64" || !source.g("data").is_string() {
                return None;
            }
            let mime = if source.g("media_type").t() { source.g("media_type").clone() } else { "image/png".into() };
            image(encode_data_uri(Some(&mime), source.opt("data")), mime)
        }
        _ => None,
    }
}
fn content_blocks(content: &Value) -> Vec<Value> {
    let text = |t: String| json!({ "type": "text", "text": t });
    let Value::Array(parts) = content else { return vec![text(flatten_text(content))] };
    let mut blocks = vec![];
    for part in parts {
        if let Value::String(s) = part {
            blocks.push(text(s.clone()));
        } else if let Some(img) = native_image(part) {
            blocks.push(img);
        } else if let Value::String(s) = part.g("text") {
            blocks.push(text(s.clone()));
        }
    }
    if blocks.is_empty() {
        blocks.push(text(String::new()));
    }
    blocks
}
fn tool_input(v: &Value) -> Value {
    let Value::String(s) = v else { return if v.is_null() { json!({}) } else { v.clone() } };
    let t = js::trim(s);
    if t.is_empty() {
        return json!({});
    }
    match js::parse_ok(t) {
        Some(p) if p.objlike() => p,
        Some(p) => json!({ "value": p }),
        None => json!({ "raw": s }),
    }
}
/// `openaiToCommandCodeRequest(model, body, stream, credentials)`
pub fn openai_to_commandcode_request(model: &str, body: &Value, stream: bool, session: &Value) -> Value {
    let list = body.g("messages").arr();
    let mut names = map::new();
    for tc in list.iter().filter(|m| m.g("role").s() == "assistant").flat_map(|m| m.g("tool_calls").arr()) {
        let name = or(tc.g("function").g("name"), tc.g("name"));
        if tc.g("id").t() && name.t() {
            map::set(&mut names, tc.g("id").clone(), name.clone());
        }
    }
    let or_empty = |v: &Value| if v.t() { v.clone() } else { "".into() };
    let mut system: Vec<String> = vec![];
    let mut messages: Vec<Value> = vec![];
    for m in list.iter().filter(|m| m.t()) {
        match m.g("role").s() {
            "system" => system.extend(Some(flatten_text(m.g("content"))).filter(|t| !t.is_empty())),
            "tool" => {
                let error = m.g("is_error").t() || m.g("status").s() == "error";
                let id = m.g("tool_call_id");
                let name = [m.g("name"), if id.t() { map::get(&names, id).unwrap_or(&NULL) } else { &NULL }].into_iter().find(|v| v.t()).cloned();
                let output = json!({ "type": if error { "error-text" } else { "text" }, "value": flatten_text(m.g("content")) });
                messages.push(json!({ "role": "tool", "content": [{
                    "type": "tool-result", "toolCallId": or_empty(id), "toolName": name.unwrap_or("unknown".into()), "output": output,
                }]}));
            }
            "assistant" => {
                let mut blocks = vec![];
                let reasoning = [m.g("reasoning_content"), m.g("thought"), m.g("reasoning")].into_iter().find(|v| v.t()).unwrap_or(&NULL);
                if !js::trim(reasoning.s()).is_empty() {
                    blocks.push(json!({ "type": "reasoning", "text": reasoning }));
                }
                let text = flatten_text(m.g("content"));
                if !text.is_empty() {
                    blocks.push(json!({ "type": "text", "text": text }));
                }
                for tc in m.g("tool_calls").arr() {
                    let f = tc.g("function");
                    blocks.push(json!({
                        "type": "tool-call", "toolCallId": or_empty(tc.g("id")), "toolName": or_empty(or(f.g("name"), tc.g("name"))),
                        "input": tool_input(nullish(f.g("arguments"), tc.g("input"))),
                    }));
                }
                if blocks.is_empty() {
                    blocks.push(json!({ "type": "text", "text": "" }));
                }
                messages.push(json!({ "role": "assistant", "content": blocks }));
            }
            _ => messages.push(json!({ "role": "user", "content": content_blocks(m.g("content")) })),
        }
    }
    let first = |keys: &[&str], d: Value| keys.iter().map(|k| body.g(k)).find(|v| !v.is_null()).cloned().unwrap_or(d);
    let mut params = json!({
        "model": model, "messages": messages, "stream": stream,
        "max_tokens": first(&["max_tokens", "max_output_tokens"], js::n(DEFAULT_MAX_TOKENS)), "temperature": first(&["temperature"], js::n(0.3)),
    });
    if !system.is_empty() {
        params.set("system", system.join("\n\n"));
    }
    let tools: Vec<Value> = body
        .g("tools")
        .arr()
        .iter()
        .filter_map(|t| {
            let f = t.g("function");
            let (from, schema) = if t.g("type").s() == "function" && f.t() {
                (f, if f.g("parameters").t() { f.g("parameters").clone() } else { json!({ "type": "object" }) })
            } else {
                let schema = or(t.g("input_schema"), t.g("parameters"));
                if !t.g("name").t() || !schema.t() {
                    return None;
                }
                (t, schema.clone())
            };
            Some(obj! { "name": U(from.opt("name")), "description": U(from.opt("description")), "input_schema": schema })
        })
        .collect();
    if !tools.is_empty() {
        params.set("tools", tools);
    }
    if !body.g("top_p").is_null() {
        params.set("top_p", body.g("top_p").clone());
    }
    let effort = nullish(nullish(body.g("reasoning_effort"), body.g("output_config").g("effort")), body.g("reasoning").g("effort"));
    if effort.nes().is_some() {
        params.set("reasoning_effort", effort.clone());
    }
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        os => os,
    };
    let cwd = std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    json!({
        "threadId": session_uuid(session), "memory": null, "taste": null, "skills": null, "permissionMode": "standard",
        "config": {
            "workingDir": cwd, "date": &js::iso_now()[..10], "environment": platform, "structure": [], "isGitRepo": false,
            "currentBranch": "", "mainBranch": "", "gitStatus": "", "recentCommits": [],
        },
        "params": params,
    })
}

fn chunk_of(state: &Value, delta: Value, finish: impl Into<Value>) -> Value {
    build_chunk(state.g("responseId").clone(), state.g("created").clone(), state.opt("model"), delta, finish)
}
fn with_role(state: &mut Value, delta: Value) -> Value {
    let first = state.g("chunkIndex").num() == Some(0.0);
    post_increment(state, "chunkIndex");
    let delta = if first { spread(&json!({ "role": "assistant" }), &delta) } else { delta };
    chunk_of(state, delta, Value::Null)
}
/// `commandCodeToOpenAIResponse(chunk, state)`; `Err` carries an upstream
/// error event, which ends the stream.
pub fn commandcode_to_openai_response(chunk: &Value, state: &mut Value) -> Result<Option<Vec<Value>>, String> {
    if chunk.g("object").s() == "chat.completion.chunk" {
        return Ok(Some(vec![chunk.clone()]));
    }
    let parsed;
    let event = match chunk {
        Value::String(line) => {
            let line = js::trim(line);
            let json = line.strip_prefix("data:").map_or(line, js::trim);
            parsed = js::parse_ok(json).unwrap_or(Value::Null);
            &parsed
        }
        c => c,
    };
    if !event.objlike() || !event.g("type").t() {
        return Ok(None);
    }
    if !state.g("responseId").t() {
        let model = [state.g("model"), event.g("model")].into_iter().find(|m| m.t()).cloned().unwrap_or("commandcode".into());
        state.set("responseId", format!("chatcmpl-{}", now_ms()));
        state.set("created", now_s());
        state.set("model", model);
        state.set("chunkIndex", 0);
        state.set("toolIndex", 0);
        state.set("toolIndexById", map::new());
        state.set("openTools", map::new_set());
        state.set("openText", false);
        state.set("finishReason", Value::Null);
        state.set("usage", Value::Null);
    }
    if event.g("type").s().starts_with("tool-") && !state.has("toolIndexById") {
        // A Responses client brings its own `responseId`; the JS version then
        // never creates these and breaks on the first tool call.
        state.set("toolIndex", 0);
        state.set("toolIndexById", map::new());
        state.set("openTools", map::new_set());
    }
    let or_empty = |v: &Value| if v.t() { v.clone() } else { "".into() };
    let call = |idx: &Value, id: &Value, args: Value| {
        json!({ "tool_calls": [{ "index": idx, "id": id, "type": "function", "function": { "name": or_empty(event.g("toolName")), "arguments": args } }] })
    };
    let mut out = vec![];
    match event.g("type").s() {
        "text-delta" => {
            let text = or(event.g("text"), event.g("delta"));
            if text.t() {
                let c = with_role(state, json!({ "content": text }));
                state.set("openText", true);
                out.push(c);
            }
        }
        "reasoning-delta" if event.g("text").t() => {
            let first = state.g("chunkIndex").num() == Some(0.0);
            post_increment(state, "chunkIndex");
            out.push(chunk_of(state, reasoning_delta(event.g("text"), first), Value::Null));
        }
        "tool-input-start" => {
            let id = or(event.g("id"), event.g("toolCallId"));
            let id = if id.t() { id.clone() } else { fallback_tool_call_id(state.opt("toolIndex")).into() };
            let idx = match map::get(state.g("toolIndexById"), &id).filter(|v| !v.is_null()) {
                Some(i) => i.clone(),
                None => {
                    let i = post_increment(state, "toolIndex");
                    map::set(state.gm("toolIndexById").unwrap(), id.clone(), i.clone());
                    i
                }
            };
            if let Some(open) = state.gm("openTools") {
                map::set_add(open, id.clone());
            }
            out.push(with_role(state, call(&idx, &id, "".into())));
        }
        "tool-input-delta" => {
            let id = or(event.g("id"), event.g("toolCallId"));
            if let Some(idx) = map::get(state.g("toolIndexById"), id).filter(|v| !v.is_null()) {
                let args = or_empty(or(event.g("delta"), event.g("inputTextDelta")));
                out.push(chunk_of(state, json!({ "tool_calls": [{ "index": idx, "function": { "arguments": args } }] }), Value::Null));
            }
        }
        "tool-call" if !map::has(state.g("toolIndexById"), event.g("toolCallId")) => {
            let id = event.g("toolCallId");
            let idx = post_increment(state, "toolIndex");
            map::set(state.gm("toolIndexById").unwrap(), id.clone(), idx.clone());
            let args = match event.g("input") {
                Value::String(s) => s.clone(),
                Value::Null => "{}".into(),
                v => js::stringify(v),
            };
            let mut delta = call(&idx, id, args.into());
            if !event.has("toolCallId") {
                delta.gm("tool_calls").unwrap()[0].del("id");
            }
            out.push(with_role(state, delta));
        }
        "finish-step" => {
            state.set("finishReason", to_openai_finish(event.g("finishReason"), "commandcode"));
            if event.g("usage").t() {
                state.set("usage", event.g("usage").clone());
            }
        }
        "finish" => {
            let finish = if state.g("finishReason").t() { state.g("finishReason").clone() } else { to_openai_finish(event.g("finishReason"), "commandcode") };
            let mut last = chunk_of(state, json!({}), finish);
            let usage = to_openai_usage(or(event.g("totalUsage"), state.g("usage")), "commandcode");
            if usage.t() {
                last.set("usage", usage);
            }
            out.push(last);
        }
        "error" => {
            let e = nullish(event.g("error"), event.g("message"));
            let text = match e {
                Value::String(s) => s.clone(),
                Value::Null => "unknown".into(),
                e => js::stringify(e),
            };
            return Err(format!("[CommandCode error: {text}]"));
        }
        _ => {}
    }
    Ok((!out.is_empty()).then_some(out))
}
