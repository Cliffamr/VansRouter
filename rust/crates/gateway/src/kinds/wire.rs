//! Talking to providers, for the endpoints besides chat.

use super::{fault, Fault};
use crate::executor::Upstream;
use crate::http::{self, Call, Failed, Headers, Route, SILENCE};
use crate::state::App;
use bytes::Bytes;
use std::future::Future;
use std::time::Duration;
use tokio::time::Instant;
use vr_core::js::{self, J, Value};
use vr_engine::error::{self, format_provider_error};

/// `fetch(url, …)`: directly, or through the proxy of the environment.
pub async fn send(app: &App, call: Call<'_>) -> Result<Upstream, Failed> {
    let url = call.url.to_owned();
    match tokio::time::timeout(SILENCE, app.http.fetch(call)).await {
        Ok(answer) => Ok(Upstream::new(answer?, &url)),
        Err(_) => Err(Failed { message: "fetch failed".into(), cause: Some("UND_ERR_HEADERS_TIMEOUT: Headers Timeout Error".into()) }),
    }
}
pub async fn post(app: &App, url: &str, headers: Headers, body: &Value) -> Result<Upstream, Failed> {
    send(app, Call::post(url, headers, text(body), &Route::default())).await
}
pub fn text(body: &Value) -> Bytes {
    js::to_utf8(&js::stringify(body)).into_owned().into()
}
/// `fetch(url)` with an address out of somebody's answer.
pub async fn get(app: &App, url: Option<&Value>, headers: Headers) -> Result<Upstream, Failed> {
    let url = match url {
        None => return Err(Failed::new("Cannot read properties of undefined (reading 'toString')")),
        Some(Value::Null) => return Err(Failed::new("Cannot read properties of null (reading 'toString')")),
        Some(url) => js::to_string(url),
    };
    send(app, Call::get(&url, headers, &Route::default())).await
}
/// Asks again and again until `end` finds an answer or a failure.
pub async fn poll(app: &App, who: &str, url: Option<&Value>, headers: &Headers, end: impl Fn(&Value) -> Option<Result<(), String>> + Send) -> Result<Value, Failed> {
    let until = Instant::now() + Duration::from_secs(120);
    while Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let mut up = get(app, url, headers.clone()).await?;
        if !up.ok() {
            return Err(Failed::new(format!("{who} status {}", up.status)));
        }
        let state = up.json().await?;
        if let Some(end) = end(&state) {
            return end.map(|()| state).map_err(Failed::new);
        }
    }
    Err(Failed::new(format!("{who} polling timeout")))
}

pub const JSON: (&str, &str) = ("content-type", "application/json");
/// Headers in the order of `list`; those of `config` replace earlier ones, as in
/// `{ ...headers, ...config.headers }`.
pub fn headers(list: &[(&str, &str)], config: &Value) -> Headers {
    let mut out: Headers = list.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    for (k, v) in config.g("headers").as_object().into_iter().flatten() {
        http::set(&mut out, k, js::to_string(v));
    }
    out
}
pub fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}
/// `credentials.apiKey || credentials.accessToken`
pub fn token(account: &Value) -> &str {
    account.g("apiKey").nes().unwrap_or(account.g("accessToken").s())
}
/// `parseUpstreamError(response)`: what a provider says went wrong.
pub async fn upstream_error(up: &mut Upstream) -> String {
    let text = up.text().await.unwrap_or_default();
    message_of(up.status, text)
}
pub fn message_of(status: u16, text: String) -> String {
    let json = js::parse(&text).unwrap_or_default();
    let message = [json.g("error").g("message"), json.g("message"), json.g("error")].into_iter().find(|v| v.t());
    let message = message.map_or(text, |m| m.as_str().map_or_else(|| js::stringify(m), str::to_owned));
    match error::default_message(status) {
        _ if !message.is_empty() => message,
        Some(known) => known.to_owned(),
        None => format!("Upstream error: {status}"),
    }
}
pub(super) fn network_error(e: &Failed) -> Fault {
    fault(502, format_provider_error(502, &e.message, e.cause.as_deref()))
}
/// `fetch(url, { signal })` with a time limit until the headers of the answer;
/// a failure comes with its status.
pub async fn within(limit: Duration, call: impl Future<Output = Result<Upstream, Failed>>) -> Result<Upstream, (u16, Failed)> {
    match tokio::time::timeout(limit, call).await {
        Ok(answer) => answer.map_err(|e| (502, e)),
        Err(_) => Err((504, Failed::new("This operation was aborted"))),
    }
}
/// `sanitizeHeaders(headers)`: without letters a header cannot hold.
pub fn latin(headers: Headers) -> Headers {
    let clean = |v: String| js::trim(&v.replace(|c: char| c > '\u{ff}', "")).to_owned();
    headers.into_iter().map(|(k, v)| (k, clean(v))).collect()
}
/// `value.length`, which only texts and lists have.
pub fn length(v: &Value) -> Option<Value> {
    match v {
        Value::String(s) => Some(js::len(s).into()),
        Value::Array(a) => Some(a.len().into()),
        _ => None,
    }
}
