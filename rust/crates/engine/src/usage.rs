//! Port of `utils/usageTracking.js` and `chatCore/requestDetail.js`: token
//! counts in every provider's shape.

use vr_core::js::{self, *};
use vr_core::obj;

const BUFFER_TOKENS: f64 = 2000.0;

/// `a + n` with JS semantics for numbers and numeric nothing.
fn plus(v: &Value, by: f64) -> Value {
    match v {
        Value::String(s) => format!("{s}{}", num_to_string(by)).into(),
        _ => n(to_number(v) + by),
    }
}
fn or0(v: &Value) -> Value {
    if v.t() { v.clone() } else { json!(0) }
}
fn first<'a>(v: &'a Value, keys: &[&str]) -> &'a Value {
    keys.iter().map(|k| v.g(k)).find(|v| v.t()).unwrap_or(&NULL)
}

/// `addBufferToUsage(usage)`
pub fn add_buffer(usage: &Value) -> Value {
    if !usage.objlike() {
        return usage.clone();
    }
    let mut out = usage.clone();
    for k in ["input_tokens", "prompt_tokens"] {
        if out.has(k) {
            out.set(k, plus(out.g(k), BUFFER_TOKENS));
        }
    }
    if out.has("total_tokens") {
        out.set("total_tokens", plus(out.g("total_tokens"), BUFFER_TOKENS));
    } else if out.has("prompt_tokens") && out.has("completion_tokens") {
        out.set("total_tokens", n(to_number(out.g("prompt_tokens")) + to_number(out.g("completion_tokens"))));
    }
    out
}
/// `filterUsageForFormat(usage, targetFormat)`
pub fn filter_for_format(usage: &Value, format: &str) -> Value {
    if !usage.objlike() {
        return usage.clone();
    }
    let fields: &[&str] = match format {
        "claude" => &["input_tokens", "output_tokens", "cache_read_input_tokens", "cache_creation_input_tokens", "estimated"],
        "gemini" | "gemini-cli" | "antigravity" => {
            &["promptTokenCount", "candidatesTokenCount", "totalTokenCount", "cachedContentTokenCount", "thoughtsTokenCount", "estimated"]
        }
        "openai-responses" | "openai-response" => &["input_tokens", "output_tokens", "input_tokens_details", "output_tokens_details", "estimated"],
        _ => &[
            "prompt_tokens", "completion_tokens", "total_tokens", "cached_tokens", "reasoning_tokens", "prompt_tokens_details",
            "completion_tokens_details", "estimated",
        ],
    };
    let mut out = json!({});
    for k in fields {
        out.set_opt(k, usage.opt(k).cloned());
    }
    out
}

/// `normalizeUsage(usage)`: numbers only, `Null` when nothing is left.
pub fn normalize(u: &Value) -> Value {
    if !u.is_object() {
        return Value::Null;
    }
    let mut out = json!({});
    for k in [
        "prompt_tokens", "completion_tokens", "total_tokens", "cache_read_input_tokens", "cache_creation_input_tokens", "cached_tokens",
        "reasoning_tokens",
    ] {
        let v = to_number(u.g(k));
        if !u.g(k).is_null() && v.is_finite() {
            out.set(k, n(v));
        }
    }
    for k in ["prompt_tokens_details", "completion_tokens_details"] {
        if u.g(k).objlike() {
            out.set(k, u.g(k).clone());
        }
    }
    if out == json!({}) { Value::Null } else { out }
}
/// `canonicalizeUsage(usage)`: OpenAI names, prompt includes cached tokens.
pub fn canonicalize(u: &Value) -> Value {
    if !u.is_object() {
        return Value::Null;
    }
    let num = |v: &Value| Some(to_number(v)).filter(|f| f.is_finite()).unwrap_or(0.0);
    let details = u.g("prompt_tokens_details");
    let completion = num(nullish(u.g("completion_tokens"), u.g("output_tokens")));
    let creation = num(nullish(u.g("cache_creation_input_tokens"), details.g("cache_creation_tokens")));
    let mut prompt = num(nullish(u.g("prompt_tokens"), u.g("input_tokens")));
    let cached = if !u.has("cached_tokens") && (u.has("cache_read_input_tokens") || u.has("cache_creation_input_tokens")) {
        let read = num(u.g("cache_read_input_tokens"));
        prompt += read + creation;
        read
    } else {
        num(nullish(u.g("cached_tokens"), details.g("cached_tokens")))
    };
    let reasoning = num(u.g("reasoning_tokens"));
    obj! {
        "prompt_tokens": n(prompt), "completion_tokens": n(completion), "total_tokens": n(prompt + completion),
        "cached_tokens": n(cached), "cache_creation_input_tokens": n(creation), "reasoning_tokens": M((reasoning > 0.0).then(|| n(reasoning))),
    }
}
/// `hasValidUsage(usage)`
pub fn has_valid(u: &Value) -> bool {
    u.objlike()
        && ["prompt_tokens", "completion_tokens", "total_tokens", "input_tokens", "output_tokens", "promptTokenCount", "candidatesTokenCount"]
            .iter()
            .any(|k| u.g(k).as_f64().is_some_and(|v| v > 0.0))
}
/// `hasZeroCompletionWithContent(usage, length)`: text was streamed but the
/// provider reports no output tokens.
pub fn has_zero_completion(u: &Value, content: usize) -> bool {
    u.objlike() && content > 0 && nullish(u.g("completion_tokens"), u.g("output_tokens")).as_f64() == Some(0.0)
}
/// `fixZeroCompletionUsage(usage, length)`
pub fn fix_zero_completion(u: &Value, content: usize) -> Value {
    let est = estimate_output_tokens(content);
    let mut out = spread(u, &json!({ "estimated": true }));
    if out.has("completion_tokens") {
        out.set("completion_tokens", n(est));
        let prompt = if out.g("prompt_tokens").t() { to_number(out.g("prompt_tokens")) } else { 0.0 };
        out.set("total_tokens", n(prompt + est));
    }
    if out.has("output_tokens") {
        out.set("output_tokens", n(est));
    }
    out
}

/// `extractUsage(chunk)`: usage of one stream event in any provider format.
pub fn extract(c: &Value) -> Value {
    if !c.objlike() {
        return Value::Null;
    }
    let claude = |u: &Value, prompt: &[&str], completion: &[&str]| {
        normalize(&obj! {
            "prompt_tokens": or0(first(u, prompt)), "completion_tokens": or0(first(u, completion)),
            "cache_read_input_tokens": U(u.opt("cache_read_input_tokens")), "cache_creation_input_tokens": U(u.opt("cache_creation_input_tokens")),
        })
    };
    let kind = c.g("type").s();
    let u = c.g("message").g("usage");
    if kind == "message_start" && u.objlike() {
        return claude(u, &["input_tokens"], &["output_tokens"]);
    }
    let u = c.g("usage");
    if kind == "message_delta" && u.objlike() {
        return claude(u, &["prompt_tokens", "input_tokens"], &["completion_tokens", "output_tokens"]);
    }
    let r = c.g("response").g("usage");
    if matches!(kind, "response.completed" | "response.done") && r.objlike() {
        let cached = r.g("input_tokens_details").opt("cached_tokens");
        return normalize(&obj! {
            "prompt_tokens": or0(first(r, &["input_tokens", "prompt_tokens"])), "completion_tokens": or0(first(r, &["output_tokens", "completion_tokens"])),
            "cached_tokens": U(cached), "reasoning_tokens": U(r.g("output_tokens_details").opt("reasoning_tokens")),
            "prompt_tokens_details": M(cached.filter(|v| v.t()).map(|v| json!({ "cached_tokens": v }))),
        });
    }
    if u.objlike() && u.has("prompt_tokens") {
        return normalize(&json!({
            "prompt_tokens": u.g("prompt_tokens"), "completion_tokens": or0(u.g("completion_tokens")),
            "cached_tokens": or(u.g("prompt_tokens_details").g("cached_tokens"), u.g("prompt_cache_hit_tokens")),
            "reasoning_tokens": u.g("completion_tokens_details").g("reasoning_tokens"),
            "prompt_tokens_details": u.g("prompt_tokens_details"), "completion_tokens_details": u.g("completion_tokens_details"),
        }));
    }
    let m = or(c.g("usageMetadata"), c.g("response").g("usageMetadata"));
    if m.objlike() {
        return normalize(&json!({
            "prompt_tokens": or0(m.g("promptTokenCount")), "completion_tokens": or0(m.g("candidatesTokenCount")), "total_tokens": m.g("totalTokenCount"),
            "cached_tokens": m.g("cachedContentTokenCount"), "reasoning_tokens": m.g("thoughtsTokenCount"),
        }));
    }
    if c.g("done") == &Value::Bool(true) && c.g("prompt_eval_count").is_number() {
        let (p, e) = (or0(c.g("prompt_eval_count")), or0(c.g("eval_count")));
        return normalize(&json!({
            "prompt_tokens": p, "completion_tokens": e, "total_tokens": n(to_number(&p) + to_number(&e)),
            "cached_tokens": or0(c.g("prompt_eval_cached_count")),
        }));
    }
    Value::Null
}
/// `mergeUsage(prev, next)`: largest value per counter.
pub fn merge(prev: &Value, next: &Value) -> Value {
    if !prev.t() || !next.t() {
        return if prev.t() { prev.clone() } else { next.clone() };
    }
    let mut out = prev.clone();
    for (k, v) in next.as_object().into_iter().flatten() {
        if let Some(f) = v.as_f64() {
            out.set(k, n(js::max(out.g(k).as_f64().unwrap_or(0.0), f)));
        } else if v.objlike() {
            out.set(k, v.clone());
        }
    }
    out
}

/// `estimateInputTokens(body)`
pub fn estimate_input_tokens(body: &Value) -> f64 {
    if body.objlike() { (js::len(&stringify(body)) as f64 / 4.0).ceil() } else { 0.0 }
}
/// `estimateOutputTokens(length)`
pub fn estimate_output_tokens(content: usize) -> f64 {
    if content == 0 { 0.0 } else { (content / 4).max(1) as f64 }
}
/// `estimateUsage(body, length, format)` with the input side already counted.
pub fn estimate(input: f64, content: usize, format: &str) -> Value {
    let out = estimate_output_tokens(content);
    add_buffer(&if format == "claude" {
        json!({ "input_tokens": n(input), "output_tokens": n(out), "estimated": true })
    } else {
        json!({ "prompt_tokens": n(input), "completion_tokens": n(out), "total_tokens": n(input + out), "estimated": true })
    })
}

/// `extractUsageFromResponse(body)`: usage of a complete response.
pub fn extract_from_response(b: &Value) -> Value {
    if !b.objlike() {
        return Value::Null;
    }
    let u = b.g("usage");
    if u.has("input_tokens") {
        let cached = u.g("input_tokens_details").opt("cached_tokens").filter(|v| !v.is_null()).or(u.opt("cached_tokens"));
        return obj! {
            "prompt_tokens": or0(u.g("input_tokens")), "completion_tokens": or0(u.g("output_tokens")),
            "cache_read_input_tokens": U(u.opt("cache_read_input_tokens")), "cache_creation_input_tokens": U(u.opt("cache_creation_input_tokens")),
            "cached_tokens": U(cached),
        };
    }
    if u.has("prompt_tokens") {
        return obj! {
            "prompt_tokens": or0(u.g("prompt_tokens")), "completion_tokens": or0(u.g("completion_tokens")),
            "cached_tokens": U(u.g("prompt_tokens_details").opt("cached_tokens")),
            "reasoning_tokens": U(u.g("completion_tokens_details").opt("reasoning_tokens")),
        };
    }
    let m = or(b.g("usageMetadata"), b.g("response").g("usageMetadata"));
    if m.objlike() {
        let num = |k: &str| to_number(&or0(m.g(k)));
        let (thoughts, total, prompt) = (num("thoughtsTokenCount"), num("totalTokenCount"), num("promptTokenCount"));
        let mut completion = num("candidatesTokenCount");
        if completion == 0.0 && total > 0.0 {
            completion = js::max(0.0, total - prompt - thoughts);
        }
        return json!({
            "prompt_tokens": n(prompt), "completion_tokens": n(completion + thoughts),
            "cached_tokens": or0(m.g("cachedContentTokenCount")), "reasoning_tokens": n(thoughts),
        });
    }
    if b.g("done") == &Value::Bool(true) && b.g("prompt_eval_count").is_number() {
        let (p, c) = (to_number(b.g("prompt_eval_count")), to_number(&or0(b.g("eval_count"))));
        return json!({ "prompt_tokens": n(p), "completion_tokens": n(c), "total_tokens": n(p + c), "cached_tokens": or0(b.g("prompt_eval_cached_count")) });
    }
    Value::Null
}

const OPTIONAL_PARAMS: &[&str] = &[
    "temperature", "top_p", "top_k", "max_tokens", "max_completion_tokens", "thinking", "reasoning", "enable_thinking", "presence_penalty",
    "frequency_penalty", "seed", "stop", "tools", "tool_choice", "response_format", "prediction", "store", "metadata", "n", "logprobs",
    "top_logprobs", "logit_bias", "user", "parallel_tool_calls",
];
/// `extractRequestConfig(body, stream)`
pub fn request_config(body: &Value, stream: bool) -> Value {
    let messages = if body.g("messages").t() { body.g("messages").clone() } else { json!([]) };
    let mut out = obj! { "messages": messages, "model": U(body.opt("model")), "stream": stream };
    for k in OPTIONAL_PARAMS {
        out.set_opt(k, body.opt(k).cloned());
    }
    out
}
/// `buildRequestDetail(base, overrides)`
pub fn request_detail(base: &Value, overrides: &Value) -> Value {
    let or_v = |k: &str, d: Value| if base.g(k).t() { base.g(k).clone() } else { d };
    let opt = |k: &str| Some(base.g(k).clone()).filter(|v| v.t());
    let out = obj! {
        "provider": or_v("provider", "unknown".into()), "model": or_v("model", "unknown".into()), "connectionId": M(opt("connectionId")),
        "apiKey": or_v("apiKey", Value::Null), "apiKeyName": or_v("apiKeyName", Value::Null), "timestamp": iso_now(),
        "latency": or_v("latency", json!({ "ttft": 0, "total": 0 })), "tokens": or_v("tokens", json!({ "prompt_tokens": 0, "completion_tokens": 0 })),
        "request": U(base.opt("request")), "providerRequest": or_v("providerRequest", Value::Null), "providerResponse": or_v("providerResponse", Value::Null),
        "response": or_v("response", json!({})), "pxpipe": M(opt("pxpipe")), "status": or_v("status", "success".into()),
    };
    spread(&out, overrides)
}
