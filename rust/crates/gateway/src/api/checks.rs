//! Whether an account or a key works: `providers/[id]/test`,
//! `providers/test-batch`, `providers/validate` and `provider-nodes/validate`.
//!
//! Accounts of providers that stay on Node are tried out there, one by one.

use super::{ok, refuse, Answer, Ask, Stop};
use crate::executor::{self, trim_slash, Upstream};
use crate::http::{Call, Failed, Headers, Redirects, Route};
use crate::kinds::wire::{self, bearer, JSON};
use crate::models::{field, ui_entry};
use crate::state::{blocking, App};
use crate::{auth, aws, bedrock, codex, guard, log, media, tokens};
use futures_util::future::join_all;
use std::sync::Arc;
use std::time::{Duration, Instant};
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::tables::{self, is_anthropic_compatible, is_openai_compatible};
use vr_core::{jsre, obj};
use vr_store::{connections, nodes};

const VERSION: (&str, &str) = ("anthropic-version", "2023-06-01");
const NOT_SUPPORTED: &str = "Provider test not supported";
const BAD_KEY: &str = "Invalid API key";
const HAIKU: &str = "claude-3-haiku-20240307";
/// How long an account may take, and a key somebody just typed in.
const ACCOUNT: u64 = 15;
const KEY: u64 = 8;

/// Which answers mean that the key works.
#[derive(Clone, Copy)]
enum Good {
    /// 200 to 299
    Fine,
    /// All but these: a wrong model is no wrong key.
    AllBut(&'static [u16]),
    /// 200 to 299 and this one.
    FineOr(u16),
}
const NO_ENTRY: Good = Good::AllBut(&[401, 403]);
impl Good {
    fn is(self, status: u16) -> bool {
        let fine = (200..300).contains(&status);
        match self {
            Good::Fine => fine,
            Good::AllBut(bad) => !bad.contains(&status),
            Good::FineOr(also) => fine || status == also,
        }
    }
}

/// A question that shows whether a key works.
struct Probe {
    url: String,
    headers: Headers,
    body: Option<Value>,
    seconds: Option<u64>,
    good: Good,
    /// What to say when it does not.
    wrong: fn(u16) -> String,
}
impl Probe {
    fn get(url: impl Into<String>, headers: &[(&str, &str)]) -> Self {
        Probe { url: url.into(), headers: wire::headers(headers, &NULL), body: None, seconds: None, good: Good::Fine, wrong: |_| BAD_KEY.into() }
    }
    fn post(url: impl Into<String>, headers: &[(&str, &str)], body: Value) -> Self {
        Probe { body: Some(body), good: NO_ENTRY, ..Self::get(url, headers) }
    }
    fn with(self, key: &str) -> Self {
        self.head("authorization", &bearer(key))
    }
    fn head(mut self, name: &str, value: &str) -> Self {
        crate::http::set(&mut self.headers, name, value);
        self
    }
    fn good(self, good: Good) -> Self {
        Probe { good, ..self }
    }
    fn wrong(self, wrong: fn(u16) -> String) -> Self {
        Probe { wrong, ..self }
    }
    fn within(self, seconds: u64) -> Self {
        Probe { seconds: Some(seconds), ..self }
    }

    async fn send(&self, app: &App, route: &Route) -> Result<Upstream, Failed> {
        let mut call = Call::get(&self.url, self.headers.clone(), route);
        if let Some(body) = &self.body {
            (call.method, call.body) = (reqwest::Method::POST, Some(wire::text(body)));
        }
        let asked = wire::send(app, call);
        match self.seconds {
            Some(s) => tokio::time::timeout(Duration::from_secs(s), asked).await.unwrap_or_else(|_| Err(Failed::new("The operation was aborted due to timeout"))),
            None => asked.await,
        }
    }
    async fn ask(&self, app: &App, route: &Route) -> Verdict {
        match self.send(app, route).await {
            Ok(up) if self.good.is(up.status) => Verdict::fine(),
            Ok(up) => Verdict::bad((self.wrong)(up.status)),
            Err(e) => Verdict::bad(e.message),
        }
    }
}
/// `{ messages: [{ role: "user", content }] }`
fn says(text: &str) -> Value {
    js::parse(&format!(r#"[{{"role":"user","content":"{text}"}}]"#)).unwrap_or_default()
}
/// `{ model, max_tokens: 1, messages }`
fn short(model: Option<&str>, text: &str) -> Value {
    let mut out = js::empty();
    out.set_opt("model", model.map(Value::from));
    js::spread(&out, &obj! { "max_tokens": 1, "messages": says(text) })
}
/// `{ model, messages, max_tokens: 1 }`
fn brief(model: Option<&str>, text: &str) -> Value {
    let mut out = js::empty();
    out.set_opt("model", model.map(Value::from));
    js::spread(&out, &obj! { "messages": says(text), "max_tokens": 1 })
}
fn rejected(status: u16) -> bool {
    matches!(status, 401 | 403)
}

struct Verdict {
    valid: bool,
    error: Option<String>,
    /// New tokens, when the old ones had to be renewed. Node forgets them when
    /// the account does not work all the same, and with them the only way to
    /// renew it once more.
    new: Option<Value>,
    refreshed: bool,
}
impl Verdict {
    fn fine() -> Self {
        Verdict { valid: true, error: None, new: None, refreshed: false }
    }
    fn bad(why: impl Into<String>) -> Self {
        Verdict { valid: false, error: Some(why.into()), new: None, refreshed: false }
    }
    fn error(&self) -> Value {
        self.error.clone().map_or(Value::Null, Value::from)
    }
}
/// A question to ask, or an answer that needs none.
enum Plan {
    Ask(Probe),
    Aws,
    Known(Verdict),
}
impl Plan {
    async fn run(self, app: &App, account: &Value, route: &Route) -> Verdict {
        match self {
            Plan::Ask(probe) => probe.ask(app, route).await,
            Plan::Aws => aws_keys(app, account, route).await,
            Plan::Known(verdict) => verdict,
        }
    }
}
fn unsupported() -> Plan {
    Plan::Known(Verdict::bad(NOT_SUPPORTED))
}

/// `probeBedrockCredentials(credentials, fetch)`
async fn aws_keys(app: &App, account: &Value, route: &Route) -> Verdict {
    let made = match bedrock::probe(account).await {
        Ok(made) => made,
        Err(e) => return Verdict::bad(e.message),
    };
    let mut call = Call::get(&made.0, made.1, route);
    call.redirects = Redirects::Fail;
    let mut up = match tokio::time::timeout(Duration::from_secs(8), wire::send(app, call)).await {
        Err(_) => return Verdict::bad("AWS credential probe timed out"),
        Ok(Err(e)) => return Verdict::bad(e.message),
        Ok(Ok(up)) => up,
    };
    let kind = up.header("x-amzn-errortype").split(':').next().unwrap_or_default().to_owned();
    if up.ok() || kind == "AccessDeniedException" {
        return Verdict::fine();
    }
    let said = up.json().await.unwrap_or_default();
    let kind = if kind.is_empty() { format!("HTTP {}", up.status) } else { kind };
    let more = Some(said.g("message")).filter(|m| m.t()).map_or(String::new(), |m| format!(": {}", js::to_string(m)));
    Verdict::bad(format!("AWS rejected the credentials ({kind}){more}"))
}
/// Whether Node has to find out about AWS keys.
fn aws_in_node(account: &Value) -> bool {
    account.g("providerSpecificData").g("profile").t() && !aws::is_readable()
}

fn is_aws(provider: &str) -> bool {
    ui_entry(provider).g("credentialForm") == "aws"
}
/// An address the user gave; anything but a text is for Node.
fn own_base(account: &Value) -> Result<&str, Stop> {
    super::stored_text(account.g("providerSpecificData"), "baseUrl")
}
fn without_messages(base: &str) -> &str {
    let base = trim_slash(base);
    base.strip_suffix("/messages").unwrap_or(base)
}
/// `` `…/accounts/${accountId}/…` ``
fn cloudflare(key: &str, psd: &Value) -> Plan {
    let account = psd.g("accountId");
    if !account.t() {
        return Plan::Known(Verdict::bad("Missing Account ID"));
    }
    let url = format!("https://api.cloudflare.com/client/v4/accounts/{}/ai/v1/chat/completions", js::to_string(account));
    let probe = Probe::post(url, &[JSON], brief(tables::default_model("cloudflare-ai"), "test")).with(key);
    Plan::Ask(probe.good(Good::AllBut(&[401, 403, 404])).wrong(|_| "Invalid API token or Account ID".into()))
}
fn azure(key: &str, psd: &Value, most: &str) -> Result<Plan, Stop> {
    let or = |k: &str, usual: &str| js::to_string(js::or(psd.g(k), &usual.into()));
    let (place, version) = (or("deployment", "gpt-4"), or("apiVersion", "2024-10-01-preview"));
    let url = format!("{}/openai/deployments/{place}/chat/completions?api-version={version}", trim_slash(super::stored_text(psd, "azureEndpoint")?));
    let mut probe = Probe::post(url, &[("api-key", key), JSON], obj! { "messages": says("test") }).wrong(|_| "Invalid API key or Azure configuration".into());
    if let Some(body) = &mut probe.body {
        body.set(most, 1);
    }
    if psd.g("organization").t() {
        probe = probe.head("OpenAI-Organization", &js::to_string(psd.g("organization")));
    }
    Ok(Plan::Ask(probe))
}
fn nous(key: &str) -> Probe {
    let mut body = brief(Some("poolside/laguna-xs-2.1:free"), "ping");
    body.set("stream", false);
    let wrong = |status| if rejected(status) { "Invalid or inactive API key".into() } else { format!("Unable to verify API key (Nous returned {status})") };
    Probe::post("https://inference-api.nousresearch.com/v1/chat/completions", &[JSON], body).with(key).good(Good::Fine).wrong(wrong).within(KEY)
}
fn opencode_go(key: &str) -> Probe {
    let mut body = brief(tables::default_model("opencode-go"), "ping");
    body.set("stream", false);
    Probe::post("https://opencode.ai/inference/go/openai/v1/chat/completions", &[JSON], body).with(key)
}
/// The way Anthropic's own API is asked.
fn claude_like(url: &str, key: &str, model: &str) -> Probe {
    Probe::post(url, &[("x-api-key", key), VERSION, JSON], short(Some(model), "test"))
}
fn kimchi(key: &str) -> Probe {
    Probe::get("https://api.cast.ai/v1/llm/openai/supported-providers", &[("accept", "application/json")]).with(key)
}

// ── an account ──────────────────────────────────────────────────────────────

/// `testApiKeyConnection(connection)`
fn plan(c: &Value) -> Result<Plan, Stop> {
    let (provider, key) = (c.g("provider").s(), js::opt_to_string(c.opt("apiKey")));
    let (key, psd) = (key.as_str(), c.g("providerSpecificData"));
    let base_url = tables::provider(provider).g("baseUrl").s();
    if is_openai_compatible(provider) || is_anthropic_compatible(provider) {
        let base = own_base(c)?;
        if base.is_empty() {
            return Ok(Plan::Known(Verdict::bad("Missing base URL")));
        }
        let probe = if is_openai_compatible(provider) {
            Probe::get(format!("{}/models", trim_slash(base)), &[]).with(key)
        } else {
            claude_like(&format!("{}/v1/messages", without_messages(base)), key, c.g("defaultModel").nes().unwrap_or(HAIKU)).with(key)
        };
        return Ok(Plan::Ask(probe.wrong(|_| "Invalid API key or base URL".into()).within(ACCOUNT)));
    }
    if is_aws(provider) {
        return Ok(Plan::Aws);
    }
    let models = |url: &str| Probe::get(url, &[]).with(key);
    let probe = match provider {
        "cloudflare-ai" | "azure" => {
            let plan = if provider == "azure" { azure(key, psd, "max_completion_tokens")? } else { cloudflare(key, psd) };
            return Ok(if let Plan::Ask(probe) = plan { Plan::Ask(probe.within(ACCOUNT)) } else { plan });
        }
        "openai" => models("https://api.openai.com/v1/models"),
        "vercel-ai-gateway" => models("https://ai-gateway.vercel.sh/v1/models"),
        "anthropic" => claude_like("https://api.anthropic.com/v1/messages", key, HAIKU).good(Good::AllBut(&[401])),
        "gemini" => Probe::get(format!("https://generativelanguage.googleapis.com/v1/models?key={key}"), &[]),
        "openrouter" => models("https://openrouter.ai/api/v1/auth/key"),
        "nous" => return Ok(Plan::Ask(nous(key))),
        "glm" => claude_like(base_url, key, "glm-4.7"),
        "minimax" | "minimax-cn" => claude_like(base_url, key, "minimax-m2"),
        "kimi" => claude_like(base_url, key, "kimi-latest"),
        "glm-cn" => Probe::post(base_url, &[JSON], short(Some("glm-4.7"), "test")).with(key),
        "alicode" | "alicode-intl" | "alims-intl" | "volcengine-ark" | "byteplus" => Probe::post(base_url, &[JSON], short(tables::default_model(provider), "test")).with(key),
        "perplexity" => models("https://api.perplexity.ai/v1/models"),
        "deepseek" | "groq" | "mistral" | "xai" | "nvidia" | "together" | "fireworks" | "cerebras" | "cohere" | "nebius" | "siliconflow" | "hyperbolic" | "tokenharbor"
        | "dahl" | "atria" | "agnes" | "bai" | "muse" | "runcrate" | "synthetic" | "assemblyai" | "nanobanana" | "chutes" => models(tables::provider(provider).g("validateUrl").s()),
        "ollama" => return Ok(Plan::Ask(models("https://ollama.com/api/tags"))),
        "ollama-local" => return Ok(Plan::Ask(Probe::get(format!("{}/api/tags", executor::ollama_host(c)), &[]))),
        "deepgram" => Probe::get("https://api.deepgram.com/v1/projects", &[("authorization", &format!("Token {key}"))]),
        "fal-ai" => Probe::get("https://api.fal.ai/v1/models?limit=1", &[("authorization", &format!("Key {key}"))]).good(NO_ENTRY),
        "opencode-go" => opencode_go(key),
        "xiaomi-mimo" | "xiaomi-tokenplan" | "blackbox" => models(&base_url.replace("/chat/completions", "/models")),
        "llm7" => models(&format!("{}/models", trim_slash(Some(own_base(c)?).filter(|b| !b.is_empty()).unwrap_or("https://api.llm7.io/v1")))).wrong(|_| "Invalid API key or base URL".into()),
        "sensenova" | "sensenova-intl" => models(tables::provider(provider).g("validateUrl").s()).head("accept", "application/json").wrong(|status| if rejected(status) { BAD_KEY.into() } else { format!("SenseNova API error ({status})") }),
        "kimchi" => kimchi(key),
        _ => return Ok(unsupported()),
    };
    Ok(Plan::Ask(probe.within(ACCOUNT)))
}

/// `OAUTH_TEST_CONFIG[provider]`, for the providers served here.
fn signed_in(provider: &str, token: &str) -> Option<Probe> {
    let look = |url: &str| Probe::get(url, &[]).with(token);
    let probe = match provider {
        "codex" => {
            let body = obj! { "model": "gpt-5.3-codex", "input": js::parse("[]").unwrap_or_default(), "stream": false, "store": false };
            let probe = Probe::post("https://chatgpt.com/backend-api/codex/responses", &[JSON, ("originator", codex::NAME)], body);
            probe.with(token).good(Good::FineOr(400))
        }
        "kilocode" => look("https://api.kilo.ai/api/profile"),
        "gitlab" => look("https://gitlab.com/api/v4/user"),
        "cline" => cline(token),
        "kimchi" => kimchi(token),
        "muse" => look("https://api.meta.ai/v1/models").head("x-api-version", "1.0.0"),
        "nous" => nous(token),
        _ => return None,
    };
    let wrong = |status| match status {
        401 => "Token invalid or revoked".into(),
        403 => "Access denied".into(),
        _ => format!("API returned {status}"),
    };
    Some(probe.wrong(wrong).within(ACCOUNT))
}
fn cline(token: &str) -> Probe {
    let mut headers = wire::headers(&[("accept", "application/json")], &NULL);
    executor::hook("clineHeaders", &mut headers, &obj! { "accessToken": token });
    Probe { headers, ..Probe::get("https://api.cline.bot/api/v1/users/me", &[]) }
}

/// `testOAuthConnection(connection)`
async fn account(app: &App, c: &Value, route: &Route) -> Verdict {
    let provider = c.g("provider").s();
    let is_kimi = matches!(provider, "kimi" | "kimi-coding");
    if !is_kimi && signed_in(provider, "").is_none() {
        return Verdict::bad(NOT_SUPPORTED);
    }
    if !c.g("accessToken").t() {
        return Verdict::bad("No access token");
    }
    let has_key = provider == "nous";
    let token_of = |from: &Value| js::opt_to_string(Some(js::or(if has_key { from.g("apiKey") } else { &NULL }, from.g("accessToken"))).filter(|v| v.t()));
    let can_renew = c.g("refreshToken").t() && matches!(provider, "codex" | "cline" | "nous");
    let is_over = tokens::is_due(provider, c);
    let (mut token, mut new) = (token_of(c), None);
    if is_over && (can_renew || is_kimi && c.g("refreshToken").t()) {
        // Node knows no way to renew Kimi here.
        let Some(found) = (if can_renew { renew(app, provider, c).await } else { None }) else { return Verdict::bad("Token expired and refresh failed") };
        token = token_of(&found);
        new = Some(found);
    }
    if is_kimi {
        return if is_over { Verdict::bad("Token expired") } else { Verdict::fine() };
    }
    let Some(probe) = signed_in(provider, &token) else { return Verdict::bad(NOT_SUPPORTED) };
    let mut up = match probe.send(app, route).await {
        Ok(up) => up,
        Err(e) => return Verdict { refreshed: new.is_some(), new, ..Verdict::bad(e.message) },
    };
    if up.status == 401 && new.is_none() && can_renew {
        let lost = |new| Verdict { new, ..Verdict::bad("Token invalid or revoked") };
        let Some(found) = renew(app, provider, c).await else { return lost(None) };
        if provider == "cline" && !found.g("accessToken").t() {
            return lost(None);
        }
        let Some(again) = signed_in(provider, &token_of(&found)) else { return lost(None) };
        up = match again.send(app, route).await {
            Ok(up) => up,
            Err(e) => return Verdict { new: Some(found), ..Verdict::bad(e.message) },
        };
        if !probe.good.is(up.status) && provider != "cline" {
            return lost(Some(found));
        }
        new = Some(found);
    }
    let verdict = if probe.good.is(up.status) { Verdict::fine() } else { Verdict::bad((probe.wrong)(up.status)) };
    Verdict { refreshed: new.is_some(), new, ..verdict }
}
/// `refreshProviderCredentials(provider, connection)`: what there is to store.
async fn renew(app: &App, provider: &str, c: &Value) -> Option<Value> {
    let mut with_id = c.clone();
    with_id.set("connectionId", c.g("id").clone());
    let found = tokens::renew(app, provider, &with_id).await;
    if found.is_null() || found.g("error").t() {
        return Some(found).filter(|f| !f.is_null());
    }
    let mut out = js::empty();
    for k in ["accessToken", "apiKey", "refreshToken", "idToken"] {
        let old = if matches!(k, "refreshToken" | "idToken") { c.opt(k) } else { None };
        out.set_opt(k, found.opt(k).or(old).filter(|v| v.t()).cloned());
    }
    if found.g("expiresIn").t() {
        out.set("expiresIn", found.g("expiresIn").clone());
        out.set_opt("expiresAt", tokens::ends_at(found.g("expiresIn")).map(Value::from));
    } else if found.g("expiresAt").t() {
        out.set("expiresAt", found.g("expiresAt").clone());
    }
    if let Some(own) = found.opt("providerSpecificData") {
        out.set("providerSpecificData", js::spread(c.g("providerSpecificData"), own));
    }
    if provider != "cline" {
        out.set("lastRefreshAt", js::iso_now());
    }
    Some(out)
}

/// `testSingleConnection(id)` and how many milliseconds it took. `Err`: Node
/// has to find out.
async fn try_out(app: &App, c: &Value) -> Result<(Verdict, i64), Stop> {
    let provider = c.g("provider").s();
    if executor::is_in_node(provider) || (is_aws(provider) && aws_in_node(c)) {
        return Err(Stop::Node);
    }
    let by_key = c.g("authType") == "apikey" || c.g("authType") == "cookie";
    let plan = if by_key { Some(plan(c)?) } else { None };
    let id = c.g("id").s();
    let keep = |update: &Value| blocking(|| connections::update(&app.db, id, update)).map(drop);

    let way = blocking(|| app.proxies.resolve(&app.db, c.g("providerSpecificData"), "", &[]));
    let mut route = Route { strict: false, pool: None, ..Route::of(&way) };
    if !route.relay.is_empty() {
        route = Route { relay: route.relay, ..Route::default() };
    } else if route.enabled && !route.url.is_empty() {
        let tried = super::probe::test(app, &route.url.as_str().into(), &NULL, &NULL).await;
        if !tried.g("ok").t() {
            let why = tried.g("error").nes().map_or_else(|| format!("Proxy test failed with status {}", js::to_string(tried.g("status"))), str::to_owned);
            keep(&obj! { "testStatus": "error", "lastError": why.as_str(), "lastErrorAt": js::iso_now() })?;
            return Ok((Verdict::bad(why), 0));
        }
    }
    let begun = Instant::now();
    let verdict = match plan {
        Some(plan) => plan.run(app, c, &route).await,
        None => account(app, c, &route).await,
    };
    let took = begun.elapsed().as_millis() as i64;
    let mut update = obj! {
        "testStatus": if verdict.valid { "active" } else { "error" }, "lastError": verdict.error(),
        "lastErrorAt": if verdict.valid { Value::Null } else { js::iso_now().into() },
    };
    for k in ["accessToken", "refreshToken", "apiKey", "idToken", "lastRefreshAt", "expiresIn", "expiresAt", "providerSpecificData"] {
        update.set_opt(k, verdict.new.as_ref().and_then(|n| n.opt(k)).filter(|v| v.t()).cloned());
    }
    keep(&update)?;
    Ok((verdict, took))
}

pub async fn one(ask: &Ask<'_>) -> Answer {
    let Some(c) = connections::get(&ask.app.db, &ask.id)? else { return refuse(404, "Connection not found") };
    let (verdict, _) = try_out(ask.app, &c).await?;
    ok(&obj! { "valid": verdict.valid, "error": verdict.error(), "refreshed": verdict.refreshed })
}

/// `getAuthGroup(provider, connection)`
fn group(c: &Value) -> &str {
    let is_free = ui_entry(c.g("provider").s()).g("category") == "free";
    match c.g("authType").s() {
        "oauth" if is_free => "free",
        "" => match (ui_entry(c.g("provider").s()).g("category").s(), c.g("provider").s()) {
            ("free", _) => "free",
            ("oauth", _) => "oauth",
            ("apikey", _) => "apikey",
            (_, p) if is_openai_compatible(p) || is_anthropic_compatible(p) => "compatible",
            _ => "apikey",
        },
        own => own,
    }
}
pub async fn many(ask: &Ask<'_>) -> Answer {
    let (app, mode, provider) = (ask.app, ask.body.g("mode"), ask.body.g("providerId"));
    if !mode.t() {
        return refuse(400, "mode is required");
    }
    let all = connections::list(&app.db, None, Some(true))?;
    let own_server = |c: &Value| is_openai_compatible(c.g("provider").s()) || is_anthropic_compatible(c.g("provider").s());
    let chosen: Vec<Value> = match mode.s() {
        "provider" if provider.t() => all.into_iter().filter(|c| c.g("provider") == provider).collect(),
        name @ ("oauth" | "free" | "apikey") => all.into_iter().filter(|c| group(c) == name).collect(),
        "compatible" => all.into_iter().filter(own_server).collect(),
        "all" => all,
        _ => return refuse(400, "Invalid mode. Use: provider, oauth, free, apikey, compatible, all"),
    };
    let results = join_all(chosen.iter().map(|c| result(app, c))).await;
    let passed = results.iter().filter(|r| r.g("valid").t()).count();
    let summary = obj! { "total": results.len(), "passed": passed, "failed": results.len() - passed };
    let mut out = obj! { "mode": mode.clone(), "providerId": js::or(provider, &NULL).clone(), "results": results };
    if chosen.is_empty() {
        out.set("summary", summary);
        out.set("testedAt", js::iso_now());
    } else {
        out.set("testedAt", js::iso_now());
        out.set("summary", summary);
    }
    ok(&out)
}
async fn result(app: &Arc<App>, c: &Value) -> Value {
    let (valid, error, took) = match try_out(app, c).await {
        Ok((v, took)) => (v.valid, v.error(), took),
        Err(_) => {
            let begun = Instant::now();
            let path = format!("/api/providers/{}/test", js::encode_uri_component(c.g("id").s()));
            let said = app.node.ask("POST", &path, &js::empty(), auth::cli_token(&app.data_dir)).await.map_or(Value::Null, |(_, said)| said);
            let error = if said.is_null() { "Test failed".into() } else { js::or(said.g("error"), &NULL).clone() };
            (said.g("valid").t(), error, begun.elapsed().as_millis() as i64)
        }
    };
    obj! {
        "provider": c.g("provider").clone(), "connectionId": c.g("id").clone(),
        "connectionName": [c.g("name"), c.g("email")].into_iter().find(|v| v.t()).unwrap_or(c.g("provider")).clone(),
        "authType": group_shown(c), "valid": valid, "latencyMs": took, "error": error, "diagnosis": Value::Null, "statusCode": Value::Null, "testedAt": js::iso_now(),
    }
}
fn group_shown(c: &Value) -> Value {
    if c.g("authType").t() { c.g("authType").clone() } else { group(c).into() }
}

// ── a key ───────────────────────────────────────────────────────────────────

/// `probeWebProvider(provider, apiKey)`: search and page fetching.
fn web(provider: &str, key: &str) -> Option<Plan> {
    let entry = ui_entry(provider);
    let kinds = field(entry, "serviceKinds").arr();
    if kinds.is_empty() || !kinds.iter().all(|k| k == "webSearch" || k == "webFetch") {
        return None;
    }
    let config = js::or(field(entry, "searchConfig"), field(entry, "fetchConfig"));
    if !config.t() {
        return None;
    }
    if config.g("authType") == "none" {
        return Some(Plan::Known(Verdict::fine()));
    }
    let mut url = js::or(config.g("validateUrl"), config.g("baseUrl")).s().to_owned();
    let mut head = vec![JSON];
    let bearer = bearer(key);
    match config.g("authHeader").s() {
        "bearer" => head.push(("authorization", &bearer)),
        name @ ("x-api-key" | "x-subscription-token") => head.push((name, key)),
        "key" => url.push_str(&format!("?key={}&q=ping&cx=test", js::encode_uri_component(key))),
        "api_key" => url.push_str(&format!("?api_key={}&q=ping&engine=google", js::encode_uri_component(key))),
        _ => {}
    }
    let probe = if config.g("method") != "POST" {
        Probe::get(url, &head)
    } else if provider == "exa" {
        Probe::post(url, &head, obj! { "query": "ping", "type": "instant", "numResults": 1, "contents": obj! { "highlights": true } })
    } else {
        Probe::post(url, &head, obj! { "query": "ping", "q": "ping", "url": "https://example.com" })
    };
    Some(Plan::Ask(probe.good(Good::AllBut(&[401, 402, 403, 429])).within(KEY)))
}
/// `probeMediaProvider(provider, apiKey)`: pictures, speech and the like.
fn media(provider: &str, key: &str) -> Option<Plan> {
    let entry = ui_entry(provider);
    let kinds = field(entry, "serviceKinds").arr();
    let known = ["tts", "embedding", "stt", "image", "video", "music", "imageToText"];
    if kinds.is_empty() || !kinds.iter().all(|k| known.contains(&k.s())) {
        return None;
    }
    let config = ["ttsConfig", "sttConfig", "embeddingConfig", "imageConfig", "videoConfig", "musicConfig"].into_iter().map(|k| field(entry, k)).find(|c| c.t());
    let fine = || Some(Plan::Known(Verdict::fine()));
    let Some(config) = config else { return fine() };
    if entry.g("noAuth").t() || config.g("authType") == "none" || matches!(config.g("authHeader").s(), "playht" | "aws-sigv4") {
        return fine();
    }
    let (name, value) = match config.g("authHeader").s() {
        "bearer" => ("authorization", bearer(key)),
        "key" => ("authorization", format!("Key {key}")),
        "token" => ("authorization", format!("Token {key}")),
        "basic" => ("authorization", format!("Basic {key}")),
        name @ ("x-api-key" | "x-key" | "xi-api-key") => (name, key.to_owned()),
        _ => return None,
    };
    let url = config.g("baseUrl").s();
    let mut probe = if config.g("method") == "GET" {
        Probe::get(url, &[JSON])
    } else {
        let model = tables::default_model(provider).unwrap_or("test");
        Probe::post(url, &[JSON], obj! { "input": "ping", "text": "ping", "prompt": "ping", "model": model })
    };
    for (k, v) in config.g("extraHeaders").as_object().into_iter().flatten() {
        probe = probe.head(k, &js::to_string(v));
    }
    Some(Plan::Ask(probe.head(name, &value).good(NO_ENTRY).within(KEY)))
}

pub async fn key(ask: &Ask<'_>) -> Answer {
    let (app, body) = (ask.app, &ask.body);
    let provider = super::accounts::provider_id(super::text(body, "provider")?)?;
    let provider = provider.as_str();
    let (given, psd) = (body.g("apiKey"), body.g("providerSpecificData"));
    if !(given.is_null() || given.is_string()) || !(psd.is_null() || psd.is_object()) {
        return Err(Stop::Node);
    }
    let entry = ui_entry(provider);
    let instead = entry.g("apiKeyOptionalWith").nes().is_some_and(|k| psd.g(k).t());
    if provider.is_empty() || (!given.t() && provider != "ollama-local" && !entry.g("noAuth").t() && !instead) {
        return refuse(400, "Provider and API key required");
    }
    if executor::is_in_node(provider) || (is_aws(provider) && aws_in_node(body)) {
        return Err(Stop::Node);
    }
    let key = js::opt_to_string(body.opt("apiKey"));
    let key = key.as_str();
    let verdict = |valid: bool, error: Option<&str>| ok(&obj! { "valid": valid, "error": if valid { Value::Null } else { error.unwrap_or(BAD_KEY).into() } });

    if let Some(kind) = super::accounts::own_kind(provider) {
        let Some(node) = nodes::get(&app.db, provider)? else { return refuse(404, format!("{kind} node not found")) };
        let base = super::stored_text(&node, "baseUrl")?;
        let asked = own_server(app, provider, base, key, &node).await;
        return match asked {
            // A custom server for embeddings says no more than this.
            Ok(None) => ok(&obj! { "valid": true }),
            Ok(Some(valid)) => verdict(valid, None),
            Err(e) => verdict(false, Some(&e.message)),
        };
    }
    let direct = Route::default();
    let plan = match provider {
        "cloudflare-ai" => match cloudflare(key, psd) {
            Plan::Known(v) => return ok(&obj! { "valid": false, "error": v.error() }),
            plan => plan,
        },
        "azure" => azure(key, psd, "max_tokens")?,
        _ if is_aws(provider) => Plan::Aws,
        _ => match web(provider, key).or_else(|| media(provider, key)) {
            Some(plan) => plan,
            None => match named(provider, key, psd) {
                Some(plan) => plan,
                None => return other(app, provider, key).await,
            },
        },
    };
    let found = plan.run(app, body, &direct).await;
    verdict(found.valid, found.error.as_deref())
}
/// The user's own servers. `None`: a server for embeddings lists its models.
async fn own_server(app: &App, provider: &str, base: &str, key: &str, node: &Value) -> Result<Option<bool>, Failed> {
    let direct = Route::default();
    if is_anthropic_compatible(provider) {
        let url = format!("{}/v1/messages", without_messages(js::trim(base)));
        let probe = claude_like(&url, key, node.g("defaultModel").nes().unwrap_or(HAIKU)).with(key);
        return Ok(Some(probe.good.is(probe.send(app, &direct).await?.status)));
    }
    let base = trim_slash(base);
    let list = Probe::get(format!("{base}/models"), &[]).with(key).send(app, &direct).await?;
    if is_openai_compatible(provider) || rejected(list.status) {
        return Ok(Some(list.ok()));
    }
    if list.ok() {
        return Ok(None);
    }
    let probe = Probe::post(format!("{base}/embeddings"), &[JSON], obj! { "model": "test", "input": "ping" }).with(key);
    Ok(Some(probe.good.is(probe.send(app, &direct).await?.status)))
}
/// Providers that are asked in a way of their own.
fn named(provider: &str, key: &str, psd: &Value) -> Option<Plan> {
    let config = tables::provider(provider);
    let base_url = config.g("baseUrl").s();
    let models = |url: &str| if key.is_empty() || key == "undefined" || key == "null" { Probe::get(url, &[]) } else { Probe::get(url, &[]).with(key) };
    let listed = |url: &str| models(url).within(KEY);
    let probe = match provider {
        "fal-ai" => {
            let wrong = |status| if rejected(status) { BAD_KEY.into() } else { format!("Unable to verify API key (Fal returned {status})") };
            Probe::get("https://api.fal.ai/v1/models?limit=1", &[("authorization", &format!("Key {key}"))]).wrong(wrong).within(KEY)
        }
        "openai" => models("https://api.openai.com/v1/models"),
        "vercel-ai-gateway" => models("https://ai-gateway.vercel.sh/v1/models"),
        "openrouter" => models("https://openrouter.ai/api/v1/models"),
        "anthropic" => claude_like("https://api.anthropic.com/v1/messages", key, HAIKU).good(Good::AllBut(&[401])),
        "gemini" => Probe::get(format!("https://generativelanguage.googleapis.com/v1/models?key={key}"), &[]),
        "nous" => nous(key),
        "glm-cn" | "alicode" | "alicode-intl" | "alims-intl" | "volcengine-ark" | "byteplus" => Probe::post(base_url, &[JSON], short(tables::default_model(provider), "test")).with(key),
        "glm" | "kimi" | "minimax" | "minimax-cn" => {
            let probe = claude_like(base_url, key, tables::default_model(provider).unwrap_or("claude-sonnet-4-20250514"));
            config.g("headers").as_object().into_iter().flatten().fold(probe, |p, (k, v)| p.head(k, v.s()))
        }
        "xai" => listed(config.g("validateUrl").s()).good(Good::AllBut(&[])),
        "deepseek" | "groq" | "mistral" | "perplexity" | "together" | "fireworks" | "cerebras" | "cohere" | "nebius" | "siliconflow" | "hyperbolic" | "ollama" | "assemblyai"
        | "nanobanana" | "chutes" | "runcrate" | "synthetic" | "xiaomi-mimo" | "nvidia" => listed(config.g("validateUrl").s()),
        "ollama-local" => listed(&format!("{}/api/tags", executor::ollama_host(&obj! { "providerSpecificData": psd.clone() }))),
        "xiaomi-tokenplan" => listed(&format!("{}/models", executor::token_plan(&obj! { "providerSpecificData": psd.clone() }))).good(Good::AllBut(&[401])),
        "kimchi" => listed(tables::registry_entry("kimchi").g("oauth").g("modelsUrl").s()),
        "opencode-go" => opencode_go(key),
        "deepgram" => Probe::get("https://api.deepgram.com/v1/projects", &[("authorization", &format!("Token {key}"))]),
        "blackbox" => Probe::post("https://api.blackbox.ai/v1/chat/completions", &[JSON], brief(Some(&tables::model_upstream_id("blackbox", "gpt-5.4", &NULL)), "test")).with(key).good(Good::FineOr(400)),
        "vertex" | "vertex-partner" => {
            let account = js::parse(key).ok().filter(|a| a.g("type") == "service_account");
            if let Some(a) = account {
                let whole = ["client_email", "private_key", "project_id"].iter().all(|k| a.g(k).t());
                return Some(Plan::Known(if whole { Verdict::fine() } else { Verdict::bad(BAD_KEY) }));
            }
            let url = format!("https://aiplatform.googleapis.com/v1/publishers/google/models/__probe__:generateContent?key={key}");
            Probe::post(url, &[JSON], js::empty())
        }
        _ => return None,
    };
    Some(Plan::Ask(if provider == "xai" { probe.good(Good::FineOr(403)) } else { probe }))
}
/// All others: their list of models, and when that says nothing, a word of chat.
async fn other(app: &App, provider: &str, key: &str) -> Answer {
    let config = tables::provider(provider);
    let Some(base) = config.g("baseUrl").nes() else { return refuse(400, "Provider validation not supported") };
    if config.g("noAuth").t() {
        return ok(&obj! { "valid": true, "error": Value::Null });
    }
    let direct = Route::default();
    let auth = config.g("auth");
    let (name, value) = match auth.g("header").nes() {
        Some(name) if auth.g("scheme") != "bearer" => (name, key.to_owned()),
        name => (name.unwrap_or("Authorization"), bearer(key)),
    };
    let dress = |mut probe: Probe| {
        for (k, v) in config.g("headers").as_object().into_iter().flatten() {
            probe = probe.head(k, &js::to_string(v));
        }
        probe.head(name, &value)
    };
    let list = dress(Probe::get(validate_url(config).unwrap_or_default(), &[JSON])).within(KEY).send(app, &direct).await;
    let known = match list {
        Ok(up) if rejected(up.status) => Some(false),
        Ok(up) if up.ok() => Some(true),
        _ => None,
    };
    let (valid, error) = match known {
        Some(valid) => (valid, None),
        None => match dress(Probe::post(base, &[JSON], brief(Some(tables::default_model(provider).unwrap_or("test")), "ping"))).within(10).send(app, &direct).await {
            Ok(up) => (!rejected(up.status), None),
            Err(e) => (false, Some(e.message)),
        },
    };
    ok(&obj! { "valid": valid, "error": if valid { Value::Null } else { error.unwrap_or_else(|| BAD_KEY.into()).into() } })
}
/// `deriveValidateUrl(config)`
pub fn validate_url(config: &Value) -> Option<String> {
    let base = config.g("baseUrl").nes()?;
    if let Some(own) = config.g("validateUrl").nes() {
        return Some(own.to_owned());
    }
    let base = ["/chat/completions", "/messages", "/chatbot"].iter().find_map(|s| base.strip_suffix(s)).unwrap_or(base);
    Some(format!("{base}/models"))
}

// ── a server of the user's own ──────────────────────────────────────────────

const LATE: &str = "Request timeout";
/// Asks a server the user named. One on the internet only, unless the user sits
/// at this computer.
async fn visit(ask: &Ask<'_>, probe: Probe) -> Result<Upstream, Failed> {
    let app = ask.app;
    let work = async {
        if guard::is_local(&ask.headers) {
            return probe.send(app, &Route::default()).await;
        }
        let headers = probe.headers.iter().map(|(k, v)| (k.to_lowercase(), v.clone())).collect();
        media::guarded_fetch(&app.http, &probe.url, headers, probe.body.as_ref().map(wire::text)).await.map(|r| Upstream::new(r, &probe.url))
    };
    tokio::time::timeout(Duration::from_secs(10), work).await.unwrap_or_else(|_| Err(Failed::new(LATE)))
}
/// `getErrorMessage(error)`
fn in_words(e: &Failed) -> String {
    let code = e.cause.as_deref().and_then(|c| c.split_once(": ")).map(|(code, _)| code).unwrap_or_default();
    match code {
        "ECONNREFUSED" => "Connection refused - provider node offline or unreachable".into(),
        "ENOTFOUND" => "DNS lookup failed - invalid domain or network issue".into(),
        "ETIMEDOUT" => "Connection timeout - provider node too slow".into(),
        _ if e.message.contains("timeout") => "Request timeout (>10s) - provider node not responding".into(),
        "CERT_HAS_EXPIRED" => "SSL certificate expired".into(),
        "UNABLE_TO_VERIFY_LEAF_SIGNATURE" => "SSL certificate verification failed".into(),
        code if jsre!("^[A-Z][A-Z0-9_]+$").test(code) => format!("Network error: {code}"),
        _ => "Network connection failed - check URL and network connectivity".into(),
    }
}
pub async fn node(ask: &Ask<'_>) -> Answer {
    let body = &ask.body;
    let (base, key, model) = (super::stored_text(body, "baseUrl")?, super::stored_text(body, "apiKey")?, super::stored_text(body, "modelId")?);
    if base.is_empty() || key.is_empty() {
        return refuse(400, "Base URL and API key required");
    }
    let Ok(url) = url::Url::parse(base) else { return refuse(400, "Invalid URL format") };
    if !guard::is_local(&ask.headers) && media::public_address(&url).await.is_err() {
        return refuse(400, "URL not allowed");
    }
    match server(ask, body.g("type").s(), base, key, model).await {
        Ok(said) => ok(&said),
        Err(e) => {
            let words = in_words(&e);
            log::err("Error validating provider node: {");
            log::err(&format!("  message: '{}',\n  cause: '{}',\n  userMessage: '{words}'\n}}", e.message, e.cause.unwrap_or_default()));
            Ok(crate::reply::Reply::plain(500, &obj! { "valid": false, "error": words }))
        }
    }
}
async fn server(ask: &Ask<'_>, kind: &str, base: &str, key: &str, model: &str) -> Result<Value, Failed> {
    const NO: &str = "API key unauthorized";
    let bad = |why: &str| obj! { "valid": false, "error": why };
    if kind == "custom-embedding" {
        let model = js::trim(model);
        if model.is_empty() {
            return Ok(bad("Model ID required for embedding validation"));
        }
        let url = format!("{}/embeddings", trim_slash(js::trim(base)));
        let mut up = visit(ask, Probe::post(url, &[JSON], obj! { "model": model, "input": "ping" }).with(key)).await?;
        if up.ok() {
            let said = up.json().await.unwrap_or_default();
            let vector = said.g("data").at(0).g("embedding");
            return Ok(obj! { "valid": true, "method": "embeddings", "dimensions": if vector.is_array() { vector.arr().len().into() } else { Value::Null } });
        }
        if rejected(up.status) {
            return Ok(bad(NO));
        }
        let text = up.text().await.unwrap_or_default();
        let more = if text.is_empty() { text } else { format!(": {}", js::head(&text, 200)) };
        return Ok(obj! { "valid": false, "error": format!("Embeddings request failed ({}){more}", up.status), "method": "embeddings" });
    }
    let is_claude = kind == "anthropic-compatible";
    let base = if is_claude {
        let base = without_messages(js::trim(base));
        if base.ends_with("/v1") { base.to_owned() } else { format!("{base}/v1") }
    } else {
        trim_slash(base).to_owned()
    };
    let dress = |probe: Probe| if is_claude { probe.head("x-api-key", key).head(VERSION.0, VERSION.1).with(key) } else { probe.with(key) };
    let list = visit(ask, dress(Probe::get(format!("{base}/models"), &[]))).await?;
    if list.ok() {
        return Ok(obj! { "valid": true });
    }
    if rejected(list.status) {
        return Ok(bad(NO));
    }
    if !model.is_empty() {
        let chat = visit(ask, dress(Probe::post(format!("{base}/chat/completions"), &[JSON], brief(Some(model), "ping")))).await?;
        if chat.ok() {
            return Ok(obj! { "valid": true, "method": "chat" });
        }
        let why = match chat.status {
            401 | 403 => NO.into(),
            400 => "Invalid model or bad request".into(),
            404 => "Chat endpoint not found".into(),
            500.. => "Server error - try again later".into(),
            status => format!("Chat request failed ({status})"),
        };
        return Ok(obj! { "valid": false, "error": why, "method": "chat" });
    }
    Ok(bad(&match list.status {
        404 => "Provider has no /models endpoint — enter a Model ID above to validate via chat instead".into(),
        500.. => "Server error - try again later".to_owned(),
        status => format!("Unexpected response ({status})"),
    }))
}
