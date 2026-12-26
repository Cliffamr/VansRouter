//! `/api/auth`: signing in with the password, and out (`src/lib/auth`).

use super::{stored_text, ok, refuse, Answer, Ask, Stop};
use crate::reply::Reply;
use crate::{guard, jwt};
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use vr_core::js::{self, J, Value};
use vr_core::obj;
use vr_store::settings;

const DAY: i64 = 24 * 60 * 60;
const TEN_MINUTES: i64 = 10 * 60;
const HINT: &str = "Forgot password? Use the VansRouter CLI on the host to set a new dashboard password.";
pub const WEAK: &str = "New password must be at least 12 characters and not a placeholder";
pub const OIDC_COOKIES: [&str; 3] = ["oidc_state", "oidc_nonce", "oidc_code_verifier"];

// ── passwords ───────────────────────────────────────────────────────────────

const USUAL: &str = "123456";
fn is_placeholder(password: &str) -> bool {
    const KNOWN: [&str; 6] = [USUAL, "change-me", "change-me-in-production", "change-me-to-a-long-random-secret", "password", "changeme"];
    KNOWN.contains(&js::trim(password).to_lowercase().as_str())
}
/// `isStrongInitialPassword(value)`
pub fn is_strong(password: &str) -> bool {
    js::len(js::trim(password)) >= 12 && !is_placeholder(password)
}
/// The password until one is chosen; `None` when the one that is set is too weak.
pub fn initial() -> Option<String> {
    let set = js::env("INITIAL_PASSWORD").map(|p| js::trim(&p).to_owned()).filter(|p| !p.is_empty());
    let Some(set) = set else { return Some(USUAL.into()) };
    // A build of the app always runs as production.
    let production = js::env("NODE_ENV").is_none_or(|v| v == "production");
    (!production || set == USUAL || is_strong(&set)).then_some(set)
}
pub fn hash(password: &str) -> Result<String, Stop> {
    // Longer ones are cut there, as Node does it.
    let bytes = js::to_utf8(password);
    bcrypt::hash(&bytes.as_bytes()[..bytes.len().min(72)], 10).map_err(|_| Stop::Node)
}
/// `bcrypt.compare(password, hash)`
pub fn matches(password: &str, hash: &str) -> bool {
    let bytes = js::to_utf8(password);
    hash.len() == 60 && bcrypt::verify(&bytes.as_bytes()[..bytes.len().min(72)], hash).unwrap_or(false)
}
/// `verifyDashboardPassword(password)`
pub fn is_password(ask: &Ask, password: &str) -> Result<bool, Stop> {
    let all = settings::get(&ask.app.db)?;
    Ok(!password.is_empty()
        && match all.g("password") {
            v if v.t() => matches(password, v.s()),
            _ => initial().is_some_and(|p| jwt::same(password.as_bytes(), p.as_bytes())),
        })
}

// ── those who guess ─────────────────────────────────────────────────────────

/// Failed attempts by address (`loginLimiter.js`).
#[derive(Default)]
pub struct Limiter(Mutex<HashMap<String, Attempts>>);
#[derive(Clone, Default)]
struct Attempts {
    fails: u32,
    until: i64,
    level: usize,
    last: i64,
}
impl Limiter {
    const FAILS: u32 = 5;
    const STEPS: [i64; 4] = [30_000, 120_000, 600_000, 1_800_000];
    const MEMORY: i64 = 60 * 60 * 1000;

    /// Seconds an address still has to wait.
    fn wait(&self, ip: &str, now: i64) -> Option<i64> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|_, a| now - a.last <= Self::MEMORY || now < a.until);
        all.get(ip).map(|a| a.until - now).filter(|ms| *ms > 0).map(|ms| (ms + 999) / 1000)
    }
    /// Attempts left after one more that failed.
    fn fail(&self, ip: &str, now: i64) -> u32 {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let a = all.entry(ip.to_owned()).or_default();
        a.fails += 1;
        a.last = now;
        if a.fails >= Self::FAILS {
            a.until = now + Self::STEPS[a.level.min(Self::STEPS.len() - 1)];
            a.level += 1;
            a.fails = 0;
        }
        Self::FAILS - a.fails
    }
    fn forget(&self, ip: &str) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(ip);
    }
}

// ── cookies ─────────────────────────────────────────────────────────────────

/// A cookie of the dashboard's own, only for this site and out of reach of scripts.
pub fn cookie(ask: &Ask, name: &str, value: &str, seconds: i64) -> (String, String) {
    let secure = js::env("AUTH_COOKIE_SECURE").as_deref() == Some("true") || ask.header("x-forwarded-proto") == "https";
    let expires = date(js::now_s() + seconds);
    let secure = if secure { "; Secure" } else { "" };
    ("set-cookie".into(), format!("{name}={}; Path=/; Expires={expires}; Max-Age={seconds}{secure}; HttpOnly; SameSite=lax", js::encode_uri_component(value)))
}
pub fn no_cookie(name: &str) -> (String, String) {
    ("set-cookie".into(), format!("{name}=; Path=/; Expires={}", date(0)))
}
pub fn date(seconds: i64) -> String {
    chrono::DateTime::from_timestamp(seconds, 0).unwrap_or_default().format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}
/// The cookie of somebody who signed in; `more`: what is known about them.
pub fn session(ask: &Ask, more: &Value) -> Result<(String, String), Stop> {
    let token = jwt::make(js::spread(&obj! { "authenticated": true }, more), DAY, &jwt::secret(&ask.app.data_dir));
    Ok(cookie(ask, "auth_token", &token.ok_or(Stop::Node)?, DAY))
}

// ── the calls ───────────────────────────────────────────────────────────────

fn is_tunnel(ask: &Ask, settings: &Value) -> Result<bool, Stop> {
    let host = ask.header("host").split(':').next().unwrap_or_default().to_lowercase();
    for key in ["tunnelUrl", "tailscaleUrl"] {
        let address = settings.g(key);
        if address.t() && url::Url::parse(address.s()).map_err(|_| Stop::Node)?.host_str().is_some_and(|h| h == host) {
            return Ok(true);
        }
    }
    Ok(false)
}
fn locked(seconds: i64) -> Answer {
    let why = format!("Too many failed attempts. Try again in {seconds}s. {HINT}");
    let mut reply = Reply::plain(429, &obj! { "error": why, "retryAfter": seconds, "resetHint": HINT });
    reply.headers.push(("retry-after".into(), seconds.to_string()));
    Ok(reply)
}
fn unstored(mut reply: Reply, cookies: Vec<(String, String)>) -> Answer {
    reply.headers.push(("cache-control".into(), "no-store".into()));
    reply.headers.extend(cookies);
    Ok(reply)
}
/// Never left to Node: it counts the attempts on its own.
pub fn login(ask: &Ask) -> Answer {
    let (ip, limiter) = (ask.header("x-9r-real-ip"), &ask.app.logins);
    if let Some(seconds) = limiter.wait(ip, js::now_ms()) {
        return locked(seconds);
    }
    let sent = match &ask.sent {
        Ok(Value::Null) => return refuse(500, "Cannot destructure property 'password' of '(intermediate value)' as it is null."),
        Ok(body) => body.g("password"),
        Err(why) => return refuse(500, why),
    };
    let Ok(settings) = settings::get(&ask.app.db) else { return refuse(500, "Failed to read settings") };
    let Ok(is_tunnel) = is_tunnel(ask, &settings) else { return refuse(500, "Invalid URL") };
    if is_tunnel && settings.g("tunnelDashboardAccess") != &Value::Bool(true) {
        return refuse(403, "Dashboard access via tunnel is disabled");
    }
    if settings.g("authMode") == "oidc" && super::oidc::is_configured(&settings) {
        return refuse(403, "Password login is disabled. Use OIDC sign in.");
    }
    let stored = settings.g("password");
    let first = initial();
    let good = if stored.t() {
        match sent {
            Value::String(password) => matches(password, stored.s()),
            other => return refuse(500, format!("Illegal arguments: {}, string", type_of(ask, other))),
        }
    } else {
        let Some(first) = &first else {
            return unstored(Reply::plain(503, &obj! { "error": "INITIAL_PASSWORD must be 123456 or a strong value before login" }), vec![]);
        };
        sent.is_string() && jwt::same(sent.s().as_bytes(), first.as_bytes())
    };
    if !good {
        let left = limiter.fail(ip, js::now_ms());
        if let Some(seconds) = limiter.wait(ip, js::now_ms()) {
            return locked(seconds);
        }
        let why = format!("Invalid password. {left} attempt(s) left before lockout.");
        return Ok(Reply::plain(401, &obj! { "error": why, "remainingBeforeLock": left }));
    }
    limiter.forget(ip);
    let must_change = !stored.t() && first.is_some_and(|p| is_placeholder(&p)) && !guard::is_local(&ask.headers);
    let pass = if must_change {
        let token = jwt::make(obj! { "scope": "password-change" }, TEN_MINUTES, &jwt::secret(&ask.app.data_dir));
        token.map(|t| cookie(ask, "password_change", &t, TEN_MINUTES))
    } else {
        session(ask, &js::empty()).ok()
    };
    let Some(pass) = pass else { return refuse(500, "No secret to sign the session with") };
    unstored(Reply::plain(200, &obj! { "success": true, "mustChangePassword": must_change }), vec![pass])
}
fn type_of(ask: &Ask, v: &Value) -> &'static str {
    match v {
        Value::Null if !ask.sent.as_ref().is_ok_and(|b| b.has("password")) => "undefined",
        Value::Number(_) => "number",
        Value::Bool(_) => "boolean",
        _ => "object",
    }
}

pub fn logout(_: &Ask) -> Answer {
    let gone = ["auth_token"].iter().chain(&OIDC_COOKIES).map(|name| no_cookie(name)).collect();
    unstored(Reply::plain(200, &obj! { "success": true }), gone)
}

pub fn reset_password(ask: &Ask) -> Answer {
    let Ok(body) = &ask.sent else { return refuse(400, "Invalid JSON body") };
    if !body.is_object() {
        return Err(Stop::Node);
    }
    let password = body.g("newPassword").s();
    if !is_strong(password) {
        return refuse(400, WEAK);
    }
    settings::update(&ask.app.db, &obj! { "password": hash(password)? })?;
    super::done()
}

pub fn status(ask: &Ask) -> Answer {
    let all = settings::get(&ask.app.db)?;
    let who = guard::session(ask.app, &ask.headers).unwrap_or_default();
    let known = |key: &str| js::trim(&if who.g(key).t() { js::to_string(who.g(key)) } else { String::new() }).to_owned();
    let (name, email, oidc) = (known("oidcName"), known("oidcEmail"), who.g("oidc").t());
    let text = |key: &str, usual: &str| stored_text(&all, key).map(|v| if v.is_empty() { usual.to_owned() } else { v.to_owned() });
    let some = |s: &str| if s.is_empty() { Value::Null } else { s.into() };
    let label = text("oidcLoginLabel", super::oidc::LABEL)?;
    let shown = [&*name, &*email, if oidc { "OIDC user" } else { "Password user" }].into_iter().find(|s| !s.is_empty());
    ok(&obj! {
        "requireLogin": all.g("requireLogin") != &Value::Bool(false),
        "authMode": text("authMode", "password")?,
        "oidcConfigured": super::oidc::is_configured(&all),
        "oidcLoginLabel": js::or(&js::trim(&label).into(), &super::oidc::LABEL.into()).clone(),
        "hasPassword": all.g("password").t(),
        "displayName": shown.unwrap_or_default(), "loginMethod": if oidc { "OIDC" } else { "Password" },
        "oidcName": some(&name), "oidcEmail": some(&email), "oidcLogin": oidc,
    })
}
/// Knows the secret only when it is in the environment.
pub fn check(ask: &Ask) -> Answer {
    let is_open = settings::get(&ask.app.db)?.g("requireLogin") == &Value::Bool(false);
    let has_secret = js::env("JWT_SECRET").is_some_and(|s| !s.is_empty());
    let known = is_open || (has_secret && guard::session(ask.app, &ask.headers).is_some());
    Ok(Reply::plain(if known { 200 } else { 401 }, &obj! { "authenticated": known }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_failures_lock_an_address() {
        let l = Limiter::default();
        let now = 1_800_000_000_000;
        assert_eq!((1..5).map(|_| l.fail("a", now)).collect::<Vec<_>>(), [4, 3, 2, 1]);
        assert_eq!((l.wait("a", now), l.fail("b", now)), (None, 4));
        l.fail("a", now);
        assert_eq!((l.wait("a", now), l.wait("a", now + 29_001), l.wait("a", now + 30_000)), (Some(30), Some(1), None));
        (0..5).for_each(|_| { l.fail("a", now + 30_000); });
        assert_eq!(l.wait("a", now + 30_000), Some(120));
        // Forgotten after an hour without a failure.
        assert_eq!(l.wait("a", now + 3_700_000), None);
        assert_eq!(l.fail("a", now + 3_700_000), 4);
    }
    #[test]
    fn passwords() {
        assert!(!is_strong("change-me-in-production") && !is_strong("           a") && !is_strong("pendek") && is_strong("kata-sandi-12"));
        // Made by bcryptjs.
        assert!(matches("kata-sandi é", "$2b$04$abcdefghijklmnopqrstuuE.jCbwPiH1mFdFxD.pmAtukq4is3DS."));
        let made = bcrypt::hash("é".repeat(40).as_bytes()[..72].to_vec(), 4).unwrap();
        assert!(matches(&"é".repeat(40), &made) && !matches("lain", &made) && !matches("lain", "bukan hash"));
    }
}
