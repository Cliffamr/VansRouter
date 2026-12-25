//! The log lines of `src/sse/utils/logger.js`, plus the ring behind the
//! dashboard's console page (`src/lib/consoleLogBuffer.js`).

use std::collections::VecDeque;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::broadcast;
use vr_core::js::{self, local_hms, Value};
use vr_core::jsre;

// ── console buffer ──────────────────────────────────────────────────────────

const MAX_LINES: usize = 200;
const FLUSH_MS: u64 = 100;
const MAX_BATCH: usize = 50;

#[derive(Clone)]
pub enum Event {
    Lines(Arc<Vec<String>>),
    Clear,
}
#[derive(Default)]
struct Buffer {
    lines: VecDeque<String>,
    unsent: Vec<String>,
    scheduled: bool,
}
static BUFFER: LazyLock<Mutex<Buffer>> = LazyLock::new(Mutex::default);
static EVENTS: LazyLock<broadcast::Sender<Event>> = LazyLock::new(|| broadcast::channel(256).0);

fn buffer() -> MutexGuard<'static, Buffer> {
    BUFFER.lock().unwrap_or_else(PoisonError::into_inner)
}
fn flush(b: &mut Buffer) {
    b.scheduled = false;
    if !b.unsent.is_empty() {
        let _ = EVENTS.send(Event::Lines(Arc::new(std::mem::take(&mut b.unsent))));
    }
}

/// Keeps a line for the console page.
pub fn remember(line: &str) {
    let line = if line.contains('\x1b') { jsre!(r"\x1b\[[0-9;]*m", "g").replace_all(line, "").into_owned() } else { line.to_owned() };
    let mut b = buffer();
    b.lines.push_back(line.clone());
    if b.lines.len() > MAX_LINES {
        b.lines.pop_front();
    }
    b.unsent.push(line);
    if b.unsent.len() >= MAX_BATCH {
        flush(&mut b);
    } else if !b.scheduled
        && let Ok(rt) = tokio::runtime::Handle::try_current()
    {
        b.scheduled = true;
        rt.spawn(async {
            tokio::time::sleep(Duration::from_millis(FLUSH_MS)).await;
            flush(&mut buffer());
        });
    }
}
pub fn lines() -> Vec<String> {
    buffer().lines.iter().cloned().collect()
}
pub fn clear() {
    buffer().lines.clear();
    let _ = EVENTS.send(Event::Clear);
}
/// The buffer so far, and what comes after it.
pub fn follow() -> (Vec<String>, broadcast::Receiver<Event>) {
    let mut b = buffer();
    flush(&mut b);
    (b.lines.iter().cloned().collect(), EVENTS.subscribe())
}

// ── terminal ────────────────────────────────────────────────────────────────

/// Lines kept for a terminal or pipe that is not read. More are dropped.
const MAX_WAITING: usize = 20_000;

enum Job {
    Out(String),
    Err(String),
    Flush(SyncSender<()>),
}
static DROPPED: AtomicUsize = AtomicUsize::new(0);
/// Prints on a thread of its own: a reader that stops must not stop the gateway.
static PRINTER: LazyLock<SyncSender<Job>> = LazyLock::new(|| {
    let (send, jobs) = sync_channel(MAX_WAITING);
    std::thread::spawn(move || {
        while let Ok(job) = jobs.recv() {
            let (mut text, mut to_err) = (String::new(), false);
            for job in std::iter::once(job).chain(jobs.try_iter().take(500)) {
                let (line, err) = match job {
                    Job::Out(line) => (line, false),
                    Job::Err(line) => (line, true),
                    Job::Flush(done) => {
                        print(&mut text, to_err);
                        let _ = done.send(());
                        continue;
                    }
                };
                if err != to_err {
                    print(&mut text, to_err);
                    to_err = err;
                }
                text.extend([line.as_str(), "\n"]);
            }
            print(&mut text, to_err);
            let n = DROPPED.swap(0, Ordering::Relaxed);
            if n > 0 {
                print(&mut format!("[Gateway] {n} lines were not printed, nobody read them\n"), true);
            }
        }
    });
    send
});
fn print(text: &mut String, to_err: bool) {
    let _ = if to_err { std::io::stderr().write_all(text.as_bytes()) } else { std::io::stdout().write_all(text.as_bytes()) };
    text.clear();
}
fn queue(job: Job) -> bool {
    PRINTER.try_send(job).is_ok()
}

/// `console.log`
pub fn out(line: &str) {
    remember(line);
    if !queue(Job::Out(js::to_utf8(line).into())) {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}
/// `console.warn` / `console.error`
pub fn err(line: &str) {
    remember(line);
    if !queue(Job::Err(js::to_utf8(line).into())) {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}
/// Waits a moment for what is still to be printed.
pub fn finish() {
    let (done, wait) = sync_channel(1);
    if queue(Job::Flush(done)) {
        let _ = wait.recv_timeout(Duration::from_millis(500));
    }
}

// ── levels ──────────────────────────────────────────────────────────────────

pub const DEBUG: u8 = 0;
pub const INFO: u8 = 1;
pub const WARN: u8 = 2;
pub const ERROR: u8 = 3;

static LEVEL: LazyLock<u8> = LazyLock::new(|| match js::env("LOG_LEVEL").unwrap_or_default().to_uppercase().as_str() {
    "DEBUG" => DEBUG,
    "WARN" => WARN,
    "ERROR" => ERROR,
    _ => INFO,
});
pub fn at(level: u8) -> bool {
    *LEVEL <= level
}

pub fn debug(tag: &str, message: impl FnOnce() -> String) {
    if at(DEBUG) {
        out(&format!("[{}] 🔍 [{tag}] {}", local_hms(), message()));
    }
}
pub fn info(tag: &str, message: impl AsRef<str>) {
    if at(INFO) {
        out(&format!("[{}] ℹ️  [{tag}] {}", local_hms(), message.as_ref()));
    }
}
pub fn warn(tag: &str, message: impl AsRef<str>) {
    if at(WARN) {
        err(&format!("[{}] ⚠️  [{tag}] {}", local_hms(), message.as_ref()));
    }
}
pub fn error(tag: &str, message: impl AsRef<str>) {
    if at(ERROR) {
        out(&format!("[{}] ❌ [{tag}] {}", local_hms(), message.as_ref()));
    }
}
/// A message followed by its data, as the logger prints an object argument.
pub fn with(message: &str, data: &Value) -> String {
    format!("{message} {}", js::stringify(data))
}
pub fn request(line: &str) {
    out(&format!("\x1b[36m[{}] 📥 {line}\x1b[0m", local_hms()));
}
pub fn line(tag: &str, symbol: &str, message: &str) {
    if at(INFO) {
        out(&format!("[{}] {tag} {symbol} {message}", local_hms()));
    }
}
pub fn stream(event: &str) {
    out(&format!("[{}] 🌊 [STREAM] {event}", local_hms()));
}
/// `console.log` in red
pub fn red(message: &str) {
    out(&format!("\x1b[31m{message}\x1b[0m"));
}

/// Short form of a thinking request.
pub fn think(intent: &Value) -> Option<String> {
    use js::J;
    match intent.g("mode").s() {
        "none" => Some("off".into()),
        "auto" => Some("auto".into()),
        "budget" => {
            let b = intent.g("budget").num().unwrap_or(f64::NAN);
            Some(if b >= 1000.0 { format!("{}k", js::num_to_string(js::round(b / 1000.0))) } else { js::to_string(intent.g("budget")) })
        }
        "level" => intent.g("level").nes().map(str::to_owned),
        _ => None,
    }
}
pub fn mask_key(key: &str) -> String {
    if js::len(key) < 8 {
        return "***".into();
    }
    format!("{}...{}", js::head(key, 4), js::slice(key, -4, None))
}

// ── gateway-errors.jsonl ────────────────────────────────────────────────────

const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;

fn logs_dir() -> &'static std::path::Path {
    static DIR: LazyLock<std::path::PathBuf> = LazyLock::new(|| vr_store::data_dir().join("logs"));
    &DIR
}

/// `logGatewayError`
pub fn gateway_error(class: &str, provider: &str, model: &str, message: &str, status: u16, connection: &str) {
    err(&format!("[GATEWAY-ERROR] [{class}] {provider}/{model}: {message}"));
    let entry = vr_core::obj! {
        "ts": js::iso_now(), "class": class, "provider": provider, "model": model, "message": message,
        "status": status, "connectionId": connection
    };
    static FILE: Mutex<()> = Mutex::new(());
    let _one = FILE.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = logs_dir();
    let file = dir.join("gateway-errors.jsonl");
    let _ = std::fs::create_dir_all(dir);
    if std::fs::metadata(&file).is_ok_and(|m| m.len() > MAX_FILE_BYTES) {
        let _ = std::fs::rename(&file, dir.join("gateway-errors.jsonl.1"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&file) {
        let _ = writeln!(f, "{}", js::to_utf8(&js::stringify(&entry)));
    }
}
