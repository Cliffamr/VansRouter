//! What a request leaves behind: log lines, usage and the record for the
//! dashboard's request inspector (`handlers/chatCore/requestDetail.js`).

use crate::live::Live;
use crate::log;
use crate::state::short;
use std::sync::{Arc, OnceLock};
use vr_core::js::{self, J, Value};
use vr_core::obj;
use vr_engine::usage;
use vr_store::details;

pub struct Trace {
    pub live: Arc<Live>,
    pub provider: String,
    pub model: String,
    pub connection: String,
    pub api_key: String,
    pub key_name: String,
    pub endpoint: String,
    pub started: i64,
    /// The client's request.
    pub body: Arc<Value>,
    pub stream: bool,
    /// What the provider received.
    pub sent: Arc<Value>,
    /// `body` and `sent` in their stored size.
    cut: Arc<OnceLock<(Value, Value)>>,
}

pub struct Detail {
    pub id: Option<String>,
    pub first_byte_ms: i64,
    pub tokens: Value,
    pub answer: Value,
    pub response: Value,
    pub status: &'static str,
}

fn some(s: &str) -> Value {
    if s.is_empty() { Value::Null } else { s.into() }
}
fn named(s: &str) -> &str {
    if s.is_empty() { "unknown" } else { s }
}
fn no_tokens() -> Value {
    obj! { "prompt_tokens": 0, "completion_tokens": 0 }
}

impl Trace {
    #[allow(clippy::too_many_arguments)]
    pub fn new(live: Arc<Live>, provider: &str, model: &str, connection: &str, client: &crate::state::Client, started: i64, body: Arc<Value>, sent: Arc<Value>, stream: bool) -> Self {
        Trace {
            live,
            provider: provider.to_owned(),
            model: model.to_owned(),
            connection: connection.to_owned(),
            api_key: client.api_key.clone(),
            key_name: client.key.g("name").s().to_owned(),
            endpoint: client.path.clone(),
            started,
            body,
            stream,
            sent,
            cut: Arc::default(),
        }
    }
    pub fn elapsed(&self) -> i64 {
        js::now_ms() - self.started
    }

    pub fn begin(&self) {
        self.live.track(&self.model, &self.provider, &self.connection, true, false);
    }
    pub fn end(&self, error: bool) {
        self.live.track(&self.model, &self.provider, &self.connection, false, error);
    }
    /// The stream controller's line.
    pub fn stream_line(&self, status: &str) {
        log::stream(&format!("{} | {} | {}ms | {status}", self.provider.to_uppercase(), named(&self.model), self.elapsed()));
    }

    /// `saveRequestDetail(buildRequestDetail(…))`
    pub fn detail(&self, d: Detail) {
        let (body, sent, stream, cut) = (self.body.clone(), self.sent.clone(), self.stream, self.cut.clone());
        let mut base = obj! {
            "provider": named(&self.provider), "model": named(&self.model), "connectionId": some(&self.connection),
            "apiKey": some(&self.api_key), "apiKeyName": some(&self.key_name), "timestamp": js::iso_now(),
            "latency": obj! { "ttft": d.first_byte_ms, "total": self.elapsed() },
            "tokens": if d.tokens.t() { d.tokens } else { no_tokens() },
            "providerResponse": d.answer, "response": d.response, "status": d.status,
        };
        if let Some(id) = d.id {
            js::JMut::set(&mut base, "id", id);
        }
        self.live.save_detail(move |max_json| {
            use js::JMut;
            let (request, sent) = cut.get_or_init(|| {
                (details::truncate(&usage::request_config(&body, stream), max_json), details::truncate(&sent, max_json))
            });
            base.set("request", request.clone());
            base.set("providerRequest", sent.clone());
            base
        });
    }
    /// The record of a request that failed.
    pub fn failed(&self, status: u16, message: &str) {
        self.detail(Detail {
            id: None,
            first_byte_ms: 0,
            tokens: Value::Null,
            answer: Value::Null,
            response: obj! { "error": message, "status": status, "thinking": Value::Null },
            status: "error",
        });
    }

    /// `saveUsageStats({ … })`
    pub fn usage(&self, tokens: &Value, label: &str) {
        if !tokens.objlike() {
            return;
        }
        let zero = Value::from(0);
        let of = |a: &str, b: &str| js::nullish(js::nullish(tokens.g(a), tokens.g(b)), &zero).clone();
        let (input, output) = (of("input_tokens", "prompt_tokens"), of("output_tokens", "completion_tokens"));
        if input.num() == Some(0.0) && output.num() == Some(0.0) {
            return;
        }
        let account = if self.connection.is_empty() { String::new() } else { format!(" | account={}...", short(&self.connection)) };
        log::out(&format!(
            "\x1b[32m[{}] 📊 [{label}] {} | in={} | out={}{account}\x1b[0m",
            js::local_hms(),
            self.provider.to_uppercase(),
            js::to_string(&input),
            js::to_string(&output),
        ));
        let known = usage::canonicalize(tokens);
        let known = if known.t() { known } else { obj! { "prompt_tokens": input, "completion_tokens": output } };
        let opt = |s: &str| (!s.is_empty()).then(|| Value::from(s));
        self.live.save_usage(obj! {
            "provider": named(&self.provider), "model": named(&self.model), "tokens": known,
            "connectionId": js::M(opt(&self.connection)), "apiKey": js::M(opt(&self.api_key)), "endpoint": some(&self.endpoint),
        });
    }
    /// `logUsage(provider, usage, model, connection)`
    pub fn usage_line(&self, u: &Value) {
        if !u.objlike() {
            return;
        }
        let first = |names: &[&str]| names.iter().map(|n| u.g(n)).find(|v| v.t()).cloned();
        let count = |names: &[&str]| first(names).map_or("0".into(), |v| js::to_string(&v));
        let account = if self.connection.is_empty() { "unknown".into() } else { format!("{}...", short(&self.connection)) };
        let mut line = format!(
            "[{}] 📊 \x1b[32m[USAGE] {} | in={} | out={} | account={account}\x1b[0m",
            js::local_hms(),
            self.provider.to_uppercase(),
            count(&["prompt_tokens", "input_tokens"]),
            count(&["completion_tokens", "output_tokens"]),
        );
        if u.g("estimated").t() {
            line.push_str(" \x1b[33m(estimated)\x1b[0m");
        }
        let cached = first(&["cache_read_input_tokens", "cached_tokens"]).or_else(|| Some(u.g("prompt_tokens_details").g("cached_tokens").clone()).filter(|v| v.t()));
        for (label, v) in [("cache_read", cached), ("cache_create", first(&["cache_creation_input_tokens"])), ("reasoning", first(&["reasoning_tokens"]))] {
            if let Some(v) = v {
                line.push_str(&format!(" | {label}={}", js::to_string(&v)));
            }
        }
        log::out(&line);
    }
}
