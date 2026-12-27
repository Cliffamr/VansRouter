//! The Node server behind this one. It answers what is not ported, on a loopback
//! port of its own, and only runs while there is something for it to do.

use crate::log;
use crate::reply::{self, Reply};
use crate::state::Client;
use axum::body::{Body, Bytes};
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use axum::http::request::Parts;
use axum::http::{Method, Request, Response, Uri, Version};
use futures_util::TryStreamExt;
use http_body::{Frame, SizeHint};
use hyper_util::client::legacy::{connect::HttpConnector, Client as Web};
use hyper_util::rt::TokioExecutor;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::sync::{watch, Notify};
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;
use vr_core::js::{self, J, JMut, Value};

/// How long requests wait for Node to start.
const START: Duration = Duration::from_secs(120);
/// How long Node may take to end.
const END: Duration = Duration::from_secs(8);
/// How long Node goes on without a request, in minutes.
const IDLE_MINUTES: f64 = 15.0;
const FRONT_TOKEN: HeaderName = HeaderName::from_static("x-9r-front-token");

/// Headers about one connection only.
const HOP: [HeaderName; 9] = [
    header::CONNECTION,
    header::TRANSFER_ENCODING,
    header::TE,
    header::TRAILER,
    header::UPGRADE,
    header::EXPECT,
    HeaderName::from_static("keep-alive"),
    HeaderName::from_static("proxy-connection"),
    HeaderName::from_static("http2-settings"),
];

#[derive(Clone)]
pub struct Node(Arc<Inner>);
struct Inner {
    web: Web<HttpConnector, Body>,
    /// Proves to Node that a request comes from here.
    token: String,
    state: watch::Sender<State>,
    work: Mutex<Work>,
    /// There is a request for it.
    wanted: Notify,
}
#[derive(Clone, Copy, PartialEq)]
pub enum State {
    Down,
    /// The port it answers on.
    Up(u16),
    /// It ended before it answered anything.
    Broken,
}
/// Requests Node is busy with, and when the last one ended.
struct Work {
    open: usize,
    last: Instant,
}
/// One of these requests, until its answer is complete.
struct Busy(Node);
impl Busy {
    fn new(node: &Node) -> Self {
        node.work().open += 1;
        node.0.wanted.notify_one();
        Busy(node.clone())
    }
}
impl Drop for Busy {
    fn drop(&mut self) {
        let mut work = self.0.work();
        *work = Work { open: work.open - 1, last: Instant::now() };
    }
}
struct Watched {
    body: Body,
    _busy: Busy,
}
impl http_body::Body for Watched {
    type Data = Bytes;
    type Error = axum::Error;
    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        Pin::new(&mut self.body).poll_frame(cx)
    }
    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}
impl Default for Node {
    fn default() -> Self {
        let mut connector = HttpConnector::new();
        connector.set_nodelay(true);
        connector.set_connect_timeout(Some(Duration::from_secs(5)));
        // Node closes idle connections after five seconds.
        let web = Web::builder(TokioExecutor::new()).pool_idle_timeout(Duration::from_secs(3)).build(connector);
        let token = js::uuid() + &js::uuid();
        let work = Mutex::new(Work { open: 0, last: Instant::now() });
        Node(Arc::new(Inner { web, token, state: watch::Sender::new(State::Down), work, wanted: Notify::new() }))
    }
}

/// What runs Node.
pub struct Launch {
    pub program: String,
    /// Options for the program itself.
    pub args: Vec<String>,
    pub script: PathBuf,
    /// The data folder this program uses, if one was asked for. Node has rules
    /// of its own for odd ones and must not end up with another.
    pub data_dir: Option<PathBuf>,
    /// How long it goes on when nobody asks it for anything. `None`: it always runs.
    pub idle: Option<Duration>,
}
impl Launch {
    /// `custom-server.js` of a build, a container or a source checkout.
    pub fn find() -> Option<Launch> {
        let script = js::env("VANSROUTER_NODE_SERVER").map(PathBuf::from).or_else(|| {
            let mut roots: Vec<PathBuf> = std::env::current_dir().into_iter().collect();
            if let Ok(exe) = std::env::current_exe() {
                roots.extend(exe.ancestors().skip(1).take(5).map(PathBuf::from));
            }
            let places = roots.iter().flat_map(|r| [r.join("custom-server.js"), r.join(".next/standalone/custom-server.js")]);
            places.into_iter().find(|p| p.is_file())
        })?;
        let args = js::env("VANSROUTER_NODE_ARGS").and_then(|a| js::parse(&a).ok()).unwrap_or(Value::Null);
        Some(Launch {
            program: js::env("VANSROUTER_NODE").unwrap_or_else(|| "node".into()),
            args: args.arr().iter().filter_map(|a| Some(a.as_str()?.to_owned())).collect(),
            script,
            data_dir: None,
            idle: None,
        })
    }
    /// `VANSROUTER_NODE_IDLE`: minutes, `0` for a Node that always runs.
    pub fn idle_time() -> Option<Duration> {
        let set = js::env("VANSROUTER_NODE_IDLE").and_then(|v| v.trim().parse::<f64>().ok());
        Duration::try_from_secs_f64(set.unwrap_or(IDLE_MINUTES) * 60.0).ok().filter(|d| !d.is_zero())
    }
    /// `alone`: this program cannot use the database, so Node does all of the work.
    fn spawn(&self, port: u16, token: &str, alone: bool) -> std::io::Result<Child> {
        let port = port.to_string();
        command(&self.program)
            .args(&self.args)
            .arg(&self.script)
            .args(["--port", &port, "--hostname", "127.0.0.1"])
            .envs([("PORT", port.as_str()), ("HOSTNAME", "127.0.0.1"), ("VANSROUTER_FRONT_TOKEN", token), ("VANSROUTER_SHARED_DB", "1")])
            // Else it is done here (`upkeep.rs`).
            .envs((!alone).then_some(("MODEL_CATALOG_SYNC", "off")))
            .envs(self.data_dir.iter().flat_map(|d| [("DATA_DIR", d.as_os_str()), ("DATA_DIR_ALLOW_TEMP", OsStr::new("1"))]))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
    }
}
fn free_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}
/// Node's lines join ours, on the terminal and on the console page.
fn relay(from: Option<impl AsyncRead + Unpin + Send + 'static>, write: impl Fn(&str) + Send + 'static) {
    let Some(from) = from else { return };
    tokio::spawn(async move {
        let (mut from, mut line) = (BufReader::new(from), Vec::new());
        while from.read_until(b'\n', &mut line).await.is_ok_and(|n| n > 0) {
            write(String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']));
            line.clear();
        }
    });
}

/// What the `.env` files say, from `custom-server.js` that read them.
pub const ENV_FILES: &str = "VANSROUTER_ENV_FILES";
/// Another program, which is not told about them that way.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command.env_remove(ENV_FILES);
    command
}
/// Only the first list counts.
pub fn take_env_files(found: &Value) {
    let found = found.as_object().into_iter().flatten();
    js::set_env_files(found.filter_map(|(k, v)| Some((k.to_string(), v.as_str()?.to_owned()))).collect());
}

/// How one run of Node came to its end.
enum End {
    /// By itself, with this code.
    Ended(Option<i32>),
    /// Nobody needed it any more.
    Idle,
    /// This program ends.
    Quit,
}

impl Node {
    /// Runs Node whenever it is needed, until it ends on purpose or `quit` is
    /// cancelled. `must_run`: there is work in it that no request shows. `can_wait`:
    /// something works without it. Returns the exit code for this program.
    pub async fn run(&self, launch: Launch, quit: CancellationToken, must_run: impl Fn() -> bool, can_wait: impl Fn() -> bool) -> i32 {
        let mut pause = Duration::from_secs(1);
        let must_run = || launch.idle.is_none() || must_run();
        loop {
            // Looked at now and then: a setting may have changed.
            while self.work().open == 0 && !must_run() {
                tokio::select! {
                    () = self.0.wanted.notified() => {}
                    () = sleep(Duration::from_secs(5)) => {}
                    () = quit.cancelled() => return 0,
                }
            }
            let begun = Instant::now();
            let end = self.run_once(&launch, &quit, &must_run, !can_wait()).await;
            let was_up = self.is_up();
            let (code, what) = match end {
                Ok(End::Quit | End::Ended(Some(0))) => return 0,
                Ok(End::Idle) => {
                    log::out("[Gateway] Node is not needed any more; it starts again when it is");
                    continue;
                }
                Ok(End::Ended(code)) => (code, format!("Node ended unexpectedly (code {})", code.map_or("none".into(), |c| c.to_string()))),
                Err(e) => (None, format!("cannot start {} {}: {e}", launch.program, launch.script.display())),
            };
            if !was_up && !can_wait() {
                log::err(&format!("[Gateway] {what}"));
                return code.unwrap_or(1);
            }
            self.0.state.send_replace(if was_up { State::Down } else { State::Broken });
            if begun.elapsed() > Duration::from_secs(300) {
                pause = Duration::from_secs(1);
            }
            log::err(&format!("[Gateway] {what}; it is tried again when it is needed"));
            tokio::select! {
                () = quit.cancelled() => return 0,
                () = sleep(pause) => {}
            }
            self.0.state.send_replace(State::Down);
            pause = (pause * 2).min(Duration::from_secs(30));
        }
    }
    async fn run_once(&self, launch: &Launch, quit: &CancellationToken, must_run: &impl Fn() -> bool, alone: bool) -> std::io::Result<End> {
        let port = free_port()?;
        let mut child = launch.spawn(port, &self.0.token, alone)?;
        let told = Arc::new(Notify::new());
        relay(child.stdout.take(), self.listener(told.clone()));
        relay(child.stderr.take(), log::err);
        // Node ends by itself when this pipe closes.
        let pipe = child.stdin.take();
        let working = async {
            while TcpStream::connect(("127.0.0.1", port)).await.is_err() {
                sleep(Duration::from_millis(50)).await;
            }
            // An older custom-server.js tells nothing.
            let _ = tokio::time::timeout(Duration::from_secs(2), told.notified()).await;
            // It applies the outbound proxy, which nothing may go past.
            let first = Request::get(format!("http://127.0.0.1:{port}/api/init")).header(FRONT_TOKEN, &self.0.token).body(Body::empty());
            let _ = tokio::time::timeout(Duration::from_secs(20), self.0.web.request(first.expect("a plain request"))).await;
            self.work().last = Instant::now();
            self.0.state.send_replace(State::Up(port));
            let Some(idle) = launch.idle else { return std::future::pending().await };
            while must_run() || !self.let_go(idle) {
                sleep((idle / 4).min(Duration::from_secs(30))).await;
            }
        };
        let end = tokio::select! {
            status = child.wait() => return Ok(End::Ended(status.ok().and_then(|s| s.code()))),
            () = quit.cancelled() => End::Quit,
            () = working => End::Idle,
        };
        drop(pipe);
        let _ = tokio::time::timeout(END, child.wait()).await;
        Ok(end)
    }
    /// Whether nobody has needed Node for this long. No request finds it from then on.
    fn let_go(&self, idle: Duration) -> bool {
        let work = self.work();
        let is_idle = work.open == 0 && work.last.elapsed() >= idle;
        if is_idle {
            self.0.state.send_replace(State::Down);
        }
        is_idle
    }
    fn work(&self) -> MutexGuard<'_, Work> {
        self.0.work.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Before its port opens, Node tells what it found in `.env` files.
    fn listener(&self, told: Arc<Notify>) -> impl Fn(&str) + Send + 'static {
        let mark = format!("{} ", self.0.token);
        move |line| match line.strip_prefix(&mark) {
            Some(found) => {
                take_env_files(&js::parse(found).unwrap_or(Value::Null));
                told.notify_one();
            }
            None => log::out(line),
        }
    }
    pub fn is_up(&self) -> bool {
        matches!(*self.0.state.borrow(), State::Up(_))
    }
    /// Tells when it starts and ends.
    pub fn watch(&self) -> watch::Receiver<State> {
        self.0.state.subscribe()
    }
    async fn port(&self) -> Result<u16, &'static str> {
        let mut state = self.0.state.subscribe();
        let known = tokio::time::timeout(START, state.wait_for(|s| *s != State::Down)).await;
        match known.map(|s| s.map(|s| *s)) {
            Ok(Ok(State::Up(port))) => Ok(port),
            Ok(_) => Err("The part of VansRouter that runs on Node could not be started; its log says why"),
            Err(_) => Err("VansRouter is still starting, try again in a moment"),
        }
    }

    /// Passes a request on, body and answer as they come. Starts Node when it is
    /// not running.
    pub async fn forward(&self, request: Request<Body>) -> Response<Body> {
        log::debug("NODE", || format!("{} {}", request.method(), request.uri().path()));
        let busy = Busy::new(self);
        self.send(request).await.map(|body| Body::new(Watched { body, _busy: busy }))
    }
    /// The same for what only looks at a Node that is running, and does not keep it so.
    pub async fn look(&self, request: Request<Body>) -> Option<Response<Body>> {
        if !self.is_up() { None } else { Some(self.send(request).await).filter(|a| a.status().is_success()) }
    }
    async fn send(&self, request: Request<Body>) -> Response<Body> {
        let (mut parts, body) = request.into_parts();
        strip(&mut parts.headers);
        parts.headers.insert(FRONT_TOKEN, HeaderValue::from_str(&self.0.token).expect("a token of plain characters"));
        parts.version = Version::HTTP_11;
        let retry = matches!(parts.method, Method::GET | Method::HEAD).then(|| parts.clone());
        let mut answer = self.pass(parts, body).await;
        let ended = matches!(answer, Err((502, _)));
        if ended && let Some(parts) = retry {
            // Node may have ended a moment ago. By now this is known.
            sleep(Duration::from_millis(200)).await;
            answer = self.pass(parts, Body::empty()).await;
        }
        answer.unwrap_or_else(|(status, text)| {
            if status == 502 {
                log::err(&format!("[Gateway] Node did not answer: {text}"));
            }
            let text = if status == 502 { "The VansRouter server did not answer" } else { &text };
            reply::Reply::error(status, text, &vec![]).into_response(CancellationToken::new())
        })
    }
    async fn pass(&self, mut parts: Parts, body: Body) -> Result<Response<Body>, (u16, String)> {
        let port = self.port().await.map_err(|why| (503, why.to_owned()))?;
        let target = parts.uri.path_and_query().map_or("/", |p| p.as_str());
        parts.uri = Uri::try_from(format!("http://127.0.0.1:{port}{target}")).map_err(|_| (400, "Invalid request target".into()))?;
        match self.0.web.request(Request::from_parts(parts, body)).await {
            Ok(response) => {
                let (mut parts, body) = response.into_parts();
                strip(&mut parts.headers);
                Ok(Response::from_parts(parts, Body::new(body)))
            }
            Err(e) => {
                let cause = std::error::Error::source(&e).map_or(String::new(), |s| format!(": {s}"));
                Err((502, format!("{e}{cause}")))
            }
        }
    }

    /// Tells a Node that is running what changed in the database, for it keeps some
    /// of that in memory. `token`: the one of this gateway's own tools.
    pub async fn tell(&self, news: &Value, token: Option<String>) {
        if !self.is_up() || token.is_none() {
            return;
        }
        let answer = tokio::time::timeout(Duration::from_secs(5), self.ask("POST", "/api/gateway/changed", news, token)).await;
        if !answer.is_ok_and(|a| a.is_some_and(|(status, _)| status < 300)) {
            log::err("[Gateway] Node did not take over a change; it will after its next start");
        }
    }
    /// One of the dashboard's calls to Node, made by this program itself: status
    /// and JSON of the answer.
    pub async fn ask(&self, method: &str, path: &str, body: &Value, token: Option<String>) -> Option<(u16, Value)> {
        let mut request = Request::builder().method(method).uri(path).header("x-9r-cli-token", token?);
        let mut sent = String::new();
        if method != "GET" {
            request = request.header("content-type", "application/json");
            sent = js::to_utf8(&js::stringify(body)).into_owned();
        }
        let answer = self.forward(request.body(Body::from(sent)).ok()?).await;
        let status = answer.status().as_u16();
        let said = axum::body::to_bytes(answer.into_body(), usize::MAX).await.ok()?;
        Some((status, js::parse_bytes(&said).unwrap_or_default()))
    }

    /// Asks one model of a combo that this program does not serve itself.
    pub async fn chat(&self, client: &Client, body: &Value, model: &str, cancel: &CancellationToken) -> Reply {
        let mut body = body.clone();
        body.set("model", model);
        let mut request = Request::post(&client.target).body(Body::from(js::to_utf8(&js::stringify(&body)).into_owned())).unwrap_or_default();
        for (k, v) in client.headers.as_object().into_iter().flatten() {
            if k != "content-length"
                && let (Ok(k), Ok(v)) = (HeaderName::try_from(k), header_value(js::J::s(v)))
            {
                request.headers_mut().insert(k, v);
            }
        }
        let response = tokio::select! {
            r = self.forward(request) => r,
            () = cancel.cancelled() => return Reply::empty(499),
        };
        let headers = response.headers().iter().map(|(k, v)| (k.as_str().to_owned(), text(v))).collect();
        let status = response.status().as_u16();
        let body = response.into_body().into_data_stream().map_err(|e| crate::http::Failed::new(e.to_string()));
        Reply { status, headers, body: reply::Body::Stream(Box::pin(body)) }
    }
}

fn strip(headers: &mut HeaderMap) {
    HOP.iter().for_each(|h| drop(headers.remove(h)));
}
/// Header text the way Node reads it, one character per byte.
pub fn text(v: &HeaderValue) -> String {
    v.as_bytes().iter().map(|b| *b as char).collect()
}
/// The reverse of [`text`].
pub fn header_value(v: &str) -> Result<HeaderValue, header::InvalidHeaderValue> {
    let bytes: Vec<u8> = v.chars().map(|c| u8::try_from(c as u32).unwrap_or(b'?')).collect();
    HeaderValue::from_bytes(&bytes)
}
