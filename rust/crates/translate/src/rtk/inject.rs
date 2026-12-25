//! Port of `systemInject.js`, `formatInjectors.js` and `terminationPrompt.js`:
//! adding one more system instruction to a request in any format, once.

use std::sync::LazyLock;
use vr_core::js::*;


static PROMPTS: LazyLock<Value> = LazyLock::new(|| parse(include_str!("../../../core/data/prompts.json")).expect("prompts.json"));
const SEP: &str = "\n\n";

fn has_prompt(text: &str, prompt: &str) -> bool {
    !text.is_empty() && (text == prompt || text.split(SEP).any(|p| p == prompt))
}
fn append(text: &str, prompt: &str) -> String {
    if text.is_empty() { prompt.into() } else { format!("{text}{SEP}{prompt}") }
}
fn is_system(m: &Value) -> bool {
    matches!(m.g("role").s(), "system" | "developer")
}
fn gemini_family(format: &str) -> bool {
    matches!(format, "gemini" | "gemini-cli" | "vertex" | "antigravity")
}

/// Chat messages and Responses input items share this; only the shape of a
/// new item and the text block type differ.
fn inject_list(items: &mut Vec<Value>, prompt: &str, block_type: &str, matches: impl Fn(&Value) -> bool, new: Value) {
    let known = |m: &Value| match m.g("content") {
        Value::String(s) => has_prompt(s, prompt),
        c => c.arr().iter().any(|p| has_prompt(p.g("text").s(), prompt)),
    };
    if items.iter().any(|m| matches(m) && known(m)) {
        return;
    }
    let Some(i) = items.iter().position(matches) else {
        items.insert(0, new);
        return;
    };
    let block = json!({ "type": block_type, "text": prompt });
    match items[i].gm("content") {
        Some(Value::String(s)) => *s = append(s, prompt),
        Some(Value::Array(a)) => a.push(block),
        _ => items[i].set("content", if block_type == "text" { prompt.into() } else { json!([block]) }),
    }
}
fn inject_claude(body: &mut Value, prompt: &str) {
    match body.gm("system") {
        Some(Value::String(s)) => {
            if !has_prompt(s, prompt) {
                *s = append(s, prompt);
            }
        }
        Some(Value::Array(a)) => {
            if a.iter().any(|b| b.g("text").s() == prompt) {
                return;
            }
            // Stay in front of the last cache breakpoint so it covers the prompt.
            let at = a.iter().rposition(|b| b.g("cache_control").t()).unwrap_or(a.len());
            a.insert(at, json!({ "type": "text", "text": prompt }));
        }
        _ => body.set("system", prompt),
    }
}
fn inject_gemini(body: &mut Value, prompt: &str) {
    let target = if body.g("request").objlike() { body.gm("request").unwrap() } else { body };
    let key = if target.has("system_instruction") { "system_instruction" } else { "systemInstruction" };
    match target.gm(key).and_then(|s| s.gm("parts")) {
        Some(Value::Array(parts)) => {
            if !parts.iter().any(|p| p.g("text").s() == prompt) {
                parts.push(json!({ "text": prompt }));
            }
        }
        _ => target.set(key, json!({ "parts": [{ "text": prompt }] })),
    }
}

/// `injectSystemPrompt(body, format, prompt)`
pub fn system_prompt(body: &mut Value, format: &str, prompt: &str) {
    if !body.is_object() || prompt.is_empty() {
        return;
    }
    if format == "claude" {
        inject_claude(body, prompt);
    } else if gemini_family(format) {
        inject_gemini(body, prompt);
    } else if let Some(Value::String(s)) = body.gm("instructions") {
        if !has_prompt(s, prompt) {
            *s = append(s, prompt);
        }
    } else if let Some(Value::Array(m)) = body.gm("messages") {
        inject_list(m, prompt, "text", is_system, json!({ "role": "system", "content": prompt }));
    } else if let Some(Value::Array(m)) = body.gm("input") {
        let item = json!({ "type": "message", "role": "system", "content": [{ "type": "input_text", "text": prompt }] });
        inject_list(m, prompt, "input_text", |m| m.g("type").s() == "message" && is_system(m), item);
    }
}
/// `injectCaveman` / `injectPonytail`: `kind` is `caveman` or `ponytail`.
pub fn style_prompt(body: &mut Value, format: &str, kind: &str, level: &str) {
    system_prompt(body, format, PROMPTS.g(kind).g(level).s());
}
/// `injectCustomPrompt(body, format, text)`
pub fn custom_prompt(body: &mut Value, format: &str, text: &str) -> bool {
    if trim(text).is_empty() {
        return false;
    }
    system_prompt(body, format, text);
    true
}

const TERMINATION_PROMPT: &str = "When you have gathered sufficient information to answer the request, STOP calling tools and provide your final answer. Do not call a tool with the same arguments more than once. If a previous attempt returned the same result, change strategy or summarize with available data. Plan briefly (1-3 steps max), then ACT immediately. Do NOT restate your plan — if you have decided what to do, do it now. If you catch yourself repeating the same intention, STOP and give your answer with current knowledge.";
const TOOL_PROTOCOL_PROMPT: &str = "Tool protocol: call tools only through the structured tool_call mechanism. Use tool names exactly as listed; do not add prefixes, namespaces, dots, or concatenate words. Never invent tool names.";

/// The simpler variant used for the two agent prompts below: plain substring
/// check, always appended at the end.
fn agent_prompt(body: &mut Value, format: &str, prompt: &str) {
    if !body.t() || matches!(format, "cursor" | "commandcode") {
        return;
    }
    if format == "claude" {
        match body.gm("system") {
            Some(Value::String(s)) => {
                if !s.contains(prompt) {
                    *s = append(s, prompt);
                }
            }
            Some(Value::Array(a)) => {
                if !a.iter().any(|b| b.g("text").s() == prompt) {
                    a.push(json!({ "type": "text", "text": prompt }));
                }
            }
            _ => body.set("system", prompt),
        }
        return;
    }
    if gemini_family(format) {
        return inject_gemini(body, prompt);
    }
    if let Some(Value::String(s)) = body.gm("instructions") {
        *s = append(s, prompt);
        return;
    }
    let Some(key) = ["messages", "input"].into_iter().find(|k| body.g(k).is_array()) else { return };
    let Some(Value::Array(items)) = body.gm(key) else { return };
    let Some(msg) = items.iter_mut().find(|m| is_system(m)) else {
        items.insert(0, json!({ "role": "system", "content": prompt }));
        return;
    };
    match msg.gm("content") {
        Some(Value::String(s)) => {
            if !s.contains(prompt) {
                *s = format!("{s}{SEP}{prompt}");
            }
        }
        Some(Value::Array(a)) => {
            if !a.iter().any(|p| p.g("text").s() == prompt) {
                a.push(json!({ "type": "input_text", "text": prompt }));
            }
        }
        _ => msg.set("content", prompt),
    }
}
/// `injectTerminationPrompt(body, format)`
pub fn termination_prompt(body: &mut Value, format: &str) {
    agent_prompt(body, format, TERMINATION_PROMPT);
}
/// `injectToolProtocolPrompt(body, format, toolNames)`
pub fn tool_protocol_prompt(body: &mut Value, format: &str, tool_names: &[Value]) {
    let mut names: Vec<Value> = vec![];
    for n in tool_names.iter().filter(|n| n.t()) {
        if !names.contains(n) {
            names.push(n.clone());
        }
    }
    names.truncate(80);
    let prompt = if names.is_empty() { TOOL_PROTOCOL_PROMPT.into() } else { format!("{TOOL_PROTOCOL_PROMPT} Valid tool names: {}.", join(&names, ", ")) };
    agent_prompt(body, format, &prompt);
}

