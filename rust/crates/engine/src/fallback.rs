//! Port of `services/accountFallback.js`, `utils/circuitBreaker.js`,
//! `config/providerProfiles.js` and the retry table of
//! `config/runtimeConfig.js`: what to do after a failed request.

use crate::error::{classify429, ms_until_midnight_utc};
use std::collections::HashMap;
use std::sync::Mutex;
use vr_core::js::{self, *};
use vr_core::jsre;
use vr_core::tables::registry_entry;

pub const TRANSIENT_COOLDOWN_MS: f64 = 30_000.0;
pub const MAX_RATE_LIMIT_COOLDOWN_MS: f64 = 30.0 * 60_000.0;
const LONG: f64 = 120_000.0;
const SHORT: f64 = 5_000.0;
const VERIFICATION: f64 = 86_400_000.0;
const MAX_BACKOFF_LEVEL: f64 = 15.0;

// ── error rules ─────────────────────────────────────────────────────────────

/// Result of `checkFallbackError`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Verdict {
    /// Try the next account.
    pub fallback: bool,
    pub cooldown_ms: f64,
    pub backoff_level: Option<f64>,
    pub content_filter: Option<bool>,
    pub model_scoped: Option<bool>,
    /// The request itself was refused; another account will not help.
    pub request_scoped: bool,
}
enum Rule {
    Stop,
    Backoff,
    Cooldown(f64),
    ModelCooldown(f64),
}
/// In order; the first text found in the message wins.
const TEXT_RULES: &[(Option<&str>, &str, Rule)] = &[
    (None, "content-blocked", Rule::Stop),
    (None, "content_blocked", Rule::Stop),
    (None, "content exists risk", Rule::Stop),
    (None, "sensitive words detected", Rule::Stop),
    (None, "sensitive content", Rule::Stop),
    (None, "unapproved channel", Rule::Stop),
    (None, "illegal api invocation", Rule::Stop),
    (None, "insufficient credit", Rule::Backoff),
    (None, "credit balance is too low", Rule::Backoff),
    (Some("codex"), "model is not supported when using codex with a chatgpt account", Rule::Cooldown(MAX_RATE_LIMIT_COOLDOWN_MS)),
    (Some("codebuddy-intl"), "request illegal", Rule::Backoff),
    (Some("codebuddy-intl"), "conversation id missing", Rule::Backoff),
    (Some("nvidia"), "degraded", Rule::ModelCooldown(15.0 * 60_000.0)),
    (None, "no credentials", Rule::Cooldown(LONG)),
    (None, "request not allowed", Rule::Cooldown(SHORT)),
    (None, "improperly formed request", Rule::Cooldown(LONG)),
    (None, "validation_required", Rule::Cooldown(VERIFICATION)),
    (None, "verify your account", Rule::Cooldown(VERIFICATION)),
    (None, "rate limit", Rule::Backoff),
    (None, "too many requests", Rule::Backoff),
    (None, "quota exceeded", Rule::Backoff),
    (None, "capacity", Rule::Backoff),
    (None, "overloaded", Rule::Backoff),
];
/// `getQuotaCooldown(level)`
pub fn quota_cooldown(level: f64) -> f64 {
    js::min(2000.0 * 2f64.powf(js::max(0.0, level - 1.0)), 300_000.0)
}
/// `checkFallbackError(status, errorText, backoffLevel, provider)`
pub fn check(status: f64, text: &Value, level: f64, provider: &str) -> Verdict {
    let lower = match text {
        t if !t.t() => String::new(),
        Value::String(s) => s.to_lowercase(),
        v => stringify(v).to_lowercase(),
    };
    let backoff = || {
        let next = js::min(level + 1.0, MAX_BACKOFF_LEVEL);
        Verdict { fallback: true, cooldown_ms: quota_cooldown(next), backoff_level: Some(next), ..Default::default() }
    };
    let cooldown = |ms| Verdict { fallback: true, cooldown_ms: ms, ..Default::default() };
    for (only, needle, rule) in TEXT_RULES {
        if only.is_some_and(|p| p != provider) || !lower.contains(needle) {
            continue;
        }
        return match rule {
            Rule::Stop => Verdict { content_filter: Some(true), ..Default::default() },
            Rule::Backoff => backoff(),
            Rule::Cooldown(ms) => Verdict { model_scoped: Some(false), ..cooldown(*ms) },
            Rule::ModelCooldown(ms) => Verdict { model_scoped: Some(true), ..cooldown(*ms) },
        };
    }
    match status as i64 {
        401..=404 => cooldown(LONG),
        499 => Verdict::default(),
        429 => backoff(),
        400..=498 => Verdict { request_scoped: true, ..Default::default() },
        _ => cooldown(TRANSIENT_COOLDOWN_MS),
    }
}

// ── cooldown clocks on a connection ─────────────────────────────────────────

pub const MODEL_LOCK_PREFIX: &str = "modelLock_";
pub const MODEL_LOCK_ALL: &str = "modelLock___all";

pub fn model_lock_key(model: &str) -> String {
    if model.is_empty() { MODEL_LOCK_ALL.into() } else { format!("{MODEL_LOCK_PREFIX}{model}") }
}
fn until(v: &Value) -> Option<i64> {
    if v.t() { date_value(v) } else { None }
}
/// `isModelLockActive(connection, model)`
pub fn is_model_locked(connection: &Value, model: &str) -> bool {
    until(or(connection.g(&model_lock_key(model)), connection.g(MODEL_LOCK_ALL))).is_some_and(|t| t > now_ms())
}
/// `getEarliestModelLockUntil(connection)`
pub fn earliest_model_lock(connection: &Value) -> Option<String> {
    let now = now_ms();
    let locks = connection.as_object()?.iter().filter(|(k, _)| k.starts_with(MODEL_LOCK_PREFIX));
    locks.filter_map(|(_, v)| until(v)).filter(|t| *t > now).min().map(iso)
}
/// `buildModelLockUpdate(model, cooldownMs)`
pub fn model_lock_update(model: &str, cooldown_ms: f64) -> Value {
    let mut o = json!({});
    o.set(&model_lock_key(model), iso(now_ms() + cooldown_ms as i64));
    o
}
/// `formatRetryAfter(when)`
pub fn format_retry_after(when: &Value) -> String {
    if !when.t() {
        return String::new();
    }
    let Some(t) = date_value(when) else { return "reset after NaNs".into() };
    let left = t - now_ms();
    if left <= 0 {
        return "reset after 0s".into();
    }
    let total = (left as f64 / 1000.0).ceil() as i64;
    let (h, m, s) = (total / 3600, total % 3600 / 60, total % 60);
    let mut parts = vec![];
    if h > 0 {
        parts.push(format!("{h}h"));
    }
    if m > 0 {
        parts.push(format!("{m}m"));
    }
    if s > 0 || parts.is_empty() {
        parts.push(format!("{s}s"));
    }
    format!("reset after {}", parts.join(" "))
}

// ── quotas that reset at midnight UTC ───────────────────────────────────────

/// `isKimchiQuotaExhausted(provider, text)`
pub fn is_kimchi_exhausted(provider: &str, text: &str) -> bool {
    provider == "kimchi"
        && jsre!(
            r"credits?.{0,20}exhausted|quota.{0,20}exhausted|no remaining credits|insufficient[ _-]?credits|payment.{0,10}required|has exhausted its credits",
            "i"
        )
        .test(text)
}
fn midnight() -> i64 {
    let now = now_ms();
    now + ms_until_midnight_utc(now) as i64
}
/// `buildKimchiQuotaExhaustedUpdate()`
pub fn kimchi_exhausted_update() -> Value {
    let reset = iso(midnight());
    json!({
        "isActive": false, "rateLimitedUntil": reset, "testStatus": "quota_exhausted", "lastErrorType": "quota_exhausted", "errorCode": 402,
        "quotaExhaustedAt": iso_now(), "quotaResetsAt": reset,
    })
}
/// `detectDailyQuotaExhaustion(provider, text)`
pub fn is_daily_quota(provider: &str, text: &str) -> bool {
    !text.is_empty() && provider != "kimchi" && classify429(&text.into(), provider).0 == "daily_quota"
}
/// `buildDailyQuotaLockUpdate(model)`
pub fn daily_lock_update(model: &str) -> Value {
    if model.is_empty() {
        return json!({});
    }
    let now = now_ms();
    model_lock_update(model, js::max(ms_until_midnight_utc(now), 1000.0))
}

// ── retries on the same account ─────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Retry {
    pub attempts: u32,
    pub delay_ms: u64,
}
/// `DEFAULT_RETRY_CONFIG` merged with the provider's own table and capped by
/// `capRetryAttemptsByAccountCount`.
pub fn retry_for(status: u16, provider_retry: &Value, accounts: usize) -> Retry {
    let own = provider_retry.g(&status.to_string());
    let mut r = if provider_retry.has(&status.to_string()) {
        match own {
            Value::Number(_) => Retry { attempts: to_number(own) as u32, delay_ms: 2000 },
            Value::Null => Retry { attempts: 0, delay_ms: 2000 },
            v => Retry { attempts: v.g("attempts").num().unwrap_or(0.0) as u32, delay_ms: v.g("delayMs").num().unwrap_or(2000.0) as u64 },
        }
    } else {
        match status {
            502 => Retry { attempts: 3, delay_ms: 3000 },
            503 => Retry { attempts: 3, delay_ms: 2000 },
            504 => Retry { attempts: 2, delay_ms: 3000 },
            _ => Retry { attempts: 0, delay_ms: if status == 429 { 0 } else { 2000 } },
        }
    };
    if accounts >= 3 {
        r.attempts = r.attempts.min(if accounts >= 5 { 1 } else { 2 });
    }
    r
}

// ── circuit breaker ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Closed,
    Degraded,
    Open,
    HalfOpen,
}
impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Closed => "CLOSED",
            State::Degraded => "DEGRADED",
            State::Open => "OPEN",
            State::HalfOpen => "HALF_OPEN",
        }
    }
}
/// `class CircuitBreaker` with the options the gateway uses.
#[derive(Debug, Clone)]
pub struct Breaker {
    pub state: State,
    pub failures: u32,
    successes: u32,
    last_failure: Option<i64>,
    opened_at: Option<i64>,
    recent: Vec<i64>,
    half_open_left: u32,
    probe_cycles: u32,
    transitions: Vec<Value>,
    threshold: u32,
    window_ms: i64,
    reset_ms: i64,
    degraded_at: u32,
}
impl Breaker {
    pub fn new(threshold: u32, window_ms: i64, reset_ms: i64) -> Self {
        Breaker {
            state: State::Closed, failures: 0, successes: 0, last_failure: None, opened_at: None, recent: vec![], half_open_left: 0, probe_cycles: 0,
            transitions: vec![], threshold, window_ms, reset_ms, degraded_at: (threshold as f64 * 0.6).floor() as u32,
        }
    }
    fn go(&mut self, to: State) {
        self.transitions.push(json!({ "from": self.state.name(), "to": to.name(), "at": iso_now() }));
        if self.transitions.len() > 20 {
            self.transitions.remove(0);
        }
        self.state = to;
        match to {
            State::Open => {
                self.opened_at = Some(now_ms());
                self.half_open_left = 0;
            }
            State::HalfOpen => self.half_open_left = 1,
            State::Closed => {
                (self.failures, self.successes, self.probe_cycles, self.opened_at) = (0, 0, 0, None);
            }
            State::Degraded => {}
        }
    }
    fn timeout(&self) -> i64 {
        self.reset_ms * 2i64.pow((self.probe_cycles / 3).min(4))
    }
    pub fn can_execute(&mut self) -> bool {
        match self.state {
            State::Closed | State::Degraded => true,
            State::Open => {
                let now = now_ms();
                if now - self.opened_at.unwrap_or(now) < self.timeout() {
                    return false;
                }
                self.go(State::HalfOpen);
                true
            }
            State::HalfOpen => {
                let ok = self.half_open_left > 0;
                self.half_open_left = self.half_open_left.saturating_sub(1);
                ok
            }
        }
    }
    pub fn on_failure(&mut self) {
        let now = now_ms();
        self.failures += 1;
        self.last_failure = Some(now);
        self.recent.push(now);
        self.recent.retain(|t| *t >= now - self.window_ms);
        match self.state {
            State::HalfOpen => {
                self.probe_cycles += 1;
                self.go(State::Open);
            }
            State::Open => {}
            _ if self.recent.len() as u32 >= self.threshold => self.go(State::Open),
            State::Closed if self.recent.len() as u32 >= self.degraded_at => self.go(State::Degraded),
            _ => {}
        }
    }
    pub fn retry_after_ms(&self) -> i64 {
        match self.opened_at {
            Some(t) if self.state == State::Open => (self.timeout() - (now_ms() - t)).max(0),
            _ => 0,
        }
    }
    pub fn reset(&mut self) {
        self.go(State::Closed);
    }
    pub fn status(&self, name: &str) -> Value {
        json!({
            "name": name, "state": self.state.name(), "failureCount": self.failures, "successCount": self.successes, "lastFailureTime": self.last_failure,
            "retryAfterMs": self.retry_after_ms(), "openedAt": self.opened_at, "transitions": self.transitions[self.transitions.len().saturating_sub(5)..].to_vec(),
        })
    }
}
fn env_int(name: &str, default: i64) -> i64 {
    env(name).filter(|v| !v.is_empty()).map(|v| str_to_number(&v)).filter(|f| f.is_finite() && *f > 0.0).map_or(default, |f| f as i64)
}
/// `getProviderResilienceProfile(provider)`: threshold, window, cooldown.
pub fn resilience_profile(provider: &str) -> (u32, i64, i64) {
    let get = |kind: &str, d: (i64, i64, i64)| {
        let v = |part: &str, d| env_int(&format!("VANSROUTER_PROVIDER_FAILURE_{kind}_{part}"), d);
        (v("THRESHOLD", d.0) as u32, v("WINDOW_MS", d.1), v("COOLDOWN_MS", d.2))
    };
    if matches!(provider, "a6api" | "a6api-cli") {
        let (t, w, _) = get("A6API", (5, 30_000, 0));
        return (t, w, 3000);
    }
    let id = provider.to_lowercase();
    let category = registry_entry(&id).g("category").s();
    let oauth = matches!(category, "oauth");
    let apikey = matches!(category, "apikey");
    if oauth {
        get("OAUTH", (10, 900_000, 300_000))
    } else if !apikey && matches!(id.as_str(), "ollama" | "local" | "lmstudio" | "kobold") {
        get("LOCAL", (2, 300_000, 60_000))
    } else {
        get("APIKEY", (5, 30_000, 30_000))
    }
}

/// Breakers by `provider:proxyHash` and the failure de-duplication clock.
#[derive(Default)]
pub struct Breakers {
    map: Mutex<HashMap<String, Breaker>>,
    seen: Mutex<HashMap<String, i64>>,
}
impl Breakers {
    /// `isProviderInCooldown(provider, proxyHash)`
    pub fn blocked(&self, provider: &str, proxy: &str) -> bool {
        self.map.lock().unwrap().get_mut(&format!("{provider}:{proxy}")).is_some_and(|b| !b.can_execute())
    }
    /// `isProviderFullyBlocked(provider)`
    pub fn fully_blocked(&self, provider: &str) -> bool {
        let (mut map, prefix) = (self.map.lock().unwrap(), format!("{provider}:"));
        let mut any = false;
        for (_, b) in map.iter_mut().filter(|(k, _)| k.as_str() == provider || k.starts_with(&prefix)) {
            any = true;
            if b.can_execute() {
                return false;
            }
        }
        any
    }
    /// `getProviderShortestCooldownMs(provider)`
    pub fn shortest_cooldown_ms(&self, provider: &str) -> i64 {
        let (mut map, prefix) = (self.map.lock().unwrap(), format!("{provider}:"));
        let of = map.iter_mut().filter(|(k, _)| k.as_str() == provider || k.starts_with(&prefix));
        of.filter_map(|(_, b)| if b.can_execute() { None } else { Some(b.retry_after_ms()).filter(|r| *r > 0) }).min().unwrap_or(0)
    }
    /// `recordProviderFailure(…)`: the number of failures when this one opened
    /// the breaker.
    pub fn record_failure(&self, provider: &str, status: u16, text: &str, connection: &str, proxy: &str) -> Option<u32> {
        if provider.is_empty() {
            return None;
        }
        if !connection.is_empty() {
            let (mut seen, now) = (self.seen.lock().unwrap(), now_ms());
            let key = format!("{provider}:{proxy}:{connection}");
            if seen.get(&key).is_some_and(|t| now - t < 5000) {
                return None;
            }
            if seen.len() >= 10_000 {
                seen.retain(|_, t| now - *t < 5000);
            }
            seen.insert(key, now);
        }
        if !matches!(status, 408 | 500 | 502 | 503 | 504 | 520 | 524) || check(status as f64, &text.into(), 0.0, "").content_filter == Some(true) {
            return None;
        }
        let (threshold, window, reset) = resilience_profile(provider);
        let mut map = self.map.lock().unwrap();
        let b = map.entry(format!("{provider}:{proxy}")).or_insert_with(|| Breaker::new(threshold, window, reset));
        if !b.can_execute() {
            return None;
        }
        b.on_failure();
        (!b.can_execute()).then_some(b.failures)
    }
    /// `clearProviderFailure(provider, proxyHash)`
    pub fn clear(&self, provider: &str, proxy: &str) {
        self.reset(&format!("{provider}:{proxy}"));
    }
    /// `resetCircuitBreaker(name)`
    pub fn reset(&self, name: &str) {
        if let Some(b) = self.map.lock().unwrap().get_mut(name) {
            b.reset();
        }
    }
    pub fn statuses(&self) -> Vec<Value> {
        self.map.lock().unwrap().iter().map(|(k, b)| b.status(k)).collect()
    }
}
