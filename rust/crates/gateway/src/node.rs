//! The Node server behind this one. It serves the dashboard and everything that
//! is not ported, on a loopback port of its own.

use crate::log;
use crate::reply::{self, Reply};
use crate::state::Client;
use axum::body::Body;
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use axum::http::request::Parts;
use axum::http::{Method, Request, Response, Uri, Version};
use futures_util::TryStreamExt;
use hyper_util::client::legacy::{connect::HttpConnector, Client as Web};
use hyper_util::rt::TokioExecutor;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::sync::{watch, Notify};
use tokio_util::sync::CancellationToken;
use vr_core::js::{self, J, JMut, Value};

/// How long requests wait for Node to start.
const START: Duration = Duration::from_secs(120);
/// How long Node may take to end.
const END: Duration = Duration::from_secs(8);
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
    /// Port Node answers on, or 0 while it does not.
    port: watch::Sender<u16>,
}
impl Default for Node {
    fn default() -> Self {
        let mut connector = HttpConnector::new();
        connector.set_nodelay(true);
        connector.set_connect_timeout(Some(Duration::from_secs(5)));
        // Node closes idle connections after five seconds.
        let web = Web::builder(TokioExecutor::new()).pool_idle_timeout(Duration::from_secs(3)).build(connector);
        let token = js::uuid() + &js::uuid();
        Node(Arc::new(Inner { web, token, port: watch::Sender::new(0) }))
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
        })
    }
    fn spawn(&self, port: u16, token: &str) -> std::io::Result<Child> {
        let port = port.to_string();
        Command::new(&self.program)
            .args(&self.args)
            .arg(&self.script)
            .args(["--port", &port, "--hostname", "127.0.0.1"])
            .envs([("PORT", port.as_str()), ("HOSTNAME", "127.0.0.1"), ("VANSROUTER_FRONT_TOKEN", token), ("VANSROUTER_SHARED_DB", "1")])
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

impl Node {
    /// Keeps Node running until it ends on purpose or `quit` is cancelled.
    /// Returns the exit code for this program.
    pub async fn run(&self, launch: Launch, quit: CancellationToken) -> i32 {
        let mut pause = Duration::from_secs(1);
        loop {
            let started = free_port().and_then(|port| Ok((port, launch.spawn(port, &self.0.token)?)));
            let begun = Instant::now();
            let (port, mut child) = match started {
                Ok(c) => c,
                Err(e) => {
                    log::err(&format!("[Gateway] cannot start {} {}: {e}", launch.program, launch.script.display()));
                    return 1;
                }
            };
            let told = Arc::new(Notify::new());
            relay(child.stdout.take(), self.listener(told.clone()));
            relay(child.stderr.take(), log::err);
            // Node ends by itself when this pipe closes.
            let pipe = child.stdin.take();
            let listening = async {
                while TcpStream::connect(("127.0.0.1", port)).await.is_err() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                // An older custom-server.js tells nothing.
                let _ = tokio::time::timeout(Duration::from_secs(2), told.notified()).await;
                self.0.port.send_replace(port);
                std::future::pending::<()>().await;
            };
            let status = tokio::select! {
                status = child.wait() => status,
                () = quit.cancelled() => {
                    drop(pipe);
                    let _ = tokio::time::timeout(END, child.wait()).await;
                    return 0;
                }
                () = listening => unreachable!(),
            };
            let was_up = self.0.port.send_replace(0) != 0;
            let code = status.ok().and_then(|s| s.code());
            if code == Some(0) || !was_up {
                return code.unwrap_or(1);
            }
            if begun.elapsed() > Duration::from_secs(300) {
                pause = Duration::from_secs(1);
            }
            log::err(&format!("[Gateway] Node ended unexpectedly (code {}); starting it again", code.map_or("none".into(), |c| c.to_string())));
            tokio::select! {
                () = quit.cancelled() => return 0,
                () = tokio::time::sleep(pause) => {}
            }
            pause = (pause * 2).min(Duration::from_secs(30));
        }
    }

    /// Before its port opens, Node tells what it found in `.env` files.
    fn listener(&self, told: Arc<Notify>) -> impl Fn(&str) + Send + 'static {
        let mark = format!("{} ", self.0.token);
        move |line| match line.strip_prefix(&mark) {
            Some(found) => {
                let found = js::parse(found).unwrap_or(Value::Null);
                let found = found.as_object().into_iter().flatten();
                js::set_env_files(found.filter_map(|(k, v)| Some((k.to_string(), v.as_str()?.to_owned()))).collect());
                told.notify_one();
            }
            None => log::out(line),
        }
    }
    pub fn is_up(&self) -> bool {
        *self.0.port.borrow() != 0
    }
    async fn port(&self) -> Option<u16> {
        let mut port = self.0.port.subscribe();
        let up = tokio::time::timeout(START, port.wait_for(|p| *p != 0)).await;
        up.ok()?.ok().map(|p| *p)
    }

    /// Passes a request on, body and answer as they come.
    pub async fn forward(&self, request: Request<Body>) -> Response<Body> {
        let (mut parts, body) = request.into_parts();
        strip(&mut parts.headers);
        parts.headers.insert(FRONT_TOKEN, HeaderValue::from_str(&self.0.token).expect("a token of plain characters"));
        parts.version = Version::HTTP_11;
        let retry = matches!(parts.method, Method::GET | Method::HEAD).then(|| parts.clone());
        let mut answer = self.pass(parts, body).await;
        let ended = matches!(answer, Err((502, _)));
        if ended && let Some(parts) = retry {
            // Node may have ended a moment ago. By now this is known.
            tokio::time::sleep(Duration::from_millis(200)).await;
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
        let Some(port) = self.port().await else {
            return Err((503, "VansRouter is still starting, try again in a moment".into()));
        };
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
