//! The dashboard's calls. Those that only need the database are answered in
//! `api`. The answers of others depend on what this process remembers: Node checks
//! the login and answers, and what is known here is added to that. After a change
//! that makes something here outdated, it is forgotten.

use crate::live::Live;
use crate::{api, log};
use crate::state::{blocking, App};
use axum::body::{Body, BodyDataStream};
use axum::extract::Request;
use axum::http::{header, HeaderName, HeaderValue};
use axum::response::Response;
use futures_util::{stream, StreamExt};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::{error::RecvError, Receiver};
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;
use vr_store::combos;

const PING: Duration = Duration::from_secs(25);

pub async fn answer(app: Arc<App>, request: Request) -> Response {
    let mut request = match api::answer(&app, request).await {
        Ok(answer) => return answer,
        Err(request) => request,
    };
    let (method, path) = (request.method().as_str().to_owned(), request.uri().path().to_owned());
    let plain = |request: &mut Request| drop(request.headers_mut().remove(header::ACCEPT_ENCODING));
    match (method.as_str(), path.as_str()) {
        ("GET", "/api/usage/stream") => {
            plain(&mut request);
            let answer = app.node.forward(request).await;
            if answer.status().is_success() { usage_stream(app, answer) } else { answer }
        }
        ("GET", "/api/usage/stats") => {
            plain(&mut request);
            edit(app.node.forward(request).await, |v| blocking(|| merge_usage(&app.live, v))).await
        }
        ("GET", "/api/translator/console-logs") => {
            plain(&mut request);
            edit(app.node.forward(request).await, |v| v.set("logs", log::lines())).await
        }
        ("GET", "/api/translator/console-logs/stream") => {
            let answer = app.node.forward(request).await;
            if answer.status().is_success() { log_stream() } else { answer }
        }
        ("DELETE", "/api/translator/console-logs") => {
            let answer = app.node.forward(request).await;
            if answer.status().is_success() {
                log::clear();
            }
            answer
        }
        ("GET", "/api/providers/circuit-breakers") => {
            plain(&mut request);
            edit(app.node.forward(request).await, |v| merge_breakers(v, app.breakers.statuses())).await
        }
        ("POST", p) if p.starts_with("/api/providers/circuit-breakers/") && p.ends_with("/reset") => {
            let answer = app.node.forward(request).await;
            if answer.status().is_success() {
                let name = &p["/api/providers/circuit-breakers/".len()..p.len() - "/reset".len()];
                app.breakers.reset(&decoded(name));
            }
            answer
        }
        ("PATCH", "/api/settings") => {
            let (parts, body) = request.into_parts();
            let Ok(body) = axum::body::to_bytes(body, usize::MAX).await else { return Response::default() };
            let changed = js::parse_bytes(&body).unwrap_or_default();
            let answer = app.node.forward(Request::from_parts(parts, body.into())).await;
            if answer.status().is_success() && ["comboStrategy", "comboStickyRoundRobinLimit", "comboStrategies"].iter().any(|k| changed.has(k)) {
                app.rotations.reset(None);
            }
            answer
        }
        ("POST" | "PUT" | "DELETE", p) if p == "/api/combos" || p.starts_with("/api/combos/") => {
            let id = p.strip_prefix("/api/combos/").unwrap_or_default().to_owned();
            let name = || blocking(|| combos::get(&app.db, &id)).ok().flatten().map(|c| c.g("name").s().to_owned());
            let before = name();
            let answer = app.node.forward(request).await;
            if answer.status().is_success() {
                [before, name()].iter().flatten().for_each(|n| app.rotations.reset(Some(n)));
                app.models.forget();
            }
            answer
        }
        _ => app.node.forward(request).await,
    }
}
fn decoded(name: &str) -> String {
    url::form_urlencoded::parse(name.replace('+', "%2B").as_bytes()).next().map(|(k, _)| k.into_owned()).unwrap_or_default()
}

/// Changes a JSON answer on its way through.
async fn edit(answer: Response, change: impl FnOnce(&mut Value)) -> Response {
    if !answer.status().is_success() {
        return answer;
    }
    let (mut parts, body) = answer.into_parts();
    let Ok(body) = axum::body::to_bytes(body, usize::MAX).await else {
        return crate::reply::Reply::error(502, "The VansRouter server did not answer", &vec![]).into_response(Default::default());
    };
    let body = match js::parse_bytes(&body) {
        Ok(mut v) => {
            change(&mut v);
            js::to_utf8(&js::stringify(&v)).into_owned().into()
        }
        Err(_) => body,
    };
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, Body::from(body))
}

// ── usage ───────────────────────────────────────────────────────────────────

/// Adds the numbers of `more` to those of `to`, level by level.
fn add(to: &mut Value, more: &Value) {
    for (k, v) in more.as_object().into_iter().flatten() {
        match v.num() {
            Some(n) => to.set(k, js::n(to.g(k).num().unwrap_or(0.0) + n)),
            None => add(js::ensure_obj(to, k), v),
        }
    }
}
/// Puts the requests in flight here into Node's view. The last requests are in
/// the database, whoever served them.
fn merge_usage(live: &Live, view: &mut Value) {
    let ours = live.active();
    let mut active = view.g("activeRequests").arr().to_vec();
    for r in ours.g("activeRequests").arr() {
        let same = |a: &&mut Value| ["model", "provider", "account"].iter().all(|k| a.g(k) == r.g(k));
        match active.iter_mut().find(same) {
            Some(a) => a.set("count", js::n(a.g("count").num().unwrap_or(0.0) + r.g("count").num().unwrap_or(0.0))),
            None => active.push(r.clone()),
        }
    }
    view.set("activeRequests", active);
    view.set("recentRequests", ours.g("recentRequests").clone());
    if ours.g("errorProvider").t() {
        view.set("errorProvider", ours.g("errorProvider").clone());
    }
    add(js::ensure_obj(view, "pending"), ours.g("pending"));
}

struct Usage {
    app: Arc<App>,
    node: BodyDataStream,
    unread: String,
    /// Node's last view.
    theirs: Value,
    ours: Receiver<()>,
}
impl Usage {
    /// The next event for the browser.
    async fn next(&mut self) -> Option<String> {
        loop {
            while let Some((event, rest)) = self.unread.split_once("\n\n") {
                let (event, rest) = (event.to_owned(), rest.to_owned());
                self.unread = rest;
                match event.strip_prefix("data: ") {
                    Some(data) => {
                        self.theirs = js::parse_ok(data).unwrap_or_default();
                        return Some(self.view());
                    }
                    None => return Some(event + "\n\n"),
                }
            }
            tokio::select! {
                chunk = self.node.next() => self.unread.push_str(&String::from_utf8_lossy(&chunk?.ok()?)),
                event = self.ours.recv() => match event {
                    Err(RecvError::Closed) => return None,
                    _ if self.theirs.is_object() => return Some(self.view()),
                    _ => {}
                }
            }
        }
    }
    fn view(&self) -> String {
        let mut view = self.theirs.clone();
        blocking(|| merge_usage(&self.app.live, &mut view));
        format!("data: {}\n\n", js::to_utf8(&js::stringify(&view)))
    }
}
fn usage_stream(app: Arc<App>, answer: Response) -> Response {
    let (parts, body) = answer.into_parts();
    let ours = app.live.subscribe();
    let from = Usage { app, node: body.into_data_stream(), unread: String::new(), theirs: Value::Null, ours };
    let events = stream::unfold(from, |mut u| async move { u.next().await.map(|e| (Ok::<_, std::convert::Infallible>(e), u)) });
    Response::from_parts(parts, Body::from_stream(events))
}

// ── circuit breakers ────────────────────────────────────────────────────────

fn merge_breakers(view: &mut Value, ours: Vec<Value>) {
    let mut all = view.g("statuses").arr().to_vec();
    for s in ours {
        match all.iter_mut().find(|a| a.g("name") == s.g("name")) {
            // One that is not closed says more.
            Some(a) if a.g("state") == "CLOSED" => *a = s,
            Some(_) => {}
            None => all.push(s),
        }
    }
    view.set("statuses", all);
}

// ── console ─────────────────────────────────────────────────────────────────

fn log_stream() -> Response {
    let (lines, events) = log::follow();
    let first = (!lines.is_empty()).then(|| event(&obj! { "type": "init", "logs": lines }));
    let mut ping = tokio::time::interval(PING);
    ping.reset();
    let later = stream::unfold((events, ping), |(mut events, mut ping)| async move {
        let text = loop {
            tokio::select! {
                e = events.recv() => match e {
                    Ok(log::Event::Lines(lines)) => break event(&obj! { "type": "lines", "lines": lines.to_vec() }),
                    Ok(log::Event::Clear) => break event(&obj! { "type": "clear" }),
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return None,
                },
                _ = ping.tick() => break ": ping\n\n".to_owned(),
            }
        };
        Some((text, (events, ping)))
    });
    let mut answer = Response::new(Body::from_stream(stream::iter(first).chain(later).map(Ok::<_, std::convert::Infallible>)));
    for (k, v) in [("content-type", "text/event-stream"), ("cache-control", "no-cache, no-transform"), ("x-accel-buffering", "no")] {
        answer.headers_mut().insert(HeaderName::from_static(k), HeaderValue::from_static(v));
    }
    answer
}
fn event(v: &Value) -> String {
    format!("data: {}\n\n", js::to_utf8(&js::stringify(v)))
}
