//! Small questions that no provider is asked for: the length of a prompt, facts
//! about a model, and what a browser may send from another website.

use crate::kinds::{wire, Kind};
use crate::models::{field, ui_entry};
use crate::reply::Reply;
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::obj;
use vr_core::tables::{self, PROVIDER_MODELS};

// ── /v1/messages/count_tokens ───────────────────────────────────────────────

/// `countValueChars(value)`: all letters of the texts, names of fields included.
fn letters(v: &Value) -> usize {
    match v {
        Value::Null => 0,
        Value::String(s) => js::len(s),
        Value::Number(_) | Value::Bool(_) => js::to_string(v).len(),
        Value::Array(all) => all.iter().map(letters).sum(),
        Value::Object(o) => o.iter().map(|(k, v)| js::len(k) + letters(v)).sum(),
    }
}
/// `countContentBlockChars(block)`
fn letters_of_block(block: &Value) -> usize {
    match block.g("type").s() {
        "text" => letters(block.g("text")),
        "tool_use" => letters(block.g("name")) + letters(block.g("input")),
        "tool_result" => letters(block.g("content")),
        "thinking" => letters(block.g("thinking")),
        _ => letters(block),
    }
}
/// `estimateAnthropicInputTokens(body)`
fn tokens(body: &Value) -> usize {
    let message = |m: &Value| match m.g("content") {
        Value::Array(blocks) => blocks.iter().map(letters_of_block).sum(),
        content => letters(content),
    };
    let all = letters(body.g("system")) + letters(body.g("tools")) + body.g("messages").arr().iter().map(message).sum::<usize>();
    all.div_ceil(4)
}
/// Without a body: it was not JSON.
pub fn count_tokens(body: Option<&Value>) -> Reply {
    let (status, answer) = match body {
        Some(body) => (200, obj! { "input_tokens": tokens(body) }),
        None => (400, obj! { "error": "Invalid JSON body" }),
    };
    let mut reply = Reply::plain(status, &answer);
    reply.headers.extend(preflight("POST, OPTIONS", true).headers);
    reply
}

// ── /v1/models/info ─────────────────────────────────────────────────────────

fn address_of(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "llm" | "imageToText" => "/v1/chat/completions",
        "image" => "/v1/images/generations",
        "tts" => "/v1/audio/speech",
        "stt" => "/v1/audio/transcriptions",
        "embedding" => "/v1/embeddings",
        "webSearch" => "/v1/search",
        "webFetch" => "/v1/fetch",
        _ => return None,
    })
}
/// `buildInfo({ … })`
fn facts(alias: &str, provider: &str, model: &Value, kind: &str, info: &'static Value) -> Value {
    let id = model.g("id");
    let mut out = obj! {
        "id": format!("{alias}/{}", js::to_string(id)), "name": js::or(model.g("name"), id).clone(), "kind": kind, "owned_by": alias,
        "endpoint": address_of(kind).map_or(NULL.clone(), Value::from)
    };
    for k in ["params", "capabilities", "options", "dimensions", "contextWindow"] {
        out.set_opt(k, model.opt(k).filter(|v| v.t()).cloned());
    }
    if kind == "tts" && matches!(provider, "elevenlabs" | "edge-tts" | "deepgram" | "inworld" | "local-device") {
        out.set("voicesUrl", format!("/v1/audio/voices?provider={provider}"));
    }
    if kind == "webSearch" {
        let config = field(info, "searchConfig");
        for (k, theirs) in [("searchTypes", "searchTypes"), ("exaSearchTypes", "exaSearchTypes"), ("maxResults", "maxMaxResults"), ("required", "requiredOptions")] {
            out.set_opt(k, config.opt(theirs).filter(|v| v.t()).cloned());
        }
    }
    out
}
/// `lookup(fullId, requestedKind)`
fn lookup(id: &str, wanted: &str) -> Option<Value> {
    let (alias, name) = id.split_once('/')?;
    let provider = tables::id_of_alias(alias);
    let info = ui_entry(provider);
    let list = PROVIDER_MODELS.opt(alias).or_else(|| PROVIDER_MODELS.opt(provider)).map_or(&[][..], J::arr);
    let kind_of = |m: &'static Value| js::or(m.g("kind"), m.g("type")).nes().unwrap_or("llm");
    if let Some(m) = list.iter().find(|m| m.g("id") == name && (wanted.is_empty() || kind_of(m) == wanted)) {
        return Some(facts(alias, provider, m, kind_of(m), info));
    }
    let shown = info.g("display").g("name");
    if name == "search" && (field(info, "searchConfig").t() || field(info, "searchViaChat").t()) {
        let params: &[&str] = if provider == "exa" {
            &["query", "max_results", "search_type", "exa_options", "exa_options.contents"]
        } else {
            &["query", "max_results", "country", "language", "time_range", "domain_filter", "search_type"]
        };
        let title = format!("{} Search", shown.nes().unwrap_or(provider));
        return Some(facts(alias, provider, &obj! { "id": "search", "name": title, "params": Value::from(params) }, "webSearch", info));
    }
    if name == "fetch" && field(info, "fetchConfig").t() {
        let title = format!("{} Fetch", js::opt_to_string(info.g("display").opt("name")));
        let params = Value::from(&["url", "format", "max_characters"][..]);
        return Some(facts(alias, provider, &obj! { "id": "fetch", "name": title, "params": params }, "webFetch", info));
    }
    None
}
/// `GET /v1/models/info?id=…&kind=…`
pub fn model(id: &str, kind: &str) -> Reply {
    let refuse = |status, message: &str, kind: &str| Reply::json(status, &obj! { "error": obj! { "message": message, "type": kind } });
    if id.is_empty() {
        return refuse(400, "Missing required query param: id (e.g. ?id=openai/dall-e-3)", "invalid_request_error");
    }
    lookup(id, kind).map_or_else(|| refuse(404, &format!("Model not found: {id}"), "not_found"), |found| Reply::json(200, &found))
}

// ── OPTIONS ─────────────────────────────────────────────────────────────────

/// What may be sent to a path below `/v1/`; `None` where Node knows better.
pub fn methods(endpoint: &str) -> Option<Reply> {
    let one = |under: &str| endpoint.strip_prefix(under).is_some_and(|rest| !rest.is_empty() && !rest.contains('/'));
    Some(match endpoint {
        "models/info" | "audio/voices" => preflight("GET, OPTIONS", false),
        "chat/completions" | "messages" | "responses" | "responses/compact" | "api/chat" => preflight("GET, POST, OPTIONS", true),
        "messages/count_tokens" => preflight("POST, OPTIONS", true),
        _ if Kind::at(endpoint).is_some() => preflight("POST, OPTIONS", true),
        "models" => preflight("GET, OPTIONS", true),
        _ if one("models/") || one("videos/") => preflight("GET, OPTIONS", true),
        _ => return None,
    })
}
pub fn preflight(methods: &str, headers: bool) -> Reply {
    let all = [("access-control-allow-origin", "*"), ("access-control-allow-methods", methods), ("access-control-allow-headers", "*")];
    Reply { headers: wire::headers(&all[..if headers { 3 } else { 2 }], &NULL), ..Reply::empty(200) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_are_counted_like_in_node() {
        let body = js::parse(
            r#"{"system":[{"type":"text","text":"abcd"}],"tools":[{"name":"x","n":1.50,"b":true}],
                "messages":[{"role":"user","content":"\ud83d\ude00é"},{"content":[{"type":"tool_use","name":"ab","input":{"k":[1,2]}},{"type":"other","z":"12"},"xyz",null]},5]}"#,
        );
        // 4+4+4+4 for the system, 4+1+1+3+1+4 for the tools, 3, 2+3, 4+5+1+2, 3
        assert_eq!(tokens(&body.unwrap()), 53usize.div_ceil(4));
    }
}
