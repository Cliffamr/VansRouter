//! Port of `formats/responsesApi.js`, `request/openai-responses.js` and
//! `response/openai-responses.js` (OpenAI Responses API ↔ Chat Completions).

use crate::concerns::*;
use crate::openai_claude::post_increment;
use vr_core::js::{self, *};
use vr_core::obj;

/// `normalizeResponsesInput(input)`
pub fn normalize_responses_input(input: &Value) -> Option<Vec<Value>> {
    let user = |text: &str| vec![json!({ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": text }] })];
    match input {
        Value::String(s) => Some(user(if js::trim(s).is_empty() { "..." } else { s })),
        Value::Array(a) if a.is_empty() => Some(user("...")),
        Value::Array(a) => Some(a.clone()),
        _ => None,
    }
}
fn chat_content(item: &Value) -> Option<Value> {
    let Value::Array(parts) = item.g("content") else { return item.opt("content").cloned() };
    let convert = |c: &Value| match c.g("type").s() {
        "input_text" | "output_text" => obj! { "type": "text", "text": U(c.opt("text")) },
        "input_image" => {
            let url = [c.g("image_url"), c.g("file_id")].into_iter().find(|v| v.t()).cloned().unwrap_or("".into());
            let detail = if c.g("detail").t() { c.g("detail").clone() } else { "auto".into() };
            json!({ "type": "image_url", "image_url": { "url": url, "detail": detail } })
        }
        _ => c.clone(),
    };
    Some(Value::Array(parts.iter().map(convert).collect()))
}
fn item_type(item: &Value) -> &str {
    match item.g("type") {
        t if t.t() => t.s(),
        _ if item.g("role").t() => "message",
        _ => "",
    }
}
fn item_tool_call(item: &Value) -> Option<Value> {
    if js::trim(item.g("name").s()).is_empty() {
        return None;
    }
    let f = obj! { "name": item.g("name").clone(), "arguments": U(item.opt("arguments")) };
    Some(obj! { "id": U(item.opt("call_id")), "type": "function", "function": f })
}
fn item_tool_result(item: &Value) -> Value {
    let content = match item.opt("output") {
        Some(Value::String(s)) => Some(s.clone()),
        v => v.map(js::stringify),
    };
    obj! { "role": "tool", "tool_call_id": U(item.opt("call_id")), "content": M(content.map(Value::from)) }
}
fn instructions(body: &Value) -> Vec<Value> {
    let i = body.g("instructions");
    if i.t() { vec![json!({ "role": "system", "content": i })] } else { vec![] }
}
/// `convertResponsesApiFormat(body)`
pub fn convert_responses_api_format(body: &Value) -> Value {
    let Some(items) = normalize_responses_input(body.g("input")).filter(|_| body.g("input").t()) else { return body.clone() };
    let mut messages = instructions(body);
    let mut assistant: Option<Value> = None;
    let mut results: Vec<Value> = vec![];
    for item in &items {
        match item_type(item) {
            "message" => {
                messages.extend(assistant.take());
                messages.append(&mut results);
                messages.push(obj! { "role": U(item.opt("role")), "content": M(chat_content(item)) });
            }
            "function_call" => {
                let a = assistant.get_or_insert_with(|| json!({ "role": "assistant", "content": null, "tool_calls": [] }));
                if let Some(tc) = item_tool_call(item) {
                    a.gm("tool_calls").unwrap().push(tc);
                }
            }
            "function_call_output" => {
                messages.extend(assistant.take());
                results.push(item_tool_result(item));
            }
            _ => {}
        }
    }
    messages.extend(assistant);
    messages.append(&mut results);
    let mut out = body.clone();
    out.set("messages", messages);
    for k in ["input", "instructions", "include", "prompt_cache_key", "store", "reasoning"] {
        out.del(k);
    }
    out
}
fn normalize_tool_parameters(p: &Value) -> Value {
    if !p.t() {
        return json!({ "type": "object", "properties": {} });
    }
    if p.g("type").s() == "object" && !p.g("properties").t() {
        return spread(p, &json!({ "properties": {} }));
    }
    p.clone()
}
/// `openaiResponsesToOpenAIRequest(model, body)`
pub fn responses_to_openai_request(body: &Value) -> Value {
    let Some(items) = normalize_responses_input(body.g("input")).filter(|_| body.g("input").t()) else { return body.clone() };
    let mut messages = instructions(body);
    let mut assistant: Option<Value> = None;
    let (mut reasoning, mut encrypted) = (String::new(), String::new());
    fn attach(msg: &mut Value, reasoning: &mut String, encrypted: &mut String) {
        if !reasoning.is_empty() {
            msg.set("reasoning_content", std::mem::take(reasoning));
        }
        if !encrypted.is_empty() {
            msg.set("encrypted_content", std::mem::take(encrypted));
        }
    }
    let texts = |list: &Value| {
        let t: Vec<String> = list.arr().iter().map(|s| text_or_empty(s.g("text"))).filter(|t| !t.is_empty()).collect();
        Some(t.join("\n")).filter(|t| !t.is_empty())
    };
    for item in &items {
        match item_type(item) {
            "message" => {
                messages.extend(assistant.take());
                let mut msg = obj! { "role": U(item.opt("role")), "content": M(chat_content(item)) };
                if item.g("role").s() == "assistant" {
                    attach(&mut msg, &mut reasoning, &mut encrypted);
                } else {
                    reasoning.clear();
                    encrypted.clear();
                }
                messages.push(msg);
            }
            "function_call" => {
                if assistant.is_none() {
                    let mut a = json!({ "role": "assistant", "content": null, "tool_calls": [] });
                    attach(&mut a, &mut reasoning, &mut encrypted);
                    assistant = Some(a);
                }
                if let Some(tc) = item_tool_call(item) {
                    assistant.as_mut().unwrap().gm("tool_calls").unwrap().push(tc);
                }
            }
            "function_call_output" => {
                messages.extend(assistant.take());
                messages.push(item_tool_result(item));
            }
            "reasoning" => {
                if let Some(t) = texts(item.g("summary")).or_else(|| texts(item.g("content"))) {
                    reasoning = if reasoning.is_empty() { t } else { format!("{reasoning}\n{t}") };
                }
                if let Some(e) = item.g("encrypted_content").nes() {
                    encrypted = e.into();
                }
            }
            _ => {}
        }
    }
    messages.extend(assistant);
    let mut out = body.clone();
    out.set("messages", messages);
    if let Value::Array(tools) = body.g("tools") {
        let tools: Vec<Value> = tools
            .iter()
            .filter_map(|t| {
                if t.g("function").t() {
                    return Some(t.clone());
                }
                if js::trim(t.g("name").s()).is_empty() {
                    return None;
                }
                let f = obj! {
                    "name": t.g("name").clone(), "description": text_or_empty(t.g("description")),
                    "parameters": normalize_tool_parameters(t.g("parameters")), "strict": U(t.opt("strict")),
                };
                Some(json!({ "type": "function", "function": f }))
            })
            .collect();
        out.set("tools", tools);
    }
    if let Some(max) = out.opt("max_output_tokens").cloned() {
        if !out.has("max_tokens") {
            out.set("max_tokens", max);
        }
        out.del("max_output_tokens");
    }
    for k in ["input", "instructions", "include", "prompt_cache_key", "store"] {
        out.del(k);
    }
    let effort = out.g("reasoning").g("effort");
    if effort.is_string() {
        let e = effort.clone();
        out.set("reasoning_effort", e);
    }
    out.del("reasoning");
    out.del("client_metadata");
    out
}

fn clamp_call_id(id: Option<&Value>) -> Option<Value> {
    match id {
        Some(Value::String(s)) if js::len(s) > 64 => Some(js::head(s, 64).into()),
        v => v.cloned(),
    }
}
/// Reasoning a chat client replays, as a Responses input item.
fn reasoning_item(msg: &Value) -> Option<Value> {
    let encrypted = [msg.g("encrypted_content"), msg.g("reasoning_encrypted_content"), msg.g("reasoning").g("encrypted_content")].into_iter().find_map(|v| v.nes());
    let filled = |v: &Value| v.as_str().filter(|s| !js::trim(s).is_empty()).map(String::from);
    let summary = filled(msg.g("reasoning_content")).or_else(|| filled(msg.g("reasoning"))).unwrap_or_else(|| {
        let parts = msg.g("reasoning_details").arr().iter().map(|d| if d.g("text").is_string() { d.g("text").s() } else { d.g("content").s() });
        parts.filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n")
    });
    if encrypted.is_none() && summary.is_empty() {
        return None;
    }
    let mut item = json!({ "type": "reasoning" });
    if !summary.is_empty() {
        item.set("summary", json!([{ "type": "summary_text", "text": summary }]));
    }
    if let Some(e) = encrypted {
        item.set("encrypted_content", e);
    }
    Some(item)
}
/// `openaiToOpenAIResponsesRequest(model, body)`
pub fn openai_to_responses_request(model: &str, body: &Value) -> Value {
    if body.g("input").t() {
        let mut out = spread(body, &json!({ "model": model, "stream": true }));
        if !out.has("max_output_tokens") {
            let max = out.opt("max_completion_tokens").or(out.opt("max_tokens")).cloned();
            if let Some(m) = max {
                out.set("max_output_tokens", m);
            }
        }
        out.del("max_tokens");
        out.del("max_completion_tokens");
        return out;
    }
    let mut input: Vec<Value> = vec![];
    let mut system: Option<Value> = None;
    for msg in body.g("messages").arr() {
        let content = msg.g("content");
        let role = msg.g("role").s();
        match role {
            "system" | "developer" => {
                system.get_or_insert_with(|| content.s().into());
                let text = match content {
                    Value::String(s) => s.clone(),
                    c if c.t() => js::stringify(c),
                    _ => "\"\"".into(),
                };
                input.push(json!({ "type": "message", "role": "developer", "content": [{ "type": "input_text", "text": text }] }));
            }
            "user" | "assistant" => {
                let kind = if role == "user" { "input_text" } else { "output_text" };
                if role == "assistant" {
                    input.extend(reasoning_item(msg));
                }
                let parts: Vec<Value> = match content {
                    Value::String(_) => vec![json!({ "type": kind, "text": content })],
                    _ => content
                        .arr()
                        .iter()
                        .map(|c| match c.g("type").s() {
                            "text" => obj! { "type": kind, "text": U(c.opt("text")) },
                            "image_url" => {
                                let img = c.g("image_url");
                                let url = if img.is_string() { Some(img) } else { img.opt("url") };
                                let detail = if img.g("detail").t() { img.g("detail").clone() } else { "auto".into() };
                                obj! { "type": "input_image", "image_url": U(url), "detail": detail }
                            }
                            "input_image" => c.clone(),
                            _ => {
                                let text = match or(c.g("text"), c.g("content")) {
                                    Value::String(s) if !s.is_empty() => s.clone(),
                                    v if v.t() => js::stringify(v),
                                    _ => js::stringify(c),
                                };
                                json!({ "type": kind, "text": text })
                            }
                        })
                        .collect(),
                };
                if !parts.is_empty() {
                    input.push(json!({ "type": "message", "role": role, "content": parts }));
                }
                if role == "assistant" {
                    for tc in msg.g("tool_calls").arr() {
                        let f = tc.g("function");
                        let or_text = |v: &Value, d: &str| if v.t() { v.clone() } else { d.into() };
                        input.push(obj! {
                            "type": "function_call", "call_id": M(clamp_call_id(tc.opt("id"))),
                            "name": or_text(f.g("name"), "_unknown"), "arguments": or_text(f.g("arguments"), "{}"),
                        });
                    }
                }
            }
            "tool" => {
                let output = match msg.opt("content") {
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(Value::Array(a)) => Some(a.iter().map(|c| if c.g("text").t() { js::to_string(c.g("text")) } else { js::stringify(c) }).collect()),
                    v => v.map(js::stringify),
                };
                input.push(obj! { "type": "function_call_output", "call_id": M(clamp_call_id(msg.opt("tool_call_id"))), "output": M(output.map(Value::from)) });
            }
            _ => {}
        }
    }
    let mut out = json!({ "model": model, "input": input, "stream": true, "store": false, "instructions": system.unwrap_or("".into()) });
    if let Value::Array(tools) = body.g("tools") {
        let tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                let f = t.g("function");
                if t.g("type").s() != "function" || !f.objlike() {
                    return t.clone();
                }
                obj! {
                    "type": "function", "name": U(f.opt("name")), "description": text_or_empty(f.g("description")),
                    "parameters": normalize_tool_parameters(f.g("parameters")), "strict": U(f.opt("strict")),
                }
            })
            .collect();
        out.set("tools", tools);
    }
    out.set_opt("temperature", body.opt("temperature").cloned());
    if let Some(m) = ["max_output_tokens", "max_completion_tokens", "max_tokens"].into_iter().find_map(|k| body.opt(k)) {
        out.set("max_output_tokens", m.clone());
    }
    if let Some(v) = body.opt("top_p") {
        out.set("top_p", v.clone());
    }
    if let Some(v) = body.opt("reasoning") {
        out.set("reasoning", v.clone());
    }
    if let Some(v) = body.opt("reasoning_effort") {
        out.set("reasoning", json!({ "effort": v, "summary": "auto" }));
    }
    for k in ["service_tier", "prompt_cache_key"] {
        if let Some(v) = body.opt(k) {
            out.set(k, v.clone());
        }
    }
    out
}

// ── OpenAI → Responses stream ───────────────────────────────────────────────

fn integer(list: [&Value; 2]) -> Option<f64> {
    list.into_iter().filter_map(|v| v.num()).find(|n| n.is_finite() && n.fract() == 0.0)
}
fn to_responses_usage(u: &Value) -> Value {
    let (Some(input), Some(output)) = (integer([u.g("input_tokens"), u.g("prompt_tokens")]), integer([u.g("output_tokens"), u.g("completion_tokens")])) else {
        return Value::Null;
    };
    if input + output <= 0.0 {
        return Value::Null;
    }
    let mut out = json!({ "input_tokens": js::n(input), "output_tokens": js::n(output), "total_tokens": js::n(input + output) });
    if let Some(c) = integer([u.g("input_tokens_details").g("cached_tokens"), u.g("prompt_tokens_details").g("cached_tokens")]) {
        out.set("input_tokens_details", json!({ "cached_tokens": js::n(c) }));
    }
    if let Some(r) = integer([u.g("output_tokens_details").g("reasoning_tokens"), u.g("completion_tokens_details").g("reasoning_tokens")]) {
        out.set("output_tokens_details", json!({ "reasoning_tokens": js::n(r) }));
    }
    out
}
/// `state[key][idx] = value`, integer keys kept in JS order.
fn put(state: &mut Value, key: &str, idx: &str, v: impl Into<Value>) {
    let slot = ensure_obj(state, key);
    let fresh = !slot.has(idx);
    slot.set(idx, v);
    if fresh {
        js::normalize(slot);
    }
}
fn append(state: &mut Value, key: &str, idx: &str, text: &Value) {
    let next = format!("{}{}", js::to_string(state.g(key).g(idx)), js::to_string(text));
    put(state, key, idx, next);
}

struct Events<'a> {
    state: &'a mut Value,
    out: Vec<Value>,
}
impl Events<'_> {
    fn emit(&mut self, event: &str, mut data: Value) {
        let seq = opt_to_number(self.state.opt("seq")) + 1.0;
        self.state.set("seq", js::n(seq));
        data.set("sequence_number", js::n(seq));
        // `type` comes first in every event.
        let mut full = json!({ "type": event });
        if let Value::Object(m) = data {
            m.into_iter().for_each(|(k, v)| full.set(&k, v));
        }
        self.out.push(json!({ "event": event, "data": full }));
    }
    fn msg_id(&self, idx: &str) -> String {
        format!("msg_{}_{idx}", js::opt_to_string(self.state.opt("responseId")))
    }
    fn start_reasoning(&mut self, idx: &Value) {
        if self.state.g("reasoningId").t() {
            return;
        }
        let id = format!("rs_{}_{}", js::opt_to_string(self.state.opt("responseId")), js::to_string(idx));
        self.state.set("reasoningId", id.clone());
        self.state.set("reasoningIndex", idx.clone());
        self.emit("response.output_item.added", json!({ "output_index": idx, "item": { "id": id, "type": "reasoning", "summary": [] } }));
        let part = json!({ "type": "summary_text", "text": "" });
        self.emit("response.reasoning_summary_part.added", json!({ "item_id": id, "output_index": idx, "summary_index": 0, "part": part }));
        self.state.set("reasoningPartAdded", true);
    }
    fn reasoning_delta(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let buf = format!("{}{text}", js::opt_to_string(self.state.opt("reasoningBuf")));
        self.state.set("reasoningBuf", buf);
        let data = json!({ "item_id": self.state.g("reasoningId"), "output_index": self.state.g("reasoningIndex"), "summary_index": 0, "delta": text });
        self.emit("response.reasoning_summary_text.delta", data);
    }
    fn close_reasoning(&mut self) {
        if !self.state.g("reasoningId").t() || self.state.g("reasoningDone").t() {
            return;
        }
        self.state.set("reasoningDone", true);
        let (id, index, text) = (self.state.g("reasoningId").clone(), self.state.g("reasoningIndex").clone(), self.state.g("reasoningBuf").clone());
        let part = json!({ "type": "summary_text", "text": text });
        self.emit("response.reasoning_summary_text.done", json!({ "item_id": id, "output_index": index, "summary_index": 0, "text": text }));
        self.emit("response.reasoning_summary_part.done", json!({ "item_id": id, "output_index": index, "summary_index": 0, "part": part }));
        let item = json!({ "id": id, "type": "reasoning", "summary": [part] });
        self.emit("response.output_item.done", json!({ "output_index": index, "item": item }));
        self.record(item);
    }
    fn text(&mut self, index: &Value, content: &str) {
        let idx = js::to_string(index);
        let id = self.msg_id(&idx);
        if !self.state.g("msgItemAdded").g(&idx).t() {
            put(self.state, "msgItemAdded", &idx, true);
            let item = json!({ "id": id, "type": "message", "content": [], "role": "assistant" });
            self.emit("response.output_item.added", json!({ "output_index": index, "item": item }));
        }
        if !self.state.g("msgContentAdded").g(&idx).t() {
            put(self.state, "msgContentAdded", &idx, true);
            let part = json!({ "type": "output_text", "annotations": [], "logprobs": [], "text": "" });
            self.emit("response.content_part.added", json!({ "item_id": id, "output_index": index, "content_index": 0, "part": part }));
        }
        self.emit("response.output_text.delta", json!({ "item_id": id, "output_index": index, "content_index": 0, "delta": content, "logprobs": [] }));
        if !self.state.g("msgTextBuf").g(&idx).t() {
            put(self.state, "msgTextBuf", &idx, "");
        }
        append(self.state, "msgTextBuf", &idx, &content.into());
    }
    fn close_message(&mut self, idx: &str) {
        if !self.state.g("msgItemAdded").g(idx).t() || self.state.g("msgItemDone").g(idx).t() {
            return;
        }
        put(self.state, "msgItemDone", idx, true);
        let text = self.state.g("msgTextBuf").g(idx);
        let text: Value = if text.t() { text.clone() } else { "".into() };
        let (id, index) = (self.msg_id(idx), js::n(js::parse_int(idx).unwrap_or(f64::NAN)));
        let part = json!({ "type": "output_text", "annotations": [], "logprobs": [], "text": text });
        self.emit("response.output_text.done", json!({ "item_id": id, "output_index": index, "content_index": 0, "text": text, "logprobs": [] }));
        self.emit("response.content_part.done", json!({ "item_id": id, "output_index": index, "content_index": 0, "part": part }));
        let item = json!({ "id": id, "type": "message", "content": [part], "role": "assistant" });
        self.emit("response.output_item.done", json!({ "output_index": index, "item": item }));
        self.record(item);
    }
    fn tool_call(&mut self, tc: &Value) {
        let index = nullish(tc.g("index"), &json!(0)).clone();
        let idx = js::to_string(&index);
        let (id, f) = (tc.g("id"), tc.g("function"));
        if f.g("name").t() {
            put(self.state, "funcNames", &idx, f.g("name").clone());
        }
        if !self.state.g("funcCallIds").g(&idx).t() && id.t() {
            put(self.state, "funcCallIds", &idx, id.clone());
            let name = self.state.g("funcNames").g(&idx);
            let name: Value = if name.t() { name.clone() } else { "".into() };
            let item = json!({ "id": format!("fc_{}", js::to_string(id)), "type": "function_call", "arguments": "", "call_id": id, "name": name });
            self.emit("response.output_item.added", json!({ "output_index": index, "item": item }));
        }
        if !self.state.g("funcArgsBuf").g(&idx).t() {
            put(self.state, "funcArgsBuf", &idx, "");
        }
        let args = f.g("arguments");
        if args.t() {
            let known = or(self.state.g("funcCallIds").g(&idx), id);
            if known.t() {
                let item_id = format!("fc_{}", js::to_string(known));
                self.emit("response.function_call_arguments.delta", json!({ "item_id": item_id, "output_index": index, "delta": args }));
            }
            append(self.state, "funcArgsBuf", &idx, args);
        }
    }
    fn close_tool_call(&mut self, idx: &str) {
        let id = self.state.g("funcCallIds").g(idx).clone();
        if !id.t() || self.state.g("funcItemDone").g(idx).t() {
            return;
        }
        let pick = |k: &str, d: &str| -> Value {
            let v = self.state.g(k).g(idx);
            if v.t() { v.clone() } else { d.into() }
        };
        let (args, name) = (pick("funcArgsBuf", "{}"), pick("funcNames", ""));
        let (item_id, index) = (format!("fc_{}", js::to_string(&id)), js::n(js::parse_int(idx).unwrap_or(f64::NAN)));
        self.emit("response.function_call_arguments.done", json!({ "item_id": item_id, "output_index": index, "arguments": args }));
        let item = json!({ "id": item_id, "type": "function_call", "arguments": args, "call_id": id, "name": name });
        self.emit("response.output_item.done", json!({ "output_index": index, "item": item }));
        self.record(item);
        put(self.state, "funcItemDone", idx, true);
        put(self.state, "funcArgsDone", idx, true);
    }
    fn record(&mut self, item: Value) {
        if self.state.g("completedOutputItems").is_null() {
            self.state.set("completedOutputItems", json!([]));
        }
        if let Some(Value::Array(list)) = self.state.gm("completedOutputItems") {
            if item.g("id").t() && !list.iter().any(|e| e.g("id") == item.g("id")) {
                list.push(item);
            }
        }
    }
    fn close_all(&mut self) {
        let keys = |v: &Value| v.as_object().map(|m| m.keys().cloned().collect::<Vec<_>>()).unwrap_or_default();
        for i in keys(self.state.g("msgItemAdded")) {
            self.close_message(&i);
        }
        self.close_reasoning();
        for i in keys(self.state.g("funcCallIds")) {
            self.close_tool_call(&i);
        }
    }
    fn completed(&mut self) {
        if self.state.g("completedSent").t() {
            return;
        }
        self.state.set("completedSent", true);
        let mut response = obj! {
            "id": U(self.state.opt("responseId")), "object": "response", "created_at": U(self.state.opt("created")), "status": "completed",
            "background": false, "error": Value::Null, "output": Value::Array(self.state.g("completedOutputItems").arr().to_vec()),
        };
        if self.state.g("responsesUsage").t() {
            response.set("usage", self.state.g("responsesUsage").clone());
        }
        self.emit("response.completed", json!({ "response": response }));
    }
}
fn flush_events(state: &mut Value) -> Vec<Value> {
    if state.g("completedSent").t() {
        return vec![];
    }
    let mut e = Events { state, out: vec![] };
    e.close_all();
    e.completed();
    e.out
}
/// `openaiToOpenAIResponsesResponse(chunk, state)`; a null chunk flushes.
pub fn openai_to_responses_response(chunk: &Value, state: &mut Value) -> Option<Vec<Value>> {
    if !chunk.t() {
        return Some(flush_events(state));
    }
    if chunk.g("usage").t() {
        state.set("responsesUsage", to_responses_usage(chunk.g("usage")));
    }
    if length(chunk.g("choices")) == 0 {
        let flush = state.g("completionPending").t() && state.g("responsesUsage").t();
        return Some(if flush { flush_events(state) } else { vec![] });
    }
    let choice = chunk.g("choices").at(0);
    let index = if choice.g("index").t() { choice.g("index").clone() } else { json!(0) };
    let delta = choice.g("delta");
    let mut e = Events { state, out: vec![] };
    if !e.state.g("started").t() {
        e.state.set("started", true);
        if chunk.g("id").t() {
            e.state.set("responseId", format!("resp_{}", js::to_string(chunk.g("id"))));
        }
        let mut response = obj! {
            "id": U(e.state.opt("responseId")), "object": "response", "created_at": U(e.state.opt("created")), "status": "in_progress",
            "background": false, "error": Value::Null, "output": json!([]),
        };
        e.emit("response.created", json!({ "response": response }));
        response = omit(&response, &["background", "error", "output"]);
        e.emit("response.in_progress", json!({ "response": response }));
    }
    let reasoning = extract_reasoning_text(delta);
    if !reasoning.is_empty() {
        e.start_reasoning(&index);
        e.reasoning_delta(&reasoning);
    }
    if let Some(content) = delta.g("content").nes() {
        let mut content = content.to_string();
        if content.contains("<think>") {
            e.state.set("inThinking", true);
            content = content.replacen("<think>", "", 1);
            e.start_reasoning(&index);
        }
        if let Some((think, rest)) = content.split_once("</think>") {
            e.reasoning_delta(think);
            e.close_reasoning();
            e.state.set("inThinking", false);
            content = rest.to_string();
        }
        if !content.is_empty() {
            if e.state.g("inThinking").t() {
                e.reasoning_delta(&content);
                return Some(e.out);
            }
            e.close_reasoning();
            e.text(&index, &content);
        }
    }
    if !delta.g("tool_calls").arr().is_empty() {
        e.close_reasoning();
        e.close_message(&js::to_string(&index));
        for tc in delta.g("tool_calls").arr() {
            e.tool_call(tc);
        }
    }
    if choice.g("finish_reason").t() {
        e.close_all();
        // Usage may still follow in its own chunk when the upstream speaks OpenAI.
        if e.state.g("responsesUsage").t() || e.state.g("targetFormat").s() != "openai" {
            e.completed();
        } else {
            e.state.set("completionPending", true);
        }
    }
    Some(e.out)
}

// ── Responses → OpenAI stream ───────────────────────────────────────────────

fn chat_chunk(state: &Value, delta: Value, finish: Option<&str>) -> Value {
    let or_now = |k: &str, d: Value| if state.g(k).t() { state.g(k).clone() } else { d };
    let model = or_now("model", "unknown".into());
    build_chunk(or_now("chatId", format!("chatcmpl-{}", now_ms()).into()), or_now("created", now_s().into()), Some(&model), delta, finish.map_or(Value::Null, Value::from))
}
fn final_chunk(state: &mut Value) -> Value {
    let calls = opt_to_number(state.opt("toolCallIndex")) > 0.0 || state.g("currentToolCallId").t();
    let finish = if calls { "tool_calls" } else { "stop" };
    state.set("finishReasonSent", true);
    state.set("finishReason", finish);
    let mut c = chat_chunk(state, json!({}), Some(finish));
    if state.g("usage").objlike() {
        c.set("usage", state.g("usage").clone());
    }
    c
}
/// `openaiResponsesToOpenAIResponse(chunk, state)`; a null chunk flushes.
pub fn responses_to_openai_response(chunk: &Value, state: &mut Value) -> Option<Vec<Value>> {
    responses_event_to_chunk(chunk, state).map(|c| vec![c])
}
fn responses_event_to_chunk(chunk: &Value, state: &mut Value) -> Option<Value> {
    if !chunk.t() {
        if state.g("finishReasonSent").t() || !state.g("started").t() {
            return None;
        }
        return Some(final_chunk(state));
    }
    let event = or(chunk.g("type"), chunk.g("event")).s();
    let data = or(chunk.g("data"), chunk);
    if !state.g("started").t() {
        state.set("started", true);
        state.set("chatId", format!("chatcmpl-{}", now_ms()));
        state.set("created", now_s());
        state.set("toolCallIndex", 0);
        state.set("currentToolCallId", Value::Null);
    }
    let delta = data.g("delta");
    let item = data.g("item");
    let is_call = matches!(item.g("type").s(), "function_call" | "custom_tool_call");
    match event {
        "response.output_text.delta" if delta.t() => Some(chat_chunk(state, json!({ "content": delta }), None)),
        "response.reasoning_summary_text.delta" if delta.t() => Some(chat_chunk(state, reasoning_delta(delta, false), None)),
        "response.output_item.added" if is_call => {
            let id = if item.g("call_id").t() { item.g("call_id").clone() } else { fallback_tool_call_id(None).into() };
            state.set("currentToolCallId", id.clone());
            let name = if item.g("name").t() { item.g("name").clone() } else { "".into() };
            let call = obj! { "index": U(state.opt("toolCallIndex")), "id": id, "type": "function", "function": json!({ "name": name, "arguments": "" }) };
            Some(chat_chunk(state, json!({ "tool_calls": [call] }), None))
        }
        "response.function_call_arguments.delta" | "response.custom_tool_call_input.delta" if delta.t() => {
            let call = obj! { "index": U(state.opt("toolCallIndex")), "function": json!({ "arguments": delta }) };
            Some(chat_chunk(state, json!({ "tool_calls": [call] }), None))
        }
        "response.output_item.done" if is_call => {
            post_increment(state, "toolCallIndex");
            None
        }
        "response.completed" | "response.done" => {
            let u = data.g("response").g("usage");
            if u.objlike() {
                let n = |list: [&Value; 2]| list.into_iter().find(|v| v.t()).map_or(0.0, js::to_number);
                let (prompt, completion) = (n([u.g("input_tokens"), u.g("prompt_tokens")]), n([u.g("output_tokens"), u.g("completion_tokens")]));
                let cached = n([u.g("input_tokens_details").g("cached_tokens"), u.g("cache_read_input_tokens")]);
                state.set("usage", build_usage(Usage { prompt, completion, total: prompt + completion, cached, ..Default::default() }));
            }
            if state.g("finishReasonSent").t() { None } else { Some(final_chunk(state)) }
        }
        "error" | "response.failed" => {
            let error = or(data.g("error"), data.g("response").g("error"));
            if state.g("finishReasonSent").t() || !error.t() {
                return None;
            }
            state.set("error", error.clone());
            state.set("finishReasonSent", true);
            let text = if error.g("message").t() { js::to_string(error.g("message")) } else { js::stringify(error) };
            Some(chat_chunk(state, json!({ "content": format!("[Error] {text}") }), Some("stop")))
        }
        _ => None,
    }
}
