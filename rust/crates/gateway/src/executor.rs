//! The provider call: port of `executors/{base,default,azure,ollama-local,xiaomi-tokenplan}.js`.

use crate::bedrock::{self, Frames};
use crate::http::{self, Call, Redirects, Failed, Headers, Http, Route};
use crate::kinds::wire;
use crate::reply::Chunks;
use crate::state::App;
use crate::{aws, codex, devin, log, opencode, tokens, vertex};
use bytes::Bytes;
use std::collections::VecDeque;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use vr_core::js::{self, J, JMut, Value};
use vr_core::jsre;
use vr_core::obj;
use vr_core::tables::{self, is_anthropic_compatible, is_openai_compatible};
use vr_engine::fallback::retry_for;
use vr_translate::concerns::strip_unsupported_params;

const OPENAI_BASE: &str = "https://api.openai.com/v1";
const ANTHROPIC_BASE: &str = "https://api.anthropic.com/v1";
const ANTHROPIC_VERSION: &str = "2023-06-01";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Providers whose requests the Node side still makes: they have their own
/// protocol or sign-in there, or present themselves as another program.
const IN_NODE: &[&str] = &[
    "github", "kiro", "cursor", "cu", "qoder", "qoder-cn", "gemini-cli", "grok-cli", "gcli", "gb", "iflow", "qwen",
    "minimax-code", "minimax-code-global", "grok-web", "perplexity-web", "muse-spark-web", "commandcode",
    "mmf", "zc",
];
/// Providers that are left to Node by choice: `VANSROUTER_NODE_PROVIDERS`, names
/// with commas between them. Codex is among them unless the list is given.
static LEFT_TO_NODE: LazyLock<Vec<String>> = LazyLock::new(|| {
    let given = js::env("VANSROUTER_NODE_PROVIDERS").unwrap_or_else(|| "codex".into());
    given.split(',').map(|name| js::trim(name).to_owned()).filter(|name| !name.is_empty()).collect()
});
/// Whether this program can talk to the provider itself.
pub fn is_native(provider: &str) -> bool {
    if is_openai_compatible(provider) || is_anthropic_compatible(provider) {
        return !LEFT_TO_NODE.iter().any(|name| name == provider);
    }
    tables::provider(provider).t() && !is_in_node(provider)
}
/// Whether Node talks to a provider, chat or not.
pub fn is_in_node(provider: &str) -> bool {
    LEFT_TO_NODE.iter().any(|name| name == provider) || IN_NODE.contains(&provider) || tables::node_only(provider)
}

/// Whether this program can sign in with an account.
pub fn can_sign_in(provider: &str, account: &Value) -> bool {
    if vertex::serves(provider) {
        return vertex::is_readable(account);
    }
    if !opencode::can_sign_in(provider, account) {
        return false;
    }
    let profile = bedrock::serves(provider) && account.g("providerSpecificData").g("profile").t();
    (!profile || aws::is_readable()) && tokens::can_renew(provider, account)
}

/// `PROVIDERS[provider] || PROVIDERS.openai`
fn config(provider: &str) -> &'static Value {
    let own = tables::provider(provider);
    if own.t() { own } else { tables::provider("openai") }
}

// ── request ─────────────────────────────────────────────────────────────────

pub fn trim_slash(s: &str) -> &str {
    s.strip_suffix('/').unwrap_or(s)
}
fn own_base<'a>(credentials: &'a Value, fallback: &'a str) -> &'a str {
    credentials.g("providerSpecificData").g("baseUrl").nes().unwrap_or(fallback)
}

/// `resolveOllamaLocalHost(credentials)`
pub fn ollama_host(credentials: &Value) -> &str {
    let own = js::trim(credentials.g("providerSpecificData").g("baseUrl").s());
    trim_slash(if own.is_empty() { "http://localhost:11434" } else { own })
}

/// `resolveXiaomiTokenplanBaseUrl(credentials)`
pub fn token_plan(credentials: &Value) -> &'static str {
    let c = tables::provider("xiaomi-tokenplan");
    let regions = c.g("regions");
    regions.g(credentials.g("providerSpecificData").g("region").s()).nes().unwrap_or_else(|| regions.g(c.g("defaultRegion").s()).s())
}
pub fn build_url(provider: &str, model: &str, stream: bool, credentials: &Value) -> Result<String, Failed> {
    let c = config(provider);
    let psd = credentials.g("providerSpecificData");
    let rt = credentials.g("runtimeTransport");
    match provider {
        "ollama-local" => return Ok(format!("{}/api/chat", ollama_host(credentials))),
        "xiaomi-tokenplan" => {
            let base = token_plan(credentials);
            if rt.g("format") == "claude" {
                return Ok(format!("{}/anthropic/v1/messages", jsre!(r"\/v1\/?$").replace(base, "")));
            }
            return Ok(format!("{base}/chat/completions"));
        }
        "azure" => {
            let pick = |key: &str, env: &str, last: &str| {
                psd.g(key).nes().map(str::to_owned).or_else(|| js::env(env).filter(|v| !v.is_empty())).unwrap_or(last.into())
            };
            let endpoint = pick("azureEndpoint", "AZURE_ENDPOINT", "https://api.openai.com");
            let version = pick("apiVersion", "AZURE_API_VERSION", "2024-10-01-preview");
            let deployment = psd.g("deployment").nes().unwrap_or(model);
            return Ok(format!("{}/openai/deployments/{deployment}/chat/completions?api-version={version}", trim_slash(&endpoint)));
        }
        _ => {}
    }
    if let Some(base) = rt.g("baseUrl").nes() {
        return Ok(format!("{base}{}", rt.g("urlSuffix").s()));
    }
    if is_openai_compatible(provider) {
        let path = if tables::openai_compatible_api_type(provider, credentials) == "responses" { "/responses" } else { "/chat/completions" };
        return Ok(format!("{}{path}", trim_slash(own_base(credentials, OPENAI_BASE))));
    }
    if is_anthropic_compatible(provider) {
        return Ok(format!("{}/messages", trim_slash(own_base(credentials, ANTHROPIC_BASE))));
    }
    let base = c.g("baseUrl").s();
    if c.g("format") == "gemini" {
        return Ok(format!("{base}/{model}:{}", if stream { "streamGenerateContent?alt=sse" } else { "generateContent" }));
    }
    if let Some(suffix) = c.g("urlSuffix").nes() {
        return Ok(format!("{base}{suffix}"));
    }
    if base.contains("{accountId}") || base.contains("{account}") {
        let Some(id) = psd.g("accountId").nes().or(psd.g("account").nes()) else {
            return Err(Failed::new(format!("{provider} requires accountId in providerSpecificData")));
        };
        return Ok(base.replacen("{accountId}", id, 1).replacen("{account}", id, 1));
    }
    Ok(base.to_owned())
}

/// Sign-in of a Cline account: WorkOS tokens carry a prefix.
fn cline_authorization(token: &str) -> String {
    let t = js::trim(token);
    if t.is_empty() {
        return String::new();
    }
    let bare = !t.to_lowercase().starts_with("workos:") && jsre!(r"^eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+").test(t);
    if bare { format!("Bearer workos:{t}") } else { format!("Bearer {t}") }
}
fn node_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        os => os,
    }
}
fn node_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        arch => arch,
    }
}
fn host_name() -> String {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .or_else(|| js::env("COMPUTERNAME"))
        .or_else(|| js::env("HOSTNAME"))
        .unwrap_or_default();
    let name: String = name.trim().chars().filter(|c| c.is_ascii_graphic()).collect();
    if name.is_empty() { "unknown".into() } else { name }
}
pub fn hook(name: &str, h: &mut Headers, credentials: &Value) {
    let psd = credentials.g("providerSpecificData");
    match name {
        "kimiHeaders" => {
            let model = match node_platform() {
                "darwin" => "macOS",
                "win32" => "Windows",
                "linux" => "Linux",
                os => os,
            };
            let device = js::trim(psd.g("deviceId").s());
            for (k, v) in [
                ("X-Msh-Platform", "9router".to_owned()),
                ("X-Msh-Version", VERSION.to_owned()),
                ("X-Msh-Device-Name", host_name()),
                ("X-Msh-Device-Model", format!("{model} {}", node_arch())),
                ("X-Msh-Device-Id", if device.is_empty() { format!("kimi-{}", js::now_ms()) } else { device.to_owned() }),
            ] {
                http::set(h, k, v);
            }
        }
        "museHeaders" if credentials.g("accessToken").t() && !credentials.g("apiKey").t() => http::set(h, "x-api-version", "1.0.0"),
        "clineHeaders" => {
            for (k, v) in [
                ("HTTP-Referer", "https://cline.bot".to_owned()),
                ("X-Title", "Cline".to_owned()),
                ("User-Agent", format!("VansRouter/{VERSION}")),
                ("X-PLATFORM", node_platform().to_owned()),
                ("X-PLATFORM-VERSION", VERSION.to_owned()),
                ("X-CLIENT-TYPE", "vansrouter".to_owned()),
                ("X-CLIENT-VERSION", VERSION.to_owned()),
                ("X-CORE-VERSION", VERSION.to_owned()),
                ("X-IS-MULTIROOT", "false".to_owned()),
            ] {
                http::set(h, k, v);
            }
            let auth = cline_authorization(token_of(credentials));
            if !auth.is_empty() {
                http::set(h, "Authorization", auth);
            }
        }
        "kilocodeOrg" => {
            if let Some(org) = psd.g("orgId").nes() {
                http::set(h, "X-Kilocode-OrganizationID", org);
            }
        }
        _ => {}
    }
}
/// `apiKey || accessToken`
fn token_of(credentials: &Value) -> &str {
    credentials.g("apiKey").nes().or(credentials.g("accessToken").nes()).unwrap_or("")
}
fn set_auth(h: &mut Headers, spec: &Value, token: &str) {
    if let Some(name) = spec.g("header").nes() {
        http::set(h, name, if spec.g("scheme") == "bearer" { format!("Bearer {token}") } else { token.to_owned() });
    }
}

/// `applyAuth(headers, desc, credentials)` with the hooks of the entry.
pub fn apply_auth(h: &mut Headers, auth: &Value, credentials: &Value) {
    let hooks = [auth.g("hooks"), auth.g("apiKey").g("hooks"), auth.g("oauth").g("hooks")];
    for name in hooks.into_iter().find(|v| v.t()).unwrap_or(&js::NULL).arr() {
        hook(name.s(), h, credentials);
    }
    if auth.g("combined").t() {
        set_auth(h, auth, token_of(credentials));
    } else if let Some(key) = credentials.g("apiKey").nes() {
        set_auth(h, auth.g("apiKey"), key);
    } else if let Some(token) = credentials.g("accessToken").nes() {
        set_auth(h, auth.g("oauth"), token);
    }
    if auth.g("anthropicVersion").t() && http::get(h, "anthropic-version").is_none() {
        http::set(h, "anthropic-version", ANTHROPIC_VERSION);
    }
}

pub fn build_headers(provider: &str, model: &str, stream: bool, credentials: &Value) -> Headers {
    let c = config(provider);
    let mut h: Headers = vec![("Content-Type".into(), "application/json".into())];
    let mut base = |from: &Value| {
        for (k, v) in from.as_object().into_iter().flatten() {
            http::set(&mut h, k, js::to_string(v));
        }
    };
    if provider == "azure" {
        base(c.g("headers"));
        let env = |name: &str| js::env(name).filter(|v| !v.is_empty());
        let key = Some(token_of(credentials).to_owned()).filter(|t| !t.is_empty()).or_else(|| env("OPENAI_API_KEY"));
        if let Some(key) = key {
            http::set(&mut h, "api-key", key);
        }
        let org = credentials.g("providerSpecificData").g("organization").nes().map(str::to_owned);
        if let Some(org) = org.or_else(|| env("AZURE_ORGANIZATION")) {
            http::set(&mut h, "OpenAI-Organization", org);
        }
        if stream {
            http::set(&mut h, "Accept", "text/event-stream");
        }
        return h;
    }
    let rt = credentials.g("runtimeTransport");
    base(if rt.t() { rt.g("headers") } else { c.g("headers") });

    let compatible = is_anthropic_compatible(provider);
    let fallback = if compatible {
        obj! {
            "apiKey": obj! { "header": "x-api-key", "scheme": "raw" },
            "oauth": obj! { "header": "Authorization", "scheme": "bearer" },
            "anthropicVersion": true,
        }
    } else if c.g("format") == "claude" {
        obj! { "combined": true, "header": "x-api-key", "scheme": "raw", "anthropicVersion": true }
    } else {
        obj! { "combined": true, "header": "Authorization", "scheme": "bearer" }
    };
    let own = tables::provider(provider).g("auth");
    let auth = if rt.g("auth").t() { rt.g("auth") } else if own.t() { own } else { &fallback };
    apply_auth(&mut h, auth, credentials);

    let client_beta = credentials.g("rawHeaders").g("anthropic-beta").s();
    if !client_beta.is_empty() && (provider == "anthropic" || (compatible && model.starts_with("claude-"))) {
        let mut flags: Vec<&str> = Vec::new();
        let own = http::get(&h, "Anthropic-Beta").unwrap_or_default().to_owned();
        for f in own.split(',').chain(client_beta.split(',')).map(js::trim).filter(|f| !f.is_empty()) {
            if !flags.contains(&f) {
                flags.push(f);
            }
        }
        http::set(&mut h, "Anthropic-Beta", flags.join(","));
    }
    if compatible {
        let base = credentials.g("providerSpecificData").g("baseUrl").s();
        if !base.is_empty() && !base.contains("api.anthropic.com") {
            if let Some(key) = credentials.g("apiKey").nes()
                && http::get(&h, "Authorization").is_none()
            {
                http::set(&mut h, "Authorization", format!("Bearer {key}"));
            }
            http::remove(&mut h, "anthropic-dangerous-direct-browser-access");
            http::remove(&mut h, "x-app");
            if let Some(beta) = http::get(&h, "anthropic-beta") {
                let kept: Vec<&str> = beta.split(',').map(js::trim).filter(|f| !f.is_empty() && *f != "claude-code-20250219").collect();
                let kept = kept.join(",");
                http::remove(&mut h, "anthropic-beta");
                if !kept.is_empty() {
                    http::set(&mut h, "Anthropic-Beta", kept);
                }
            }
        }
    }
    if stream && !c.g("preserveAccept").t() {
        http::set(&mut h, "Accept", "text/event-stream");
    }
    h
}

/// Nous asks routers to say who they are.
fn nous_attribution(provider: &str, body: &mut Sending, url: &str, credentials: &Value) {
    if !is_openai_compatible(provider) || !credentials.g("apiKey").t() || !js::is_obj(body) {
        return;
    }
    if !body.g("tags").is_null() && !body.g("tags").is_array() {
        return;
    }
    let ours = url::Url::parse(url).is_ok_and(|u| {
        u.scheme() == "https" && u.host_str() == Some("inference-api.nousresearch.com") && u.path() == "/v1/chat/completions"
    });
    if !ours {
        return;
    }
    let mut tags = body.g("tags").arr().to_vec();
    for fallback in ["product=9router", "client=9router", "user=9router"] {
        let prefix = &fallback[..fallback.find('=').map_or(0, |i| i + 1)];
        tags.retain(|t| !t.is_string() || t.s().strip_prefix(prefix).is_none_or(|v| !js::trim(v).is_empty()));
        if !tags.iter().any(|t| t.s().starts_with(prefix)) {
            tags.push(fallback.into());
        }
    }
    let mut unique: Vec<Value> = Vec::new();
    for t in tags {
        if t.objlike() || !unique.contains(&t) {
            unique.push(t);
        }
    }
    body.part().set("tags", unique);
}
/// JSON schemas become instructions for servers that only know `json_object`.
fn json_schema_fallback(provider: &str, body: &mut Sending) {
    let format = body.g("response_format");
    if !is_openai_compatible(provider) || format.g("type") != "json_schema" || !format.g("json_schema").g("schema").t() {
        return;
    }
    let schema = js::stringify_pretty(format.g("json_schema").g("schema"));
    let prompt = format!(
        "You must respond with valid JSON that strictly follows this JSON schema:\n```json\n{schema}\n```\nRespond ONLY with the JSON object, no other text."
    );
    let body = body.part();
    if !body.g("messages").is_array() {
        body.set("messages", Vec::<Value>::new());
    }
    let messages = body.gm("messages").and_then(|m| m.arr_mut()).unwrap();
    match messages.iter_mut().find(|m| m.g("role") == "system") {
        Some(system) => {
            if let Some(text) = system.g("content").as_str() {
                let text = format!("{text}\n\n{prompt}");
                system.set("content", text);
            } else if let Some(parts) = system.gm("content").and_then(|c| c.arr_mut()) {
                parts.push(obj! { "type": "text", "text": format!("\n\n{prompt}") });
            }
        }
        None => messages.insert(0, obj! { "role": "system", "content": prompt }),
    }
    body.set("response_format", obj! { "type": "json_object" });
}
/// `injectReasoningContent`: some servers want the field on every assistant turn.
pub fn reasoning_content(provider: &str, model: &str, body: &mut Sending) {
    if body.g("thinking").g("type") == "disabled" {
        return;
    }
    if provider == "deepseek"
        && let Some(kind) = model.strip_prefix("deepseek-v4-pro-")
        && matches!(kind, "max" | "none")
    {
        let body = body.part();
        body.set("model", "deepseek-v4-pro");
        let extra = js::ensure_obj(body, "extra_body");
        js::ensure_obj(extra, "thinking").set("type", if kind == "max" { "enabled" } else { "disabled" });
        if kind == "max" {
            body.set("reasoning_effort", "max");
        } else {
            body.del("reasoning_effort");
        }
    }
    let scope = match tables::provider(provider).g("reasoningInject").g("scope").nes() {
        Some(scope) => scope,
        None if jsre!(r"(?:^|\/)kimi-", "i").test(model) => "toolCalls",
        None if jsre!("deepseek", "i").test(model) => "all",
        None => return,
    };
    if !body.g("messages").t() {
        return;
    }
    for m in js::items_mut(body.part(), "messages") {
        let missing = m.g("role") == "assistant" && m.g("reasoning_content").nes().is_none();
        if missing && (scope != "toolCalls" || !m.g("tool_calls").arr().is_empty()) {
            m.set("reasoning_content", " ");
        }
    }
}
/// ClinePass models that think need room for the answer as well.
fn thinking_budget(provider: &str, model: &str, body: &mut Value) {
    if provider != "clinepass" {
        return;
    }
    let caps = tables::capabilities(provider, model);
    let effort = body.g("reasoning_effort");
    let on = body.g("extra_body").g("thinking").g("type") == "enabled"
        || effort.as_str().is_some_and(|e| e != "none" && e != "off")
        || effort == &Value::Bool(true);
    if !caps.g("reasoning").t() || !on {
        return;
    }
    let cap = caps.g("maxOutput").num().filter(|c| *c > 0.0).unwrap_or(4096.0);
    match js::nullish(body.g("max_tokens"), body.g("max_completion_tokens")).num() {
        Some(now) if now > 0.0 => {
            if now < 4096.0 && now < cap {
                body.set("max_tokens", 4096);
            }
        }
        _ => body.set("max_tokens", js::n(cap.min(4096.0))),
    }
}

/// The request on its way to the provider. The JS version changes the client's
/// request itself until a step makes a copy; what the client's request looks
/// like by then goes into the records.
pub struct Sending {
    body: Value,
    /// The client's request, once it is no longer the one that is sent.
    seen: Option<Value>,
}
impl Sending {
    pub fn of(body: Value) -> Self {
        Sending { body, seen: None }
    }
    /// To be changed without the client's request changing too.
    fn part(&mut self) -> &mut Value {
        self.seen.get_or_insert_with(|| self.body.clone());
        &mut self.body
    }
}
impl std::ops::Deref for Sending {
    type Target = Value;
    fn deref(&self) -> &Value {
        &self.body
    }
}
impl std::ops::DerefMut for Sending {
    fn deref_mut(&mut self) -> &mut Value {
        &mut self.body
    }
}
/// `transformRequest(model, body, stream, credentials)`
fn transform(provider: &str, model: &str, body: Value, stream: bool, url: &str, credentials: &Value) -> Sending {
    let mut body = Sending::of(body);
    if provider == "azure" {
        return body;
    }
    nous_attribution(provider, &mut body, url, credentials);
    json_schema_fallback(provider, &mut body);
    if js::is_obj(&body) {
        if !stream && body.has("stream_options") && body.g("stream") != &Value::Bool(true) {
            body.part().del("stream_options");
        }
        if tables::quirk(provider, "dropClientMetadata").t() {
            body.del("client_metadata");
        }
        strip_unsupported_params(provider, model, &mut body);
        if provider == "nvidia" {
            let cap = if jsre!(r"kimi-k2\.6", "i").test(model) {
                16384.0
            } else if jsre!(r"kimi-k2\.7", "i").test(model) {
                8192.0
            } else {
                f64::INFINITY
            };
            if body.g("max_tokens").num().is_some_and(|n| n > cap) {
                body.set("max_tokens", js::n(cap));
            }
        }
    }
    reasoning_content(provider, model, &mut body);
    thinking_budget(provider, model, &mut body);
    body
}

// ── response ────────────────────────────────────────────────────────────────

/// An answer whose first bytes may already have been read.
pub struct Upstream {
    pub status: u16,
    pub headers: reqwest::header::HeaderMap,
    head: VecDeque<Bytes>,
    rest: Option<Rest>,
    /// How reading ended, if not with the end of the answer.
    broken: Option<Failed>,
    url: String,
    /// Bedrock streams binary frames; whoever reads them here gets events.
    frames: Option<Frames>,
}
enum Rest {
    Answer(reqwest::Response),
    /// What a program on this machine says.
    Events(tokio::sync::mpsc::Receiver<Bytes>),
}
impl Upstream {
    pub fn new(r: reqwest::Response, url: &str) -> Self {
        Upstream { status: r.status().as_u16(), headers: r.headers().clone(), head: VecDeque::new(), rest: Some(Rest::Answer(r)), broken: None, url: url.to_owned(), frames: None }
    }
    pub fn of_events(events: tokio::sync::mpsc::Receiver<Bytes>, url: &str) -> Self {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(reqwest::header::CONTENT_TYPE, reqwest::header::HeaderValue::from_static("text/event-stream"));
        Upstream { status: 200, headers, head: VecDeque::new(), rest: Some(Rest::Events(events)), broken: None, url: url.to_owned(), frames: None }
    }
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("")
    }
    /// Something else in place of what the provider said.
    pub fn replaced(mut self, status: u16, json: &Value) -> Self {
        self.headers.clear();
        self.headers.insert(reqwest::header::CONTENT_TYPE, reqwest::header::HeaderValue::from_static("application/json"));
        self.head = VecDeque::from([Bytes::from(js::stringify(json))]);
        (self.status, self.rest, self.broken) = (status, None, None);
        self
    }
    /// Puts bytes back in front of what is still unread.
    pub fn unread(&mut self, chunk: Bytes) {
        self.head.push_front(chunk);
    }
    /// The same answer as server-sent events. Its headers are no longer those of
    /// the provider.
    fn as_events(mut self, frames: Frames) -> Self {
        self.headers.clear();
        self.headers.insert(reqwest::header::CONTENT_TYPE, reqwest::header::HeaderValue::from_static("text/event-stream"));
        self.frames = Some(frames);
        self
    }
    pub async fn chunk(&mut self) -> Result<Option<Bytes>, Failed> {
        loop {
            if let Some(c) = self.head.pop_front() {
                return Ok(Some(c));
            }
            if self.frames.as_ref().is_some_and(Frames::is_over) {
                return Ok(None);
            }
            let came = self.receive().await;
            let Some(frames) = &mut self.frames else { return came };
            self.head.extend(frames.next(came));
            if frames.is_over() {
                self.rest = None;
            }
        }
    }
    async fn receive(&mut self) -> Result<Option<Bytes>, Failed> {
        if let Some(Rest::Events(events)) = &mut self.rest {
            return Ok(events.recv().await);
        }
        if let Some(Rest::Answer(r)) = &mut self.rest {
            let ended = |cause| Some(Failed { message: "terminated".into(), cause });
            match tokio::time::timeout(http::SILENCE, r.chunk()).await {
                Ok(Ok(Some(c))) => return Ok(Some(c)),
                Ok(Ok(None)) => {}
                Ok(Err(e)) => self.broken = ended(http::describe(&e, &self.url).cause),
                Err(_) => self.broken = ended(Some("UND_ERR_BODY_TIMEOUT: Body Timeout Error".into())),
            }
            self.rest = None;
        }
        self.broken.clone().map_or(Ok(None), Err)
    }
    /// The body on its way to somebody else.
    pub fn stream(self) -> Chunks {
        Box::pin(futures_util::stream::unfold(Some(self), |up| async move {
            let mut up = up?;
            match up.chunk().await {
                Ok(chunk) => chunk.map(|c| (Ok(c), Some(up))),
                Err(e) => Some((Err(e), None)),
            }
        }))
    }
    pub async fn bytes(&mut self) -> Result<Vec<u8>, Failed> {
        let mut out = Vec::new();
        while let Some(c) = self.chunk().await? {
            out.extend_from_slice(&c);
        }
        Ok(out)
    }
    pub async fn text(&mut self) -> Result<String, Failed> {
        Ok(decode(&self.bytes().await?))
    }
    /// `response.json()`
    pub async fn json(&mut self) -> Result<Value, Failed> {
        let text = self.text().await?;
        js::parse(&text).map_err(|_| Failed::new(vr_core::json_error::message(&text)))
    }
}
/// `response.text()`: UTF-8, without a byte order mark.
pub fn decode(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

// ── execute ─────────────────────────────────────────────────────────────────

#[derive(Clone, Copy)]
pub struct Request<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub body: &'a Value,
    pub stream: bool,
    pub credentials: &'a Value,
    pub route: &'a Route,
    /// How many accounts the provider has; with more of them it is not worth waiting for one.
    pub accounts: usize,
}
/// Everything about a call that does not change between its attempts.
pub struct Ready {
    pub body: Arc<Value>,
    /// The client's request afterwards, if the provider speaks the same format.
    pub seen: Arc<Value>,
    pub url: String,
    pub headers: Headers,
    pub text: Bytes,
}
pub async fn ready(app: &App, r: &Request<'_>, cancel: &CancellationToken) -> Result<Ready, Thrown> {
    if bedrock::serves(r.provider) {
        return Ok(bedrock::ready(r).await?);
    }
    if vertex::serves(r.provider) {
        return tokio::select! {
            () = cancel.cancelled() => Err(Thrown::Aborted),
            ready = vertex::ready(app, r) => Ok(ready?),
        };
    }
    if devin::serves(r.provider) {
        return Ok(devin::ready(r));
    }
    let (url, sending, headers);
    if opencode::serves(r.provider) {
        (url, headers) = (opencode::url(r), opencode::headers(r));
        sending = opencode::transform(r);
    } else if codex::serves(r.provider) {
        let made = tokio::select! {
            () = cancel.cancelled() => return Err(Thrown::Aborted),
            made = codex::prepare(app, r) => made,
        };
        (url, headers, sending) = (made.url, made.headers, made.sending);
    } else {
        url = build_url(r.provider, r.model, r.stream, r.credentials)?;
        sending = transform(r.provider, r.model, r.body.clone(), r.stream, &url, r.credentials);
        headers = build_headers(r.provider, r.model, r.stream, r.credentials);
    }
    let Sending { body, seen } = sending;
    let text = wire::text(&body);
    let body = Arc::new(body);
    Ok(Ready { seen: seen.map_or_else(|| body.clone(), Arc::new), body, url, headers, text })
}
#[derive(Debug)]
pub enum Thrown {
    /// The client has gone.
    Aborted,
    Failed(Failed),
}
impl From<Failed> for Thrown {
    fn from(f: Failed) -> Self {
        Thrown::Failed(f)
    }
}

const CONNECT_TIMEOUT_MS: u64 = 60_000;
/// How long a provider may take until its answer begins.
pub fn connect_timeout(provider: &str) -> Duration {
    let own = config(provider).g("timeoutMs").num().filter(|n| *n > 0.0).map(|n| n as u64);
    let env = || js::env("FETCH_CONNECT_TIMEOUT_MS").and_then(|v| js::parse_int(&v)).filter(|n| *n > 0.0).map(|n| n as u64);
    Duration::from_millis(own.or_else(env).unwrap_or(CONNECT_TIMEOUT_MS))
}
pub async fn pause(ms: u64, cancel: &CancellationToken) -> Result<(), Thrown> {
    tokio::select! {
        () = cancel.cancelled() => Err(Thrown::Aborted),
        () = tokio::time::sleep(Duration::from_millis(ms)) => Ok(()),
    }
}

pub async fn send(http: &Http, r: &Request<'_>, ready: &Ready, cancel: &CancellationToken) -> Result<Upstream, Thrown> {
    let (limit, retries) = (connect_timeout(r.provider), config(r.provider).g("retry"));
    let (mut tried, mut fresh) = (0, false);
    loop {
        let mut call = Call::post(&ready.url, ready.headers.clone(), ready.text.clone(), r.route);
        call.fresh = fresh;
        let answer = tokio::select! {
            () = cancel.cancelled() => return Err(Thrown::Aborted),
            a = tokio::time::timeout(limit, http.fetch(call)) => a.unwrap_or_else(|_| Err(Failed::new("fetch connect timeout"))),
        };
        let (status, reason) = match &answer {
            Ok(a) => (a.status().as_u16(), format!("status {}", a.status().as_u16())),
            Err(e) => (502, format!("network \"{}\"", e.message)),
        };
        let retry = retry_for(status, retries, r.accounts);
        if tried < retry.attempts {
            tried += 1;
            log::debug("RETRY", || format!("{reason} retry {tried}/{} after {}s", retry.attempts, js::num_to_string(retry.delay_ms as f64 / 1000.0)));
            pause(retry.delay_ms as u64, cancel).await?;
            fresh |= status == 502;
            continue;
        }
        return Ok(Upstream::new(answer?, &ready.url));
    }
}

/// Without other attempts, the way the executors of Bedrock and Vertex do it.
async fn once(app: &App, r: &Request<'_>, ready: &Ready, cancel: &CancellationToken) -> Result<Upstream, Thrown> {
    let mut call = Call::post(&ready.url, ready.headers.clone(), ready.text.clone(), r.route);
    let signed = bedrock::serves(r.provider);
    call.redirects = if signed { Redirects::Fail } else { Redirects::Follow };
    // Vertex may take as long as it wants to begin.
    let limit = if signed { connect_timeout(r.provider) } else { Duration::MAX };
    let answer = tokio::select! {
        () = cancel.cancelled() => return Err(Thrown::Aborted),
        answer = tokio::time::timeout(limit, wire::send(app, call)) => answer,
    };
    let late = "Bedrock fetch connect timeout";
    let up = answer.unwrap_or_else(|_| Err(Failed { message: late.into(), cause: Some(late.into()) }))?;
    Ok(if signed && r.stream && up.ok() { up.as_events(Frames::new(r.provider)) } else { up })
}

/// Some servers answer 200 with an error in the text; those are worth another try.
async fn transient_error(up: &mut Upstream) -> Option<String> {
    let mut read = Vec::new();
    let mut text = String::new();
    let mut hit = None;
    let markers = [jsre!("Hosted_vllmException", "i"), jsre!("Server disconnected", "i"), jsre!("exhausted", "i")];
    while js::len(&text) < 8192 {
        let Ok(Some(chunk)) = up.chunk().await else { break };
        text.push_str(&String::from_utf8_lossy(&chunk));
        read.push(chunk);
        hit = markers.iter().find_map(|re| re.exec(&text)).map(|m| js::head(&text[m.start..], 60).into_owned());
        if hit.is_some() {
            break;
        }
    }
    for chunk in read.into_iter().rev() {
        up.unread(chunk);
    }
    hit
}

/// OpenCode Zen says so when it is too busy; that passes within seconds.
async fn patiently(app: &App, r: &Request<'_>, ready: &Ready, cancel: &CancellationToken) -> Result<Upstream, Thrown> {
    const MOST: u32 = 8;
    for n in 1.. {
        let mut up = send(&app.http, r, ready, cancel).await?;
        if r.provider != "opencode-zen" || up.status != 429 || n == MOST {
            return Ok(up);
        }
        let Ok(text) = up.bytes().await else { return Ok(up) };
        let busy = jsre!("overloaded", "i").test(&decode(&text));
        up.unread(text.into());
        if !busy {
            return Ok(up);
        }
        log::debug("RETRY", || format!("OpenCode overloaded, retry {n}/{}", MOST - 1));
        pause(u64::from(800 * n).min(4000) + (js::random() * 250.0) as u64, cancel).await?;
    }
    unreachable!()
}

pub async fn execute(app: &App, r: &Request<'_>, ready: &Ready, cancel: &CancellationToken) -> Result<Upstream, Thrown> {
    if bedrock::serves(r.provider) || vertex::serves(r.provider) {
        return once(app, r, ready, cancel).await;
    }
    if devin::serves(r.provider) {
        return Ok(devin::execute(r));
    }
    if opencode::serves(r.provider) {
        return patiently(app, r, ready, cancel).await;
    }
    if codex::serves(r.provider) {
        return codex::execute(app, r, ready, cancel).await;
    }
    let most = match r.accounts {
        5.. => 1,
        3.. => 2,
        _ => 5,
    };
    let mut attempt = 0;
    loop {
        let mut up = send(&app.http, r, ready, cancel).await?;
        attempt += 1;
        if attempt >= most || r.stream || !up.ok() {
            return Ok(up);
        }
        let Some(hit) = transient_error(&mut up).await else { return Ok(up) };
        log::warn("RETRY", format!("{} | transient body error \"{}\" — retry {attempt}/{most}", r.provider.to_uppercase(), hit));
        drop(up);
        pause(1500, cancel).await?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_codex_to_node_unless_told_otherwise() {
        assert!(!is_native("codex") && !is_native("cursor") && !is_native("claude"));
        assert!(is_native("opencode-go") && is_native("kimchi") && is_native("deepseek"));
    }
}
