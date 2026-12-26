//! `/api/usage/[connectionId]`: how much of its plan an account has used
//! (`open-sse/services/usage`), and the resets Codex gives away. Node asks for
//! the accounts of the providers it talks to.

use super::{ok, Answer, Ask, Stop};
use crate::executor::{self, Upstream};
use crate::http::{Call, Failed, Headers, Route};
use crate::kinds::wire;
use crate::log;
use crate::reply::Reply;
use crate::state::{blocking, App};
use crate::tokens;
use chrono::{DateTime, Datelike, Months, SubsecRound, Utc};
use std::time::Duration;
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::{jsre, obj, tables};
use vr_store::connections;

/// What a provider says about an account.
type Said = Result<Value, Failed>;

// ── the numbers in it ───────────────────────────────────────────────────────

fn said(why: impl Into<String>) -> Value {
    obj! { "message": why.into() }
}
fn planned(plan: &str, why: impl Into<String>) -> Value {
    obj! { "plan": plan, "message": why.into() }
}
/// `toFiniteNumber(value, fallback)`
fn finite(v: &Value) -> Option<f64> {
    match v {
        Value::Number(_) => v.num().filter(|n| n.is_finite()),
        Value::String(s) if !js::trim(s).is_empty() => Some(js::str_to_number(s)).filter(|n| n.is_finite()),
        _ => None,
    }
}
fn finite_or_0(v: &Value) -> f64 {
    finite(v).unwrap_or(0.0)
}
/// `Number(value) || 0`, where a missing field is no number.
fn number(v: &Value) -> f64 {
    Some(js::to_number(v)).filter(|n| !n.is_nan()).unwrap_or(0.0)
}
/// `new Date(ms).toISOString()`; `None` where that fails.
fn moment(ms: f64) -> Option<String> {
    (ms.is_finite() && ms.abs() <= 8.64e15).then(|| js::iso(ms.trunc() as i64)).filter(|s| !s.is_empty())
}
/// `parseResetTime(value)`
fn reset_at(v: &Value) -> Value {
    let by_number = |n: f64| moment(if n < 1e12 { n * 1000.0 } else { n });
    let found = match v {
        v if !v.t() => return NULL.clone(),
        Value::Number(_) => v.num().and_then(by_number),
        Value::String(s) if s.bytes().all(|b| b.is_ascii_digit()) => by_number(js::str_to_number(s)),
        Value::String(s) => js::date_parse(s).map(js::iso),
        _ => return NULL.clone(),
    };
    if found.is_none() {
        log::err(&format!("Failed to parse reset time: {} RangeError: Invalid time value", js::to_string(v)));
    }
    found.map_or(NULL.clone(), Value::from)
}
/// The first of the fields that is neither missing nor `null`.
fn either<'a>(v: &'a Value, names: &[&str]) -> &'a Value {
    names.iter().map(|n| v.g(n)).find(|v| !v.is_null()).unwrap_or(&NULL)
}
/// The first that counts as true.
fn any<'a>(all: &[&'a Value]) -> &'a Value {
    all.iter().find(|v| v.t()).copied().unwrap_or(&NULL)
}
fn percent(n: f64) -> f64 {
    n.clamp(0.0, 100.0)
}
fn start_of(s: &str, n: usize) -> String {
    js::head(s, n).into_owned()
}
/// `(<status>): <text>`, or the status alone when nothing was said.
async fn detail(up: &mut Upstream, n: usize) -> String {
    let text = up.text().await.unwrap_or_default();
    if text.is_empty() { format!("({})", up.status) } else { format!("({}): {}", up.status, start_of(&text, n)) }
}
/// `s.charAt(0).toUpperCase() + s.slice(1).toLowerCase()`
fn titled(s: &str) -> String {
    let first = s.chars().next().map_or(0, char::len_utf8);
    s[..first].to_uppercase() + &s[first..].to_lowercase()
}

// ── the providers ───────────────────────────────────────────────────────────

struct Account<'a> {
    app: &'a App,
    c: &'a Value,
    route: Route,
}
impl Account<'_> {
    async fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<Upstream, Failed> {
        wire::send(self.app, Call::get(url, wire::headers(headers, &NULL), &self.route)).await
    }
    /// The answer to a question with the key as a bearer token.
    async fn by_key(&self, url: &str, key: &str) -> Result<Upstream, Failed> {
        self.get(url, &[("authorization", &wire::bearer(key)), JSON]).await
    }
    /// The key without spaces around it, or nothing.
    fn key(&self) -> Option<&str> {
        Some(js::trim(self.c.g("apiKey").s())).filter(|k| !k.is_empty())
    }
    fn token(&self) -> Option<&str> {
        self.c.g("accessToken").nes()
    }
}
const JSON: (&str, &str) = ("accept", "application/json");
fn address(provider: &str) -> &'static str {
    tables::provider(provider).g("usage").g("url").s()
}

async fn deepseek(a: &Account<'_>) -> Value {
    let Some(key) = a.key() else { return said("DeepSeek API key not available. Add a key to view usage.") };
    let ask = async {
        let mut up = a.get("https://api.deepseek.com/user/balance", &[("authorization", &wire::bearer(key)), wire::JSON, JSON]).await?;
        if matches!(up.status, 401 | 403) {
            return Ok(planned("DeepSeek", "DeepSeek authentication failed. Check the API key."));
        }
        if !up.ok() {
            return Ok(planned("DeepSeek", format!("DeepSeek balance API error {}", detail(&mut up, 120).await)));
        }
        let data = up.json().await.unwrap_or_default();
        if !data.is_object() && !data.is_array() {
            return Ok(said("DeepSeek balance response was not JSON."));
        }
        let mut quotas = js::empty();
        for item in data.g("balance_infos").arr() {
            let currency = item.g("currency").s().to_uppercase();
            if currency.is_empty() {
                continue;
            }
            let total = finite_or_0(either(item, &["total_balance", "totalBalance"])).max(0.0);
            quotas.set(&format!("Balance ({currency})"), obj! {
                "used": 0, "total": js::n(total), "remainingPercentage": if total > 0.0 { 100 } else { 0 }, "resetAt": Value::Null,
                "unlimited": false, "isCreditBalance": true, "currency": currency,
            });
        }
        if quotas.as_object().is_none_or(serde_json::Map::is_empty) {
            return Ok(planned("DeepSeek", "DeepSeek connected. No balance data returned."));
        }
        let is_usable = [data.g("is_available"), data.g("isAvailable")].contains(&&Value::Bool(true));
        Ok(obj! { "plan": if is_usable { "DeepSeek" } else { "DeepSeek (Insufficient Balance)" }, "quotas": quotas })
    };
    ask.await.unwrap_or_else(|e: Failed| said(format!("DeepSeek error: {}", e.message)))
}

async fn glm(a: &Account<'_>) -> Value {
    let key = any(&[a.c.g("apiKey"), a.c.g("accessToken")]);
    if !key.t() {
        return said("GLM API key not available.");
    }
    let ask = async {
        let mut up = a.by_key(address(a.c.g("provider").s()), key.s()).await?;
        if !up.ok() {
            return Ok(said(if up.status == 401 { "GLM API key invalid or expired.".into() } else { format!("GLM quota API error ({}).", up.status) }));
        }
        let all = up.json().await?;
        let mut quotas = js::empty();
        for limit in all.g("data").g("limits").arr() {
            let (kind, unit) = (limit.g("type").s(), limit.g("unit").num());
            if !matches!(kind, "TOKENS_LIMIT" | "CREDIT_LIMIT") {
                continue;
            }
            let (used, ends) = (number(limit.g("percentage")), number(limit.g("nextResetTime")));
            let left = (100.0 - used).max(0.0);
            let how_many = js::opt_to_string(limit.opt("number"));
            let name = match (unit, kind) {
                (Some(3.0), _) => format!("Session ({how_many}h)"),
                (Some(6.0), _) => "Weekly (7d)".into(),
                (_, "TOKENS_LIMIT") => "Tokens".into(),
                _ => format!("Limit ({how_many})"),
            };
            let ends = if ends > 0.0 { moment(ends).ok_or_else(|| Failed::new("Invalid time value"))?.into() } else { Value::Null };
            quotas.set(&name, obj! { "used": js::n(used), "total": 100, "remaining": js::n(left), "remainingPercentage": js::n(left), "resetAt": ends, "unlimited": false });
        }
        let level = titled(all.g("data").g("level").s());
        Ok(obj! { "plan": if level.is_empty() { "Unknown" } else { &level }, "quotas": quotas })
    };
    ask.await.unwrap_or_else(|e: Failed| said(format!("GLM error: {}", e.message)))
}

/// OpenCode Go and OpenCode Zen.
async fn opencode(a: &Account<'_>, name: &str, wants: &str) -> Value {
    let Some(key) = a.key() else { return said(format!("{name} API key not available. Add a key to view usage.")) };
    let ask = async {
        let mut up = a.by_key(address(a.c.g("provider").s()), key).await?;
        match up.status {
            401 => return Ok(planned(name, format!("{name} authentication failed. Check the API key."))),
            403 => {
                let is_plan = up.json().await.is_ok_and(|e| e.g("error").g("type") == "EntitlementError");
                return Ok(planned(name, if is_plan { format!("{name} {wants} required for this API key.") } else { format!("{name} access forbidden for this API key.") }));
            }
            status if !up.ok() => return Ok(planned(name, format!("{name} usage API error ({status})."))),
            _ => {}
        }
        let data = up.json().await.unwrap_or_default();
        let usage = data.g("usage");
        if !usage.is_object() && !usage.is_array() {
            return Ok(planned(name, format!("{name} usage response did not contain quota data.")));
        }
        let mut quotas = js::empty();
        for (period, title) in [("rolling", "Rolling"), ("weekly", "Weekly"), ("monthly", "Monthly")] {
            let quota = usage.g(period);
            let Some(used) = finite(quota.g("percent")).map(percent) else { continue };
            quotas.set(title, obj! {
                "used": js::n(used), "total": 100, "remaining": js::n(100.0 - used), "remainingPercentage": js::n(100.0 - used),
                "resetAt": reset_at(quota.g("resetsAt")), "unlimited": false,
            });
        }
        if quotas.as_object().is_some_and(|q| !q.is_empty()) {
            return Ok(obj! { "plan": name, "quotas": quotas });
        }
        Ok(planned(name, format!("{name} usage response did not contain valid quota data.")))
    };
    ask.await.unwrap_or_else(|e: Failed| said(format!("{name} error: {}", e.message)))
}

async fn synthetic(a: &Account<'_>) -> Value {
    let Some(key) = a.key() else { return said("Synthetic API key not available. Add a key to view usage.") };
    let ask = async {
        let asked = tokio::time::timeout(Duration::from_secs(10), a.by_key(address("synthetic"), key)).await;
        let mut up = asked.unwrap_or_else(|_| Err(Failed::new("This operation was aborted")))?;
        if matches!(up.status, 401 | 403) {
            return Ok("Synthetic authentication failed. Check the API key.".into());
        }
        if !up.ok() {
            return Ok(format!("Synthetic usage API error ({})", up.status).into());
        }
        let data = up.json().await.unwrap_or_default();
        let sub = data.g("subscription");
        if !sub.is_object() && !sub.is_array() {
            return Ok("Synthetic returned no subscription quota.".into());
        }
        let (total, used) = (finite_or_0(sub.g("limit")), finite_or_0(sub.g("requests")));
        if total <= 0.0 {
            return Ok("No Synthetic subscription quota found for this key.".into());
        }
        let left = (total - used).max(0.0);
        Ok(obj! { "Requests": obj! {
            "name": "Subscription requests", "used": js::n(used), "total": js::n(total), "percentage": js::n(js::round(used / total * 100.0)),
            "colorPercentage": js::n(js::round(left / total * 100.0)), "percentageIsUsed": true, "remaining": js::n(left), "unlimited": false, "resetAt": reset_at(sub.g("renewsAt")),
        } })
    };
    match ask.await {
        Ok(Value::String(why)) => planned("Synthetic", why),
        Ok(quotas) => obj! { "plan": "Synthetic", "quotas": quotas },
        Err(Failed { message, .. }) => planned("Synthetic", format!("Synthetic error: {message}")),
    }
}

async fn clinepass(a: &Account<'_>) -> Value {
    let mut headers: Headers = vec![("accept".into(), "application/json".into())];
    if let Some(key) = a.key() {
        headers.push(("authorization".into(), wire::bearer(key)));
    } else if let Some(token) = a.token().map(js::trim).filter(|t| !t.is_empty()) {
        executor::hook("clineHeaders", &mut headers, &obj! { "accessToken": token });
    } else {
        return said("ClinePass access token or API key not available.");
    }
    let ask = async {
        let mut up = wire::send(a.app, Call::get(address("clinepass"), headers, &a.route)).await?;
        if matches!(up.status, 401 | 403) {
            return Ok(planned("ClinePass", "ClinePass authentication expired. Please re-authorize."));
        }
        if !up.ok() {
            return Ok(planned("ClinePass", format!("ClinePass usage API error {}", detail(&mut up, 120).await)));
        }
        let body = up.json().await.unwrap_or_default();
        if !body.is_object() && !body.is_array() {
            return Ok(said("ClinePass usage response was not JSON."));
        }
        let limits = body.g("data").g("limits").arr();
        let mut quotas = js::empty();
        for (kind, title) in [("five_hour", "Session (5h)"), ("weekly", "Weekly (7d)"), ("monthly", "Monthly")] {
            let Some(item) = limits.iter().rfind(|l| l.g("type") == kind) else { continue };
            let used = percent(finite_or_0(item.g("percentUsed")));
            quotas.set(title, obj! { "used": js::n(used), "total": 100, "remainingPercentage": js::n(100.0 - used), "resetAt": reset_at(item.g("resetsAt")) });
        }
        if quotas.as_object().is_none_or(serde_json::Map::is_empty) {
            return Ok(obj! { "plan": "ClinePass", "message": "ClinePass connected. No usage limits reported for this plan.", "quotas": quotas });
        }
        Ok(obj! { "plan": "ClinePass", "quotas": quotas })
    };
    ask.await.unwrap_or_else(|e: Failed| said(format!("ClinePass usage error: {}", e.message)))
}

async fn vercel(a: &Account<'_>) -> Value {
    let Some(key) = a.c.g("apiKey").nes() else { return said("Vercel AI Gateway API key not available.") };
    let ask = async {
        let mut up = a.by_key(address("vercel-ai-gateway"), key).await?;
        if matches!(up.status, 401 | 403) {
            return Ok(said("Vercel AI Gateway API key invalid or expired."));
        }
        if !up.ok() {
            return Ok(said(format!("Vercel AI Gateway credits API error {}", detail(&mut up, 200).await)));
        }
        let data = up.json().await?;
        let (left, used) = (number(data.g("balance")), number(data.g("total_used")));
        if left <= 0.0 && used <= 0.0 {
            return Ok(obj! { "plan": "Pay-as-you-go", "message": "Vercel AI Gateway connected. No credit allocation found (BYOK or unfunded account).", "quotas": js::empty() });
        }
        // The free credit of a month, in dollars.
        const CREDIT: f64 = 5.0;
        Ok(obj! { "plan": "Pay-as-you-go", "quotas": obj! {
            "Used (USD)": obj! { "used": js::n(used), "total": 0, "remaining": 0, "remainingPercentage": 100, "unlimited": true },
            "Remaining (USD)": obj! { "used": js::n(left), "total": js::n(CREDIT), "remaining": js::n(left), "remainingPercentage": js::n(left / CREDIT * 100.0), "unlimited": false },
        } })
    };
    ask.await.unwrap_or_else(|e: Failed| said(format!("Vercel AI Gateway error: {}", e.message)))
}

/// `nextMonthlyResetFromSignup(createdAt)`: a month is over on the day somebody
/// signed up, or on its last day.
fn month_ends(since: &Value, now: DateTime<Utc>) -> Option<String> {
    let since = DateTime::from_timestamp_millis(js::date_value(since)?)?.trunc_subsecs(0);
    let months = (now.year() - since.year()) * 12 + now.month() as i32 - since.month() as i32;
    (months.max(0)..=months + 1).filter_map(|n| since.checked_add_months(Months::new(n as u32))).find(|d| *d > now).map(|d| js::iso(d.timestamp_millis()))
}
async fn ollama(a: &Account<'_>) -> Value {
    let Some(key) = a.c.g("apiKey").nes() else { return said("Ollama Cloud API key not available.") };
    let ask = async {
        let mut up = a.by_key("https://ollama.com/api/usage", key).await?;
        if matches!(up.status, 401 | 403) {
            return Ok(said("Ollama Cloud API key invalid or expired."));
        }
        if !up.ok() {
            return Ok(said(format!("Ollama Cloud usage API error ({}).", up.status)));
        }
        let Ok(data) = up.json().await else { return Ok(said("Ollama Cloud usage response was not JSON.")) };
        let headers = wire::headers(&[("authorization", &wire::bearer(key)), JSON, ("content-length", "0")], &NULL);
        let me = match wire::send(a.app, Call::post("https://ollama.com/api/me", headers, "", &a.route)).await {
            Ok(mut up) if up.ok() => up.json().await.unwrap_or_default(),
            _ => NULL.clone(),
        };
        let level = me.g("Plan").s();
        let plan = if level.is_empty() { "Ollama Cloud".to_owned() } else { titled(level) };
        let mut quotas = js::empty();
        for (window, title) in [("session", "Session (5h)"), ("weekly", "Weekly (7d)"), ("monthly", "Monthly")] {
            let usage = data.g("limits").g(window).g("usage");
            let ratio = js::to_number(usage);
            if usage.is_null() || ratio.is_nan() {
                continue;
            }
            let used = js::round(ratio.clamp(0.0, 1.0) * 100.0);
            let ends = if window == "monthly" && level.to_lowercase() == "free" && me.g("CreatedAt").t() { month_ends(me.g("CreatedAt"), Utc::now()) } else { None };
            quotas.set(title, obj! { "used": js::n(used), "total": 100, "remainingPercentage": js::n(100.0 - used), "resetAt": ends.map_or(Value::Null, Value::from), "unlimited": false });
        }
        if quotas.as_object().is_none_or(serde_json::Map::is_empty) {
            let answer = match a.by_key("https://ollama.com/api/balance", key).await {
                Ok(mut up) if up.ok() => up.json().await.unwrap_or_default(),
                _ => NULL.clone(),
            };
            balance(&answer, &mut quotas);
        }
        if quotas.as_object().is_none_or(serde_json::Map::is_empty) {
            return Ok(obj! { "plan": plan, "message": "Ollama Cloud connected. No usage limits reported.", "quotas": quotas });
        }
        Ok(obj! { "plan": plan, "quotas": quotas })
    };
    ask.await.unwrap_or_else(|e: Failed| said(format!("Ollama Cloud error: {}", e.message)))
}
/// The windows of Ollama's credits.
fn balance(answer: &Value, quotas: &mut Value) {
    let own = answer.g("included");
    let cents = |n: f64| js::round(n * 100.0) / 100.0;
    for (window, title) in [("session", "Session (5h)"), ("weekly", "Weekly (7d)")] {
        let w = own.g(window);
        if w.t() {
            let left = w.opt("remaining_percent").map(js::to_number).filter(|n| n.is_finite()).map_or(100.0, percent);
            quotas.set(title, obj! { "used": js::n(cents(100.0 - left)), "total": 100, "remainingPercentage": js::n(left), "resetAt": js::or(w.g("resets_at"), &NULL).clone(), "unlimited": false });
        }
    }
    if own.has("allowance_usd") && own.has("balance_usd") {
        let (all, left) = (number(own.g("allowance_usd")), number(own.g("balance_usd")));
        quotas.set("Allowance ($)", obj! {
            "used": js::n(cents(all - left).max(0.0)), "total": js::n(all), "remainingPercentage": js::n(if all > 0.0 { js::round(left / all * 10000.0) / 100.0 } else { 0.0 }),
            "resetAt": js::or(own.g("period").g("until"), &NULL).clone(), "unlimited": false, "unit": "USD",
        });
    }
    let bought = number(answer.g("purchased").g("balance_usd"));
    if bought > 0.0 {
        quotas.set("Purchased Credits", obj! { "used": 0, "total": js::n(bought), "remainingPercentage": 100, "isCreditBalance": true, "currency": "$" });
    }
}

// ── MiniMax ─────────────────────────────────────────────────────────────────

/// `formatMiniMaxQuotaName(model)`
fn minimax_name(model: &Value) -> String {
    let raw = js::to_string(js::or(either(model, &["model_name", "modelName"]), &"".into()));
    let raw = js::trim(&raw);
    if raw.is_empty() {
        return "MiniMax".into();
    }
    if matches!(raw, "MiniMax-M*" | "general") {
        return "M-series".into();
    }
    let text = jsre!("[_-]+", "g").replace_all(raw, " ").into_owned();
    let text = jsre!(r"\s+", "g").replace_all(&text, " ").into_owned();
    let text = jsre!(r"\b\w", "g").replace_all_fn(js::trim(&text), |m| m.get(js::trim(&text), 0).to_uppercase());
    [(jsre!(r"\bTo\b", "g"), "to"), (jsre!(r"\bTts\b", "g"), "TTS"), (jsre!(r"\bHd\b", "g"), "HD")].into_iter().fold(text, |text, (word, is)| word.replace_all(&text, is).into_owned())
}
/// One of the windows MiniMax counts in: the names of its fields.
struct Window {
    title: &'static str,
    total: [&'static str; 2],
    count: [&'static str; 2],
    left: [&'static str; 2],
    lasts: [&'static str; 2],
    ends: [&'static str; 2],
}
const WINDOWS: [Window; 2] = [
    Window {
        title: "5h",
        total: ["current_interval_total_count", "currentIntervalTotalCount"],
        count: ["current_interval_usage_count", "currentIntervalUsageCount"],
        left: ["current_interval_remaining_percent", "currentIntervalRemainingPercent"],
        lasts: ["remains_time", "remainsTime"],
        ends: ["end_time", "endTime"],
    },
    Window {
        title: "7d",
        total: ["current_weekly_total_count", "currentWeeklyTotalCount"],
        count: ["current_weekly_usage_count", "currentWeeklyUsageCount"],
        left: ["current_weekly_remaining_percent", "currentWeeklyRemainingPercent"],
        lasts: ["weekly_remains_time", "weeklyRemainsTime"],
        ends: ["weekly_end_time", "weeklyEndTime"],
    },
];
impl Window {
    /// How many there are, and how many percent of them are left if it says so.
    fn known(&self, model: &Value) -> (f64, Option<f64>) {
        let left = Some(either(model, &self.left)).filter(|v| !v.is_null()).map(js::to_number).filter(|n| n.is_finite());
        (number(either(model, &self.total)).max(0.0), left.map(percent))
    }
    /// `counts_down`: the count is of what is left.
    fn quota(&self, model: &Value, counts_down: bool) -> Result<Option<Value>, Failed> {
        let (mut total, left) = self.known(model);
        let mut count = number(either(model, &self.count)).max(0.0);
        if total <= 0.0 {
            let Some(left) = left else { return Ok(None) };
            total = 100.0;
            count = js::round(if counts_down { total * (left / 100.0) } else { total * (1.0 - left / 100.0) });
        }
        let used = if counts_down { (total - count).max(0.0) } else { count.min(total) };
        let rest = (total - used).max(0.0);
        let lasts = number(either(model, &self.lasts));
        let ends = if lasts > 0.0 { moment(js::now_ms() as f64 + lasts).ok_or_else(|| Failed::new("Invalid time value"))?.into() } else { reset_at(either(model, &self.ends)) };
        Ok(Some(obj! {
            "used": js::n(used), "total": js::n(total), "remaining": js::n(rest), "remainingPercentage": js::n(left.unwrap_or_else(|| percent(rest / total * 100.0))),
            "resetAt": ends, "unlimited": false,
        }))
    }
}
async fn minimax(a: &Account<'_>) -> Value {
    let Some(key) = a.c.g("apiKey").nes() else { return said("MiniMax API key not available.") };
    let urls = tables::provider(a.c.g("provider").s()).g("usage").g("urls").arr();
    let mut last = String::new();
    for (i, url) in urls.iter().enumerate() {
        match minimax_at(a, url.s(), key, i + 1 < urls.len()).await {
            Ok(Ok(answer)) => return answer,
            Ok(Err(why)) => last = why,
            Err(e) => last = e.message,
        }
    }
    said(if last.is_empty() { "MiniMax connected. Unable to fetch usage.".into() } else { format!("MiniMax connected. Unable to fetch usage: {last}") })
}
/// The answer of one address, or why the next one is asked.
async fn minimax_at(a: &Account<'_>, url: &str, key: &str, has_more: bool) -> Result<Result<Value, String>, Failed> {
    let connected = |why: &str| Ok(Ok(said(format!("MiniMax connected. {why}"))));
    let mut up = a.get(url, &[("authorization", &wire::bearer(key)), JSON, wire::JSON]).await?;
    let raw = up.text().await?;
    let payload = js::parse(&raw).unwrap_or_default();
    let state = either(&payload, &["base_resp", "baseResp"]);
    let code = number(either(state, &["status_code", "statusCode"]));
    let why = js::to_string(js::nullish(either(state, &["status_msg", "statusMsg"]), &"".into()));
    let why = js::trim(&why);
    if matches!(up.status, 401 | 403) || code == 1004.0 || jsre!("token plan|coding plan|invalid api key|invalid key|unauthorized|inactive", "i").test(js::trim(&format!("{why} {raw}"))) {
        return Ok(Ok(said("MiniMax API key invalid or inactive. Use an active Token/Coding Plan key.")));
    }
    if !up.ok() {
        let why = format!("MiniMax usage endpoint error ({})", up.status);
        return if has_more && (matches!(up.status, 404 | 405) || up.status >= 500) { Ok(Err(why)) } else { connected(&why) };
    }
    if code != 0.0 {
        return connected(if why.is_empty() { "Upstream quota API error" } else { why });
    }
    let has_quota = |m: &&Value| WINDOWS.iter().any(|w| matches!(w.known(m), (total, left) if total > 0.0 || left.is_some()));
    let models: Vec<&Value> = either(&payload, &["model_remains", "modelRemains"]).arr().iter().filter(has_quota).collect();
    if models.is_empty() {
        return connected("No quota data was returned.");
    }
    let mut quotas = js::empty();
    for model in models {
        for window in &WINDOWS {
            if let Some(quota) = window.quota(model, url.contains("/coding_plan/remains"))? {
                quotas.set(&format!("{} ({})", minimax_name(model), window.title), quota);
            }
        }
    }
    Ok(Ok(obj! { "quotas": quotas }))
}

// ── Kimi ────────────────────────────────────────────────────────────────────

/// `formatKimiUsageError(status, text)`
fn kimi_error(status: u16, text: &str) -> String {
    let all = js::parse(text).unwrap_or_default();
    let first = all.g("details").at(0);
    let debug = any(&[first.g("debug"), all.g("debug")]);
    let reason = any(&[debug.g("reason"), all.g("reason")]);
    let words = any(&[debug.g("localizedMessage").g("message"), first.g("localizedMessage").g("message"), all.g("message")]);
    let words = if words.t() { js::to_string(words) } else { String::new() };
    if status == 401 {
        return "Kimi authentication expired. Please re-authorize.".into();
    }
    let code = if all.g("code").t() { js::to_string(all.g("code")) } else { String::new() };
    let is_plan = || reason == "REASON_FEATURE_NO_PERMISSION" || jsre!("permission_denied|do not have permission|subscribe", "i").test(&format!("{code} {words} {text}"));
    if status == 403 && is_plan() {
        return if words.is_empty() { "Kimi connected, but this account has no permission to view usage. Subscribe to Kimi Code to access quota.".into() } else { words };
    }
    let words = start_of(if words.is_empty() { text } else { &words }, 100);
    if words.is_empty() { format!("Kimi Coding connected. API Error {status}") } else { format!("Kimi Coding connected. API Error {status}: {words}") }
}
fn kimi_quota(used: f64, total: f64, left: Option<f64>, ends: Value) -> Value {
    let left = left.unwrap_or(total - used.max(0.0)).max(0.0);
    obj! { "used": js::n(used.max(0.0)), "total": js::n(total), "remainingPercentage": js::n(left / total * 100.0), "resetAt": ends, "unlimited": false }
}
async fn kimi(a: &Account<'_>) -> Value {
    let mut headers: Headers = vec![];
    if let Some(key) = a.c.g("apiKey").nes() {
        headers.push(("x-api-key".into(), key.into()));
    } else if let Some(token) = a.token() {
        headers.push(("authorization".into(), wire::bearer(token)));
        executor::hook("kimiHeaders", &mut headers, a.c);
    } else {
        return said("Kimi access token or API key not available.");
    }
    headers.extend([wire::JSON, JSON].map(|(k, v)| (k.to_owned(), v.to_owned())));
    const PLAN: &str = "Kimi Coding";
    let ask = async {
        let mut up = wire::send(a.app, Call::get("https://api.kimi.com/coding/v1/usages", headers, &a.route)).await?;
        let text = up.text().await.unwrap_or_default();
        if !up.ok() {
            return Ok(planned(PLAN, kimi_error(up.status, &text)));
        }
        let Ok(data) = js::parse(if text.is_empty() { "{}" } else { &text }) else { return Ok(planned(PLAN, "Kimi Coding connected. Invalid JSON response from API.")) };
        let mut quotas = js::empty();
        let usage = data.g("usage");
        let total = finite_or_0(either(usage, &["limit", "Limit"]));
        if total > 0.0 {
            let ends = any(&[usage.g("resetTime"), usage.g("ResetTime"), usage.g("reset_at"), usage.g("resetAt")]);
            quotas.set("Weekly", kimi_quota(finite_or_0(either(usage, &["used", "Used"])), total, finite(either(usage, &["remaining", "Remaining"])), reset_at(ends)));
        }
        for item in data.g("limits").arr() {
            let detail = item.g("detail");
            let total = finite_or_0(either(detail, &["limit", "Limit"]));
            if total > 0.0 {
                let left = finite(either(detail, &["remaining", "Remaining"])).unwrap_or(total);
                let ends = any(&[detail.g("resetTime"), detail.g("reset_at"), detail.g("resetAt")]);
                quotas.set("Ratelimit", kimi_quota((total - left).max(0.0), total, Some(left), reset_at(ends)));
            }
        }
        let level = data.g("user").g("membership").g("level");
        let level = if level.t() { js::to_string(level) } else { String::new() };
        let plan = match level.as_str() {
            "LEVEL_BASIC" => "Moderato".into(),
            "LEVEL_INTERMEDIATE" => "Allegretto".into(),
            "LEVEL_ADVANCED" => "Allegro".into(),
            "LEVEL_STANDARD" => "Vivace".into(),
            level => level.strip_prefix("LEVEL_").unwrap_or(level).to_lowercase(),
        };
        let plan = if plan.is_empty() { PLAN } else { &plan };
        if quotas.as_object().is_some_and(|q| !q.is_empty()) {
            return Ok(obj! { "plan": plan, "quotas": quotas });
        }
        Ok(planned(plan, "Kimi Coding connected. Usage tracked per request."))
    };
    ask.await.unwrap_or_else(|e: Failed| said(format!("Kimi Coding connected. Unable to fetch usage: {}", e.message)))
}

// ── Zed ─────────────────────────────────────────────────────────────────────

/// `parseZedUsageLimit(limit)`: how many, or `None` for as many as one likes.
fn zed_limit(limit: &Value) -> Option<f64> {
    if limit == "unlimited" || limit.g("unlimited") == &Value::Bool(true) || js::trim(limit.s()) == "unlimited" {
        return None;
    }
    let own = |v: &Value| v.num().filter(|n| n.is_finite());
    let number = own(limit).or_else(|| limit.as_str().map(js::str_to_number).filter(|n| n.is_finite())).or_else(|| own(either(limit, &["limited", "Limited"])));
    Some(number.unwrap_or(0.0).max(0.0))
}
fn zed_quota(used: &Value, limit: &Value, ends: &Value) -> Value {
    let used = finite_or_0(used).max(0.0);
    let row = |used: f64, total: f64, left: f64, unlimited: bool| obj! { "used": js::n(used), "total": js::n(total), "remainingPercentage": js::n(left), "resetAt": ends.clone(), "unlimited": unlimited };
    match zed_limit(limit) {
        None => row(used, 0.0, 100.0, true),
        Some(total) if total > 0.0 => row(used.min(total), total, (total - used).max(0.0) / total * 100.0, false),
        Some(_) => row(used, 0.0, 0.0, false),
    }
}
/// `formatZedPlanLabel(plan)`
fn zed_plan(plan: &Value) -> String {
    let raw = if plan.t() { js::to_string(plan) } else { String::new() };
    let raw = js::trim(&raw);
    if raw.is_empty() {
        return "Zed".into();
    }
    jsre!(r"\s+").split(&raw.replace('_', " ")).into_iter().map(titled).collect::<Vec<_>>().join(" ")
}
/// `parseZedAuthenticatedUserUsage(userInfo)`
fn zed_usage(user: &Value) -> Value {
    let plan = user.g("plan");
    let id = any(&[plan.g("plan_v3"), plan.g("plan_v2"), plan.g("plan"), user.g("plan_v3")]);
    let ends = [plan.g("subscription_period").g("ended_at"), plan.g("subscriptionPeriod").g("endedAt")].into_iter().map(reset_at).find(Value::t).unwrap_or_default();
    let usage = plan.g("usage");
    let (edits, requests) = (any(&[usage.g("edit_predictions"), usage.g("editPredictions")]), any(&[usage.g("model_requests"), usage.g("modelRequests")]));
    let mut quotas = js::empty();
    if edits.t() {
        quotas.set("Edit Predictions", zed_quota(edits.g("used"), edits.g("limit"), &ends));
    }
    let mut note = NULL.clone();
    if requests.t() {
        if zed_limit(requests.g("limit")).is_none_or(|n| n > 0.0) {
            quotas.set("Hosted Model Requests", zed_quota(requests.g("used"), requests.g("limit"), &ends));
        } else {
            note = "Hosted AI models are billed per token (not request count). Edit Predictions are tracked below. Token spend is on dashboard.zed.dev.".into();
        }
    }
    let is_trial = plan.g("trial_started_at").t() || plan.g("trialStartedAt").t();
    let owes = plan.g("has_overdue_invoices").t() || plan.g("hasOverdueInvoices").t();
    let mut label = zed_plan(id);
    if is_trial && !label.to_lowercase().contains("trial") {
        label.push_str(" (Trial active)");
    }
    if owes {
        note = "This Zed account has overdue invoices. Usage may be blocked until billing is resolved.".into();
    }
    obj! { "plan": label, "quotas": quotas, "message": note, "hasOverdueInvoices": owes, "trialStarted": is_trial, "planId": id.clone(), "resetAt": ends }
}
async fn zed(a: &Account<'_>) -> Value {
    let own = a.c.g("providerSpecificData");
    let Some(token) = a.token().map(js::trim).filter(|t| !t.is_empty()) else { return said("Zed access token not available. Re-connect Zed to view quota.") };
    if !own.g("userId").t() {
        return said("Zed credential is missing user id. Re-connect Zed to view quota.");
    }
    let mut headers = wire::headers(&[JSON, ("authorization", &format!("{} {token}", js::to_string(own.g("userId"))))], &NULL);
    if own.g("systemId").t() {
        headers.push(("x-zed-system-id".into(), js::to_string(own.g("systemId"))));
    }
    let ask = async {
        let mut up = wire::send(a.app, Call::get("https://cloud.zed.dev/client/users/me", headers, &a.route)).await?;
        let text = up.text().await?;
        let user = if text.is_empty() { NULL.clone() } else { js::parse(&text).unwrap_or_else(|_| obj! { "raw": text.as_str() }) };
        if up.ok() {
            return Ok(zed_usage(&user));
        }
        if matches!(up.status, 401 | 403) {
            return Ok(said("Zed authentication failed. Sign in again from the dashboard or Zed editor."));
        }
        let status = format!("HTTP {}", up.status).into();
        Err(Failed::new(js::to_string(any(&[user.g("message"), user.g("error").g("message"), user.g("error"), &text.as_str().into(), &status]))))
    };
    ask.await.unwrap_or_else(|e: Failed| said(format!("Zed error: {}", e.message)))
}

// ── Codex ───────────────────────────────────────────────────────────────────

/// `getCodexRateLimitBody(snapshot)`
fn codex_limit(all: &Value) -> &Value {
    let own = all.g("rate_limit");
    if own.is_object() || own.is_array() { own } else if all.is_object() { all } else { &NULL }
}
/// The limits for something besides the usual requests.
fn codex_extra<'a>(data: &'a Value, fields: [&str; 2], ids: [&str; 3], is_it: fn(&str) -> bool) -> &'a Value {
    let own = any(&fields.map(|f| data.g(f)));
    if own.t() {
        return own;
    }
    let by_id = data.g("rate_limits_by_limit_id");
    if by_id.is_object() {
        return any(&ids.map(|id| by_id.g(id)));
    }
    let name = |e: &Value| js::to_string(js::or(any(&[e.g("limit_name"), e.g("metered_feature"), e.g("id")]), &"".into())).to_lowercase();
    data.g("additional_rate_limits").arr().iter().find(|e| is_it(&name(e))).unwrap_or(&NULL)
}
async fn codex(a: &Account<'_>) -> Said {
    let ask = async {
        let token = js::opt_to_string(a.c.opt("accessToken"));
        let mut up = a.by_key(address("codex"), &token).await?;
        if !up.ok() {
            return Ok(said(format!("Codex connected. Usage API temporarily unavailable ({}).", up.status)));
        }
        let data = up.json().await?;
        if data.is_null() {
            return Err(Failed::new("Cannot read properties of null (reading 'rate_limit')"));
        }
        let usual = any(&[data.g("rate_limit"), data.g("rate_limits"), data.g("rate_limits_by_limit_id").g("codex")]);
        let review = codex_extra(&data, ["code_review_rate_limit", "review_rate_limit"], ["code_review", "codex_review", "review"], |id| id.contains("review"));
        let spark = codex_extra(&data, ["spark_rate_limit", "gpt_5_3_codex_spark_rate_limit"], ["gpt-5.3-codex-spark", "gpt_5_3_codex_spark", "spark"], |id| id.contains("spark"));
        let mut quotas = js::empty();
        for (prefix, all) in [("", usual), ("review_", review), ("spark_", spark)] {
            let own = codex_limit(all);
            for (name, fields) in [("session", ["primary_window", "primary"]), ("weekly", ["secondary_window", "secondary"])] {
                let window = any(&[own.g(fields[0]), own.g(fields[1]), all.g(fields[0]), all.g(fields[1])]);
                if own.is_null() || !window.t() {
                    continue;
                }
                let used = percent(finite_or_0(either(window, &["used_percent", "percent_used"])));
                quotas.set(&format!("{prefix}{name}"), obj! {
                    "used": js::n(used), "total": 100, "remaining": js::n(100.0 - used), "resetAt": reset_at(either(window, &["reset_at", "resets_at", "resetAt"])), "unlimited": false,
                });
            }
        }
        let is_over = |all: &Value| js::or(codex_limit(all).g("limit_reached"), &false.into()).clone();
        Ok(obj! {
            "plan": js::or(any(&[data.g("plan_type"), data.g("summary").g("plan")]), &"unknown".into()).clone(),
            "limitReached": is_over(usual), "reviewLimitReached": is_over(review), "sparkLimitReached": is_over(spark),
            "resetCredits": obj! { "availableCount": js::n(finite_or_0(data.g("rate_limit_reset_credits").g("available_count")).max(0.0)) },
            "quotas": quotas,
        })
    };
    ask.await.map_err(|e: Failed| Failed::new(format!("Failed to fetch Codex usage: {}", e.message)))
}

/// `getUsageForProvider(connection, proxyOptions)`
async fn usage(a: &Account<'_>) -> Said {
    Ok(match a.c.g("provider").s() {
        "codex" => return codex(a).await,
        "ollama" => ollama(a).await,
        "glm" | "glm-cn" => glm(a).await,
        "minimax" | "minimax-cn" => minimax(a).await,
        "vercel-ai-gateway" => vercel(a).await,
        "kimi" => kimi(a).await,
        "deepseek" => deepseek(a).await,
        "opencode-go" => opencode(a, "OpenCode Go", "subscription").await,
        "opencode-zen" => opencode(a, "OpenCode Zen", "billing").await,
        "zed" => zed(a).await,
        "synthetic" => synthetic(a).await,
        "clinepass" => clinepass(a).await,
        other => said(format!("Usage API not implemented for {other}")),
    })
}

// ── the calls ───────────────────────────────────────────────────────────────

/// `refreshAndUpdateCredentials(connection, force)`: the account with a token that
/// still works, or why it has to sign in again.
async fn fresh(app: &App, c: Value, force: bool) -> Result<Value, String> {
    let c = blocking(|| connections::get(&app.db, c.g("id").s())).ok().flatten().unwrap_or(c);
    let provider = c.g("provider").s();
    if !force && !tokens::is_due(provider, &c) {
        return Ok(c);
    }
    let new = if c.g("refreshToken").t() { tokens::renew_once(app, provider, &c).await } else { NULL.clone() };
    if matches!(new.g("error").s(), "unrecoverable_refresh_error" | "refresh_token_reused" | "invalid_request" | "invalid_grant") {
        return Err("Refresh token invalid or reused. Please re-authorize the connection.".into());
    }
    if new.is_null() {
        return if c.g("accessToken").t() { Ok(c) } else { Err("Failed to refresh credentials. Please re-authorize the connection.".into()) };
    }
    keep(app, c.g("id").s(), &new).map(|update| js::spread(&c, &update))
}
/// Writes new tokens down; what was written.
pub fn keep(app: &App, id: &str, new: &Value) -> Result<Value, String> {
    let mut update = js::empty();
    for k in ["accessToken", "refreshToken", "idToken", "lastRefreshAt"] {
        update.set_opt(k, new.opt(k).filter(|v| v.t()).cloned());
    }
    if new.g("expiresIn").t() {
        update.set("expiresAt", tokens::ends_at(new.g("expiresIn")).ok_or("Invalid time value")?);
        update.set("expiresIn", new.g("expiresIn").clone());
    } else {
        update.set_opt("expiresAt", new.opt("expiresAt").filter(|v| v.t()).cloned());
    }
    blocking(|| connections::update(&app.db, id, &update)).map_err(|e| e.to_string())?;
    Ok(update)
}
/// `AUTH_EXPIRED_PATTERNS`
fn is_over(why: &str) -> bool {
    let why = why.to_lowercase();
    ["expired", "authentication", "unauthorized", "401", "re-authorize"].iter().any(|p| why.contains(p))
}
fn route(app: &App, c: &Value) -> Route {
    let way = blocking(|| app.proxies.resolve(&app.db, c.g("providerSpecificData"), "undefined", &[]));
    Route { strict: false, pool: None, ..Route::of(&way) }
}
fn plain(status: u16, body: &Value) -> Answer {
    Ok(Reply::plain(status, body))
}
fn refused(status: u16, why: &str) -> Answer {
    plain(status, &obj! { "error": why })
}
/// The account a call is about.
fn find(ask: &Ask<'_>) -> Result<Option<Value>, Stop> {
    Ok(blocking(|| connections::get(&ask.app.db, &ask.id))?)
}

pub async fn of_account(ask: &Ask<'_>) -> Answer {
    let app: &App = ask.app;
    let Some(mut c) = find(ask)? else { return refused(404, "Connection not found") };
    let provider = c.g("provider").s().to_owned();
    let signed_in = c.g("authType") == "oauth";
    let by_key = matches!(c.g("authType").s(), "apikey" | "api_key") && tables::registry_entry(&provider).g("features").g("usageApikey").t();
    if !signed_in && !by_key {
        return ok(&said("Usage not available for this connection"));
    }
    // Renewing Google's tokens needs a secret that is not repeated here.
    if executor::is_in_node(&provider) || (signed_in && provider == "gemini") {
        return Err(Stop::Node);
    }
    let route = route(app, &c);
    if signed_in {
        c = match fresh(app, c, false).await {
            Ok(c) => c,
            Err(why) => {
                log::err(&format!("[Usage API] Credential refresh failed: Error: {why}"));
                return refused(401, &format!("Credential refresh failed: {why}"));
            }
        };
    }
    let mut found = usage(&Account { app, c: &c, route: route.clone() }).await;
    if signed_in && c.g("refreshToken").t() && found.as_ref().is_ok_and(|u| is_over(u.g("message").s())) {
        match fresh(app, c, true).await {
            Ok(c) => found = usage(&Account { app, c: &c, route }).await,
            Err(why) => log::err(&format!("[Usage] {provider}: force refresh failed: {why}")),
        }
    }
    match found {
        Ok(found) => ok(&found),
        Err(e) => {
            log::err(&format!("[Usage] {provider}: {e}"));
            refused(500, &e.message)
        }
    }
}

/// The Codex account a call about resets is for, with a token that works.
async fn codex_account(ask: &Ask<'_>) -> Result<(Value, Route), Stop> {
    let refused = |status, why: &str| Err(Stop::Refused(Reply::plain(status, &obj! { "error": why })));
    let Some(c) = find(ask)? else { return refused(404, "Connection not found") };
    if c.g("provider") != "codex" {
        return refused(400, "Codex reset credits are only available for Codex connections.");
    }
    if !matches!(c.g("authType").s(), "oauth" | "access_token") {
        return refused(400, "Codex reset credits require an OAuth or access-token connection.");
    }
    if executor::is_in_node("codex") {
        return Err(Stop::Node);
    }
    let route = route(ask.app, &c);
    if c.g("authType") != "oauth" {
        return Ok((c, route));
    }
    match fresh(ask.app, c, false).await {
        Ok(c) => Ok((c, route)),
        Err(why) => {
            log::err(&format!("[Codex Reset Credits API] Credential refresh failed: Error: {why}"));
            refused(401, &format!("Credential refresh failed: {why}"))
        }
    }
}
fn may_renew(c: &Value) -> bool {
    c.g("authType") == "oauth" && c.g("refreshToken").t()
}
const NO_TOKEN: &str = "No Codex access token available. Please re-authorize the connection.";
/// `getCodexRateLimitResetCredits(accessToken, proxyOptions, providerSpecificData)`
async fn credits(app: &App, c: &Value, route: &Route) -> Said {
    let Some(token) = c.g("accessToken").nes() else { return Err(Failed::new(NO_TOKEN)) };
    let own = c.g("providerSpecificData");
    let mut headers = wire::headers(&[("authorization", &wire::bearer(token)), JSON, ("OpenAI-Beta", "codex-1"), ("originator", "codex_cli_rs")], &NULL);
    let account = any(&[own.g("workspaceId"), own.g("accountId"), own.g("chatgptAccountId")]);
    if account.t() {
        headers.push(("ChatGPT-Account-ID".into(), js::to_string(account)));
    }
    let url = tables::provider("codex").g("usage").g("resetCreditsUrl").s();
    let mut up = wire::send(app, Call::get(url, headers, route)).await?;
    let data = up.json().await.unwrap_or_default();
    if !up.ok() {
        let usual = format!("Codex reset credits API unavailable ({}).", up.status).into();
        return Err(Failed::new(js::to_string(any(&[data.g("message"), data.g("error"), data.g("detail"), &usual]))));
    }
    let date = |v: &Value| match v.num() {
        _ if !v.t() => None,
        Some(n) => moment(if n < 1e12 { n * 1000.0 } else { n }),
        None => js::date_value(v).map(js::iso),
    };
    let when = |c: &Value, names: [&str; 2]| date(either(c, &names)).map_or(Value::Null, Value::from);
    let all: Vec<Value> = data.g("credits").arr().iter().map(|c| obj! {
        "status": js::to_string(js::or(c.g("status"), &"unknown".into())), "grantedAt": when(c, ["granted_at", "grantedAt"]), "expiresAt": when(c, ["expires_at", "expiresAt"]),
    }).collect();
    Ok(obj! { "availableCount": js::n(finite_or_0(either(&data, &["available_count", "availableCount"])).max(0.0)), "credits": all })
}
fn broken(e: &Failed) -> Answer {
    log::err(&format!("[Codex Reset Credits] codex: {e}"));
    refused(500, &e.message)
}
pub async fn resets(ask: &Ask<'_>) -> Answer {
    let (mut c, route) = codex_account(ask).await?;
    let mut found = credits(ask.app, &c, &route).await;
    if may_renew(&c) && found.as_ref().is_err_and(|e| is_over(&e.message)) {
        c = match fresh(ask.app, c, true).await {
            Ok(c) => c,
            Err(why) => return broken(&Failed::new(why)),
        };
        found = credits(ask.app, &c, &route).await;
    }
    match found {
        Ok(found) => ok(&found),
        Err(e) => broken(&e),
    }
}

/// `consumeCodexRateLimitResetCredit(accessToken, redeemRequestId)`: the status and
/// what was said.
async fn redeem(app: &App, c: &Value, route: &Route, id: &str) -> Result<(u16, Value), Failed> {
    let Some(token) = c.g("accessToken").nes() else { return Err(Failed::new(NO_TOKEN)) };
    let url = tables::provider("codex").g("usage").g("resetCreditsConsumeUrl").s();
    let headers = wire::headers(&[("authorization", &wire::bearer(token)), JSON, wire::JSON], &NULL);
    let ask = async {
        let mut up = wire::send(app, Call::post(url, headers, wire::text(&obj! { "redeem_request_id": id }), route)).await?;
        let data = if up.status == 204 { String::new() } else { up.text().await? };
        let data = if data.is_empty() { NULL.clone() } else { js::parse(&data).map_err(|_| Failed::new(vr_core::json_error::message(&data)))? };
        Ok((up.status, data))
    };
    ask.await.map_err(|e: Failed| Failed::new(format!("Failed to consume Codex reset credit: {}", e.message)))
}
pub async fn reset(ask: &Ask<'_>) -> Answer {
    let (c, route) = codex_account(ask).await?;
    let id = js::uuid();
    let (mut status, mut said) = match redeem(ask.app, &c, &route, &id).await {
        Ok(found) => found,
        Err(e) => return broken(&e),
    };
    let words = [said.g("message"), said.g("code"), said.g("detail"), said.g("error")];
    if may_renew(&c) && words.iter().any(|w| w.t() && is_over(&js::to_string(w))) {
        let again = async { redeem(ask.app, &fresh(ask.app, c, true).await.map_err(Failed::new)?, &route, &id).await };
        match again.await {
            Ok(found) => (status, said) = found,
            Err(e) => log::err(&format!("[Codex Reset Credits] force refresh failed: {e}")),
        }
    }
    let fine = (200..300).contains(&status);
    let (code, windows) = (said.g("code"), finite_or_0(said.g("windows_reset")));
    if fine && (code == "reset" || windows > 0.0) {
        return ok(&obj! { "code": js::or(code, &NULL).clone(), "reset": true, "windows_reset": js::n(windows), "redeemRequestId": id, "credit": js::or(said.g("credit"), &NULL).clone() });
    }
    if fine && code == "no_credit" {
        return plain(409, &obj! { "code": "no_credit", "reset": false, "windows_reset": js::n(windows), "message": "No Codex reset credits available." });
    }
    plain(if (400..500).contains(&status) { status } else { 502 }, &obj! {
        "code": js::or(code, &"unknown_response".into()).clone(), "reset": false, "windows_reset": js::n(windows),
        "message": js::or(said.g("message"), &"Codex reset credit consume returned an unexpected response.".into()).clone(),
    })
}
/// The same for Claude, whose sign-in only Node knows.
pub async fn claude_reset(ask: &Ask<'_>) -> Answer {
    let Some(c) = find(ask)? else { return refused(404, "Connection not found") };
    if c.g("provider") != "claude" || c.g("authType") != "oauth" {
        return refused(400, "Limit reset is only available for Claude OAuth connections.");
    }
    Err(Stop::Node)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_minimax() {
        for (raw, name) in [("MiniMax-M*", "M-series"), ("speech-02-hd", "Speech 02 HD"), ("text_to--speech tts", "Text to Speech TTS"), (" ", "MiniMax"), ("hailuo_2.3x", "Hailuo 2.3x")] {
            assert_eq!(minimax_name(&obj! { "model_name": raw }), name, "{raw}");
        }
    }
    #[test]
    fn end_of_a_month() {
        let at = |t: &str| DateTime::parse_from_rfc3339(t).unwrap().to_utc();
        for (since, now, ends) in [
            ("2026-01-31T10:00:00.5Z", "2026-02-10T00:00:00Z", "2026-02-28T10:00:00.000Z"),
            ("2026-01-31T10:00:00Z", "2026-02-28T10:00:00Z", "2026-03-31T10:00:00.000Z"),
            ("2025-12-05T00:00:00Z", "2026-12-26T00:00:00Z", "2027-01-05T00:00:00.000Z"),
            ("2027-01-05T00:00:00Z", "2026-12-26T00:00:00Z", "2027-01-05T00:00:00.000Z"),
        ] {
            assert_eq!(month_ends(&since.into(), at(now)).as_deref(), Some(ends), "{since} {now}");
        }
    }
}
