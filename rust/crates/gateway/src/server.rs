//! The public server. Each request is answered here, or passed on to Node.

use crate::node::Node;
use crate::pages::Pages;
use crate::reply::{Body as Content, Chunks, Reply};
use crate::state::{blocking, App, Client};
use crate::kinds::{self, forms, Kind};
use crate::guard::Door;
use crate::{api, chat, dashboard, gemini, guard, info, log, models, ollama, upkeep};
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
    pages: Option<Pages>,
    app: OnceLock<Arc<App>>,
    /// When to look at the database again, and why it could not be used.
    waiting: Mutex<(Instant, String)>,
}
impl Server {
    pub fn new(node: Node, pages: Option<Pages>) -> Self {
        Server { node, pages, app: OnceLock::new(), waiting: Mutex::new((Instant::now(), String::new())) }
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
        match self.open() {
            Ok(app) => Some(app),
            Err(e) => {
                if waiting.1 != e {
                    log::err(&format!("[Gateway] database not ready ({e}); Node answers for now"));
                }
                *waiting = (Instant::now() + Duration::from_millis(200), e);
                None
            }
        }
    }
    /// What the `.env` files say must be known by now.
    fn open(&self) -> vr_store::Result<Arc<App>> {
        let data_dir = vr_store::data_dir();
        let db = Db::open(&vr_store::database_file(&data_dir))?;
        let app = self.app.get_or_init(|| {
            let app = Arc::new(App::new(db, data_dir, self.node.clone()));
            upkeep::start(&app);
            app
        });
        Ok(app.clone())
    }
    /// Starts without Node, which is possible when it has made the database and
    /// left it whole.
    pub fn open_alone(&self) {
        let file = vr_store::database_file(&vr_store::data_dir());
        if Db::check(&file).is_ok_and(|()| self.open().is_ok()) {
            log::out(&format!("[Gateway] database: {}; Node starts when it is needed", file.display()));
        }
    }
    pub fn is_open(&self) -> bool {
        self.app.get().is_some()
    }
    /// Whether Node has work that no request shows: tunnels, interception, pings
    /// that keep quotas going. It also makes the database.
    pub fn needs_node(&self) -> bool {
        let Some(app) = self.app() else { return true };
        let Ok(settings) = blocking(|| settings::get(&app.db)) else { return true };
        let pings = |name: &str| {
            let of = |list: &str, is_on: fn(&Value) -> bool| settings.g(name).g(list).as_object().is_some_and(|l| l.values().any(is_on));
            of("connections", |c| c.t()) || of("schedules", |s| s.g("enabled") == &Value::Bool(true))
        };
        ["tunnelEnabled", "tailscaleEnabled", "mitmEnabled", "pxpipeEnabled"].iter().any(|k| settings.g(k).t()) || pings("claudeAutoPing") || pings("codexAutoPing")
    }
}

/// The endpoint behind a path, after the rewrites of `next.config.mjs`.
fn endpoint(path: &str) -> Option<&str> {
    use guard::rewritten;
    if rewritten(path, "/codex").is_some_and(|rest| !rest.ends_with('/') && !rest.contains("//")) {
        return Some("responses");
    }
    if let Some(at) = ["responses", "systemone"].into_iter().find(|at| rewritten(path, &format!("/{at}")) == Some("")) {
        return Some(at);
    }
    let rest = rewritten(path, "/v1/v1").or_else(|| rewritten(path, "/v1")).or_else(|| path.strip_prefix("/api/v1"))?;
    if rest.is_empty() { Some("models") } else { rest.strip_prefix('/') }
}
/// The same for Google's format: what comes after `models`.
fn google(path: &str) -> Option<&str> {
    let rest = guard::rewritten(path, "/v1beta").or_else(|| path.strip_prefix("/api/v1beta"))?;
    rest.strip_prefix("/models").filter(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// How a client writes its chat requests.
enum Dialect {
    /// The way the chat handler takes them.
    Usual,
    Responses,
    Compact,
    Ollama,
    Gemini(gemini::Target),
}
enum Task {
    Chat(Dialect),
    Work(Kind),
    CountTokens,
    Models(Option<String>),
    ModelInfo,
    Voices,
    GeminiModels,
    Video(String),
    Preflight(Reply),
}
impl Task {
    /// What a request asks for. `None`: Node answers it.
    fn of(method: &Method, path: &str) -> Option<Task> {
        if let Some(rest) = google(path) {
            let target = rest.strip_prefix('/').filter(|r| !r.is_empty());
            return match (method, target) {
                (&Method::GET, None) if rest.is_empty() => Some(Task::GeminiModels),
                (&Method::POST, Some(r)) => gemini::Target::of(r).map(|to| Task::Chat(Dialect::Gemini(to))),
                (&Method::OPTIONS, None) if rest.is_empty() => Some(Task::Preflight(info::preflight("GET, OPTIONS", true))),
                (&Method::OPTIONS, Some(_)) => Some(Task::Preflight(info::preflight("GET, POST, OPTIONS", true))),
                _ => None,
            };
        }
        let at = endpoint(path)?;
        match *method {
            Method::OPTIONS => info::methods(at).map(Task::Preflight),
            Method::POST => match at {
                "chat/completions" | "messages" => Some(Task::Chat(Dialect::Usual)),
                "responses" => Some(Task::Chat(Dialect::Responses)),
                "responses/compact" => Some(Task::Chat(Dialect::Compact)),
                "api/chat" => Some(Task::Chat(Dialect::Ollama)),
                "messages/count_tokens" => Some(Task::CountTokens),
                _ => Kind::at(at).map(Task::Work),
            },
            Method::GET if at == "models" => Some(Task::Models(None)),
            Method::GET if at == "models/info" => Some(Task::ModelInfo),
            Method::GET if at == "audio/voices" => Some(Task::Voices),
            Method::GET => {
                let (parent, last) = at.split_once('/').filter(|(_, last)| !last.is_empty() && !last.contains('/'))?;
                let last = String::from_utf8(js::percent_decode(last)).ok()?;
                match parent {
                    "models" => Some(Task::Models(Some(last))),
                    "videos" if Kind::at(at).is_none() => Some(Task::Video(last)),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

pub async fn answer(State(server): State<Arc<Server>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, mut request: Request) -> Response {
    guard::identify(request.headers_mut(), peer.ip());
    let Some(app) = server.app() else { return server.node.forward(request).await };
    let path = request.uri().path();
    let Some(task) = Task::of(request.method(), path) else {
        if guard::is_for_models(path) {
            return match admit(&app, &request, true) {
                Err(refusal) => refusal.now(),
                Ok(_) => app.node.forward(request).await,
            };
        }
        if let Some(pages) = &server.pages
            && let Some(page) = pages.answer(&app, request.method(), request.uri(), request.headers()).await
        {
            return page;
        }
        return dashboard::answer(app, request).await;
    };
    let settings = match admit(&app, &request, false) {
        Ok(Some(settings)) => settings,
        Ok(None) => return app.node.forward(request).await,
        Err(refusal) => return refusal.now(),
    };
    match task {
        Task::Chat(dialect) => talk(app, settings, request, dialect).await,
        Task::Work(kind) => order(app, settings, request, kind).await,
        Task::CountTokens => count_tokens(app, request).await,
        Task::Models(kind) => match models::answer(&app, &guard::object(request.headers()), kind.as_deref()).await {
            Ok(reply) => reply.now(),
            Err(models::InNode) => app.node.forward(request).await,
        },
        Task::ModelInfo => {
            let client = client_of(&request.into_parts().0, 0);
            info::model(&client.query("id"), &client.query("kind")).now()
        }
        Task::Voices => {
            let query = request.uri().query().unwrap_or_default().to_owned();
            let of = |name: &str| url::form_urlencoded::parse(query.as_bytes()).find(|(k, _)| k == name).map_or(String::new(), |(_, v)| v.into_owned());
            match api::voices::public(&app, &of("provider"), &of("lang")).await {
                Some(reply) => reply.now(),
                None => app.node.forward(request).await,
            }
        }
        Task::GeminiModels => gemini::list().now(),
        Task::Video(id) => {
            let account = request.headers().get("x-connection-id").and_then(|v| v.to_str().ok()).unwrap_or_default();
            if !blocking(|| kinds::video::is_state_ours(&app, account)) {
                return app.node.forward(request).await;
            }
            let client = client_of(&request.into_parts().0, 0);
            crate::http::use_settings(&settings);
            run(client.gone.clone(), kinds::video::state(app, settings, client, id)).await
        }
        Task::Preflight(reply) => reply.now(),
    }
}

/// A request this program makes to itself, the way a client would.
pub fn from_here(app: Arc<App>, mut request: Request) -> Pin<Box<dyn Future<Output = Response> + Send>> {
    guard::identify(request.headers_mut(), std::net::Ipv4Addr::LOCALHOST.into());
    Box::pin(async move {
        match (Task::of(request.method(), request.uri().path()), admit(&app, &request, false).ok().flatten()) {
            (Some(Task::Chat(dialect)), Some(settings)) => talk(app, settings, request, dialect).await,
            (Some(Task::Work(kind)), Some(settings)) => order(app, settings, request, kind).await,
            _ => app.node.forward(request).await,
        }
    })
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

/// The settings; `None` when Node has to decide whether this client may come in,
/// and `Err` when it may not. `goes_on`: Node answers in any case.
fn admit(app: &App, request: &Request, goes_on: bool) -> Result<Option<Arc<Value>>, Reply> {
    let Ok(settings) = blocking(|| settings::get(&app.db)) else { return Ok(None) };
    match guard::models(app, &settings, request.headers(), request.uri(), goes_on) {
        Door::Open => Ok(Some(settings)),
        Door::Unknown => Ok(None),
        Door::Shut(refusal) => Err(refusal),
    }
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

async fn talk(app: Arc<App>, settings: Arc<Value>, request: Request, dialect: Dialect) -> Response {
    let (parts, body) = request.into_parts();
    let (bytes, sent) = match read_json(&parts, body).await {
        Ok(read) => read,
        Err((refusal, too_large)) => {
            // The other routes read the body before the chat handler, silently.
            if matches!(dialect, Dialect::Usual) {
                log::warn("CHAT", if too_large { "Body too large" } else { "Invalid JSON body" });
            }
            return refusal.now();
        }
    };
    crate::http::use_settings(&settings);
    let body = match &dialect {
        Dialect::Gemini(to) if gemini::is_speech(to, &sent) => {
            if sent.is_null() || !blocking(|| gemini::is_speech_ours(&app)) {
                return app.node.forward(Request::from_parts(parts, bytes.into())).await;
            }
            let client = client_of(&parts, bytes.len());
            return run(client.gone.clone(), gemini::speak(app, settings, client, to.clone(), sent)).await;
        }
        Dialect::Gemini(to) => gemini::question(&sent, to),
        _ => Some(sent),
    };
    let Some(mut body) = body.filter(|b| blocking(|| chat::is_served_here(&app, &settings, b))) else {
        return app.node.forward(Request::from_parts(parts, bytes.into())).await;
    };
    let mut size = bytes.len();
    drop(bytes);
    match dialect {
        Dialect::Responses if body.opt("stream").is_none() => body.set("stream", false),
        Dialect::Compact => body.set("_compact", true),
        _ => {}
    }
    if !matches!(dialect, Dialect::Usual | Dialect::Ollama) {
        size = js::to_utf8(&js::stringify(&body)).len();
    }
    let client = client_of(&parts, size);
    let gone = client.gone.clone();
    let model = body.g("model").clone();
    let answer = chat::handle(app, settings, client, body);
    let translated = async {
        match dialect {
            Dialect::Ollama => ollama::answer(answer.await, model),
            Dialect::Gemini(to) => gemini::answer(answer.await, to).await,
            _ => answer.await,
        }
    };
    run(gone, translated).await
}

/// Recordings and other bodies that are not JSON are read here up to this
/// size. Larger ones, and those of unknown size, go to Node.
const MAX_FILE: u64 = 100 * 1024 * 1024;

/// Whether a body without the usual limit can be read here.
fn is_small(request: &Request) -> bool {
    let size = request.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    size.is_some_and(|n| n <= MAX_FILE) && js::env("NINEROUTER_PROXY_CLIENT_MAX_BODY_SIZE").is_none()
}
async fn count_tokens(app: Arc<App>, request: Request) -> Response {
    if !is_small(&request) {
        return app.node.forward(request).await;
    }
    let (parts, body) = request.into_parts();
    let bytes = read(&parts, body, f64::INFINITY).await.ok().flatten().unwrap_or_default();
    match js::parse_bytes(&bytes) {
        // Node stumbles over this one.
        Ok(Value::Null) => app.node.forward(Request::from_parts(parts, bytes.into())).await,
        body => info::count_tokens(body.ok().as_ref()).now(),
    }
}

async fn order(app: Arc<App>, settings: Arc<Value>, request: Request, kind: Kind) -> Response {
    let takes_files = matches!(kind, Kind::Transcribe | Kind::Video);
    if takes_files && !is_small(&request) {
        return app.node.forward(request).await;
    }
    let (parts, body) = request.into_parts();
    let (bytes, body, file) = if takes_files {
        let Ok(Some(bytes)) = read(&parts, body, f64::INFINITY).await else {
            return Reply::error(400, "Invalid multipart form data", &vec![]).now();
        };
        let mime = parts.headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
        let read = if kind == Kind::Video {
            let json = if mime.contains("application/json") { js::parse_bytes(&bytes).ok() } else { None };
            Some((json.unwrap_or_default(), Some(forms::Upload { name: String::new(), mime: mime.to_owned(), bytes: bytes.clone() })))
        } else {
            forms::parse(mime, &bytes)
        };
        let Some((form, file)) = read else {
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
                return refusal.now();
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
    /// An answer that is complete.
    fn now(self) -> Response {
        self.into_response(CancellationToken::new())
    }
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
