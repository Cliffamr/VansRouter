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
/// Providers added after this was written.
pub fn is_in_node(provider: &str) -> bool {
    !matches!(provider, "xai" | "openrouter" | "vertex") && config(provider).t()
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
/// Address, headers and body of a request to a provider; without a body it is a
/// GET. An error says why there is none.
type Plan = Result<(String, Headers, Option<Bytes>), String>;

/// `defaultPlan()` and `videoProviders/openrouter.js`
fn plan(o: &Order<'_>, account: &Value, ask: &Ask<'_>) -> Plan {
    let config = config(o.provider);
    let base = config.g("baseUrl").s();
    let base = base.strip_suffix('/').unwrap_or(base);
    let own = o.provider == "openrouter";
    let mut head = headers(&[("accept", "application/json")], if own { config } else { &NULL });
    let token = account.g("accessToken").nes().unwrap_or(account.g("apiKey").s());
    if !token.is_empty() {
        http::set(&mut head, "authorization", bearer(token));
    }
    let (action, sent) = match ask {
        Ask::State { id } => return Ok((format!("{base}/{}", js::encode_uri_component(id)), head, None)),
        Ask::Start { action, sent } => (action, sent),
    };
    if own && *action != "generations" {
        return Err(format!("OpenRouter video supports 'generations' only (got '{action}')"));
    }
    if own && !is_json(&sent.mime) {
        return Err("OpenRouter video requires an application/json body".into());
    }
    let kind = if own { "application/json" } else { &sent.mime };
    if !kind.is_empty() {
        head.push(("content-type".into(), kind.into()));
    }
    let once = o.job.client.header("idempotency-key");
    if !own && !once.is_empty() {
        head.push(("idempotency-key".into(), once.into()));
    }
    let url = if own { base.to_owned() } else { format!("{base}/{action}") };
    Ok((url, head, Some(sent.bytes.clone())))
}
fn is_json(mime: &str) -> bool {
    mime.is_empty() || mime.contains("application/json")
}

/// `handleVideoProxyCore({ … })`
async fn proxy(o: &Order<'_>, account: &Value, ask: Ask<'_>) -> Result<Reply, Fault> {
    let (app, provider) = (&*o.job.app, o.provider);
    let method = if matches!(ask, Ask::State { .. }) { "GET" } else { "POST" };
    let limit = js::env("VIDEO_FETCH_TIMEOUT_MS").map_or(120_000.0, |v| js::or(&js::n(js::str_to_number(&v)), &120_000.into()).num().unwrap_or(120_000.0));
    let until = tokio::time::Instant::now() + Duration::from_millis(limit as u64);
    let send = async |account: &Value| {
        let plan = if provider == "vertex" { veo::plan(app, account, &ask).await } else { plan(o, account, &ask) };
        let (url, head, body) = plan.map_err(|why| fault(400, format!("[{provider}] {why}")))?;
        let route = Route::default();
        let call = match body {
            Some(body) => Call::post(&url, head, body, &route),
            None => Call::get(&url, head, &route),
        };
        let aborted = |why: &str| fault(408, format!("[{provider}] video {method} aborted: {why}"));
        tokio::select! {
            answer = wire::send(app, call) => answer.map_err(|e| fault(502, masked(&format!("[{provider}] video upstream fetch failed: {}", e.message), account))),
            () = tokio::time::sleep_until(until) => Err(aborted("The operation was aborted due to timeout")),
            () = o.job.client.gone.cancelled() => Err(aborted("This operation was aborted")),
        }
    };
    let mut up = send(account).await?;
    let mut renewed = account.clone();
    if matches!(up.status, 401 | 403) && account.g("refreshToken").t() {
        let new = tokens::renew(app, provider, account).await;
        let who = provider.to_uppercase();
        if new.g("accessToken").t() {
            log::info("TOKEN", format!("{who} | refreshed for video {method}"));
            tokens::keep(app, account.g("connectionId").s(), &new);
            for (k, v) in new.as_object().into_iter().flatten() {
                renewed.set(k, v.clone());
            }
            up = send(&renewed).await?;
        } else {
            log::warn("TOKEN", format!("{who} | video refresh failed — account needs re-auth"));
        }
    }
    let account = &renewed;
    let body = tokio::time::timeout_at(until, up.text()).await.ok().and_then(Result::ok).unwrap_or_default();
    if !up.ok() {
        let said = masked(&if body.is_empty() { format!("HTTP {}", up.status) } else { body }, account);
        return Err(fault(up.status, format!("[{provider}] {}", js::head(&said, 2000))));
    }
    let translated = if provider == "vertex" { js::parse_ok(&body).and_then(veo::answer) } else { None };
    let kind = Some(up.header("content-type")).filter(|k| !k.is_empty() && translated.is_none()).unwrap_or("application/json");
    let head = [("content-type", kind), ("access-control-allow-origin", "*"), ("x-9router-connection-id", account.g("connectionId").s())];
    Ok(Reply::full(up.status, headers(&head, &NULL), translated.map_or(body, |json| js::stringify(&json))))
}

/// Google's Veo: `videoProviders/vertex.js`. A video in the making is an
/// "operation" there; clients get its name as the id to ask with.
mod veo {
    use super::*;
    use crate::vertex::{is_plain, Studio};

    /// The name behind an id, if there can be one like it.
    fn operation(id: &str) -> Option<String> {
        let name = String::from_utf8(js::b64url_decode(id).filter(|_| id.len() <= 1024)?).ok()?;
        let known = jsre!(r"^projects\/[A-Za-z0-9._-]+\/locations\/[A-Za-z0-9._-]+\/publishers\/[A-Za-z0-9._-]+\/models\/[A-Za-z0-9._-]+\/operations\/[A-Za-z0-9._-]+$").test(&name);
        known.then_some(name)
    }
    pub async fn plan(app: &App, account: &Value, ask: &Ask<'_>) -> Plan {
        if matches!(ask, Ask::Start { sent, .. } if !is_json(&sent.mime)) {
            return Err("Vertex video requires an application/json body".into());
        }
        let Studio { token, project, location } = Studio::of(app, account).await?;
        let base = config("vertex").g("baseUrl").s();
        let head = headers(&[("accept", "application/json"), JSON, ("authorization", &bearer(&token))], &NULL);
        let (action, sent) = match ask {
            Ask::State { id } => {
                let name = operation(id).ok_or("Invalid Vertex video job id")?;
                let model = name.split_once("/operations/").map_or("", |(model, _)| model);
                return Ok((format!("{base}/v1/{model}:fetchPredictOperation"), head, Some(text(&obj! { "operationName": name.as_str() }))));
            }
            Ask::Start { action, sent } => (action, sent),
        };
        if *action != "generations" {
            return Err(format!("Vertex video supports 'generations' only (got '{action}')"));
        }
        let body = js::parse_bytes(&sent.bytes).map_err(|_| "Invalid JSON body")?;
        let model = body.g("model");
        if !model.t() {
            return Err("Vertex video requires a model (e.g. vertex/veo-3.1-generate-preview)".into());
        }
        if !is_plain(model.s()) {
            return Err("Invalid Vertex video model id".into());
        }
        if !["prompt", "image", "image_url"].iter().any(|k| body.g(k).t()) {
            return Err("Vertex video requires a prompt or an image".into());
        }
        let url = format!("{base}/v1/projects/{project}/locations/{location}/publishers/google/models/{}:predictLongRunning", model.s());
        Ok((url, head, Some(text(&order(&body)?))))
    }
    /// `toVertexBody(body)`
    fn order(body: &Value) -> Result<Value, String> {
        let mut scene = js::empty();
        scene.set_opt("prompt", body.opt("prompt").cloned());
        let image = js::nullish(body.g("image"), body.g("image_url"));
        if let Some(link) = image.as_str() {
            scene.set("image", if let Some(m) = jsre!(r"^data:([^;]+);base64,(.*)$", "s").exec(link) {
                obj! { "bytesBase64Encoded": m.get(link, 2), "mimeType": m.get(link, 1) }
            } else if link.starts_with("gs://") {
                obj! { "gcsUri": link }
            } else {
                return Err("Vertex video image must be a data URL or gs:// URI".into());
            });
        } else if image.objlike() {
            scene.set("image", image.clone());
        }
        if body.g("video").objlike() {
            scene.set("video", body.g("video").clone());
        }
        let mut wishes = js::empty();
        for (k, name) in [("n", "sampleCount"), ("duration", "durationSeconds")] {
            if !body.g(k).is_null() {
                wishes.set(name, js::n(js::to_number(body.g(k))));
            }
        }
        for (k, name) in [("aspect_ratio", "aspectRatio"), ("resolution", "resolution"), ("seed", "seed"), ("negative_prompt", "negativePrompt"), ("storage_uri", "storageUri")] {
            if body.g(k).t() || (k == "seed" && !body.g(k).is_null()) {
                wishes.set(name, body.g(k).clone());
            }
        }
        if !body.g("generate_audio").is_null() {
            wishes.set("generateAudio", body.g("generate_audio").t());
        }
        let mut out = obj! { "instances": vec![scene] };
        if wishes != js::empty() {
            out.set("parameters", wishes);
        }
        Ok(out)
    }
    /// `fromVertexOperation(json)`; `None` when it cannot be read as one.
    pub fn answer(json: Value) -> Option<Value> {
        if !json.g("name").t() {
            return Some(json);
        }
        let id = js::b64url(js::to_utf8(&js::to_string(json.g("name"))).as_bytes());
        let state = |state: &str| obj! { "id": id.as_str(), "request_id": id.as_str(), "status": state };
        if json.g("error").t() {
            let mut out = state("failed");
            out.set("error", json.g("error").clone());
            return Some(out);
        }
        if !json.g("done").t() {
            return Some(state("pending"));
        }
        let response = json.g("response");
        let none = Value::Array(vec![]);
        let found = js::or(js::or(response.g("videos"), response.g("generateVideoResponse").g("generatedSamples")), &none).as_array()?;
        if found.iter().any(Value::is_null) {
            return None;
        }
        let first = |all: &[&Value], or: Value| all.iter().find(|v| v.t()).map_or(or, |v| (*v).clone());
        let videos: Vec<Value> = found.iter().map(|s| obj! {
            "url": first(&[s.g("gcsUri"), s.g("video").g("uri"), s.g("uri")], Value::Null),
            "b64_json": first(&[s.g("bytesBase64Encoded"), s.g("video").g("bytesBase64Encoded")], Value::Null),
            "mime_type": first(&[s.g("mimeType"), s.g("video").g("mimeType")], "video/mp4".into()),
        }).collect();
        let mut out = state("completed");
        out.set("video", videos.first().cloned().unwrap_or_default());
        out.set("videos", videos);
        Some(out)
    }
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
    let account = tokens::check(app, provider, account).await;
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
