//! Port of `open-sse/rtk`: token savers that shrink tool output and add
//! system instructions. All of them fail open: on anything unexpected the
//! body stays as it was.

pub mod filters;
pub mod headroom;
pub mod inject;

use vr_core::js::{self, *};

const RAW_CAP: usize = 10 * 1024 * 1024;
const MIN_COMPRESS_SIZE: usize = 500;

/// `RTK_MAX_BODY_BYTES`
pub fn max_body_bytes() -> f64 {
    js::env("NINEROUTER_RTK_MAX_BYTES").and_then(|v| js::parse_int(&v)).filter(|v| *v != 0.0).unwrap_or(512.0 * 1024.0)
}

/// What the filters did to one request.
#[derive(Default, Debug)]
pub struct Stats {
    pub before: usize,
    pub after: usize,
    /// shape, filter, characters saved
    pub hits: Vec<(&'static str, &'static str, usize)>,
}
impl Stats {
    pub fn to_json(&self) -> Value {
        let hits: Vec<Value> = self.hits.iter().map(|(s, f, n)| json!({ "shape": s, "filter": f, "saved": n })).collect();
        json!({ "bytesBefore": self.before, "bytesAfter": self.after, "hits": hits })
    }
    fn text(&mut self, v: &mut Value, shape: &'static str) {
        let Value::String(text) = v else { return };
        let size = js::len(text);
        self.before += size;
        self.after += size;
        if !(MIN_COMPRESS_SIZE..=RAW_CAP).contains(&size) {
            return;
        }
        let Some((name, f)) = filters::auto_detect(text) else { return };
        let out = f(text);
        let new = js::len(&out);
        if new == 0 || new >= size {
            return;
        }
        self.after -= size - new;
        self.hits.push((shape, name, size - new));
        *text = out;
    }
    fn parts(&mut self, v: Option<&mut Value>, kind: &str, shape: &'static str) {
        for part in v.map(arr_or_empty).unwrap_or_default() {
            if part.g("type").s() == kind
                && let Some(t) = part.gm("text")
            {
                self.text(t, shape);
            }
        }
    }
}
fn arr_or_empty(v: &mut Value) -> &mut [Value] {
    match v {
        Value::Array(a) => a,
        _ => &mut [],
    }
}

fn string_bytes(v: &Value) -> usize {
    match v {
        Value::String(s) => js::len(s),
        Value::Array(a) => a.iter().map(string_bytes).sum(),
        Value::Object(o) => o.values().map(string_bytes).sum(),
        _ => 0,
    }
}
fn body_bytes(body: &Value) -> usize {
    match ["messages", "input"].iter().map(|k| body.g(k)).find(|v| v.is_array()) {
        Some(items) => items.arr().iter().map(|i| 32 + string_bytes(i)).sum(),
        None => string_bytes(body),
    }
}

/// `compressMessages(body, enabled, bytes)`
pub fn compress_messages(body: &mut Value, enabled: bool, bytes: Option<f64>) -> Option<Stats> {
    if !enabled || !body.t() || bytes.unwrap_or_else(|| body_bytes(body) as f64) > max_body_bytes() {
        return None;
    }
    let mut st = Stats::default();
    let key = ["messages", "input"].into_iter().find(|k| body.g(k).is_array())?;
    for msg in items_mut(body, key) {
        if msg.g("type").s() == "function_call_output" {
            match msg.gm("output") {
                Some(out @ Value::String(_)) => st.text(out, "openai-responses-string"),
                out => st.parts(out, "input_text", "openai-responses-array"),
            }
            continue;
        }
        let tool = msg.g("role").s() == "tool";
        match msg.gm("content") {
            Some(c @ Value::String(_)) if tool => st.text(c, "openai-tool"),
            c @ Some(Value::Array(_)) if tool => st.parts(c, "text", "openai-tool-array"),
            Some(Value::Array(blocks)) => {
                for block in blocks.iter_mut().filter(|b| b.g("type").s() == "tool_result" && b.g("is_error") != &Value::Bool(true)) {
                    match block.gm("content") {
                        Some(c @ Value::String(_)) => st.text(c, "claude-string"),
                        c => st.parts(c, "text", "claude-array"),
                    }
                }
            }
            _ => {}
        }
    }
    Some(st)
}

/// `formatRtkLog(stats)`
pub fn format_log(st: &Stats) -> Option<String> {
    if st.hits.is_empty() {
        return None;
    }
    let saved = st.before - st.after;
    let pct = if st.before > 0 { to_fixed(saved as f64 / st.before as f64 * 100.0, 1) } else { "0".into() };
    let mut names: Vec<&str> = vec![];
    st.hits.iter().filter(|h| !names.contains(&h.1)).map(|h| h.1).collect::<Vec<_>>().into_iter().for_each(|n| {
        if !names.contains(&n) {
            names.push(n)
        }
    });
    Some(format!("[RTK] saved {saved}B / {}B ({pct}%) via [{}] hits={}", st.before, names.join(","), st.hits.len()))
}
