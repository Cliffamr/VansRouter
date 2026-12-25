//! Port of `utils/stream.js`: provider SSE bytes in, client SSE bytes out.
//!
//! The JS version is a `TransformStream`; here it is a plain state machine.
//! The caller feeds chunks, sends what lands in `out`, and reads
//! [`SseStream::take_completion`] after every call.

use crate::{guard, usage};
use std::sync::Arc;
use vr_core::js::{self, *};
use vr_core::{jsre, obj};
use vr_core::tables::quirk;
use vr_translate::concerns::{
    ensure_stream_tool_call_ids, extract_tool_names, fix_invalid_id, format_sse, fuzzy_match_tool_name, has_valuable_content, lift_reasoning_aliases,
    parse_sse_line, restore_tool_names,
};
use vr_translate::{init_state, sse, translate_response};

pub const DONE: &str = "data: [DONE]\n\n";
/// Wait this long for trailing usage before a finished Responses stream is
/// completed without it.
pub const PENDING_COMPLETION_FLUSH_MS: u64 = 3000;

pub struct Options {
    /// Provider and client speak the same format: forward lines, only repair.
    pub passthrough: bool,
    pub target: String,
    pub source: String,
    pub provider: String,
    pub model: String,
    /// Wire name → client name (`$map`) or `Null`.
    pub tool_names: Value,
    pub session: Value,
    /// Client request, for tool names and token estimates.
    pub body: Arc<Value>,
}
/// What `onStreamComplete` receives.
#[derive(Debug, Clone)]
pub struct Completion {
    pub content: String,
    pub thinking: String,
    pub usage: Value,
    pub first_byte_at: Option<i64>,
}

pub struct SseStream {
    o: Options,
    decoder: encoding_rs::Decoder,
    buffer: String,
    state: Value,
    usage: Value,
    tools: Vec<String>,
    seen_ids: Value,
    content: String,
    thinking: String,
    /// UTF-16 length of everything the model produced.
    length: usize,
    first_byte_at: Option<i64>,
    event: Option<String>,
    kimi: bool,
    kimi_calls: Option<Value>,
    kimi_emitted: bool,
    lift: bool,
    terminal: bool,
    responses_done: bool,
    done: bool,
    finalized: bool,
    pending: bool,
    completion: Option<Completion>,
}

/// `isOpenAIResponsesTerminalEvent(name, chunk)`
pub fn is_terminal_event(name: Option<&str>, chunk: &Value) -> bool {
    matches!(name.or(chunk.g("type").as_str()), Some("response.completed" | "response.done" | "response.failed" | "error"))
        || matches!(chunk.g("response").g("status").s(), "completed" | "failed")
}
/// `formatIncompleteOpenAIResponsesStreamFailure()`
pub fn incomplete_responses_failure() -> String {
    format_sse(
        &json!({ "event": "response.failed", "data": { "type": "response.failed", "response": {
            "id": format!("resp_{}", now_ms()), "status": "failed",
            "error": { "type": "stream_error", "code": "stream_disconnected", "message": "stream closed before response.completed" },
        } } }),
        "openai-responses",
    )
}
/// `buildOpenAIToolCallsChunk(calls, messageId, model)`
pub fn tool_calls_chunk(calls: &Value, message: &Value, model: &str) -> Value {
    let id = match message.s() {
        m if m.starts_with("chatcmpl-") => m.to_string(),
        "" => format!("chatcmpl-{}", now_ms()),
        m => format!("chatcmpl-{m}"),
    };
    json!({
        "id": id, "object": "chat.completion.chunk", "created": now_s(), "model": Some(model).filter(|m| !m.is_empty()),
        "choices": [{ "index": 0, "delta": { "tool_calls": calls }, "finish_reason": "tool_calls" }],
    })
}
fn each_choice<'a>(v: &'a mut Value) -> &'a mut [Value] {
    items_mut(v, "choices")
}
fn text_len(v: &Value) -> usize {
    v.as_str().map_or(0, js::len)
}

impl SseStream {
    pub fn new(o: Options) -> Self {
        let mut state = Value::Null;
        if !o.passthrough {
            state = init_state(&o.source);
            for (k, v) in [
                ("provider", o.provider.as_str().into()), ("toolNameMap", o.tool_names.clone()), ("model", o.model.as_str().into()),
                ("targetFormat", o.target.as_str().into()), ("sessionId", or(&o.session, &NULL).clone()),
            ] {
                state.set(k, v);
            }
        }
        SseStream {
            tools: if o.body.g("tools").t() { extract_tool_names(o.body.g("tools")) } else { vec![] },
            kimi: jsre!(r"kimi-k2\.", "i").test(&o.model),
            lift: o.passthrough && quirk(&o.provider, "reasoningAliasFields").t(),
            decoder: encoding_rs::UTF_8.new_decoder_with_bom_removal(),
            state,
            o,
            buffer: String::new(),
            usage: Value::Null,
            seen_ids: map::new(),
            content: String::new(),
            thinking: String::new(),
            length: 0,
            first_byte_at: None,
            event: None,
            kimi_calls: None,
            kimi_emitted: false,
            terminal: false,
            responses_done: false,
            done: false,
            finalized: false,
            pending: false,
            completion: None,
        }
    }
    fn decode(&mut self, chunk: &[u8], last: bool) {
        let need = self.decoder.max_utf8_buffer_length(chunk.len()).unwrap_or(chunk.len() * 3 + 16);
        self.buffer.reserve(need);
        let _ = self.decoder.decode_to_string(chunk, &mut self.buffer, last);
    }
    fn responses_both(&self) -> bool {
        self.o.target == "openai-responses" && self.o.source == "openai-responses"
    }

    /// One chunk from the provider. `Err` ends the stream with that message.
    pub fn feed(&mut self, chunk: &[u8], out: &mut String) -> Result<(), String> {
        self.first_byte_at.get_or_insert_with(now_ms);
        self.decode(chunk, false);
        let buffer = std::mem::take(&mut self.buffer);
        let mut rest = buffer.as_str();
        while let Some(at) = rest.find('\n') {
            let line = &rest[..at];
            rest = &rest[at + 1..];
            if self.o.passthrough {
                self.passthrough_line(line, out);
            } else {
                self.translate_line(line, out)?;
            }
        }
        self.buffer = rest.to_string();
        Ok(())
    }
    /// True while a finished Responses stream still waits for usage. The
    /// caller must call [`Self::fire_pending`] after
    /// [`PENDING_COMPLETION_FLUSH_MS`].
    pub fn pending(&self) -> bool {
        self.pending && !self.finalized
    }
    pub fn fire_pending(&mut self, out: &mut String) {
        self.pending = false;
        if !self.finalized && !self.state.g("completedSent").t() {
            let _ = self.flush_pending(out);
        }
    }
    /// Set once, when the response is complete.
    pub fn take_completion(&mut self) -> Option<Completion> {
        self.completion.take()
    }

    fn estimate(&self, format: &str) -> Value {
        usage::estimate(usage::estimate_input_tokens(&self.o.body), self.length, format)
    }
    /// `finalizeStream()`
    pub fn finalize(&mut self) {
        self.pending = false;
        if std::mem::replace(&mut self.finalized, true) {
            return;
        }
        let mut u = if self.o.passthrough { self.usage.clone() } else { self.state.g("usage").clone() };
        if !usage::has_valid(&u) && self.length > 0 {
            u = self.estimate(if self.o.passthrough { "openai" } else { &self.o.source });
        } else if usage::has_zero_completion(&u, self.length) {
            u = usage::fix_zero_completion(&u, self.length);
        }
        self.completion =
            Some(Completion { content: std::mem::take(&mut self.content), thinking: std::mem::take(&mut self.thinking), usage: u, first_byte_at: self.first_byte_at });
    }

    // ── passthrough ─────────────────────────────────────────────────────────

    fn passthrough_line(&mut self, line: &str, out: &mut String) {
        let t = trim(line);
        if t == "data: [DONE]" || t == "data:[DONE]" {
            return;
        }
        let mut terminal = false;
        if let Some(data) = t.strip_prefix("data:") {
            match self.passthrough_event(trim(data), &mut terminal) {
                None => return,
                Some(Some(json)) => {
                    out.push_str("data: ");
                    out.push_str(&to_utf8(&json));
                    out.push('\n');
                    if terminal {
                        self.finalize();
                    }
                    return;
                }
                Some(None) => {}
            }
        }
        match line.strip_prefix("data:").filter(|r| !r.starts_with(' ')) {
            Some(r) => {
                out.push_str("data: ");
                out.push_str(r);
            }
            None => out.push_str(line),
        }
        out.push('\n');
        if terminal {
            self.finalize();
        }
    }
    /// `None` drops the event, `Some(None)` forwards the line as it came.
    fn passthrough_event(&mut self, data: &str, terminal: &mut bool) -> Option<Option<String>> {
        let mut p = parse_ok(data).filter(|p| !p.is_null())?;
        let choices = p.g("choices");
        if choices.t() && (!choices.is_array() || choices.arr().iter().any(Value::is_null)) {
            return None;
        }
        let mut changed = fix_invalid_id(&mut p);
        changed |= ensure_stream_tool_call_ids(&mut p, &mut self.seen_ids);
        if map::size(&self.o.tool_names) > 0 {
            let name = |v: &Value| v.g("name").as_str().is_some_and(|n| map::gets(&self.o.tool_names, n).is_some());
            changed |= p.is_array()
                || ["content", "choices", "output"].iter().any(|k| p.g(k).is_array())
                || (p.g("type").s() == "content_block_start" && p.g("content_block").g("type").s() == "tool_use" && name(p.g("content_block")))
                || (p.g("item").g("type").s() == "function_call" && name(p.g("item")));
            restore_tool_names(&mut p, &self.o.tool_names);
        }
        if p.has("choices") {
            if !p.g("object").t() {
                p.set("object", "chat.completion.chunk");
                changed = true;
            }
            if !p.g("created").t() {
                p.set("created", now_s());
                changed = true;
            }
        }
        if p.has("prompt_filter_results") {
            p.del("prompt_filter_results");
            changed = true;
        }
        for choice in each_choice(&mut p) {
            if choice.has("content_filter_results") {
                choice.del("content_filter_results");
                changed = true;
            }
            let Some(delta) = choice.gm("delta") else { continue };
            if !self.tools.is_empty() {
                for f in items_mut(delta, "tool_calls").iter_mut().filter_map(|tc| tc.gm("function")) {
                    if let Some(n) = f.g("name").nes() {
                        let fixed = fuzzy_match_tool_name(n, &self.tools);
                        if fixed != n {
                            f.set("name", fixed);
                            changed = true;
                        }
                    }
                }
            }
            if self.lift && delta.t() {
                let had = delta.g("reasoning_content").nes().is_some();
                lift_reasoning_aliases(delta);
                changed |= !had && delta.g("reasoning_content").nes().is_some();
            }
            if delta.g("tool_calls").as_array().is_some_and(Vec::is_empty) {
                delta.del("tool_calls");
                changed = true;
            }
            let fc = delta.g("function_call");
            if fc.t() && !fc.g("name").t() && !fc.g("arguments").t() {
                delta.del("function_call");
                changed = true;
            }
        }
        if !has_valuable_content(&p, "openai") {
            return None;
        }
        let delta = p.g("choices").at(0).g("delta");
        if let Some(c) = delta.g("content").nes() {
            self.length += js::len(c);
            self.content.push_str(c);
        }
        if let Some(r) = delta.g("reasoning_content").nes() {
            self.length += js::len(r);
            self.thinking.push_str(r);
        }
        for tc in delta.g("tool_calls").arr() {
            self.length += text_len(tc.g("function").g("name")) + text_len(tc.g("function").g("arguments"));
        }
        let extracted = usage::extract(&p);
        if extracted.t() {
            self.usage = usage::merge(&self.usage, &extracted);
        }
        *terminal = is_terminal_event(None, &p);
        if p.g("choices").at(0).g("finish_reason").t() {
            if !usage::has_valid(p.g("usage")) {
                let u = self.estimate("openai");
                p.set("usage", usage::filter_for_format(&u, "openai"));
                self.usage = u;
                changed = true;
            } else if usage::has_zero_completion(p.g("usage"), self.length) {
                let u = usage::fix_zero_completion(p.g("usage"), self.length);
                p.set("usage", usage::filter_for_format(&u, "openai"));
                self.usage = u;
                changed = true;
            } else if self.usage.t() {
                p.set("usage", usage::filter_for_format(&usage::add_buffer(&self.usage), "openai"));
                changed = true;
            }
        }
        Some(changed.then(|| stringify(&p)))
    }

    // ── translate ───────────────────────────────────────────────────────────

    fn flush_pending(&mut self, out: &mut String) -> Result<(), String> {
        let done = translate_response(&self.o.target, &self.o.source, Value::Null, &mut self.state)?;
        done.chunks.iter().filter(|c| !c.is_null()).for_each(|c| out.push_str(&sse(c, &self.o.source)));
        self.finalize();
        Ok(())
    }
    /// `emitKimiToolCallsChunk(…)`
    fn emit_kimi(&mut self, calls: &Value, out: &mut String) -> bool {
        if calls.arr().is_empty() || self.o.source != "openai" {
            return false;
        }
        out.push_str(&sse(&tool_calls_chunk(calls, self.state.g("messageId"), &self.o.model), "openai"));
        self.kimi_emitted = true;
        true
    }
    fn count(&mut self, text: &str, thinking: bool) {
        self.length += js::len(text);
        if thinking { self.thinking.push_str(text) } else { self.content.push_str(text) }
    }
    /// Length and text bookkeeping for one provider event.
    fn measure(&mut self, p: &mut Value) {
        let d = p.g("delta");
        if let Some(t) = d.g("text").nes() {
            self.count(t, false);
        }
        if let Some(t) = d.g("thinking").nes() {
            self.count(t, true);
        }
        self.length += text_len(d.g("partial_json"));
        if !p.g("choices").at(0).g("delta").t() {
            for part in p.g("candidates").at(0).g("content").g("parts").arr() {
                if let Some(t) = part.g("text").nes() {
                    self.count(t, part.g("thought") == &Value::Bool(true));
                }
            }
            return;
        }
        let d = p.g("choices").at(0).g("delta");
        let content = d.g("content").nes().map(str::to_string);
        if let Some(t) = &content {
            self.count(t, false);
        }
        for tc in d.g("tool_calls").arr() {
            self.length += text_len(tc.g("function").g("name")) + text_len(tc.g("function").g("arguments"));
        }
        if let Some(t) = content.filter(|_| self.kimi) {
            if let Some(m) = guard::normalize_kimi(&json!({ "role": "assistant", "content": t })) {
                self.kimi_calls = Some(m.g("tool_calls").clone());
                self.length -= js::len(&t);
                self.content.truncate(self.content.len() - t.len());
                let delta = p.gm("choices").and_then(|c| c.get_mut(0)).and_then(|c| c.gm("delta")).unwrap();
                match m.g("content").nes() {
                    Some(c) => {
                        delta.set("content", c);
                        self.count(c, false);
                    }
                    None => {
                        delta.del("content");
                    }
                }
            }
        }
        if let Some(t) = p.g("choices").at(0).g("delta").g("reasoning_content").nes() {
            self.count(t, true);
        }
    }
    fn translate_line(&mut self, line: &str, out: &mut String) -> Result<(), String> {
        let t = trim(line);
        let from_responses = self.o.target == "openai-responses";
        if from_responses {
            if let Some(e) = t.strip_prefix("event:") {
                self.event = Some(trim(e).to_string());
            }
        }
        if t.is_empty() {
            return Ok(());
        }
        let Some(mut p) = parse_sse_line(t, &self.o.target).filter(Value::t) else { return Ok(()) };
        let keep = self.responses_both();
        let name = if from_responses { self.event.clone().filter(|e| !e.is_empty()).or_else(|| p.g("type").as_str().map(str::to_string)) } else { None };
        if from_responses && is_terminal_event(name.as_deref(), &p) {
            self.terminal = true;
        }
        if p.g("done").t() && self.o.target != "ollama" {
            if self.o.target == "openai" && self.o.source == "openai-responses" && self.state.g("completionPending").t() && !self.state.g("completedSent").t() {
                self.flush_pending(out)?;
            }
            if keep {
                if !self.terminal {
                    out.push_str(&incomplete_responses_failure());
                    self.terminal = true;
                }
                if !self.done {
                    out.push_str(DONE);
                }
                self.responses_done = true;
            }
            self.done = true;
            return Ok(());
        }
        self.measure(&mut p);
        let extracted = usage::extract(&p);
        if extracted.t() {
            let merged = usage::merge(self.state.g("usage"), &extracted);
            self.state.set("usage", merged);
        }
        if let Some(name) = name.filter(|_| keep) {
            out.push_str(&sse(&json!({ "event": name, "data": p }), &self.o.source));
            self.event = None;
            if self.terminal {
                self.finalize();
            }
            return Ok(());
        }
        self.event = None;
        for mut item in translate_response(&self.o.target, &self.o.source, p, &mut self.state)?.chunks {
            if item.is_null() {
                continue;
            }
            let finish = item.g("type").s() == "message_delta" || item.g("choices").at(0).g("finish_reason").t();
            if finish && self.o.source == "openai" {
                if let Some(calls) = self.kimi_calls.clone() {
                    self.emit_kimi(&calls, out);
                    continue;
                }
            }
            if !has_valuable_content(&item, &self.o.source) {
                continue;
            }
            if finish && self.state.g("finishReason").t() {
                let source = self.o.source.clone();
                if !usage::has_valid(item.g("usage")) && self.length > 0 {
                    let u = self.estimate(&source);
                    item.set("usage", usage::filter_for_format(&u, &source));
                    self.state.set("usage", u);
                } else if usage::has_zero_completion(item.g("usage"), self.length) {
                    let u = usage::fix_zero_completion(item.g("usage"), self.length);
                    item.set("usage", usage::filter_for_format(&u, &source));
                    self.state.set("usage", u);
                } else if self.state.g("usage").t() {
                    item.set("usage", usage::filter_for_format(&usage::add_buffer(self.state.g("usage")), &source));
                }
            }
            out.push_str(&sse(&item, &self.o.source));
        }
        if self.o.target == "openai" && self.o.source == "openai-responses" && self.state.g("completionPending").t() && !self.state.g("completedSent").t() {
            self.pending = true;
        }
        Ok(())
    }

    /// End of the provider stream.
    pub fn flush(&mut self, out: &mut String) {
        self.decode(&[], true);
        if self.o.passthrough {
            let rest = std::mem::take(&mut self.buffer);
            match rest.strip_prefix("data:").filter(|r| !r.starts_with(' ')) {
                Some(r) => {
                    out.push_str("data: ");
                    out.push_str(r);
                }
                None => out.push_str(&rest),
            }
            if !matches!(self.o.provider.as_str(), "antigravity" | "gemini" | "vertex") {
                out.push_str(DONE);
            }
            return self.finalize();
        }
        let _ = self.flush_translated(out);
        self.finalize();
    }
    fn flush_translated(&mut self, out: &mut String) -> Result<(), String> {
        let (target, source) = (self.o.target.clone(), self.o.source.clone());
        let mut send = |list: Vec<Value>| list.iter().filter(|c| !c.is_null()).for_each(|c| out.push_str(&sse(c, &source)));
        let rest = std::mem::take(&mut self.buffer);
        if let Some(p) = parse_sse_line(trim(&rest), &target).filter(|p| p.t() && !(p.g("done").t() && target != "ollama")) {
            let extracted = usage::extract(&p);
            if extracted.t() {
                let merged = usage::merge(self.state.g("usage"), &extracted);
                self.state.set("usage", merged);
            }
            send(translate_response(&target, &source, p, &mut self.state)?.chunks);
        }
        send(translate_response(&target, &source, Value::Null, &mut self.state)?.chunks);
        if self.kimi && !self.kimi_emitted {
            if let Some(m) = guard::normalize_kimi(&json!({ "role": "assistant", "content": self.content })) {
                self.emit_kimi(&m.g("tool_calls").clone(), out);
            }
        }
        if self.responses_both() {
            if !self.terminal {
                out.push_str(&incomplete_responses_failure());
                self.terminal = true;
            }
            if !self.responses_done && !self.done {
                out.push_str(DONE);
            }
        }
        Ok(())
    }
}

/// `buildTransformStream(…)`: which formats the stream converts between.
pub fn plan(provider: &str, source: &str, target: &str, user_agent: &str) -> (bool, String, String) {
    let ua = user_agent.to_lowercase();
    let own_reader = ua.contains("droid") || ua.contains("codex-cli");
    if target == "openai-responses" && vr_core::tables::provider(provider).g("format").s() == "openai-responses" && !own_reader {
        let client = match source {
            "openai-responses" | "claude" | "antigravity" => source,
            "gemini" | "gemini-cli" => "antigravity",
            _ => "openai",
        };
        return (false, target.into(), client.into());
    }
    (source == target, target.into(), source.into())
}
/// `buildStreamErrorBytes(status, message, clientFormat)`
pub fn error_frame(status: u16, message: &str, client: &str) -> String {
    let error = crate::error::body(status, message).g("error").clone();
    if client == "claude" { sse(&json!({ "type": "error", "error": error }), "claude") } else { format!("{}{DONE}", sse(&json!({ "error": error }), client)) }
}

/// `buildCoercedSSEResponse(json)`: a complete answer as an SSE stream.
pub fn coerced(r: &Value) -> String {
    let choice = r.g("choices").at(0);
    let msg = choice.g("message");
    if !msg.t() {
        return format!("data: {}\n\n{DONE}", stringify(r));
    }
    let base = json!({
        "id": if r.g("id").t() { r.g("id").clone() } else { format!("chatcmpl-{}", now_ms()).into() }, "object": "chat.completion.chunk",
        "created": if r.g("created").t() { r.g("created").clone() } else { now_s().into() },
        "model": if r.g("model").t() { r.g("model").clone() } else { "unknown".into() },
    });
    let mut out = String::new();
    let mut frame = |delta: Value, finish: Value, usage: Option<&Value>| {
        let choices = json!([{ "index": 0, "delta": delta, "finish_reason": finish, "logprobs": null }]);
        let chunk = spread(&base, &obj! { "choices": choices, "usage": U(usage) });
        out.push_str(&format!("data: {}\n\n", stringify(&chunk)));
    };
    frame(json!({ "role": "assistant" }), Value::Null, None);
    for k in ["reasoning_content", "content"] {
        if msg.g(k).t() {
            let mut delta = json!({});
            delta.set(k, msg.g(k).clone());
            frame(delta, Value::Null, None);
        }
    }
    if js::length(msg.g("tool_calls")) > 0 {
        frame(json!({ "tool_calls": msg.g("tool_calls") }), Value::Null, None);
    }
    let finish = choice.g("finish_reason");
    frame(json!({}), if finish.t() { finish.clone() } else { "stop".into() }, Some(r.g("usage")).filter(|u| u.t()));
    out + DONE
}
