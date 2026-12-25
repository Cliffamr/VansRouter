//! Port of `open-sse/translator` and `open-sse/rtk`.
//!
//! Functions keep the names of their JS counterparts (snake_case) and work on
//! the same dynamic shapes, so a diff against the original stays readable and
//! recorded calls can be replayed one to one (see `rust/parity`).

pub mod claude;
pub mod commandcode;
pub mod concerns;
pub mod gemini;
pub mod ollama;
pub mod openai_claude;
pub mod responses;
pub mod rtk;
pub mod session;
pub mod thinking;

use vr_core::js::{self, *};
use vr_core::obj;
use vr_core::tables::quirk;

/// Provider formats this crate can write and read back. Kiro, Cursor, Gemini
/// CLI and Antigravity upstreams are served by the Node process.
pub fn supports_target(format: &str) -> bool {
    matches!(format, "openai" | "openai-responses" | "claude" | "gemini" | "vertex" | "ollama" | "commandcode")
}
/// Client formats this crate can read.
pub fn supports_source(format: &str) -> bool {
    matches!(format, "openai" | "openai-responses" | "claude" | "gemini" | "gemini-cli" | "antigravity")
}

pub struct Request<'a> {
    pub source: &'a str,
    pub target: &'a str,
    pub model: &'a str,
    pub stream: bool,
    /// Connection record; `_clientSessionId` is filled in as a side effect.
    pub credentials: &'a mut Value,
    pub provider: &'a str,
    pub strip: &'a [String],
    pub connection: &'a str,
}

fn strip_content_types(body: &mut Value, strip: &[String]) {
    let has = |k: &str| strip.iter().any(|s| s == k);
    let (image, audio) = (has("image"), has("audio"));
    if !image && !audio {
        return;
    }
    for msg in items_mut(body, "messages") {
        let Some(Value::Array(c)) = msg.gm("content") else { continue };
        c.retain(|p| match p.g("type").s() {
            "image_url" | "image" => !image,
            "audio_url" | "input_audio" => !audio,
            _ => true,
        });
        if c.is_empty() {
            msg.set("content", "");
        }
    }
}
fn client_last_role(body: &Value) -> Option<Value> {
    if let Value::Array(m) = body.g("messages") {
        return m.last().and_then(|m| m.opt("role").cloned());
    }
    let items = if body.g("contents").is_array() { body.g("contents") } else { body.g("input") };
    matches!(items.arr().last().g("role").s(), "assistant" | "model").then(|| "assistant".into())
}
fn to_openai(r: &Request, mut body: Value, keep_cache: bool) -> Value {
    match r.source {
        "claude" => openai_claude::claude_to_openai_request(r.model, &mut body, r.stream, keep_cache),
        "openai-responses" => responses::responses_to_openai_request(&body),
        "gemini" | "gemini-cli" => gemini::gemini_to_openai_request(r.model, &body, r.stream),
        "antigravity" => gemini::antigravity_to_openai_request(r.model, &body, r.stream),
        _ => body,
    }
}
fn from_openai(r: &Request, mut body: Value) -> Value {
    let session = r.credentials.g("_clientSessionId");
    match r.target {
        "claude" => openai_claude::openai_to_claude_request(r.model, &mut body, r.stream),
        "openai-responses" => responses::openai_to_responses_request(r.model, &body),
        "gemini" => gemini::openai_to_gemini_request(r.model, &body, session.s()),
        "vertex" => gemini::openai_to_vertex_request(r.model, &body, session.s()),
        "ollama" => ollama::openai_to_ollama_request(r.model, &body, r.stream),
        "commandcode" => commandcode::openai_to_commandcode_request(r.model, &body, r.stream, session),
        _ => body,
    }
}
/// `translateRequest(source, target, model, body, stream, credentials, provider, …)`
pub fn translate_request(r: &mut Request, client: &mut Value) -> Value {
    let last_role = client_last_role(client);
    strip_content_types(client, r.strip);
    thinking::normalize_thinking_config(client);
    concerns::ensure_tool_call_ids(client);
    concerns::fix_missing_tool_responses(client);
    concerns::ensure_fitted_tool_names(client, concerns::TOOL_NAME_MAX_LENGTH);
    let names = client.g("_toolNameMap").clone();
    let intent = thinking::capture_thinking(client);
    let session = session::capture_session_id(client, r.credentials, r.connection, r.target);
    r.credentials.set("_clientSessionId", session);
    let keep_cache = r.target == "openai" && quirk(r.provider, "preserveCacheControl").t();

    let mut body = if r.source == r.target { std::mem::take(client) } else { client.clone() };
    if r.source != r.target {
        if names.t() {
            // How a JS `Map` looks once it is written out.
            client.set("_toolNameMap", js::empty());
        }
        if r.source != "openai" {
            body = to_openai(r, body, keep_cache);
        }
        if r.target != "openai" {
            body = from_openai(r, body);
        }
    }
    thinking::apply_thinking(r.target, r.model, &mut body, r.provider, &intent);
    match r.target {
        "openai" => concerns::filter_to_openai_format(&mut body, keep_cache),
        "claude" => {
            claude::prepare_claude_request(&mut body, r.provider);
            if let Some(Value::Array(m)) = body.gm("messages") {
                claude::ensure_trailing_user_turn(m, last_role.as_ref());
            }
        }
        _ => {}
    }
    if map::size(&names) > 0 {
        if !body.g("_toolNameMap").t() {
            body.set("_toolNameMap", names);
        } else if let Some(m) = body.gm("_toolNameMap") {
            map::entries(&names).iter().for_each(|e| map::set(m, e.at(0).clone(), e.at(1).clone()));
        }
    }
    body
}

/// Chunks for the client, plus the OpenAI form in between when both ends
/// speak something else (used for request logs).
#[derive(Default)]
pub struct Translated {
    pub chunks: Vec<Value>,
    pub openai: Option<Vec<Value>>,
}
type Converted = Result<Option<Vec<Value>>, String>;

/// Provider format → OpenAI; `None` when no such translator exists.
fn response_to_openai(format: &str, chunk: &Value, state: &mut Value) -> Option<Converted> {
    Some(match format {
        "claude" => Ok(openai_claude::claude_to_openai_response(chunk, state)),
        "gemini" | "gemini-cli" | "antigravity" | "vertex" => Ok(gemini::gemini_to_openai_response(chunk, state)),
        "openai-responses" => Ok(responses::responses_to_openai_response(chunk, state)),
        "ollama" => Ok(ollama::ollama_to_openai_response(chunk, state)),
        "commandcode" => commandcode::commandcode_to_openai_response(chunk, state),
        _ => return None,
    })
}
/// OpenAI → client format; `None` when no such translator exists.
fn response_from_openai(format: &str, chunk: &Value, state: &mut Value) -> Option<Option<Vec<Value>>> {
    Some(match format {
        "claude" => openai_claude::openai_to_claude_response(chunk, state),
        "openai-responses" => responses::openai_to_responses_response(chunk, state),
        "antigravity" => gemini::openai_to_antigravity_response(chunk, state),
        _ => return None,
    })
}
/// `translateResponse(targetFormat, sourceFormat, chunk, state)`: `target` is
/// what the provider speaks, `source` what the client speaks. A null chunk
/// flushes. `Err` is an upstream error event that must end the stream.
pub fn translate_response(target: &str, source: &str, chunk: Value, state: &mut Value) -> Result<Translated, String> {
    let names = state.g("toolNameMap").clone();
    let mut out = Translated::default();
    if source == target {
        let mut chunk = chunk;
        if chunk.objlike() {
            if !state.g("streamToolCallIds").t() {
                state.set("streamToolCallIds", map::new());
            }
            concerns::ensure_stream_tool_call_ids(&mut chunk, state.gm("streamToolCallIds").unwrap());
        }
        let mut chunk = concerns::restore_claude_tool_name(chunk, &names);
        concerns::restore_tool_names(&mut chunk, &names);
        out.chunks.push(chunk);
        return Ok(out);
    }
    let direct = target == "openai" || source == "openai";
    out.chunks = match response_to_openai(target, &chunk, state).filter(|_| target != "openai") {
        Some(r) => r?.unwrap_or_default(),
        None => vec![chunk],
    };
    if !direct {
        out.openai = Some(out.chunks.clone());
    }
    if source != "openai" {
        let mut converted = vec![];
        let mut known = true;
        for c in &out.chunks {
            match response_from_openai(source, c, state) {
                Some(list) => converted.extend(list.unwrap_or_default()),
                None => known = false,
            }
        }
        if known {
            out.chunks = converted;
        }
    }
    if map::size(&names) > 0 {
        out.chunks.iter_mut().for_each(|c| concerns::restore_tool_names(c, &names));
    }
    Ok(out)
}

/// `initState(sourceFormat)`
pub fn init_state(source: &str) -> Value {
    let base = json!({
        "messageId": null, "model": null, "textBlockStarted": false, "thinkingBlockStarted": false, "inThinkingBlock": false,
        "currentBlockIndex": null, "toolCalls": map::new(), "streamToolCallIds": map::new(), "finishReason": null,
        "finishReasonSent": false, "usage": null, "contentBlockIndex": -1,
    });
    if source != "openai-responses" {
        return base;
    }
    spread(&base, &obj! {
        "seq": 0, "responseId": format!("resp_{}", now_ms()), "created": now_s(), "started": false, "msgTextBuf": json!({}),
        "msgItemAdded": json!({}), "msgContentAdded": json!({}), "msgItemDone": json!({}), "reasoningId": "", "reasoningIndex": -1,
        "reasoningBuf": "", "reasoningPartAdded": false, "reasoningDone": false, "inThinking": false, "funcArgsBuf": json!({}),
        "funcNames": json!({}), "funcCallIds": json!({}), "funcArgsDone": json!({}), "funcItemDone": json!({}), "customToolNames": map::new_set(),
        "responsesUsage": Value::Null, "completionPending": false, "completedSent": false,
    })
}

/// Bytes of an SSE frame for a translated chunk.
pub fn sse(chunk: &Value, format: &str) -> String {
    js::to_utf8(&concerns::format_sse(chunk, format)).into_owned()
}
