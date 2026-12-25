//! What all requests share.

use crate::auth::Turns;
use crate::combo::Rotations;
use crate::http::Http;
use crate::live::Live;
use crate::models::Models;
use crate::node::Node;
use crate::proxy::Proxies;
use crate::semaphore::Semaphore;
use std::path::PathBuf;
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
    pub node: Node,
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
            node,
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
}

/// First eight characters of an id, for logs.
pub fn short(id: &str) -> String {
    js::head(id, 8).into_owned()
}
