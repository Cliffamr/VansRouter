//! The public server. Each request is answered here, or passed on to Node.

use crate::node::Node;
use crate::reply::{Body as Content, Chunks, Reply};
use crate::state::{blocking, App, Client};
use crate::kinds::{self, forms, Kind};
use crate::{chat, dashboard, guard, log, models};
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, request::Parts, Method};
use axum::response::Response;
use futures_util::StreamExt;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use vr_core::js::{self, J, JMut, Value};
use vr_store::{settings, Db};

const MAX_BODY: f64 = 8.0 * 1024.0 * 1024.0;

pub struct Server {
    pub node: Node,
    app: OnceLock<Arc<App>>,
    /// When to look at the database again, and why it could not be used.
    waiting: Mutex<(Instant, String)>,
}
impl Server {
    pub fn new(node: Node) -> Self {
        Server { node, app: OnceLock::new(), waiting: Mutex::new((Instant::now(), String::new())) }
    }
    /// Available once Node has created or upgraded the database.
    pub fn app(&self) -> Option<Arc<App>> {
        if let Some(app) = self.app.get() {
            return Some(app.clone());
        }
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(app) = self.app.get() {
            return Some(app.clone());
        }
        if !self.node.is_up() || waiting.0 > Instant::now() {
            return None;
        }
        // Known now: Node has told what its `.env` files say.
        let data_dir = vr_store::data_dir();
        match Db::open(&vr_store::database_file(&data_dir)) {
            Ok(db) => {
                let app = Arc::new(App::new(db, data_dir, self.node.clone()));
                let _ = self.app.set(app.clone());
                Some(app)
            }
            Err(e) => {
                if waiting.1 != e {
                    log::err(&format!("[Gateway] database not ready ({e}); Node answers for now"));
                }
                *waiting = (Instant::now() + Duration::from_secs(1), e);
                None
            }
        }
    }
}

/// The endpoint behind a path, after the rewrites of `next.config.mjs`.
/// `/responses` is left to Node: no access check covers it there.
fn endpoint(path: &str) -> Option<&str> {
    if path.starts_with("/codex/") {
        return Some("responses");
    }
    ["/v1/v1/", "/v1/", "/api/v1/"].iter().find_map(|p| path.strip_prefix(p))
}

pub async fn answer(State(server): State<Arc<Server>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, mut request: Request) -> Response {
    guard::identify(request.headers_mut(), peer.ip());
    let Some(app) = server.app() else { return server.node.forward(request).await };
    let path = request.uri().path();
    if request.method() == Method::POST && let Some(kind) = endpoint(path).and_then(Kind::at) {
        return order(app, request, kind).await;
    }
    match endpoint(path) {
        Some("chat/completions" | "messages" | "responses") if request.method() == Method::POST => talk(app, request).await,
        Some(e) if request.method() == Method::GET && (e == "models" || e.starts_with("models/")) && e != "models/info" => {
            let kind = e.strip_prefix("models/").map(str::to_owned);
            list(app, request, kind).await
        }
        Some(_) => app.node.forward(request).await,
        None => dashboard::answer(app, request).await,
    }
}

async fn list(app: Arc<App>, request: Request, kind: Option<String>) -> Response {
    if settings_for(&app, &request).is_some()
        && let Ok(reply) = models::answer(&app, &guard::object(request.headers()), kind.as_deref()).await
    {
        return reply.into_response(CancellationToken::new());
    }
    app.node.forward(request).await
}

// ── requests with a body ────────────────────────────────────────────────────

fn max_body() -> f64 {
    let set = ["VANSROUTER_MAX_BODY_BYTES", "NINEROUTER_MAX_BODY_BYTES"].iter().find_map(|n| js::env(n).filter(|v| !v.is_empty()));
    set.and_then(|v| js::parse_int(&v)).filter(|n| *n != 0.0).unwrap_or(MAX_BODY)
}
/// Reads a body up to the limit; `Err` holds the size that was too much.
async fn read(parts: &Parts, body: Body, max: f64) -> Result<Option<Bytes>, f64> {
    let declared = parts.headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse().ok()).unwrap_or(0.0);
    let mut stream = body.into_data_stream();
    if declared > max {
        tokio::spawn(drain(stream));
        return Err(declared);
    }
    let mut all = Vec::with_capacity(declared as usize);
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else { return Ok(None) };
        all.extend_from_slice(&chunk);
        if all.len() as f64 > max {
            tokio::spawn(drain(stream));
            return Err(all.len() as f64);
        }
    }
    Ok(Some(all.into()))
}
/// Many clients look at the answer only after they have sent everything, so
/// the rest of a body that is too large is taken in and thrown away.
async fn drain(mut rest: axum::body::BodyDataStream) {
    let all = async { while let Some(Ok(_)) = rest.next().await {} };
    let _ = tokio::time::timeout(Duration::from_secs(60), all).await;
}
/// `readBoundedJson(request)`; `Err` holds the refusal and whether the size was
/// the reason.
async fn read_json(parts: &Parts, body: Body) -> Result<(Bytes, Value), (Reply, bool)> {
    let max = max_body();
    match read(parts, body, max).await {
        Err(size) => {
            let (size, max) = (js::num_to_string(size), js::num_to_string(max));
            let text = format!("Request body too large ({size} bytes, limit {max}). Raise NINEROUTER_MAX_BODY_BYTES to accept it.");
            Err((Reply::error(413, &text, &vec![]), true))
        }
        Ok(bytes) => {
            let json = bytes.and_then(|b| js::parse_bytes(&b).ok().map(|v| (b, v)));
            json.ok_or_else(|| (Reply::error(400, "Invalid JSON body", &vec![]), false))
        }
    }
}

/// The settings, unless Node has to decide whether this client may come in.
fn settings_for(app: &App, request: &Request) -> Option<Arc<Value>> {
    let settings = blocking(|| settings::get(&app.db)).ok()?;
    guard::may_use_models(app, &settings, request.headers(), request.uri()).then_some(settings)
}
fn client_of(parts: &Parts, body_bytes: usize) -> Client {
    Client {
        path: parts.uri.path().to_owned(),
        target: parts.uri.path_and_query().map_or(String::new(), |p| p.as_str().to_owned()),
        headers: guard::object(&parts.headers),
        model: String::new(),
        api_key: String::new(),
        key: Value::Null,
        body_bytes,
        gone: CancellationToken::new(),
    }
}
/// Runs the work on its own, so that it can clean up after a client that left.
async fn run(gone: CancellationToken, work: impl Future<Output = Reply> + Send + 'static) -> Response {
    let work = tokio::spawn(work);
    let watch = gone.clone().drop_guard();
    let reply = work.await.unwrap_or_else(|_| Reply::error(500, "Internal server error", &vec![]));
    watch.disarm();
    reply.into_response(gone)
}

async fn talk(app: Arc<App>, request: Request) -> Response {
    let Some(settings) = settings_for(&app, &request) else { return app.node.forward(request).await };
    let (parts, body) = request.into_parts();
    let responses = endpoint(parts.uri.path()) == Some("responses");
    let (bytes, mut body) = match read_json(&parts, body).await {
        Ok(body) => body,
        Err((refusal, too_large)) => {
            // The Responses route reads the body before the chat handler, silently.
            if !responses {
                log::warn("CHAT", if too_large { "Body too large" } else { "Invalid JSON body" });
            }
            return refusal.into_response(CancellationToken::new());
        }
    };
    crate::http::use_settings(&settings);
    if !blocking(|| chat::is_served_here(&app, &settings, &body)) {
        return app.node.forward(Request::from_parts(parts, bytes.into())).await;
    }
    let mut size = bytes.len();
    drop(bytes);
    if responses {
        if body.opt("stream").is_none() {
            body.set("stream", false);
        }
        size = js::to_utf8(&js::stringify(&body)).len();
    }
    let client = client_of(&parts, size);
    run(client.gone.clone(), chat::handle(app, settings, client, body)).await
}

/// Recordings and other bodies that are not JSON are read here up to this
/// size. Larger ones, and those of unknown size, go to Node.
const MAX_FILE: u64 = 100 * 1024 * 1024;

async fn order(app: Arc<App>, request: Request, kind: Kind) -> Response {
    let Some(settings) = settings_for(&app, &request) else { return app.node.forward(request).await };
    let takes_files = kind == Kind::Transcribe;
    if takes_files {
        let size = request.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
        if size.is_none_or(|n| n > MAX_FILE) || js::env("NINEROUTER_PROXY_CLIENT_MAX_BODY_SIZE").is_some() {
            return app.node.forward(request).await;
        }
    }
    let (parts, body) = request.into_parts();
    let (bytes, body, file) = if takes_files {
        let Ok(Some(bytes)) = read(&parts, body, f64::INFINITY).await else {
            return Reply::error(400, "Invalid multipart form data", &vec![]).into_response(CancellationToken::new());
        };
        let kind = parts.headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
        let Some((form, file)) = forms::parse(kind, &bytes) else {
            return app.node.forward(Request::from_parts(parts, bytes.into())).await;
        };
        (bytes, form, file)
    } else {
        match read_json(&parts, body).await {
            Ok((bytes, body)) => (bytes, body, None),
            Err((refusal, _)) => {
                if kind.is_loud() {
                    log::warn(kind.tag(), "Invalid JSON body");
                }
                return refusal.into_response(CancellationToken::new());
            }
        }
    };
    crate::http::use_settings(&settings);
    if !blocking(|| kinds::is_served_here(&app, &settings, kind, &body)) {
        return app.node.forward(Request::from_parts(parts, bytes.into())).await;
    }
    let client = client_of(&parts, bytes.len());
    run(client.gone.clone(), kinds::handle(app, settings, client, kind, body, file)).await
}

// ── answers ─────────────────────────────────────────────────────────────────

/// A streamed answer. When the client stops reading, the source is dropped
/// first and then told why.
struct Watched {
    source: Option<Chunks>,
    gone: CancellationToken,
}
impl futures_util::Stream for Watched {
    type Item = Result<Bytes, crate::http::Failed>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let Some(source) = &mut self.source else { return Poll::Ready(None) };
        let next = source.poll_next_unpin(cx);
        if matches!(next, Poll::Ready(None)) {
            self.source = None;
        }
        next
    }
}
impl Drop for Watched {
    fn drop(&mut self) {
        if self.source.take().is_some() {
            self.gone.cancel();
        }
    }
}
impl Reply {
    /// `gone` is cancelled when the client leaves before the end.
    pub fn into_response(self, gone: CancellationToken) -> Response {
        let body = match self.body {
            Content::Full(b) => Body::from(b),
            Content::Stream(s) => Body::from_stream(Watched { source: Some(s), gone }),
        };
        let mut response = Response::new(body);
        *response.status_mut() = axum::http::StatusCode::from_u16(self.status).unwrap_or_default();
        for (k, v) in &self.headers {
            if let (Ok(k), Ok(v)) = (header::HeaderName::try_from(k), crate::node::header_value(v)) {
                response.headers_mut().append(k, v);
            }
        }
        response
    }
}
