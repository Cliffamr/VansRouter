//! Trying out a proxy before it is used (`src/lib/network/proxyTest.js`).

use super::{ok, refuse, Answer, Ask};
use crate::state::App;
use crate::http::Failed;
use crate::reply::Reply;
use std::time::{Duration, Instant};
use vr_core::js::{self, J, Value};
use vr_core::obj;

const USUAL: &str = "https://google.com/";

/// `testProxyUrl({ proxyUrl, testUrl, timeoutMs })`
pub async fn test(app: &App, proxy: &Value, target: &Value, limit: &Value) -> Value {
    let text = |v: &Value| if v.is_null() { String::new() } else { js::trim(&js::to_string(v)).to_owned() };
    let (proxy, target) = (text(proxy), Some(text(target)).filter(|t| !t.is_empty()).unwrap_or_else(|| USUAL.into()));
    let failed = |status: u16, why: String| obj! { "ok": false, "status": status, "error": why };
    if proxy.is_empty() {
        return failed(400, "proxyUrl is required".into());
    }
    match url::Url::parse(&proxy) {
        Err(_) => return failed(400, "Invalid proxy URL: Invalid URL".into()),
        Ok(u) if !matches!(u.scheme(), "http" | "https" | "socks" | "socks5") => {
            return failed(400, "Invalid proxy URL: Invalid URL protocol: the URL must start with `http:` or `https:`.".into());
        }
        Ok(_) => {}
    }
    let limit = Some(js::to_number(limit)).filter(|n| n.is_finite() && *n > 0.0).map_or(8000.0, |n| n.min(30_000.0));
    let begun = Instant::now();
    let work = app.http.head_through(&proxy, &target);
    match tokio::time::timeout(Duration::from_millis(limit as u64), work).await {
        Err(_) => failed(500, "Proxy test timed out".into()),
        Ok(Err(e)) => failed(500, words(&e)),
        Ok(Ok(status)) => obj! {
            "ok": status.is_success(), "status": status.as_u16(), "statusText": status.canonical_reason().unwrap_or_default(),
            "url": target, "elapsedMs": begun.elapsed().as_millis() as i64,
        },
    }
}
/// `getErrorMessage(err)`
fn words(e: &Failed) -> String {
    match e.cause.as_deref().map(|c| c.split_once(": ").unwrap_or(("", c))) {
        Some((code, why)) if !code.is_empty() => format!("{}: {why} ({code})", e.message),
        Some((_, why)) => format!("{}: {why}", e.message),
        None => e.message.clone(),
    }
}

pub async fn proxy(ask: &Ask<'_>) -> Answer {
    let result = test(ask.app, ask.body.g("proxyUrl"), ask.body.g("testUrl"), ask.body.g("timeoutMs")).await;
    if result.g("ok").t() {
        return ok(&result);
    }
    let why = js::or(result.g("error"), &"Proxy test failed".into()).clone();
    match result.g("status").as_i64() {
        Some(status) => Ok(Reply::plain(status as u16, &obj! { "ok": false, "error": why })),
        None => refuse(500, why.s()),
    }
}
