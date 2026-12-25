//! Port of `request/openai-to-ollama.js` and `response/ollama-to-openai.js`.

use crate::concerns::*;
use vr_core::js::{self, *};
use vr_core::obj;

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(a) => {
            let texts: Vec<Value> = a.iter().filter(|b| b.g("type").s() == "text" && b.g("text").t()).map(|b| b.g("text").clone()).collect();
            js::join(&texts, "\n")
        }
        _ => String::new(),
    }
}
fn images_of(content: &Value) -> Vec<Value> {
    let urls = content.arr().iter().filter(|b| b.g("type").s() == "image_url").map(|b| b.g("image_url"));
    urls.filter_map(|i| parse_data_uri(if i.is_string() { i.s() } else { i.g("url").s() })).map(|(_, data)| data.into()).collect()
}
fn normalize_messages(messages: &[Value]) -> Vec<Value> {
    let mut names = map::new();
    for tc in messages.iter().filter(|m| m.g("role").s() == "assistant").flat_map(|m| m.g("tool_calls").arr()) {
        if tc.g("id").t() && tc.g("function").g("name").t() {
            map::set(&mut names, tc.g("id").clone(), tc.g("function").g("name").clone());
        }
    }
    let mut out = vec![];
    for msg in messages {
        let role = msg.g("role").s();
        let content = text_of(msg.g("content"));
        if role == "tool" {
            if !content.is_empty() {
                let known = map::get(&names, msg.g("tool_call_id")).filter(|v| v.t()).unwrap_or(msg.g("name"));
                let name = if known.t() { known.clone() } else { "unknown_tool".into() };
                out.push(json!({ "role": "tool", "tool_name": name, "content": content }));
            }
        } else if role == "assistant" && msg.g("tool_calls").t() {
            let calls: Vec<Value> = msg
                .g("tool_calls")
                .arr()
                .iter()
                .map(|tc| {
                    let f = tc.g("function");
                    let args = match f.g("arguments") {
                        Value::String(s) => js::parse_ok(if s.is_empty() { "{}" } else { s }).unwrap_or_else(|| json!({})),
                        a if a.t() => a.clone(),
                        _ => json!({}),
                    };
                    let index = if tc.g("index").t() { tc.g("index").clone() } else { json!(0) };
                    let name = if f.g("name").t() { f.g("name").clone() } else { "".into() };
                    json!({ "type": "function", "function": { "index": index, "name": name, "arguments": args } })
                })
                .collect();
            out.push(json!({ "role": "assistant", "content": content, "tool_calls": calls }));
        } else if !content.is_empty() || role == "assistant" {
            let images = images_of(msg.g("content"));
            out.push(obj! { "role": U(msg.opt("role")), "content": content, "images": M((!images.is_empty()).then(|| images.into())) });
        }
    }
    out
}
/// `openaiToOllamaRequest(model, body, stream)`
pub fn openai_to_ollama_request(model: &str, body: &Value, stream: bool) -> Value {
    let messages = match body.g("messages") {
        Value::Array(m) => Some(Value::Array(normalize_messages(m))),
        _ => body.opt("messages").cloned(),
    };
    let options = obj! { "temperature": U(body.opt("temperature")), "num_predict": U(body.opt("max_tokens")), "top_p": U(body.opt("top_p")) };
    let options = options.as_object().is_some_and(|m| !m.is_empty()).then_some(options);
    obj! {
        "model": model, "messages": M(messages), "stream": stream, "options": M(options),
        "tools": U(body.opt("tools").filter(|t| t.is_array())), "tool_choice": U(body.opt("tool_choice").filter(|t| t.t())),
    }
}

fn convert_tool_calls(calls: &[Value]) -> Vec<Value> {
    let convert = |(i, tc): (usize, &Value)| {
        let f = tc.g("function");
        let i = Value::from(i);
        let args = match f.g("arguments") {
            Value::String(s) => s.clone(),
            a if a.t() => js::stringify(a),
            _ => "{}".into(),
        };
        json!({
            "index": nullish(f.g("index"), &i),
            "id": if tc.g("id").t() { tc.g("id").clone() } else { fallback_tool_call_id(Some(&i)).into() },
            "type": "function",
            "function": { "name": if f.g("name").t() { f.g("name").clone() } else { "".into() }, "arguments": args },
        })
    };
    calls.iter().enumerate().map(convert).collect()
}
/// `ollamaToOpenAIResponse(chunk, state)`
pub fn ollama_to_openai_response(chunk: &Value, state: &mut Value) -> Option<Vec<Value>> {
    if !chunk.objlike() {
        return None;
    }
    if !state.g("ollama").t() {
        let model = if chunk.g("model").t() { chunk.opt("model") } else { state.opt("model") }.cloned();
        state.set("ollama", obj! { "id": format!("chatcmpl-{}", now_ms()), "created": now_s(), "model": M(model) });
    }
    let meta = state.g("ollama").clone();
    let make = |delta: Value, finish: Value| build_chunk(meta.g("id").clone(), meta.g("created").clone(), meta.opt("model"), delta, finish);
    if chunk.g("done").t() {
        let mut finish = to_openai_finish(chunk.g("done_reason"), "ollama");
        if chunk.g("done_reason").s() == "tool_calls" || state.g("hadToolCalls").t() {
            finish = "tool_calls".into();
        }
        let mut done = make(json!({}), finish);
        done.set("usage", to_openai_usage(chunk, "ollama"));
        return Some(vec![done]);
    }
    let message = chunk.g("message");
    let (content, thinking) = (message.g("content").s(), message.g("thinking").s());
    let calls = message.g("tool_calls").as_array();
    if content.is_empty() && thinking.is_empty() && calls.is_none() {
        return None;
    }
    let mut delta = json!({});
    for (text, field, total) in [(content, "content", "accumulatedContent"), (thinking, "reasoning_content", "accumulatedThinking")] {
        if !text.is_empty() {
            let all = format!("{}{text}", state.g(total).s());
            state.set(total, all);
            delta.set(field, text);
        }
    }
    if let Some(calls) = calls {
        state.set("hadToolCalls", true);
        delta.set("tool_calls", convert_tool_calls(calls));
    }
    Some(vec![make(delta, Value::Null)])
}
/// `ollamaBodyToOpenAI(body)`
pub fn ollama_body_to_openai(body: &Value) -> Value {
    let msg = body.g("message");
    let calls = msg.g("tool_calls").arr();
    let mut message = json!({ "role": "assistant" });
    if msg.g("content").t() {
        message.set("content", msg.g("content").clone());
    }
    if msg.g("thinking").t() {
        message.set("reasoning_content", msg.g("thinking").clone());
    }
    if !calls.is_empty() {
        message.set("tool_calls", convert_tool_calls(calls));
    } else if !message.g("content").t() {
        message.set("content", "");
    }
    let finish = if calls.is_empty() { to_openai_finish(body.g("done_reason"), "ollama") } else { "tool_calls".into() };
    json!({
        "id": format!("chatcmpl-{}", now_ms()), "object": "chat.completion", "created": now_s(),
        "model": if body.g("model").t() { body.g("model").clone() } else { "ollama".into() },
        "choices": [{ "index": 0, "message": message, "finish_reason": finish }], "usage": to_openai_usage(body, "ollama"),
    })
}
