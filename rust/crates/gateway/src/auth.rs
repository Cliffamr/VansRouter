//! Port of `src/sse/services/auth.js`: which account serves a request, what
//! happens to it after a failure, and what an API key may use.
//!
//! The branches for providers that stay in Node (Antigravity, Freebuff,
//! OpenCode) are not here.

use crate::log;
use crate::proxy::Proxies;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;
use vr_core::tables::{is_anthropic_compatible, is_openai_compatible, provider_alias, registry_entry, resolve_provider_id};
use vr_engine::error::classify429;
use vr_engine::fallback as fb;
use vr_store::{connections, nodes, settings, Db, Result};

/// One request at a time picks an account of a provider.
#[derive(Default)]
pub struct Turns(Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>);
impl Turns {
    pub async fn of(&self, provider: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let turn = {
            let mut m = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            m.entry(provider.to_owned()).or_default().clone()
        };
        turn.lock_owned().await
    }
}

fn name_of(c: &Value) -> String {
    ["displayName", "name", "email", "id"].iter().find_map(|k| c.g(k).nes()).unwrap_or_default().to_owned()
}
fn priority(c: &Value) -> f64 {
    let p = js::to_number(c.g("priority"));
    if c.g("priority").t() { p } else { 999.0 }
}
/// The first of the smallest `key`; NaN never wins.
fn lowest<'a>(items: impl Iterator<Item = &'a Value>, key: impl Fn(&Value) -> f64) -> Option<&'a Value> {
    items.fold(None, |best: Option<&Value>, c| match best {
        Some(b) if !(key(c) < key(b)) => Some(b),
        _ => Some(c),
    })
}
fn used_at(c: &Value) -> f64 {
    js::date_value(c.g("lastUsedAt")).map_or(f64::NAN, |t| t as f64)
}

/// Whether requests to a provider nobody signs in to go out through proxies.
pub fn has_proxies(db: &Db, provider: &str) -> Result<bool> {
    let settings = settings::get(db)?;
    let own = settings.g("providerStrategies").g(resolve_provider_id(provider));
    Ok(own.g("proxyPoolId").t() || own.g("rotateStrategy").nes().is_some_and(|s| s != "none"))
}
/// Which account a request wants.
#[derive(Clone, Copy)]
pub enum Wish<'a> {
    Any,
    /// This one if it can be used.
    Prefer(&'a str),
    /// This one or none.
    Only(&'a str),
}
impl<'a> Wish<'a> {
    /// `x-connection-id`
    pub fn of(client: &'a crate::state::Client) -> Self {
        match client.header("x-connection-id") {
            "" => Wish::Any,
            id => Wish::Prefer(id),
        }
    }
}
/// `getProviderCredentials`: an account, `{ allRateLimited: true, … }`, or null.
pub fn credentials(db: &Db, proxies: &Proxies, provider: &str, exclude: &[String], model: &str, wish: Wish<'_>) -> Result<Value> {
    let id = resolve_provider_id(provider);
    if registry_entry(id).g("noAuth").t() {
        // Nobody signs in to these: a made-up account.
        return Ok(obj! {
            "id": "noauth", "connectionId": "noauth", "connectionName": "Public", "isActive": true, "accessToken": "public",
            "providerSpecificData": obj! { "proxyRotationStrategy": "none", "proxyPoolScope": format!("{id}::{}", if model.is_empty() { "*" } else { model }) },
        });
    }
    let all = connections::list(db, Some(id), Some(true))?;
    let settings = settings::get(db)?;
    let model_label = if model.is_empty() { "any" } else { model };
    log::debug("AUTH", || {
        let excluded = if exclude.is_empty() { "none".into() } else { exclude.join(",") };
        format!("{provider} | total connections: {}, excludeIds: {excluded}, model: {model_label}", all.len())
    });
    if all.is_empty() {
        log::warn("AUTH", format!("No credentials for {provider}"));
        return Ok(Value::Null);
    }
    let excluded = |c: &Value| exclude.iter().any(|e| e == c.g("id").s());
    // Which models an account may be used for.
    let allowed = |c: &Value| {
        let only = c.g("providerSpecificData").g("enabledModels").arr();
        id != "codex" || only.is_empty() || model.is_empty() || only.iter().any(|m| m == model)
    };
    let available: Vec<&Value> = all.iter().filter(|c| !excluded(c) && !fb::is_model_locked(c, model) && allowed(c)).collect();
    log::debug("AUTH", || format!("{provider} | available: {}/{}", available.len(), all.len()));
    if log::at(log::DEBUG) {
        for c in &all {
            let (excluded, locked) = (excluded(c), fb::is_model_locked(c, model));
            if excluded || locked {
                let until = fb::earliest_model_lock(c).unwrap_or_else(|| "null".into());
                let lock = if locked { format!("modelLocked({model}) until {until}") } else { String::new() };
                log::debug("AUTH", || format!("  → {} | {} {lock}", js::head(c.g("id").s(), 8), if excluded { "excluded" } else { "" }));
            }
        }
    }
    if available.is_empty() && matches!(wish, Wish::Only(_)) {
        return Ok(Value::Null);
    }
    if available.is_empty() {
        let locked: Vec<&Value> = all.iter().filter(|c| fb::is_model_locked(c, model)).collect();
        let earliest = locked.iter().filter_map(|c| fb::earliest_model_lock(c)).min();
        let Some(earliest) = earliest else {
            log::warn("AUTH", format!("{provider} | all {} accounts unavailable", all.len()));
            return Ok(Value::Null);
        };
        let first = locked[0];
        let human = fb::format_retry_after(&earliest.as_str().into());
        let last = first.g("lastError").nes().map_or("undefined".into(), |e| js::head(e, 50).into_owned());
        log::warn(
            "AUTH",
            format!("{provider} | all {} accounts locked for {} ({human}) | lastError={last}", all.len(), if model.is_empty() { "all" } else { model }),
        );
        let field = |k: &str| js::or(first.g(k), &js::NULL).clone();
        return Ok(obj! {
            "allRateLimited": true, "connectionId": field("id"), "retryAfter": earliest, "retryAfterHuman": human,
            "lastError": field("lastError"), "lastErrorCode": field("errorCode")
        });
    }
    let own = settings.g("providerStrategies").g(id);
    let strategy = own.g("fallbackStrategy").nes().or(settings.g("fallbackStrategy").nes()).unwrap_or("fill-first");
    let pinned = match wish {
        Wish::Any => None,
        Wish::Prefer(id) | Wish::Only(id) => available.iter().find(|c| c.g("id") == id),
    };
    let chosen: Value = if let Some(c) = pinned {
        let label = c.g("name").nes().or(c.g("email").nes()).unwrap_or("unnamed");
        log::info("AUTH", format!("{provider} | pinned to {} ({label})", js::head(c.g("id").s(), 8)));
        (*c).clone()
    } else if matches!(wish, Wish::Only(_)) {
        return Ok(Value::Null);
    } else if strategy == "round-robin" {
        let limit = [own.g("stickyRoundRobinLimit"), settings.g("stickyRoundRobinLimit")];
        let limit = limit.iter().find(|v| v.t()).map_or(3.0, |v| js::to_number(v));
        let used = |c: &&&Value| c.g("lastUsedAt").t();
        let count = |c: &Value| if c.g("consecutiveUseCount").t() { js::to_number(c.g("consecutiveUseCount")) } else { 0.0 };
        let current = lowest(available.iter().filter(used).copied(), |c| -used_at(c)).filter(|c| count(c) < limit);
        let next = current.or_else(|| {
            lowest(available.iter().filter(|c| !used(c)).copied(), priority).or_else(|| lowest(available.iter().copied(), used_at))
        });
        let next = next.unwrap_or(available[0]);
        let uses = if current.is_some() { count(next) + 1.0 } else { 1.0 };
        connections::update(db, next.g("id").s(), &obj! { "lastUsedAt": js::iso_now(), "consecutiveUseCount": js::n(uses) })?;
        next.clone()
    } else {
        available[0].clone()
    };
    let mut psd = if chosen.g("providerSpecificData").objlike() { chosen.g("providerSpecificData").clone() } else { js::empty() };
    if psd.g("proxyPoolIds").arr().first().is_some() {
        psd.set("proxyPoolScope", format!("{id}::{model}"));
    }
    let via = proxies.resolve(db, &psd, chosen.g("id").s(), &[]);
    let or_null = |k: &str| js::or(via.g(k), &js::NULL).clone();
    let mut own = chosen.g("providerSpecificData").clone();
    if !js::is_obj(&own) {
        own = js::empty();
    }
    let is_true = |k: &str| via.g(k) == &Value::Bool(true);
    for (k, v) in [
        ("connectionProxyEnabled", via.g("connectionProxyEnabled").clone()),
        ("connectionProxyUrl", via.g("connectionProxyUrl").clone()),
        ("connectionNoProxy", via.g("connectionNoProxy").clone()),
        ("connectionProxyPoolId", or_null("proxyPoolId")),
        ("vercelRelayUrl", js::or(via.g("vercelRelayUrl"), &"".into()).clone()),
        ("proxyPoolId", or_null("proxyPoolId")),
        ("noFitPool", is_true("noFitPool").into()),
        ("strictProxy", is_true("strictProxy").into()),
    ] {
        own.set(k, v);
    }
    let mut out = js::empty();
    for k in ["authType", "apiKey", "accessToken", "refreshToken", "idToken", "expiresAt", "expiresIn", "lastRefreshAt", "projectId"] {
        out.set_opt(k, chosen.opt(k).cloned());
    }
    out.set("connectionName", name_of(&chosen));
    out.set_opt("copilotToken", chosen.g("providerSpecificData").opt("copilotToken").cloned());
    out.set("providerSpecificData", own);
    out.set("connectionId", chosen.g("id").clone());
    out.set_opt("testStatus", chosen.opt("testStatus").cloned());
    out.set_opt("lastError", chosen.opt("lastError").cloned());
    out.set("_connection", chosen);
    Ok(out)
}

/// `markAccountUnavailable`: locks the account when another one should be tried.
/// Returns whether that is so. Without `lock` it only tells.
pub fn mark_unavailable(db: &Db, connection: &str, status: u16, error: &Value, provider: &str, model: &str, lock: bool) -> Result<bool> {
    if connection.is_empty() || connection == "noauth" {
        return Ok(false);
    }
    let id = resolve_provider_id(provider);
    let conn = connections::list(db, Some(provider), None)?.into_iter().find(|c| c.g("id") == connection).unwrap_or_default();
    let level = if conn.g("backoffLevel").t() { js::to_number(conn.g("backoffLevel")) } else { 0.0 };
    let (cooldown, next_level) = if matches!(provider, "a6api" | "a6api-cli") && !matches!(status, 401 | 402 | 404) {
        (3000.0, 0.0)
    } else if status == 429 {
        (classify429(error, provider).1, level)
    } else {
        let v = fb::check(status as f64, error, level, id);
        if !v.fallback {
            return Ok(false);
        }
        (v.cooldown_ms, v.backoff_level.unwrap_or(level))
    };
    if lock {
        lock_model(db, &conn, status, error, provider, model, (cooldown, next_level))?;
    }
    Ok(true)
}
/// The same when the provider has said until when.
pub fn mark_until(db: &Db, connection: &str, status: u16, error: &str, provider: &str, model: &str, until: i64) -> Result<bool> {
    let left = (until - js::now_ms()) as f64;
    if left <= 0.0 {
        return mark_unavailable(db, connection, status, &error.into(), provider, model, true);
    }
    let conn = connections::get(db, connection)?.unwrap_or_default();
    lock_model(db, &conn, status, &error.into(), provider, model, (left.min(fb::MAX_RATE_LIMIT_COOLDOWN_MS), 0.0))?;
    Ok(true)
}
fn lock_model(db: &Db, conn: &Value, status: u16, error: &Value, provider: &str, model: &str, (cooldown, next_level): (f64, f64)) -> Result<()> {
    let connection = conn.g("id").s();
    let reason = error.as_str().map_or("Provider error".into(), |e| js::head(e, 200).into_owned());
    let mut update = fb::model_lock_update(model, cooldown);
    let lock_key = update.as_object().and_then(|o| o.keys().next().cloned()).unwrap_or_default();
    update.set("testStatus", "unavailable");
    update.set("lastError", reason.as_str());
    update.set("errorCode", status);
    update.set("lastErrorAt", js::iso_now());
    update.set("backoffLevel", js::n(next_level));
    connections::update(db, connection, &update)?;
    let label = ["displayName", "name", "email"].iter().find_map(|k| conn.g(k).nes()).map_or_else(|| js::head(connection, 8).into_owned(), str::to_owned);
    log::warn("AUTH", format!("{label} locked {lock_key} for {}s [{status}]", js::num_to_string(js::round(cooldown / 1000.0))));
    if !provider.is_empty() && status != 0 && !reason.is_empty() {
        log::err(&format!("❌ {provider} [{status}]: {reason}"));
    }
    Ok(())
}

/// `clearAccountError`: after a success the model works again on this account.
pub fn clear_error(db: &Db, connection: &str, credentials: &Value, model: &str) -> Result<()> {
    if connection.is_empty() || connection == "noauth" {
        return Ok(());
    }
    let conn = js::or(credentials.g("_connection"), credentials);
    let now = js::now_ms();
    let locks: Vec<&String> = conn.as_object().into_iter().flatten().map(|(k, _)| k).filter(|k| k.starts_with(fb::MODEL_LOCK_PREFIX)).collect();
    if !conn.g("testStatus").t() && !conn.g("lastError").t() && locks.is_empty() {
        return Ok(());
    }
    let until = |k: &str| if conn.g(k).t() { js::date_value(conn.g(k)) } else { None };
    let own = format!("{}{model}", fb::MODEL_LOCK_PREFIX);
    let cleared = |k: &str| {
        (!model.is_empty() && (k == own || k == fb::MODEL_LOCK_ALL)) || until(k).is_some_and(|t| t <= now)
    };
    let to_clear: Vec<&String> = locks.iter().copied().filter(|k| cleared(k)).collect();
    if to_clear.is_empty() && conn.g("testStatus") != "unavailable" && !conn.g("lastError").t() {
        return Ok(());
    }
    let still_locked = locks.iter().any(|k| !cleared(k) && until(k).is_some_and(|t| t > now));
    let mut update = js::empty();
    for k in to_clear {
        update.set(k, Value::Null);
    }
    if !still_locked {
        update.set("testStatus", "active");
        for k in ["lastError", "errorCode", "lastErrorAt"] {
            update.set(k, Value::Null);
        }
        update.set("backoffLevel", 0);
    }
    connections::update(db, connection, &update)?;
    Ok(())
}

/// `extractApiKey(request)`, empty when there is none.
pub fn api_key(headers: &Value) -> &str {
    headers.g("authorization").s().strip_prefix("Bearer ").unwrap_or_else(|| headers.g("x-api-key").s())
}
/// `x-9r-cli-token`: proof that the caller may read this gateway's data folder.
/// `None` when the files behind it are missing.
pub fn cli_token(data_dir: &Path) -> Option<String> {
    let read = |p: &[&str]| std::fs::read_to_string(p.iter().fold(data_dir.to_path_buf(), |d, x| d.join(x))).ok().map(|s| js::trim(&s).to_owned()).filter(|s| !s.is_empty());
    let (machine, secret) = (read(&["machine-id"])?, read(&["auth", "cli-secret"])?);
    Some(js::head(&js::sha256_hex(format!("{machine}9r-cli-auth{secret}").as_bytes()), 16).into_owned())
}
/// `isTrustedInternalRequest(request)`; `None` when only Node can tell.
pub fn trusted(data_dir: &Path, headers: &Value) -> Option<bool> {
    let given = headers.g("x-9r-cli-token").s().as_bytes();
    if given.is_empty() {
        return Some(false);
    }
    let own = cli_token(data_dir)?;
    // Every byte is compared, so the time taken says nothing.
    Some(given.len() == own.len() && given.iter().zip(own.as_bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0)
}

// ── API key rights ──────────────────────────────────────────────────────────

/// `null` = everything, `[]` = nothing.
fn allowed(key: &Value, field: &str, hit: impl Fn(&dyn Fn(&str) -> bool) -> bool) -> bool {
    if !key.t() || key.g(field).is_null() {
        return true;
    }
    let list = key.g(field).arr();
    !list.is_empty() && hit(&|name| list.iter().any(|v| v == name))
}
pub fn kind_allowed(key: &Value, kind: &str) -> bool {
    allowed(key, "allowedKinds", |has| has(kind))
}
pub fn combo_allowed(key: &Value, name: &str) -> bool {
    allowed(key, "allowedCombos", |has| has(name.strip_prefix("combo/").unwrap_or(name)))
}
pub fn provider_allowed(db: &Db, key: &Value, provider: &str) -> bool {
    allowed(key, "allowedProviders", |has| {
        has(provider)
            || has(provider_alias(provider))
            || has(resolve_provider_id(provider))
            || ((is_openai_compatible(provider) || is_anthropic_compatible(provider) || provider.starts_with("custom-embedding-"))
                && nodes::get(db, provider).ok().flatten().is_some_and(|n| n.g("prefix").nes().is_some_and(has)))
    })
}
