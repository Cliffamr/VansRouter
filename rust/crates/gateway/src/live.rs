//! What only lives in memory: requests in flight and the events behind the
//! dashboard's live view (`usageRepo.js`), plus the queue that writes usage and
//! request details to the database. The last requests are read from there: Node
//! adds to them too.

use crate::log;
use std::collections::HashMap;
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;
use vr_store::{details, usage, Db};

const PENDING_TIMEOUT: Duration = Duration::from_secs(60);
const NAMES_TTL_MS: i64 = 30_000;
const ERROR_SHOWN_MS: i64 = 10_000;

#[derive(Default)]
struct State {
    by_model: Value,
    by_account: Value,
    deadlines: HashMap<(String, String), Instant>,
    sweeping: bool,
    error_provider: String,
    error_at: i64,
    names: Value,
    names_at: i64,
    scheduled: [bool; 2],
}

/// Builds a detail for the size limit it is given.
type Build = Box<dyn FnOnce(usize) -> Value + Send>;
enum Job {
    Usage(Value),
    Detail(Build),
    Flush(mpsc::Sender<()>),
}

pub struct Live {
    db: Arc<Db>,
    state: Arc<Mutex<State>>,
    events: broadcast::Sender<()>,
    jobs: mpsc::Sender<Job>,
}

fn lock(s: &Mutex<State>) -> MutexGuard<'_, State> {
    s.lock().unwrap_or_else(PoisonError::into_inner)
}
fn bump(map: &mut Value, key: &str, by: f64) {
    if !js::is_obj(map) {
        *map = js::empty();
    }
    let n = (map.g(key).num().unwrap_or(0.0) + by).max(0.0);
    if n == 0.0 {
        map.del(key);
    } else {
        map.set(key, js::n(n));
    }
}
fn expire(s: &mut State) -> bool {
    let now = Instant::now();
    let due: Vec<_> = s.deadlines.iter().filter(|(_, at)| **at <= now).map(|(k, _)| k.clone()).collect();
    for (account, model) in &due {
        s.deadlines.remove(&(account.clone(), model.clone()));
        s.by_model.del(model);
        if let Some(models) = s.by_account.gm(account) {
            models.del(model);
            if models.as_object().is_some_and(|m| m.is_empty()) {
                s.by_account.del(account);
            }
        }
    }
    !due.is_empty()
}

/// Which throttled event to send.
#[derive(Clone, Copy)]
enum Kind {
    Pending = 0,
    Update = 1,
}
fn schedule(state: &Arc<Mutex<State>>, events: &broadcast::Sender<()>, kind: Kind, rt: &tokio::runtime::Handle) {
    if std::mem::replace(&mut lock(state).scheduled[kind as usize], true) {
        return;
    }
    let (state, events) = (state.clone(), events.clone());
    rt.spawn(async move {
        tokio::time::sleep(Duration::from_millis(if matches!(kind, Kind::Pending) { 150 } else { 250 })).await;
        lock(&state).scheduled[kind as usize] = false;
        let _ = events.send(());
    });
}

/// Writes usage rows as they come and request details in batches.
fn writer(db: &Db, jobs: mpsc::Receiver<Job>, saved: impl Fn()) {
    let (mut config, mut config_at) = (details::config(db), Instant::now());
    let mut batch: Vec<Value> = Vec::new();
    let mut flush_at: Option<Instant> = None;
    let write = |batch: &mut Vec<Value>, config: &details::Config| {
        if !batch.is_empty()
            && let Err(e) = details::write(db, &std::mem::take(batch), config.max_records)
        {
            log::err(&format!("[requestDetailsRepo] Batch write failed: {e}"));
        }
    };
    loop {
        let job = match flush_at {
            Some(at) => jobs.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => jobs.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
        };
        match job {
            Ok(Job::Usage(mut entry)) => match usage::save(db, &mut entry) {
                Ok(true) => saved(),
                Ok(false) => {}
                Err(e) => log::err(&format!("Failed to save usage stats: {e}")),
            },
            Ok(Job::Detail(build)) => {
                if config_at.elapsed() >= Duration::from_secs(5) {
                    (config, config_at) = (details::config(db), Instant::now());
                }
                if !config.enabled {
                    continue;
                }
                batch.push(details::record(&build(config.max_json), config.max_json));
                if batch.len() >= config.batch_size {
                    write(&mut batch, &config);
                    flush_at = None;
                } else if flush_at.is_none() {
                    flush_at = Some(Instant::now() + Duration::from_millis(config.flush_ms));
                }
            }
            Ok(Job::Flush(done)) => {
                write(&mut batch, &config);
                flush_at = None;
                let _ = done.send(());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                write(&mut batch, &config);
                flush_at = None;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                write(&mut batch, &config);
                return;
            }
        }
    }
}

impl Live {
    pub fn new(db: Arc<Db>) -> Self {
        let state = Arc::new(Mutex::new(State { by_model: js::empty(), by_account: js::empty(), names: js::empty(), ..State::default() }));
        let events = broadcast::channel(64).0;
        let (jobs, rx) = mpsc::channel();
        let rt = tokio::runtime::Handle::current();
        {
            let (db, state, events) = (db.clone(), state.clone(), events.clone());
            std::thread::spawn(move || {
                writer(&db, rx, || schedule(&state, &events, Kind::Update, &rt));
            });
        }
        Live { db, state, events, jobs }
    }

    fn changed(&self) {
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            schedule(&self.state, &self.events, Kind::Pending, &rt);
        }
    }

    /// `trackPendingRequest`
    pub fn track(&self, model: &str, provider: &str, connection: &str, started: bool, error: bool) {
        let account = if connection.is_empty() { "no-auth" } else { connection };
        let key = format!("{model} ({provider})");
        {
            let mut s = lock(&self.state);
            let by = if started { 1.0 } else { -1.0 };
            bump(&mut s.by_model, &key, by);
            let models = js::ensure_obj(&mut s.by_account, account);
            bump(models, &key, by);
            if models.as_object().is_some_and(|m| m.is_empty()) {
                s.by_account.del(account);
            }
            if started {
                s.deadlines.insert((account.to_owned(), key), Instant::now() + PENDING_TIMEOUT);
                if !std::mem::replace(&mut s.sweeping, true) {
                    self.sweep();
                }
            } else {
                s.deadlines.remove(&(account.to_owned(), key));
            }
            if !started && error {
                s.error_provider = provider.to_lowercase();
                s.error_at = js::now_ms();
            }
        }
        log::out(&format!(
            "[{}] [PENDING] {}{} | provider={provider} | model={model}",
            js::local_hms(),
            if started { "START" } else { "END" },
            if error { " (ERROR)" } else { "" },
        ));
        self.changed();
    }
    /// Requests that never reported their end stop counting after a minute.
    fn sweep(&self) {
        let (state, events) = (self.state.clone(), self.events.clone());
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        rt.clone().spawn(async move {
            loop {
                let next = {
                    let mut s = lock(&state);
                    let next = s.deadlines.values().min().copied();
                    s.sweeping = next.is_some();
                    next
                };
                let Some(next) = next else { return };
                tokio::time::sleep_until(next.into()).await;
                if expire(&mut lock(&state)) {
                    schedule(&state, &events, Kind::Pending, &rt);
                }
            }
        });
    }

    pub fn subscribe(&self) -> broadcast::Receiver<()> {
        self.events.subscribe()
    }
    pub fn pending(&self) -> Value {
        let s = lock(&self.state);
        obj! { "byModel": s.by_model.clone(), "byAccount": s.by_account.clone() }
    }
    pub fn error_provider(&self) -> String {
        let s = lock(&self.state);
        if js::now_ms() - s.error_at < ERROR_SHOWN_MS { s.error_provider.clone() } else { String::new() }
    }
    /// `getActiveRequests()`
    pub fn active(&self) -> Value {
        let names = (js::now_ms() - lock(&self.state).names_at >= NAMES_TTL_MS).then(|| usage::account_names(&self.db));
        let last = usage::latest(&self.db).unwrap_or_default();
        let mut s = lock(&self.state);
        if let Some(names) = names {
            (s.names, s.names_at) = (names, js::now_ms());
        }
        let shown = js::now_ms() - s.error_at < ERROR_SHOWN_MS;
        obj! {
            "activeRequests": usage::active(&s.by_account, &s.names, true),
            "recentRequests": usage::recent(&last),
            "errorProvider": if shown { s.error_provider.as_str() } else { "" },
            "pending": obj! { "byModel": s.by_model.clone(), "byAccount": s.by_account.clone() },
        }
    }

    /// Every entry gets a time of its own. Equal requests within the same
    /// millisecond would otherwise count as one.
    pub fn save_usage(&self, mut entry: Value) {
        static LAST: Mutex<i64> = Mutex::new(0);
        let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
        *last = js::now_ms().max(*last + 1);
        entry.set("timestamp", js::iso(*last));
        let _ = self.jobs.send(Job::Usage(entry));
    }
    /// `build` only runs when the inspector is on.
    pub fn save_detail(&self, build: impl FnOnce(usize) -> Value + Send + 'static) {
        let _ = self.jobs.send(Job::Detail(Box::new(build)));
    }
    /// Waits until everything queued so far is in the database.
    pub fn flush(&self) {
        let (tx, rx) = mpsc::channel();
        if self.jobs.send(Job::Flush(tx)).is_ok() {
            let _ = rx.recv_timeout(Duration::from_secs(5));
        }
    }
}
