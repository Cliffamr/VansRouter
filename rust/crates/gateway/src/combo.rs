//! Groups of models behind one name: port of `open-sse/services/combo.js` and
//! `emptyFailover.js`. "Smart" combos stay in Node.

use crate::log;
use crate::reply::{Body, Chunks, Reply};
use crate::state::{Job, Later};
use bytes::Bytes;
use futures_util::StreamExt;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::jsre;
use vr_core::obj;
use vr_core::tables;
use vr_engine::fallback;
use vr_translate::concerns::{parse_sse_line, to_openai_finish};
use vr_translate::openai_claude::extract_text_content;

const HARD_CAPS: [&str; 4] = ["vision", "pdf", "audioInput", "videoInput"];
const PEEK_MS: f64 = 45_000.0;

// ── order of the models ─────────────────────────────────────────────────────

/// Position and use count per round-robin combo.
#[derive(Default)]
pub struct Rotations(Mutex<HashMap<String, (usize, f64)>>);
impl Rotations {
    /// `getRotatedModels(models, comboName, strategy, stickyLimit)`
    pub fn order(&self, models: &[String], name: &str, strategy: &str, sticky: &Value) -> Vec<String> {
        let mut out = models.to_vec();
        if models.len() <= 1 || strategy != "round-robin" {
            return out;
        }
        let limit = js::parse_int(&js::to_string(sticky)).filter(|n| *n > 0.0).unwrap_or(1.0);
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let state = all.entry(name.to_owned()).or_default();
        let index = state.0 % models.len();
        out.rotate_left(index);
        let used = state.1 + 1.0;
        *state = if used >= limit { ((index + 1) % models.len(), 0.0) } else { (index, used) };
        out
    }
    /// `resetComboRotation(name)`; without a name, all of them.
    pub fn reset(&self, name: Option<&str>) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match name {
            Some(n) => drop(all.remove(n)),
            None => all.clear(),
        }
    }
}

/// `trailingUserItems(list)`: what came after the last answer.
fn latest(list: &Value) -> &[Value] {
    let list = list.arr();
    let from = list.iter().rposition(|m| matches!(m.g("role").s(), "assistant" | "model")).map_or(0, |i| i + 1);
    &list[from..]
}
/// `detectRequiredCapabilities(body)`, in the order they were found.
pub fn required(body: &Value) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = vec![];
    let mut add = |cap| {
        if !out.contains(&cap) {
            out.push(cap);
        }
    };
    fn blocks(content: &Value, add: &mut impl FnMut(&'static str)) {
        for b in content.arr() {
            match b.g("type").s() {
                "image_url" | "image" | "input_image" => add("vision"),
                "file" | "document" | "input_file" => add("pdf"),
                _ => {}
            }
            let mime = js::or(b.g("inlineData").g("mimeType"), b.g("fileData").g("mimeType")).s();
            if mime.starts_with("image/") {
                add("vision");
            } else if mime == "application/pdf" {
                add("pdf");
            }
        }
    }
    for m in latest(body.g("messages")) {
        if !m.g("images").arr().is_empty() {
            add("vision");
        }
        for a in js::or(m.g("experimental_attachments"), m.g("attachments")).arr() {
            let link = a.g("url").s();
            let of_link = jsre!(r"^data:([^;,]+)").exec(link).map(|x| x.get(link, 1).to_owned());
            let mime = a.g("contentType").nes().or(a.g("mediaType").nes()).map(str::to_owned).or(of_link).unwrap_or_default();
            if mime.starts_with("image/") {
                add("vision");
            } else if mime.starts_with("audio/") {
                add("audioInput");
            } else if mime == "application/pdf" {
                add("pdf");
            } else if a.g("url").t() || a.g("data").t() {
                add("vision");
            }
        }
        if m.g("image_url").t() || m.g("image").t() {
            add("vision");
        }
        if m.g("audio_url").t() || m.g("audio").t() {
            add("audioInput");
        }
        blocks(m.g("content"), &mut add);
        for (mark, cap) in [("data:image/", "vision"), ("data:audio/", "audioInput"), ("data:application/pdf", "pdf")] {
            if m.g("content").s().contains(mark) {
                add(cap);
            }
        }
    }
    latest(body.g("input")).iter().for_each(|m| blocks(m.g("content"), &mut add));
    let contents = js::or(body.g("contents"), body.g("request").g("contents"));
    latest(contents).iter().for_each(|m| blocks(m.g("parts"), &mut add));
    if body.g("tools").arr().iter().any(|t| t.g("type") == "web_search") {
        add("search");
    }
    out
}
/// `reorderByCapabilities(models, required)`
pub fn reorder(models: Vec<String>, required: &[&str]) -> Vec<String> {
    if required.is_empty() || models.len() <= 1 {
        return models;
    }
    let tier = |m: &str| {
        let (provider, model) = m.split_once('/').filter(|(p, _)| !p.is_empty()).unwrap_or(("", m));
        let caps = tables::capabilities(provider, model);
        let lacks = |hard: bool| required.iter().any(|c| HARD_CAPS.contains(c) == hard && caps.g(c) != &Value::Bool(true));
        if lacks(true) { 2 } else { i32::from(lacks(false)) }
    };
    let mut tiered: Vec<(i32, String)> = models.into_iter().map(|m| (tier(&m), m)).collect();
    if tiered.iter().any(|(t, _)| *t < 2) {
        tiered.sort_by_key(|(t, _)| *t);
    }
    tiered.into_iter().map(|(_, m)| m).collect()
}

// ── answers without content ─────────────────────────────────────────────────

/// `isZeroContentResponse(data)`
pub fn has_no_content(data: &Value) -> bool {
    if let Value::Array(choices) = data.g("choices") {
        let Some(choice) = choices.first().filter(|c| c.t()) else { return true };
        let m = js::or(choice.g("message"), choice.g("delta"));
        let content = m.g("content");
        let text = !js::trim(content.s()).is_empty() || !content.arr().is_empty();
        let tools = !m.g("tool_calls").arr().is_empty() || m.g("function_call").t();
        let thought = !js::trim(m.g("reasoning_content").s()).is_empty();
        return !text && !tools && !thought && !matches!(choice.g("finish_reason").s(), "stop" | "length" | "tool_calls" | "function_call");
    }
    if let Value::Array(blocks) = data.g("content") {
        let text = |b: &Value| (b.g("type") == "text" && !js::trim(b.g("text").s()).is_empty()) || b.g("type") == "tool_use";
        let stop = data.g("stop_reason");
        return !blocks.iter().any(text) && (!stop.t() || stop == "in_progress" || stop == "incomplete");
    }
    false
}

/// `inspectSSELine(line)`: whether the line carries something for the client,
/// and the finish reason in it.
pub fn inspect(line: &str) -> (bool, Value) {
    let Some(p) = parse_sse_line(js::trim_start(line), "").filter(|p| !p.g("done").t()) else { return (false, Value::Null) };
    let filled = |v: &Value| v.nes().is_some();
    let kind = p.g("type");
    if kind.is_string() && !p.g("choices").is_array() {
        let kind = kind.s();
        if !kind.starts_with("response.") {
            return match kind {
                "content_block_delta" => {
                    let d = p.g("delta");
                    ((d.g("type") == "text_delta" && filled(d.g("text"))) || (d.g("type") == "input_json_delta" && filled(d.g("partial_json"))), Value::Null)
                }
                "content_block_start" => {
                    let b = p.g("content_block");
                    (b.g("type") == "tool_use" || (b.g("type") == "text" && filled(b.g("text"))), Value::Null)
                }
                "message_delta" if p.g("delta").g("stop_reason").t() => (false, to_openai_finish(p.g("delta").g("stop_reason"), "claude")),
                _ => (false, Value::Null),
            };
        }
        return match kind {
            "response.output_text.delta" | "response.function_call_arguments.delta" | "response.custom_tool_call_input.delta" => (filled(p.g("delta")), Value::Null),
            "response.output_text.done" => (filled(p.g("text")), Value::Null),
            "response.output_item.added" | "response.output_item.done" => {
                (matches!(p.g("item").g("type").s(), "function_call" | "custom_tool_call"), Value::Null)
            }
            "response.completed" => (false, "stop".into()),
            "response.incomplete" => {
                let why = p.g("response").g("incomplete_details").g("reason").s();
                (false, match why { "content_filter" => "content_filter", "max_output_tokens" => "length", _ => "incomplete" }.into())
            }
            "response.failed" => (false, "failed".into()),
            _ => (false, Value::Null),
        };
    }
    let (mut content, mut finish) = (false, Value::Null);
    for choice in p.g("choices").arr() {
        let d = js::or(choice.g("delta"), choice.g("message"));
        let c = d.g("content");
        content |= filled(c) || !c.arr().is_empty() || !d.g("tool_calls").arr().is_empty() || filled(d.g("output_text"));
        if choice.g("finish_reason").t() {
            finish = choice.g("finish_reason").clone();
        }
    }
    (content, finish)
}

struct Peeked {
    content: bool,
    timed_out: bool,
    finish: Value,
    body: Body,
}
impl Peeked {
    /// `isNoRetryFinish(finishReason)`: another model would refuse as well.
    fn is_final(&self) -> bool {
        self.finish.t() && js::to_string(&self.finish).to_lowercase() == "content_filter"
    }
}
/// `peekStreamForContent(body)`: reads until there is something for the client.
async fn peek(body: Body) -> Peeked {
    let mut rest: Chunks = match body {
        Body::Full(b) => Box::pin(futures_util::stream::once(async { Ok(b) })),
        Body::Stream(s) => s,
    };
    let limit = js::env("EMPTY_PEEK_DEADLINE_MS").and_then(|v| js::parse_int(&v)).filter(|n| *n > 0.0).unwrap_or(PEEK_MS);
    let until = Instant::now() + Duration::from_millis(limit as u64);
    let (mut head, mut line): (Vec<Bytes>, Vec<u8>) = (vec![], vec![]);
    let (mut content, mut timed_out, mut finish, mut ended) = (false, false, Value::Null, false);
    let mut scan = |line: &[u8]| {
        let (c, f) = inspect(&String::from_utf8_lossy(line));
        if f.t() {
            finish = f;
        }
        c
    };
    while !content {
        match tokio::time::timeout_at(until, rest.next()).await {
            Err(_) => {
                (content, timed_out) = (true, true);
            }
            Ok(Some(Ok(chunk))) => {
                for part in chunk.split_inclusive(|b| *b == b'\n') {
                    line.extend_from_slice(part);
                    if part.ends_with(b"\n") {
                        line.pop();
                        content |= scan(&line);
                        line.clear();
                    }
                }
                head.push(chunk);
            }
            Ok(None | Some(Err(_))) => {
                ended = true;
                content = !line.is_empty() && scan(&line);
                break;
            }
        }
    }
    let head = futures_util::stream::iter(head.into_iter().map(Ok));
    let body = Body::Stream(if ended { Box::pin(head) } else { Box::pin(head.chain(rest)) });
    Peeked { content, timed_out, finish, body }
}

// ── one after another ───────────────────────────────────────────────────────

fn message(status: u16, text: &str) -> Reply {
    Reply::plain(status, &obj! { "error": obj! { "message": text } })
}
fn status_of(status: u16) -> Value {
    obj! { "status": status }
}

/// Limits a combo puts on one of its models.
#[derive(Default)]
pub struct Target {
    pub cancel: Option<CancellationToken>,
    pub max_queue: Option<f64>,
}
/// Asks one model.
pub type One<'a> = &'a (dyn Fn(Arc<Value>, String, Target) -> Later<Reply> + Sync);

/// How the models of a combo take turns.
pub fn strategy_of<'a>(settings: &'a Value, combo: &str) -> &'a str {
    let own = settings.g("comboStrategies").g(combo).g("fallbackStrategy").nes();
    own.or(settings.g("comboStrategy").nes()).unwrap_or("fallback")
}

/// `handleComboChat({ … })`
pub async fn run(job: &Job, body: &Arc<Value>, models: &[String], name: &str, one: One<'_>) -> Reply {
    let (strategy, options) = (strategy_of(&job.settings, name), job.settings.g("comboStrategies").g(name));
    let mut models = job.app.rotations.order(models, name, strategy, job.settings.g("comboStickyRoundRobinLimit"));
    let needed = required(body);
    if !needed.is_empty() {
        let first = models[0].clone();
        models = reorder(models, &needed);
        if models[0] != first {
            log::info("COMBO", format!("auto-switch for [{}] → {}", needed.join(","), models[0]));
        }
    }
    let limit = options.g("targetTimeoutMs").num().filter(|n| n.is_finite() && *n > 0.0);
    let queue = options.g("queueDepth").num();
    let (mut last_error, mut last_status, mut earliest): (String, u16, Value) = (String::new(), 0, Value::Null);
    let mut refused: Option<Reply> = None;
    let total = models.len();
    for (i, model) in models.iter().enumerate() {
        if job.client.gone.is_cancelled() {
            log::info("COMBO", "External signal aborted — stopping combo fallback");
            return message(499, "Client disconnected");
        }
        log::info("COMBO", format!("Trying model {}/{total}: {model}", i + 1));
        let is_last = i + 1 == total;
        let mut r = match limit {
            None => one(body.clone(), model.clone(), Target::default()).await,
            Some(ms) => {
                let cancel = job.client.gone.child_token();
                let target = Target { cancel: Some(cancel.clone()), max_queue: queue };
                let answer = tokio::spawn(one(body.clone(), model.clone(), target));
                match tokio::time::timeout(Duration::from_millis(ms as u64), answer).await {
                    Ok(Ok(r)) => r,
                    Ok(Err(e)) => {
                        last_error = e.to_string();
                        last_status = if last_status == 0 { 500 } else { last_status };
                        log::warn("COMBO", log::with(&format!("Model {model} threw error, trying next"), &obj! { "error": last_error.as_str() }));
                        continue;
                    }
                    Err(_) => {
                        log::warn("COMBO", format!("Model {model} exceeded {}ms timeout — falling back", js::num_to_string(ms)));
                        cancel.cancel();
                        message(524, &format!("Model {model} timed out"))
                    }
                }
            }
        };
        if r.ok() {
            if !r.header("content-type").to_lowercase().contains("text/event-stream") {
                if !is_last && r.header("content-type").contains("application/json") && r.read_json().await.is_some_and(|d| has_no_content(&d)) {
                    log::warn("COMBO", format!("Model {model} returned HTTP 200 with zero usable content, falling back to next model"));
                    (last_error, last_status) = ("Zero usable content".into(), 200);
                    continue;
                }
                log::info("COMBO", format!("Model {model} succeeded"));
                return r;
            }
            let peeked = peek(r.body).await;
            if peeked.content {
                log::info("COMBO", format!("Model {model} succeeded{}", if peeked.timed_out { " (peek deadline; committed)" } else { "" }));
                return Reply { body: peeked.body, ..r };
            }
            let why = if peeked.finish.t() { js::to_string(&peeked.finish) } else { "no-content".into() };
            if peeked.is_final() || is_last {
                let class = if peeked.is_final() { "no-retry class" } else { "last candidate" };
                log::warn("COMBO", format!("Model {model} returned empty ({why}) — {class}, returning as-is"));
                return Reply { body: peeked.body, ..r };
            }
            log::warn("COMBO", format!("Model {model} returned empty ({why}) — falling through to next candidate"));
            last_error = format!("empty generation ({why})");
            last_status = if last_status == 0 { 502 } else { last_status };
            continue;
        }

        let status = r.status;
        let error = r.read_json().await.unwrap_or_default();
        if error.g("error").g("code") == "rotation_in_progress" || !r.header("x-vansroute-rotation").is_empty() {
            log::warn("COMBO", format!("Model {model} is rotating egress — returning the wait response"));
            return r;
        }
        let text = [error.g("error").g("message"), error.g("error"), error.g("message")].into_iter().find(|v| v.t()).unwrap_or(&NULL);
        let text = text.as_str().map_or_else(|| if text.t() { js::stringify(text) } else { String::new() }, str::to_owned);
        let after = error.g("retryAfter");
        if after.t() && (!earliest.t() || js::date_value(after).zip(js::date_value(&earliest)).is_some_and(|(a, b)| a < b)) {
            earliest = after.clone();
        }
        let verdict = fallback::check(status as f64, &text.as_str().into(), 0.0, tables::parse_model(model).g("provider").s());
        if !verdict.fallback && !verdict.request_scoped {
            log::warn("COMBO", log::with(&format!("Model {model} failed (no fallback)"), &status_of(status)));
            return r;
        }
        last_error = if text.is_empty() { status.to_string() } else { text };
        last_status = if last_status == 0 { status } else { last_status };
        if verdict.request_scoped {
            log::warn("COMBO", log::with(&format!("Model {model} rejected the request ({status}), trying next"), &status_of(status)));
            refused.get_or_insert(r);
            continue;
        }
        if verdict.cooldown_ms > 0.0 && verdict.cooldown_ms <= 5000.0 && matches!(status, 502..=504) {
            let wait = js::num_to_string(verdict.cooldown_ms);
            log::info("COMBO", format!("Model {model} transient {status}, waiting {wait}ms before next"));
            tokio::time::sleep(Duration::from_millis(verdict.cooldown_ms as u64)).await;
        }
        log::warn("COMBO", log::with(&format!("Model {model} failed, trying next"), &status_of(status)));
    }
    if let Some(r) = refused {
        log::warn("COMBO", format!("No model served the request; returning the first request-scoped failure ({})", r.status));
        return r;
    }
    let status = if last_error.to_lowercase().contains("no credentials") || last_status == 0 { 503 } else { last_status };
    let text = if last_error.is_empty() { "All combo models unavailable" } else { &last_error };
    if earliest.t() {
        let human = fallback::format_retry_after(&earliest);
        log::warn("COMBO", format!("All models failed | {text} ({human})"));
        return Reply::unavailable(status, text, &js::to_string(&earliest), &human, &vec![]);
    }
    log::warn("COMBO", format!("All models failed | {text}"));
    message(status, text)
}

// ── all at once ─────────────────────────────────────────────────────────────

/// `flattenToolHistory(messages)`: tool use as plain text, because the panel
/// gets no tools.
fn flatten_tools(messages: &[Value]) -> Vec<Value> {
    let text = |c: &Value| Some(extract_text_content(c, "")).filter(|t| !t.is_empty());
    let plain = |c: &Value| text(c).unwrap_or_else(|| if c.is_null() { String::new() } else { js::to_string(c) });
    let join = |a: &str, b: String| format!("{a}{}{b}", if a.is_empty() { "" } else { "\n" });
    let one = |m: &Value| {
        if matches!(m.g("role").s(), "tool" | "function") {
            return obj! { "role": "assistant", "content": format!("[Tool result: {}]", plain(m.g("content"))) };
        }
        if m.g("role") == "assistant" && m.g("tool_calls").is_array() {
            let names: Vec<&str> = m.g("tool_calls").arr().iter().map(|c| c.g("function").g("name").nes().or(c.g("name").nes()).unwrap_or("tool")).collect();
            let mut out = js::omit(m, &["tool_calls"]);
            out.set("content", join(&text(m.g("content")).unwrap_or_default(), format!("[Called tools: {}]", names.join(", "))));
            return out;
        }
        let blocks = m.g("content").arr();
        if !blocks.iter().any(|b| matches!(b.g("type").s(), "tool_use" | "tool_result")) {
            return m.clone();
        }
        let of = |kind: &'static str| blocks.iter().filter(move |b| b.g("type") == kind);
        let mut content = of("text").filter_map(|b| b.g("text").nes()).collect::<Vec<_>>().join("\n");
        let names: Vec<&str> = of("tool_use").map(|b| b.g("name").nes().unwrap_or("tool")).collect();
        if !names.is_empty() {
            content = join(&content, format!("[Called tools: {}]", names.join(", ")));
        }
        let results: Vec<String> = of("tool_result").map(|b| plain(b.g("content"))).collect();
        if !results.is_empty() {
            content = join(&content, format!("[Tool result: {}]", results.join("\n")));
        }
        let mut out = m.clone();
        out.set("content", content);
        out
    };
    messages.iter().filter(|m| m.t()).map(one).collect()
}
/// `extractPanelText(json)`
fn answer_text(json: &Value) -> String {
    let choice = json.g("choices").at(0);
    let all = |parts: &[Value]| parts.iter().map(|p| p.g("text").s()).collect::<String>();
    let found = [
        extract_text_content(js::nullish(choice.g("message"), choice.g("delta")).g("content"), ""),
        choice.g("text").s().to_owned(),
        extract_text_content(json.g("content"), ""),
        all(json.g("candidates").at(0).g("content").g("parts").arr()),
        json.g("output").arr().iter().map(|o| all(o.g("content").arr())).collect(),
    ];
    found.into_iter().find(|t| !js::trim(t).is_empty()).unwrap_or_default()
}
/// `buildJudgePrompt(answers)`
fn judge_prompt(answers: &[(String, String)]) -> String {
    let panel: Vec<String> = answers.iter().enumerate().map(|(i, (_, text))| format!("[Source {}]\n{text}", i + 1)).collect();
    [
        &format!("You are the JUDGE in a model-fusion panel. {} expert models independently answered the user's most recent request. Their responses are below, anonymized by source.", answers.len()),
        "",
        "Do NOT mention that multiple models were used, and do NOT refer to the sources. Produce ONE authoritative final answer addressed directly to the user.",
        "",
        "First, internally analyze the panel along these dimensions: consensus (points most sources agree on — treat as higher-confidence), contradictions (where they disagree — resolve with your own judgment), partial coverage, unique insights only one source surfaced, and blind spots every source missed. Then write the best possible final answer grounded in that analysis — more complete and correct than any single response, with no filler.",
        "",
        "=== PANEL RESPONSES ===",
        &panel.join("\n\n"),
        "=== END PANEL RESPONSES ===",
        "",
        "Now write the final answer to the user's original request.",
    ]
    .join("\n")
}
/// `appendUserTurn(body, text)`
fn ask_again(body: &Value, text: String) -> Value {
    let mut out = body.clone();
    for (key, turn) in [
        ("messages", obj! { "role": "user", "content": text.as_str() }),
        ("input", obj! { "role": "user", "content": text.as_str() }),
        ("contents", obj! { "role": "user", "parts": Value::Array(vec![obj! { "text": text.as_str() }]) }),
    ] {
        if let Some(list) = out.gm(key).and_then(|l| l.arr_mut()) {
            list.push(turn);
            return out;
        }
    }
    out.set("messages", Value::Array(vec![obj! { "role": "user", "content": text }]));
    out
}

/// `handleFusionChat({ … })`
pub async fn fuse(job: &Job, body: &Arc<Value>, models: &[String], name: &str, one: One<'_>) -> Reply {
    let options = job.settings.g("comboStrategies").g(name);
    let panel: Vec<&String> = models.iter().filter(|m| !m.is_empty()).collect();
    if panel.is_empty() {
        return message(400, "Fusion combo has no models");
    }
    if panel.len() == 1 {
        return one(body.clone(), panel[0].clone(), Target::default()).await;
    }
    let tuning = options.g("fusionTuning");
    let setting = |key: &str, default: f64| tuning.opt(key).map_or(default, js::to_number);
    let quorum = js::min(js::max(2.0, setting("minPanel", 2.0)), panel.len() as f64);
    let (grace, hard) = (setting("stragglerGraceMs", 8000.0), setting("panelHardTimeoutMs", 90_000.0));
    let judge = Some(js::trim(options.g("judgeModel").s())).filter(|j| !j.is_empty()).unwrap_or(panel[0]).to_owned();
    let names: Vec<&str> = panel.iter().map(|m| m.as_str()).collect();
    log::info("FUSION", format!("Combo \"{name}\" | panel={} [{}] | judge={judge} | quorum={}", panel.len(), names.join(", "), js::num_to_string(quorum)));

    let mut ask = js::omit(body, &["tools", "tool_choice", "stream_options"]);
    ask.set("stream", false);
    if let Some(key) = ["messages", "input"].into_iter().find(|k| ask.g(k).is_array()) {
        let flat = flatten_tools(ask.g(key).arr());
        ask.set(key, Value::Array(flat));
    }
    let ask = Arc::new(ask);
    let started = js::now_ms();
    let mut calls = JoinSet::new();
    for (i, model) in panel.iter().enumerate() {
        // The set only waits: a late answer still finishes and is counted.
        let call = tokio::spawn(one(ask.clone(), (*model).clone(), Target::default()));
        calls.spawn(async move { (i, call.await) });
    }
    let begun = Instant::now();
    let mut until = begun + Duration::from_millis(js::max(hard, 0.0) as u64);
    let mut settled: Vec<Option<Result<Reply, String>>> = panel.iter().map(|_| None).collect();
    let (mut good, mut waiting) = (0.0, false);
    while let Ok(Some(Ok((i, r)))) = tokio::time::timeout_at(until, calls.join_next()).await {
        good += f64::from(u8::from(r.as_ref().is_ok_and(Reply::ok)));
        settled[i] = Some(r.map_err(|e| e.to_string()));
        if good >= quorum && !waiting {
            waiting = true;
            until = until.min(Instant::now() + Duration::from_millis(js::max(grace, 0.0) as u64));
        }
    }
    let out_of_time = begun.elapsed().as_millis() as f64 >= hard;
    log::info("FUSION", format!("fan-out collected in {}ms", js::now_ms() - started));

    let mut answers: Vec<(String, String)> = vec![];
    for (r, model) in settled.into_iter().zip(&panel) {
        match r {
            None if out_of_time => log::warn("FUSION", format!("Panel {model} timed out")),
            None => log::warn("FUSION", format!("Panel {model} dropped (straggler/timeout)")),
            Some(Err(e)) => log::warn("FUSION", log::with(&format!("Panel {model} threw"), &obj! { "error": e })),
            Some(Ok(r)) if !r.ok() => log::warn("FUSION", log::with(&format!("Panel {model} failed"), &status_of(r.status))),
            Some(Ok(mut r)) => match r.read_json().await {
                None => log::warn("FUSION", format!("Panel {model} unparseable")),
                Some(json) => {
                    let text = answer_text(&json);
                    if text.is_empty() {
                        log::warn("FUSION", format!("Panel {model} returned empty content"));
                    } else {
                        log::info("FUSION", format!("Panel {model} ok ({} chars)", js::len(&text)));
                        answers.push(((*model).clone(), text));
                    }
                }
            },
        }
    }
    if answers.is_empty() {
        log::warn("FUSION", "All panel models failed");
        return message(503, "All fusion panel models failed");
    }
    if let [(model, _)] = answers.as_slice() {
        log::info("FUSION", format!("Only {model} succeeded — answering directly (no fusion)"));
        return one(body.clone(), model.clone(), Target::default()).await;
    }
    log::info("FUSION", format!("Judging {} answers with {judge}", answers.len()));
    one(Arc::new(ask_again(body, judge_prompt(&answers))), judge, Target::default()).await
}
