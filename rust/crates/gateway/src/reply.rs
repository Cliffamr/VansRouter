//! Answers on their way to the client (`open-sse/utils/error.js`).

use crate::executor::decode;
use crate::http::{self, Failed, Headers};
use crate::log;
use bytes::Bytes;
use futures_util::{stream, Stream, StreamExt};
use std::pin::Pin;
use vr_core::js::{self, J, Value};
use vr_core::obj;
use vr_engine::error;

pub type Chunks = Pin<Box<dyn Stream<Item = Result<Bytes, Failed>> + Send>>;

pub enum Body {
    Full(Bytes),
    Stream(Chunks),
}
impl Body {
    /// Another text in place of each line. `f` gets whole lines as they come, and
    /// at last (`true`) what follows the end of the last one.
    pub fn by_lines(self, f: impl FnMut(&str, bool) -> Result<String, Failed> + Send + 'static) -> Body {
        let source: Chunks = match self {
            Body::Full(all) => Box::pin(stream::once(async { Ok(all) })),
            Body::Stream(s) => s,
        };
        Body::Stream(Box::pin(stream::unfold(Some((source, Vec::new(), f)), |state| async {
            let (mut source, mut unread, mut f) = state?;
            loop {
                let chunk = source.next().await;
                let last = chunk.is_none();
                let text = match chunk {
                    None => f(&decode(&unread), true),
                    Some(Err(e)) => Err(e),
                    Some(Ok(chunk)) => {
                        unread.extend_from_slice(&chunk);
                        let Some(end) = unread.iter().rposition(|b| *b == b'\n') else { continue };
                        let rest = unread.split_off(end + 1);
                        let lines = std::mem::replace(&mut unread, rest);
                        f(&decode(&lines[..end]), false)
                    }
                };
                match text {
                    Ok(text) if text.is_empty() && last => return None,
                    Ok(text) if text.is_empty() => {}
                    Ok(text) => return Some((Ok(js::to_utf8(&text).into_owned().into()), (!last).then_some((source, unread, f)))),
                    Err(e) => return Some((Err(e), None)),
                }
            }
        })))
    }
}
pub struct Reply {
    pub status: u16,
    pub headers: Headers,
    pub body: Body,
}

fn json_type() -> (String, String) {
    ("content-type".into(), "application/json".into())
}
fn any_origin() -> (String, String) {
    ("access-control-allow-origin".into(), "*".into())
}

impl Reply {
    /// `new Response(null, { status })`
    pub fn empty(status: u16) -> Self {
        Reply { status, headers: vec![], body: Body::Full(Bytes::new()) }
    }
    pub fn full(status: u16, headers: Headers, body: impl Into<Bytes>) -> Self {
        Reply { status, headers, body: Body::Full(body.into()) }
    }
    /// JSON that any website may read.
    pub fn json(status: u16, body: &Value) -> Self {
        Self::text(status, js::stringify(body))
    }
    pub fn text(status: u16, json: String) -> Self {
        Self::full(status, vec![json_type(), any_origin()], js::to_utf8(&json).into_owned())
    }
    /// JSON without the header for other websites.
    pub fn plain(status: u16, body: &Value) -> Self {
        Self::plain_text(status, &js::stringify(body))
    }
    pub fn plain_text(status: u16, json: &str) -> Self {
        Self::full(status, vec![json_type()], js::to_utf8(json).into_owned())
    }
    /// `errorResponse(status, message, extraHeaders)`
    pub fn error(status: u16, message: &str, extra: &Headers) -> Self {
        let mut r = Self::json(status, &error::body(status, message));
        extra.iter().for_each(|(k, v)| http::set(&mut r.headers, k, v));
        r
    }
    /// `unavailableResponse(…)`
    pub fn unavailable(status: u16, message: &str, retry_after: &str, human: &str, extra: &Headers) -> Self {
        let left = js::date_parse(retry_after).map_or(f64::NAN, |t| (t - js::now_ms()) as f64 / 1000.0).ceil();
        let mut r = Self::plain(status, &obj! { "error": obj! { "message": format!("{message} ({human})") } });
        let own = std::mem::replace(&mut r.headers, extra.clone());
        own.iter().for_each(|(k, v)| http::set(&mut r.headers, k, v));
        http::set(&mut r.headers, "retry-after", js::num_to_string(js::max(left, 1.0)));
        r
    }
    /// Every account of a provider has to wait; `account` tells for how long.
    pub fn limited(tag: &str, name: &str, account: &Value, last_status: Option<u16>, last_error: &str, extra: &Headers) -> Self {
        let (known, human) = (account.g("lastError"), account.g("retryAfterHuman").s());
        let text = match last_error {
            "" if known.t() => js::to_string(known),
            "" => "Unavailable".into(),
            e => e.to_owned(),
        };
        let code = js::opt_to_number(account.opt("lastErrorCode"));
        let status = last_status.unwrap_or(if (200.0..600.0).contains(&code) { code as u16 } else { 503 });
        if !tag.is_empty() {
            log::warn(tag, format!("[{name}] {text} ({human})"));
        }
        Self::unavailable(status, &format!("[{name}] {text}"), &js::to_string(account.g("retryAfter")), human, extra)
    }
    pub fn sse(text: String, extra: &Headers) -> Self {
        Self::events(Body::Full(js::to_utf8(&text).into_owned().into()), extra)
    }
    /// `SSE_HEADERS_CORS`
    pub fn events(body: Body, extra: &Headers) -> Self {
        let mut headers: Headers = [
            ("content-type", "text/event-stream"),
            ("cache-control", "no-cache, no-transform"),
            ("x-accel-buffering", "no"),
            ("connection", "keep-alive"),
            ("access-control-allow-origin", "*"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .to_vec();
        extra.iter().for_each(|(k, v)| http::set(&mut headers, k, v));
        Reply { status: 200, headers, body }
    }
    /// The answer to one of the Claude CLI's housekeeping calls.
    pub fn bypass((stream, text): (bool, String)) -> Self {
        if !stream {
            return Self::text(200, text);
        }
        let mut r = Self::sse(text, &vec![]);
        http::set(&mut r.headers, "cache-control", "no-cache");
        http::remove(&mut r.headers, "x-accel-buffering");
        r
    }

    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
    pub fn header(&self, name: &str) -> &str {
        http::get(&self.headers, name).unwrap_or("")
    }
    /// `withSelectedConnectionHeader(response, connectionId)`
    pub fn selected(mut self, connection: &str) -> Self {
        if !connection.is_empty() {
            http::set(&mut self.headers, "x-vansroute-selected-connection-id", connection);
        }
        self
    }
    /// The whole body; it stays readable.
    pub async fn read(&mut self) -> Result<Bytes, Failed> {
        if let Body::Stream(s) = &mut self.body {
            let mut all = Vec::new();
            while let Some(chunk) = s.next().await {
                all.extend_from_slice(&chunk?);
            }
            self.body = Body::Full(all.into());
        }
        match &self.body {
            Body::Full(b) => Ok(b.clone()),
            Body::Stream(_) => unreachable!(),
        }
    }
    pub async fn read_json(&mut self) -> Option<Value> {
        js::parse_bytes(&self.read().await.ok()?).ok()
    }
}

/// Which reply headers of a provider reach the client.
pub fn forwarded(from: &reqwest::header::HeaderMap) -> Headers {
    let mut out: Headers = vec![];
    for (k, v) in from.iter().filter(|(k, _)| error::forwards_header(k.as_str())) {
        let v = String::from_utf8_lossy(v.as_bytes()).into_owned();
        match out.iter_mut().find(|(name, _)| name == k.as_str()) {
            Some(h) => h.1 = format!("{}, {v}", h.1),
            None => out.push((k.as_str().to_owned(), v)),
        }
    }
    out
}

/// The same for the headers of an answer made here.
pub fn forwarded_from(from: &Headers) -> Headers {
    from.iter().filter(|(k, _)| error::forwards_header(k)).cloned().collect()
}
