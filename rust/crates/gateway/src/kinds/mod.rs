//! The `/v1` endpoints besides chat: embeddings, images, speech, search and so
//! on. Port of `src/sse/handlers/*.js`. What they share is here; how each
//! provider wants to be asked is in the file of its endpoint.

mod chat_search;
mod embeddings;
mod exa;
mod fetch;
pub mod forms;
mod images;
mod search;
mod speech;
mod transcribe;
pub mod video;
mod web;
pub mod wire;

use crate::combo::{self, strategy_of, Target};
use crate::executor::{self, Upstream};
use crate::http::{self, Call, Failed, Headers, Route};
use crate::reply::Reply;
use crate::state::{blocking, App, Client, Job, Later};
use crate::auth::{self, Wish};
use crate::{guard, log, media, models, names, proxy, tokens};
use bytes::Bytes;
use forms::{multipart, Part, Upload};
use std::future::Future;
use std::sync::Arc;
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::jsre;
use vr_core::obj;
use vr_core::tables::{self, PROVIDER_MEDIA};
use vr_engine::error::format_provider_error;
use vr_store::settings::on_by_default;
use vr_store::{connections, Db};
use wire::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Embeddings,
    Systemone,
    Image,
    Speech,
    Transcribe,
    Search,
    Fetch,
    Video,
}
impl Kind {
    /// What a path below `/v1/` asks for.
    pub fn at(endpoint: &str) -> Option<Kind> {
        Some(match endpoint {
            "embeddings" => Kind::Embeddings,
            "systemone" => Kind::Systemone,
            "images/generations" => Kind::Image,
            "audio/speech" => Kind::Speech,
            "audio/transcriptions" => Kind::Transcribe,
            "search" => Kind::Search,
            "web/fetch" => Kind::Fetch,
            "videos/generations" | "videos/edits" | "videos/extensions" => Kind::Video,
            _ => return None,
        })
    }
    /// Tag of its lines in the log.
    pub fn tag(self) -> &'static str {
        match self {
            Kind::Embeddings => "EMBEDDINGS",
            Kind::Systemone => "SYSTEMONE",
            Kind::Image => "IMAGE",
            Kind::Speech => "TTS",
            Kind::Transcribe => "STT",
            Kind::Search => "SEARCH",
            Kind::Fetch => "FETCH",
            Kind::Video => "VIDEO",
        }
    }
    /// Whether the log says why a request was refused and an account left.
    pub fn is_loud(self) -> bool {
        matches!(self, Kind::Embeddings | Kind::Systemone) || self.names_provider()
    }
    /// Whether requests name a provider in place of a model.
    fn names_provider(self) -> bool {
        matches!(self, Kind::Search | Kind::Fetch)
    }
    /// Whether the model may be the name of a combo.
    fn has_combos(self) -> bool {
        matches!(self, Kind::Image | Kind::Speech) || self.names_provider()
    }
    /// Its name among the things an API key may be used for, and in sentences.
    fn right(self) -> (&'static str, &'static str) {
        match self {
            Kind::Embeddings => ("embedding", "Embedding"),
            Kind::Systemone => ("systemone", "System One"),
            Kind::Image => ("image", "Image generation"),
            Kind::Speech => ("tts", "TTS"),
            Kind::Transcribe => ("stt", "STT"),
            Kind::Search => ("webSearch", "Web search"),
            Kind::Fetch => ("webFetch", "Web fetch"),
            Kind::Video => ("video", "Video generation"),
        }
    }
    /// Whether the port leaves this model of a provider to Node.
    fn is_in_node(self, db: &Db, provider: &str, model: &str) -> bool {
        // Such providers have a made-up account.
        let keyless = || tables::registry_entry(provider).g("noAuth").t();
        tables::node_only(provider)
            || match self {
                Kind::Embeddings => provider == "github" || keyless(),
                Kind::Systemone => provider == "opencode-zen" || keyless(),
                Kind::Image => keyless() || images::is_in_node(provider),
                Kind::Speech => speech::is_in_node(provider),
                Kind::Transcribe => transcribe::is_in_node(db, provider, model),
                Kind::Search => search::is_in_node(provider),
                Kind::Fetch => fetch::is_in_node(provider),
                Kind::Video => video::is_in_node(provider),
            }
    }
}

// ── who serves it ───────────────────────────────────────────────────────────

/// Whether this program asks the provider, with the accounts it has now.
fn is_ours(db: &Db, kind: Kind, provider: &str, model: &str) -> vr_store::Result<bool> {
    if kind.is_in_node(db, provider, model) {
        return Ok(false);
    }
    let all = connections::list(db, Some(tables::resolve_provider_id(provider)), Some(true))?;
    Ok(all.iter().all(|c| executor::can_sign_in(provider, c)))
}
/// Whether to answer this request here instead of passing it on to Node.
pub fn is_served_here(app: &App, settings: &Value, kind: Kind, body: &Value) -> bool {
    let db = &*app.db;
    let placed = match kind {
        Kind::Search | Kind::Fetch => web::is_ours(db, settings, kind, body),
        Kind::Video => video::is_ours(db, body),
        _ => {
            let is_text = |k: &str| !body.g(k).t() || body.g(k).is_string();
            let texts: &[&str] = if kind == Kind::Speech { &["model", "input", "response_format", "language"] } else { &["model"] };
            let ours = |name: &str| match names::find(db, name)? {
                Some((provider, model)) => is_ours(db, kind, &provider, &model),
                None => Ok(true),
            };
            Ok(body.is_object() && texts.iter().all(|k| is_text(k))).and_then(|usual| Ok(usual && all_ours(db, settings, kind, body.g("model").s(), ours)?))
        }
    };
    placed.unwrap_or(false)
}
/// Whether all models behind a name are `ours`.
fn all_ours(db: &Db, settings: &Value, kind: Kind, asked: &str, ours: impl Fn(&str) -> vr_store::Result<bool>) -> vr_store::Result<bool> {
    match members(db, kind, asked)? {
        Some(list) => Ok(strategy_of(settings, asked) != "smart" && list.iter().all(|m| m.nes().is_some_and(|m| ours(m).unwrap_or(false)))),
        None => ours(asked),
    }
}
/// The models of a combo, if this is one.
fn members(db: &Db, kind: Kind, asked: &str) -> vr_store::Result<Option<Vec<Value>>> {
    if !kind.has_combos() || (kind.names_provider() && asked.contains('/')) { Ok(None) } else { names::members(db, asked) }
}

/// `file` is what came along with a form.
pub async fn handle(app: Arc<App>, settings: Arc<Value>, client: Client, kind: Kind, body: Value, file: Option<Upload>) -> Reply {
    let job = Job { app, client, settings };
    match kind {
        Kind::Embeddings | Kind::Systemone => embeddings::handle(job, kind, body).await,
        Kind::Image => images::handle(job, body).await,
        Kind::Speech => speech::handle(job, body).await,
        Kind::Transcribe => transcribe::handle(job, body, file).await,
        Kind::Search | Kind::Fetch => web::handle(job, kind, body).await,
        Kind::Video => video::handle(job, body, file).await,
    }
}

// ── may this client do it? ──────────────────────────────────────────────────

fn error(status: u16, text: &str) -> Reply {
    Reply::error(status, text, &vec![])
}
/// Lines at the start of a request.
fn announce(job: &Job, asked: &str) {
    log::request(&format!("POST {} | {asked}", job.client.path));
    log::debug("AUTH", || match auth::api_key(&job.client.headers) {
        "" => "No API key provided (local mode)".into(),
        key => format!("API Key: {}", log::mask_key(key)),
    });
}
fn admit_key(job: &mut Job, kind: Kind) -> Result<(), Reply> {
    let (app, settings) = (job.app.clone(), job.settings.clone());
    guard::admit(&app, &settings, &mut job.client, kind != Kind::Fetch, kind.is_loud())
}
/// The API key, the name of a model, the right to use this endpoint.
fn admit(job: &mut Job, kind: Kind, asked: &Value) -> Result<(), Reply> {
    admit_key(job, kind)?;
    if asked.nes().is_none() {
        let (what, text) = if kind.names_provider() { ("provider/model", "Missing required field: provider (or model)") } else { ("model", "Missing model") };
        if kind.is_loud() {
            log::warn(kind.tag(), format!("Missing {what}"));
        }
        return Err(error(400, text));
    }
    admit_kind(job, kind)
}
fn admit_kind(job: &Job, kind: Kind) -> Result<(), Reply> {
    let (right, name) = kind.right();
    if auth::kind_allowed(&job.client.key, right) {
        return Ok(());
    }
    if kind.is_loud() || kind == Kind::Transcribe {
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
fn admit_provider(job: &Job, kind: Kind, provider: &str) -> Result<(), Reply> {
    if blocking(|| auth::provider_allowed(&job.app.db, &job.client.key, provider)) {
        return Ok(());
    }
    if kind.is_loud() || kind == Kind::Transcribe {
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
    admit_provider(job, kind, &provider)?;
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
    if kind == Kind::Transcribe {
        log::warn(tag, log::with("Model not in available models list", &obj! { "model": shown }));
        return Err(error(404, &format!("Model \"{shown}\" is not available.")));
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
                Kind::Speech => speech::one(&job, &body, &name).await,
                Kind::Search | Kind::Fetch => web::one(&job, kind, &body, &name).await,
                _ => unreachable!("no combos for {kind:?}"),
            }
        })
    };
    let Some(members) = blocking(|| members(&job.app.db, kind, asked)).ok().flatten() else {
        return one(body, asked.to_owned(), Target::default()).await;
    };
    if !auth::combo_allowed(&job.client.key, asked) {
        return error(403, &format!("Combo \"{asked}\" is not allowed for this API key"));
    }
    let name = asked.strip_prefix("combo/").unwrap_or(asked);
    let (strategy, sticky) = (strategy_of(&job.settings, name), js::opt_to_string(job.settings.opt("comboStickyRoundRobinLimit")));
    let what = if kind.names_provider() { "providers" } else { "models" };
    log::info(kind.tag(), format!("Combo \"{name}\" with {} {what} (strategy: {strategy}, sticky: {sticky})", members.len()));
    let list: Vec<String> = members.iter().map(|m| m.s().to_owned()).collect();
    combo::run(&job, &body, &list, name, &one).await
}

// ── over the accounts ───────────────────────────────────────────────────────

/// A request for one provider.
struct Order<'a> {
    job: &'a Job,
    kind: Kind,
    provider: &'a str,
    /// Empty when only the provider is known.
    model: &'a str,
}
/// What there is to do for it, with one account.
trait Work: Sync {
    fn ask(&self, order: &Order<'_>, account: &Value) -> impl Future<Output = Result<Reply, Fault>> + Send;
}
/// Why an account did not serve a request.
struct Fault {
    status: u16,
    /// A text, but some providers answer with an object in its place.
    message: Value,
}
fn fault(status: u16, message: impl Into<String>) -> Fault {
    Fault { status, message: message.into().into() }
}
impl Fault {
    fn reply(self) -> Reply {
        let mut body = vr_engine::error::body(self.status, self.message.s());
        if self.message.t() && let Some(e) = body.gm("error") {
            e.set("message", self.message);
        }
        Reply::json(self.status, &body)
    }
}

impl Order<'_> {
    /// Its name in messages.
    fn name(&self) -> String {
        match self.kind {
            Kind::Search | Kind::Fetch => self.provider.to_owned(),
            Kind::Video if self.model.is_empty() => format!("{}/video", self.provider),
            _ => format!("{}/{}", self.provider, self.model),
        }
    }
    /// An account of the provider, and whose account it is.
    async fn account(&self, exclude: &[String], lock: &str) -> Result<(Value, &str), String> {
        let app = &*self.job.app;
        let wish = if matches!(self.kind, Kind::Image | Kind::Video) { Wish::of(&self.job.client) } else { Wish::Any };
        let find = async |provider: &str| {
            let _turn = app.turns.of(tables::resolve_provider_id(provider)).await;
            blocking(|| auth::credentials(&app.db, &app.proxies, provider, exclude, lock, wish))
        };
        let own = find(self.provider).await?;
        let Some(other) = search::borrows_from(self.kind, self.provider).filter(|_| !own.t()) else { return Ok((own, self.provider)) };
        let account = find(other).await?;
        if account.t() {
            log::info("AUTH", format!("\x1b[32m{} reusing {other} credentials\x1b[0m", self.provider));
        }
        Ok((account, other))
    }
    /// Tries one account after the other.
    async fn serve(&self, work: &impl Work) -> Reply {
        let (app, provider, kind, tag, loud) = (&*self.job.app, self.provider, self.kind, self.kind.tag(), self.kind.is_loud());
        let name = self.name();
        // What an account is locked for after a failure.
        let place = if kind == Kind::Search { format!("websearch:{provider}") } else { self.model.to_owned() };
        let breaker = matches!(kind, Kind::Embeddings | Kind::Systemone);
        let guarded = breaker && on_by_default(&self.job.settings, "circuitBreakerEnabled");
        if guarded && let Some(refusal) = app.cut_off(provider, &name, &format!("— short-circuiting {}", tag.to_lowercase())) {
            return refusal;
        }
        let mut exclude: Vec<String> = vec![];
        let mut last: Option<Fault> = None;
        loop {
            let (account, owner) = match self.account(&exclude, &place).await {
                Ok(found) => found,
                Err(e) => {
                    log::error("AUTH", format!("database: {e}"));
                    return error(500, &e);
                }
            };
            if account.g("allRateLimited").t() {
                let (status, text) = last.as_ref().map_or((None, String::new()), |f| (Some(f.status), if f.message.t() { js::to_string(&f.message) } else { String::new() }));
                return Reply::limited(if loud { tag } else { "" }, &name, &account, status, &text, &vec![]);
            }
            if !account.t() {
                let Some(mut f) = last else {
                    if kind == Kind::Speech && provider == "ollama-local" {
                        // Runs on the user's own computer, without a key.
                        return work.ask(self, &NULL).await.unwrap_or_else(Fault::reply);
                    }
                    let text = format!("No credentials for provider: {provider}");
                    if loud {
                        log::error("AUTH", &text);
                    }
                    return error(400, &text);
                };
                if loud {
                    log::warn(tag, log::with("No more accounts available", &obj! { "provider": provider }));
                }
                if !f.message.t() {
                    f.message = "All accounts unavailable".into();
                }
                return f.reply();
            }
            let (id, who) = (account.g("connectionId").s().to_owned(), account.g("connectionName").s().to_owned());
            if !matches!(kind, Kind::Image | Kind::Video) {
                log::info("AUTH", format!("\x1b[32mUsing {provider} account: {who}\x1b[0m"));
            }
            let account = if matches!(kind, Kind::Speech | Kind::Transcribe) { account } else { tokens::check(app, provider, account).await };
            let bucket = if guarded { proxy::hash(account.g("providerSpecificData")) } else { String::new() };
            if guarded && app.breakers.blocked(provider, &bucket) {
                log::warn("AUTH", format!("{provider} proxy bucket {bucket} circuit breaker OPEN — skipping account {who}"));
                exclude.push(id);
                last = Some(fault(503, "Provider temporarily unavailable (circuit breaker open)"));
                continue;
            }
            let f = match work.ask(self, &account).await {
                Ok(reply) => {
                    // Speech leaves an account the way it is.
                    let known = matches!(kind, Kind::Speech | Kind::Transcribe);
                    if !known && let Err(e) = blocking(|| auth::clear_error(&app.db, &id, &account, self.model)) {
                        log::error("AUTH", format!("database: {e}"));
                    }
                    return reply;
                }
                Err(f) => f,
            };
            let refuse = |f: Fault| if kind == Kind::Search { search::refusal(f) } else { f.reply() };
            if kind == Kind::Search && matches!(f.status, 400 | 422) {
                return refuse(f);
            }
            let lock = guarded || !breaker;
            let marked = blocking(|| auth::mark_unavailable(&app.db, &id, f.status, &f.message, owner, &place, lock));
            let next = marked.unwrap_or_else(|e| {
                log::error("AUTH", format!("database: {e}"));
                false
            });
            if guarded {
                app.failed(provider, f.status, f.message.s(), &id, &bucket);
            }
            // A video may have been started all the same.
            if !next || (kind == Kind::Video && !matches!(f.status, 401 | 403 | 429)) {
                return refuse(f);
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
