//! What all requests share.

use crate::api::login::Limiter;
use crate::auth::Turns;
use crate::combo::Rotations;
use crate::http::Http;
use crate::live::Live;
use crate::log;
use crate::models::Models;
use crate::node::Node;
use crate::proxy::Proxies;
use crate::reply::Reply;
use crate::semaphore::Semaphore;
use crate::api::oauth::Expected;
use crate::tokens::Renewals;
use crate::vertex;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use tokio::runtime::{Handle, RuntimeFlavor};
use tokio_util::sync::CancellationToken;
use vr_core::js::{self, J, Value};
use vr_engine::fallback::Breakers;
use vr_store::Db;

pub struct App {
    pub db: Arc<Db>,
    pub live: Arc<Live>,
    pub data_dir: PathBuf,
    pub http: Http,
    pub proxies: Proxies,
    pub turns: Turns,
    pub breakers: Breakers,
    pub gates: Arc<Semaphore>,
    pub rotations: Rotations,
    pub models: Models,
    pub google: vertex::Known,
    pub renewals: Renewals,
    /// Who is signing in at xAI.
    pub xai: Expected,
    pub node: Node,
    pub logins: Limiter,
}
impl App {
    /// Must run inside the tokio runtime.
    pub fn new(db: Db, data_dir: PathBuf, node: Node) -> Self {
        let db = Arc::new(db);
        App {
            live: Arc::new(Live::new(db.clone())),
            db,
            data_dir,
            http: Http::default(),
            proxies: Proxies::default(),
            turns: Turns::default(),
            breakers: Breakers::default(),
            gates: Arc::default(),
            rotations: Rotations::default(),
            models: Models::default(),
            google: vertex::Known::default(),
            renewals: Renewals::default(),
            xai: Expected::default(),
            node,
            logins: Limiter::default(),
        }
    }
    /// The answer while the circuit breaker keeps every way to a provider closed.
    pub fn cut_off(&self, provider: &str, name: &str, how: &str) -> Option<Reply> {
        if !self.breakers.fully_blocked(provider) {
            return None;
        }
        let wait = self.breakers.shortest_cooldown_ms(provider);
        log::warn("GATE", format!("{provider} circuit breaker OPEN {how} before credential lookup"));
        let seconds = Some((wait + 999) / 1000).filter(|s| *s > 0).unwrap_or(30);
        let text = format!("[{name}] Provider temporarily unavailable (circuit breaker open)");
        Some(Reply::unavailable(503, &text, &js::iso(js::now_ms() + wait), &format!("{seconds}s"), &vec![]))
    }
    /// Counts a failure for the circuit breaker.
    pub fn failed(&self, provider: &str, status: u16, message: &str, connection: &str, bucket: &str) {
        if let Some(failures) = self.breakers.record_failure(provider, status, message, connection, bucket) {
            log::warn("ProviderFailure", format!("{provider}:{bucket}: circuit breaker opened after {failures} failures"));
        }
    }
}

/// Runs work that may wait for the database's lock without holding up other
/// requests.
pub fn blocking<T>(f: impl FnOnce() -> T) -> T {
    match Handle::try_current() {
        Ok(h) if h.runtime_flavor() == RuntimeFlavor::MultiThread => tokio::task::block_in_place(f),
        _ => f(),
    }
}

/// Who is asking, and how.
#[derive(Clone)]
pub struct Client {
    /// Path the client asked for, e.g. `/v1/messages`.
    pub path: String,
    /// The same with its query, to ask Node with.
    pub target: String,
    /// Lower-case names; repeated headers are joined.
    pub headers: Value,
    /// Model as the client wrote it.
    pub model: String,
    pub api_key: String,
    /// Record of the API key, or `Null`.
    pub key: Value,
    pub body_bytes: usize,
    /// Cancelled when the client has gone.
    pub gone: CancellationToken,
}
impl Client {
    pub fn header(&self, name: &str) -> &str {
        self.headers.g(name).s()
    }
    pub fn user_agent(&self) -> &str {
        self.header("user-agent")
    }
    /// A field of the address, `""` when it is missing.
    pub fn query(&self, name: &str) -> String {
        let query = self.target.split_once('?').map_or("", |(_, q)| q);
        let found = url::form_urlencoded::parse(query.as_bytes()).find(|(k, _)| k == name);
        found.map_or(String::new(), |(_, v)| v.into_owned())
    }
}

/// One request, and what it may use.
pub struct Job {
    pub app: Arc<App>,
    pub client: Client,
    pub settings: Arc<Value>,
}
pub type Later<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// First eight characters of an id, for logs.
pub fn short(id: &str) -> String {
    js::head(id, 8).into_owned()
}
