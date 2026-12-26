//! What models an account offers, and whether they answer:
//! `providers/[id]/models`, `providers/[id]/test-models`, `models/test`,
//! `providers/suggested-models` and `providers/kilo/free-models`.

use super::checks::validate_url;
use super::{ok, refuse, Answer, Ask, Stop};
use crate::executor::{self, trim_slash, Upstream};
use crate::http::{Call, Failed, Headers, Route};
use crate::kinds::wire::{self, bearer, JSON};
use crate::models::{field, ui_entry, OPENCODE_FREE};
use crate::reply::Reply;
use crate::state::{blocking, App};
use crate::{auth, codex, log, media, server, tokens};
use axum::extract::Request;
use axum::http::header;
use futures_util::future::join_all;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::time::timeout;
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::tables::{self, is_anthropic_compatible, is_openai_compatible};
use vr_core::obj;
use vr_engine::error::unwrap_envelope;
use vr_store::{connections, keys, nodes};

const LATE: &str = "The operation was aborted due to timeout";

async fn look(app: &App, url: &str, headers: Headers, body: Option<&Value>) -> Result<Upstream, Failed> {
    let direct = Route::default();
    let call = match body {
        None => Call::get(url, headers, &direct),
        Some(body) => Call::post(url, headers, wire::text(body), &direct),
    };
    timeout(Duration::from_secs(8), wire::send(app, call)).await.unwrap_or_else(|_| Err(Failed::new(LATE)))
}
fn list(v: &Value) -> &Value {
    [v.g("data"), v.g("models"), v.g("results")].into_iter().find(|l| l.t()).unwrap_or(if v.is_array() { v } else { &NULL })
}
fn or_none(v: &Value) -> Value {
    if v.t() { v.clone() } else { Value::Array(vec![]) }
}

// ── the models of an account ────────────────────────────────────────────────

pub async fn of_account(ask: &Ask<'_>) -> Answer {
    let app = ask.app;
    let Some(c) = connections::get(&app.db, &ask.id)? else { return refuse(404, "Connection not found") };
    let provider = c.g("provider").s();
    if executor::is_in_node(provider) {
        return Err(Stop::Node);
    }
    let found = async {
        match provider {
            "cline" => Ok(Found::or_known("cline", app.models.catalog(&app.http, "cline", ui_entry("cline")).await)),
            "codex" if !c.g("accessToken").t() => no(401, "No valid token found"),
            "codex" => Ok(of_codex(app, c.clone()).await),
            _ => plain(app, &c).await,
        }
    };
    let found = match found.await {
        Ok(found) => found,
        Err(Trouble::Stop(stop)) => return Err(stop),
        Err(Trouble::Failed(e)) => {
            let kind = if e.message.contains("JSON") { "SyntaxError" } else { "TypeError" };
            log::out(&format!("Error fetching provider models: {kind}: {}", e.message));
            return refuse(500, "Failed to fetch models");
        }
    };
    let mut out = obj! { "provider": provider, "connectionId": c.g("id").clone(), "models": found.models };
    out.set_opt("warning", found.warning.map(Value::from));
    ok(&out)
}
struct Found {
    models: Value,
    warning: Option<String>,
}
impl Found {
    fn or_known(provider: &str, ids: Vec<String>) -> Self {
        if !ids.is_empty() {
            return Found { models: ids.into_iter().map(|id| obj! { "id": id.as_str(), "name": id }).collect(), warning: None };
        }
        let known = tables::provider_models(tables::registry_entry(provider).g("alias").s());
        Found { models: Value::Array(known.to_vec()), warning: Some("Failed to fetch Cline models; falling back to static catalog.".into()) }
    }
}
enum Trouble {
    Stop(Stop),
    Failed(Failed),
}
impl From<Failed> for Trouble {
    fn from(e: Failed) -> Self {
        Trouble::Failed(e)
    }
}
fn no<T>(status: u16, why: impl Into<String>) -> Result<T, Trouble> {
    refuse(status, why).map_err(Trouble::Stop)
}

async fn plain(app: &App, c: &Value) -> Result<Found, Trouble> {
    let provider = c.g("provider").s();
    let key = js::opt_to_string(c.opt("apiKey"));
    let own = is_openai_compatible(provider) || is_anthropic_compatible(provider);
    let (url, headers) = if own {
        let base = super::stored_text(c.g("providerSpecificData"), "baseUrl").map_err(Trouble::Stop)?;
        let claude = is_anthropic_compatible(provider);
        if base.is_empty() {
            return no(400, format!("No base URL configured for {} compatible provider", if claude { "Anthropic" } else { "OpenAI" }));
        }
        let base = trim_slash(base);
        let mut head = vec![JSON];
        let bearer = bearer(&key);
        if claude {
            head.extend([("x-api-key", &*key), ("anthropic-version", "2023-06-01")]);
        }
        head.push(("authorization", &bearer));
        let base = if claude { base.strip_suffix("/messages").unwrap_or(base) } else { base };
        (format!("{base}/models"), wire::headers(&head, &NULL))
    } else if provider == "ollama-local" {
        (format!("{}/api/tags", executor::ollama_host(c)), wire::headers(&[JSON], &NULL))
    } else {
        address(provider, c)?
    };
    let mut up = look(app, &url, headers, None).await?;
    if !up.ok() {
        log::out(&format!("Error fetching models from {provider}: {}", up.text().await?));
        return no(up.status, format!("Failed to fetch models: {}", up.status));
    }
    let said = up.json().await?;
    let only = |names: &[&str]| {
        // `data.data` of nothing is an error in JS.
        if said.is_null() { Err(Failed::new(format!("Cannot read properties of null (reading '{}')", names[0]))) } else { Ok(or_none(names.iter().map(|k| said.g(k)).find(|v| v.t()).unwrap_or(&NULL))) }
    };
    let models = match provider {
        _ if own => only(&["data", "models"])?,
        "muse" | "anthropic" | "alicode" | "alicode-intl" | "alims-intl" => only(&["data"])?,
        "gemini" => only(&["models"])?,
        "nous" => nous(list(&said)).into_iter().map(routed).collect(),
        "kimchi" => or_none([said.g("data"), said.g("models")].into_iter().find(|v| v.t()).unwrap_or(&NULL)),
        _ => or_none(list(&said)),
    };
    Ok(Found { models, warning: None })
}
/// Where a provider lists its models, and how it wants to be asked.
fn address(provider: &str, c: &Value) -> Result<(String, Headers), Trouble> {
    let config = tables::provider(provider);
    let known = match provider {
        "perplexity" => Some("https://api.perplexity.ai/v1/models".to_owned()),
        "synthetic" => Some("https://api.synthetic.new/openai/v1/models".into()),
        "assemblyai" => Some("https://api.assemblyai.com/v1/models".into()),
        "anthropic" => Some("https://api.anthropic.com/v1/models".into()),
        "gemini" => Some("https://generativelanguage.googleapis.com/v1beta/models".into()),
        "kimchi" => tables::registry_entry("kimchi").g("oauth").g("modelsUrl").nes().map(str::to_owned),
        _ => field(tables::registry_entry(provider), "modelsFetcher").g("url").nes().map(str::to_owned).or_else(|| validate_url(config)),
    };
    let own = [c.g("providerSpecificData").g("copilotToken"), c.g("accessToken"), c.g("apiKey")];
    let token = own.into_iter().find(|t| t.t());
    let (Some(url), true) = (known, LISTED.contains(&provider) || c.g("apiKey").t() || c.g("accessToken").t()) else {
        return no(400, format!("Provider {provider} does not support models listing"));
    };
    let Some(token) = token else { return no(401, "No valid token found") };
    let token = js::to_string(token);
    let mut headers = wire::headers(&[JSON], &NULL);
    let mut set = |name: &str, value: &str| crate::http::set(&mut headers, name, value);
    match provider {
        "gemini" => return Ok((format!("{url}?key={token}"), headers)),
        "anthropic" => {
            set("anthropic-version", "2023-06-01");
            set("x-api-key", &token);
        }
        _ => {
            if provider == "muse" {
                set("x-api-version", "1.0.0");
            }
            let auth = if LISTED.contains(&provider) { &NULL } else { config.g("auth") };
            let value = if auth.t() && auth.g("scheme") != "bearer" { token } else { bearer(&token) };
            set(auth.g("header").nes().unwrap_or("Authorization"), &value);
        }
    }
    Ok((url, headers))
}
/// Those with an entry of their own in `PROVIDER_MODELS_CONFIG`: a missing key is
/// what is wrong with them, and they all take it the usual way.
const LISTED: [&str; 42] = [
    "muse", "gemini", "openai", "openrouter", "nous", "anthropic", "alicode", "alicode-intl", "alims-intl", "volcengine-ark", "byteplus", "deepseek", "groq", "xai", "mistral",
    "perplexity", "perplexity-agent", "together", "fireworks", "cerebras", "cohere", "nebius", "siliconflow", "hyperbolic", "ollama", "nanobanana", "chutes", "nvidia",
    "synthetic", "assemblyai", "vercel-ai-gateway", "dahl", "atria", "agnes", "bai", "kimchi", "cline", "codex", "ollama-local", "qwen", "github", "claude",
];

/// `normalizeNousModels(payload)`
fn nous(models: &Value) -> Vec<Value> {
    let whole = |v: &Value| Some(js::to_number(v)).filter(|n| n.fract() == 0.0 && *n > 0.0 && !v.is_null()).map(js::n);
    let mut out: Vec<Value> = models.arr().iter().filter(|m| writes(m)).filter_map(|m| {
        let id = js::trim(m.g("id").s());
        if id.is_empty() {
            return None;
        }
        let mut made = obj! { "id": id, "name": js::or(m.g("name"), &id.into()).clone() };
        made.set_opt("contextLength", whole(js::nullish(m.g("context_length"), m.g("top_provider").g("context_length"))));
        made.set_opt("maxOutputTokens", whole(m.g("top_provider").g("max_completion_tokens")));
        made.set_opt("description", Some(m.g("description")).filter(|d| d.t()).cloned());
        Some(made)
    }).collect();
    out.sort_by_key(|m| !m.g("id").s().starts_with("nousresearch/"));
    out
}
/// `isTextCapable(model)`
fn writes(m: &Value) -> bool {
    let ways = m.g("architecture").g("output_modalities").arr();
    ways.is_empty() || ways.iter().any(|w| w == "text")
}
fn routed(mut m: Value) -> Value {
    let id = m.g("id").clone();
    m.set("id", format!("nous/{}", id.s()));
    m.set("upstreamModelId", id);
    m
}

async fn of_codex(app: &App, mut c: Value) -> Found {
    const WHAT: &str = "Failed to fetch Codex models";
    let url = format!("https://chatgpt.com/backend-api/codex/models?client_version={}", tables::provider("codex").g("cliVersion").s());
    let asked = async {
        let head = |token: &str| wire::headers(&[JSON, ("accept", "application/json"), ("authorization", &bearer(token)), ("originator", codex::NAME)], &NULL);
        let mut up = look(app, &url, head(c.g("accessToken").s()), None).await?;
        if matches!(up.status, 401 | 403) && c.g("refreshToken").t() {
            let id = c.g("id").clone();
            c.set("connectionId", id.clone());
            let new = tokens::renew(app, "codex", &c).await;
            if new.g("accessToken").t() {
                tokens::keep(app, id.s(), &new);
                up = look(app, &url, head(new.g("accessToken").s()), None).await?;
            }
        }
        if up.ok() {
            return Ok(Ok(up.json().await?));
        }
        let text = up.text().await?;
        Ok::<_, Failed>(Err((format!("{} ", up.status), text)))
    };
    let failed = match asked.await {
        Ok(Ok(said)) => {
            let models: Vec<Value> = list(&said).arr().iter().flat_map(with_review).collect();
            if !models.is_empty() {
                return Found { models: Value::Array(models), warning: None };
            }
            None
        }
        Ok(Err(why)) => Some(why),
        Err(e) => Some((String::new(), e.message)),
    };
    if let Some((_, why)) = &failed {
        log::out(&format!("{WHAT} (falling back to static): {why}"));
    }
    Found { models: Value::Array(vec![]), warning: failed.map(|(status, why)| format!("{WHAT}: {status}{why}")) }
}
/// `appendCodexReviewModels(models)` for one model.
fn with_review(m: &Value) -> Vec<Value> {
    let Some(id) = [m.g("id"), m.g("slug"), m.g("model"), m.g("name")].into_iter().find_map(|v| v.nes()) else { return vec![] };
    let name = [m.g("display_name"), m.g("displayName"), m.g("name")].into_iter().find_map(|v| v.nes()).unwrap_or(id);
    let usual = js::spread(m, &obj! { "id": id, "name": name });
    if m.g("type") == "image" || id.to_lowercase().contains("embed") || id.ends_with("-review") {
        return vec![usual];
    }
    let review = obj! { "id": format!("{id}-review"), "name": format!("{name} Review"), "upstreamModelId": id, "quotaFamily": "review" };
    let review = js::spread(&usual, &review);
    vec![usual, review]
}

// ── whether a model answers ─────────────────────────────────────────────────

fn limit() -> Duration {
    let own = js::env("MODEL_TEST_TIMEOUT_MS").map(|v| js::str_to_number(&v)).filter(|n| n.is_finite() && *n > 0.0);
    Duration::from_millis(own.unwrap_or(30_000.0) as u64)
}
/// Speech nobody can hear: a quarter of a second of silence as a WAV file.
fn silence() -> Vec<u8> {
    const RATE: u32 = 16_000;
    let size = RATE / 4 * 2;
    let mut b = Vec::with_capacity(44 + size as usize);
    b.extend(b"RIFF");
    b.extend((36 + size).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend([1u8, 0, 1, 0]);
    b.extend(RATE.to_le_bytes());
    b.extend((RATE * 2).to_le_bytes());
    b.extend([2u8, 0, 16, 0]);
    b.extend(b"data");
    b.extend(size.to_le_bytes());
    b.resize(44 + size as usize, 0);
    b
}
/// `pingModelByKind(model, kind)`: a short request the way a client would send it.
async fn ping(app: &Arc<App>, model: &Value, kind: &str) -> Value {
    let begun = Instant::now();
    let (path, body) = match kind {
        "embedding" => ("embeddings", obj! { "model": model.clone(), "input": "test" }),
        "image" => ("images/generations", obj! { "model": model.clone(), "prompt": "test" }),
        "stt" => ("audio/transcriptions", Value::Null),
        "systemone" => ("systemone", obj! {
            "model": model.clone(), "state": "Customer: I was charged twice for my order this morning.",
            "questions": obj! { "probe": obj! { "type": "noul", "instructions": "Is the customer reporting a billing problem?" } },
        }),
        _ => {
            let hi = js::parse(r#"[{"role":"user","content":"hi"}]"#).unwrap_or_default();
            ("chat/completions", obj! { "model": model.clone(), "max_tokens": 1024, "stream": false, "messages": hi })
        }
    };
    let (kind_of_body, bytes) = if kind == "stt" {
        const EDGE: &str = "----vansrouter-test";
        let mut b = format!("--{EDGE}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"test.wav\"\r\nContent-Type: audio/wav\r\n\r\n").into_bytes();
        b.extend(silence());
        b.extend(format!("\r\n--{EDGE}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{}\r\n--{EDGE}--\r\n", js::to_utf8(&js::to_string(model))).into_bytes());
        (format!("multipart/form-data; boundary={EDGE}"), b)
    } else {
        ("application/json".to_owned(), js::to_utf8(&js::stringify(&body)).into_owned().into_bytes())
    };
    let own_key = blocking(|| keys::list(&app.db)).unwrap_or_default().into_iter().find(|k| k.g("isActive") != &Value::Bool(false));
    let mut request = Request::post(format!("/api/v1/{path}")).header(header::CONTENT_TYPE, kind_of_body).header(header::CONTENT_LENGTH, bytes.len());
    request = request.header(header::HOST, "127.0.0.1").header(header::USER_AGENT, "VansRouter").header(header::ACCEPT, "*/*");
    if let Some(key) = own_key.as_ref().and_then(|k| k.g("key").nes()) {
        request = request.header(header::AUTHORIZATION, bearer(key));
    }
    if let Some(token) = auth::cli_token(&app.data_dir) {
        request = request.header("x-9r-cli-token", token);
    }
    let asked = async {
        let response = server::from_here(app.clone(), request.body(bytes.into()).unwrap_or_default()).await;
        let status = response.status().as_u16();
        let took = begun.elapsed().as_millis() as i64;
        let text = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap_or_default();
        (status, took, executor::decode(&text))
    };
    let most = limit();
    match timeout(most, asked).await {
        Ok((status, took, text)) => judge(model, kind, status, took, &text),
        Err(_) => obj! {
            "ok": false, "latencyMs": begun.elapsed().as_millis() as i64,
            "error": format!("Test timed out after {}s — provider too slow or unreachable. The model may not exist on this provider, or the route (proxy pool / relay) is slow. Increase MODEL_TEST_TIMEOUT_MS to allow more time.", js::round(most.as_millis() as f64 / 1000.0)),
        },
    }
}
fn judge(model: &Value, kind: &str, status: u16, took: i64, text: &str) -> Value {
    let said = js::parse(text).unwrap_or_default();
    let fine = || obj! { "ok": true, "latencyMs": took, "error": Value::Null, "status": status };
    let empty = |why: &str| obj! { "ok": false, "latencyMs": took, "status": status, "error": why };
    let refused = |said: &Value, most: usize| {
        let more: &[&Value] = if kind == "embedding" { &[] } else { &[said.g("msg"), said.g("message")] };
        let detail = [said.g("error").g("message")].into_iter().chain(more.iter().copied()).chain([said.g("error")]).find(|v| v.t()).map_or_else(|| text.to_owned(), js::to_string);
        let detail = if detail.is_empty() { detail } else { format!(": {}", js::head(&detail, most)) };
        obj! { "ok": false, "latencyMs": took, "error": format!("HTTP {status}{detail}"), "status": status }
    };
    let good = (200..300).contains(&status);
    let media = match kind {
        "embedding" => Some((said.g("data").at(0).g("embedding").is_array(), "Provider returned no embedding data")),
        "image" => Some((!said.g("data").arr().is_empty(), "Provider returned no image data for this model")),
        "stt" => Some((!js::trim(said.g("text").s()).is_empty(), "Provider returned no transcription text for this model")),
        "systemone" => Some((said.g("answers").as_object().is_some_and(|a| !a.is_empty()) || !said.g("answers").arr().is_empty(), "Provider returned no answers for this model")),
        _ => None,
    };
    if let Some((has, why)) = media {
        return if !good { refused(&said, 240) } else if has { fine() } else { empty(why) };
    }
    let name = js::to_string(model);
    let provider = tables::resolve_provider_id(name.split('/').next().unwrap_or_default());
    let said = match unwrap_envelope(said, provider) {
        Ok(said) => said,
        Err((why, own)) => return obj! { "ok": false, "latencyMs": took, "error": format!("Provider error: {why}"), "status": if own.t() { own } else { status.into() } },
    };
    if !good {
        return refused(&said, 500);
    }
    let state = said.g("status");
    let words = js::or(said.g("msg"), said.g("message"));
    if !state.is_null() && !["200", "0"].contains(&&*js::to_string(state)) && words.t() {
        return empty(&format!("Provider status {}: {}", js::to_string(state), js::head(&js::to_string(words), 240)));
    }
    if said.g("error").t() {
        return empty(&js::head(&js::to_string(js::or(said.g("error").g("message"), said.g("error"))), 240));
    }
    let first = said.g("choices").at(0);
    let thought = ["reasoning", "reasoning_content", "thinking", "thinking_content"].iter().any(|k| first.g("message").g(k).t());
    let blank = |v: &Value| !v.t() || js::trim(&js::to_string(v)).is_empty();
    if said.g("choices").arr().is_empty() {
        return empty("Provider returned no completion choices for this model");
    }
    let mut out = fine();
    if first.g("finish_reason") == "length" && blank(first.g("message").g("content")) && thought {
        out.set("note", "reasoning-only response (length-limited)");
    }
    out
}

pub async fn try_model(ask: &Ask<'_>) -> Answer {
    let model = ask.body.g("model");
    if !model.t() {
        return refuse(400, "Model required");
    }
    ok(&ping(ask.app, model, ask.body.g("kind").s()).await)
}
pub async fn try_all(ask: &Ask<'_>) -> Answer {
    let app = ask.app;
    let Some(c) = connections::get(&app.db, &ask.id)? else { return refuse(404, "Connection not found") };
    let provider = c.g("provider").s();
    let own = is_openai_compatible(provider) || is_anthropic_compatible(provider);
    let known = tables::alias_of(provider);
    let node = if own && known == provider { nodes::get(&app.db, provider).ok().flatten() } else { None };
    let alias = node.as_ref().and_then(|n| n.g("prefix").nes()).unwrap_or(known);
    let mut models = tables::provider_models(alias).to_vec();
    if own && models.is_empty() && let Ok(found) = plain(app, &c).await {
        let name = |m: &Value, a: &str, b: &str| js::or(m.g(a), m.g(b)).clone();
        models = found.models.arr().iter().map(|m| obj! { "id": name(m, "id", "name"), "name": name(m, "name", "id") }).collect();
    }
    let Some((first, rest)) = models.split_first() else { return refuse(400, "No models configured for this provider") };
    let one = async |m: &Value| {
        let kind = [m.g("kind"), m.g("type")].into_iter().find_map(|k| k.nes()).unwrap_or("llm");
        let id = js::to_string(m.g("id"));
        let result = ping(app, &format!("{alias}/{id}").into(), kind).await;
        js::spread(&obj! { "modelId": m.g("id").clone(), "name": js::or(m.g("name"), m.g("id")).clone() }, &result)
    };
    // The first alone: it may have to renew the token for all others.
    let mut results = vec![one(first).await];
    results.extend(join_all(rest.iter().map(&one)).await);
    ok(&obj! { "provider": provider, "connectionId": ask.id.as_str(), "results": results })
}

// ── lists anyone can read ───────────────────────────────────────────────────

const HOUR_MS: i64 = 3_600_000;
pub async fn kilo(ask: &Ask<'_>) -> Answer {
    static KNOWN: Mutex<Option<(Value, i64)>> = Mutex::new(None);
    let known = || KNOWN.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let now = js::now_ms();
    if let Some((models, _)) = known().filter(|(_, at)| now - at < HOUR_MS) {
        return ok(&obj! { "models": models, "cached": true });
    }
    let load = async {
        let direct = Route::default();
        let mut up = wire::send(ask.app, Call::get("https://api.kilo.ai/api/gateway/models", wire::headers(&[("accept", "application/json")], &NULL), &direct)).await?;
        if !up.ok() {
            return Err(Failed::new(format!("Kilo API returned {}", up.status)));
        }
        up.json().await
    };
    let said = match timeout(Duration::from_secs(10), load).await.unwrap_or_else(|_| Err(Failed::new(LATE))) {
        Ok(said) if said.is_null() => Err(Failed::new("Cannot read properties of null (reading 'data')")),
        said => said,
    };
    match said {
        Ok(said) => {
            let free = said.g("data").arr().iter().filter(|m| m.g("isFree") == &Value::Bool(true)).map(|m| {
                let mut out = js::empty();
                out.set_opt("id", m.opt("id").cloned());
                out.set_opt("name", m.opt("name").cloned());
                js::spread(&out, &obj! { "isFree": true, "context_length": js::or(m.g("context_length"), &0.into()).clone() })
            });
            let free: Value = free.collect();
            *KNOWN.lock().unwrap_or_else(PoisonError::into_inner) = Some((free.clone(), now));
            ok(&obj! { "models": free, "cached": false })
        }
        Err(e) => match known() {
            Some((models, _)) => ok(&obj! { "models": models, "cached": true, "warning": e.message }),
            None => Ok(Reply::plain(502, &obj! { "models": Value::Array(vec![]), "error": format!("Failed to fetch Kilo models: {}", e.message) })),
        },
    }
}

/// `FILTERS[type]`
fn chosen(kind: &str, models: &[Value]) -> Option<Vec<Value>> {
    let named = |m: &Value, name: &str| obj! { "id": m.g("id").clone(), "name": name };
    Some(match kind {
        "openrouter-free" => {
            let is_free = |m: &&Value| m.g("pricing").g("prompt") == "0" && m.g("pricing").g("completion") == "0" && m.g("context_length").num().is_some_and(|n| n >= 200_000.0);
            by_size(models.iter().filter(is_free).map(|m| {
                let mut out = obj! { "id": m.g("id").clone() };
                out.set_opt("name", m.opt("name").cloned());
                out.set("contextLength", m.g("context_length").clone());
                out
            }).collect())
        }
        "opencode-free" => models.iter().filter(|m| OPENCODE_FREE.contains(&m.g("id").s())).map(|m| named(m, m.g("id").s())).collect(),
        "opencode-go" => models.iter().filter(|m| m.g("id").is_string()).map(|m| named(m, m.g("id").s())).collect(),
        "mimo-free" => models.iter().filter(|m| m.g("id").s().starts_with("mimo") || m.g("name").s().to_lowercase().contains("mimo"))
            .map(|m| named(m, m.g("name").nes().unwrap_or(m.g("id").s()))).collect(),
        "minimax-code" => {
            let offered = models.first().unwrap_or(&NULL).g("providers").arr().iter().find(|p| p.g("providerId") == "minimax").unwrap_or(&NULL);
            let all = offered.g("config").g("models").as_object().into_iter().flatten().filter(|(id, m)| !js::trim(id).is_empty() && m.is_object());
            by_size(all.map(|(id, m)| {
                let mut out = obj! { "id": id.as_str(), "name": js::or(m.g("name"), &id.as_str().into()).clone() };
                out.set_opt("contextLength", Some(js::opt_to_number(m.g("limit").opt("context"))).filter(|n| !n.is_nan() && *n != 0.0).map(js::n));
                out
            }).collect())
        }
        "nvidia-free" => models.iter().filter_map(|m| NVIDIA_FREE.iter().find(|(id, _)| m.g("id") == *id).map(|(_, name)| named(m, name))).collect(),
        "nous-free" => {
            let free = |m: &&Value| {
                let nothing = |k: &str| m.g("pricing").opt(k).is_some_and(|p| !p.is_null() && js::to_number(p) == 0.0);
                nothing("prompt") && nothing("completion") && js::to_number(js::nullish(m.g("context_length"), m.g("top_provider").g("context_length"))) >= 200_000.0
            };
            by_size(nous(&models.iter().filter(free).cloned().collect()))
        }
        _ => return None,
    })
}
fn by_size(mut models: Vec<Value>) -> Vec<Value> {
    let size = |m: &Value| m.g("contextLength").num().unwrap_or(0.0);
    models.sort_by(|a, b| size(b).total_cmp(&size(a)));
    models
}
const NVIDIA_FREE: [(&str, &str); 9] = [
    ("minimaxai/minimax-m2.7", "MiniMax M2.7"), ("minimaxai/minimax-m3", "MiniMax M3"), ("z-ai/glm-5.1", "GLM 5.1"), ("z-ai/glm-5.2", "GLM 5.2"),
    ("deepseek-ai/deepseek-v4-pro", "DeepSeek V4 Pro"), ("deepseek-ai/deepseek-v4-flash", "DeepSeek V4 Flash"), ("moonshotai/kimi-k2.6", "Kimi K2.6"),
    ("nvidia/nemotron-3-ultra-550b-a55b", "Nemotron 3 Ultra"), ("nvidia/nv-embedqa-e5-v5", "NV EmbedQA E5 v5"),
];
pub async fn suggested(ask: &Ask<'_>) -> Answer {
    let (link, kind) = (ask.query("url"), ask.query("type"));
    if link.is_empty() || kind.is_empty() {
        return refuse(400, "Missing url or type");
    }
    super::name(kind)?;
    if chosen(kind, &[]).is_none() {
        return refuse(400, "Unknown filter type");
    }
    let load = async {
        let url = url::Url::parse(link).ok()?;
        media::public_address(&url).await.ok()?;
        let direct = Route::default();
        let mut call = Call::get(url.as_str(), vec![], &direct);
        call.redirects = crate::http::Redirects::Return;
        let mut up = wire::send(ask.app, call).await.ok()?;
        if up.ok() { up.json().await.ok() } else { None }
    };
    let said = timeout(Duration::from_secs(5), load).await.ok().flatten().unwrap_or_default();
    let raw = js::nullish(said.g("data"), js::nullish(said.g("models"), &said));
    let raw = match raw {
        Value::Array(all) => all.clone(),
        one if one.is_object() => vec![one.clone()],
        _ => vec![],
    };
    ok(&obj! { "data": chosen(kind, &raw).unwrap_or_default() })
}
