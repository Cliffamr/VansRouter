//! The `/v1` endpoints besides chat: embeddings, images, speech, search and so
//! on. Port of `src/sse/handlers/*.js`. What they share is here; how each
//! provider wants to be asked is in the file of its endpoint.

mod embeddings;
pub mod forms;
mod images;
mod speech;
mod transcribe;
mod wire;

use crate::combo::{self, strategy_of, Target};
use crate::executor::Upstream;
use crate::http::{self, Call, Failed, Headers, Route};
use crate::reply::Reply;
use crate::state::{blocking, App, Client, Job, Later};
use crate::{auth, guard, log, models, names, proxy};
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
        }
    }
    /// Whether the log says why a request was refused and an account left.
    pub fn is_loud(self) -> bool {
        matches!(self, Kind::Embeddings | Kind::Systemone)
    }
    /// Whether the model may be the name of a combo.
    fn has_combos(self) -> bool {
        matches!(self, Kind::Image | Kind::Speech)
    }
    /// Its name among the things an API key may be used for, and in sentences.
    fn right(self) -> (&'static str, &'static str) {
        match self {
            Kind::Embeddings => ("embedding", "Embedding"),
            Kind::Systemone => ("systemone", "System One"),
            Kind::Image => ("image", "Image generation"),
            Kind::Speech => ("tts", "TTS"),
            Kind::Transcribe => ("stt", "STT"),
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
            }
    }
}

// ── who serves it ───────────────────────────────────────────────────────────

/// Whether this program asks the provider, with the accounts it has now.
/// Accounts that need a token refresh are served by Node.
fn is_ours(db: &Db, kind: Kind, provider: &str, model: &str) -> vr_store::Result<bool> {
    if kind.is_in_node(db, provider, model) {
        return Ok(false);
    }
    let all = connections::list(db, Some(tables::resolve_provider_id(provider)), Some(true))?;
    Ok(!all.iter().any(|c| c.g("refreshToken").t() || c.g("expiresAt").t()))
}
/// Whether to answer this request here instead of passing it on to Node.
pub fn is_served_here(app: &App, settings: &Value, kind: Kind, body: &Value) -> bool {
    let db = &*app.db;
    let ours = |name: &str| match names::find(db, name)? {
        Some((provider, model)) => is_ours(db, kind, &provider, &model),
        None => Ok(true),
    };
    let is_text = |k: &str| !body.g(k).t() || body.g(k).is_string();
    let texts: &[&str] = if kind == Kind::Speech { &["model", "input", "response_format", "language"] } else { &["model"] };
    if !body.is_object() || !texts.iter().all(|k| is_text(k)) {
        return false;
    }
    let asked = body.g("model").s();
    let members = if kind.has_combos() { names::members(db, asked) } else { Ok(None) };
    let placed = members.and_then(|combo| match combo {
        Some(list) => Ok(strategy_of(settings, asked) != "smart" && list.iter().all(|m| m.nes().is_some_and(|m| ours(m).unwrap_or(false)))),
        None => ours(asked),
    });
    placed.unwrap_or(false)
}

/// `file` is what came along with a form.
pub async fn handle(app: Arc<App>, settings: Arc<Value>, client: Client, kind: Kind, body: Value, file: Option<Upload>) -> Reply {
    let job = Job { app, client, settings };
    match kind {
        Kind::Embeddings | Kind::Systemone => embeddings::handle(job, kind, body).await,
        Kind::Image => images::handle(job, body).await,
        Kind::Speech => speech::handle(job, body).await,
        Kind::Transcribe => transcribe::handle(job, body, file).await,
    }
}

// ── may this client do it? ──────────────────────────────────────────────────

fn error(status: u16, text: &str) -> Reply {
    Reply::error(status, text, &vec![])
}
/// The API key, the name of a model, the right to use this endpoint.
fn admit(job: &mut Job, kind: Kind, asked: &Value) -> Result<(), Reply> {
    let (app, settings) = (job.app.clone(), job.settings.clone());
    guard::admit(&app, &settings, &mut job.client, kind.is_loud())?;
    if !asked.t() {
        if kind.is_loud() {
            log::warn(kind.tag(), "Missing model");
        }
        return Err(error(400, "Missing model"));
    }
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
impl Fault {
    fn reply(self) -> Reply {
        error(self.status, &self.message)
    }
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
                    if self.kind == Kind::Speech && provider == "ollama-local" {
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
                    // Speech leaves an account the way it is.
                    let known = matches!(self.kind, Kind::Speech | Kind::Transcribe);
                    if !known && let Err(e) = blocking(|| auth::clear_error(&app.db, &id, &account, self.model)) {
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
                return f.reply();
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

/// A field of the address, `""` when it is missing.
fn query(client: &Client, name: &str) -> String {
    let address = url::Url::parse(&format!("http://x{}", client.target)).ok();
    let found = address.as_ref().and_then(|u| u.query_pairs().find(|(k, _)| k == name));
    found.map_or(String::new(), |(_, v)| v.into_owned())
}
