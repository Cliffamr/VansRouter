//! Chat requests: port of `src/sse/handlers/chat.js`.
//!
//! Requests this program cannot serve go to Node, whole or, for one model of a
//! combo, as a request of their own.

use crate::core::{self, Ask, Failure};
use crate::http::Headers;
use crate::names::{find, members};
use crate::reply::{forwarded_from, Reply};
use crate::combo::{self, strategy_of, Target};
use crate::state::{blocking, App, Client, Job, Later};
use crate::{auth, devin, executor, guard, log, models, opencode, proxy, semaphore, tokens};
use std::sync::Arc;
use std::time::Duration;
use vr_core::js::{self, J, JMut, Value};
use vr_core::jsre;
use vr_core::obj;
use vr_core::tables;
use vr_engine::{fallback, nonstream};
use vr_store::settings::on_by_default;
use vr_store::{connections, Db, Result};

const MAX_WAIT_MS: i64 = 30_000;

// ── who serves it ───────────────────────────────────────────────────────────

/// Whether this program talks to the provider, with the accounts it has now.
pub fn is_ours(db: &Db, provider: &str, model: &str) -> Result<bool> {
    if !executor::is_native(provider) || opencode::is_free(provider, model) {
        return Ok(false);
    }
    if tables::registry_entry(provider).g("noAuth").t() {
        return Ok(devin::serves(provider) && !auth::has_proxies(db, provider)?);
    }
    let all = connections::list(db, Some(tables::resolve_provider_id(provider)), Some(true))?;
    Ok(all.iter().all(|c| executor::can_sign_in(provider, c)))
}
/// Whether a model is served here; a combo is as soon as one of its models is.
/// `Err` when it must be left to Node as a whole.
fn placed(db: &Db, settings: &Value, model: &str, depth: u32) -> Result<bool> {
    if let Some(list) = members(db, model)? {
        let options = settings.g("comboStrategies").g(model);
        let limited = options.g("targetTimeoutMs").num().is_some_and(|n| n > 0.0) && !options.g("queueDepth").is_null();
        if depth > 6 || strategy_of(settings, model) == "smart" {
            return Err("combo for Node".into());
        }
        let (mut any, mut all) = (false, true);
        for m in &list {
            let ours = placed(db, settings, m.nes().ok_or("unusual combo")?, depth + 1)?;
            any |= ours;
            all &= ours;
        }
        // Node applies the queue limit only to requests of its own combos.
        return if limited && !all { Err("combo for Node".into()) } else { Ok(any) };
    }
    match find(db, model)? {
        Some((provider, model)) => is_ours(db, &provider, &model),
        None => Err("unknown name".into()),
    }
}
/// Whether to answer this request here instead of passing it on to Node.
pub fn is_served_here(app: &App, settings: &Value, body: &Value) -> bool {
    if js::env("ENABLE_REQUEST_LOGS").as_deref() == Some("true") || settings.g("pxpipeEnabled").t() || !body.is_object() {
        return false;
    }
    let Some(model) = body.g("model").nes() else { return false };
    placed(&app.db, settings, &strip_marker(model), 0).unwrap_or(false)
}
/// `stripModelContextMarker(model)`: Claude Code's `[1m]`.
fn strip_marker(model: &str) -> String {
    let re = jsre!(r"\[1m\]$", "i");
    let trimmed = js::trim(model);
    if re.test(trimmed) { re.replace(trimmed, "").into_owned() } else { model.to_owned() }
}

// ── one request ─────────────────────────────────────────────────────────────

fn none() -> Headers {
    vec![]
}

/// `handleChat(request)` after the body was read.
pub async fn handle(app: Arc<App>, settings: Arc<Value>, mut client: Client, mut body: Value) -> Reply {
    if client.header("accept").contains("text/event-stream") && body.opt("stream").is_none() {
        body.set("stream", true);
    }
    let model = strip_marker(body.g("model").s());
    if model != body.g("model").s() {
        body.set("model", model.as_str());
    }
    let count = |keys: &[&str]| keys.iter().map(|k| js::length(body.g(k))).find(|n| *n > 0).unwrap_or(0);
    let tools = Some(count(&["tools"])).filter(|n| *n > 0).map_or(String::new(), |n| format!(" | {n} tools"));
    let effort = js::or(body.g("reasoning_effort"), body.g("reasoning").g("effort"));
    let effort = if effort.t() { format!(" | effort={}", js::to_string(effort)) } else { String::new() };
    log::request(&format!("POST {} | {model} | {} msgs{tools}{effort}", client.path, count(&["messages", "input"])));
    log::debug("AUTH", || {
        let key = auth::api_key(&client.headers);
        if !client.header("authorization").is_empty() && !key.is_empty() {
            format!("API Key: {}", log::mask_key(key))
        } else {
            "No API key provided (local mode)".into()
        }
    });
    if let Err(refusal) = guard::admit(&app, &settings, &mut client, true, true) {
        return refusal;
    }
    if !auth::kind_allowed(&client.key, "llm") {
        log::warn("AUTH", "LLM kind not allowed for API key");
        return Reply::error(403, "Chat/LLM requests are not allowed for this API key", &none());
    }
    if let Some(answer) = nonstream::bypass(&body, &model, client.user_agent(), settings.g("ccFilterNaming").t()) {
        return Reply::bypass(answer);
    }
    client.model.clone_from(&model);
    let job = Arc::new(Job { app, client, settings });
    let body = Arc::new(body);
    if let Ok(Some(list)) = blocking(|| members(&job.app.db, &model)) {
        if !auth::combo_allowed(&job.client.key, &model) {
            log::warn("AUTH", format!("Combo \"{model}\" not allowed for API key"));
            return Reply::error(403, &format!("Combo \"{model}\" is not allowed for this API key"), &none());
        }
        return group(job, body, model, list).await;
    }
    one(&job, body, model, Target::default()).await
}

/// Runs a combo.
fn group(job: Arc<Job>, body: Arc<Value>, name: String, list: Vec<Value>) -> Later<Reply> {
    Box::pin(async move {
        let models: Vec<String> = list.iter().map(|m| m.s().to_owned()).collect();
        let one = |body: Arc<Value>, model: String, target: Target| one(&job, body, model, target);
        let strategy = strategy_of(&job.settings, &name);
        if strategy == "fusion" {
            log::info("CHAT", format!("Combo \"{name}\" with {} models (strategy: fusion)", models.len()));
            return combo::fuse(&job, &body, &models, &name, &one).await;
        }
        let sticky = js::opt_to_string(job.settings.opt("comboStickyRoundRobinLimit"));
        log::info("CHAT", format!("Combo \"{name}\" with {} models (strategy: {strategy}, sticky: {sticky})", models.len()));
        combo::run(&job, &body, &models, &name, &one).await
    })
}

/// `handleSingleModelChat(…)`
fn one(job: &Arc<Job>, body: Arc<Value>, model: String, target: Target) -> Later<Reply> {
    let job = job.clone();
    Box::pin(async move { single(job, body, &model, target).await })
}

async fn single(job: Arc<Job>, body: Arc<Value>, asked: &str, target: Target) -> Reply {
    let (app, client, settings) = (&*job.app, &job.client, &*job.settings);
    let found = blocking(|| match find(&app.db, asked)? {
        Some((p, m)) => Ok::<_, String>((is_ours(&app.db, &p, &m)?, Some((p, m)), None)),
        None => Ok((true, None, members(&app.db, asked)?)),
    });
    let (provider, model) = match found {
        Ok((true, Some(found), _)) => found,
        Ok((true, None, Some(list))) => return group(job.clone(), body, asked.to_owned(), list).await,
        Ok((true, None, None)) => {
            log::warn("CHAT", log::with("Invalid model format", &obj! { "model": asked }));
            return Reply::error(400, "Invalid model format", &none());
        }
        Ok((false, ..)) => return app.node.chat(client, &body, asked, target.cancel.as_ref().unwrap_or(&client.gone)).await,
        Err(e) => {
            log::error("CHAT", format!("database: {e}"));
            return Reply::error(500, &e, &none());
        }
    };
    let name = format!("{provider}/{model}");
    if !blocking(|| auth::provider_allowed(&app.db, &client.key, &provider)) {
        log::warn("AUTH", log::with(&format!("Provider \"{provider}\" not allowed for API key"), &obj! { "provider": provider.as_str() }));
        return Reply::error(403, &format!("Provider \"{provider}\" is not allowed for this API key"), &none());
    }
    let mut candidates = vec![name.as_str()];
    if model.starts_with(&format!("{provider}/")) {
        candidates.push(&model);
    }
    if !candidates.contains(&asked) {
        candidates.push(asked);
    }
    let mut listed = false;
    for c in &candidates {
        listed = listed || models::is_allowed(app, c, &client.key).await;
    }
    if !listed {
        let data = obj! { "model": name.as_str(), "candidates": Value::from(candidates.clone()) };
        log::warn("CHAT", log::with("Model not in available models list", &data));
        return Reply::error(404, &format!("Model \"{name}\" is not available. Only models listed in /v1/models can be used."), &none());
    }
    if asked == name {
        log::info("ROUTING", format!("Provider: {provider}, Model: {model}"));
    } else {
        log::info("ROUTING", format!("{asked} → {name}"));
    }
    let guarded = on_by_default(settings, "circuitBreakerEnabled");
    if guarded && let Some(refusal) = app.cut_off(&provider, &name, "on all proxy buckets — short-circuiting") {
        return refusal;
    }
    let accounts = blocking(|| connections::count(&app.db, &provider)).unwrap_or(0);
    attempts(&job, body, Route { provider: &provider, model: &model, name: &name, accounts, guarded }, target).await
}

/// The loop over accounts.
async fn attempts(job: &Job, body: Arc<Value>, to: Route<'_>, target: Target) -> Reply {
    let (app, client, settings) = (&*job.app, &job.client, &*job.settings);
    let Route { provider, model, name, accounts, guarded } = to;
    let cancel = target.cancel.as_ref().unwrap_or(&client.gone);
    let limit = if accounts > 0 { accounts.min(6) } else { 6 };
    let wish = auth::Wish::of(client);
    let mut exclude: Vec<String> = vec![];
    let (mut last_error, mut last_status, mut last_headers, mut last_id) = (String::new(), None::<u16>, none(), String::new());
    let (mut tries, mut early_ends, mut waits) = (0, 0, 0);
    loop {
        if tries >= limit {
            log::warn("CHAT", format!("[{name}] fallback attempt limit reached ({limit}) — aborting to prevent gateway timeout"));
            let text = if last_error.is_empty() { format!("Rate limit reached across {limit} accounts") } else { last_error };
            return Reply::error(last_status.unwrap_or(429), &text, &none()).selected(&last_id);
        }
        tries += 1;
        if client.gone.is_cancelled() {
            log::info("CHAT", format!("[{name}] client disconnected — aborting fallback loop"));
            return Reply::empty(499).selected(&last_id);
        }
        let picked = {
            let _turn = app.turns.of(tables::resolve_provider_id(provider)).await;
            blocking(|| auth::credentials(&app.db, &app.proxies, provider, &exclude, model, wish))
        };
        let credentials = match picked {
            Ok(c) => c,
            Err(e) => {
                log::error("AUTH", format!("database: {e}"));
                return Reply::error(500, &e, &none());
            }
        };
        let id = credentials.g("connectionId").s().to_owned();
        if credentials.g("allRateLimited").t() {
            let after = js::to_string(credentials.g("retryAfter"));
            if credentials.g("retryAfter").t() && waits < 1 {
                match wait_until(client, &after).await {
                    Ok(waited) => {
                        waits += 1;
                        log::info("CHAT", format!("[{name}] all accounts rate-limited — waited {waited}ms, retrying (attempt {waits})"));
                        continue;
                    }
                    Err("client_disconnected") => {
                        log::info("CHAT", format!("[{name}] client disconnected during cooldown wait — aborting"));
                        return Reply::empty(499).selected(&id);
                    }
                    Err(why) => log::info("CHAT", format!("[{name}] cooldown retry skipped: {why}")),
                }
            }
            return Reply::limited("CHAT", name, &credentials, last_status, &last_error, &last_headers).selected(&id);
        }
        if !credentials.t() {
            if exclude.is_empty() {
                let text = format!("No active credentials for provider: {provider}");
                log::warn("AUTH", &text);
                return Reply::error(404, &text, &none());
            }
            log::warn("CHAT", log::with("No more accounts available", &obj! { "provider": provider }));
            let text = if last_error.is_empty() { "All accounts unavailable" } else { &last_error };
            return Reply::error(last_status.unwrap_or(503), text, &last_headers).selected(&last_id);
        }

        let account = js::to_string(credentials.g("connectionName"));
        let bucket = proxy::hash(credentials.g("providerSpecificData"));
        if guarded && app.breakers.blocked(provider, &bucket) {
            log::warn("AUTH", format!("{provider} proxy bucket {bucket} circuit breaker OPEN — skipping account {account}"));
            last_id.clone_from(&id);
            exclude.push(id);
            continue;
        }
        log::info("AUTH", format!("\x1b[32mUsing {provider} account: {account}\x1b[0m"));
        let credentials = tokens::check(app, provider, credentials).await;
        let slots = semaphore::limit_of(&credentials).filter(|_| on_by_default(settings, "semaphoreEnabled") && !id.is_empty());
        let permit = match slots {
            None => None,
            Some(max) => {
                let key = format!("{provider}:{id}:{bucket}");
                let queue = target.max_queue.unwrap_or(semaphore::MAX_QUEUE);
                match app.gates.acquire(&key, max, queue, semaphore::TIMEOUT_MS).await {
                    Ok(p) => Some(p),
                    Err(_) => {
                        log::warn("AUTH", format!("Account {account} at capacity, trying fallback"));
                        exclude.push(id);
                        continue;
                    }
                }
            }
        };
        let mut request = (*body).clone();
        request.set("model", name);
        let ask = Ask { app, client, settings, provider, model, body: request, credentials, accounts, proxy_hash: &bucket, cancel };
        let outcome = core::run(ask).await;
        drop(permit);
        let Failure { status, message, early_eof, until, reply } = match outcome {
            Ok(reply) => return reply.selected(&id),
            Err(f) => f,
        };
        if cancel.is_cancelled() {
            log::info("CHAT", format!("[{name}] client disconnected — skipping account lock/fallback"));
            return Reply::empty(499).selected(&id);
        }
        if early_eof && early_ends < 1 {
            early_ends += 1;
            log::warn("STREAM", format!("{name} closed stream before useful content — retrying once (attempt {early_ends})"));
            continue;
        }
        let exhausted = fallback::is_kimchi_exhausted(provider, &message);
        if exhausted {
            let label = if account.is_empty() { &id } else { &account };
            let update = fallback::kimchi_exhausted_update();
            match blocking(|| connections::update(&app.db, &id, &update)) {
                Ok(_) => log::warn("AUTH", format!("Kimchi quota exhausted: deactivated {label} until {}", update.g("rateLimitedUntil").s())),
                Err(e) => log::error("AUTH", format!("Failed to deactivate Kimchi account on quota exhausted: {e}")),
            }
        }
        if status == 429 && fallback::is_daily_quota(provider, &message) {
            let label = if account.is_empty() { &id } else { &account };
            match blocking(|| connections::update(&app.db, &id, &fallback::daily_lock_update(model))) {
                Ok(_) => log::warn("AUTH", format!("Daily quota exhausted: locked model {model} on {label} until tomorrow 00:00 UTC")),
                Err(e) => log::error("AUTH", format!("Failed to lock model on daily quota exhaustion: {e}")),
            }
        }
        let marked = blocking(|| match until {
            Some(until) => auth::mark_until(&app.db, &id, status, &message, provider, model, until),
            None => auth::mark_unavailable(&app.db, &id, status, &message.as_str().into(), provider, model, true),
        });
        let next = marked.unwrap_or_else(|e| {
            log::error("AUTH", format!("database: {e}"));
            false
        });
        if !exhausted {
            app.failed(provider, status, &message, &id, &bucket);
        }
        if !next {
            return reply.selected(&id);
        }
        log::warn("AUTH", format!("Account {account} unavailable ({status}), trying fallback"));
        last_headers = forwarded_from(&reply.headers);
        (last_error, last_status) = (message, Some(status));
        exclude.push(id);
    }
}

/// `maybeWaitForCooldown(…)`: the time waited, or why not.
async fn wait_until(client: &Client, after: &str) -> std::result::Result<i64, &'static str> {
    let until = js::date_parse(after).ok_or("invalid_retry_after")?;
    match until - js::now_ms() {
        ..=0 => Ok(0),
        ms if ms > MAX_WAIT_MS => Err("wait_too_long"),
        ms => tokio::select! {
            () = client.gone.cancelled() => Err("client_disconnected"),
            () = tokio::time::sleep(Duration::from_millis(ms as u64)) => Ok(ms),
        },
    }
}

#[derive(Clone, Copy)]
struct Route<'a> {
    provider: &'a str,
    model: &'a str,
    /// `provider/model`
    name: &'a str,
    accounts: usize,
    /// Whether the circuit breaker is on.
    guarded: bool,
}
