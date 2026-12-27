//! JS function id → Rust call. Paths are relative to `open-sse/` unless they
//! start with `src/`.

use crate::Args;
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use vr_core::js::{self, *};
use vr_core::tables::{self as t, *};
use vr_engine::{catalog, error, fallback, guard, nonstream, stream, usage};
use vr_translate::{claude, commandcode as cc, concerns as c, gemini as g, ollama as ol, openai_claude as oc, responses as r, rtk, session, thinking};

pub type Call = fn(&mut Args) -> Value;

fn b(v: bool) -> Value {
    v.into()
}
fn o<T: Into<Value>>(v: Option<T>) -> Value {
    v.map_or(Value::Null, Into::into)
}
fn strs(v: &Value) -> Vec<String> {
    v.arr().iter().map(|x| x.s().to_string()).collect()
}
fn set_of(v: &Value) -> HashSet<String> {
    strs(v.g("$set")).into_iter().collect()
}
fn or_n(a: &Args, i: usize, d: f64) -> f64 {
    a.opt(i).map_or(d, js::to_number)
}
/// Request translators take `(model, body, stream, credentials, options)`.
fn request(a: &mut Args, f: impl FnOnce(&str, &mut Value, bool, &Value, bool) -> Value) -> Value {
    let (model, cred, keep) = (a.v(0).clone(), a.v(3).clone(), a.v(4).g("preserveCacheControl").t());
    let stream = a.opt(2).cloned();
    let mut out = f(model.s(), a.m(1), stream.as_ref().is_some_and(|s| s.t()), &cred, keep);
    // Recorded calls may leave `model`/`stream` out or pass something else.
    for (k, v) in [("stream", &stream), ("model", &a.opt(0).cloned())] {
        if out.has(k) {
            out.set(k, v.clone().unwrap_or(json!({ "$u": 1 })));
        }
    }
    out
}
/// Response translators take `(chunk, state)` and return chunks or null.
fn response(a: &mut Args, f: impl FnOnce(&Value, &mut Value) -> Option<Vec<Value>>) -> Value {
    let chunk = a.v(0).clone();
    f(&chunk, a.m(1)).map_or(Value::Null, Value::Array)
}
/// For JS response translators that return one chunk instead of a list.
fn single(a: &mut Args, f: impl FnOnce(&Value, &mut Value) -> Option<Vec<Value>>) -> Value {
    match response(a, f) {
        Value::Array(mut v) => v.remove(0),
        v => v,
    }
}
fn pair(p: (String, String)) -> Value {
    json!({ "provider": p.0, "model": p.1 })
}

fn size(a: &Args, i: usize) -> usize {
    a.n(i).max(0.0) as usize
}
/// The context object of the drivers in `drivers.mjs`.
fn with_context(c: &Value, f: impl FnOnce(&nonstream::Context) -> Value) -> Value {
    let tools = if c.g("body").g("tools").t() { c::extract_tool_names(c.g("body").g("tools")) } else { vec![] };
    f(&nonstream::Context {
        provider: c.g("provider").s(), model: c.g("model").s(), source: c.g("sourceFormat").s(), target: c.g("targetFormat").s(), body: c.g("body"),
        tool_names: c.g("toolNameMap"), tools: &tools, client_model: c.g("clientModelId").as_str(),
    })
}
fn reply(r: Result<nonstream::Reply, nonstream::Failure>) -> Value {
    match r {
        Ok(r) => json!({ "json": r.json, "usage": r.usage, "summary": r.summary, "provider": r.provider_response }),
        Err(e) => json!({ "status": e.status, "error": e.message }),
    }
}
/// Feeds a whole provider stream, cut at the given byte offsets.
fn stream_run(a: &Args) -> Value {
    let (c, bytes) = (a.v(0), to_utf8(a.s(1)).into_owned().into_bytes());
    let mut cuts: Vec<usize> = a.v(2).arr().iter().map(|x| (to_number(x) as usize).min(bytes.len())).collect();
    cuts.extend([0, bytes.len()]);
    cuts.sort_unstable();
    cuts.dedup();
    if bytes.is_empty() {
        return json!({ "status": 502, "error": "Upstream closed stream before any useful content" });
    }
    let source = c.g("sourceFormat").s();
    let (passthrough, target, client) = stream::plan(c.g("provider").s(), source, c.g("targetFormat").s(), c.g("userAgent").s());
    let mut s = stream::SseStream::new(stream::Options {
        passthrough, target, source: client, provider: c.g("provider").s().into(), model: c.g("model").s().into(), tool_names: c.g("toolNameMap").clone(),
        session: Value::Null, body: Arc::new(c.g("body").clone()),
    });
    let mut out = String::new();
    for w in cuts.windows(2) {
        if let Err(e) = s.feed(&bytes[w[0]..w[1]], &mut out) {
            return json!({ "failed": e, "tail": stream::error_frame(504, "upstream connection lost", source) });
        }
    }
    s.flush(&mut out);
    let done = s.take_completion().map(|d| json!({ "content": d.content, "thinking": d.thinking, "usage": d.usage, "ttft": d.first_byte_at }));
    json!({ "out": out, "done": done })
}
fn breaker_run(a: &Args) -> Value {
    let (p, steps) = (a.v(0), a.v(1).arr());
    let num = |k: &str| to_number(p.g(k)) as i64;
    let mut b = fallback::Breaker::new(num("failureThreshold") as u32, num("failureWindowMs"), num("resetTimeout"));
    let mut seen = vec![];
    for s in steps {
        match s {
            Value::String(x) if x == "fail" => b.on_failure(),
            Value::String(x) if x == "reset" => b.reset(),
            Value::Number(_) => {
                js::fixed::SHIFT.fetch_add(to_number(s) as i64, Ordering::Relaxed);
            }
            _ => {}
        }
        let state = b.state.name();
        let can = (s.s() == "can").then(|| b.can_execute());
        seen.push(json!([state, can, b.retry_after_ms(), b.failures]));
    }
    js::fixed::SHIFT.store(0, Ordering::Relaxed);
    seen.into()
}
fn verdict(v: fallback::Verdict) -> Value {
    vr_core::obj! {
        "shouldFallback": v.fallback, "cooldownMs": js::n(v.cooldown_ms), "isContentFilter": M(v.content_filter.map(Value::from)),
        "newBackoffLevel": M(v.backoff_level.map(js::n)), "modelScoped": M(v.model_scoped.map(Value::from)),
        "requestScoped": M(v.request_scoped.then(|| true.into())),
    }
}

fn filter(a: &Args, name: &str) -> Value {
    if !a.v(0).is_string() || a.0.len() > 1 {
        return json!({ "$unsupported": 1 });
    }
    rtk::filters::by_name(name).unwrap().1(a.s(0)).into()
}
/// `(body, format, …)`; Kiro bodies are handled by Node.
fn inject(a: &mut Args, f: impl FnOnce(&mut Value, &str, &Args)) -> Value {
    if a.s(1) == "kiro" || a.v(0).has("conversationState") {
        return json!({ "$unsupported": 1 });
    }
    let mut body = a.m(0).take();
    f(&mut body, &a.s(1).to_string(), a);
    *a.m(0) = body;
    json!({ "$u": 1 })
}
/// Same stand-in for the compression proxy as in `golden.mjs`.
fn fake_compress(sent: &Value) -> Value {
    let cut = |v: &mut Value| {
        if let Value::String(s) = v {
            *s = js::slice(s, 0, Some((js::len(s) * 3).div_ceil(5) as isize));
        }
    };
    let mut messages = sent.g("messages").clone();
    for m in messages.arr_mut().into_iter().flatten() {
        match m.gm("content") {
            Some(Value::Array(parts)) => parts.iter_mut().filter_map(|p| p.gm("text")).for_each(cut),
            Some(c) => cut(c),
            None => {}
        }
    }
    json!({ "messages": messages, "tokens_before": 100, "tokens_after": 60, "tokens_saved": 40, "config": sent.opt("config") })
}

pub static TABLE: &[(&str, Call)] = &[
    ("src/JSON.parse", |a| {
        let why = vr_core::json_error::message(a.s(0));
        assert_eq!(js::parse(a.s(0)).is_ok(), why.is_empty(), "js::parse sees it differently");
        why.into()
    }),
    // concerns/toolCall.js
    ("translator/concerns/toolCall.js#fitToolName", |a| if a.v(0).is_string() { c::fit_tool_name(a.s(0), or_n(a, 1, 64.0) as usize, &set_of(a.v(2))).into() } else { a.v(0).clone() }),
    ("translator/concerns/toolCall.js#ensureFittedToolNames", |a| {
        let n = or_n(a, 1, 64.0) as usize;
        c::ensure_fitted_tool_names(a.m(0), n);
        a.v(0).clone()
    }),
    ("translator/concerns/toolCall.js#restoreToolName", |a| c::restore_tool_name(a.v(0), a.v(1))),
    ("translator/concerns/toolCall.js#generateToolCallId", |a| c::generate_tool_call_id(or_n(a, 0, 0.0) as usize, or_n(a, 1, 0.0) as usize, a.s(2)).into()),
    ("translator/concerns/toolCall.js#ensureToolCallIds", |a| {
        c::ensure_tool_call_ids(a.m(0));
        a.v(0).clone()
    }),
    ("translator/concerns/toolCall.js#getToolCallIds", |a| c::get_tool_call_ids(a.v(0)).into()),
    ("translator/concerns/toolCall.js#hasToolResults", |a| b(c::has_tool_results(a.v(0), a.v(1).arr()))),
    ("translator/concerns/toolCall.js#extractToolNames", |a| c::extract_tool_names(a.v(0)).into()),
    ("translator/concerns/toolCall.js#fuzzyMatchToolName", |a| if a.v(0).is_string() { c::fuzzy_match_tool_name(a.s(0), &strs(a.v(1))).into() } else { a.v(0).clone() }),
    ("translator/concerns/toolCall.js#fixMissingToolResponses", |a| {
        c::fix_missing_tool_responses(a.m(0));
        a.v(0).clone()
    }),
    ("translator/concerns/toolCall.js#defaultClaudeToolType", |a| c::default_claude_tool_type(a.v(0))),
    ("translator/concerns/toolCall.js#fallbackToolCallId", |a| c::fallback_tool_call_id(a.opt(0)).into()),
    // utils/streamHelpers.js
    ("utils/streamHelpers.js#parseSSELine", |a| o(c::parse_sse_line(a.s(0), a.s(1)))),
    ("utils/streamHelpers.js#hasValuableContent", |a| {
        // The JS returns the last operand; only its truthiness is used.
        b(c::has_valuable_content(a.v(0), a.s(1)))
    }),
    ("utils/streamHelpers.js#ensureStreamToolCallIds", |a| {
        let mut chunk = a.m(0).take();
        let r = c::ensure_stream_tool_call_ids(&mut chunk, a.m(1));
        *a.m(0) = chunk;
        b(r)
    }),
    ("utils/streamHelpers.js#fixInvalidId", |a| b(c::fix_invalid_id(a.m(0)))),
    ("utils/streamHelpers.js#formatSSE", |a| c::format_sse(a.v(0), a.s(1)).into()),
    // utils/claudeCloaking.js, utils/opencodeFingerprint.js: name restoration only
    ("utils/claudeCloaking.js#decloakStreamChunk", |a| c::restore_claude_tool_name(a.v(0).clone(), a.v(1))),
    ("utils/claudeCloaking.js#decloakToolNames", |a| c::restore_claude_tool_names(a.v(0).clone(), a.v(1))),
    ("utils/opencodeFingerprint.js#restoreToolNames", |a| a.with(0, |p| c::restore_tool_names(p, a.v(1)))),
    // formats and small concerns
    ("translator/formats/openai.js#filterToOpenAIFormat", |a| {
        let keep = a.v(1).g("preserveCacheControl").t();
        c::filter_to_openai_format(a.m(0), keep);
        a.v(0).clone()
    }),
    ("translator/formats/maxTokens.js#adjustMaxTokens", |a| c::adjust_max_tokens(a.v(0), or_n(a, 1, c::DEFAULT_MAX_TOKENS))),
    ("translator/concerns/reasoning.js#extractReasoningText", |a| c::extract_reasoning_text(a.v(0)).into()),
    ("translator/concerns/reasoning.js#liftReasoningAliases", |a| a.with(0, c::lift_reasoning_aliases)),
    ("translator/concerns/finishReason.js#toOpenAIFinish", |a| c::to_openai_finish(a.v(0), a.s(1))),
    ("translator/concerns/finishReason.js#fromOpenAIFinish", |a| if a.s(1) == "claude" { c::to_claude_stop(a.v(0)).into() } else { a.v(0).clone() }),
    ("translator/concerns/usage.js#toOpenAIUsage", |a| c::to_openai_usage(a.v(0), a.s(1))),
    ("translator/concerns/claudeMessage.js#openAICompletionToClaudeMessage", |a| c::openai_completion_to_claude_message(a.v(0), a.v(1))),
    ("translator/concerns/image.js#parseDataUri", |a| o(c::parse_data_uri(a.s(0)).map(|(m, d)| json!({ "mimeType": m, "base64": d })))),
    ("translator/concerns/modality.js#stripUnsupportedModalities", |a| {
        let (f, caps) = (a.s(1).to_string(), a.v(2).clone());
        b(c::strip_unsupported_modalities(a.m(0), &f, &caps))
    }),
    ("translator/concerns/paramSupport.js#stripUnsupportedParams", |a| {
        let (p, m) = (a.s(0).to_string(), a.s(1).to_string());
        c::strip_unsupported_params(&p, &m, a.m(2));
        a.v(2).clone()
    }),
    // concerns/thinkingUnified.js
    ("translator/concerns/thinkingUnified.js#stripThinkingSuffix", |a| if a.v(0).is_string() { t::strip_thinking_suffix(a.s(0)).into() } else { a.v(0).clone() }),
    ("translator/concerns/thinkingUnified.js#parseSuffix", |a| {
        let (m, over) = thinking::parse_suffix(a.s(0));
        json!({ "cleanModel": if a.v(0).is_string() { m.into() } else { a.v(0).clone() }, "override": over })
    }),
    ("translator/concerns/thinkingUnified.js#extractThinking", |a| thinking::extract_thinking(a.v(0))),
    ("translator/concerns/thinkingUnified.js#captureThinking", |a| thinking::capture_thinking(a.v(0))),
    ("translator/concerns/thinkingUnified.js#applyThinking", |a| {
        let (f, m, p, i) = (a.s(0).to_string(), a.s(1).to_string(), a.s(3).to_string(), a.v(4).clone());
        thinking::apply_thinking(&f, &m, a.m(2), &p, &i);
        a.v(2).clone()
    }),
    ("services/provider.js#normalizeThinkingConfig", |a| {
        thinking::normalize_thinking_config(a.m(0));
        a.v(0).clone()
    }),
    // utils/sessionManager.js
    ("utils/sessionManager.js#captureSessionId", |a| session::capture_session_id(a.v(0), a.v(1), a.s(2), a.s(3)).into()),
    ("utils/sessionManager.js#toNumericSessionId", |a| o(session::to_numeric_session_id(a.v(0)))),
    // formats/claude.js
    ("utils/claudeSignature.js#isValidClaudeSignature", |a| b(claude::is_valid_claude_signature(a.v(0)))),
    ("translator/formats/claude.js#hoistToolResultImages", |a| a.with(0, claude::hoist_tool_result_images)),
    ("translator/formats/claude.js#anchorClaudeCache", |a| {
        claude::anchor_claude_cache(a.m(0));
        a.v(0).clone()
    }),
    ("translator/formats/claude.js#hasValidContent", |a| b(claude::has_valid_content(a.v(0)))),
    ("translator/formats/claude.js#normalizeClaudePassthrough", |a| {
        let m = a.s(1).to_string();
        claude::normalize_claude_passthrough(a.m(0), &m);
        a.v(0).clone()
    }),
    ("translator/formats/claude.js#ensureTrailingUserTurn", |a| match a.v(0) {
        Value::Array(m) => {
            let mut m = m.clone();
            claude::ensure_trailing_user_turn(&mut m, a.opt(1));
            m.into()
        }
        v => v.clone(),
    }),
    // OpenAI <-> Claude
    ("translator/request/openai-to-claude.js#openaiToClaudeRequest", |a| request(a, |m, b, s, _, _| oc::openai_to_claude_request(m, b, s))),
    ("translator/response/openai-to-claude.js#openaiToClaudeResponse", |a| response(a, oc::openai_to_claude_response)),
    ("translator/request/claude-to-openai.js#claudeToOpenAIRequest", |a| request(a, |m, b, s, _, k| oc::claude_to_openai_request(m, b, s, k))),
    ("translator/response/claude-to-openai.js#claudeToOpenAIResponse", |a| response(a, oc::claude_to_openai_response)),
    // Gemini family
    ("translator/formats/gemini.js#convertOpenAIContentToParts", |a| g::openai_content_to_parts(a.v(0)).into()),
    ("translator/formats/gemini.js#extractTextContent", |a| oc::extract_text_content(a.v(0), a.s(1)).into()),
    ("translator/formats/gemini.js#cleanJSONSchemaForAntigravity", |a| {
        let v = g::clean_json_schema(a.v(0).clone());
        if v.objlike() {
            *a.m(0) = v.clone();
        }
        v
    }),
    ("translator/formats/gemini.js#sanitizeFunctionResponsePayload", |a| g::sanitize_function_response(a.v(0))),
    ("translator/formats/gemini.js#normalizeGeminiContents", |a| g::normalize_contents(a.v(0).arr(), a.s(1)).into()),
    ("translator/request/openai-to-gemini.js#openaiToGeminiRequest", |a| request(a, |m, b, _, c, _| g::openai_to_gemini_request(m, b, c.g("_clientSessionId").s()))),
    ("translator/request/openai-to-vertex.js#openaiToVertexRequest", |a| request(a, |m, b, _, c, _| g::openai_to_vertex_request(m, b, c.g("_clientSessionId").s()))),
    ("translator/request/gemini-to-openai.js#geminiToOpenAIRequest", |a| request(a, |m, b, s, _, _| g::gemini_to_openai_request(m, b, s))),
    ("translator/request/antigravity-to-openai.js#antigravityToOpenAIRequest", |a| request(a, |m, b, s, _, _| g::antigravity_to_openai_request(m, b, s))),
    ("translator/response/gemini-to-openai.js#geminiToOpenAIResponse", |a| response(a, g::gemini_to_openai_response)),
    ("translator/response/openai-to-antigravity.js#openaiToAntigravityResponse", |a| single(a, g::openai_to_antigravity_response)),
    // Responses API
    ("translator/formats/responsesApi.js#normalizeResponsesInput", |a| o(r::normalize_responses_input(a.v(0)))),
    ("translator/formats/responsesApi.js#convertResponsesApiFormat", |a| r::convert_responses_api_format(a.v(0))),
    ("translator/request/openai-responses.js#openaiResponsesToOpenAIRequest", |a| r::responses_to_openai_request(a.v(1))),
    ("translator/request/openai-responses.js#openaiToOpenAIResponsesRequest", |a| r::openai_to_responses_request(a.s(0), a.v(1))),
    ("translator/response/openai-responses.js#openaiToOpenAIResponsesResponse", |a| response(a, r::openai_to_responses_response)),
    ("translator/response/openai-responses.js#openaiResponsesToOpenAIResponse", |a| single(a, r::responses_to_openai_response)),
    // Ollama, CommandCode
    ("translator/request/openai-to-ollama.js#openaiToOllamaRequest", |a| request(a, |m, b, s, _, _| ol::openai_to_ollama_request(m, b, s))),
    ("translator/response/ollama-to-openai.js#ollamaToOpenAIResponse", |a| single(a, ol::ollama_to_openai_response)),
    ("translator/response/ollama-to-openai.js#ollamaBodyToOpenAI", |a| ol::ollama_body_to_openai(a.v(0))),
    ("translator/request/openai-to-commandcode.js#openaiToCommandCodeRequest", |a| {
        let stream = a.v(2) != &Value::Bool(false);
        cc::openai_to_commandcode_request(a.s(0), a.v(1), stream, a.v(3).g("_clientSessionId"))
    }),
    ("translator/response/commandcode-to-openai.js#commandCodeToOpenAIResponse", |a| {
        let chunk = a.v(0).clone();
        match cc::commandcode_to_openai_response(&chunk, a.m(1)) {
            Ok(None) => Value::Null,
            Ok(Some(mut v)) if chunk.g("object").s() == "chat.completion.chunk" => v.remove(0),
            Ok(Some(v)) => v.into(),
            Err(e) => json!({ "$err": e }),
        }
    }),
    // translator/index.js
    ("translator/index.js#translateRequest", |a| {
        let (source, target, model, provider) = (a.s(0).to_string(), a.s(1).to_string(), a.v(2).clone(), a.s(6).to_string());
        if !vr_translate::supports_target(&target) || !vr_translate::supports_source(&source) || provider == "claude" {
            return json!({ "$unsupported": 1 });
        }
        let stream = a.opt(4).cloned();
        let mut credentials = a.v(5).clone();
        let strip = strs(a.v(8));
        let mut body = a.v(3).clone();
        let mut r = vr_translate::Request {
            source: &source, target: &target, model: model.s(), stream: stream.as_ref().is_none_or(|s| s.t()),
            credentials: &mut credentials, provider: &provider, strip: &strip, connection: a.s(9),
        };
        let mut out = vr_translate::translate_request(&mut r, &mut body);
        // Between equal formats the result is the input itself.
        if body.has("_toolNameMap") {
            // Kept there the way it is written to JSON.
            body.set("_toolNameMap", out.g("_toolNameMap").clone());
        }
        a.0[3] = if body.is_null() { out.clone() } else { body };
        if a.0.len() > 5 {
            a.0[5] = json!({ "$skip": 1 });
        }
        if let Some(s) = stream.filter(|s| !s.is_boolean() && out.has("stream")) {
            out.set("stream", s);
        }
        out
    }),
    ("translator/index.js#translateResponse", |a| {
        let (target, source, chunk) = (a.s(0).to_string(), a.s(1).to_string(), a.v(2).clone());
        let both = |f: &str| vr_translate::supports_target(f) || vr_translate::supports_source(f);
        if !both(&target) || !both(&source) {
            return json!({ "$unsupported": 1 });
        }
        a.0[2] = json!({ "$skip": 1 });
        match vr_translate::translate_response(&target, &source, chunk, a.m(3)) {
            Ok(t) => t.chunks.into(),
            Err(e) => json!({ "$err": e }),
        }
    }),
    ("translator/index.js#initState", |a| vr_translate::init_state(a.s(0))),
    // rtk
    ("rtk/index.js#compressMessages", |a| {
        if a.v(0).g("conversationState").t() {
            return json!({ "$unsupported": 1 });
        }
        let (enabled, bytes) = (a.v(1).t(), a.opt(2).map(js::to_number).filter(|v| v.is_finite()));
        rtk::compress_messages(a.m(0), enabled, bytes).map_or(Value::Null, |s| s.to_json())
    }),
    ("rtk/autodetect.js#autoDetectFilter", |a| b(rtk::filters::auto_detect(a.s(0)).is_some())),
    ("rtk/filters/buildOutput.js#buildOutput", |a| filter(a, "build-output")),
    ("rtk/filters/dedupLog.js#dedupLog", |a| filter(a, "dedup-log")),
    ("rtk/filters/find.js#find", |a| filter(a, "find")),
    ("rtk/filters/gitDiff.js#gitDiff", |a| filter(a, "git-diff")),
    ("rtk/filters/gitLog.js#gitLog", |a| filter(a, "git-log")),
    ("rtk/filters/gitStatus.js#gitStatus", |a| filter(a, "git-status")),
    ("rtk/filters/grep.js#grep", |a| filter(a, "grep")),
    ("rtk/filters/ls.js#ls", |a| filter(a, "ls")),
    ("rtk/filters/readNumbered.js#readNumbered", |a| filter(a, "read-numbered")),
    ("rtk/filters/searchList.js#searchList", |a| filter(a, "search-list")),
    ("rtk/filters/smartTruncate.js#smartTruncate", |a| filter(a, "smart-truncate")),
    ("rtk/filters/tree.js#tree", |a| filter(a, "tree")),
    ("rtk/systemInject.js#injectSystemPrompt", |a| inject(a, |b, f, a| rtk::inject::system_prompt(b, f, a.s(2)))),
    ("rtk/caveman.js#injectCaveman", |a| inject(a, |b, f, a| rtk::inject::style_prompt(b, f, "caveman", a.s(2)))),
    ("rtk/ponytail.js#injectPonytail", |a| inject(a, |b, f, a| rtk::inject::style_prompt(b, f, "ponytail", a.s(2)))),
    ("rtk/customPrompt.js#injectCustomPrompt", |a| {
        let mut done = false;
        let mut out = inject(a, |b, f, a| done = rtk::inject::custom_prompt(b, f, a.s(2)));
        if !out.has("$unsupported") {
            out = b(done);
        }
        out
    }),
    ("rtk/terminationPrompt.js#injectTerminationPrompt", |a| inject(a, |b, f, _| rtk::inject::termination_prompt(b, f))),
    ("rtk/terminationPrompt.js#injectToolProtocolPrompt", |a| inject(a, |b, f, a| rtk::inject::tool_protocol_prompt(b, f, a.v(2).arr()))),
    ("rtk/headroom.js#compressWithHeadroom", |a| {
        use rtk::headroom as h;
        let opt = a.v(1).clone();
        let (format, model) = (opt.g("format").s(), opt.g("model").s());
        if format == "kiro" || a.v(0).has("conversationState") {
            return json!({ "$unsupported": 1 });
        }
        let mut diag = h::Diagnostics { reason: opt.g("diagnostics").g("reason").as_str().map(Into::into), ..Default::default() };
        let out = (|| {
            for (missing, why) in [(!opt.g("enabled").t(), "disabled"), (!opt.g("url").t(), "missing proxy URL"), (!a.v(0).t(), "missing request body")] {
                if missing {
                    diag.fail(why);
                    return Value::Null;
                }
            }
            let Some(plan) = h::plan(a.v(0), format, model, &mut diag) else { return Value::Null };
            let url = h::endpoint(&js::to_string(opt.g("url")));
            diag.endpoint = Some(h::mask_endpoint(&url));
            let sent = h::payload(&plan, opt.g("model"), opt.g("compressUserMessages").t());
            let data = fake_compress(&sent);
            if h::apply(&plan, a.m(0), &data, model, &mut diag) { data } else { Value::Null }
        })();
        if opt.g("diagnostics").objlike() {
            let d = spread(opt.g("diagnostics"), &diag.to_json());
            a.m(1).set("diagnostics", d);
        }
        out
    }),
    ("rtk/headroom.js#formatHeadroomLog", |a| o(rtk::headroom::format_log(a.v(0)))),
    ("rtk/headroom.js#formatHeadroomSizeLog", |a| rtk::headroom::format_size_log(a.v(0).opt("before"), a.v(0).opt("after")).into()),
    ("rtk/headroom.js#isHeadroomPhantomSavings", |a| b(rtk::headroom::is_phantom_savings(a.v(0), a.v(1).opt("before"), a.v(1).opt("after"), or_n(a, 2, 0.05)))),
    ("rtk/headroom.js#buildCompressEndpoint", |a| rtk::headroom::endpoint(a.s(0)).into()),
    ("rtk/headroom.js#maskEndpoint", |a| rtk::headroom::mask_endpoint(a.s(0)).into()),
    ("rtk/headroom.js#scrubSensitiveUrlText", |a| rtk::headroom::scrub_urls(a.s(0)).into()),
    // chat path
    ("utils/usageTracking.js#addBufferToUsage", |a| usage::add_buffer(a.v(0))),
    ("utils/usageTracking.js#filterUsageForFormat", |a| usage::filter_for_format(a.v(0), a.s(1))),
    ("utils/usageTracking.js#normalizeUsage", |a| usage::normalize(a.v(0))),
    ("utils/usageTracking.js#canonicalizeUsage", |a| usage::canonicalize(a.v(0))),
    ("utils/usageTracking.js#hasValidUsage", |a| b(usage::has_valid(a.v(0)))),
    ("utils/usageTracking.js#hasZeroCompletionWithContent", |a| b(usage::has_zero_completion(a.v(0), size(a, 1)))),
    ("utils/usageTracking.js#fixZeroCompletionUsage", |a| usage::fix_zero_completion(a.v(0), size(a, 1))),
    ("utils/usageTracking.js#extractUsage", |a| usage::extract(a.v(0))),
    ("utils/usageTracking.js#mergeUsage", |a| usage::merge(a.v(0), a.v(1))),
    ("utils/usageTracking.js#estimateInputTokens", |a| js::n(usage::estimate_input_tokens(a.v(0)))),
    ("utils/usageTracking.js#estimateOutputTokens", |a| js::n(usage::estimate_output_tokens(size(a, 0)))),
    ("utils/usageTracking.js#estimateUsage", |a| usage::estimate(usage::estimate_input_tokens(a.v(0)), size(a, 1), a.opt(2).map_or("openai", |f| f.s()))),
    ("handlers/chatCore/requestDetail.js#extractRequestConfig", |a| usage::request_config(a.v(0), a.v(1).t())),
    ("handlers/chatCore/requestDetail.js#extractUsageFromResponse", |a| usage::extract_from_response(a.v(0))),
    ("handlers/chatCore/requestDetail.js#buildRequestDetail", |a| usage::request_detail(a.v(0), a.v(1))),
    ("utils/kimiToolParser.js#normalizeKimiToolCalls", |a| {
        // Rust returns `None` when nothing was parsed out of the text.
        let (msg, new) = (a.v(0), guard::normalize_kimi(a.v(0)));
        let had = !msg.g("tool_calls").arr().is_empty();
        json!({ "message": new.clone().unwrap_or_else(|| spread(&json!({}), msg)), "hasTools": had || new.is_some(), "originalContent": msg.g("content").s() })
    }),
    ("utils/toolDeduper.js#dedupeTools", |a| {
        let mut body = vr_core::obj! { "tools": U(a.opt(0)), "messages": U(a.v(1).opt("messages")) };
        let stripped = guard::dedupe_tools(&mut body, a.v(1).g("clientTool").s(), a.v(1).g("model").s());
        if let Some(m) = body.opt("messages").cloned() {
            a.m(1).set("messages", m);
        }
        json!({ "tools": body.opt("tools").cloned().unwrap_or(json!({ "$u": 1 })), "stripped": stripped })
    }),
    ("utils/loopGuard.js#detectLoop", |a| {
        let hint = guard::detect_loop(a.v(0));
        json!({ "detected": hint.is_some(), "hint": hint })
    }),
    ("utils/clientDetector.js#detectClientTool", |a| Some(guard::detect_client(a.v(0), a.v(1))).filter(|s| !s.is_empty()).into()),
    ("utils/clientDetector.js#isNativePassthrough", |a| b(guard::is_native_passthrough(a.s(0), a.s(1)))),
    ("utils/classify429.js#looksLikeDailyQuota", |a| b(error::looks_like_daily_quota(a.v(0)))),
    ("utils/classify429.js#looksLikeQuotaExhausted", |a| b(error::looks_like_quota_exhausted(a.v(0)))),
    ("utils/classify429.js#isGeminiGenericRateLimit", |a| b(error::is_gemini_generic_rate_limit(a.v(0)))),
    ("utils/classify429.js#classify429", |a| {
        let (kind, ms) = error::classify429(a.v(0).g("body"), a.v(0).g("provider").s());
        json!({ "kind": kind, "cooldownMs": js::n(ms) })
    }),
    ("utils/classify429.js#parseRetryAfter", |a| error::parse_retry_after(a.s(0)).map(js::n).into()),
    ("utils/error.js#buildErrorBody", |a| error::body(a.n(0) as u16, a.s(1))),
    ("utils/errorLog.js#classifyError", |a| error::log_class(to_number(a.v(0).g("status")) as u16, a.v(0).g("message").s(), a.v(0).g("isPolicyError").t()).into()),
    ("utils/clinepassEnvelope.js#unwrapClinepassEnvelope", |a| match error::unwrap_envelope(a.v(0).clone(), a.s(1)) {
        Ok(v) => json!({ "body": v, "error": null }),
        Err((message, status)) => json!({ "body": null, "error": { "message": message, "status": status } }),
    }),
    ("services/accountFallback.js#getQuotaCooldown", |a| js::n(fallback::quota_cooldown(or_n(a, 0, 0.0)))),
    ("services/accountFallback.js#checkFallbackError", |a| verdict(fallback::check(a.n(0), a.v(1), or_n(a, 2, 0.0), a.s(3)))),
    ("services/accountFallback.js#isModelLockActive", |a| b(fallback::is_model_locked(a.v(0), a.s(1)))),
    ("services/accountFallback.js#getEarliestModelLockUntil", |a| o(fallback::earliest_model_lock(a.v(0)))),
    ("services/accountFallback.js#getModelLockKey", |a| fallback::model_lock_key(a.s(0)).into()),
    ("services/accountFallback.js#buildModelLockUpdate", |a| fallback::model_lock_update(a.s(0), a.n(1))),
    ("services/accountFallback.js#formatRetryAfter", |a| fallback::format_retry_after(a.v(0)).into()),
    ("services/accountFallback.js#isKimchiQuotaExhausted", |a| b(fallback::is_kimchi_exhausted(a.s(0), a.s(1)))),
    ("services/accountFallback.js#buildKimchiQuotaExhaustedUpdate", |_| fallback::kimchi_exhausted_update()),
    ("services/accountFallback.js#detectDailyQuotaExhaustion", |a| {
        let text = if a.v(1).is_string() { a.s(1).to_string() } else { stringify(a.v(1)) };
        let hit = a.v(1).t() && fallback::is_daily_quota(a.s(0), &text);
        if hit { json!({ "kind": "daily_quota", "cooldownMs": js::n(error::ms_until_midnight_utc(now_ms())) }) } else { Value::Null }
    }),
    ("services/accountFallback.js#buildDailyQuotaLockUpdate", |a| fallback::daily_lock_update(a.s(0))),
    ("utils/circuitBreaker.js#CircuitBreaker", |a| breaker_run(a)),
    ("config/runtimeConfig.js#resolveRetryEntry", |a| {
        let r = fallback::retry_for(a.n(1) as u16, a.v(0), a.n(2) as usize);
        json!({ "attempts": r.attempts, "delayMs": r.delay_ms })
    }),
    ("handlers/chatCore/streamingHandler.js#handleStreamingResponse", |a| stream_run(a)),
    ("handlers/chatCore/nonStreamingHandler.js#handleNonStreamingResponse", |a| {
        let text = a.s(2).to_string();
        with_context(a.v(0), |c| reply(nonstream::finish(c, a.s(1), &text)))
    }),
    ("handlers/chatCore/nonStreamingHandler.js#translateNonStreamingResponse", |a| nonstream::translate(a.v(0), a.s(1), a.s(2), a.v(3)).unwrap_or_else(|| a.v(0).clone())),
    ("handlers/chatCore/sseToJsonHandler.js#handleForcedSSEToJson", |a| with_context(a.v(0), |c| nonstream::from_forced_stream(c, a.s(1), a.s(2)).map_or(Value::Null, reply))),
    ("handlers/chatCore/sseToJsonHandler.js#parseSSEToOpenAIResponse", |a| match nonstream::parse_sse(a.s(0), a.s(1), &strs(a.v(2))) {
        None => Value::Null,
        Some(Ok(v)) => v,
        Some(Err(e)) => json!({ "error": e }),
    }),
    ("handlers/chatCore/sseToJsonHandler.js#responsesUsageToOpenAI", |a| nonstream::responses_usage_to_openai(a.v(0))),
    ("transformer/streamToJsonConverter.js#convertResponsesStreamToJson", |a| nonstream::responses_stream_to_json(a.s(0))),
    ("handlers/chatCore/coercedSseHandler.js#buildCoercedSSEResponse", |a| stream::coerced(a.v(0)).into()),
    ("utils/bypassHandler.js#handleBypassRequest", |a| {
        nonstream::bypass(a.v(0), a.s(1), a.s(2), a.v(3).t()).map_or(Value::Null, |(stream, body)| json!({ "stream": stream, "body": body }))
    }),
    ("utils/streamHelpers.js#buildStreamErrorBytes", |a| stream::error_frame(a.n(0) as u16, a.s(1), a.s(2)).into()),
    ("utils/responsesStreamHelpers.js#isOpenAIResponsesTerminalEvent", |a| b(stream::is_terminal_event(a.opt(0).and_then(Value::as_str), a.v(1)))),
    ("utils/responsesStreamHelpers.js#formatIncompleteOpenAIResponsesStreamFailure", |_| stream::incomplete_responses_failure().into()),
    ("src/lib/modelCatalog/sync.js#build", |a| catalog::build(a.v(0), a.v(1).arr(), vr_core::tables::CATALOG_ENTRIES.g("names"))),
    ("src/lib/modelCatalog/sync.js#slim", |a| catalog::slim(a.v(0))),
    // tables
    ("providers/capabilities.js#getCapabilitiesForModel", |a| t::capabilities(a.s(0), a.s(1))),
    ("providers/capabilities.js#isGemini4Model", |a| b(is_gemini4_model(a.s(0)))),
    ("providers/visionPatterns.js#looksLikeVisionModel", |a| b(looks_like_vision_model(a.s(0)))),
    ("providers/pricing.js#matchPattern", |a| b(match_pattern(a.s(0), a.s(1)))),
    ("providers/pricing.js#getPricingForModel", |a| pricing_for_model(a.s(0), a.s(1)).clone()),
    ("providers/pricing.js#calculateCostFromTokens", |a| js::n(cost_from_tokens(a.v(0), a.v(1)))),
    ("providers/thinkingLevels.js#getThinkingLevels", |a| o(thinking_levels(a.s(0), a.s(1)))),
    ("config/kiroConstants.js#resolveKiroEffortPath", |a| o(kiro_effort_path(a.s(0)))),
    ("config/providerModels.js#getModelTargetFormat", |a| o(model_target_format(a.s(0), a.s(1)))),
    ("config/providerModels.js#getModelSupportedFormats", |a| model_supported_formats(a.s(0), a.s(1))),
    ("config/providerModels.js#getModelType", |a| o(model_type(a.s(0), a.s(1)))),
    ("config/providerModels.js#getModelMeta", |a| find_model(a.s(0), a.s(1)).clone()),
    ("config/providerModels.js#getModelUpstreamId", |a| model_upstream_id(a.s(0), a.s(1), a.v(2)).into()),
    ("config/providerModels.js#getModelStrip", |a| model_strip(a.s(0), a.s(1)).into()),
    ("config/providerModels.js#getModelQuotaFamily", |a| model_quota_family(a.s(0), a.s(1)).into()),
    ("config/providerModels.js#getDefaultModel", |a| o(default_model(a.s(0)))),
    ("config/providerModels.js#getModelsByProviderId", |a| models_by_provider_id(a.s(0)).to_vec().into()),
    ("config/providerModels.js#findModelName", |a| model_name(a.s(0), a.s(1)).into()),
    ("services/model.js#parseModel", |a| parse_model(a.s(0))),
    ("services/model.js#resolveProviderAlias", |a| resolve_provider_alias(a.s(0)).into()),
    ("services/model.js#resolveModelAliasFromMap", |a| o(resolve_model_alias(a.s(0), a.v(1)).map(pair))),
    ("services/model.js#getModelInfoCore", |a| pair(model_info(a.s(0), a.v(1)))),
    ("services/provider.js#detectFormat", |a| detect_format(a.v(0)).into()),
    ("services/provider.js#getTargetFormat", |a| target_format(a.s(0), a.v(1)).into()),
    ("services/provider.js#resolveTransport", |a| resolve_transport(a.s(0), a.s(1)).clone()),
    ("services/provider.js#resolveOpenAICompatibleApiType", |a| openai_compatible_api_type(a.s(0), a.v(1)).into()),
    ("providers/models/helpers.js#isDeepSeekModel", |a| b(is_deepseek_model(a.s(0)))),
    ("providers/models/helpers.js#isMuseSparkModel", |a| b(is_muse_spark_model(a.s(0)))),
];
