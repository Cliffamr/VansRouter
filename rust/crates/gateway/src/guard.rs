//! Who is asking, and whether they may use the models or the dashboard: what
//! `custom-server.js` reads from the socket, and `src/dashboardGuard.js`.

use crate::reply::Reply;
use crate::state::{blocking, App, Client};
use crate::{auth, log};
use axum::http::header::HeaderMap;
use axum::http::{HeaderValue, Uri};
use std::net::IpAddr;
use std::path::Path;
use vr_core::js::{self, J, Value};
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
fn is_local(headers: &HeaderMap) -> bool {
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

/// `canAccessPublicLlmApi(request)`. What is refused here goes to Node, which
/// checks again, writes the log line and answers.
pub fn may_use_models(app: &App, settings: &Value, headers: &HeaderMap, uri: &Uri) -> bool {
    let (path, host) = (uri.path(), get(headers, "host"));
    // `None`: only Node knows the token.
    let Some(trusted) = auth::trusted(&app.data_dir, &object(headers)) else { return false };
    if is_local(headers) {
        if js::env("DEBUG_AUTH").is_some_and(|v| !v.is_empty()) {
            log::out(&format!("[dashboardGuard] {path} public LLM allowed (local=true, host={host})"));
        }
        return true;
    }
    if trusted {
        log::out(&format!("[dashboardGuard] {path} public LLM allowed via CLI token (host={host})"));
        return true;
    }
    let key = api_key(headers, uri);
    let known = if key.is_empty() { None } else { blocking(|| vr_store::keys::validate(&app.db, &key)).ok().flatten() };
    if let Some(record) = known {
        let id = js::head(record.g("id").s(), 8).into_owned();
        log::out(&format!("[dashboardGuard] {path} public LLM allowed via API key (host={host}, keyId={id})"));
        return true;
    }
    let open = settings.g("requireApiKey") != &Value::Bool(true) && settings.g("allowRemoteNoApiKey") == &Value::Bool(true);
    if open && !key.is_empty() {
        let masked = js::head(&key, 8);
        log::out(&format!("[dashboardGuard] {path} public LLM blocked: API key provided but invalid (host={host}, masked={masked}...)"));
    }
    open
}

// ── the dashboard ───────────────────────────────────────────────────────────

/// Whether a token is one the dashboard made for somebody who signed in
/// (`verifyDashboardAuthToken`), and still good.
fn is_session(token: &str, secret: &[u8], now: f64) -> bool {
    let Some((signed, signature)) = token.rsplit_once('.') else { return false };
    let Some((header, claims)) = signed.split_once('.') else { return false };
    let own = js::hmac_sha256(secret, signed.as_bytes());
    // Every byte is compared, so the time taken says nothing.
    let is_ours = js::b64url_decode(signature).is_some_and(|s| s.len() == own.len() && s.iter().zip(own).fold(0, |d, (a, b)| d | (a ^ b)) == 0);
    let json = |part: &str| js::b64url_decode(part).and_then(|b| js::parse_bytes(&b).ok()).filter(Value::is_object).unwrap_or_default();
    if secret.is_empty() || !is_ours {
        return false;
    }
    let (header, claims) = (json(header), json(claims));
    header.g("alg") == "HS256"
        && !header.has("crit")
        && claims.g("authenticated") == &Value::Bool(true)
        && (!claims.has("iat") || claims.g("iat").num().is_some())
        && claims.g("exp").num().is_some_and(|t| t > now)
        && (!claims.has("nbf") || claims.g("nbf").num().is_some_and(|t| t <= now))
}
/// The secret behind those tokens. Node makes one when there is none yet.
fn session_secret(data_dir: &Path) -> Vec<u8> {
    let own = js::env("JWT_SECRET").filter(|s| !s.is_empty());
    own.or_else(|| std::fs::read_to_string(data_dir.join("jwt-secret")).ok().map(|s| js::trim(&s).to_owned())).unwrap_or_default().into_bytes()
}
/// `isAuthenticated(request)`, or a tool of this gateway's own. Who is refused
/// here goes to Node, which checks again.
pub fn may_use_dashboard(app: &App, headers: &HeaderMap) -> bool {
    let cookies = get(headers, "cookie");
    // The last one of a name counts.
    let token = cookies.split(';').filter_map(|c| js::trim(c).strip_prefix("auth_token=")).last();
    token.is_some_and(|t| is_session(t, &session_secret(&app.data_dir), js::now_s() as f64))
        || auth::trusted(&app.data_dir, &object(headers)) == Some(true)
        || blocking(|| settings::get(&app.db)).is_ok_and(|s| s.g("requireLogin") == &Value::Bool(false))
}

#[cfg(test)]
mod tests {
    use super::*;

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
