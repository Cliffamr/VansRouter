//! Port of `utils/kimiToolParser.js`, `toolDeduper.js`, `loopGuard.js` and
//! `clientDetector.js`: small checks around one chat request.

use std::collections::{HashMap, HashSet};
use vr_core::js::{self, *};
use vr_core::jsre;
use vr_core::tables::is_deepseek_model;
use vr_translate::rtk::inject;

// ── Kimi tool calls written as text ─────────────────────────────────────────

const KIMI_PREFIX: &str = "functions.";

/// `parseJsonObject(text)`: the first balanced `{…}` at the start of `text`.
fn leading_object(text: &str) -> Option<Value> {
    let (mut depth, mut in_string, mut escape) = (0i32, false, false);
    for (i, ch) in text.char_indices() {
        if in_string {
            match ch {
                _ if escape => escape = false,
                '\\' => escape = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return parse_ok(&text[..=i]);
                }
            }
            _ => {}
        }
    }
    None
}
fn kimi_call(raw: &str, index: usize) -> Option<Value> {
    let at = raw.find('{')?;
    let header = trim(&raw[..at]);
    let m = jsre!(r"^([a-zA-Z0-9_\-/.]+)(?::([a-zA-Z0-9_\-]+))?$").exec(header)?;
    let args = leading_object(&raw[at..])?;
    let name = m.get(header, 1);
    let id = m.opt(header, 2).map_or_else(|| index.to_string(), str::to_string);
    Some(json!({ "id": format!("functions.{name}:{id}"), "type": "function", "function": { "name": name, "arguments": stringify(&args) } }))
}
/// `extractKimiToolCalls(content)`
pub fn kimi_tool_calls(content: &str) -> Vec<Value> {
    let Some(at) = content.find(KIMI_PREFIX) else { return vec![] };
    let mut calls = vec![];
    for fragment in content[at + KIMI_PREFIX.len()..].split(KIMI_PREFIX).take(64) {
        match kimi_call(fragment, calls.len()) {
            Some(c) => calls.push(c),
            None => break,
        }
    }
    calls
}
/// `normalizeKimiToolCalls(message)`: the message with structured tool calls,
/// or `None` when it has none.
pub fn normalize_kimi(message: &Value) -> Option<Value> {
    if !message.g("tool_calls").arr().is_empty() {
        return Some(message.clone());
    }
    let content = message.g("content").s();
    let calls = kimi_tool_calls(content);
    if calls.is_empty() {
        return None;
    }
    let prefix = trim(&content[..content.find(KIMI_PREFIX).unwrap_or(0)]);
    Some(spread(message, &json!({ "content": prefix, "tool_calls": calls })))
}

// ── duplicate tools ─────────────────────────────────────────────────────────

fn tool_name(t: &Value) -> &str {
    or(t.g("name"), t.g("function").g("name")).s()
}
/// `dedupeTools(body.tools, …)`: drops built-in web tools when an MCP server
/// offers the same and repeated names for DeepSeek. Returns the dropped names.
pub fn dedupe_tools(body: &mut Value, client: &str, model: &str) -> Vec<String> {
    const WEB: &[&str] = &["WebSearch", "WebFetch", "mcp__workspace__web_fetch"];
    let names: Vec<String> = body.g("tools").arr().iter().map(|t| tool_name(t).to_string()).collect();
    if names.is_empty() {
        return vec![];
    }
    let mut strip: Vec<String> = vec![];
    if client == "claude" {
        let mut drop = |on: bool, f: &dyn Fn(&str) -> bool| {
            for n in names.iter().filter(|n| on && f(n)) {
                if !strip.contains(n) {
                    strip.push(n.clone());
                }
            }
        };
        let any = |list: &[&str]| names.iter().any(|n| list.contains(&n.as_str()));
        drop(any(&["mcp__exa__web_search_exa", "mcp__exa__web_fetch_exa"]), &|n| WEB.contains(&n));
        drop(any(&["mcp__tavily__tavily_search", "mcp__tavily__tavily_extract"]), &|n| WEB.contains(&n));
        drop(names.iter().any(|n| n.starts_with("mcp__browsermcp__")), &|n| n.starts_with("mcp__Claude_in_Chrome__"));
    }
    let mut repeated = vec![];
    if is_deepseek_model(model) {
        let mut seen = HashSet::new();
        repeated.extend(names.iter().enumerate().filter(|(_, n)| !n.is_empty() && !seen.insert(n.as_str())).map(|(i, _)| i));
    }
    if strip.is_empty() && repeated.is_empty() {
        return vec![];
    }
    for msg in items_mut(body, "messages") {
        for block in items_mut(msg, "content").iter_mut().filter(|b| b.g("type").s() == "tool_result") {
            let Some(Value::Array(parts)) = block.gm("content") else { continue };
            let gone = |p: &Value| p.g("type").s() == "tool_reference" && strip.iter().any(|s| s == p.g("tool_name").s());
            let notes: Vec<String> = parts.iter().filter(|p| gone(p)).map(|p| format!("[Tool {} is unavailable]", p.g("tool_name").s())).collect();
            if notes.is_empty() {
                continue;
            }
            parts.retain(|p| !gone(p));
            if parts.is_empty() {
                parts.push(json!({ "type": "text", "text": notes.join("\n") }));
            }
        }
    }
    let mut i = 0;
    if let Some(Value::Array(tools)) = body.gm("tools") {
        tools.retain(|t| {
            i += 1;
            !repeated.contains(&(i - 1)) && !strip.iter().any(|s| s == tool_name(t))
        });
    }
    repeated.iter().map(|&i| names[i].clone()).chain(strip).collect()
}

// ── loop guard ──────────────────────────────────────────────────────────────

fn sort_keys(v: &Value) -> Value {
    match v {
        Value::Array(a) => a.iter().map(sort_keys).collect(),
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort_by(|a, b| js::cmp(a, b));
            let mut out = json!({});
            keys.into_iter().for_each(|k| out.set(k, sort_keys(&o[k])));
            js::normalize(&mut out);
            out
        }
        _ => v.clone(),
    }
}
fn call_hash(tc: &Value) -> String {
    let name = or(tc.g("function").g("name"), tc.g("name"));
    let raw = or(tc.g("function").g("arguments"), tc.g("arguments"));
    // `JSON.parse` stringifies its argument first.
    let text = if raw.t() { to_string(raw) } else { String::new() };
    let args = parse_ok(&text).map_or(text, |v| stringify(&sort_keys(&v)));
    format!("{}::{args}", if name.t() { to_string(name) } else { String::new() })
}
fn message_text(m: &Value) -> String {
    match m.g("content") {
        Value::String(s) => s.clone(),
        c => c.arr().iter().filter_map(|p| p.g("text").as_str()).collect::<Vec<_>>().join(" "),
    }
}
const MIN_TEXT: usize = 12;
fn normalize_text(t: &str) -> String {
    let s = jsre!(r"\s+", "g").replace_all(&t.to_lowercase(), " ").into_owned();
    trim(s.trim_end_matches(['.', '!', '?', '…'])).to_string()
}
fn repeated_text(messages: &[Value]) -> Option<&'static str> {
    let mut texts: Vec<String> =
        messages.iter().rev().filter(|m| m.g("role").s() == "assistant").map(message_text).filter(|t| js::len(t) >= MIN_TEXT).take(20).collect();
    texts.reverse();
    if texts.len() < 3 {
        return None;
    }
    let mut count: HashMap<String, usize> = HashMap::new();
    let mut thrice = |k: String| {
        let c = count.entry(k).or_default();
        *c += 1;
        *c >= 3
    };
    if texts.iter().map(|t| normalize_text(t)).filter(|t| js::len(t) >= MIN_TEXT).any(&mut thrice) {
        return Some("You have repeated the same response multiple times without making progress. This is a text loop — you are NOT moving forward. STOP repeating yourself. Either call a tool to act, or give your final answer now with the information you already have.");
    }
    let mut count: HashMap<String, usize> = HashMap::new();
    for t in texts.iter().filter(|t| js::len(t) <= 4096) {
        let mut seen = HashSet::new();
        for s in t.split(['\n', '.', '!', '?', '…']).map(normalize_text).filter(|s| js::len(s) >= MIN_TEXT) {
            if !seen.insert(s.clone()) {
                continue;
            }
            let c = count.entry(s).or_default();
            *c += 1;
            if *c >= 3 {
                return Some("You keep repeating the same planning statement without acting on it. STOP planning in circles. Either execute a tool call NOW, or provide your final answer with current knowledge. Do not restate your plan again.");
            }
        }
    }
    None
}
/// `detectLoop(body)`: the hint for the model when it is going in circles.
pub fn detect_loop(body: &Value) -> Option<&'static str> {
    let messages = body.g("messages").as_array().filter(|m| !m.is_empty())?;
    let mut seq: Vec<String> = messages
        .iter()
        .rev()
        .filter(|m| m.g("role").s() == "assistant")
        .flat_map(|m| m.g("tool_calls").arr().iter().rev())
        .take(40)
        .map(call_hash)
        .collect();
    seq.reverse();
    if seq.len() >= 3 {
        let mut count: HashMap<&str, usize> = HashMap::new();
        for h in &seq {
            let c = count.entry(h).or_default();
            *c += 1;
            if *c >= 3 {
                return Some("You have called the same tool with identical arguments multiple times with no new progress. STOP repeating. Summarize findings from existing results or change your strategy.");
            }
        }
        for size in (2..=(seq.len() / 2).min(6)).rev() {
            for start in 0..=seq.len() - size * 2 {
                let (pattern, mut hits, mut pos) = (&seq[start..start + size], 0, 0);
                while pos + size <= seq.len() {
                    let same = &seq[pos..pos + size] == pattern;
                    hits += same as usize;
                    pos += if same { size } else { 1 };
                }
                if hits >= 2 {
                    return Some("You have repeated the same sequence of tool calls multiple times. This is a loop. STOP this pattern immediately. Summarize what you have already found or take a completely different approach.");
                }
            }
        }
    }
    repeated_text(messages)
}
/// `applyLoopGuard(body, format, …)`: adds the hint to the last user or tool
/// message. Returns whether a loop was found.
pub fn apply_loop_guard(body: &mut Value, format: &str) -> bool {
    let Some(hint) = detect_loop(body) else { return false };
    inject::termination_prompt(body, format);
    if let Some(Value::Array(msgs)) = body.gm("messages") {
        let last = msgs.len().wrapping_sub(1);
        let target = msgs.iter().enumerate().rposition(|(i, m)| matches!(m.g("role").s(), "user" | "tool") || (i == last && m.g("role").s() == "assistant"));
        if let Some(i) = target {
            let hint = format!("\n\n[ROUTER NOTE: {hint}]");
            match msgs[i].gm("content") {
                Some(Value::String(s)) => {
                    if !s.contains("[ROUTER NOTE:") {
                        s.push_str(&hint);
                    }
                }
                Some(Value::Array(a)) => {
                    if !a.iter().any(|p| p.g("text").s().contains("[ROUTER NOTE:")) {
                        a.push(json!({ "type": "text", "text": hint }));
                    }
                }
                _ => msgs[i].set("content", trim_start(&hint)),
            }
        }
    }
    true
}

// ── clients ─────────────────────────────────────────────────────────────────

/// `detectClientTool(headers, body)`; `""` when unknown.
pub fn detect_client(headers: &Value, body: &Value) -> &'static str {
    let h = |k: &str| headers.g(k).s().to_lowercase();
    let ua = h("user-agent");
    if body.g("userAgent").s() == "antigravity" {
        "antigravity"
    } else if ua.contains("githubcopilotchat") || h("openai-intent") == "conversation-panel" || h("x-initiator") == "user" {
        "github-copilot"
    } else if ua.contains("claude-cli") || ua.contains("claude-code") || h("x-app") == "cli" {
        "claude"
    } else if ua.contains("gemini-cli") {
        "gemini-cli"
    } else if ua.contains("codex-cli") {
        "codex"
    } else if ua.contains("deepseek-tui") {
        "deepseek-tui"
    } else {
        ""
    }
}
/// `isNativePassthrough(clientTool, provider)`
pub fn is_native_passthrough(client: &str, provider: &str) -> bool {
    match client {
        "claude" => provider == "claude" || provider == "anthropic" || provider.starts_with("anthropic-compatible"),
        "gemini-cli" | "antigravity" | "codex" => provider == client,
        _ => false,
    }
}
