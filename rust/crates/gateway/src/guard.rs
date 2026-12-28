//! Who is asking, and whether they may use the models or the dashboard: what
//! `custom-server.js` reads from the socket, and `src/dashboardGuard.js`.

use crate::reply::Reply;
use crate::state::{blocking, App, Client};
use crate::{auth, jwt, log};
use axum::http::header::HeaderMap;
use axum::http::{HeaderValue, Method, Uri};
use std::net::IpAddr;
use vr_core::js::{self, J, Value};
use vr_core::{jsre, obj};
use vr_store::settings;

/// Headers as an object: lower-case names, repeated ones joined.
pub fn object(headers: &HeaderMap) -> Value {
    let mut out = serde_json::Map::new();
    for name in headers.keys() {
        out.insert(name.as_str().into(), get(headers, name.as_str()).into());
    }
    Value::Object(out)
}
fn get(headers: &HeaderMap, name: &str) -> String {
    let mut all = headers.get_all(name).iter().map(crate::node::text);
    // Node keeps the first of these.
    if matches!(name, "authorization" | "content-type" | "host" | "user-agent") {
        return all.next().unwrap_or_default();
    }
    all.collect::<Vec<_>>().join(if name == "cookie" { "; " } else { ", " })
}

/// Replaces what the client says about its address by what the socket says.
/// Only a reverse proxy on this machine is believed.
pub fn identify(headers: &mut HeaderMap, peer: IpAddr) {
    let (real, chain) = (get(headers, "x-real-ip"), get(headers, "x-forwarded-for"));
    let claimed = if real.is_empty() { js::trim(chain.split(',').next().unwrap_or_default()).to_owned() } else { real.clone() };
    let socket = peer.to_string();
    let believed = is_loopback(&socket) && !claimed.is_empty();
    for name in ["x-9r-front-token", "x-9r-real-ip", "x-forwarded-for", "x-9r-via-proxy", "x-9r-peer-token"] {
        headers.remove(name);
    }
    if let Ok(ip) = HeaderValue::from_str(if believed { &claimed } else { &socket }) {
        headers.insert("x-9r-real-ip", ip);
    }
    if !real.is_empty() || !chain.is_empty() {
        headers.insert("x-9r-via-proxy", HeaderValue::from_static("1"));
    }
}

/// Checks the client's API key when one is required, and remembers it.
/// `trusting`: requests of this gateway's own tools need none. `loud`: with a line
/// in the log for a refusal.
pub fn admit(app: &App, settings: &Value, client: &mut Client, trusting: bool, loud: bool) -> Result<(), Reply> {
    client.api_key = auth::api_key(&client.headers).to_owned();
    if !settings.g("requireApiKey").t() || (trusting && auth::trusted(&app.data_dir, &client.headers) == Some(true)) {
        return Ok(());
    }
    if !client.api_key.is_empty() {
        client.key = blocking(|| vr_store::keys::validate(&app.db, &client.api_key)).ok().flatten().unwrap_or_default();
    }
    if client.key.t() {
        return Ok(());
    }
    let why = if client.api_key.is_empty() { "Missing API key" } else { "Invalid API key" };
    if loud {
        log::warn("AUTH", format!("{why} (requireApiKey=true)"));
    }
    Err(Reply::error(401, why, &vec![]))
}

/// `isLoopbackHostname(normalizeHostname(host))`
fn is_loopback(host: &str) -> bool {
    let host = js::trim(host).to_lowercase();
    let name = match host.strip_prefix('[').and_then(|h| h.split_once(']')) {
        Some((inner, _)) if !inner.is_empty() => inner,
        _ if host.matches(':').count() > 1 => &host,
        _ => host.split(':').next().unwrap_or_default(),
    };
    matches!(name.strip_prefix("::ffff:").unwrap_or(name), "localhost" | "127.0.0.1" | "::1")
}
/// `isLocalRequest(request)`
pub fn is_local(headers: &HeaderMap) -> bool {
    let origin = get(headers, "origin");
    get(headers, "x-9r-via-proxy").is_empty()
        && is_loopback(&get(headers, "x-9r-real-ip"))
        && (origin.is_empty() || url::Url::parse(&origin).is_ok_and(|u| is_loopback(u.host_str().unwrap_or_default())))
}
fn api_key(headers: &HeaderMap, uri: &Uri) -> String {
    if let Some(key) = get(headers, "authorization").strip_prefix("Bearer ") {
        return key.to_owned();
    }
    let sent = [get(headers, "x-api-key"), get(headers, "x-goog-api-key")].into_iter().find(|k| !k.is_empty());
    let query = || url::form_urlencoded::parse(uri.query()?.as_bytes()).find(|(k, _)| k == "key").map(|(_, v)| v.into_owned());
    sent.or_else(query).unwrap_or_default()
}

/// What `proxy(request)` says to a request.
pub enum Door {
    Open,
    Shut(Reply),
    /// Only Node can tell.
    Unknown,
}
fn shut(status: u16, why: &str) -> Door {
    Door::Shut(Reply::plain(status, &obj! { "error": why }))
}
/// Next gives other spellings of an address another meaning before it asks.
fn is_usual(path: &str) -> bool {
    path.starts_with('/') && path[1..].split('/').all(|p| !matches!(p, "" | "." | "..") && !p.contains('\\') && !p.to_ascii_lowercase().contains("%2e"))
}

/// What follows the source of a rewrite in `next.config.mjs`; Next takes those in
/// any case.
pub fn rewritten<'a>(path: &'a str, source: &str) -> Option<&'a str> {
    let (start, rest) = path.split_at_checked(source.len())?;
    (start.eq_ignore_ascii_case(source) && (rest.is_empty() || rest.starts_with('/'))).then_some(rest)
}
/// `isPublicLlmApi(pathname)`
pub fn is_for_models(path: &str) -> bool {
    let is_route = |p: &str| path.strip_prefix(p).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    ["/api/v1", "/api/v1beta"].iter().any(|p| is_route(p)) || ["/v1", "/v1beta", "/codex", "/responses", "/systemone"].iter().any(|p| rewritten(path, p).is_some())
}
/// `canAccessPublicLlmApi(request)`. `goes_on`: Node checks again and writes down
/// who came in.
pub fn models(app: &App, settings: &Value, headers: &HeaderMap, uri: &Uri, goes_on: bool) -> Door {
    let (path, host) = (uri.path(), get(headers, "host"));
    let note = |how: String| log::out(&format!("[dashboardGuard] {path} public LLM {how}"));
    let let_in = |how: String| {
        if !goes_on {
            note(format!("allowed {how}"));
        }
        Door::Open
    };
    let Some(trusted) = auth::trusted(&app.data_dir, &object(headers)) else { return Door::Unknown };
    if is_local(headers) {
        let is_told = js::env("DEBUG_AUTH").is_some_and(|v| !v.is_empty());
        return if is_told { let_in(format!("(local=true, host={host})")) } else { Door::Open };
    }
    if trusted {
        return let_in(format!("via CLI token (host={host})"));
    }
    let key = api_key(headers, uri);
    let known = if key.is_empty() { None } else { blocking(|| vr_store::keys::validate(&app.db, &key)).ok().flatten() };
    if let Some(record) = known {
        return let_in(format!("via API key (host={host}, keyId={})", js::head(record.g("id").s(), 8)));
    }
    let (needs_key, is_open) = (settings.opt("requireApiKey"), settings.opt("allowRemoteNoApiKey"));
    let is_open_to_all = needs_key != Some(&Value::Bool(true)) && is_open == Some(&Value::Bool(true));
    let is_ours = is_open_to_all && !goes_on || !is_open_to_all && is_usual(path);
    if !key.is_empty() && is_ours {
        note(format!("blocked: API key provided but invalid (host={host}, masked={}...)", js::head(&key, 8)));
    }
    if is_open_to_all {
        return Door::Open;
    }
    if !is_ours {
        return Door::Unknown;
    }
    note(format!("blocked: remote API key required (host={host}, requireApiKey={}, allowRemoteNoApiKey={})", js::opt_to_string(needs_key), js::opt_to_string(is_open)));
    let mut reply = Reply::plain(401, &obj! { "error": "API key required for remote API access" });
    reply.headers.push(("access-control-allow-origin".into(), "*".into()));
    Door::Shut(reply)
}

// ── the dashboard ───────────────────────────────────────────────────────────

/// A cookie by its name; the last one counts.
pub fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let all = get(headers, "cookie");
    let own = |c: &str| js::percent_decode(c.trim_start_matches(' ').strip_prefix(name)?.strip_prefix('=')?).into();
    all.split(';').filter_map(own).filter_map(|v: Vec<u8>| String::from_utf8(v).ok()).last()
}
fn signed(app: &App, headers: &HeaderMap, name: &str) -> Option<Value> {
    let token = cookie(headers, name).filter(|t| !t.is_empty())?;
    jwt::read(&token, &jwt::secret(&app.data_dir), js::now_s() as f64)
}
/// What is known about somebody who signed in.
pub fn session(app: &App, headers: &HeaderMap) -> Option<Value> {
    signed(app, headers, "auth_token").filter(is_session)
}
fn is_session(claims: &Value) -> bool {
    claims.g("authenticated") == &Value::Bool(true)
}
/// Whether a cookie holds a session of our own that is not read here: a token of
/// another kind, or one written in an odd way.
fn has_odd_token(app: &App, headers: &HeaderMap) -> bool {
    if session(app, headers).is_some() {
        return false;
    }
    let (all, secret, now) = (get(headers, "cookie"), jwt::secret(&app.data_dir), js::now_s() as f64);
    let texts = all.split(';').filter_map(|c| c.split_once('=')).filter_map(|(_, t)| String::from_utf8(js::percent_decode(t)).ok());
    texts.into_iter().any(|t: String| {
        let token = t.trim_matches([' ', '"', '=']);
        let is_no_session = jwt::read(token, &secret, now).is_some_and(|c| !is_session(&c));
        !is_no_session && jwt::is_ours(token, &secret) && !jwt::has_ended(token, now)
    })
}
/// Whether this is somebody who has to choose a password first.
pub fn may_change_password(app: &App, headers: &HeaderMap) -> bool {
    signed(app, headers, "password_change").is_some_and(|c| c.g("scope") == "password-change")
}
/// A tool of this gateway's own.
pub fn is_own_tool(app: &App, headers: &HeaderMap) -> bool {
    auth::trusted(&app.data_dir, &object(headers)) == Some(true)
}
/// `isAuthenticated(request)`, or a tool of this gateway's own.
pub fn may_use_dashboard(app: &App, headers: &HeaderMap) -> bool {
    session(app, headers).is_some()
        || is_own_tool(app, headers)
        || blocking(|| settings::get(&app.db)).is_ok_and(|s| s.g("requireLogin") == &Value::Bool(false))
}

/// `LOCAL_ONLY_PATHS`: what starts programs or gives away secrets of this machine.
const LOCAL_ONLY: [&str; 16] = [
    "/api/cli-tools/cowork-settings", "/api/cli-tools/antigravity-mitm", "/api/mcp/",
    "/api/tunnel/tailscale-install", "/api/tunnel/tailscale-enable", "/api/tunnel/tailscale-disable", "/api/tunnel/tailscale-check",
    "/api/tunnel/enable", "/api/tunnel/disable",
    "/api/oauth/cursor/auto-import", "/api/oauth/kiro/auto-import", "/api/oauth/zed/auto-import",
    "/api/auth/reset-password", "/api/headroom/start", "/api/headroom/stop", "/api/headroom/proxy",
];
/// `ALWAYS_PROTECTED`: not without a login, even when none is required.
const SIGNED_ONLY: [&str; 7] = [
    "/api/shutdown", "/api/settings/database", "/api/version/shutdown", "/api/version/update",
    "/api/oauth/cursor/auto-import", "/api/oauth/kiro/auto-import", "/api/oauth/zed/auto-import",
];
/// `PUBLIC_API_PATHS`
const FOR_ALL: [&str; 10] = [
    "/api/health", "/api/ready", "/api/init", "/api/locale", "/api/auth/login", "/api/auth/logout", "/api/auth/status", "/api/auth/oidc",
    "/api/version", "/api/settings/require-login",
];
/// `isHeadroomReadOnlyRequest(request, pathname)`
fn only_looks_at_headroom(method: &Method, path: &str) -> bool {
    const PAGES: [&str; 6] = ["dashboard", "health", "stats", "stats-lifetime", "stats-history", "transformations/feed"];
    let Some(page) = path.strip_prefix("/api/headroom/proxy/").filter(|_| matches!(*method, Method::GET | Method::HEAD)) else { return false };
    let is_file = |rest: &str| rest.split('/').all(|p| jsre!(r"^[A-Za-z0-9_-][A-Za-z0-9._-]*$").test(p));
    PAGES.contains(&page) || page.strip_prefix("dashboard/static/").is_some_and(is_file)
}
/// `proxy(request)` for the dashboard's calls.
pub fn dashboard(app: &App, method: &Method, path: &str, headers: &HeaderMap) -> Door {
    let Some(is_tool) = auth::trusted(&app.data_dir, &object(headers)) else { return Door::Unknown };
    let is_signed = || session(app, headers).is_some();
    let is_known = || is_tool || is_signed() || blocking(|| settings::get(&app.db)).is_ok_and(|s| s.g("requireLogin") == &Value::Bool(false));
    let refuse = |status: u16, how: Option<String>, why: &str| {
        if !is_usual(path) || has_odd_token(app, headers) {
            return Door::Unknown;
        }
        if let Some(how) = how {
            log::out(&format!("[dashboardGuard] {path} blocked: {how}"));
        }
        shut(status, why)
    };
    let host = || get(headers, "host");
    if LOCAL_ONLY.iter().any(|p| path.starts_with(p)) && !(only_looks_at_headroom(method, path) && is_signed()) && !is_tool && !(is_local(headers) && is_known()) {
        let ip = Some(get(headers, "x-9r-real-ip")).filter(|ip| !ip.is_empty()).unwrap_or_else(|| "unknown".into());
        return refuse(403, Some(format!("local-only route (host={}, ip={ip})", host())), "Local only: CLI token required");
    }
    if SIGNED_ONLY.iter().any(|p| path.starts_with(p)) {
        return if is_tool || is_signed() { Door::Open } else { refuse(401, None, "Unauthorized") };
    }
    if FOR_ALL.iter().any(|p| path.strip_prefix(p).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))) || is_known() {
        return Door::Open;
    }
    if method == Method::PATCH && path == "/api/settings" && may_change_password(app, headers) {
        return Door::Open;
    }
    refuse(401, Some(format!("not authenticated (host={})", host())), "Unauthorized")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_session(token: &str, secret: &[u8], now: f64) -> bool {
        jwt::read(token, secret, now).is_some_and(|c| super::is_session(&c))
    }

    fn seen(peer: &str, sent: &[(&'static str, &'static str)]) -> (String, bool, bool) {
        let mut h = HeaderMap::new();
        for (k, v) in sent {
            h.append(*k, HeaderValue::from_static(v));
        }
        identify(&mut h, peer.parse().unwrap());
        (get(&h, "x-9r-real-ip"), h.contains_key("x-9r-via-proxy"), is_local(&h))
    }
    #[test]
    fn only_a_local_proxy_is_believed() {
        assert_eq!(seen("127.0.0.1", &[]), ("127.0.0.1".into(), false, true));
        assert_eq!(seen("8.8.8.8", &[("x-real-ip", "127.0.0.1")]), ("8.8.8.8".into(), true, false));
        assert_eq!(seen("8.8.8.8", &[("x-9r-real-ip", "127.0.0.1")]), ("8.8.8.8".into(), false, false));
        assert_eq!(seen("127.0.0.1", &[("x-forwarded-for", " 1.2.3.4 , 5.6.7.8")]), ("1.2.3.4".into(), true, false));
        assert_eq!(seen("127.0.0.1", &[("x-forwarded-for", "127.0.0.1")]), ("127.0.0.1".into(), true, false));
        assert_eq!(seen("::ffff:127.0.0.1", &[]).2, true);
        assert_eq!(seen("127.0.0.1", &[("origin", "https://evil.example")]).2, false);
        assert_eq!(seen("127.0.0.1", &[("origin", "http://localhost:3000")]).2, true);
        assert_eq!(seen("127.0.0.1", &[("origin", "null")]).2, false);
    }

    #[test]
    fn every_way_to_a_model_is_guarded() {
        for path in ["/v1", "/v1/models", "/V1/chat/completions", "/v1beta", "/V1Beta/models", "/codex/x", "/CODEX/x", "/responses", "/Responses", "/systemone", "/SYSTEMONE", "/api/v1", "/api/v1beta/models"] {
            assert!(is_for_models(path), "{path}");
        }
        // Next knows its own routes in one case only.
        for path in ["/", "/v", "/v2", "/v1x", "/responsesx", "/api/V1/models", "/API/v1", "/api/v2", "/api/responses", "/dashboard", "/\u{e9}v1"] {
            assert!(!is_for_models(path), "{path}");
        }
    }

    #[test]
    fn a_session_is_one_that_was_signed_here() {
        let now = 1_800_000_000.0;
        let token = |header: &str, claims: &str, secret: &str| {
            let signed = format!("{}.{}", js::b64url(header), js::b64url(claims));
            format!("{signed}.{}", js::b64url(js::hmac_sha256(secret.as_bytes(), signed.as_bytes())))
        };
        let (header, claims) = (r#"{"alg":"HS256"}"#, r#"{"authenticated":true,"iat":1799999000,"exp":1800000001}"#);
        let good = token(header, claims, "secret");
        assert!(is_session(&good, b"secret", now));
        assert!(!is_session(&good, b"other", now));
        assert!(!is_session(&good, b"secret", now + 1.0));
        assert!(!is_session(&token(header, claims, ""), b"", now));
        for bad in ["", ".", "..", "a.b", "a.b.c", &good[..good.len() - 1], &format!("{good}A"), &format!("{good}="), &format!("{good}.")] {
            assert!(!is_session(bad, b"secret", now), "{bad}");
        }
        // Another claim under the same signature.
        let other = token(header, &claims.replace("1800000001", "1900000000"), "x");
        let (parts, of): (Vec<&str>, Vec<&str>) = (good.split('.').collect(), other.split('.').collect());
        assert!(!is_session(&format!("{}.{}.{}", parts[0], of[1], parts[2]), b"secret", now));
        for claims in [
            "{}",
            "[]",
            "null",
            r#"{"authenticated":true}"#,
            r#"{"authenticated":true,"exp":"1900000000"}"#,
            r#"{"authenticated":true,"exp":1900000000,"nbf":1800000001}"#,
            r#"{"authenticated":true,"exp":1900000000,"nbf":"1"}"#,
            r#"{"authenticated":true,"exp":1900000000,"iat":"1"}"#,
            r#"{"scope":"password-change","exp":1900000000}"#,
        ] {
            assert!(!is_session(&token(header, claims, "secret"), b"secret", now), "{claims}");
        }
        for header in ["{}", r#"{"alg":"none"}"#, r#"{"alg":"HS512"}"#, r#"{"alg":"HS256","crit":["b64"],"b64":false}"#] {
            assert!(!is_session(&token(header, claims, "secret"), b"secret", now), "{header}");
        }
        assert!(is_session(&token(header, r#"{"authenticated":true,"exp":1900000000,"nbf":1799999999}"#, "secret"), b"secret", now));
    }
}
