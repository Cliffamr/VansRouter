//! One request to one account: port of `open-sse/handlers/chatCore.js`.
//!
//! Not here, because the requests that need them go to Node: Freebuff,
//! OpenCode and Antigravity branches, proxy pool rotation, pxpipe and the
//! request log files.

use crate::executor::{self, Request, Thrown, Upstream};
use crate::http::{Call, Failed, Headers, Http, Route};
use crate::pump::{self, Pump};
use crate::reply::{forwarded, Body, Reply};
use crate::state::{blocking, short, App, Client};
use crate::trace::{Detail, Trace};
use crate::{auth, codex, log, media, tokens, vertex};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::jsre;
use vr_core::obj;
use vr_core::tables;
use vr_engine::nonstream::{self, Context};
use vr_engine::stream::{self, Options, SseStream};
use vr_engine::{error, fallback, guard};
use vr_store::settings::on_by_default;
use vr_translate::concerns::{default_claude_tool_type, extract_tool_names, strip_unsupported_modalities};
use vr_translate::rtk::{self, headroom, inject};
use vr_translate::{claude, thinking, translate_request};

const STALL_MS: u64 = 360_000;
const TOKEN_SAVER_HEADER: &str = "x-9router-token-saver";

pub struct Ask<'a> {
    pub app: &'a App,
    pub client: &'a Client,
    pub settings: &'a Value,
    pub provider: &'a str,
    pub model: &'a str,
    /// Client request; `model` is already `provider/model`.
    pub body: Value,
    pub credentials: Value,
    /// Connections the provider has, also disabled ones.
    pub accounts: usize,
    pub proxy_hash: &'a str,
    pub cancel: &'a CancellationToken,
}
pub struct Failure {
    pub status: u16,
    pub message: String,
    /// The stream closed before anything useful came.
    pub early_eof: bool,
    /// When the provider says the account can be used again.
    pub until: Option<i64>,
    pub reply: Reply,
}
pub type Outcome = Result<Reply, Failure>;

fn fail(status: u16, message: impl Into<String>, extra: &Headers) -> Failure {
    let message = message.into();
    Failure { status, reply: Reply::error(status, &message, extra), message, early_eof: false, until: None }
}
fn aborted() -> Failure {
    fail(499, "Request aborted", &vec![])
}

/// `detectFormatByEndpoint(path, body)`, else a guess from the body.
pub fn source_format(path: &str, body: &Value) -> &'static str {
    if path.contains("/v1/responses") {
        "openai-responses"
    } else if path.contains("/v1/messages") {
        "claude"
    } else if path.contains("/v1/chat/completions") && body.g("input").is_array() {
        "openai"
    } else {
        tables::detect_format(body)
    }
}

/// `providerThinking[provider].mode` applied to the client's request.
fn thinking_default(body: &mut Value, mode: &str, can_disable: bool) {
    let silent = !body.g("thinking").t() && !body.g("reasoning_effort").t();
    match mode {
        "on" if silent => body.set("thinking", obj! { "type": "enabled", "budget_tokens": 10000 }),
        "off" if silent => {
            if can_disable {
                body.set("thinking", obj! { "type": "disabled" });
            }
        }
        _ if !body.g("reasoning_effort").t() => body.set("reasoning_effort", mode),
        _ => {}
    }
}
/// The same setting applied to the request for the provider.
fn thinking_forced(sent: &mut Value, mode: &str, can_disable: bool) {
    match mode {
        "off" => {
            sent.set("reasoning_effort", "none");
            if can_disable {
                sent.set("thinking", obj! { "type": "disabled" });
            }
        }
        "on" => sent.set("thinking", obj! { "type": "enabled", "budget_tokens": 10000 }),
        _ => sent.set("reasoning_effort", mode),
    }
}

async fn compress(app: &App, sent: &mut Value, format: &str, model: &str, settings: &Value) {
    let default = || js::env("HEADROOM_URL").filter(|u| !u.is_empty()).unwrap_or_else(|| "http://localhost:8787".into());
    let url = settings.g("headroomUrl").nes().map_or_else(default, str::to_owned);
    let limit = settings.g("headroomTimeoutMs").num().filter(|n| n.is_finite() && *n > 0.0).unwrap_or(3000.0);
    let mut d = headroom::Diagnostics::default();
    let mut stats = None;
    if let Some(plan) = headroom::plan(sent, format, model, &mut d) {
        let endpoint = headroom::endpoint(&url);
        d.endpoint = Some(headroom::mask_endpoint(&endpoint));
        let payload = headroom::payload(&plan, &model.into(), settings.g("headroomCompressUserMessages").t());
        match post_json(&app.http, &endpoint, &payload, Duration::from_millis(limit as u64)).await {
            Ok(data) => {
                if headroom::apply(&plan, sent, &data, model, &mut d) {
                    stats = Some(data);
                }
            }
            Err(why) => d.fail(why),
        }
    }
    let (before, after) = (d.before.as_ref(), d.after.as_ref());
    match stats.as_ref().and_then(headroom::format_log) {
        Some(line) => {
            let size = headroom::format_size_log(before, after);
            log::info("HEADROOM", if size.is_empty() { line } else { format!("{line} | {size}") });
            if headroom::is_phantom_savings(stats.as_ref().unwrap_or(&NULL), before, after, 0.05) {
                log::warn("HEADROOM", format!("reported token delta, but messages and outbound JSON shrank <5% | {size}"));
            }
        }
        None => {
            let endpoint = d.endpoint.map_or(String::new(), |e| format!(" ({e})"));
            log::warn("HEADROOM", format!("skipped: {}{endpoint}", d.reason.as_deref().unwrap_or("compression unavailable")));
        }
    }
}
async fn post_json(http: &Http, url: &str, body: &Value, limit: Duration) -> Result<Value, String> {
    let route = Route::default();
    let headers = vec![("content-type".to_owned(), "application/json".to_owned())];
    let call = Call::post(url, headers, js::to_utf8(&js::stringify(body)).into_owned(), &route);
    let text = |e: Failed| headroom::scrub_urls(&e.cause.unwrap_or(e.message));
    let load = async {
        let r = http.fetch(call).await.map_err(|e| format!("request failed: {}", text(e)))?;
        if !r.status().is_success() {
            return Err(format!("proxy returned HTTP {}", r.status().as_u16()));
        }
        let bytes = r.bytes().await.map_err(|e| format!("unexpected error: {e}"))?;
        js::parse_bytes(&bytes).map_err(|e| format!("unexpected error: {e}"))
    };
    tokio::time::timeout(limit, load).await.unwrap_or_else(|_| Err("request failed: The operation was aborted due to timeout".into()))
}

/// `▶ POST client → provider/model · …`
fn announce(a: &Ask<'_>, sent: &Value, source: &str, target: &str, passthrough: bool, stream: bool) {
    let name = format!("{}/{}", a.provider, a.model);
    let count = |v: &Value, keys: &[&str]| keys.iter().map(|k| js::length(v.g(k))).find(|n| *n > 0);
    let messages = count(sent, &["messages", "input", "contents"]).or_else(|| count(&a.body, &["messages", "input"])).unwrap_or(0);
    let tools = count(sent, &["tools"]).or_else(|| count(&a.body, &["tools"]));
    let mut parts = vec![
        format!("POST {} → {name}", if a.client.model.is_empty() { &name } else { &a.client.model }),
        if passthrough { format!("FMT: {source} (passthrough)") } else { format!("FMT: {source}→{target}") },
        if stream { "STREAM".into() } else { "JSON".into() },
        format!("{messages} MSG"),
    ];
    parts.extend(tools.map(|n| format!("{n} TOOL")));
    parts.extend(log::think(&thinking::extract_thinking(sent)).filter(|t| !t.is_empty()).map(|t| format!("THINK:{t}")));
    let account = a.credentials.g("connectionName").nes().map(str::to_owned);
    let account = account.or_else(|| a.credentials.g("connectionId").nes().map(short)).unwrap_or_else(|| "-".into());
    parts.push(format!("ACC:{account}"));
    log::line(&js::head(&name, 20), "▶", &parts.join(" · "));
}
fn announce_proxy(a: &Ask<'_>, route: &Route) {
    let c = &a.credentials;
    let who = c.g("connectionName").nes().or(c.g("connectionId").nes()).unwrap_or("unknown");
    let line = |rest: String| format!("{} | {} | conn={who} | {rest}", a.provider.to_uppercase(), a.model);
    if !route.relay.is_empty() {
        log::info("PROXY", line(format!("pool={} | vercel-relay={}", route.pool.as_deref().unwrap_or("none"), route.relay)));
    } else if route.enabled && !route.url.is_empty() {
        let shown = url::Url::parse(&route.url).map_or_else(
            |_| route.url.clone(),
            |u| format!("{}://{}{}", u.scheme(), u.host_str().unwrap_or(""), u.port().map_or(String::new(), |p| format!(":{p}"))),
        );
        let pool = c.g("providerSpecificData").g("connectionProxyPoolId").nes().unwrap_or("none");
        log::info("PROXY", line(format!("pool={pool} | url={shown}")));
    }
    if route.enabled && !route.no_proxy.is_empty() {
        log::debug("PROXY", || line(format!("no_proxy={}", route.no_proxy)));
    }
}

/// The request as the provider gets it, and what is needed to read the answer.
struct Prepared {
    source: &'static str,
    target: String,
    sent: Value,
    tool_names: Value,
    /// Whether the client gets a stream / whether the provider is asked for one.
    stream: bool,
    upstream_stream: bool,
    client_streams: bool,
    forced: bool,
    coerced: bool,
}

async fn prepare(a: &mut Ask<'_>, source: &'static str) -> Prepared {
    let (provider, model, settings, client) = (a.provider, a.model, a.settings, a.client);
    let alias = tables::alias_of(provider);
    let wanted = tables::model_target_format(alias, model);
    let supported = tables::model_supported_formats(alias, model);
    let transport = if !supported.t() || supported.arr().iter().any(|f| f == source) {
        tables::resolve_transport(provider, source)
    } else {
        wanted.map_or(&NULL, |f| tables::resolve_transport(provider, f))
    };
    let target = transport.g("format").nes().or(wanted).unwrap_or_else(|| tables::target_format(provider, &a.credentials)).to_owned();
    if transport.t() {
        a.credentials.set("runtimeTransport", transport.clone());
    }
    let caps = tables::capabilities(provider, model);
    let can_disable = caps.g("thinkingCanDisable") != &Value::Bool(false);
    let mode = settings.g("providerThinking").g(provider).g("mode").nes().filter(|m| *m != "auto" && caps.g("reasoning").t());
    if let Some(mode) = mode {
        thinking_default(&mut a.body, mode, can_disable);
    }
    let upstream_model = tables::model_upstream_id(alias, model, &a.body);
    let saver = client.header(TOKEN_SAVER_HEADER).to_lowercase() != "off";

    let asked = a.body.g("stream");
    let client_streams = asked == &Value::Bool(true) || matches!(source, "antigravity" | "gemini" | "gemini-cli");
    let forced = tables::provider(provider).g("forceStream") == &Value::Bool(true);
    let mut stream = forced || asked != &Value::Bool(false);
    let coerced = provider == "nvidia" && jsre!(r"kimi-k2\.[67]", "i").test(model) && stream;
    let upstream_stream = stream && !coerced;
    if coerced {
        log::debug("STREAMCOERCE", || format!("{provider}/{model} | stream=true → false (upstream)"));
    }
    let tool = guard::detect_client(&client.headers, &a.body);
    if tool == "deepseek-tui" && asked != &Value::Bool(true) {
        stream = false;
    }
    let accept = client.header("accept");
    if accept.contains("application/json") && !accept.contains("text/event-stream") && asked != &Value::Bool(true) && !forced {
        stream = false;
    }
    log::debug("FORMAT", || format!("{source} → {target} | stream={stream}"));

    let passthrough = guard::is_native_passthrough(tool, provider);
    a.credentials.set("rawHeaders", client.headers.clone());
    if !passthrough {
        if strip_unsupported_modalities(&mut a.body, source, &caps) {
            log::debug("MODALITY", || format!("stripped unsupported media for {provider}/{model}"));
        }
        let force = tables::quirk(provider, "requiresInlineImages") == &Value::Bool(true);
        let dropped = |why: &str| log::warn("MODALITY", format!("image omitted for {provider}/{model} ({why})"));
        let n = media::prefetch(&a.app.http, &mut a.body, source, &target, force, dropped).await;
        if n > 0 {
            log::debug("MODALITY", || format!("{} {n} image(s) for {target}", if force { "prefetched" } else { "normalized" }));
        }
    }

    let sent_model = tables::strip_thinking_suffix(&upstream_model);
    let (mut sent, tool_names);
    if passthrough {
        log::debug("PASSTHROUGH", || format!("{tool} → {provider} | native lossless"));
        (sent, tool_names) = (a.body.clone(), Value::Null);
        sent.set("model", sent_model.as_str());
        if tool == "claude" {
            claude::normalize_claude_passthrough(&mut sent, &sent_model);
        }
    } else {
        let strip: Vec<String> = tables::model_strip(alias, model).into_iter().map(str::to_owned).collect();
        let connection = a.credentials.g("connectionId").s().to_owned();
        let mut r = vr_translate::Request {
            source,
            target: &target,
            model: &upstream_model,
            stream: upstream_stream,
            credentials: &mut a.credentials,
            provider,
            strip: &strip,
            connection: &connection,
        };
        sent = translate_request(&mut r, &mut a.body);
        tool_names = sent.del("_toolNameMap").unwrap_or_default();
        sent.set("model", sent_model.as_str());
    }
    if coerced {
        sent.set("stream", false);
    }
    let gone = guard::dedupe_tools(&mut sent, tool, model);
    if !gone.is_empty() {
        log::debug("TOOLDEDUP", || format!("stripped {}: {}{}", gone.len(), gone[..gone.len().min(3)].join(", "), if gone.len() > 3 { "..." } else { "" }));
    }
    let format = if passthrough { source } else { target.as_str() };
    announce(a, &sent, source, &target, passthrough, stream);

    if tables::model_type(alias, model) == Some("tts") && sent.g("messages").t() {
        if let Some(m) = sent.gm("messages").and_then(|m| m.arr_mut()) {
            m.retain(|m| m.g("role") != "tool");
        }
        sent.del("tools");
    }
    if format == "claude" && sent.g("tools").is_array() && tables::quirk(provider, "requireClaudeToolType") == &Value::Bool(true) {
        let tools = default_claude_tool_type(sent.g("tools"));
        sent.set("tools", tools);
    }
    let stats = rtk::compress_messages(&mut sent, saver && settings.g("rtkEnabled").t(), Some(client.body_bytes as f64));
    if let Some(line) = stats.as_ref().and_then(rtk::format_log) {
        log::out(&line);
    }
    if saver && settings.g("headroomEnabled").t() {
        compress(a.app, &mut sent, format, &upstream_model, settings).await;
    }
    for (kind, tag) in [("caveman", "CAVEMAN"), ("ponytail", "PONYTAIL")] {
        if saver && settings.g(&format!("{kind}Enabled")).t() {
            let level = settings.g(&format!("{kind}Level")).nes().unwrap_or("full");
            inject::style_prompt(&mut sent, format, kind, level);
            log::debug(tag, || format!("{level} | {format}"));
        }
    }
    if matches!(provider, "kimchi" | "nvidia") {
        let names: Vec<Value> = sent.g("tools").arr().iter().map(|t| js::or(t.g("function").g("name"), t.g("name"))).filter(|n| !js::trim(n.s()).is_empty()).cloned().collect();
        inject::tool_protocol_prompt(&mut sent, format, &names);
        log::debug("TOOLPROTO", || format!("{provider}/{model} | {format}"));
    }
    if on_by_default(settings, "loopGuardEnabled") && guard::apply_loop_guard(&mut sent, format) {
        log::warn("LOOPGUARD", format!("{provider}/{model} | loop detected, hint injected"));
    }
    if jsre!(r"(?:^|[/_-])kimi(?:[/_-]|$)|(?:^|[/_-])kimi-k2\.(?:6|7)(?:\b|[-_/])", "i").test(&format!("{provider}/{model}")) {
        inject::termination_prompt(&mut sent, format);
        log::debug("TERMINATION", || format!("{provider}/{model} | {format}"));
    }
    if let Some(mode) = mode {
        thinking_forced(&mut sent, mode, can_disable);
        log::debug("THINKING", || match mode {
            "off" => format!("{provider}/{model} | disabled"),
            "on" => format!("{provider}/{model} | enabled (10k budget)"),
            _ => format!("{provider}/{model} | effort={mode}"),
        });
    }
    let custom = settings.g("customPrompt").s();
    if settings.g("customPromptEnabled").t() && inject::custom_prompt(&mut sent, format, custom) {
        log::debug("CUSTOMPROMPT", || format!("{}c | {format}", js::len(js::trim(custom))));
    }
    if passthrough && (tool == "claude" || target == "claude") {
        claude::anchor_claude_cache(&mut sent);
    }
    Prepared { source, target, sent, tool_names, stream, upstream_stream, client_streams, forced, coerced }
}

/// `onRequestSuccess`: the account works, and so does its way out.
fn succeeded(a: &Ask<'_>) {
    let id = a.credentials.g("connectionId").s();
    if let Err(e) = blocking(|| auth::clear_error(&a.app.db, id, &a.credentials, a.model)) {
        log::err(&format!("[ChatCore] onRequestSuccess failed: {e}"));
    }
    a.app.breakers.clear(a.provider, a.proxy_hash);
}

/// The provider's whole answer, unless the client leaves first.
async fn read(up: &mut Upstream, cancel: &CancellationToken) -> Result<Result<String, Failed>, Failure> {
    tokio::select! {
        () = cancel.cancelled() => Err(aborted()),
        text = up.text() => Ok(text),
    }
}
fn context<'a>(a: &'a Ask<'_>, p: &'a Prepared, trace: &'a Trace, tools: &'a [String]) -> Context<'a> {
    Context { provider: a.provider, model: a.model, source: p.source, target: &p.target, body: &trace.body, tool_names: &p.tool_names, tools, client_model: None }
}
fn keep(trace: &Trace, r: &nonstream::Reply) {
    trace.usage(&r.usage, "USAGE");
    let took = trace.elapsed();
    trace.detail(Detail {
        id: None,
        first_byte_ms: took,
        tokens: r.usage.clone(),
        answer: r.provider_response.clone(),
        response: r.summary.clone(),
        status: "success",
    });
}

/// Why an answer is not JSON, for the log.
fn no_json(text: &Result<String, Failed>) -> String {
    match text {
        Err(_) => "terminated".into(),
        Ok(t) if t.is_empty() => "Unexpected end of JSON input".into(),
        Ok(t) => js::parse(t).err().map_or(String::new(), |e| e.to_string()),
    }
}
/// `handleNonStreamingResponse`
async fn whole(a: &Ask<'_>, p: &Prepared, trace: &Trace, up: &mut Upstream) -> Result<(Value, Headers), Failure> {
    trace.end(false);
    let (kind, extra) = (up.header("content-type").to_owned(), forwarded(&up.headers));
    let text = read(up, a.cancel).await?;
    let tools = extract_tool_names(trace.body.g("tools"));
    match nonstream::finish(&context(a, p, trace, &tools), &kind, text.as_deref().unwrap_or_default()) {
        Ok(r) => {
            succeeded(a);
            keep(trace, &r);
            Ok((r.json, extra))
        }
        Err(e) => {
            if e.message.starts_with("Invalid JSON response") {
                log::err(&format!("[ChatCore] Failed to parse JSON from {}: {}", a.provider, no_json(&text)));
            }
            Err(fail(e.status, e.message, &vec![]))
        }
    }
}
fn json_reply((json, extra): (Value, Headers)) -> Reply {
    let mut r = Reply::json(200, &json);
    extra.iter().for_each(|(k, v)| crate::http::set(&mut r.headers, k, v));
    r
}

/// `handleStreamingResponse`
async fn streamed(a: &Ask<'_>, p: Prepared, trace: Trace, mut up: Upstream) -> Outcome {
    succeeded(a);
    let kind = up.header("content-type").to_lowercase();
    if !kind.is_empty() && !kind.contains("text/event-stream") && !kind.contains("application/json") {
        log::err(&format!("[STREAM] {} | {} | unexpected Content-Type: {kind}", a.provider, a.model));
    }
    let begun = tokio::select! {
        () = a.cancel.cancelled() => {
            trace.end(false);
            trace.stream_line("aborted");
            return Err(aborted());
        }
        r = pump::begins(&mut up) => r,
    };
    let why = match begun {
        Ok(true) => None,
        Ok(false) => Some("Upstream closed stream before any useful content".to_owned()),
        Err(e) => Some(e.message),
    };
    if let Some(why) = why {
        trace.end(true);
        return Err(Failure { early_eof: true, ..fail(502, why, &vec![]) });
    }
    let (passthrough, target, source) = stream::plan(a.provider, p.source, &p.target, a.client.user_agent());
    let own = tables::provider(a.provider).g("stallTimeoutMs").num().filter(|n| *n > 0.0).map(|n| n as u64);
    let env = || js::env("STREAM_STALL_TIMEOUT_MS").and_then(|v| js::parse_int(&v)).filter(|n| *n > 0.0).map(|n| n as u64);
    let extra = forwarded(&up.headers);
    let detail_id = format!("{}-{}", js::now_ms(), js::random_base36(9));
    trace.detail(Detail {
        id: Some(detail_id.clone()),
        first_byte_ms: 0,
        tokens: Value::Null,
        answer: "[Streaming - raw response not captured]".into(),
        response: obj! { "content": "[Streaming in progress...]", "thinking": Value::Null, "type": "streaming" },
        status: "success",
    });
    let options = Options {
        passthrough,
        target,
        source,
        provider: a.provider.to_owned(),
        model: a.model.to_owned(),
        tool_names: p.tool_names,
        session: a.credentials.g("_clientSessionId").clone(),
        body: trace.body.clone(),
    };
    let pump = Pump {
        upstream: up,
        sse: SseStream::new(options),
        trace,
        detail_id,
        stall: Duration::from_millis(own.or_else(env).unwrap_or(STALL_MS)),
        responses: p.source == "openai-responses" && p.target == "openai-responses",
        client_format: p.source.to_owned(),
        cancel: a.cancel.clone(),
    };
    Ok(Reply::events(Body::Stream(pump.start()), &extra))
}

/// The other attempt after a 401 or 403, for accounts whose token can be had
/// again. `None` when it does not help.
async fn once_more(a: &Ask<'_>, request: &Request<'_>) -> Option<Upstream> {
    let who = a.provider.to_uppercase();
    let mut account = a.credentials.clone();
    let file = if vertex::serves(a.provider) { vertex::service_account(&account) } else { Value::Null };
    let new = if file.t() {
        vertex::token(a.app, &file).await.map_or(Value::Null, |(token, ends)| obj! { "accessToken": token, "expiresAt": ends })
    } else if tokens::is_worth_it(a.provider, &account) {
        tokens::replace(a.app, a.provider, &account).await
    } else {
        Value::Null
    };
    if !new.g("accessToken").t() {
        log::warn("TOKEN", format!("{who} | refresh failed"));
        return None;
    }
    log::info("TOKEN", format!("{who} | refreshed"));
    tokens::keep(a.app, account.g("connectionId").s(), &new);
    for (k, v) in new.as_object().into_iter().flatten() {
        account.set(k, v.clone());
    }
    let request = &Request { credentials: &account, ..*request };
    let answer = match executor::ready(a.app, request, a.cancel).await {
        Ok(ready) => executor::execute(a.app, request, &ready, a.cancel).await,
        Err(e) => Err(e),
    };
    if answer.is_err() {
        log::warn("TOKEN", format!("{who} | retry after refresh failed"));
    }
    answer.ok().filter(Upstream::ok)
}

/// `handleChatCore({ … })`
pub async fn run(mut a: Ask<'_>) -> Outcome {
    let started = js::now_ms();
    let (provider, model) = (a.provider, a.model);
    if let Some(answer) = nonstream::bypass(&a.body, model, a.client.user_agent(), a.settings.g("ccFilterNaming").t()) {
        return Ok(Reply::bypass(answer));
    }
    let source = source_format(&a.client.path, &a.body);
    let mut p = prepare(&mut a, source).await;
    let connection = a.credentials.g("connectionId").s().to_owned();
    let translated = Arc::new(std::mem::take(&mut p.sent));
    // Between equal formats the client's request itself was changed and sent.
    let client_body = (!a.body.is_null()).then(|| Arc::new(std::mem::take(&mut a.body)));
    let trace_of = |body: &Arc<Value>, sent: &Arc<Value>, stream: bool| {
        let body = client_body.as_ref().unwrap_or(body).clone();
        Trace::new(a.app.live.clone(), provider, model, &connection, a.client, started, body, sent.clone(), stream)
    };
    let trace = trace_of(&translated, &translated, p.upstream_stream);
    trace.begin();
    log::debug("REQUEST", || {
        let count = ["messages", "input", "contents"].iter().map(|k| js::length(translated.g(k))).find(|n| *n > 0).unwrap_or(0);
        format!("{} | {model} | {count} msgs", provider.to_uppercase())
    });
    let route = Route::of(a.credentials.g("providerSpecificData"));
    announce_proxy(&a, &route);
    let ask = |stream: bool| Request { provider, model, body: &translated, stream, credentials: &a.credentials, route: &route, accounts: a.accounts };

    let (request, mut trace) = (ask(p.upstream_stream), trace);
    let answer = match executor::ready(a.app, &request, a.cancel).await {
        Ok(ready) => {
            trace.body = client_body.as_ref().unwrap_or(&ready.seen).clone();
            executor::execute(a.app, &request, &ready, a.cancel).await.map(|up| (up, ready))
        }
        Err(e) => Err(e),
    };
    let (mut response, ready) = match answer {
        Ok(answer) => answer,
        Err(thrown) => {
            trace.end(true);
            return Err(match thrown {
                Thrown::Aborted => {
                    trace.failed(499, "This operation was aborted");
                    trace.stream_line("aborted");
                    aborted()
                }
                Thrown::Failed(e) => {
                    trace.failed(502, &e.message);
                    let message = error::format_provider_error(502, &e.message, e.cause.as_deref());
                    log::red(&format!("[ERROR] {message}"));
                    fail(502, message, &vec![])
                }
            });
        }
    };
    let status = response.status;
    if !response.ok() {
        let text = read(&mut response, a.cancel).await?.unwrap_or_default();
        let used_up = if codex::serves(provider) { codex::used_up(status, &text) } else { None };
        let until = used_up.as_ref().map(|(_, until)| *until);
        let message = match text {
            _ if used_up.is_some() => used_up.map(|(why, _)| why).unwrap_or_default(),
            text if provider == "opencode-zen" => crate::kinds::wire::message_of(status, text),
            text if text.is_empty() => format!("HTTP {status}"),
            text => text,
        };
        let refused = matches!(status, 401 | 403) && !tables::provider(provider).g("noAuth").t();
        let again = if refused { once_more(&a, &request).await } else { None };
        let Some(again) = again else {
            trace.end(true);
            trace_of(&ready.seen, &ready.body, p.upstream_stream).failed(status, &message);
            let shown = error::format_provider_error(status, &message, None);
            log::red(&format!("[ERROR] {shown}"));
            let policy = fallback::check(status as f64, &message.as_str().into(), 0.0, "").content_filter == Some(true);
            log::gateway_error(error::log_class(status, &message, policy), provider, model, &message, status, &connection);
            return Err(Failure { until, ..fail(status, shown, &forwarded(&response.headers)) });
        };
        response = again;
    }

    if p.coerced && p.client_streams {
        let trace = trace_of(&ready.seen, &ready.body, p.upstream_stream);
        let (json, _) = whole(&a, &p, &trace, &mut response).await?;
        trace.stream_line("complete");
        return Ok(Reply::sse(stream::coerced(&json), &vec![]));
    }
    let trace = trace_of(&ready.seen, &ready.body, p.stream);
    if !p.client_streams && (p.forced || p.target == "openai-responses") {
        let kind = response.header("content-type").to_owned();
        let responses = tables::provider(provider).g("format") == "openai-responses";
        if kind.contains("text/event-stream") || (kind.is_empty() && responses) {
            trace.end(false);
            let done = match read(&mut response, a.cancel).await? {
                Ok(text) => {
                    let tools = extract_tool_names(trace.body.g("tools"));
                    nonstream::from_forced_stream(&context(&a, &p, &trace, &tools), &kind, &text)
                }
                Err(e) => {
                    let kind = if responses || p.source == "openai-responses" { "Responses API" } else { "Chat Completions" };
                    log::err(&format!("[ChatCore] {kind} SSE→JSON failed: TypeError: {e}"));
                    None
                }
            };
            let result = match done {
                Some(Ok(r)) => {
                    succeeded(&a);
                    keep(&trace, &r);
                    Ok(Reply::json(200, &r.json))
                }
                Some(Err(e)) => Err(fail(e.status, e.message, &vec![])),
                None => Err(fail(502, "Failed to convert streaming response to JSON", &vec![])),
            };
            trace.stream_line("complete");
            return result;
        }
    }
    if !p.stream {
        let mut result = whole(&a, &p, &trace, &mut response).await;
        if provider == "clinepass" && result.as_ref().is_err_and(|e| jsre!("empty", "i").test(&e.message)) {
            log::warn("RETRY", "clinepass returned empty content, retrying once after 2s");
            tokio::select! {
                () = a.cancel.cancelled() => return Err(aborted()),
                () = tokio::time::sleep(Duration::from_secs(2)) => {}
            }
            let request = Request { accounts: 0, ..ask(false) };
            let again = match executor::ready(a.app, &request, a.cancel).await {
                Ok(ready) => executor::execute(a.app, &request, &ready, a.cancel).await,
                Err(e) => Err(e),
            };
            match again {
                Ok(mut again) if again.ok() => result = whole(&a, &p, &trace, &mut again).await,
                Ok(_) => {}
                Err(Thrown::Failed(e)) => log::warn("RETRY", format!("clinepass retry failed: {e}")),
                Err(Thrown::Aborted) => return Err(aborted()),
            }
        }
        trace.stream_line("complete");
        return result.map(json_reply);
    }
    streamed(&a, p, trace, response).await
}
