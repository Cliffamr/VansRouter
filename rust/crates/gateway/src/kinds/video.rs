//! `/v1/videos/…`: `src/sse/handlers/videoGeneration.js`,
//! `open-sse/handlers/videoCore.js` and `videoProviders/`. Videos take minutes:
//! one request starts the work, others ask how it is going, with the account
//! that was named in the first answer.

use super::*;
use std::time::Duration;

/// Who gets requests that name no provider.
const USUAL: &str = "xai";
const NOT_FOUND: &str = "Video connection is unavailable";

fn config(provider: &str) -> &'static Value {
    PROVIDER_MEDIA.g(provider).g("videoConfig")
}
/// Google's needs a sign-in; the others are unknown here.
pub fn is_in_node(provider: &str) -> bool {
    !matches!(provider, "xai" | "openrouter") && config(provider).t()
}
pub fn is_ours(db: &Db, body: &Value) -> vr_store::Result<bool> {
    let asked = body.g("model");
    if asked.t() && !asked.is_string() {
        return Ok(false);
    }
    match place(db, asked.s())? {
        Ok((provider, model)) => super::is_ours(db, Kind::Video, &provider, &model),
        Err(_) => Ok(true),
    }
}
/// `resolveVideoProvider(parsedBody)`: the provider and its model, or why not.
fn place(db: &Db, asked: &str) -> vr_store::Result<Result<(String, String), String>> {
    if asked.is_empty() {
        return Ok(Ok((USUAL.into(), String::new())));
    }
    let found = names::find(db, asked)?.filter(|(provider, _)| !provider.is_empty());
    Ok(match found {
        None => Err("Combos are not supported for video generation".into()),
        Some(found) if config(&found.0).t() => Ok(found),
        Some(_) if !asked.contains('/') => Ok((USUAL.into(), asked.to_owned())),
        Some((provider, _)) => Err(format!("Provider '{provider}' does not support video generation")),
    })
}

/// `handleVideoCreate(request, action)`; `body` is `null` when it is not JSON.
pub async fn handle(mut job: Job, body: Value, sent: Option<Upload>) -> Reply {
    let kind = Kind::Video;
    if let Err(refusal) = admit_key(&mut job, kind) {
        return refusal;
    }
    let Some(mut sent) = sent else { return error(400, "Invalid JSON body") };
    if sent.mime.contains("application/json") {
        if body.is_null() && js::parse_bytes(&sent.bytes).is_err() {
            return error(400, "Invalid JSON body");
        }
        sent.bytes = crate::executor::decode(&sent.bytes).into();
    }
    let (provider, model) = match blocking(|| place(&job.app.db, body.g("model").s())) {
        Ok(Ok(found)) => found,
        Ok(Err(why)) => return error(400, &why),
        Err(e) => return error(500, &e),
    };
    if let Err(refusal) = admit_kind(&job, kind).and_then(|()| admit_provider(&job, kind, &provider)) {
        return refusal;
    }
    let order = Order { job: &job, kind, provider: &provider, model: &model };
    if !model.is_empty() {
        let name = order.name();
        if !models::is_allowed(&job.app, &name, &job.client.key).await {
            return error(404, &format!("Model \"{name}\" is not available. Only models listed in /v1/models can be used."));
        }
        if body.g("model") != model.as_str() {
            let mut body = body;
            body.set("model", model.as_str());
            sent.bytes = text(&body);
        }
    }
    order.serve(&Film(&sent)).await
}

/// What to do with the video.
struct Film<'a>(&'a Upload);
impl Work for Film<'_> {
    async fn ask(&self, o: &Order<'_>, account: &Value) -> Result<Reply, Fault> {
        let action = o.job.client.path.rsplit('/').next().unwrap_or_default();
        let reply = proxy(o, account, Ask::Start { action, sent: self.0 }).await?;
        let id = account.g("connectionId").s();
        log::info("VIDEO", format!("{} | {action} accepted (connection {id})", o.provider.to_uppercase()));
        Ok(reply)
    }
}
enum Ask<'a> {
    Start { action: &'a str, sent: &'a Upload },
    State { id: &'a str },
}
/// `sanitizeSecrets(text, credentials)`
fn masked(text: &str, account: &Value) -> String {
    let mut out = jsre!(r"Bearer\s+[A-Za-z0-9._~+/=-]{8,}", "gi").replace_all(text, "Bearer [redacted]").into_owned();
    for secret in ["accessToken", "refreshToken", "apiKey"].iter().map(|k| account.g(k).s()).filter(|s| js::len(s) >= 8) {
        out = out.replace(secret, "[redacted]");
    }
    out
}
/// `handleVideoProxyCore({ … })`
async fn proxy(o: &Order<'_>, account: &Value, ask: Ask<'_>) -> Result<Reply, Fault> {
    let (provider, config) = (o.provider, config(o.provider));
    let base = config.g("baseUrl").s();
    let base = base.strip_suffix('/').unwrap_or(base);
    let own = provider == "openrouter";
    let mut head = headers(&[("accept", "application/json")], if own { config } else { &NULL });
    let token = token(account);
    if !token.is_empty() {
        http::set(&mut head, "authorization", bearer(token));
    }
    let route = Route::default();
    let url = match &ask {
        Ask::State { id } => format!("{base}/{}", js::encode_uri_component(id)),
        Ask::Start { .. } if own => base.to_owned(),
        Ask::Start { action, .. } => format!("{base}/{action}"),
    };
    let (method, call) = match ask {
        Ask::State { .. } => ("GET", Call::get(&url, head, &route)),
        Ask::Start { action, sent } => {
            if own && action != "generations" {
                return Err(fault(400, format!("[{provider}] OpenRouter video supports 'generations' only (got '{action}')")));
            }
            if own && !sent.mime.is_empty() && !sent.mime.contains("application/json") {
                return Err(fault(400, format!("[{provider}] OpenRouter video requires an application/json body")));
            }
            let kind = if own { "application/json" } else { &sent.mime };
            if !kind.is_empty() {
                head.push(("content-type".into(), kind.into()));
            }
            let once = o.job.client.header("idempotency-key");
            if !own && !once.is_empty() {
                head.push(("idempotency-key".into(), once.into()));
            }
            ("POST", Call::post(&url, head, sent.bytes.clone(), &route))
        }
    };
    let limit = js::env("VIDEO_FETCH_TIMEOUT_MS").map_or(120_000.0, |v| js::or(&js::n(js::str_to_number(&v)), &120_000.into()).num().unwrap_or(120_000.0));
    let until = tokio::time::Instant::now() + Duration::from_millis(limit as u64);
    let aborted = |why: &str| fault(408, format!("[{provider}] video {method} aborted: {why}"));
    let answer = tokio::select! {
        answer = send(&o.job.app, call) => answer,
        () = tokio::time::sleep_until(until) => return Err(aborted("The operation was aborted due to timeout")),
        () = o.job.client.gone.cancelled() => return Err(aborted("This operation was aborted")),
    };
    let mut up = answer.map_err(|e| fault(502, masked(&format!("[{provider}] video upstream fetch failed: {}", e.message), account)))?;
    let body = tokio::time::timeout_at(until, up.text()).await.ok().and_then(Result::ok).unwrap_or_default();
    if !up.ok() {
        let said = masked(&if body.is_empty() { format!("HTTP {}", up.status) } else { body }, account);
        return Err(fault(up.status, format!("[{provider}] {}", js::head(&said, 2000))));
    }
    let kind = Some(up.header("content-type")).filter(|k| !k.is_empty()).unwrap_or("application/json");
    let head = [("content-type", kind), ("access-control-allow-origin", "*"), ("x-9router-connection-id", account.g("connectionId").s())];
    Ok(Reply::full(up.status, headers(&head, &NULL), body))
}

// ── how is it going? ────────────────────────────────────────────────────────

/// The account a request asks with, if it can be asked.
fn account_of(db: &Db, id: &str) -> vr_store::Result<Option<Value>> {
    let found = if id.is_empty() { None } else { connections::get(db, id)? };
    Ok(found.filter(|c| c.g("isActive").t() && config(c.g("provider").s()).t()))
}
pub fn is_state_ours(app: &App, id: &str) -> bool {
    let ours = account_of(&app.db, id).and_then(|c| c.map_or(Ok(true), |c| super::is_ours(&app.db, Kind::Video, c.g("provider").s(), "")));
    ours.unwrap_or(false)
}
/// `handleVideoGet(request, requestId)`
pub async fn state(app: Arc<App>, settings: Arc<Value>, client: Client, id: String) -> Reply {
    let (kind, mut job) = (Kind::Video, Job { app, client, settings });
    if let Err(refusal) = admit_key(&mut job, kind).and_then(|()| admit_kind(&job, kind)) {
        return refusal;
    }
    let wanted = job.client.header("x-connection-id").to_owned();
    if wanted.is_empty() {
        return error(400, "Missing x-connection-id for video polling");
    }
    let Some(connection) = blocking(|| account_of(&job.app.db, &wanted)).ok().flatten() else { return error(404, NOT_FOUND) };
    let provider = connection.g("provider").s();
    let named = job.client.query("provider");
    if !named.is_empty() && named != provider {
        return error(400, "Video provider does not match x-connection-id");
    }
    if let Err(refusal) = admit_provider(&job, kind, provider) {
        return refusal;
    }
    let app = &*job.app;
    let account = {
        let _turn = app.turns.of(tables::resolve_provider_id(provider)).await;
        blocking(|| auth::credentials(&app.db, &app.proxies, provider, &[], "", Wish::Only(&wanted))).unwrap_or_default()
    };
    if !account.t() {
        return error(400, &format!("No credentials for provider: {provider}"));
    }
    let order = Order { job: &job, kind, provider, model: "" };
    match proxy(&order, &account, Ask::State { id: &id }).await {
        Ok(reply) => {
            let _ = blocking(|| auth::clear_error(&app.db, &wanted, &account, ""));
            reply
        }
        Err(f) => {
            let _ = blocking(|| auth::mark_unavailable(&app.db, &wanted, f.status, &f.message, provider, "", true));
            f.reply()
        }
    }
}
