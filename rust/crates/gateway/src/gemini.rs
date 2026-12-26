//! Google's own format: port of `src/app/api/v1beta/models/`. Chats become
//! requests in the usual format, and the answers Google's again. Requests for
//! speech go to Google the way they are.

use crate::auth::{self, Wish};
use crate::executor::Upstream;
use crate::http::{Call, Failed, Headers, Route};
use crate::kinds::wire;
use crate::reply::{Body, Reply};
use crate::state::{blocking, App, Client};
use crate::{chat, log};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use vr_core::js::{self, J, JMut, Value};
use vr_core::jsre;
use vr_core::obj;
use vr_core::tables::{self, PROVIDER_MODELS};

const PROVIDER: &str = "gemini";
const GOOGLE: &str = "https://generativelanguage.googleapis.com/v1beta/models";
const STREAM: &str = ":streamGenerateContent";
const WHOLE: &str = ":generateContent";

/// `GET /v1beta/models`: every model there is a name for.
pub fn list() -> Reply {
    static ALL: LazyLock<String> = LazyLock::new(|| {
        let mut seen = std::collections::HashSet::new();
        let mut models = vec![];
        let mut add = |name: String, model: &Value, about: &str, how: &[&str]| {
            if seen.insert(name.clone()) {
                let shown = js::or(model.g("name"), model.g("id"));
                models.push(obj! {
                    "name": name, "displayName": shown.clone(), "description": format!("{about} model: {}", js::to_string(shown)),
                    "supportedGenerationMethods": Value::from(how), "inputTokenLimit": 128_000, "outputTokenLimit": 8192
                });
            }
        };
        for (provider, list) in PROVIDER_MODELS.as_object().into_iter().flatten() {
            for model in list.arr() {
                let id = model.g("id").s();
                add(format!("models/{provider}/{id}"), model, provider, &["generateContent"]);
                if provider == PROVIDER {
                    add(format!("models/{id}"), model, "Gemini", &["generateContent", "streamGenerateContent"]);
                }
            }
        }
        js::stringify(&obj! { "models": models })
    });
    Reply::plain_text(200, &ALL)
}

/// What the address says: `models/{provider}/{model}:{action}`, or without the provider.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    model: String,
    stream: bool,
}
impl Target {
    /// `rest` is the address after `models/`.
    pub fn of(rest: &str) -> Option<Target> {
        let parts = rest.split('/').map(|p| String::from_utf8(js::percent_decode(p)).ok()).collect::<Option<Vec<_>>>()?;
        let (provider, last) = match parts.as_slice() {
            [last] => (None, last),
            [provider, last, ..] => (Some(provider), last),
            [] => return None,
        };
        if last.is_empty() {
            return None;
        }
        let name = last.replacen(STREAM, "", 1).replacen(WHOLE, "", 1);
        Some(Target { model: provider.map_or(name.clone(), |p| format!("{p}/{name}")), stream: last.contains(STREAM) })
    }
}

// ── chat ────────────────────────────────────────────────────────────────────

/// `parts?.map(p => p.text).join("\n")`; `None` for what makes Node stumble.
fn text_of(parts: &Value) -> Option<String> {
    match parts {
        Value::Null => Some(String::new()),
        Value::Array(all) if all.iter().any(Value::is_null) => None,
        Value::Array(all) => Some(js::join(&all.iter().map(|p| p.g("text").clone()).collect::<Vec<_>>(), "\n")),
        _ => None,
    }
}
/// `convertGeminiToInternal(geminiBody, model, stream)`. `None`: Node answers it.
pub fn question(body: &Value, to: &Target) -> Option<Value> {
    if body.is_null() {
        return None;
    }
    let mut messages = vec![];
    let system = text_of(body.g("systemInstruction").g("parts"))?;
    if !system.is_empty() {
        messages.push(obj! { "role": "system", "content": system });
    }
    match body.g("contents") {
        Value::Array(all) => {
            for content in all {
                let role = if content.g("role") == "model" { "assistant" } else { "user" };
                messages.push(obj! { "role": role, "content": if content.is_null() { None } else { text_of(content.g("parts")) }? });
            }
        }
        other if other.t() => return None,
        _ => {}
    }
    let mut out = obj! { "model": to.model.as_str(), "messages": messages, "stream": to.stream };
    let wanted = body.g("generationConfig");
    for (name, theirs) in [("max_tokens", "maxOutputTokens"), ("temperature", "temperature"), ("top_p", "topP")] {
        out.set_opt(name, wanted.opt(theirs).cloned());
    }
    Some(out)
}

fn reason(finish: &Value) -> &'static str {
    match finish.s() {
        "length" => "MAX_TOKENS",
        "content_filter" => "SAFETY",
        _ => "STOP",
    }
}
/// What was thought, if anything.
fn thought(message: &Value) -> Vec<Value> {
    let text = message.g("reasoning_content");
    if text.t() { vec![obj! { "text": text.clone(), "thought": true }] } else { vec![] }
}
fn usage(counted: &Value) -> Value {
    let count = |k: &str| js::or(counted.g(k), &0.into()).clone();
    let mut out = obj! { "promptTokenCount": count("prompt_tokens"), "candidatesTokenCount": count("completion_tokens"), "totalTokenCount": count("total_tokens") };
    let thoughts = counted.g("completion_tokens_details").g("reasoning_tokens");
    if thoughts.t() {
        out.set("thoughtsTokenCount", thoughts.clone());
    }
    out
}
/// `transformOpenAISSEToGeminiSSE`: one line of the stream.
fn event(line: &str, model: &str) -> Result<Option<Value>, Failed> {
    let Some(data) = line.strip_prefix("data:").map(js::trim).filter(|d| !d.is_empty() && *d != "[DONE]") else { return Ok(None) };
    let Ok(chunk) = js::parse(data) else { return Ok(None) };
    if chunk.is_null() {
        return Err(Failed::new("Cannot read properties of null (reading 'choices')"));
    }
    let choice = chunk.g("choices").at(0);
    if !choice.t() {
        return Ok(None);
    }
    let (delta, finish) = (choice.g("delta"), choice.g("finish_reason"));
    let mut parts = thought(delta);
    if delta.g("content").t() {
        parts.push(obj! { "text": delta.g("content").clone() });
    }
    if parts.is_empty() {
        if !finish.t() {
            return Ok(None);
        }
        parts.push(obj! { "text": "" });
    }
    let mut candidate = obj! { "content": obj! { "role": "model", "parts": parts }, "index": 0 };
    if finish.t() {
        candidate.set("finishReason", reason(finish));
    }
    let mut out = obj! { "candidates": Value::Array(vec![candidate]) };
    if finish.t() && chunk.g("usage").t() {
        out.set("usageMetadata", usage(chunk.g("usage")));
        out.set("modelVersion", js::or(chunk.g("model"), &model.into()).clone());
    }
    Ok(Some(out))
}
/// `convertOpenAIResponseToGemini`: a whole answer.
fn whole(answer: &Value, model: &str) -> Option<Value> {
    let choice = answer.g("choices").at(0);
    if answer.g("candidates").t() || answer.g("error").t() || !choice.t() {
        return None;
    }
    let message = choice.g("message");
    let mut parts = thought(message);
    parts.push(obj! { "text": js::or(message.g("content"), &"".into()).clone() });
    let candidate = obj! { "content": obj! { "role": "model", "parts": parts }, "finishReason": reason(choice.g("finish_reason")), "index": 0 };
    let mut out = obj! { "candidates": Value::Array(vec![candidate]), "modelVersion": js::or(answer.g("model"), &model.into()).clone() };
    if answer.g("usage").t() {
        out.set("usageMetadata", usage(answer.g("usage")));
    }
    Some(out)
}
/// The answer to a chat, in Google's format.
pub async fn answer(mut reply: Reply, to: Target) -> Reply {
    if !reply.ok() {
        return reply;
    }
    if !to.stream {
        let Some(body) = reply.read_json().await else { return reply };
        return Reply::json(200, &whole(&body, &to.model).unwrap_or(body));
    }
    let head = [("content-type", "text/event-stream"), ("cache-control", "no-cache"), ("access-control-allow-origin", "*")];
    let body = reply.body.by_lines(move |lines, _| {
        let mut out = String::new();
        for line in lines.split('\n') {
            if let Some(event) = event(line, &to.model)? {
                out += &format!("data: {}\r\n\r\n", js::stringify(&event));
            }
        }
        Ok(out)
    });
    Reply { status: 200, headers: wire::headers(&head, &Value::Null), body }
}

// ── speech ──────────────────────────────────────────────────────────────────

fn plain_name(model: &str) -> &str {
    let name = model.strip_prefix("models/").unwrap_or(model);
    name.strip_prefix("gemini/").unwrap_or(name)
}
/// `isGeminiNativeTtsRequest(model, body)`
pub fn is_speech(to: &Target, body: &Value) -> bool {
    if to.model.contains('/') && !to.model.starts_with("gemini/") && !to.model.starts_with("models/") {
        return false;
    }
    let wants_sound = || body.g("generationConfig").g("responseModalities").arr().iter().any(|m| js::to_string(m).to_uppercase() == "AUDIO");
    let is = |m: &Value| m.g("id") == plain_name(&to.model);
    let speaks = || {
        tables::provider_models(PROVIDER).iter().any(|m| js::or(m.g("kind"), m.g("type")) == "tts" && is(m)) || tables::provider_models("gemini-tts-models").iter().any(is)
    };
    wants_sound() || speaks()
}
pub fn is_speech_ours(app: &App) -> bool {
    chat::is_ours(&app.db, PROVIDER, "").unwrap_or(false)
}
fn refuse(status: u16, message: &str) -> Reply {
    Reply::plain(status, &obj! { "error": obj! { "message": message } })
}
/// `validateGeminiNativeClientKey(request)`
fn admit(app: &App, settings: &Value, client: &Client) -> Result<(), Reply> {
    if !settings.g("requireApiKey").t() {
        return Ok(());
    }
    let key = match client.header("authorization").strip_prefix("Bearer ") {
        Some(key) => key.to_owned(),
        None => Some(client.header("x-goog-api-key")).filter(|k| !k.is_empty()).map_or_else(|| client.query("key"), str::to_owned),
    };
    if key.is_empty() {
        return Err(refuse(401, "Missing API key"));
    }
    let known = blocking(|| vr_store::keys::validate(&app.db, &key)).ok().flatten();
    known.map(drop).ok_or_else(|| refuse(401, "Invalid API key"))
}
/// `buildGeminiNativeUrl(requestUrl, model, action)`: with the client's query,
/// besides its key.
fn address(client: &Client, model: &str, stream: bool) -> String {
    let base = format!("{GOOGLE}/{model}{}", if stream { STREAM } else { WHOLE });
    let query = client.target.split_once('?').map_or("", |(_, q)| q);
    let mut kept = url::form_urlencoded::Serializer::new(String::new());
    kept.extend_pairs(url::form_urlencoded::parse(query.as_bytes()).filter(|(k, _)| k != "key"));
    let kept = kept.finish();
    if kept.is_empty() { base } else { format!("{base}?{kept}") }
}
/// `getSafeGeminiConnectionLabel(credentials)`: never an e-mail address.
fn label(account: &Value) -> String {
    let id = js::head(account.g("connectionId").nes().unwrap_or("unknown"), 8).into_owned();
    match account.g("connectionName").s() {
        name if name.is_empty() || name.contains('@') => id,
        name => format!("{name}:{id}"),
    }
}
fn limit() -> Duration {
    let set = js::env("GEMINI_NATIVE_TTS_FETCH_TIMEOUT_MS").and_then(|v| js::parse_int(&v)).filter(|n| *n > 0.0);
    Duration::from_millis(set.unwrap_or(45_000.0) as u64)
}
/// The headers of Google's answer; the body comes unpacked.
fn passed_on(up: &Upstream) -> Headers {
    let own = |k: &str| matches!(k, "content-encoding" | "content-length" | "transfer-encoding" | "connection" | "keep-alive" | "access-control-allow-origin");
    let mut out: Headers = up.headers.iter().filter(|(k, _)| !own(k.as_str())).map(|(k, v)| (k.as_str().to_owned(), crate::node::text(v))).collect();
    out.push(("access-control-allow-origin".into(), "*".into()));
    out
}

/// `forwardGeminiNativeRequest(request, body, model, action)`
pub async fn speak(app: Arc<App>, settings: Arc<Value>, client: Client, to: Target, body: Value) -> Reply {
    if let Err(refusal) = admit(&app, &settings, &client) {
        return refusal;
    }
    let model = plain_name(&to.model);
    if !jsre!(r"^[a-zA-Z0-9_.:-]+$").test(model) {
        return refuse(400, "Invalid model");
    }
    let say = |text: String| log::out(&format!("[GEMINI_NATIVE] {text}"));
    let (text, limit, action) = (wire::text(&body), limit(), if to.stream { STREAM } else { WHOLE });
    let url = address(&client, model, to.stream);
    let mut exclude: Vec<String> = vec![];
    let mut last: Option<(u16, String)> = None;
    loop {
        let account = {
            let _turn = app.turns.of(tables::resolve_provider_id(PROVIDER)).await;
            blocking(|| auth::credentials(&app.db, &app.proxies, PROVIDER, &exclude, model, Wish::Any))
        };
        let account = match account {
            Ok(account) => account,
            Err(e) => {
                log::out(&format!("Error handling Gemini request: Error: {e}"));
                return Reply::plain(500, &obj! { "error": obj! { "message": e, "code": 500 } });
            }
        };
        if !account.t() || account.g("allRateLimited").t() {
            let known = js::to_number(account.g("lastErrorCode"));
            let status = last.as_ref().map(|(s, _)| *s).unwrap_or(if known > 0.0 { known as u16 } else { 503 });
            let why = last.as_ref().map(|(_, e)| e.as_str()).filter(|e| !e.is_empty()).or(account.g("lastError").nes());
            let why = why.unwrap_or("No active credentials for provider: gemini");
            say(format!("exhausted model={model} status={status} error={why}"));
            return refuse(status, why);
        }
        let id = account.g("connectionId").s().to_owned();
        let sign = match (account.g("apiKey").nes(), account.g("accessToken").nes()) {
            (Some(key), _) => ("x-goog-api-key", key.to_owned()),
            (None, Some(token)) => ("authorization", wire::bearer(token)),
            _ => return refuse(404, "No Gemini API key configured"),
        };
        let (who, started) = (label(&account), Instant::now());
        if client.gone.is_cancelled() {
            say(format!("client aborted model={model} ms=0 conn={who}"));
            return Reply::empty(499);
        }
        say(format!("start model={model} action={action} conn={who} body={}B timeout={}", text.len(), limit.as_millis()));
        let kind = Some(client.header("content-type")).filter(|k| !k.is_empty()).unwrap_or("application/json");
        let (head, route) = (wire::headers(&[("content-type", kind), (sign.0, &sign.1)], &Value::Null), Route::default());
        let answer = tokio::select! {
            answer = tokio::time::timeout(limit, wire::send(&app, Call::post(&url, head, text.clone(), &route))) => answer,
            () = client.gone.cancelled() => {
                say(format!("client aborted model={model} ms={} conn={who}", started.elapsed().as_millis()));
                return Reply::empty(499);
            }
        };
        let failed = match answer {
            // The code of an `AbortError`.
            Err(_) => Err((504, "This operation was aborted (20)".to_owned())),
            Ok(Err(e)) => {
                let code = e.cause.as_deref().and_then(|c| c.split(':').next()).unwrap_or("TypeError");
                Err((if code == "UND_ERR_HEADERS_TIMEOUT" { 504 } else { 502 }, format!("{} ({code})", e.message)))
            }
            Ok(Ok(up)) => Ok(up),
        };
        let (status, text, reply, reached) = match failed {
            Err((status, text)) => {
                say(format!("fetch failed model={model} status={status} ms={} conn={who} error={text}", started.elapsed().as_millis()));
                let reply = refuse(status, &text);
                (status, text, reply, false)
            }
            Ok(mut up) => {
                let shown = |name: &str| Some(up.header(name)).filter(|v| !v.is_empty()).unwrap_or("?").to_owned();
                let (kind, size) = (shown("content-type"), shown("content-length"));
                say(format!("upstream model={model} status={} ms={} conn={who} ct={kind} cl={size}", up.status, started.elapsed().as_millis()));
                let headers = passed_on(&up);
                if up.ok() {
                    if let Err(e) = blocking(|| auth::clear_error(&app.db, &id, &account, model)) {
                        log::error("AUTH", format!("database: {e}"));
                    }
                    return Reply { status: up.status, headers, body: Body::Stream(up.stream()) };
                }
                let text = up.text().await.unwrap_or_default();
                (up.status, text.clone(), Reply::full(up.status, headers, text), true)
            }
        };
        let next = blocking(|| auth::mark_unavailable(&app.db, &id, status, &text.as_str().into(), PROVIDER, model, true)).unwrap_or(false);
        if !next {
            return reply;
        }
        if !reached {
            say(format!("fallback model={model} status={status} conn={who} exclude={}", exclude.len() + 1));
        }
        exclude.push(id);
        last = Some((status, text));
    }
}
