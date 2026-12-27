//! Headroom, a program next to the gateway that shortens what is sent: whether
//! it is there, starting and stopping it, its extras, and its own pages.

use super::{ok, refuse, Answer, Ask, Stop};
use crate::guard;
use crate::http::{Call, Failed, Headers, Redirects, Route};
use crate::kinds::wire;
use crate::reply::{Body, Reply};
use crate::state::App;
use axum::extract::Request;
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::{Child, Command};
use vr_core::js::{self, J, JMut, Value};
use vr_core::{jsre, obj};

// ── what is on this machine ─────────────────────────────────────────────────

/// What can be added to it, and by which packages it shows.
const EXTRAS: [(&str, &[&str]); 2] = [("code", &["tree-sitter", "tree-sitter-language-pack"]), ("ml", &["torch", "huggingface-hub"])];
const PYTHONS: [&str; 6] = ["python3.13", "python3.12", "python3.11", "python3.10", "python3", "python"];
/// How long `pip` may take to look something up.
const PATIENCE: Duration = Duration::from_secs(8);

fn env(name: &str) -> String {
    js::env(name).unwrap_or_default()
}
/// Where programs are that a service does not have in its `PATH`.
fn usual_places() -> Vec<String> {
    if cfg!(windows) {
        let own = |v: u32| format!("{}\\Programs\\Python\\Python{v}\\Scripts", env("LOCALAPPDATA"));
        return [313, 312, 311, 310].map(own).into_iter().chain([format!("{}\\Python\\Python313\\Scripts", env("APPDATA"))]).collect();
    }
    let framework = |v: &str| format!("/Library/Frameworks/Python.framework/Versions/{v}/bin");
    let mut all: Vec<String> = vec!["/usr/local/bin".into(), "/opt/homebrew/bin".into()];
    all.extend(["3.13", "3.12", "3.11", "3.10"].map(framework));
    all.extend([format!("{}/.local/bin", env("HOME")), "/usr/bin".into(), "/bin".into()]);
    all
}
fn search_path() -> String {
    let own = env("PATH");
    let all = usual_places().into_iter().chain([own]).filter(|p| !p.is_empty());
    all.collect::<Vec<_>>().join(if cfg!(windows) { ";" } else { ":" })
}
/// What a program says; `None` when it is missing, fails or takes too long.
async fn said_by(program: &str, args: &[&str], patience: Option<Duration>) -> Option<String> {
    let mut command = quiet(program, args);
    command.env("PATH", search_path()).stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    let done = match patience {
        Some(limit) => tokio::time::timeout(limit, command.output()).await.ok()?,
        None => command.output().await,
    };
    let done = done.ok()?;
    done.status.success().then(|| js::trim(&String::from_utf8_lossy(&done.stdout)).to_owned())
}
/// A program that opens no window.
fn quiet(program: impl AsRef<std::ffi::OsStr>, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command.args(args).envs(js::env_files());
    command
}
/// `findHeadroomBinary()`
fn program() -> Option<String> {
    let names: Vec<String> = if cfg!(windows) {
        let kinds = js::env("PATHEXT").unwrap_or(".COM;.EXE;.BAT;.CMD".into());
        kinds.split(';').map(|kind| format!("headroom{}", kind.to_lowercase())).collect()
    } else {
        vec!["headroom".into()]
    };
    let places = search_path();
    let found = std::env::split_paths(&places).flat_map(|at| names.iter().map(move |name| at.join(name))).find(|file| super::tools::is_program(file));
    found.map(|file| file.to_string_lossy().into_owned())
}
/// `findPython310()`: one that has Headroom, or else the first that is new enough.
async fn python() -> Option<String> {
    let mut all: Vec<PathBuf> = vec![];
    if let Some(at) = program().as_deref().and_then(|p| Path::new(p).parent()) {
        let names: &[&str] = if cfg!(windows) { &["python.exe", "python3.exe"] } else { &["python3", "python3.13", "python"] };
        all.extend(names.iter().map(|name| at.join(name)));
    }
    for at in usual_places().iter().filter(|p| !p.is_empty()) {
        all.extend(PYTHONS.map(|name| Path::new(at).join(if cfg!(windows) { format!("{name}.exe") } else { name.into() })));
    }
    all.retain(|file| file.is_file());
    all.extend(PYTHONS.map(PathBuf::from));
    let mut usable = None;
    for candidate in all {
        let candidate = candidate.to_string_lossy().into_owned();
        let Some(version) = said_by(&candidate, &["--version"], None).await else { continue };
        let Some(found) = jsre!(r"(\d+)\.(\d+)").exec(&version) else { continue };
        let part = |i| found.get(&version, i).parse::<u64>().unwrap_or(u64::MAX);
        if (part(1), part(2)) < (3, 10) {
            continue;
        }
        if said_by(&candidate, &["-m", "pip", "show", "headroom-ai"], Some(PATIENCE)).await.is_some() {
            return Some(candidate);
        }
        usable = usable.or(Some(candidate));
    }
    usable
}
/// `getInstalledHeadroomExtras(python)`
async fn extras(python: Option<&str>) -> Value {
    let list = ["-m", "pip", "list", "--format=json", "--disable-pip-version-check"];
    let said = match python {
        Some(python) => said_by(python, &list, Some(PATIENCE)).await,
        None => None,
    };
    let packages = said.and_then(|text| js::parse_ok(&text)).unwrap_or_default();
    let found = |name: &str| packages.arr().iter().find(|p| js::to_string(p.g("name")).to_lowercase() == name);
    let own = found("headroom-ai");
    let version = own.map(|p| p.g("version")).filter(|v| v.t());
    let mut extras = js::empty();
    for (extra, marks) in EXTRAS {
        extras.set(extra, own.is_some() && marks.iter().any(|mark| found(mark).is_some()));
    }
    obj! { "installed": own.is_some(), "version": version.cloned(), "extras": extras }
}
/// The settings, and where Headroom is.
fn place(ask: &Ask) -> Result<(Arc<Value>, String), Stop> {
    let settings = super::blocking(|| vr_store::settings::get(&ask.app.db)).map_err(|_| Stop::Node)?;
    let url = address(&settings);
    Ok((settings, url))
}
fn address(settings: &Value) -> String {
    let usual = || Some(env("HEADROOM_URL")).filter(|u| !u.is_empty()).unwrap_or("http://localhost:8787".into());
    settings.g("headroomUrl").nes().map_or_else(usual, str::to_owned)
}
fn is_here(url: &str) -> bool {
    let host = url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned));
    host.is_some_and(|host| ["localhost", "127.0.0.1", "[::1]", "0.0.0.0"].contains(&host.as_str()))
}

pub async fn status(ask: &Ask<'_>) -> Answer {
    let (_, url) = place(ask)?;
    let (path, python) = (program(), python().await);
    let health = format!("{}/health", url.strip_suffix('/').unwrap_or(&url));
    let is_running = tokio::time::timeout(Duration::from_millis(1500), wire::get(ask.app, Some(&health.into()), vec![])).await;
    let extras = extras(python.as_deref().filter(|_| path.is_some())).await;
    let (is_there, is_here) = (path.is_some(), is_here(&url));
    ok(&obj! {
        "installed": is_there, "path": path, "running": is_running.is_ok_and(|r| r.is_ok_and(|up| up.ok())), "python": python, "localUrl": is_here,
        "canStart": is_there && is_here, "version": extras.g("version").clone(), "extras": extras.g("extras").clone(), "url": url, "managedPid": Files::of(ask.app).running().await?,
    })
}

// ── starting and stopping ───────────────────────────────────────────────────

struct Files(PathBuf);
impl Files {
    fn of(app: &App) -> Files {
        Files(app.data_dir.join("headroom"))
    }
    fn pid(&self) -> PathBuf {
        self.0.join("proxy.pid")
    }
    /// The process this gateway, or Node before it, has started.
    async fn running(&self) -> Result<Option<u32>, Stop> {
        let Ok(text) = std::fs::read_to_string(self.pid()) else { return Ok(None) };
        // Only Node can ask Windows.
        if cfg!(windows) {
            return Err(Stop::Node);
        }
        let Some(pid) = js::parse_int(&text).filter(|pid| *pid > 0.0).map(|pid| pid as u32) else { return Ok(None) };
        Ok(is_alive(pid).await.then_some(pid))
    }
    fn forget(&self) {
        let _ = std::fs::remove_file(self.pid());
    }
    fn log(&self, name: &str, is_new: bool) -> std::io::Result<File> {
        std::fs::create_dir_all(&self.0)?;
        let mut how = File::options();
        if is_new { how.write(true).truncate(true) } else { how.append(true) }.create(true).open(self.0.join(name))
    }
}
async fn signal(kind: &str, pid: u32) -> bool {
    let mut kill = Command::new("kill");
    kill.args([kind, &pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null());
    kill.status().await.is_ok_and(|s| s.success())
}
async fn is_alive(pid: u32) -> bool {
    signal("-0", pid).await
}
fn fail(status: u16, code: &str, why: impl Into<String>) -> Answer {
    Ok(Reply::plain(status, &obj! { "error": why.into(), "code": code }))
}
async fn started(ask: &Ask<'_>, settings: &Value, url: &str) -> Answer {
    let files = Files::of(ask.app);
    let Some(program) = program() else { return fail(400, "NOT_INSTALLED", "Headroom CLI not installed") };
    if let Some(pid) = files.running().await? {
        return ok(&obj! { "success": true, "pid": pid, "alreadyRunning": true });
    }
    let port = url::Url::parse(url).ok().and_then(|u| u.port()).filter(|p| *p > 0).unwrap_or(8787).to_string();
    let mut args = vec!["proxy", "--port", &port];
    if settings.g("headroomCodeAware") == &Value::Bool(true) {
        args.push("--code-aware");
    }
    if settings.g("headroomKompress") == &Value::Bool(false) {
        args.push("--disable-kompress");
    }
    let own = |e: std::io::Error| fail(500, "SPAWN_FAILED", format!("Failed to spawn headroom proxy: {e}"));
    let log = match files.log("proxy.log", false) {
        Ok(log) => log,
        Err(_) => return Err(Stop::Node),
    };
    let mut command = quiet(&program, &args);
    // It goes on when the gateway ends.
    #[cfg(unix)]
    command.process_group(0);
    let mut child = match log.try_clone().and_then(|other| command.stdin(Stdio::null()).stdout(log).stderr(other).spawn()) {
        Ok(child) => child,
        Err(e) => return own(e),
    };
    let Some(pid) = child.id() else { return fail(500, "SPAWN_FAILED", "Failed to spawn headroom proxy") };
    let _ = std::fs::write(files.pid(), pid.to_string());
    if let Ok(end) = tokio::time::timeout(Duration::from_secs(8), child.wait()).await {
        files.forget();
        let code = end.ok().and_then(|end| end.code()).map_or("null".into(), |code| code.to_string());
        return fail(500, "EARLY_EXIT", format!("headroom proxy exited early (code={code}) — see proxy.log"));
    }
    tokio::spawn(until_end(child, pid, files));
    ok(&obj! { "success": true, "pid": pid, "alreadyRunning": false })
}
/// The file must not name a process that is gone.
async fn until_end(mut child: Child, pid: u32, files: Files) {
    let _ = child.wait().await;
    if std::fs::read_to_string(files.pid()).is_ok_and(|text| text == pid.to_string()) {
        files.forget();
    }
}
/// What starting needs, or why it is somebody else's thing.
fn own_place(ask: &Ask) -> Result<(Arc<Value>, String), Stop> {
    // A process of its own is something else there.
    if cfg!(windows) {
        return Err(Stop::Node);
    }
    let (settings, url) = place(ask)?;
    if is_here(&url) {
        return Ok((settings, url));
    }
    Err(Stop::Refused(Reply::plain(400, &obj! { "error": "External Headroom proxies must be started outside 9Router", "code": "EXTERNAL_PROXY" })))
}
pub async fn start(ask: &Ask<'_>) -> Answer {
    let (settings, url) = own_place(ask)?;
    started(ask, &settings, &url).await
}
pub async fn restart(ask: &Ask<'_>) -> Answer {
    let (settings, url) = own_place(ask)?;
    let files = Files::of(ask.app);
    if let Some(pid) = files.running().await? {
        signal("-TERM", pid).await;
        let mut left = 30;
        while left > 0 && is_alive(pid).await {
            tokio::time::sleep(Duration::from_millis(100)).await;
            left -= 1;
        }
        if is_alive(pid).await {
            signal("-KILL", pid).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        files.forget();
    }
    started(ask, &settings, &url).await
}
pub async fn stop(ask: &Ask<'_>) -> Answer {
    let files = Files::of(ask.app);
    let Some(pid) = files.running().await? else { return Ok(Reply::plain(409, &obj! { "stopped": false, "reason": "not_running" })) };
    let is_told = signal("-TERM", pid).await;
    files.forget();
    if !is_told {
        return fail(500, "STOP_FAILED", "Failed to stop headroom proxy: kill EPERM");
    }
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if is_alive(pid).await {
            signal("-KILL", pid).await;
        }
    });
    ok(&obj! { "stopped": true, "pid": pid })
}

// ── extras ──────────────────────────────────────────────────────────────────

pub async fn show_extras(ask: &Ask<'_>) -> Answer {
    if ask.query("log") == "1" {
        let text = std::fs::read(Files::of(ask.app).0.join("install.log")).unwrap_or_default();
        let text = String::from_utf8_lossy(&text);
        let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).filter(|l| !l.is_empty()).collect();
        return ok(&obj! { "log": lines[lines.len().saturating_sub(15)..].join("\n") });
    }
    let known = EXTRAS.map(|(name, _)| Value::from(name)).to_vec();
    ok(&js::spread(&obj! { "available": known }, &extras(python().await.as_deref()).await))
}
/// Those of `extras` that exist.
fn wanted(ask: &Ask) -> Vec<Value> {
    let sent = ask.sent.as_ref().map(|sent| sent.g("extras").arr()).unwrap_or_default();
    sent.iter().filter(|e| EXTRAS.iter().any(|(name, _)| *e == name)).cloned().collect()
}
/// Lets `pip` change something. What it says goes into a file.
async fn pip(ask: &Ask<'_>, python: &str, args: &[&str], done: Value) -> Answer {
    let Ok(log) = Files::of(ask.app).log("install.log", true) else { return Err(Stop::Node) };
    let mut command = quiet(python, args);
    let end = match log.try_clone() {
        Ok(other) => command.stdin(Stdio::null()).stdout(log).stderr(other).status().await,
        Err(e) => Err(e),
    };
    let end = match end {
        Ok(end) => end,
        Err(e) => return Ok(Reply::plain(500, &obj! { "error": e.to_string(), "code": Value::Null })),
    };
    if !end.success() {
        let (verb, code) = if args[2] == "install" { ("install", "INSTALL_FAILED") } else { ("uninstall", "UNINSTALL_FAILED") };
        let why = end.code().map_or("null".into(), |code| code.to_string());
        return fail(500, code, format!("pip {verb} exited with code={why} — see headroom/install.log"));
    }
    ok(&js::spread(&done, &extras(Some(python)).await))
}
pub async fn add_extras(ask: &Ask<'_>) -> Answer {
    let wanted = wanted(ask);
    let Some(python) = python().await else { return fail(400, "NO_PYTHON", "Python >= 3.10 not found") };
    if program().is_none() {
        return fail(400, "NOT_INSTALLED", "headroom-ai not installed (run `pip install headroom-ai[proxy]` first)");
    }
    let names: Vec<&str> = ["proxy"].into_iter().chain(wanted.iter().map(J::s)).collect();
    let spec = format!("headroom-ai[{}]", names.join(","));
    let done = obj! { "success": true, "code": 0, "spec": spec.as_str(), "extras": wanted };
    pip(ask, &python, &["-m", "pip", "install", "--upgrade", &spec], done).await
}
pub async fn remove_extras(ask: &Ask<'_>) -> Answer {
    let wanted = wanted(ask);
    let Some(python) = python().await else { return fail(400, "NO_PYTHON", "Python >= 3.10 not found") };
    let mut packages: Vec<&str> = vec![];
    for package in wanted.iter().flat_map(|e| EXTRAS.iter().filter(move |(name, _)| e == name)).flat_map(|(_, marks)| marks.iter()) {
        if !packages.contains(package) {
            packages.push(package);
        }
    }
    if packages.is_empty() {
        return fail(400, "INVALID_EXTRAS", "No valid extras to remove");
    }
    let removed: Vec<Value> = packages.iter().map(|p| Value::from(*p)).collect();
    let args: Vec<&str> = ["-m", "pip", "uninstall", "-y"].into_iter().chain(packages).collect();
    pip(ask, &python, &args, obj! { "success": true, "code": 0, "removed": removed, "extras": wanted }).await
}

// ── its own pages ───────────────────────────────────────────────────────────

pub const PAGES: &str = "/api/headroom/proxy/";
/// They may be looked at by everybody who signed in.
const OPEN: [&str; 6] = ["dashboard", "health", "stats", "stats-lifetime", "stats-history", "transformations/feed"];

fn may_see(app: &App, method: &Method, page: &str, headers: &HeaderMap) -> bool {
    let is_file = page.strip_prefix("dashboard/static/").is_some_and(|file| file.split('/').all(|part| !part.starts_with(['.', '~'])));
    let is_open = matches!(*method, Method::GET | Method::HEAD) && (OPEN.contains(&page) || is_file);
    (is_open && guard::session(app, headers).is_some()) || guard::may_change_machine(app, headers)
}
/// Passes a request on to Headroom. `Err`: one for Node.
pub async fn page(app: &Arc<App>, request: Request) -> Result<Response, Request> {
    let page = request.uri().path().strip_prefix(PAGES).unwrap_or_default();
    let is_plain = |part: &str| !part.is_empty() && !matches!(part, "." | "..") && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b));
    if !page.split('/').all(is_plain) || !super::blocking(|| may_see(app, request.method(), page, request.headers())) {
        return Err(request);
    }
    let Ok(settings) = super::blocking(|| vr_store::settings::get(&app.db)) else { return Err(request) };
    let page = page.to_owned();
    let (parts, body) = request.into_parts();
    let has_body = !matches!(parts.method, Method::GET | Method::HEAD);
    // Whoever left does not wait for an answer.
    let Ok(body) = axum::body::to_bytes(body, super::MAX_BODY as usize).await else { return Ok(Response::default()) };
    let reply = match through(app, &address(&settings), &page, &parts, has_body.then_some(body)).await {
        Ok(reply) => reply,
        Err(e) => Reply::plain(500, &obj! { "error": e.message }),
    };
    Ok(reply.into_response(Default::default()))
}
async fn through(app: &App, base: &str, page: &str, sent: &axum::http::request::Parts, body: Option<bytes::Bytes>) -> Result<Reply, Failed> {
    let mut url = url::Url::parse(base).map_err(|_| Failed::new("Invalid URL"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Failed::new("Headroom URL must use http or https"));
    }
    url.set_path(page);
    url.set_query(sent.uri.query().filter(|q| !q.is_empty()));
    url.set_fragment(None);
    let is_here = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    const HOPS: [&str; 8] = ["connection", "keep-alive", "proxy-authenticate", "proxy-authorization", "te", "trailer", "transfer-encoding", "upgrade"];
    let mut headers: Headers = vec![];
    for (name, value) in &sent.headers {
        // The body comes unpacked, and is counted anew. What the gateway notes
        // for itself, secrets among it, is nobody else's business.
        let is_ours = HOPS.contains(&name.as_str()) || matches!(name.as_str(), "host" | "accept-encoding" | "content-length") || name.as_str().starts_with("x-9r-");
        let is_secret = matches!(name.as_str(), "cookie" | "authorization") && !is_here;
        if !is_ours && !is_secret {
            headers.push((name.as_str().to_owned(), crate::node::text(value)));
        }
    }
    let route = Route::default();
    let mut call = Call::get(url.as_str(), headers, &route);
    (call.method, call.body, call.redirects) = (sent.method.clone(), body, Redirects::Return);
    let mut up = wire::send(app, call).await?;
    let is_page = page == "dashboard" && up.header("content-type").contains("text/html");
    let given = up.headers.iter().filter(|(name, _)| !HOPS.contains(&name.as_str()) && !(is_page && name.as_str() == "content-length"));
    let headers: Headers = given.map(|(name, value)| (name.as_str().to_owned(), crate::node::text(value))).collect();
    if is_page {
        let html = up.text().await?;
        let html = jsre!(r#"(["'])\/dashboard\/static\/"#, "g").replace_all(&html, "$1/api/headroom/proxy/dashboard/static/").into_owned();
        let html = jsre!(r"fetch\('(\/(?:stats|health|transformations\/feed))", "g").replace_all(&html, "fetch('/api/headroom/proxy$1").into_owned();
        return Ok(Reply::full(up.status, headers, html.into_bytes()));
    }
    Ok(Reply { status: up.status, headers, body: Body::Stream(up.stream()) })
}

// ── tool servers of this machine ────────────────────────────────────────────

/// Cowork, for which they were, is off.
pub fn no_events(_: &Ask) -> Answer {
    Ok(Reply::full(403, vec![("content-type".into(), "text/plain;charset=UTF-8".into())], "Cowork is disabled"))
}
pub fn no_message(_: &Ask) -> Answer {
    refuse(403, "Cowork is disabled")
}
