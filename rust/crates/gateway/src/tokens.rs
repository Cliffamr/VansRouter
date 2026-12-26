//! Accounts somebody signed in to with OAuth: port of
//! `services/tokenRefresh.js`, `services/oauthCredentialManager.js` and of the
//! refreshing parts of `executors/default.js`.
//!
//! Most providers hand out a new refresh token with each access token and take
//! the old one back. So nothing here stops in the middle, and requests that need
//! a new token at the same time share one.

use crate::executor::{self, Upstream};
use crate::http::{Call, Failed, Headers, Route};
use crate::kinds::wire;
use crate::log;
use crate::state::{blocking, App};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::OnceCell;
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::{jsre, obj, tables};
use vr_store::connections;

const TAG: &str = "TOKEN_REFRESH";
/// Tokens are replaced this long before they end, unless the provider's entry
/// says otherwise.
const LEAD_MS: f64 = 5.0 * 60.0 * 1000.0;
/// How long the answer for a refresh token is used again.
const FRESH_MS: i64 = 10_000;
pub const FORM: (&str, &str) = ("content-type", "application/x-www-form-urlencoded");
pub const ACCEPT: (&str, &str) = ("accept", "application/json");

type Slot = Arc<tokio::sync::Mutex<Option<(Value, i64)>>>;
#[derive(Default)]
pub struct Renewals {
    /// The last answers for refresh tokens, and until when they are used.
    answers: Mutex<HashMap<String, Slot>>,
    /// Where xAI asks its users, and where it hands out tokens.
    xai: OnceCell<(String, String)>,
}
impl Renewals {
    /// `dedupRefresh(who, token, ask)`
    pub async fn once(&self, who: &str, token: &str, ask: impl Future<Output = Value>) -> Value {
        let turn = {
            let mut all = self.answers.lock().unwrap_or_else(PoisonError::into_inner);
            let now = js::now_ms();
            all.retain(|_, slot| Arc::strong_count(slot) > 1 || slot.try_lock().is_ok_and(|s| s.as_ref().is_some_and(|(_, until)| *until > now)));
            all.entry(format!("{who}:{token}")).or_default().clone()
        };
        let (mut slot, how) = match turn.try_lock() {
            Ok(slot) => (slot, "recent refresh result"),
            Err(_) => (turn.lock().await, "in-flight refresh"),
        };
        if let Some((known, _)) = slot.as_ref().filter(|(_, until)| *until > js::now_ms()) {
            log::info(TAG, format!("Reusing {how} for {who}"));
            return known.clone();
        }
        let answer = ask.await;
        *slot = Some((answer.clone(), js::now_ms() + FRESH_MS));
        answer
    }
    fn forget(&self, who: &str, token: &str) {
        self.answers.lock().unwrap_or_else(PoisonError::into_inner).remove(&format!("{who}:{token}"));
    }
}

/// Whether this program can keep the account signed in. Google's own apps need a
/// secret that is not repeated here.
pub fn can_renew(provider: &str, account: &Value) -> bool {
    !account.g("refreshToken").t() || provider != "gemini"
}

// ── asking for a token ──────────────────────────────────────────────────────

pub fn form(fields: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new()).extend_pairs(fields).finish()
}
async fn post(app: &App, url: &str, headers: Headers, body: String) -> Result<Upstream, Failed> {
    wire::send(app, Call::post(url, headers, body, &Route::default())).await
}
async fn in_time(seconds: u64, call: impl Future<Output = Result<Upstream, Failed>>) -> Result<Upstream, Failed> {
    let late = |_| Err(Failed::new("The operation was aborted due to timeout"));
    tokio::time::timeout(Duration::from_secs(seconds), call).await.unwrap_or_else(late)
}
async fn refused(up: &mut Upstream) -> Result<Value, Failed> {
    Ok(obj! { "status": up.status, "error": up.text().await? })
}
/// `{ accessToken, refreshToken, expiresIn }` of the usual answer.
fn usual(tokens: &Value, old: &str) -> Value {
    let mut out = js::empty();
    out.set_opt("accessToken", tokens.opt("access_token").cloned());
    out.set("refreshToken", js::or(tokens.g("refresh_token"), &old.into()).clone());
    out.set_opt("expiresIn", tokens.opt("expires_in").cloned());
    out
}
async fn tokens_of(up: &mut Upstream) -> Result<Value, Failed> {
    let tokens = up.json().await?;
    if tokens.is_null() { Err(Failed::new("Cannot read properties of null (reading 'access_token')")) } else { Ok(tokens) }
}
/// Seconds until a time given as text.
fn seconds_until(when: &Value) -> Value {
    js::date_value(when).map_or(Value::Null, |ms| ((ms - js::now_ms()).div_euclid(1000)).max(1).into())
}

/// `refreshTokenByProvider(provider, credentials)`: the new tokens, `{ error }`
/// when the account is lost, or `null`.
pub async fn renew(app: &App, provider: &str, account: &Value) -> Value {
    let Some(old) = account.g("refreshToken").nes() else { return Value::Null };
    let asked = match provider {
        "xai" => app.renewals.once("xai", old, xai(app, old)).await,
        "cline" | "clinepass" => app.renewals.once("cline", old, cline(app, old)).await,
        "kimi" | "kimi-coding" => app.renewals.once("kimi", old, kimi(app, old, account)).await,
        "nous" => app.renewals.once("nous", old, nous(app, old)).await,
        "codex" => app.renewals.once("codex", old, codex(app, old)).await,
        _ => {
            let Some(url) = tables::provider(provider).g("refreshUrl").nes() else {
                log::warn(TAG, format!("No refresh URL configured for provider: {provider}"));
                return Value::Null;
            };
            app.renewals.once(provider, old, plain(app, provider, url, old, account)).await
        }
    };
    if asked.g("accessToken").t() { asked } else { renewed_elsewhere(app, account).unwrap_or(asked) }
}
/// The Node server may have been faster, and the token is spent.
fn renewed_elsewhere(app: &App, account: &Value) -> Option<Value> {
    let latest = blocking(|| connections::get(&app.db, account.g("connectionId").s())).ok()??;
    let is_other = latest.g("refreshToken").t() && latest.g("refreshToken") != account.g("refreshToken") && latest.g("accessToken").t();
    is_other.then(|| {
        let mut out = js::empty();
        for k in ["accessToken", "refreshToken", "apiKey", "expiresAt"] {
            out.set_opt(k, latest.opt(k).cloned());
        }
        out
    })
}

/// `refreshAccessToken(provider, …)`
async fn plain(app: &App, provider: &str, url: &str, old: &str, account: &Value) -> Value {
    let (config, own) = (tables::provider(provider), account.g("providerSpecificData"));
    let mut fields = vec![("grant_type", "refresh_token".to_owned()), ("refresh_token", old.to_owned())];
    for (name, id) in [("client_id", js::nullish(config.g("clientId"), own.g("clientId"))), ("client_secret", own.g("clientSecret"))] {
        if !id.is_null() {
            fields.push((name, js::to_string(id)));
        }
    }
    let fields: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, &**v)).collect();
    let ask = async {
        let mut up = post(app, url, wire::headers(&[FORM, ACCEPT], &NULL), form(&fields)).await?;
        if !up.ok() {
            log::error(TAG, log::with(&format!("Failed to refresh token for {provider}"), &refused(&mut up).await?));
            return Ok(Value::Null);
        }
        let tokens = tokens_of(&mut up).await?;
        let mut said = obj! { "hasNewAccessToken": tokens.g("access_token").t(), "hasNewRefreshToken": tokens.g("refresh_token").t() };
        said.set_opt("expiresIn", tokens.opt("expires_in").cloned());
        log::info(TAG, log::with(&format!("Successfully refreshed token for {provider}"), &said));
        Ok::<_, Failed>(usual(&tokens, old))
    };
    ask.await.unwrap_or_else(|e| {
        log::error(TAG, log::with(&format!("Error refreshing token for {provider}"), &obj! { "error": e.message }));
        Value::Null
    })
}

/// `validateOAuthEndpoint(url)`: only addresses of xAI itself.
/// `refreshCodexToken(refreshToken)`. A spent token used again ends the session.
async fn codex(app: &App, old: &str) -> Value {
    let config = tables::provider("codex");
    let ask = async {
        let body = obj! { "client_id": config.g("clientId").clone(), "grant_type": "refresh_token", "refresh_token": old };
        let headers = wire::headers(&[("content-type", "application/json"), ACCEPT], &NULL);
        let mut up = post(app, config.g("tokenUrl").s(), headers, js::stringify(&body)).await?;
        if !up.ok() {
            let text = up.text().await?;
            let said = js::parse(&text).unwrap_or_default();
            let code = js::or(js::or(said.g("error").g("code"), said.g("error")), js::or(said.g("error_code"), &"".into())).clone();
            let more = js::or(js::or(said.g("error_description"), said.g("message")), &text.as_str().into()).clone();
            let all = format!("{} {}", js::to_string(&code), js::to_string(&more)).to_lowercase();
            let lost = ["refresh_token_expired", "refresh_token_reused", "refresh_token_invalidated", "invalid_grant"].iter().any(|m| all.contains(m));
            if lost {
                log::error(TAG, log::with("Codex refresh token already used or invalid. Re-auth required.", &obj! { "status": up.status, "code": code.clone() }));
                return Ok(obj! { "error": "unrecoverable_refresh_error", "code": code });
            }
            log::error(TAG, log::with("Failed to refresh Codex token", &obj! { "status": up.status, "error": text, "code": code, "permanent": false }));
            return Ok(Value::Null);
        }
        let tokens = tokens_of(&mut up).await?;
        let mut said = obj! { "hasNewAccessToken": tokens.g("access_token").t(), "hasNewRefreshToken": tokens.g("refresh_token").t(), "hasIdToken": tokens.g("id_token").t() };
        said.set_opt("expiresIn", tokens.opt("expires_in").cloned());
        log::info(TAG, log::with("Successfully refreshed Codex token", &said));
        let mut out = usual(&tokens, old);
        out.set_opt("idToken", tokens.opt("id_token").cloned());
        Ok::<_, Failed>(out)
    };
    ask.await.unwrap_or_else(|e| {
        log::error(TAG, format!("Network error refreshing Codex token: {}", e.message));
        Value::Null
    })
}

fn is_xai(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| u.scheme() == "https" && u.host_str().is_some_and(|h| h == "x.ai" || h.ends_with(".x.ai")))
}
/// `discoverXaiEndpoints()`
pub async fn xai_places(app: &App) -> &(String, String) {
    let find = async {
        let mut up = wire::send(app, Call::get("https://auth.x.ai/.well-known/openid-configuration", wire::headers(&[ACCEPT], &NULL), &Route::default())).await.ok()?;
        let told = if up.ok() { up.json().await.ok()? } else { return None };
        let named = |k: &str| told.g(k).nes().map(js::trim).filter(|u| is_xai(u)).map(str::to_owned);
        named("authorization_endpoint").zip(named("token_endpoint"))
    };
    let usual = || ("https://auth.x.ai/oauth2/authorize".into(), "https://auth.x.ai/oauth2/token".into());
    app.renewals.xai.get_or_init(async || find.await.unwrap_or_else(usual)).await
}
/// `refreshXaiToken(refreshToken)`
async fn xai(app: &App, old: &str) -> Value {
    let (config, url) = (tables::provider("xai"), &xai_places(app).await.1);
    let ask = async {
        let fields = [("grant_type", "refresh_token"), ("client_id", config.g("clientId").s()), ("refresh_token", old)];
        let mut up = post(app, url, wire::headers(&[FORM, ACCEPT], &NULL), form(&fields)).await?;
        if !up.ok() {
            return Err(Failed::new(format!("xAI token refresh failed: {}", up.text().await?)));
        }
        let tokens = tokens_of(&mut up).await?;
        let mut out = usual(&tokens, old);
        out.set_opt("idToken", tokens.opt("id_token").cloned());
        Ok(out)
    };
    ask.await.unwrap_or_else(|e| {
        log::warn(TAG, format!("xai refresh failed: {}", e.message));
        if jsre!("invalid_grant|invalid_request").test(&e.message) { obj! { "error": "invalid_grant" } } else { Value::Null }
    })
}

async fn ask_cline(app: &App, old: &str) -> Result<Upstream, Failed> {
    let body = obj! { "refreshToken": old, "grantType": "refresh_token", "clientType": "extension" };
    post(app, tables::provider("cline").g("refreshUrl").s(), wire::headers(&[wire::JSON, ACCEPT], &NULL), js::stringify(&body)).await
}
/// `refreshClineToken(refreshToken)`
async fn cline(app: &App, old: &str) -> Value {
    let ask = async {
        let mut up = ask_cline(app, old).await?;
        if !up.ok() {
            log::error(TAG, log::with("Failed to refresh Cline token", &refused(&mut up).await?));
            return Ok(Value::Null);
        }
        let body = up.json().await?;
        let tokens = js::or(body.g("data"), &body);
        if !tokens.g("accessToken").t() {
            return Ok(Value::Null);
        }
        let ends = if tokens.g("expiresAt").t() {
            seconds_until(tokens.g("expiresAt"))
        } else {
            [tokens.g("expiresIn"), tokens.g("expires_in")].into_iter().find(|v| v.t()).cloned().unwrap_or_else(|| 3600.into())
        };
        Ok::<_, Failed>(obj! {
            "accessToken": tokens.g("accessToken").clone(), "refreshToken": js::or(tokens.g("refreshToken"), &old.into()).clone(), "expiresIn": ends
        })
    };
    ask.await.unwrap_or_else(|e| {
        log::error(TAG, format!("Error refreshing Cline token: {}", e.message));
        Value::Null
    })
}

async fn ask_kimi(app: &App, old: &str, account: &Value) -> Result<Upstream, Failed> {
    let config = tables::provider("kimi");
    let mut headers = wire::headers(&[FORM, ACCEPT], &NULL);
    executor::hook("kimiHeaders", &mut headers, account);
    let fields = [("grant_type", "refresh_token"), ("refresh_token", old), ("client_id", config.g("clientId").s())];
    post(app, config.g("refreshUrl").s(), headers, form(&fields)).await
}
/// `refreshKimiToken(refreshToken, credentials)`
async fn kimi(app: &App, old: &str, account: &Value) -> Value {
    let ask = async {
        let mut up = ask_kimi(app, old, account).await?;
        if !up.ok() {
            log::error(TAG, log::with("Failed to refresh token for kimi", &refused(&mut up).await?));
            return Ok(Value::Null);
        }
        Ok::<_, Failed>(usual(&tokens_of(&mut up).await?, old))
    };
    ask.await.unwrap_or_else(|e| {
        log::error(TAG, log::with("Error refreshing token for kimi", &obj! { "error": e.message }));
        Value::Null
    })
}

/// `refreshNousToken(refreshToken)`: a token, and with it a key for the models.
async fn nous(app: &App, old: &str) -> Value {
    const PORTAL: &str = "https://portal.nousresearch.com/api/oauth";
    let ask = async {
        let mut headers = wire::headers(&[FORM, ACCEPT], &NULL);
        headers.push(("x-nous-refresh-token".into(), old.into()));
        let fields = [("grant_type", "refresh_token"), ("refresh_token", old), ("client_id", "hermes-cli")];
        let mut up = in_time(30, post(app, &format!("{PORTAL}/token"), headers, form(&fields))).await?;
        if !up.ok() {
            log::error(TAG, log::with("Failed to refresh Nous token", &obj! { "status": up.status, "error": up.text().await.unwrap_or_default() }));
            return Ok(Value::Null);
        }
        let tokens = up.json().await?;
        let Some(token) = tokens.g("access_token").nes() else {
            log::error(TAG, "Nous token refresh returned no access_token");
            return Ok(Value::Null);
        };
        let key = agent_key(app, &format!("{PORTAL}/agent-key"), token).await.unwrap_or_else(|e| {
            log::warn(TAG, format!("Nous agent key mint error: {}", e.message));
            Value::Null
        });
        let mut out = usual(&tokens, old);
        out.set("apiKey", js::or(key.g("api_key"), tokens.g("access_token")).clone());
        let mut own = js::empty();
        for (name, k) in [("agentKeyId", "key_id"), ("agentKeyExpiresAt", "expires_at")] {
            own.set_opt(name, key.opt(k).filter(|v| v.t()).cloned());
        }
        out.set("providerSpecificData", own);
        Ok::<_, Failed>(out)
    };
    ask.await.unwrap_or_else(|e| {
        log::error(TAG, format!("Error refreshing Nous token: {}", e.message));
        Value::Null
    })
}
async fn agent_key(app: &App, url: &str, token: &str) -> Result<Value, Failed> {
    let headers = wire::headers(&[wire::JSON, ACCEPT, ("authorization", &wire::bearer(token))], &NULL);
    let mut up = in_time(15, post(app, url, headers, r#"{"min_ttl_seconds":7200}"#.into())).await?;
    if !up.ok() {
        let error = up.text().await.unwrap_or_default();
        log::warn(TAG, log::with("Failed to mint Nous agent key, falling back to access_token", &obj! { "error": error }));
        return Ok(Value::Null);
    }
    let key = up.json().await?;
    log::info(TAG, "Nous agent key minted successfully");
    Ok(key)
}

// ── before a request ────────────────────────────────────────────────────────

/// `parseTimeMs(value)`
fn time_ms(v: &Value) -> Option<f64> {
    match v.num() {
        Some(n) => Some(if n < 1e12 { n * 1000.0 } else { n }),
        None if v.is_null() || v == "" => None,
        None => js::date_value(v).map(|ms| ms as f64),
    }
}
pub fn ends_at(seconds: &Value) -> Option<String> {
    let ms = js::to_number(seconds) * 1000.0;
    ms.is_finite().then(|| js::iso(js::now_ms() + ms as i64))
}
fn lead_ms(provider: &str) -> f64 {
    let provider = if provider == "kimi-coding" { "kimi" } else { provider };
    tables::registry_entry(provider).g("oauth").g("refreshLeadMs").num().unwrap_or(LEAD_MS)
}
/// `shouldRefreshCredentials(provider, credentials)`
pub fn is_due(provider: &str, account: &Value) -> bool {
    let ends = js::nullish(account.g("expiresAt"), account.g("tokenExpiresAt"));
    if time_ms(ends).is_some_and(|ends| ends - (js::now_ms() as f64) < lead_ms(provider)) {
        return true;
    }
    let most = tables::registry_entry(provider).g("oauth").g("maxRefreshAgeMs").num().filter(|_| account.g("refreshToken").t());
    most.is_some_and(|most| {
        let last = [account.g("lastRefreshAt"), account.g("lastRefresh"), account.g("providerSpecificData").g("lastRefreshAt")];
        let last = last.into_iter().find(|v| !v.is_null()).and_then(time_ms);
        last.is_none_or(|at| js::now_ms() as f64 - at >= most)
    })
}
/// `checkAndRefreshToken(provider, credentials)`: the account with a token that
/// still works for a while.
pub async fn check(app: &App, provider: &str, mut account: Value) -> Value {
    if !account.g("refreshToken").t() && !account.g("expiresAt").t() {
        return account;
    }
    let id = account.g("connectionId").s().to_owned();
    if let Ok(Some(latest)) = blocking(|| connections::get(&app.db, &id)) {
        let is_newer = js::date_value(latest.g("lastRefreshAt")).is_some_and(|new| js::date_value(account.g("lastRefreshAt")).is_none_or(|old| new > old));
        if is_newer && latest.g("refreshToken").t() && latest.g("refreshToken") != account.g("refreshToken") {
            for k in ["refreshToken", "accessToken", "expiresAt", "lastRefreshAt"] {
                if latest.g(k).t() {
                    account.set(k, latest.g(k).clone());
                }
            }
        }
    }
    if !is_due(provider, &account) {
        return account;
    }
    let lead = lead_ms(provider);
    let left = Some(account.g("expiresAt")).filter(|v| v.t()).and_then(js::date_value).map_or(Value::Null, |ends| js::n(js::round((ends - js::now_ms()) as f64 / 1000.0)));
    log::info(TAG, log::with("Refreshing provider credentials proactively", &obj! {
        "provider": provider, "expiresIn": left, "refreshLeadMs": js::n(lead), "lastRefreshAt": js::or(account.g("lastRefreshAt"), &NULL).clone()
    }));
    let mut new = renew(app, provider, &account).await;
    if !new.g("accessToken").t() && !new.g("apiKey").t() {
        return account;
    }
    new.set("lastRefreshAt", js::iso_now());
    keep(app, &id, &new);
    for k in ["accessToken", "apiKey", "refreshToken", "idToken", "expiresIn", "lastRefreshAt"] {
        if new.g(k).t() {
            account.set(k, new.g(k).clone());
        }
    }
    let ends = if new.g("expiresIn").t() { ends_at(new.g("expiresIn")).map(Value::from) } else { new.opt("expiresAt").cloned() };
    if let Some(ends) = ends {
        account.set("expiresAt", ends);
    }
    account
}
/// `updateProviderCredentials(connectionId, …)`
pub fn keep(app: &App, id: &str, new: &Value) {
    let mut update = js::empty();
    for k in ["accessToken", "refreshToken", "apiKey", "idToken", "lastRefreshAt", "expiresAt"] {
        update.set_opt(k, new.opt(k).filter(|v| v.t()).cloned());
    }
    if new.g("expiresIn").t() {
        update.set_opt("expiresAt", ends_at(new.g("expiresIn")).map(Value::from));
        update.set("expiresIn", new.g("expiresIn").clone());
    } else if let Some(ends) = js::date_value(new.g("expiresAt")).filter(|_| new.g("expiresAt").t()) {
        update.set("expiresAt", js::iso(ends));
        update.set("expiresIn", ((ends - js::now_ms()).div_euclid(1000)).max(1));
    }
    let kept = blocking(|| {
        // Only what is new goes into the stored data; an account on its way
        // through this program also holds the proxy that was picked for it.
        if let Some(own) = new.opt("providerSpecificData") {
            let stored = connections::get(&app.db, id)?.unwrap_or_default();
            update.set("providerSpecificData", js::spread(stored.g("providerSpecificData"), own));
        }
        connections::update(&app.db, id, &update)
    });
    match kept {
        Ok(c) => log::info(TAG, log::with("Credentials updated in localDb", &obj! { "connectionId": id, "success": c.is_some() })),
        Err(e) => log::error(TAG, log::with("Error updating credentials in localDb", &obj! { "connectionId": id, "error": e.to_string() })),
    }
}

// ── after a 401 ─────────────────────────────────────────────────────────────

/// Whether a refused request is asked again with a new token.
pub fn is_worth_it(provider: &str, account: &Value) -> bool {
    matches!(provider, "cline" | "clinepass" | "kimi" | "kimi-coding" | "codex") && account.g("refreshToken").t()
}
/// `executor.refreshCredentials(credentials)`, up to three times.
pub async fn replace(app: &App, provider: &str, account: &Value) -> Value {
    const TRIES: u64 = 3;
    let old = account.g("refreshToken").s();
    // The key says what was refused: who comes later finds the new token.
    let who = format!("{provider} after refusal");
    app.renewals.once(&who, old, async {
        for n in 0..TRIES {
            if n > 0 {
                log::debug(TAG, || format!("Retry {n}/{TRIES} after {}ms", n * 1000));
                tokio::time::sleep(Duration::from_secs(n)).await;
            }
            if let Some(new) = renewed_elsewhere(app, account) {
                return new;
            }
            match replace_once(app, provider, old, account).await {
                Ok(Some(new)) => {
                    if provider != "codex" {
                        log::info("TOKEN", format!("{provider} refreshed"));
                    }
                    return new;
                }
                Ok(None) => {}
                Err(e) => log::error("TOKEN", format!("{provider} refresh error: {}", e.message)),
            }
        }
        log::error(TAG, format!("All {TRIES} retry attempts failed"));
        Value::Null
    }).await
}
/// `executor.refreshCredentials(credentials)`, once. What failed is tried again
/// by the next one who asks.
pub async fn renew_once(app: &App, provider: &str, account: &Value) -> Value {
    if !is_worth_it(provider, account) {
        return Value::Null;
    }
    let old = account.g("refreshToken").s();
    let ask = async {
        match replace_once(app, provider, old, account).await {
            Ok(new) => new.unwrap_or_default(),
            Err(e) => {
                log::err(&format!("TOKEN {provider} refresh error: {}", e.message));
                Value::Null
            }
        }
    };
    if provider == "codex" {
        let mut new = ask.await;
        if new.g("accessToken").t() {
            new.set("lastRefreshAt", js::iso_now());
        }
        return new;
    }
    let who = format!("{provider} after refusal");
    let new = app.renewals.once(&who, old, ask).await;
    if new.is_null() {
        app.renewals.forget(&who, old);
    } else {
        log::out(&format!("TOKEN {provider} refreshed"));
    }
    new
}
async fn replace_once(app: &App, provider: &str, old: &str, account: &Value) -> Result<Option<Value>, Failed> {
    if provider == "codex" {
        let new = app.renewals.once("codex", old, codex(app, old)).await;
        // An account that is lost needs no other attempt.
        return Ok(Some(new).filter(|new| !new.is_null()));
    }
    let is_cline = provider.starts_with("cline");
    let mut up = if is_cline { ask_cline(app, old).await? } else { ask_kimi(app, old, account).await? };
    if !up.ok() {
        return Ok(None);
    }
    let body = up.json().await?;
    if !is_cline {
        return Ok(Some(usual(&body, old)));
    }
    let tokens = js::or(body.g("data"), &body);
    let mut out = js::empty();
    if let Some(token) = tokens.g("accessToken").nes() {
        out.set("accessToken", if token.starts_with("workos:") { token.to_owned() } else { format!("workos:{token}") });
    }
    out.set("refreshToken", js::or(tokens.g("refreshToken"), &old.into()).clone());
    if tokens.g("expiresAt").t() {
        out.set("expiresIn", seconds_until(tokens.g("expiresAt")));
    }
    Ok(Some(out))
}
