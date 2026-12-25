//! The `/v1` endpoints besides chat: embeddings, images, speech, search and so
//! on. Port of `src/sse/handlers/*.js`. What they share is here; how each
//! provider wants to be asked is in the file of its endpoint.

mod embeddings;
mod images;

use crate::combo::{self, strategy_of, Target};
use crate::executor::Upstream;
use crate::http::{self, Call, Failed, Headers, Route, SILENCE};
use crate::reply::Reply;
use crate::state::{blocking, App, Client, Job, Later};
use crate::{auth, guard, log, models, names, proxy};
use bytes::Bytes;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::jsre;
use vr_core::obj;
use vr_core::tables::{self, PROVIDER_MEDIA};
use vr_engine::error::{self, format_provider_error};
use vr_store::settings::on_by_default;
use vr_store::{connections, Db};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Embeddings,
    Systemone,
    Image,
}
impl Kind {
    /// What a path below `/v1/` asks for.
    pub fn at(endpoint: &str) -> Option<Kind> {
        Some(match endpoint {
            "embeddings" => Kind::Embeddings,
            "systemone" => Kind::Systemone,
            "images/generations" => Kind::Image,
            _ => return None,
        })
    }
    /// Tag of its lines in the log.
    pub fn tag(self) -> &'static str {
        match self {
            Kind::Embeddings => "EMBEDDINGS",
            Kind::Systemone => "SYSTEMONE",
            Kind::Image => "IMAGE",
        }
    }
    /// Whether the log says why a request was refused and an account left.
    pub fn is_loud(self) -> bool {
        matches!(self, Kind::Embeddings | Kind::Systemone)
    }
    /// Its name among the things an API key may be used for, and in sentences.
    fn right(self) -> (&'static str, &'static str) {
        match self {
            Kind::Embeddings => ("embedding", "Embedding"),
            Kind::Systemone => ("systemone", "System One"),
            Kind::Image => ("image", "Image generation"),
        }
    }
    /// Providers whose part of this endpoint is not ported.
    fn is_in_node(self, provider: &str) -> bool {
        tables::node_only(provider)
            || tables::registry_entry(provider).g("noAuth").t()
            || match self {
                Kind::Embeddings => provider == "github",
                Kind::Systemone => provider == "opencode-zen",
                Kind::Image => provider == "codex",
            }
    }
}

// ── who serves it ───────────────────────────────────────────────────────────

/// Whether this program asks the provider, with the accounts it has now.
/// Accounts that need a token refresh are served by Node.
fn is_ours(db: &Db, kind: Kind, provider: &str) -> vr_store::Result<bool> {
    if kind.is_in_node(provider) {
        return Ok(false);
    }
    let all = connections::list(db, Some(tables::resolve_provider_id(provider)), Some(true))?;
    Ok(!all.iter().any(|c| c.g("refreshToken").t() || c.g("expiresAt").t()))
}
/// Whether to answer this request here instead of passing it on to Node.
pub fn is_served_here(app: &App, settings: &Value, kind: Kind, body: &Value) -> bool {
    let db = &*app.db;
    let ours = |name: &str| match names::find(db, name)? {
        Some((provider, _)) => is_ours(db, kind, &provider),
        None => Ok(true),
    };
    let asked = body.g("model");
    if !body.is_object() || (asked.t() && !asked.is_string()) {
        return false;
    }
    let placed = names::members(db, asked.s()).and_then(|combo| match combo {
        Some(list) => Ok(strategy_of(settings, asked.s()) != "smart" && list.iter().all(|m| m.nes().is_some_and(|m| ours(m).unwrap_or(false)))),
        None => ours(asked.s()),
    });
    placed.unwrap_or(false)
}

pub async fn handle(app: Arc<App>, settings: Arc<Value>, client: Client, kind: Kind, body: Value) -> Reply {
    let job = Job { app, client, settings };
    match kind {
        Kind::Embeddings | Kind::Systemone => embeddings::handle(job, kind, body).await,
        Kind::Image => images::handle(job, body).await,
    }
}

// ── may this client do it? ──────────────────────────────────────────────────

fn error(status: u16, text: &str) -> Reply {
    Reply::error(status, text, &vec![])
}
/// The API key, the name of a model, the right to use this endpoint.
fn admit(job: &mut Job, kind: Kind, asked: &Value) -> Result<(), Reply> {
    let (app, settings, loud) = (job.app.clone(), job.settings.clone(), kind.is_loud());
    guard::admit(&app, &settings, &mut job.client, loud)?;
    if !asked.t() {
        if loud {
            log::warn(kind.tag(), "Missing model");
        }
        return Err(error(400, "Missing model"));
    }
    let (right, name) = kind.right();
    if auth::kind_allowed(&job.client.key, right) {
        return Ok(());
    }
    if loud {
        log::warn("AUTH", format!("{name} kind not allowed for API key"));
    }
    Err(error(403, &format!("{name} requests are not allowed for this API key")))
}
fn missing(kind: Kind, field: &str) -> Reply {
    if kind.is_loud() {
        log::warn(kind.tag(), format!("Missing {field}"));
    }
    error(400, &format!("Missing required field: {field}"))
}
fn admit_provider(job: &Job, provider: &str, loud: bool) -> Result<(), Reply> {
    if blocking(|| auth::provider_allowed(&job.app.db, &job.client.key, provider)) {
        return Ok(());
    }
    if loud {
        log::warn("AUTH", log::with(&format!("Provider \"{provider}\" not allowed for API key"), &obj! { "provider": provider }));
    }
    Err(error(403, &format!("Provider \"{provider}\" is not allowed for this API key")))
}
/// The provider and model behind a name, if this client may use them.
async fn resolve(job: &Job, kind: Kind, asked: &str) -> Result<(String, String), Reply> {
    let (tag, loud) = (kind.tag(), kind.is_loud());
    let found = blocking(|| names::find(&job.app.db, asked)).ok().flatten();
    let Some((provider, model)) = found.filter(|(p, _)| !p.is_empty()) else {
        if loud {
            log::warn(tag, log::with("Invalid model format", &obj! { "model": asked }));
        }
        return Err(error(400, "Invalid model format"));
    };
    admit_provider(job, &provider, loud)?;
    let name = format!("{provider}/{model}");
    let mut candidates = vec![name.as_str()];
    if loud && model.starts_with(&format!("{provider}/")) {
        candidates.push(&model);
    }
    if !candidates.contains(&asked) {
        candidates.push(asked);
    }
    for c in &candidates {
        if models::is_allowed(&job.app, c, &job.client.key).await {
            return Ok((provider, model));
        }
    }
    let mut shown = name.as_str();
    if loud {
        shown = candidates[candidates.len() - 1];
        let data = obj! { "model": name.as_str(), "candidates": Value::from(candidates.clone()) };
        log::warn(tag, log::with("Model not in available models list", &data));
    }
    Err(error(404, &format!("Model \"{shown}\" is not available. Only models listed in /v1/models can be used.")))
}

/// Asks the model, or the models of a combo one after the other.
async fn over_models(job: Job, kind: Kind, body: Value, asked: &str) -> Reply {
    let (job, body) = (Arc::new(job), Arc::new(body));
    let one = |body: Arc<Value>, name: String, _: Target| -> Later<Reply> {
        let job = job.clone();
        Box::pin(async move {
            match kind {
                Kind::Image => images::one(&job, &body, &name).await,
                _ => unreachable!("no combos for {kind:?}"),
            }
        })
    };
    let Some(members) = blocking(|| names::members(&job.app.db, asked)).ok().flatten() else {
        return one(body, asked.to_owned(), Target::default()).await;
    };
    if !auth::combo_allowed(&job.client.key, asked) {
        return error(403, &format!("Combo \"{asked}\" is not allowed for this API key"));
    }
    let name = asked.strip_prefix("combo/").unwrap_or(asked);
    let (strategy, sticky) = (strategy_of(&job.settings, name), js::opt_to_string(job.settings.opt("comboStickyRoundRobinLimit")));
    log::info(kind.tag(), format!("Combo \"{name}\" with {} models (strategy: {strategy}, sticky: {sticky})", members.len()));
    let list: Vec<String> = members.iter().map(|m| m.s().to_owned()).collect();
    combo::run(&job, &body, &list, name, &one).await
}

// ── over the accounts ───────────────────────────────────────────────────────

/// A request for one provider.
struct Order<'a> {
    job: &'a Job,
    kind: Kind,
    provider: &'a str,
    model: &'a str,
}
/// What there is to do for it, with one account.
trait Work: Sync {
    fn ask(&self, order: &Order<'_>, account: &Value) -> impl Future<Output = Result<Reply, Fault>> + Send;
}
/// Why an account did not serve a request.
struct Fault {
    status: u16,
    message: String,
}
fn fault(status: u16, message: impl Into<String>) -> Fault {
    Fault { status, message: message.into() }
}

impl Order<'_> {
    /// Tries one account after the other.
    async fn serve(&self, work: &impl Work) -> Reply {
        let (app, provider, tag, loud) = (&*self.job.app, self.provider, self.kind.tag(), self.kind.is_loud());
        let name = format!("{provider}/{}", self.model);
        let breaker = matches!(self.kind, Kind::Embeddings | Kind::Systemone);
        let guarded = breaker && on_by_default(&self.job.settings, "circuitBreakerEnabled");
        if guarded && let Some(refusal) = app.cut_off(provider, &name, &format!("— short-circuiting {}", tag.to_lowercase())) {
            return refusal;
        }
        let preferred = Some(self.job.client.header("x-connection-id")).filter(|id| self.kind == Kind::Image && !id.is_empty());
        let mut exclude: Vec<String> = vec![];
        let mut last: Option<Fault> = None;
        loop {
            let account = {
                let _turn = app.turns.of(tables::resolve_provider_id(provider)).await;
                blocking(|| auth::credentials(&app.db, &app.proxies, provider, &exclude, self.model, preferred))
            };
            let account = match account {
                Ok(a) => a,
                Err(e) => {
                    log::error("AUTH", format!("database: {e}"));
                    return error(500, &e);
                }
            };
            if account.g("allRateLimited").t() {
                let (status, text) = last.as_ref().map_or((None, ""), |f| (Some(f.status), f.message.as_str()));
                return Reply::limited(if loud { tag } else { "" }, &name, &account, status, text, &vec![]);
            }
            if !account.t() {
                let Some(f) = last else {
                    let text = format!("No credentials for provider: {provider}");
                    if loud {
                        log::error("AUTH", &text);
                    }
                    return error(400, &text);
                };
                if loud {
                    log::warn(tag, log::with("No more accounts available", &obj! { "provider": provider }));
                }
                return error(f.status, if f.message.is_empty() { "All accounts unavailable" } else { &f.message });
            }
            let (id, who) = (account.g("connectionId").s().to_owned(), account.g("connectionName").s());
            if self.kind != Kind::Image {
                log::info("AUTH", format!("\x1b[32mUsing {provider} account: {who}\x1b[0m"));
            }
            let bucket = if guarded { proxy::hash(account.g("providerSpecificData")) } else { String::new() };
            if guarded && app.breakers.blocked(provider, &bucket) {
                log::warn("AUTH", format!("{provider} proxy bucket {bucket} circuit breaker OPEN — skipping account {who}"));
                exclude.push(id);
                last = Some(fault(503, "Provider temporarily unavailable (circuit breaker open)"));
                continue;
            }
            let f = match work.ask(self, &account).await {
                Ok(reply) => {
                    if let Err(e) = blocking(|| auth::clear_error(&app.db, &id, &account, self.model)) {
                        log::error("AUTH", format!("database: {e}"));
                    }
                    return reply;
                }
                Err(f) => f,
            };
            let lock = guarded || !breaker;
            let marked = blocking(|| auth::mark_unavailable(&app.db, &id, f.status, &f.message, provider, self.model, lock));
            let next = marked.unwrap_or_else(|e| {
                log::error("AUTH", format!("database: {e}"));
                false
            });
            if guarded {
                app.failed(provider, f.status, &f.message, &id, &bucket);
            }
            if !next {
                return error(f.status, &f.message);
            }
            if loud {
                log::warn("AUTH", format!("Account {who} unavailable ({}), trying fallback", f.status));
            }
            exclude.push(id);
            last = Some(f);
        }
    }

    /// `saveRequestUsage({ … })`
    fn save_usage(&self, account: &Value, tokens: Value) {
        let key = self.job.client.api_key.as_str();
        self.job.app.live.save_usage(obj! {
            "provider": self.provider, "model": self.model, "connectionId": account.g("connectionId").clone(),
            "apiKey": js::or(&key.into(), &NULL).clone(), "endpoint": self.job.client.path.as_str(), "tokens": tokens, "status": "success",
        });
    }
}

// ── talking to providers ────────────────────────────────────────────────────

/// `fetch(url, …)`: directly, or through the proxy of the environment.
async fn send(app: &App, call: Call<'_>) -> Result<Upstream, Failed> {
    let url = call.url.to_owned();
    match tokio::time::timeout(SILENCE, app.http.fetch(call)).await {
        Ok(answer) => Ok(Upstream::new(answer?, &url)),
        Err(_) => Err(Failed { message: "fetch failed".into(), cause: Some("UND_ERR_HEADERS_TIMEOUT: Headers Timeout Error".into()) }),
    }
}
async fn post(app: &App, url: &str, headers: Headers, body: &Value) -> Result<Upstream, Failed> {
    send(app, Call::post(url, headers, text(body), &Route::default())).await
}
fn text(body: &Value) -> Bytes {
    js::to_utf8(&js::stringify(body)).into_owned().into()
}
/// `fetch(url)` with an address out of somebody's answer.
async fn get(app: &App, url: Option<&Value>, headers: Headers) -> Result<Upstream, Failed> {
    let url = match url {
        None => return Err(Failed::new("Cannot read properties of undefined (reading 'toString')")),
        Some(Value::Null) => return Err(Failed::new("Cannot read properties of null (reading 'toString')")),
        Some(url) => js::to_string(url),
    };
    send(app, Call::get(&url, headers, &Route::default())).await
}
/// Asks again and again until `end` finds an answer or a failure.
async fn poll(app: &App, who: &str, url: Option<&Value>, headers: &Headers, end: impl Fn(&Value) -> Option<Result<(), String>> + Send) -> Result<Value, Failed> {
    let until = Instant::now() + Duration::from_secs(120);
    while Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let mut up = get(app, url, headers.clone()).await?;
        if !up.ok() {
            return Err(Failed::new(format!("{who} status {}", up.status)));
        }
        let state = up.json().await?;
        if let Some(end) = end(&state) {
            return end.map(|()| state).map_err(Failed::new);
        }
    }
    Err(Failed::new(format!("{who} polling timeout")))
}

const JSON: (&str, &str) = ("content-type", "application/json");
/// Headers in the order of `list`; those of `config` replace earlier ones, as in
/// `{ ...headers, ...config.headers }`.
fn headers(list: &[(&str, &str)], config: &Value) -> Headers {
    let mut out: Headers = list.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    for (k, v) in config.g("headers").as_object().into_iter().flatten() {
        http::set(&mut out, k, js::to_string(v));
    }
    out
}
fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}
/// `credentials.apiKey || credentials.accessToken`
fn token(account: &Value) -> &str {
    account.g("apiKey").nes().unwrap_or(account.g("accessToken").s())
}
/// `parseUpstreamError(response)`: what a provider says went wrong.
async fn upstream_error(up: &mut Upstream) -> String {
    let text = up.text().await.unwrap_or_default();
    let json = js::parse(&text).unwrap_or_default();
    let message = [json.g("error").g("message"), json.g("message"), json.g("error")].into_iter().find(|v| v.t());
    let message = message.map_or(text, |m| m.as_str().map_or_else(|| js::stringify(m), str::to_owned));
    match error::default_message(up.status) {
        _ if !message.is_empty() => message,
        Some(known) => known.to_owned(),
        None => format!("Upstream error: {}", up.status),
    }
}
fn network_error(e: &Failed) -> Fault {
    fault(502, format_provider_error(502, &e.message, e.cause.as_deref()))
}

/// `multipart/form-data` as a browser writes it: its content type and body.
fn multipart(fields: &[(&str, String)]) -> (String, Bytes) {
    let mark = format!("----formdata-vansrouter-{}", js::random_hex(12));
    let mut out = String::new();
    for (name, value) in fields {
        let value = jsre!(r"\r?\n|\r").replace_all(value, "\r\n");
        out.push_str(&format!("--{mark}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"));
    }
    out.push_str(&format!("--{mark}--\r\n"));
    (format!("multipart/form-data; boundary={mark}"), js::to_utf8(&out).into_owned().into())
}
