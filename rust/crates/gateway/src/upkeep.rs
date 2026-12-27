//! What is done now and then without anybody asking: tidying up accounts,
//! switching those back on whose quota is new, and fetching what is known about
//! models (`initializeApp.js`, `instrumentation.js`, `modelCatalog/sync.js`).

use crate::http::{Call, Route};
use crate::kinds::wire;
use crate::log;
use crate::state::{blocking, App};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, UNIX_EPOCH};
use tokio::time::sleep;
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;
use vr_core::tables::{self, CATALOG_ENTRIES};
use vr_engine::catalog;
use vr_store::connections;

const HOUR: Duration = Duration::from_secs(3600);
const DAY: Duration = Duration::from_secs(24 * 3600);
const MODELS_DEV: &str = "https://models.dev/api.json";
const CATALOG: &str = "model-catalog.json";

/// Must run inside the tokio runtime.
pub fn start(app: &Arc<App>) {
    tables::install_catalog(app.data_dir.join(CATALOG));
    let own = app.clone();
    tokio::spawn(async move {
        loop {
            blocking(|| wake_kimchi(&own));
            sleep(HOUR).await;
        }
    });
    let own = app.clone();
    tokio::spawn(async move {
        sleep(Duration::from_secs(3)).await;
        if let Err(e) = blocking(|| connections::tidy(&own.db)) {
            log::err(&format!("[Gateway] accounts could not be tidied up: {e}"));
        }
    });
    if is_off() {
        return;
    }
    let own = app.clone();
    tokio::spawn(async move {
        sleep(Duration::from_secs(60)).await;
        loop {
            let pause = if fetch_models(&own).await.is_some() { DAY } else { HOUR / 2 };
            sleep(pause).await;
        }
    });
}

/// `reactivateExpiredKimchiAccounts()`: a new month has begun for them.
fn wake_kimchi(app: &App) {
    let all = match connections::list(&app.db, Some("kimchi"), Some(false)) {
        Ok(all) => all,
        Err(e) => return log::warn("AUTH", format!("Kimchi quota reactivation: failed to query connections: {e}")),
    };
    let is_over = |c: &&Value| c.g("testStatus") == "quota_exhausted" && js::date_value(c.g("rateLimitedUntil")).is_some_and(|t| t <= js::now_ms());
    let mut woken = 0;
    for c in all.iter().filter(is_over) {
        let id = c.g("id").s();
        let name = c.g("name").nes().unwrap_or(id);
        let fresh = obj! { "isActive": true, "rateLimitedUntil": Value::Null, "testStatus": "active", "quotaExhaustedAt": Value::Null, "quotaResetsAt": Value::Null };
        match connections::update(&app.db, id, &fresh) {
            Ok(_) => {
                woken += 1;
                log::info("AUTH", format!("Kimchi quota reactivated: {name} (cooldown expired {})", c.g("rateLimitedUntil").s()));
            }
            Err(e) => log::warn("AUTH", format!("Kimchi quota reactivation failed for {name}: {e}")),
        }
    }
    if woken > 0 {
        log::info("AUTH", format!("Kimchi quota reactivation: {woken} account(s) reactivated"));
    }
}

// ── what models.dev knows about models ──────────────────────────────────────

/// `state` there.
struct Sync {
    is_running: bool,
    at: Value,
    error: Value,
    result: Value,
    mark: Value,
    version: Value,
}
static SYNC: Mutex<Option<Sync>> = Mutex::new(None);
fn with_sync<T>(app: &App, f: impl FnOnce(&mut Sync) -> T) -> T {
    let mut sync = SYNC.lock().unwrap_or_else(PoisonError::into_inner);
    f(sync.get_or_insert_with(|| {
        let mut sync = Sync { is_running: false, at: Value::Null, error: Value::Null, result: Value::Null, mark: Value::Null, version: Value::Null };
        let file = app.data_dir.join(CATALOG);
        let old = std::fs::read(&file).ok().filter(|_| !is_off()).and_then(|t| js::parse_bytes(&t).ok()).filter(|o| !o.is_null());
        if let Some(old) = old {
            sync.mark = Some(old.g("etag")).filter(|m| m.t()).cloned().unwrap_or_default();
            sync.version = Some(old.g("v")).filter(|v| v.t()).cloned().unwrap_or(1.into());
            let changed = std::fs::metadata(&file).ok().and_then(|m| m.modified().ok()?.duration_since(UNIX_EPOCH).ok());
            sync.at = changed.map_or(Value::Null, |t| js::n(t.as_nanos() as f64 / 1e6));
        }
        sync
    }))
}
fn is_off() -> bool {
    js::env("MODEL_CATALOG_SYNC").is_some_and(|v| v.eq_ignore_ascii_case("off"))
}

/// `syncModelCatalog()`; `None` when it did not succeed.
async fn fetch_models(app: &App) -> Option<Value> {
    let known = with_sync(app, |s| (!std::mem::replace(&mut s.is_running, true)).then(|| (s.mark.clone(), s.version.clone())))?;
    let fetched = tokio::time::timeout(Duration::from_secs(60), fetch(app, known)).await;
    let fetched = fetched.unwrap_or_else(|_| Err("The operation was aborted due to timeout".into()));
    if let Err(why) = &fetched {
        log::out(&format!("[modelCatalog] sync failed: {why}"));
    }
    with_sync(app, |s| {
        s.is_running = false;
        match fetched {
            Ok(result) => {
                if result.g("status") == "updated" {
                    (s.mark, s.version) = (result.g("etag").clone(), catalog::VERSION.into());
                }
                (s.at, s.error, s.result) = (js::now_ms().into(), Value::Null, result.clone());
                Some(result)
            }
            Err(why) => {
                s.error = why.into();
                None
            }
        }
    })
}
async fn fetch(app: &App, (mark, version): (Value, Value)) -> Result<Value, String> {
    let mut headers = vec![("accept".to_owned(), "application/json".to_owned())];
    // One of an older kind is made anew.
    if version == catalog::VERSION && let Some(mark) = mark.nes() {
        headers.push(("if-none-match".into(), mark.to_owned()));
    }
    let direct = Route::default();
    let mut up = wire::send(app, Call::get(MODELS_DEV, headers, &direct)).await.map_err(|e| e.message)?;
    if up.status == 304 {
        return Ok(obj! { "status": "unchanged" });
    }
    if !(200..300).contains(&up.status) {
        return Err(format!("HTTP {}", up.status));
    }
    let mark = Some(up.header("etag")).filter(|m| !m.is_empty()).map_or(Value::Null, Value::from);
    let all = up.json().await.map_err(|e| e.message)?;
    blocking(|| {
        let mut found = catalog::build(&all, CATALOG_ENTRIES.g("entries").arr(), CATALOG_ENTRIES.g("names"));
        let [models, providers] = ["models", "providers"].map(|k| found.g(k).as_object().map_or(0, |o| o.len()));
        let mut file = obj! { "v": catalog::VERSION, "etag": mark.clone(), "syncedAt": js::now_ms() };
        for k in ["models", "providers"] {
            file.set(k, found.del(k).unwrap_or_default());
        }
        let text = js::to_utf8(&js::stringify(&file)).into_owned();
        write(&app.data_dir.join(CATALOG), &text)?;
        write(&app.data_dir.join("model-catalog-raw.json"), &js::to_utf8(&js::stringify(&catalog::slim(&all))))?;
        log::out(&format!("[modelCatalog] {models} models, {providers} providers, {}KB", js::to_fixed(text.len() as f64 / 1024.0, 1)));
        Ok(obj! { "status": "updated", "etag": mark, "bytes": text.len(), "models": models, "providers": providers })
    })
}
fn write(file: &Path, text: &str) -> Result<(), String> {
    let part = file.with_extension("json.tmp");
    std::fs::write(&part, text).and_then(|()| std::fs::rename(&part, file)).map_err(|e| e.to_string())
}

/// What the dashboard's API says about it.
pub fn sync_state(app: &App) -> Value {
    let file = app.data_dir.join(CATALOG);
    let mut state = with_sync(app, |s| {
        obj! {
            "running": s.is_running, "lastSync": s.at.clone(), "lastError": s.error.clone(), "lastResult": s.result.clone(), "etag": s.mark.clone(), "fileVersion": s.version.clone(),
            "file": file.display().to_string(), "url": MODELS_DEV, "intervalMs": DAY.as_millis() as i64,
        }
    });
    let text = std::fs::read(&file).ok();
    let now = text.as_ref().and_then(|t| js::parse_bytes(t).ok()).filter(|c| !c.is_null()).map(|c| {
        let count = |k: &str| c.g(k).as_object().map_or(0, |o| o.len());
        let mut now = js::empty();
        now.set_opt("syncedAt", c.opt("syncedAt").cloned());
        now.set("models", count("models"));
        now.set("providers", count("providers"));
        now.set("bytes", text.as_ref().map_or(0, Vec::len));
        now
    });
    state.set("catalog", now.unwrap_or_default());
    state
}
/// Fetches it now. `Err`: why it could not be.
pub async fn sync_now(app: &App) -> Result<Value, String> {
    match fetch_models(app).await {
        Some(result) => Ok(result),
        None => Err(with_sync(app, |s| s.error.nes().unwrap_or("sync in progress").to_owned())),
    }
}
