//! Port of `translator/formats/claude.js` and `utils/claudeSignature.js`.
//!
//! OAuth cloaking (`applyCloaking`, `cloakClaudeTools`) is not ported: those
//! requests are served by the Node process.

use crate::concerns::DEFAULT_MAX_TOKENS;
use std::collections::HashSet;
use vr_core::js::{self, *};
use vr_core::tables::{self, capabilities, is_deepseek_model, quirk};
use vr_core::{jsre, obj};

fn cache_1h() -> Value {
    json!({ "type": "ephemeral", "ttl": "1h" })
}
fn cache_5m() -> Value {
    json!({ "type": "ephemeral" })
}
fn text_block(t: impl Into<Value>) -> Value {
    json!({ "type": "text", "text": t.into() })
}
fn kind(b: &Value) -> &str {
    b.g("type").s()
}
fn is_thinking(b: &Value) -> bool {
    matches!(kind(b), "thinking" | "redacted_thinking")
}
/// `content: {block}` → `content: [{block}]`
fn normalize_message_content(msg: &mut Value) {
    if msg.g("content").is_object() {
        let mut c = msg.take_key("content");
        c.del("cache_control");
        msg.set("content", vec![c]);
    }
}
fn last_cacheable_tool(tools: &Value) -> Option<usize> {
    tools.arr().iter().rposition(|t| t.g("defer_loading") != &Value::Bool(true))
}
fn marked(b: &Value) -> bool {
    b.g("cache_control").t()
}
fn count_cache_blocks(body: &Value) -> usize {
    let direct = body.g("system").arr().iter().chain(body.g("tools").arr()).filter(|b| marked(b)).count();
    direct + body.g("messages").arr().iter().flat_map(|m| m.g("content").arr()).filter(|b| marked(b)).count()
}
/// Keep at most four breakpoints: the system/tools heads plus the latest ones.
fn cap_cache_blocks(body: &mut Value) {
    #[derive(PartialEq, Clone, Copy)]
    enum At {
        System(usize),
        Tool(usize),
        Msg(usize, usize),
    }
    let mut all = vec![];
    let scan = |v: &Value| v.arr().iter().enumerate().filter(|(_, b)| marked(b)).map(|(i, _)| i).collect::<Vec<_>>();
    all.extend(scan(body.g("system")).into_iter().map(At::System));
    all.extend(scan(body.g("tools")).into_iter().map(At::Tool));
    for (i, m) in body.g("messages").arr().iter().enumerate() {
        all.extend(scan(m.g("content")).into_iter().map(|j| At::Msg(i, j)));
    }
    let heads = [body.g("system").arr().len().checked_sub(1).map(At::System), last_cacheable_tool(body.g("tools")).map(At::Tool)];
    let (head, rest): (Vec<At>, Vec<At>) = all.into_iter().partition(|a| heads.contains(&Some(*a)));
    let drop = rest.len().saturating_sub(4 - head.len());
    for at in &rest[..drop] {
        let slot = match *at {
            At::System(i) => items_mut(body, "system").get_mut(i),
            At::Tool(i) => items_mut(body, "tools").get_mut(i),
            At::Msg(i, j) => items_mut(body, "messages").get_mut(i).and_then(|m| items_mut(m, "content").get_mut(j)),
        };
        slot.unwrap().del("cache_control");
    }
}
/// Move images out of tool results into the same user turn.
pub fn hoist_tool_result_images(body: &mut Value) {
    for msg in items_mut(body, "messages") {
        if msg.g("role").s() != "user" {
            continue;
        }
        let mut hoisted = vec![];
        for block in items_mut(msg, "content") {
            if kind(block) != "tool_result" || !block.g("content").arr().iter().any(|c| kind(c) == "image") {
                continue;
            }
            let id = js::opt_to_string(block.opt("tool_use_id"));
            let Some(Value::Array(c)) = block.gm("content") else { continue };
            let (images, rest): (Vec<Value>, Vec<Value>) = std::mem::take(c).into_iter().partition(|c| kind(c) == "image");
            *c = if rest.is_empty() { vec![text_block("(image attached below)")] } else { rest };
            hoisted.push(text_block(format!("[Image from tool result {id}]")));
            hoisted.extend(images);
        }
        if let Some(Value::Array(c)) = msg.gm("content") {
            c.extend(hoisted);
        }
    }
}
/// Put a 5 minute breakpoint on the last block that accepts one.
fn mark_last_cacheable(msg: &mut Value) -> bool {
    match items_mut(msg, "content").iter_mut().rev().find(|b| b.objlike() && !is_thinking(b)) {
        Some(b) => {
            b.set("cache_control", cache_5m());
            true
        }
        None => false,
    }
}
fn mark_final_tool_results(body: &mut Value) {
    let Some(last) = body.g("messages").arr().last() else { return };
    let c = last.g("content").arr();
    if last.g("role").s() != "user" || !c.iter().any(|b| kind(b) == "tool_result") || c.iter().any(marked) || count_cache_blocks(body) >= 4 {
        return;
    }
    mark_last_cacheable(items_mut(body, "messages").last_mut().unwrap());
}
/// `anchorClaudeCache(body)`: re-anchor breakpoints on a passthrough body.
pub fn anchor_claude_cache(body: &mut Value) {
    if !body.objlike() {
        return;
    }
    items_mut(body, "messages").iter_mut().for_each(normalize_message_content);
    for t in items_mut(body, "tools") {
        if t.g("defer_loading") == &Value::Bool(true) {
            t.del("cache_control");
        }
    }
    if let Some(b) = items_mut(body, "system").last_mut() {
        b.set("cache_control", cache_1h());
    }
    if let Some(i) = last_cacheable_tool(body.g("tools")) {
        items_mut(body, "tools")[i].set("cache_control", cache_1h());
    }
    if count_cache_blocks(body) >= 4 {
        cap_cache_blocks(body);
        return;
    }
    if !body.g("messages").is_array() {
        return;
    }
    let mut anchored = false;
    for msg in items_mut(body, "messages").iter_mut().rev() {
        if !msg.g("content").is_array() {
            continue;
        }
        for b in items_mut(msg, "content") {
            b.del("cache_control");
        }
        if !anchored && msg.g("role").s() == "assistant" {
            anchored = mark_last_cacheable(msg);
        }
    }
    if !anchored {
        for msg in items_mut(body, "messages").iter_mut().rev() {
            if mark_last_cacheable(msg) {
                break;
            }
        }
    }
    mark_final_tool_results(body);
}
/// `hasValidContent(msg)`
pub fn has_valid_content(msg: &Value) -> bool {
    let ok = |b: &Value| match kind(b) {
        "text" => !js::trim(b.g("text").s()).is_empty(),
        k => matches!(k, "tool_use" | "tool_result" | "image" | "document" | "container_upload"),
    };
    match msg.g("content") {
        Value::String(s) => !js::trim(s).is_empty(),
        Value::Array(a) => a.iter().any(ok),
        c @ Value::Object(_) => ok(c),
        _ => false,
    }
}
fn content_array(msg: &Value) -> Vec<Value> {
    match msg.g("content") {
        Value::Array(a) => a.clone(),
        _ => vec![obj! { "type": "text", "text": U(msg.opt("content")) }],
    }
}
/// Drop text after a tool call and merge consecutive turns of one role.
fn fix_tool_use_ordering(mut messages: Vec<Value>) -> Vec<Value> {
    if messages.len() <= 1 {
        return messages;
    }
    for msg in &mut messages {
        if msg.g("role").s() == "assistant" && msg.g("content").arr().iter().any(|b| kind(b) == "tool_use") {
            let mut found = false;
            msg.gm("content").and_then(JMut::arr_mut).unwrap().retain(|b| {
                found |= kind(b) == "tool_use";
                kind(b) == "tool_use" || is_thinking(b) || !found
            });
        }
    }
    let mut merged: Vec<Value> = vec![];
    for msg in messages {
        let content = content_array(&msg);
        match merged.last_mut() {
            Some(last) if last.opt("role") == msg.opt("role") => {
                let (mut results, mut other): (Vec<Value>, Vec<Value>) = content_array(last).into_iter().partition(|b| kind(b) == "tool_result");
                let (r2, o2): (Vec<Value>, Vec<Value>) = content.into_iter().partition(|b| kind(b) == "tool_result");
                results.extend(r2);
                other.extend(o2);
                results.extend(other);
                last.set("content", results);
            }
            _ => merged.push(obj! { "role": U(msg.opt("role")), "content": content }),
        }
    }
    merged
}
/// Haiku before 5 has neither adaptive thinking nor effort.
fn adaptive_unsupported(model: &str) -> bool {
    if !jsre!("haiku", "i").test(model) {
        return false;
    }
    match jsre!(r"haiku[-._]?(\d+)|(?<![\d.])(\d+)(?:[-._]\d+)?[-._]?haiku", "i").exec(model) {
        Some(m) => m.opt(model, 1).or(m.opt(model, 2)).and_then(|v| v.parse::<f64>().ok()).is_some_and(|v| v < 5.0),
        None => true,
    }
}
fn blank_thinking(b: &Value) -> bool {
    kind(b) == "thinking" && js::trim(&if b.g("thinking").is_null() { String::new() } else { js::to_string(b.g("thinking")) }).is_empty()
}
fn anthropic_serving(p: &str) -> bool {
    p == "claude" || p.starts_with("anthropic-compatible")
}
fn thinking_placeholder(provider: &str, unsigned: bool) -> Value {
    let mut b = json!({ "type": "thinking", "thinking": "." });
    if provider != "deepseek" && !unsigned {
        b.set("signature", default_signature());
    }
    b
}
fn default_signature() -> Value {
    tables::SIGNATURES.g("DEFAULT_THINKING_CLAUDE_SIGNATURE").clone()
}
/// `ensureTrailingUserTurn(messages, originalLastRole)`
pub fn ensure_trailing_user_turn(messages: &mut Vec<Value>, client_last_role: Option<&Value>) {
    if client_last_role.s() != "assistant" && messages.last().g("role").s() == "assistant" {
        messages.push(json!({ "role": "user", "content": [{ "type": "text", "text": "Continue." }] }));
    }
}

/// `isValidClaudeSignature(signature)`
pub fn is_valid_claude_signature(raw: &Value) -> bool {
    let sig = js::trim(raw.s());
    let sig = sig.split_once('#').map_or(sig, |(_, s)| js::trim(s));
    let decode = |s: &str| js::b64_decode(s);
    if sig.len() > 32 * 1024 * 1024 {
        return false;
    }
    match sig.as_bytes().first() {
        Some(b'E') => decode(sig).first() == Some(&0x12),
        Some(b'R') => {
            let outer = decode(sig);
            outer.first() == Some(&0x45) && decode(&String::from_utf8_lossy(&outer)).first() == Some(&0x12)
        }
        _ => false,
    }
}

/// `normalizeClaudePassthrough(body, model)`: make beta-only client shapes
/// acceptable to the Messages API.
pub fn normalize_claude_passthrough(body: &mut Value, model: &str) {
    if !body.objlike() {
        return;
    }
    let old_haiku = adaptive_unsupported(model);
    if old_haiku && body.g("thinking").g("type").s() == "adaptive" {
        body.set("thinking", json!({ "type": "enabled", "budget_tokens": 10000 }));
    }
    if old_haiku && !body.g("output_config").g("effort").is_null() {
        let oc = body.gm("output_config").unwrap();
        oc.del("effort");
        if oc.as_object().is_some_and(|m| m.is_empty()) {
            body.del("output_config");
        }
    }
    let Some(Value::Array(list)) = body.gm("messages") else { return };
    let last_role = list.last().and_then(|m| m.opt("role").cloned());
    list.iter_mut().for_each(normalize_message_content);

    // Mid-conversation system turns move to the top-level field.
    let mut system: Vec<Value> = vec![];
    let mut messages = Vec::with_capacity(list.len());
    let mut hoisted = vec![];
    for msg in std::mem::take(list) {
        if msg.g("role").s() != "system" {
            messages.push(msg);
            continue;
        }
        let text = match msg.g("content") {
            Value::String(s) => s.clone(),
            Value::Array(a) => a
                .iter()
                .map(|b| match b {
                    Value::String(s) => s.clone(),
                    b => crate::concerns::text_or_empty(b.g("text")),
                })
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
        if !js::trim(&text).is_empty() {
            hoisted.push(text_block(text));
        } else {
            // Blank system turns only disappear together with a real one.
            messages.push(json!({ "$blankSystem": msg }));
        }
    }
    if hoisted.is_empty() {
        messages = messages.into_iter().map(|mut m| if m.has("$blankSystem") { m.take_key("$blankSystem") } else { m }).collect();
    } else {
        messages.retain(|m| !m.has("$blankSystem"));
        match body.g("system") {
            Value::Array(a) => system.extend(a.iter().cloned()),
            Value::String(s) if !js::trim(s).is_empty() => system.push(text_block(s.clone())),
            _ => {}
        }
        system.extend(hoisted);
        body.set("system", system);
    }

    let thinking_enabled = body.g("thinking").g("type").s() == "enabled";
    for msg in &mut messages {
        if msg.g("role").s() != "assistant" {
            continue;
        }
        let Some(Value::Array(c)) = msg.gm("content") else { continue };
        let (mut tool_use, mut kept) = (false, false);
        c.retain(|b| {
            if is_thinking(b) {
                let ok = is_valid_claude_signature(b.g("signature"));
                kept |= ok;
                return ok;
            }
            tool_use |= kind(b) == "tool_use";
            true
        });
        if thinking_enabled && !kept && tool_use {
            c.insert(0, thinking_placeholder("claude", false));
        }
    }
    messages.retain_mut(|msg| match msg.gm("content") {
        Some(Value::String(s)) => !js::trim(s).is_empty(),
        Some(Value::Array(c)) => {
            c.retain(|b| {
                let blank = kind(b) == "text" && (b.g("text").is_null() || js::trim(&js::to_string(b.g("text"))).is_empty());
                !blank && !blank_thinking(b)
            });
            !c.is_empty()
        }
        _ => true,
    });
    ensure_trailing_user_turn(&mut messages, last_role.as_ref());
    body.set("messages", messages);
}

/// `prepareClaudeRequest(body, provider, ...)`, without the OAuth cloaking step.
pub fn prepare_claude_request(body: &mut Value, provider: &str) {
    if quirk(provider, "dropOutputConfig").t() {
        body.del("output_config");
    }
    if !anthropic_serving(provider) {
        body.del("context_management");
    }
    let caps = capabilities(provider, body.g("model").s());
    if caps.g("thinkingOffType").t() && body.g("thinking").g("type").s() == "disabled" {
        body.set("thinking", json!({ "type": caps.g("thinkingOffType") }));
        if matches!(body.g("output_config").g("effort").s(), "xhigh" | "max") {
            body.gm("output_config").unwrap().set("effort", "high");
        }
    }
    if caps.g("forcedToolChoice") == &Value::Bool(false) && matches!(body.g("tool_choice").g("type").s(), "any" | "tool") {
        let choice = obj! { "type": "auto", "disable_parallel_tool_use": U(body.g("tool_choice").opt("disable_parallel_tool_use")) };
        body.set("tool_choice", choice);
    }
    if body.g("max_tokens").t() {
        let ceiling = caps.g("maxOutput").num().filter(|m| *m != 0.0).unwrap_or(DEFAULT_MAX_TOKENS);
        if js::to_number(body.g("max_tokens")) > ceiling {
            body.set("max_tokens", js::n(ceiling));
        }
        let budget = body.g("thinking").g("budget_tokens");
        if body.g("thinking").g("type").s() == "enabled" && budget.t() && js::to_number(budget) >= js::to_number(body.g("max_tokens")) {
            let b = js::to_number(budget);
            let max = (b + 1024.0).min(ceiling);
            body.set("max_tokens", js::n(max));
            if b >= max {
                body.gm("thinking").unwrap().set("budget_tokens", js::n((max - 1024.0).max(1024.0)));
            }
        }
    }
    strip_and_anchor(body, "system");

    if let Some(Value::Array(list)) = body.gm("messages") {
        let list = std::mem::take(list);
        let n = list.len();
        let last_role = list.last().and_then(|m| m.opt("role").cloned());
        let mut filtered = Vec::with_capacity(n);
        for (i, mut msg) in list.into_iter().enumerate() {
            normalize_message_content(&mut msg);
            for b in items_mut(&mut msg, "content") {
                b.del("cache_control");
            }
            if (i + 1 == n && msg.g("role").s() == "assistant") || has_valid_content(&msg) {
                filtered.push(msg);
            }
        }
        let mut filtered = fix_tool_use_ordering(filtered);
        ensure_trailing_user_turn(&mut filtered, last_role.as_ref());

        let last_is_user = filtered.last().g("role").s() == "user";
        let deepseek = provider == "deepseek" || (provider == "opencode-go" && is_deepseek_model(body.g("model").s()));
        let t = body.g("thinking").g("type").s();
        let thinking_enabled = last_is_user && (t == "enabled" || (deepseek && t == "adaptive"));
        let mut anchored = false;
        for msg in filtered.iter_mut().rev() {
            if msg.g("role").s() != "assistant" {
                continue;
            }
            let Some(Value::Array(c)) = msg.gm("content") else { continue };
            if !anchored && !c.is_empty() {
                if let Some(b) = c.iter_mut().rev().find(|b| !is_thinking(b)) {
                    b.set("cache_control", cache_5m());
                }
                anchored = true;
            }
            if !(anthropic_serving(provider) || deepseek) {
                continue;
            }
            let (mut tool_use, mut kept) = (false, false);
            c.retain_mut(|b| {
                if is_thinking(b) {
                    if blank_thinking(b) || (provider == "claude" && !is_valid_claude_signature(b.g("signature"))) {
                        return false;
                    }
                    if provider != "claude" && !deepseek {
                        b.set("signature", default_signature());
                    }
                    kept = true;
                    return true;
                }
                tool_use |= kind(b) == "tool_use";
                true
            });
            if thinking_enabled && !kept && tool_use {
                c.insert(0, thinking_placeholder(provider, deepseek));
            }
        }
        body.set("messages", filtered);
    }

    if body.g("tools").is_array() {
        if provider != "claude" {
            let supported = quirk(provider, "claudeSupportedToolTypes");
            let tools: Vec<Value> = body
                .g("tools")
                .arr()
                .iter()
                .filter(|t| {
                    let ty = t.g("type");
                    !ty.t() || ty.s() == "function" || supported.arr().contains(ty)
                })
                .map(|t| {
                    let f = t.g("function");
                    if f.t() {
                        obj! { "name": U(f.opt("name")), "description": U(f.opt("description")), "input_schema": U(f.opt("parameters")) }
                    } else if supported.is_array() {
                        t.clone()
                    } else {
                        omit(t, &["type"])
                    }
                })
                .collect();
            body.set("tools", tools);
        }
        strip_and_anchor(body, "tools");
        if body.g("tools").arr().is_empty() {
            body.del("tools");
            body.del("tool_choice");
        }
    }
    if !anthropic_serving(provider) {
        hoist_tool_result_images(body);
    }
    mark_final_tool_results(body);
}
/// Drop every marker of a list and put a 1 hour one on its last item.
fn strip_and_anchor(body: &mut Value, key: &str) {
    let list = items_mut(body, key);
    for b in list.iter_mut() {
        b.del("cache_control");
    }
    if let Some(b) = list.last_mut() {
        b.set("cache_control", cache_1h());
    }
}

/// Names seen more than once keep only their first tool (`toolDeduper.js`).
pub fn unique_names<'a>(names: impl Iterator<Item = &'a str>) -> HashSet<String> {
    names.map(String::from).collect()
}
