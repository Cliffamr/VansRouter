//! Port of `utils/sessionManager.js`: a stable session id per conversation.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use vr_core::js::{self, *};
use vr_core::jsre;

const TTL_MS: i64 = 2 * 60 * 60 * 1000;

/// Insertion-ordered store with a size cap and idle expiry.
struct Store {
    map: HashMap<String, (String, i64)>,
    order: VecDeque<String>,
    max: usize,
    swept: i64,
}
impl Store {
    const fn new_with(map: HashMap<String, (String, i64)>, max: usize) -> Self {
        Self { map, order: VecDeque::new(), max, swept: 0 }
    }
    fn get_or(&mut self, key: &str, make: impl FnOnce() -> String) -> String {
        let now = now_ms();
        if now - self.swept > TTL_MS / 4 {
            self.swept = now;
            self.map.retain(|_, (_, used)| now - *used <= TTL_MS);
            let map = &self.map;
            self.order.retain(|k| map.contains_key(k));
        }
        if let Some((id, used)) = self.map.get_mut(key) {
            *used = now;
            return id.clone();
        }
        if self.map.len() >= self.max {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
        let id = make();
        self.map.insert(key.into(), (id.clone(), now));
        self.order.push_back(key.into());
        id
    }
}
static RUNTIME: std::sync::LazyLock<Mutex<Store>> = std::sync::LazyLock::new(|| Mutex::new(Store::new_with(HashMap::new(), 1000)));
static ASSISTANT: std::sync::LazyLock<Mutex<Store>> = std::sync::LazyLock::new(|| Mutex::new(Store::new_with(HashMap::new(), 5000)));
static CONTINUATION: std::sync::LazyLock<Mutex<Store>> = std::sync::LazyLock::new(|| Mutex::new(Store::new_with(HashMap::new(), 5000)));

pub fn generate_binary_style_id() -> String {
    format!("{}{}", js::uuid(), now_ms())
}
/// `deriveSessionId(connectionId)`
pub fn derive_session_id(connection: &str) -> String {
    if connection.is_empty() {
        return generate_binary_style_id();
    }
    RUNTIME.lock().unwrap().get_or(connection, generate_binary_style_id)
}
fn sha16(text: &str) -> String {
    js::sha256_hex(js::to_utf8(text).as_bytes())[..16].to_string()
}
fn normalize(v: &Value) -> Option<String> {
    let s = js::trim(v.nes()?);
    (!s.is_empty() && js::len(s) <= 256).then(|| s.to_string())
}
fn header(headers: &Value, key: &str) -> Option<String> {
    normalize(headers.g(key))
}
fn claude_code_session(user_id: &Value) -> Option<String> {
    let u = user_id.nes()?;
    if let Some(m) = jsre!(r"_session_([a-f0-9-]+)$").exec(u) {
        return Some(m.get(u, 1).to_string());
    }
    if u.starts_with('{') {
        return normalize(js::parse_ok(u)?.g("session_id"));
    }
    None
}
fn antigravity_session(body: &Value) -> Option<String> {
    let sid = body.g("request").g("sessionId");
    if !sid.is_null() && sid.as_str() != Some("") {
        return normalize(&js::to_string(sid).into());
    }
    let r = body.g("requestId").s();
    jsre!(r"^[a-z]+\/([0-9a-f-]{36})\/", "i").exec(r).map(|m| m.get(r, 1).to_string())
}
fn client_session_id(headers: &Value, body: &Value, scope: &str) -> Option<String> {
    let user = body.g("metadata").g("user_id");
    if let Some(s) = claude_code_session(user).filter(|s| !s.is_empty()).or_else(|| header(headers, "x-claude-code-session-id")) {
        return Some(format!("claude:{s}"));
    }
    if let Some(s) = antigravity_session(body) {
        return Some(format!("antigravity:{s}"));
    }
    let kiro = scope == "kiro";
    ["x-session-id", "session-id", "session_id", "x-amp-thread-id"]
        .iter()
        .find_map(|k| header(headers, k))
        .or_else(|| if kiro { None } else { header(headers, "x-client-request-id") })
        .or_else(|| ["prompt_cache_key", "session_id", "conversation_id"].iter().find_map(|k| normalize(body.g(k))))
        .or_else(|| if kiro { None } else { normalize(user) })
}
fn assistant_text(body: &Value) -> String {
    let items = if body.g("messages").is_array() { body.g("messages") } else { body.g("input") };
    let or_empty = |v: &Value| if v.t() { js::to_string(v) } else { String::new() };
    let mut text = String::new();
    for item in items.arr() {
        let assistant = item.g("role").s() == "assistant" || matches!(item.g("type").s(), "function_call" | "custom_tool_call");
        if !assistant {
            continue;
        }
        match item.g("content") {
            Value::String(s) => text.push_str(s),
            Value::Array(a) => {
                for c in a {
                    text.push_str(&if let Value::String(s) = c { s.clone() } else { or_empty(or(c.g("text"), c.g("output"))) });
                }
            }
            _ => {}
        }
        for tc in item.g("tool_calls").arr() {
            text.push_str(&format!("{}:{}", or_empty(tc.g("function").g("name")), or_empty(tc.g("function").g("arguments"))));
        }
        if item.g("name").t() || item.g("arguments").t() {
            text.push_str(&format!("{}:{}", or_empty(item.g("name")), or_empty(item.g("arguments"))));
        }
        if js::len(&text) >= 50 {
            break;
        }
    }
    text
}
fn assistant_text_session_id(scope: &str, body: &Value) -> Option<String> {
    let text = assistant_text(body);
    if js::len(&text) < 50 {
        return None;
    }
    let hash = sha16(&format!("{scope}:{}", js::head(&text, 50)));
    Some(ASSISTANT.lock().unwrap().get_or(&hash, generate_binary_style_id))
}
/// `resolveSessionIdentity({...})` → `(sessionId, ephemeral)`
pub fn resolve_session_identity(headers: &Value, body: &Value, connection: &str, workspace: &Value, scope: &str) -> (String, bool) {
    if let Some(s) = client_session_id(headers, body, scope) {
        return (s, false);
    }
    if scope != "kiro" {
        if let Some(s) = assistant_text_session_id(&format!("{scope}:{connection}"), body) {
            return (s, false);
        }
    }
    if let Some(s) = normalize(workspace) {
        return (s, false);
    }
    if scope == "kiro" {
        return (generate_binary_style_id(), true);
    }
    (derive_session_id(connection), false)
}
/// `captureSessionId(body, credentials, connectionId, scope)`
pub fn capture_session_id(body: &Value, credentials: &Value, connection: &str, scope: &str) -> String {
    resolve_session_identity(credentials.g("rawHeaders"), body, connection, &NULL, scope).0
}
/// `resolveContinuationId({...})`
pub fn resolve_continuation_id(session: &str, connection: &str, scope: &str, ephemeral: bool) -> String {
    if ephemeral {
        return js::uuid();
    }
    CONTINUATION.lock().unwrap().get_or(&format!("{scope}:{connection}:{session}"), js::uuid)
}
/// `toNumericSessionId(sessionId)`
pub fn to_numeric_session_id(session: &Value) -> Option<String> {
    let v = normalize(session)?;
    let digits = v.strip_prefix('-').unwrap_or(&v);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        return Some(v);
    }
    let h = js::sha256_hex(js::to_utf8(&v).as_bytes());
    let n = u64::from_str_radix(&h[..16], 16).ok()? & 0x7fff_ffff_ffff_ffff;
    Some(format!("-{n}"))
}
