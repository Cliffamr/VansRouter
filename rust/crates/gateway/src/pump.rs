//! A provider's stream on its way to the client: port of
//! `utils/streamHandler.js` and the second half of `chatCore/streamingHandler.js`.

use crate::executor::Upstream;
use crate::http::Failed;
use crate::reply::Chunks;
use crate::trace::{Detail, Trace};
use bytes::Bytes;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::{sleep_until, Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;
use vr_core::js::Value;
use vr_core::obj;
use vr_engine::stream::{self, SseStream};
use vr_engine::usage;

const HEARTBEAT: Duration = Duration::from_secs(15);
const PEEK: Duration = Duration::from_secs(25);
const LOST: &str = "upstream connection lost";
const STALLED: &str = "stream stall timeout";

/// Waits a while for the first bytes. `false`: the stream ended without any.
pub async fn begins(up: &mut Upstream) -> Result<bool, Failed> {
    match tokio::time::timeout(PEEK, up.chunk()).await {
        Err(_) => Ok(true),
        Ok(first) => Ok(first?.map(|c| up.unread(c)).is_some()),
    }
}

pub struct Pump {
    pub upstream: Upstream,
    pub sse: SseStream,
    pub trace: Trace,
    pub detail_id: String,
    /// Silence of the provider that ends the stream.
    pub stall: Duration,
    /// Client and provider both speak the Responses format.
    pub responses: bool,
    pub client_format: String,
    pub cancel: CancellationToken,
}

enum Step {
    /// The client has gone.
    Gone,
    Aborted,
    Chunk(Result<Option<Bytes>, Failed>),
    Pending,
    Stalled,
    Beat,
}
async fn maybe_until(at: Option<Instant>) {
    match at {
        Some(at) => sleep_until(at).await,
        None => std::future::pending().await,
    }
}

impl Pump {
    pub fn start(self) -> Chunks {
        let (tx, rx) = mpsc::channel(16);
        tokio::spawn(self.run(tx));
        Box::pin(futures_util::stream::unfold(rx, |mut rx| async { rx.recv().await.map(|c| (Ok(c), rx)) }))
    }

    /// `onStreamComplete`: once, when the answer is complete.
    fn settle(&mut self) {
        let Some(done) = self.sse.take_completion() else { return };
        if usage::has_valid(&done.usage) {
            self.trace.usage_line(&done.usage);
        }
        let content = if done.content.is_empty() { "[Empty streaming response]" } else { &done.content };
        let thinking = if done.thinking.is_empty() { Value::Null } else { done.thinking.as_str().into() };
        self.trace.detail(Detail {
            id: Some(self.detail_id.clone()),
            first_byte_ms: done.first_byte_at.map_or_else(|| self.trace.elapsed(), |t| t - self.trace.started),
            tokens: done.usage.clone(),
            answer: content.into(),
            response: obj! { "content": content, "thinking": thinking, "type": "streaming" },
            status: "success",
        });
        self.trace.usage(&done.usage, "STREAM USAGE");
    }
    /// The last frame of a stream that broke off.
    fn terminal(&self, message: &str) -> Bytes {
        if self.responses {
            format!("{}{}", stream::incomplete_responses_failure(), stream::DONE).into()
        } else {
            stream::error_frame(504, message, &self.client_format).into()
        }
    }

    async fn run(mut self, tx: mpsc::Sender<Bytes>) {
        let start = Instant::now();
        let (mut sent_at, mut heard_at, mut pending_at) = (start, start, None);
        let mut beat = tokio::time::interval_at(start + HEARTBEAT, HEARTBEAT);
        beat.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            let step = tokio::select! {
                biased;
                () = tx.closed() => Step::Gone,
                () = self.cancel.cancelled() => Step::Aborted,
                c = self.upstream.chunk() => Step::Chunk(c),
                () = maybe_until(pending_at) => Step::Pending,
                () = sleep_until(heard_at + self.stall) => Step::Stalled,
                _ = beat.tick() => Step::Beat,
            };
            let mut out = String::new();
            let broken = match step {
                Step::Gone => return self.trace.end(false),
                Step::Aborted => {
                    self.trace.stream_line("aborted");
                    Some(LOST)
                }
                Step::Chunk(Ok(None)) => {
                    self.trace.end(false);
                    self.sse.flush(&mut out);
                    self.settle();
                    if !out.is_empty() && tx.send(out.into()).await.is_err() {
                        return;
                    }
                    return self.trace.stream_line("complete");
                }
                Step::Chunk(Ok(Some(chunk))) => {
                    heard_at = Instant::now();
                    let fed = self.sse.feed(&chunk, &mut out);
                    self.settle();
                    pending_at = self.sse.pending().then(|| {
                        pending_at.unwrap_or_else(|| Instant::now() + Duration::from_millis(stream::PENDING_COMPLETION_FLUSH_MS))
                    });
                    fed.err().map(|message| {
                        self.trace.stream_line(&format!("error: {message}"));
                        LOST
                    })
                }
                Step::Chunk(Err(e)) => {
                    self.trace.stream_line(&format!("error: {}", e.message));
                    Some(LOST)
                }
                Step::Stalled => {
                    self.trace.stream_line(&format!("error: {STALLED}"));
                    Some(STALLED)
                }
                Step::Pending => {
                    pending_at = None;
                    self.sse.fire_pending(&mut out);
                    self.settle();
                    None
                }
                Step::Beat => {
                    if sent_at.elapsed() >= HEARTBEAT {
                        out.push_str(": keep-alive\n\n");
                    }
                    None
                }
            };
            if let Some(message) = broken {
                self.trace.end(false);
                let _ = tx.send(self.terminal(message)).await;
                return;
            }
            if !out.is_empty() {
                if tx.send(out.into()).await.is_err() {
                    return self.trace.end(false);
                }
                sent_at = Instant::now();
            }
        }
    }
}
