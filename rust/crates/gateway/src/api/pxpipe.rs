//! PXPIPE, a package that Node loads and that turns long texts into pictures.
//! While Node does not run the package is not loaded either; the rest is in files.

use super::{headroom, live, ok, Answer, Ask, Stop};
use crate::state::blocking;
use std::path::PathBuf;
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;
use vr_store::settings;

const DAY: i64 = 24 * 3600 * 1000;

fn folder(ask: &Ask) -> PathBuf {
    ask.app.data_dir.join("pxpipe")
}
/// `getInstallInfo()`: version and place.
fn installed(ask: &Ask) -> Option<(Value, PathBuf)> {
    let root = folder(ask).join("node_modules/pxpipe-proxy");
    let package = std::fs::read(root.join("package.json")).ok().filter(|_| root.join("dist/core/library.js").exists())?;
    let package = js::parse_bytes(&package).ok().filter(|p| !p.is_null())?;
    Some((Some(package.g("version")).filter(|v| v.t()).cloned().unwrap_or_default(), root))
}
fn has_npm() -> bool {
    let env = |name| js::env(name).unwrap_or_default();
    let usual = if cfg!(windows) {
        vec![format!("{}\\nodejs", env("ProgramFiles")), format!("{}\\npm", env("APPDATA"))]
    } else {
        vec!["/usr/local/bin".into(), "/opt/homebrew/bin".into(), format!("{}/.local/bin", env("HOME")), "/usr/bin".into(), "/bin".into()]
    };
    usual.iter().map(PathBuf::from).chain(std::env::split_paths(&env("PATH"))).any(|at| headroom::program_in(&at, "npm").is_some())
}

pub async fn status(ask: &Ask<'_>) -> Answer {
    if let Some(all) = live::read(ask.app, "/api/pxpipe/status").await {
        return ok(&all);
    }
    blocking(|| {
        let settings = settings::get(&ask.app.db)?;
        let (version, at) = installed(ask).unzip();
        let mut all = obj! {
            "installed": at.is_some(), "installing": false, "version": version.unwrap_or_default(), "path": at.map(|p| p.display().to_string()).map_or(Value::Null, Value::from),
            "running": false, "loadedAt": Value::Null, "uptimeMs": 0, "npmAvailable": has_npm(), "mode": "library",
            "enabled": settings.g("pxpipeEnabled").t(), "autoInstall": settings.g("pxpipeAutoInstall").t(),
        };
        all.set_opt("minChars", settings.opt("pxpipeMinChars").cloned());
        all.set_opt("timeoutMs", settings.opt("pxpipeTimeoutMs").cloned());
        ok(&all)
    })
}
/// `runHealthCheck()`, as far as there is nothing to load.
pub async fn health(ask: &Ask<'_>) -> Answer {
    if blocking(|| installed(ask)).is_some() {
        return Err(Stop::Node);
    }
    let check = obj! { "id": "installed", "label": "PXPIPE installed", "ok": false, "detail": Value::Null };
    ok(&obj! { "healthy": false, "checks": vec![check], "error": "pxpipe not installed" })
}

// ── what it did ─────────────────────────────────────────────────────────────

/// `readPxpipeEvents()`, the oldest first.
fn events(ask: &Ask) -> Result<Vec<Value>, Stop> {
    let read = |name: &str| std::fs::read(folder(ask).join(name)).map(|t| String::from_utf8_lossy(&t).into_owned()).unwrap_or_default();
    let mut all: Vec<Value> = [read("events.jsonl.1"), read("events.jsonl")].iter().flat_map(|t| t.split('\n')).filter_map(js::parse_ok).collect();
    if all.iter().any(|e| time(e).is_none()) {
        return Err(Stop::Node);
    }
    all.sort_by_key(time);
    Ok(all)
}
fn time(event: &Value) -> Option<i64> {
    let at = event.g("ts").num().filter(|t| t.abs() < 8.64e15)?;
    Some(at as i64)
}
/// How many of the last ones are asked for.
fn wanted(ask: &Ask) -> Result<usize, Stop> {
    let n = js::to_number(&ask.query("limit").into());
    let n = if n.is_nan() || n == 0.0 { 100.0 } else { n.min(500.0) };
    if n < 1.0 || n.fract() != 0.0 { Err(Stop::Node) } else { Ok(n as usize) }
}
fn last(events: &[Value], most: usize) -> Vec<Value> {
    events.iter().rev().take(most).cloned().collect()
}

pub fn logs(ask: &Ask) -> Answer {
    let log = std::fs::read(folder(ask).join("install.log")).map(|t| String::from_utf8_lossy(&t).into_owned()).unwrap_or_default();
    let lines: Vec<&str> = log.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).filter(|l| !l.is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(200)..].join("\n");
    ok(&obj! { "installLog": tail, "events": last(&events(ask)?, wanted(ask)?) })
}

#[derive(Default)]
struct Totals {
    requests: f64,
    compressed: f64,
    bypassed: f64,
    errors: f64,
    before: f64,
    after: f64,
    saved: f64,
    images: f64,
    time: f64,
}
impl Totals {
    fn add(&mut self, event: &Value) {
        let of = |name: &str| event.g(name).num().unwrap_or(0.0);
        self.requests += 1.0;
        if event.g("applied").t() {
            self.compressed += 1.0;
            self.before += of("tokensBeforeEst");
            self.after += of("tokensAfterEst");
            self.saved += of("tokensSavedEst");
            self.images += of("imageCount");
            self.time += of("durationMs");
        } else if matches!(event.g("reason").s(), "transform_error" | "timeout") {
            self.errors += 1.0;
        } else {
            self.bypassed += 1.0;
        }
    }
    fn show(&self) -> Value {
        let share = if self.before > 0.0 { js::to_fixed(self.saved / self.before * 100.0, 2).parse().unwrap_or(0.0) } else { 0.0 };
        let average = if self.compressed > 0.0 { js::round(self.time / self.compressed) } else { 0.0 };
        obj! {
            "requests": js::n(self.requests), "compressed": js::n(self.compressed), "bypassed": js::n(self.bypassed), "errors": js::n(self.errors),
            "tokensBeforeEst": js::n(self.before), "tokensAfterEst": js::n(self.after), "tokensSavedEst": js::n(self.saved), "savedPct": js::n(share),
            "imagesGenerated": js::n(self.images), "compressionTimeMs": js::n(self.time), "avgCompressionMs": js::n(average),
        }
    }
}
/// `getPxpipeStats()`
pub fn stats(ask: &Ask) -> Answer {
    let (most, events, now) = (wanted(ask)?, events(ask)?, js::now_ms());
    let today = js::local_midnight(js::local(now).date_naive());
    let within = |is_in: &dyn Fn(i64) -> bool| {
        let mut totals = Totals::default();
        events.iter().filter(|e| time(e).is_some_and(is_in)).for_each(|e| totals.add(e));
        totals.show()
    };
    let date = |at: i64| js::iso(at)[..10].to_owned();
    let days: Vec<String> = (0..30).rev().map(|i| date(today - i * DAY)).collect();
    let mut found: Vec<Totals> = days.iter().map(|_| Totals::default()).collect();
    for event in &events {
        if let Some(i) = time(event).and_then(|t| days.iter().position(|d| *d == date(t))) {
            found[i].add(event);
        }
    }
    let of_day = |(day, all): (&String, &Totals)| obj! { "date": day.as_str(), "tokensSavedEst": js::n(all.saved), "compressed": js::n(all.compressed), "requests": js::n(all.requests) };
    ok(&obj! {
        "windows": obj! {
            "all": within(&|_| true),
            "today": within(&|t| t >= today),
            "yesterday": within(&|t| t < today && t >= today - DAY),
            "last7d": within(&|t| t >= now - 7 * DAY),
            "last30d": within(&|t| t >= now - 30 * DAY),
        },
        "timeline": days.iter().zip(&found).map(of_day).collect::<Vec<_>>(),
        "recent": last(&events, most),
    })
}
