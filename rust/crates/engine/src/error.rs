//! Port of `utils/error.js`, `utils/classify429.js`, `utils/errorLog.js` and
//! `config/errorConfig.js`: error bodies and what an upstream error means.

use vr_core::js::{self, *};
use vr_core::jsre;
use vr_core::tables::quirk;

// ── bodies ──────────────────────────────────────────────────────────────────

fn error_type(status: u16) -> (&'static str, &'static str) {
    match status {
        400 => ("invalid_request_error", "bad_request"),
        401 => ("authentication_error", "invalid_api_key"),
        402 => ("billing_error", "payment_required"),
        403 => ("permission_error", "insufficient_quota"),
        404 => ("invalid_request_error", "model_not_found"),
        406 => ("invalid_request_error", "model_not_supported"),
        429 => ("rate_limit_error", "rate_limit_exceeded"),
        500 => ("server_error", "internal_server_error"),
        502 => ("server_error", "bad_gateway"),
        503 => ("server_error", "service_unavailable"),
        504 => ("server_error", "gateway_timeout"),
        520 => ("server_error", "upstream_error"),
        524 => ("server_error", "upstream_timeout"),
        s if s >= 500 => ("server_error", "internal_server_error"),
        _ => ("invalid_request_error", ""),
    }
}
/// `DEFAULT_ERROR_MESSAGES[status]`
pub fn default_message(status: u16) -> Option<&'static str> {
    Some(match status {
        400 => "Bad request",
        401 => "Invalid API key provided",
        402 => "Payment required",
        403 => "You exceeded your current quota",
        404 => "Model not found",
        406 => "Model not supported",
        429 => "Rate limit exceeded",
        500 => "Internal server error",
        502 => "Bad gateway - upstream provider error",
        503 => "Service temporarily unavailable",
        504 => "Gateway timeout",
        520 => "Upstream provider returned an unexpected response",
        524 => "Upstream provider timed out — no response received",
        _ => return None,
    })
}
/// `buildErrorBody(status, message)`
pub fn body(status: u16, message: &str) -> Value {
    let (kind, code) = error_type(status);
    let message = if message.is_empty() { default_message(status).unwrap_or("An error occurred") } else { message };
    json!({ "error": { "message": message, "type": kind, "code": code } })
}
/// `formatProviderError(error, …, status)`; `cause` is `code: message`.
pub fn format_provider_error(status: u16, message: &str, cause: Option<&str>) -> String {
    let message = if message.is_empty() { "Unknown error" } else { message };
    format!("[{status}]: {message}{}", cause.filter(|c| !c.is_empty()).map(|c| format!(" (cause: {c})")).unwrap_or_default())
}
/// `unwrapClinepassEnvelope(body, provider)`: `Err` carries the message and
/// the status the envelope names.
pub fn unwrap_envelope(body: Value, provider: &str) -> Result<Value, (String, Value)> {
    if !quirk(provider, "clineEnvelope").t() || !body.is_object() || !body.has("success") {
        return Ok(body);
    }
    if body.g("success") == &Value::Bool(false) {
        let e = body.g("error");
        let msg = if e.is_string() { e } else { or(or(e.g("message"), body.g("message")), &NULL) };
        return Err((if msg.is_null() { "Upstream error".into() } else { to_string(msg) }, or(body.g("statusCode"), &NULL).clone()));
    }
    let mut body = body;
    if body.g("success") == &Value::Bool(true) && body.g("data").objlike() { Ok(body.take_key("data")) } else { Ok(body) }
}

// ── 429 ─────────────────────────────────────────────────────────────────────

pub const RATE_LIMIT_COOLDOWN_MS: f64 = 60_000.0;
pub const QUOTA_EXHAUSTED_COOLDOWN_MS: f64 = 3_600_000.0;
const DAY_MS: i64 = 86_400_000;

fn text_of(body: &Value) -> String {
    match body {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => stringify(v),
    }
}
macro_rules! any_of {
    ($text:expr, $($re:literal),+ $(,)?) => {{ let t: &str = $text; false $(|| jsre!($re, "i").test(t))+ }};
}
/// `looksLikeDailyQuota(body)`
pub fn looks_like_daily_quota(body: &Value) -> bool {
    any_of!(
        &text_of(body), r"today'?s quota", r"daily quota (exhaust|exceed|reached|used)", r"daily limit (exhaust|exceed|reached|used)",
        r"per.?day (limit|quota)", r"daily.*exhaust", r"exhaust.*daily", r"daily.*cap", r"cap.*daily", r"reset.*tomorrow", r"try again tomorrow",
        r"come back tomorrow", r"free.*usage.*exhaust", r"used all.*free usage",
    )
}
/// `looksLikeQuotaExhausted(body)`
pub fn looks_like_quota_exhausted(body: &Value) -> bool {
    any_of!(
        &text_of(body), r"monthly.*limit", r"monthly.*quota", r"per.?month.*limit", r"quota.*exceed", r"exceed.*quota", r"insufficient.*quota",
        r"billing.*cap", r"credit.*exhaust", r"out of credits", r"hard.?limit", r"plan.*limit", r"resource.*exhaust", r"check.*quota",
        r"individual quota reached", r"enable overages", r"402.*billing", r"billing.*required", r"payment.*required",
    )
}
/// `isGeminiGenericRateLimit(text)`: a per-minute limit worded like a quota.
pub fn is_gemini_generic_rate_limit(body: &Value) -> bool {
    let t = match body {
        Value::String(s) => s.clone(),
        v => stringify(v),
    };
    any_of!(&t, r"resource has been exhausted", r"exceeded your (current )?quota")
        && !any_of!(
            &t,
            r"per[- ]?minute|rpm|daily quota|per[- ]?day|monthly|user[- ]?project|billing required|payment required|reset (tomorrow|at)|will reset",
        )
}
/// `getMsUntilTomorrowMidnightUTC()`
pub fn ms_until_midnight_utc(now: i64) -> f64 {
    (DAY_MS - now.rem_euclid(DAY_MS)) as f64
}
/// `classify429({ body, provider })`: kind and how long to stay away.
pub fn classify429(body: &Value, provider: &str) -> (&'static str, f64) {
    if matches!(provider, "gemini" | "gemini-cli") && is_gemini_generic_rate_limit(body) {
        ("rate_limit", RATE_LIMIT_COOLDOWN_MS)
    } else if looks_like_daily_quota(body) {
        ("daily_quota", ms_until_midnight_utc(now_ms()))
    } else if looks_like_quota_exhausted(body) {
        ("quota_exhausted", QUOTA_EXHAUSTED_COOLDOWN_MS)
    } else {
        ("rate_limit", RATE_LIMIT_COOLDOWN_MS)
    }
}
/// `parseRetryAfter(value)`: seconds.
pub fn parse_retry_after(v: &str) -> Option<f64> {
    let t = trim(v);
    if t.is_empty() {
        return None;
    }
    if let Some(m) = jsre!(r"^(\d+)([smh])?$", "i").exec(t) {
        let unit = match m.get(t, 2).to_ascii_lowercase().as_str() {
            "m" => 60.0,
            "h" => 3600.0,
            _ => 1.0,
        };
        return Some(str_to_number(m.get(t, 1)) * unit).filter(|f| f.is_finite());
    }
    date_parse(t).map(|ts| js::max(0.0, ((ts - now_ms()) as f64 / 1000.0).floor()))
}

// ── log classes ─────────────────────────────────────────────────────────────

/// `classifyError({ status, message, isPolicyError })`
pub fn log_class(status: u16, message: &str, policy: bool) -> &'static str {
    let m = message.to_lowercase();
    let has = |l: &[&str]| l.iter().any(|s| m.contains(s));
    if policy {
        "POLICY"
    } else if has(&["tool-call failure", "tool call"]) {
        "TOOL_CALL"
    } else if has(&["timeout", "timed out"]) {
        "TIMEOUT"
    } else if has(&["json", "parse"]) {
        "PARSE"
    } else if has(&["401", "403", "unauthorized", "forbidden"]) {
        "AUTH"
    } else if has(&["refresh", "token"]) {
        "TOKEN"
    } else if has(&["stream", "repetition"]) {
        "STREAM"
    } else if status >= 400 {
        "PROVIDER"
    } else {
        "UNKNOWN"
    }
}
/// `upstreamResponseHeaders(headers)`: which reply headers reach the client.
pub fn forwards_header(name: &str) -> bool {
    matches!(name, "retry-after" | "x-should-retry") || name.starts_with("anthropic-ratelimit-")
}
