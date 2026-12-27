//! What each of the two programs knows a part of: requests under way, circuit
//! breakers, tunnels. Node is asked for its part while it runs, and not started for it. Its
//! log is here already.

use super::{done, ok, refuse, Answer, Ask, Stop};
use crate::live::Live;
use crate::node::State;
use crate::reply::{Body as Content, Reply};
use crate::state::{blocking, App};
use crate::{auth, guard, log, upkeep};
use axum::body::{Body, BodyDataStream};
use axum::http::{Request, Response};
use futures_util::{stream, StreamExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::{error::RecvError, Receiver};
use tokio::sync::watch;
use tokio::time::{interval, timeout, Interval};
use vr_core::js::{self, J, JMut, Value};
use vr_core::{jsre, obj};
use vr_store::settings;

const PING: Duration = Duration::from_secs(25);
/// Node is on the same machine.
const PATIENCE: Duration = Duration::from_secs(5);

async fn look(app: &App, method: &str, path: &str) -> Option<Response<Body>> {
    let request = Request::builder().method(method).uri(path).header("x-9r-cli-token", auth::cli_token(&app.data_dir)?);
    timeout(PATIENCE, app.node.look(request.body(Body::empty()).ok()?)).await.ok()?
}
pub async fn read(app: &App, path: &str) -> Option<Value> {
    let answer = look(app, "GET", path).await?;
    let body = timeout(PATIENCE, axum::body::to_bytes(answer.into_body(), usize::MAX)).await.ok()?.ok()?;
    js::parse_bytes(&body).ok()
}

fn event(v: &Value) -> String {
    format!("data: {}\n\n", js::to_utf8(&js::stringify(v)))
}
fn events(cache: &str, all: impl futures_util::Stream<Item = String> + Send + 'static) -> Answer {
    let headers = [("content-type", "text/event-stream"), ("cache-control", cache), ("x-accel-buffering", "no")];
    let headers = headers.map(|(k, v)| (k.to_owned(), v.to_owned())).into();
    Ok(Reply { status: 200, headers, body: Content::Stream(Box::pin(all.map(|e| Ok(e.into())))) })
}

// ── usage ───────────────────────────────────────────────────────────────────

/// Adds the numbers of `more` to those of `to`, level by level.
fn add(to: &mut Value, more: &Value) {
    for (k, v) in more.as_object().into_iter().flatten() {
        match v.num() {
            Some(n) => to.set(k, js::n(to.g(k).num().unwrap_or(0.0) + n)),
            None => add(js::ensure_obj(to, k), v),
        }
    }
}
/// Puts the requests under way here into Node's view. The last requests are in the
/// database, whoever served them.
fn merge_usage(live: &Live, view: &mut Value) {
    let ours = live.active();
    let mut active = view.g("activeRequests").arr().to_vec();
    for r in ours.g("activeRequests").arr() {
        let same = |a: &&mut Value| ["model", "provider", "account"].iter().all(|k| a.g(k) == r.g(k));
        match active.iter_mut().find(same) {
            Some(a) => a.set("count", js::n(a.g("count").num().unwrap_or(0.0) + r.g("count").num().unwrap_or(0.0))),
            None => active.push(r.clone()),
        }
    }
    view.set("activeRequests", active);
    view.set("recentRequests", ours.g("recentRequests").clone());
    if ours.g("errorProvider").t() {
        view.set("errorProvider", ours.g("errorProvider").clone());
    }
    add(js::ensure_obj(view, "pending"), ours.g("pending"));
}

struct Usage {
    app: Arc<App>,
    ours: Receiver<()>,
    node: Option<BodyDataStream>,
    state: watch::Receiver<State>,
    unread: String,
    /// Node's last view.
    theirs: Value,
    ping: Interval,
}
impl Usage {
    async fn connect(&mut self) {
        self.state.mark_unchanged();
        self.node = look(&self.app, "GET", "/api/usage/stream").await.map(|a| a.into_body().into_data_stream());
        self.unread.clear();
    }
    /// Whether Node said something new.
    fn hear(&mut self, chunk: Option<Result<bytes::Bytes, axum::Error>>) -> bool {
        let Some(Ok(chunk)) = chunk else {
            (self.node, self.theirs) = (None, Value::Null);
            return true;
        };
        self.unread.push_str(&String::from_utf8_lossy(&chunk));
        let mut is_news = false;
        while let Some((event, rest)) = self.unread.split_once("\n\n") {
            if let Some(data) = event.strip_prefix("data: ") {
                self.theirs = js::parse_ok(data).unwrap_or_default();
                is_news = true;
            }
            self.unread = rest.to_owned();
        }
        is_news
    }
    async fn next(&mut self) -> Option<String> {
        loop {
            let node = async {
                match &mut self.node {
                    Some(node) => node.next().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                chunk = node => if self.hear(chunk) { return Some(self.view()) },
                news = self.ours.recv() => return (!matches!(news, Err(RecvError::Closed))).then(|| self.view()),
                Ok(()) = self.state.changed() => if self.node.is_none() { self.connect().await },
                _ = self.ping.tick() => return Some(": ping\n\n".into()),
            }
        }
    }
    fn view(&self) -> String {
        event(&blocking(|| {
            if !self.theirs.is_object() {
                return self.app.live.active();
            }
            let mut view = self.theirs.clone();
            merge_usage(&self.app.live, &mut view);
            view
        }))
    }
}
pub async fn usage(ask: &Ask<'_>) -> Answer {
    let app = ask.app.clone();
    let mut ping = interval(PING);
    ping.reset();
    let mut from = Usage { ours: app.live.subscribe(), state: app.node.watch(), app, node: None, unread: String::new(), theirs: Value::Null, ping };
    from.connect().await;
    if let Some(node) = &mut from.node
        && let Ok(chunk) = timeout(Duration::from_secs(1), node.next()).await
    {
        from.hear(chunk);
    }
    let first = from.view();
    let later = stream::unfold(from, |mut from| async move { from.next().await.map(|e| (e, from)) });
    events("private, no-store, no-transform", stream::iter([first]).chain(later))
}
pub async fn totals(ask: &Ask<'_>) -> Answer {
    let period = Some(ask.query("period")).filter(|p| !p.is_empty()).unwrap_or("7d");
    if !matches!(period, "today" | "24h" | "7d" | "30d" | "60d" | "all") {
        return refuse(400, "Invalid period");
    }
    let live = &ask.app.live;
    if let Some(mut view) = read(ask.app, &format!("/api/usage/stats?period={period}")).await {
        blocking(|| merge_usage(live, &mut view));
        return ok(&view);
    }
    match blocking(|| vr_store::usage::stats(&ask.app.db, period, &live.pending(), &live.error_provider())) {
        Ok(view) => ok(&view),
        Err(e) => {
            log::err(&format!("[API] Failed to get usage stats: {e}"));
            refuse(500, "Failed to fetch usage stats")
        }
    }
}

// ── circuit breakers ────────────────────────────────────────────────────────

pub async fn breakers(ask: &Ask<'_>) -> Answer {
    let mut all = read(ask.app, "/api/providers/circuit-breakers").await.unwrap_or_default().g("statuses").arr().to_vec();
    for s in ask.app.breakers.statuses() {
        match all.iter_mut().find(|a| a.g("name") == s.g("name")) {
            // One that is not closed says more.
            Some(a) if a.g("state") == "CLOSED" => *a = s,
            Some(_) => {}
            None => all.push(s),
        }
    }
    ok(&obj! { "statuses": all })
}
pub async fn reset_breaker(ask: &Ask<'_>) -> Answer {
    let is_open = || settings::get(&ask.app.db).is_ok_and(|s| s.g("requireLogin") == &Value::Bool(false));
    if !blocking(is_open) && guard::session(ask.app, &ask.headers).is_none() {
        return refuse(401, "Unauthorized");
    }
    // An odd name is taken apart twice there.
    if !jsre!(r"^[\w.:@~ -]+$").test(&ask.id) {
        return Err(Stop::Node);
    }
    ask.app.breakers.reset(&ask.id);
    let name = ask.id.replace(' ', "%20");
    let _ = look(ask.app, "POST", &format!("/api/providers/circuit-breakers/{name}/reset")).await;
    ok(&obj! { "success": true, "message": format!("Circuit breaker \"{}\" reset to CLOSED", ask.id) })
}

// ── tunnels ─────────────────────────────────────────────────────────────────

/// What there is to say while none is switched on.
pub async fn tunnels(ask: &Ask<'_>) -> Answer {
    if let Some(all) = read(ask.app, "/api/tunnel/status").await {
        return ok(&all);
    }
    let settings = blocking(|| settings::get(&ask.app.db))?;
    if ["tunnelEnabled", "tailscaleEnabled"].iter().any(|k| settings.g(k) == &Value::Bool(true)) {
        return Err(Stop::Node);
    }
    let set = |name: &str| js::env(name).filter(|v| !v.is_empty());
    let host = set("TUNNEL_HOSTNAME").map(|h| js::trim(&h).to_lowercase()).filter(|h| !h.is_empty() && (set("TUNNEL_TOKEN").is_some() || set("TUNNEL_CRED_FILE").is_some()));
    let known = std::fs::read(ask.app.data_dir.join("tunnel/state.json")).ok().and_then(|t| js::parse_bytes(&t).ok()).unwrap_or_default();
    let of = |from: &Value, name: &str| Some(from.g(name)).filter(|v| v.t()).cloned().unwrap_or("".into());
    let id = of(&known, "shortId");
    let public = match &host {
        Some(host) => format!("https://{host}"),
        None if id.t() => format!("https://r{}.abc-tunnel.us", js::to_string(&id)),
        None => String::new(),
    };
    ok(&obj! {
        "tunnel": obj! { "enabled": false, "settingsEnabled": false, "tunnelUrl": of(&known, "tunnelUrl"), "shortId": id, "publicUrl": public, "running": false, "named": host.is_some() },
        "tailscale": obj! { "enabled": false, "settingsEnabled": false, "tunnelUrl": of(&settings, "tailscaleUrl"), "running": false, "loggedIn": false },
        "download": obj! { "downloading": false, "progress": 0 },
    })
}

// ── the list of models.dev ──────────────────────────────────────────────────

pub async fn catalog(ask: &Ask<'_>) -> Answer {
    ok(&blocking(|| upkeep::sync_state(ask.app)))
}
pub async fn fetch_catalog(ask: &Ask<'_>) -> Answer {
    match upkeep::sync_now(ask.app).await {
        Ok(result) => ok(&obj! { "success": true, "result": result }),
        Err(why) => refuse(503, &why),
    }
}

// ── the log ─────────────────────────────────────────────────────────────────

pub async fn log_lines(_: &Ask<'_>) -> Answer {
    blocking(|| {
        let (pm2, docker) = (Pm2::read(250), docker(250));
        let mut about = obj! { "available": pm2.is_there };
        if pm2.is_there {
            about.set("errorLogFile", pm2.files.0);
            about.set("outLogFile", pm2.files.1);
        }
        about.set("errorCount", pm2.errors);
        ok(&obj! {
            "success": true,
            "logs": log::lines(),
            "pm2Logs": pm2.lines,
            "pm2Info": about,
            "dockerLogs": docker.1.clone(),
            "dockerInfo": obj! { "isDocker": docker.0, "available": !docker.1.is_empty() },
        })
    })
}
pub async fn forget_log(_: &Ask<'_>) -> Answer {
    log::clear();
    done()
}
pub async fn log(_: &Ask<'_>) -> Answer {
    let (lines, news) = log::follow();
    let first = (!lines.is_empty()).then(|| event(&obj! { "type": "init", "logs": lines }));
    let mut ping = interval(PING);
    ping.reset();
    let later = stream::unfold((news, ping), |(mut news, mut ping)| async move {
        let text = loop {
            tokio::select! {
                e = news.recv() => match e {
                    Ok(log::Event::Lines(lines)) => break event(&obj! { "type": "lines", "lines": lines.to_vec() }),
                    Ok(log::Event::Clear) => break event(&obj! { "type": "clear" }),
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return None,
                },
                _ = ping.tick() => break ": ping\n\n".to_owned(),
            }
        };
        Some((text, (news, ping)))
    });
    events("no-cache, no-transform", stream::iter(first).chain(later))
}

/// `readTailLines(filePath, maxBytes, maxLines)`
fn last_lines(file: &Path, bytes: u64, lines: usize) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let read = || -> std::io::Result<String> {
        let mut file = std::fs::File::open(file)?;
        let size = file.metadata()?.len();
        file.seek(SeekFrom::Start(size.saturating_sub(bytes)))?;
        let mut text = vec![];
        file.take(bytes).read_to_end(&mut text)?;
        Ok(jsre!(r"\x1b\[[0-9;]*m", "g").replace_all(&String::from_utf8_lossy(&text), "").into_owned())
    };
    match read() {
        Ok(text) => {
            let all: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).filter(|l| !l.is_empty()).collect();
            all[all.len().saturating_sub(lines)..].iter().map(|l| (*l).to_owned()).collect()
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(e) => vec![format!("[PM2 Reader Error] {e}")],
    }
}
/// Names in a folder, in the order Node gives them.
fn names(dir: &Path) -> Vec<String> {
    let all = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut all: Vec<String> = all.filter_map(|f| f.file_name().into_string().ok()).collect();
    all.sort();
    all
}
/// `getPm2Logs(maxLinesPerFile)`
#[derive(Default)]
struct Pm2 {
    is_there: bool,
    files: (Option<String>, Option<String>),
    errors: usize,
    lines: Vec<String>,
}
impl Pm2 {
    fn read(most: usize) -> Pm2 {
        let home = js::env("PM2_HOME").filter(|h| !h.is_empty()).map(PathBuf::from).or_else(|| Some(std::env::home_dir()?.join(".pm2")));
        let Some(dir) = home.map(|h| h.join("logs")).filter(|d| d.exists()) else { return Pm2::default() };
        let all = names(&dir);
        let find = |kind: &str| Some(dir.join(all.iter().find(|f| f.contains("router") && f.contains(kind))?));
        let (errors, out) = (find("error"), find("out"));
        let lines = |file: &Option<PathBuf>, mark: &str, usual: &str| -> Vec<String> {
            let all = file.as_ref().map_or(vec![], |f| last_lines(f, 512 * 1024, most)).into_iter();
            all.map(|l| if l.contains("[PM2]") || l.contains(usual) { l } else { format!("[{mark}] {l}") }).collect()
        };
        let mut all = lines(&errors, "PM2-ERROR", "[ERROR]");
        let count = all.len();
        all.extend(lines(&out, "PM2-OUT", "[INFO]"));
        let name = |file: Option<PathBuf>| file.map(|f| f.display().to_string());
        Pm2 { is_there: true, files: (name(errors), name(out)), errors: count, lines: all }
    }
}
/// `getDockerLogs(maxLines)`
fn docker(most: usize) -> (bool, Vec<String>) {
    let is_docker = Path::new("/.dockerenv").exists() || js::env("DATA_DIR").as_deref() == Some("/app/data");
    let dir = Path::new("/app/data/logs");
    let mut all = vec![];
    for name in names(dir).iter().filter(|f| f.ends_with(".log")) {
        let mark = name.replacen(".log", "", 1);
        all.extend(last_lines(&dir.join(name), 256 * 1024, most / 2).into_iter().map(|l| format!("[DOCKER:{mark}] {l}")));
    }
    let from = all.len().saturating_sub(most);
    (is_docker, all.split_off(from))
}
