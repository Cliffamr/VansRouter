//! `/api/oauth`: signing in to an account of a provider (`src/lib/oauth`).
//!
//! Here are the providers this program talks to under its own name. The others,
//! and the stores of other programs on this computer, stay in Node.

use super::{ok, refuse, text, Answer, Ask, Stop};
use crate::executor;
use crate::http::{Call, Failed, Redirects, Route};
use crate::kinds::wire::{self, bearer, headers, JSON};
use crate::log;
use crate::reply::Reply;
use crate::state::{blocking, App};
use crate::tokens::{self, form, ACCEPT, FORM};
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap};
use axum::response::{IntoResponse, Response};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use vr_core::js::{self, undefined, J, JMut, Value, NULL};
use vr_core::{jsre, obj, tables};
use vr_store::connections;

const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

#[derive(Clone, Copy, PartialEq)]
enum Way {
    Code,
    Pkce,
    Browser,
    Device,
}
impl Way {
    fn of(provider: &str) -> Option<Way> {
        Some(match provider {
            "cline" => Way::Code,
            "xai" | "gitlab" => Way::Pkce,
            "kimchi" => Way::Browser,
            "kimi" | "kimi-coding" | "kilocode" | "nous" | "muse" => Way::Device,
            _ => return None,
        })
    }
    fn name(self) -> &'static str {
        match self {
            Way::Code => "authorization_code",
            Way::Pkce => "authorization_code_pkce",
            Way::Browser => "browser_token",
            Way::Device => "device_code",
        }
    }
}
/// Whether the call is answered here.
pub fn serves(method: &str, provider: &str, action: &str) -> bool {
    let Some(way) = Way::of(provider) else { return method == "POST" && (provider, action) == ("zed", "import") };
    match (method, action) {
        ("GET", "authorize" | "device-code" | "start-proxy" | "poll-status" | "stop-proxy") => true,
        ("POST", "exchange") => way != Way::Device,
        ("POST", "poll") => way == Way::Device,
        ("POST", "manual-code") => true,
        ("POST", "pat") => provider == "gitlab",
        _ => false,
    }
}

fn config(provider: &str) -> &'static Value {
    tables::registry_entry(if provider == "kimi-coding" { "kimi" } else { provider }).g("oauth")
}
fn client_id(provider: &str) -> String {
    let own = ["KIMI_CODING_OAUTH_CLIENT_ID", "KIMI_OAUTH_CLIENT_ID"].iter().find_map(|n| js::env(n).filter(|v| !v.is_empty()));
    match own.filter(|_| provider.starts_with("kimi")) {
        Some(id) => id,
        None => config(provider).g("clientId").nes().unwrap_or(tables::provider(provider).g("clientId").s()).to_owned(),
    }
}

/// What an `Error` thrown on the way becomes.
fn thrown(what: &str, e: &Failed) -> Reply {
    log::out(&format!("{what}: {}: {}", class(&e.message), e.message));
    Reply::plain(500, &obj! { "error": e.message.clone() })
}
/// How JS calls the error with this text.
fn class(message: &str) -> &'static str {
    let begins = |list: &[&str]| list.iter().any(|s| message.starts_with(s));
    if begins(&["fetch failed", "Cannot read", "Body is unusable", "Failed to parse URL", "terminated"]) {
        "TypeError"
    } else if message == "Invalid time value" {
        "RangeError"
    } else if message.ends_with("is not valid JSON") || begins(&["Unexpected end of JSON", "Expected ", "Unexpected non-whitespace"]) {
        "SyntaxError"
    } else {
        "Error"
    }
}
/// A field of an answer. `null` has none, and JS says so.
fn of<'a>(v: &'a Value, key: &str) -> Result<&'a Value, Failed> {
    if v.is_null() { Err(Failed::new(format!("Cannot read properties of null (reading '{key}')"))) } else { Ok(v.g(key)) }
}
/// The same as a field that may be `undefined`.
fn field(v: &Value, key: &str) -> Value {
    v.opt(key).cloned().unwrap_or_else(undefined)
}
/// The first that is truthy, or `last`.
fn first(list: &[&Value], last: Value) -> Value {
    list.iter().find(|v| v.t()).map_or(last, |v| (*v).clone())
}
async fn post(app: &App, url: &str, head: &[(&str, &str)], body: String) -> Result<executor::Upstream, Failed> {
    wire::send(app, Call::post(url, headers(head, &NULL), body, &Route::default())).await
}
async fn get(app: &App, url: &str, head: &[(&str, &str)]) -> Result<executor::Upstream, Failed> {
    wire::send(app, Call::get(url, headers(head, &NULL), &Route::default())).await
}

// ── the first step ──────────────────────────────────────────────────────────

pub async fn read(ask: &Ask<'_>) -> Answer {
    let (provider, action) = ask.id.split_once('/').unwrap_or_default();
    let Some(way) = Way::of(provider) else { return Err(Stop::Node) };
    let is_xai = provider == "xai";
    match action {
        "authorize" => ok(&authorize(ask, provider, way).await),
        "device-code" if way != Way::Device => refuse(400, "Provider does not support device code flow"),
        "device-code" => match device_code(ask.app, provider).await {
            Ok(mut found) => {
                if !found.g("codeVerifier").t() {
                    found.set("codeVerifier", js::b64url(js::random_bytes::<32>()));
                }
                ok(&found)
            }
            Err(e) => Ok(thrown("OAuth GET error", &e)),
        },
        "poll-status" if !is_xai => refuse(400, "Poll only supported for codex/xai"),
        _ if !is_xai => refuse(400, "Proxy only supported for codex/xai"),
        "poll-status" => match ask.query("state") {
            "" => refuse(400, "Missing state"),
            state => ok(&ask.app.xai.status(state)),
        },
        "stop-proxy" => {
            ask.app.xai.stop();
            super::done()
        }
        _ => match ask.query("app_port") {
            "" => refuse(400, "Missing app_port"),
            port => {
                let mut out = ask.app.xai.start(ask.app, js::num_to_string(js::str_to_number(port))).await;
                let [state, verifier, back] = ["state", "code_verifier", "redirect_uri"].map(|k| ask.query(k));
                let is_known = out.g("success").t() && ![state, verifier, back].contains(&"");
                if is_known {
                    ask.app.xai.expect(state, verifier, back);
                }
                out.set("serverSide", is_known);
                ok(&out)
            }
        },
    }
}

/// `generateAuthData(provider, redirectUri, meta)`
async fn authorize(ask: &Ask<'_>, provider: &str, way: Way) -> Value {
    let c = config(provider);
    let back = Some(ask.query("redirect_uri")).filter(|u| !u.is_empty()).unwrap_or("http://localhost:8080/callback");
    let is_xai = provider == "xai";
    let verifier = if is_xai { js::b64url(js::random_bytes::<96>()) } else { js::b64url(js::random_bytes::<32>()) };
    let (challenge, state) = (js::b64url(js::hex_decode(&js::sha256_hex(&verifier)).unwrap_or_default()), js::b64url(js::random_bytes::<32>()));
    let url = match provider {
        "xai" => {
            let (at, id) = (&tokens::xai_places(ask.app).await.0, client_id(provider));
            let nonce = js::random_hex(16);
            let fields = [
                ("response_type", "code"), ("client_id", &*id), ("redirect_uri", back),
                ("scope", "openid profile email offline_access grok-cli:access api:access"),
                ("code_challenge", &*challenge), ("code_challenge_method", "S256"), ("state", &*state), ("nonce", &*nonce),
                ("plan", "generic"), ("referrer", "vansrouter"),
            ];
            let fields: Vec<String> = fields.iter().map(|(k, v)| format!("{k}={}", js::encode_uri_component(v))).collect();
            Value::from(format!("{at}?{}", fields.join("&")))
        }
        "gitlab" => {
            let base = Some(ask.query("baseUrl")).filter(|u| !u.is_empty()).unwrap_or(c.g("defaultBaseUrl").s());
            let fields = [
                ("client_id", ask.query("clientId")), ("redirect_uri", back), ("response_type", "code"), ("state", &*state),
                ("scope", c.g("scope").s()), ("code_challenge", &*challenge), ("code_challenge_method", c.g("codeChallengeMethod").s()),
            ];
            format!("{base}{}?{}", c.g("authorizeUrlPath").s(), form(&fields)).into()
        }
        "cline" => {
            let fields = [("client_type", "extension"), ("callback_url", back), ("redirect_uri", back)];
            format!("{}?{}", c.g("authorizeUrl").s(), form(&fields)).into()
        }
        "kimchi" => format!("{}/cli-auth?{}", c.g("webAppUrl").s().trim_end_matches('/'), form(&[("callback", back), ("state", &*state)])).into(),
        _ => Value::Null,
    };
    let mut out = obj! {
        "authUrl": url, "state": state, "codeVerifier": verifier, "codeChallenge": challenge, "redirectUri": back, "flowType": way.name()
    };
    if is_xai {
        out.set("fixedPort", XAI_PORT);
    }
    out.set("callbackPath", "/callback");
    out
}

/// `requestDeviceCode(provider)`
async fn device_code(app: &App, provider: &str) -> Result<Value, Failed> {
    let (c, id) = (config(provider), client_id(provider));
    let url = c.g("deviceCodeUrl").s();
    let picked = |data: &Value, keys: &[&str]| {
        let mut out = js::empty();
        keys.iter().for_each(|k| out.set_opt(k, data.opt(k).cloned()));
        out
    };
    match provider {
        "kilocode" => {
            let mut up = post(app, c.g("initiateUrl").s(), &[JSON], String::new()).await?;
            if up.status == 429 {
                return Err(Failed::new("Too many pending authorization requests. Please try again later."));
            }
            let data = wanted(&mut up, "Device auth initiation failed").await?;
            let (code, at) = (of(&data, "code")?, data.opt("verificationUrl"));
            let mut out = js::empty();
            for (k, v) in [("device_code", Some(code)), ("user_code", Some(code)), ("verification_uri", at), ("verification_uri_complete", at)] {
                out.set_opt(k, v.filter(|_| data.has("code") || !k.ends_with("_code")).cloned());
            }
            out.set("expires_in", first(&[data.g("expiresIn")], 300.into()));
            out.set("interval", 3);
            Ok(out)
        }
        "nous" => {
            let fields = [("client_id", &*id), ("scope", c.g("scope").s())];
            let mut up = post(app, url, &[FORM, ACCEPT], form(&fields)).await?;
            let data = wanted(&mut up, "Nous device code request failed").await?;
            of(&data, "device_code")?;
            Ok(picked(&data, &["device_code", "user_code", "verification_uri", "verification_uri_complete", "expires_in", "interval"]))
        }
        "muse" => {
            let mut up = post(app, url, &[FORM, ACCEPT, MUSE_API], form(&[("client_id", &*id)])).await?;
            let data = wanted(&mut up, "Muse Code device code request failed").await?;
            of(&data, "codeVerifier")?;
            Ok(js::spread(&js::empty(), &data))
        }
        _ => {
            let device = js::uuid();
            let mut head = headers(&[FORM, ACCEPT], &NULL);
            executor::hook("kimiHeaders", &mut head, &obj! { "providerSpecificData": obj! { "deviceId": device.clone() } });
            let mut up = wire::send(app, Call::post(url, head, form(&[("client_id", &*id)]), &Route::default())).await?;
            let data = wanted(&mut up, "Device code request failed").await?;
            of(&data, "device_code")?;
            let page = c.g("authorizeDeviceUrl").s();
            let mut out = picked(&data, &["device_code", "user_code"]);
            out.set("verification_uri", first(&[data.g("verification_uri")], page.into()));
            let whole = format!("{page}?user_code={}", js::opt_to_string(data.opt("user_code")));
            out.set("verification_uri_complete", first(&[data.g("verification_uri_complete")], whole.into()));
            out.set_opt("expires_in", data.opt("expires_in").cloned());
            out.set("interval", first(&[data.g("interval")], 5.into()));
            out.set("_kimiDeviceId", device);
            Ok(out)
        }
    }
}
/// The JSON of a good answer.
async fn wanted(up: &mut executor::Upstream, wrong: &str) -> Result<Value, Failed> {
    if !up.ok() {
        return Err(Failed::new(format!("{wrong}: {}", up.text().await?)));
    }
    up.json().await
}

// ── the second step ─────────────────────────────────────────────────────────

pub async fn write(ask: &Ask<'_>) -> Answer {
    let (provider, action) = ask.id.split_once('/').unwrap_or_default();
    match (provider, action) {
        ("zed", _) => return zed(ask).await,
        (_, "pat") => return gitlab_token(ask).await,
        _ => {}
    }
    let Ok(body) = &ask.sent else { return refuse(400, "Invalid or empty request body") };
    if !body.is_object() {
        return Err(Stop::Node);
    }
    let answer = match action {
        "exchange" => {
            let (code, back, verifier) = (text(body, "code")?, text(body, "redirectUri")?, text(body, "codeVerifier")?);
            if code.starts_with("eyJ") && code.contains('.') {
                direct(ask.app, provider, code)
            } else if code.is_empty() || back.is_empty() || (verifier.is_empty() && !matches!(provider, "cline" | "kimchi")) {
                return refuse(400, "Missing required fields");
            } else {
                let meta = body.g("meta");
                [text(meta, "baseUrl")?, text(meta, "clientId")?, text(meta, "clientSecret")?];
                match exchange(ask.app, provider, code, back, verifier, meta).await {
                    Ok(tokens) => keep(ask.app, provider, &tokens).map(|c| success(&c)),
                    Err(e) => Err(e),
                }
            }
        }
        "poll" => {
            let (code, verifier) = (text(body, "deviceCode")?, text(body, "codeVerifier")?);
            if code.is_empty() {
                return refuse(400, "Missing device code");
            }
            if provider == "muse" && verifier.is_empty() {
                return refuse(400, "Missing code verifier");
            }
            let device = text(body.g("extraData"), "_kimiDeviceId")?;
            poll(ask.app, provider, code, device).await
        }
        _ if provider != "xai" => return refuse(400, "Manual code only supported for xai"),
        _ => {
            let given = |k: &str| js::trim(&if body.g(k).t() { js::to_string(body.g(k)) } else { String::new() }).to_owned();
            pasted(ask.app, &given("code"), &given("state")).await
        }
    };
    match answer {
        Ok(found) => ok(&found),
        Err(e) => Ok(thrown("OAuth POST error", &e)),
    }
}

fn short(c: &Value) -> Value {
    let mut out = js::empty();
    ["id", "provider", "email", "displayName"].iter().for_each(|k| out.set_opt(k, c.opt(k).cloned()));
    out
}
fn success(c: &Value) -> Value {
    obj! { "success": true, "connection": short(c) }
}
/// `createProviderConnection(…)` with what a provider gave.
fn keep(app: &App, provider: &str, tokens: &Value) -> Result<Value, Failed> {
    let ends = match tokens.g("expiresIn") {
        seconds if seconds.t() && !js::is_undefined(seconds) => tokens::ends_at(seconds).ok_or_else(|| Failed::new("Invalid time value"))?.into(),
        _ => Value::Null,
    };
    let mut account = js::spread(&obj! { "provider": provider, "authType": "oauth" }, tokens);
    account.set("expiresAt", ends);
    account.set("testStatus", "active");
    store(app, &account)
}
fn store(app: &App, account: &Value) -> Result<Value, Failed> {
    blocking(|| connections::create(&app.db, account)).map_err(|e| Failed::new(e.to_string()))
}
/// What the middle of a JWT says, `Null` when it is none.
fn claims(token: &Value) -> Value {
    let parts: Vec<&str> = token.s().split('.').collect();
    if parts.len() == 3 { middle(parts[1]) } else { Value::Null }
}
fn middle(part: &str) -> Value {
    js::parse_ok(&String::from_utf8_lossy(&js::b64_decode(part))).unwrap_or_default()
}
/// An access token in place of a code.
fn direct(app: &App, provider: &str, token: &str) -> Result<Value, Failed> {
    let (known, own) = (claims(&token.into()), middle(token.split('.').nth(1).unwrap_or_default()));
    let more = known.g("https://api.openai.com/auth");
    let mut data = obj! { "authMethod": "access_token" };
    for (k, a, b) in [("chatgptAccountId", "chatgpt_account_id", "account_id"), ("chatgptPlanType", "chatgpt_plan_type", "plan_type")] {
        let found = first(&[more.g(a), known.g(b), own.g(b)], Value::Null);
        data.set_opt(k, Some(found).filter(|v| v.t()));
    }
    let email = first(&[known.g("email"), own.g("email")], Value::Null);
    let account = obj! {
        "provider": provider, "authType": "access_token", "accessToken": token, "email": email, "providerSpecificData": data, "testStatus": "active"
    };
    Ok(success(&store(app, &account)?))
}

/// `exchangeTokens(provider, code, …)`: the fields of an account.
async fn exchange(app: &App, provider: &str, code: &str, back: &str, verifier: &str, meta: &Value) -> Result<Value, Failed> {
    let c = config(provider);
    match provider {
        "xai" => {
            let id = client_id(provider);
            let fields = [("grant_type", "authorization_code"), ("client_id", &*id), ("code", code), ("redirect_uri", back), ("code_verifier", verifier)];
            let mut up = post(app, &tokens::xai_places(app).await.1, &[FORM, ACCEPT], form(&fields)).await?;
            let tokens = wanted(&mut up, "xAI token exchange failed").await?;
            of(&tokens, "access_token")?;
            let mut out = usual(&tokens);
            let who = claims(tokens.g("id_token"));
            let email = first(&[who.g("email"), who.g("preferred_username"), who.g("sub")], Value::Null);
            out.set_opt("email", Some(email).filter(|e| e.t()));
            if tokens.g("id_token").t() {
                out.set("providerSpecificData", obj! { "idToken": tokens.g("id_token").clone() });
            }
            Ok(out)
        }
        "gitlab" => {
            let base = meta.g("baseUrl").nes().unwrap_or(c.g("defaultBaseUrl").s());
            let id = meta.g("clientId").s();
            let mut fields = vec![("client_id", id), ("grant_type", "authorization_code"), ("code", code), ("redirect_uri", back), ("code_verifier", verifier)];
            fields.extend(meta.g("clientSecret").nes().map(|s| ("client_secret", s)));
            let mut up = post(app, &format!("{base}{}", c.g("tokenUrlPath").s()), &[FORM, ACCEPT], form(&fields)).await?;
            let tokens = wanted(&mut up, "GitLab token exchange failed").await?;
            of(&tokens, "access_token")?;
            let auth = bearer(&js::opt_to_string(tokens.opt("access_token")));
            let mut up = get(app, &format!("{base}{}", c.g("userInfoUrlPath").s()), &[("Authorization", &auth)]).await?;
            let user = if up.ok() { up.json().await? } else { js::empty() };
            let mut out = usual(&tokens);
            out.set("providerSpecificData", obj! {
                "username": first(&[user.g("username")], "".into()), "email": first(&[user.g("email"), user.g("public_email")], "".into()),
                "name": first(&[user.g("name")], "".into()), "baseUrl": base, "clientId": id, "authKind": "oauth"
            });
            Ok(out)
        }
        "cline" => {
            let tokens = match cline_code(code) {
                Some(t) => obj! {
                    "access": field(&t, "accessToken"), "refresh": field(&t, "refreshToken"), "email": field(&t, "email"), "ends": field(&t, "expiresAt"),
                    "first": field(&t, "firstName"), "last": field(&t, "lastName")
                },
                None => {
                    let body = obj! { "grant_type": "authorization_code", "code": code, "client_type": "extension", "redirect_uri": back };
                    let mut up = post(app, c.g("tokenExchangeUrl").s(), &[JSON, ACCEPT], js::stringify(&body)).await?;
                    let all = wanted(&mut up, "Cline token exchange failed").await?;
                    let data = of(&all, "data")?;
                    let either = |k: &str| if data.g(k).t() { data.g(k).clone() } else { field(&all, k) };
                    obj! {
                        "access": either("accessToken"), "refresh": either("refreshToken"), "email": first(&[data.g("userInfo").g("email")], "".into()),
                        "ends": either("expiresAt"), "first": undefined(), "last": undefined()
                    }
                }
            };
            let ends = tokens.g("ends");
            let left = if !ends.t() || js::is_undefined(ends) { 3600.into() } else { js::date_value(ends).map_or(Value::Null, |ms| (ms - js::now_ms()).div_euclid(1000).into()) };
            Ok(obj! {
                "accessToken": tokens.g("access").clone(), "refreshToken": tokens.g("refresh").clone(), "expiresIn": left, "email": tokens.g("email").clone(),
                "providerSpecificData": obj! { "firstName": tokens.g("first").clone(), "lastName": tokens.g("last").clone() }
            })
        }
        _ => {
            let token = js::trim(code);
            if token.is_empty() {
                return Err(Failed::new("Missing Kimchi token"));
            }
            let auth = bearer(token);
            let head = [ACCEPT, ("Authorization", &*auth)];
            let up = get(app, c.g("validationUrl").s(), &head).await?;
            if !up.ok() {
                return Err(Failed::new(format!("Kimchi token validation failed: {}", up.status)));
            }
            let user = match get(app, c.g("userInfoUrl").s(), &head).await {
                Ok(mut up) if up.ok() => up.json().await.unwrap_or_default(),
                _ => Value::Null,
            };
            let id = if user.g("id").t() { js::to_string(user.g("id")) } else { String::new() };
            let name = first(&[user.g("username")], "".into());
            let nobody = if id.is_empty() { Value::Null } else { format!("kimchi-user-{id}").into() };
            Ok(obj! {
                "accessToken": token, "refreshToken": NULL.clone(), "email": first(&[user.g("email")], nobody), "displayName": first(&[user.g("name"), &name], Value::Null),
                "providerSpecificData": obj! { "authMethod": "browser_token", "userId": id, "username": name }
            })
        }
    }
}
fn usual(tokens: &Value) -> Value {
    obj! {
        "accessToken": field(tokens, "access_token"), "refreshToken": field(tokens, "refresh_token"), "expiresIn": field(tokens, "expires_in"), "scope": field(tokens, "scope")
    }
}
/// Cline's codes hold the tokens themselves.
fn cline_code(code: &str) -> Option<Value> {
    let read = String::from_utf8_lossy(&js::b64_decode(code)).into_owned();
    js::parse_ok(&read[..=read.rfind('}')?])
}

/// `pollForToken(…)`: whether somebody has said yes by now.
async fn poll(app: &App, provider: &str, code: &str, device: &str) -> Result<Value, Failed> {
    let (is_ok, data) = polled(app, provider, code, device).await?;
    let error = of(&data, if is_ok { "access_token" } else { "error" })?;
    let waits = |e: &Value| e == "authorization_pending" || e == "slow_down";
    if !is_ok || (!error.t() && waits(data.g("error"))) {
        let why = if is_ok { first(&[data.g("error_description")], field(&data, "message")) } else { field(&data, "error_description") };
        return Ok(js::defined(&obj! { "success": false, "error": field(&data, "error"), "errorDescription": why, "pending": waits(data.g("error")) }));
    }
    if !error.t() {
        let why = first(&[data.g("error_description"), data.g("message")], "No access token received".into());
        return Ok(obj! { "success": false, "error": first(&[data.g("error")], "no_access_token".into()), "errorDescription": why, "pending": false });
    }
    let tokens = match provider {
        "kilocode" => {
            let mut out = obj! { "accessToken": error.clone(), "refreshToken": NULL.clone(), "expiresIn": NULL.clone(), "email": field(&data, "_userEmail") };
            if data.g("_orgId").t() {
                out.set("providerSpecificData", obj! { "orgId": data.g("_orgId").clone() });
            }
            out
        }
        "nous" => {
            let key = nous_key(app, error).await;
            let mut out = usual(&data);
            out.set("apiKey", first(&[key.g("api_key")], error.clone()));
            let mut own = obj! { "inferenceBaseUrl": "https://inference-api.nousresearch.com/v1" };
            for (name, k) in [("agentKeyId", "key_id"), ("agentKeyExpiresAt", "expires_at")] {
                own.set_opt(name, key.opt(k).filter(|v| v.t()).cloned());
            }
            out.set("providerSpecificData", own);
            out
        }
        "muse" => match muse_key(app, error).await {
            Ok(key) => obj! {
                "accessToken": key.g("api_key").clone(), "refreshToken": NULL.clone(), "expiresIn": NULL.clone(),
                "email": key.g("user_email").nes().map(|e| js::trim(e).to_lowercase()).filter(|e| !e.is_empty()).map_or_else(undefined, Value::from),
                "providerSpecificData": obj! {
                    "authMethod": "device_code", "oauthAccessToken": error.clone(), "subscriptionTier": first(&[key.g("subs_tier_name")], Value::Null)
                }
            },
            Err(e) => {
                log::err(&format!("[oauth] muse postExchange failed: {}", e.message));
                return Ok(obj! { "success": false, "error": "exchange_failed", "errorDescription": e.message, "pending": false, "fatal": true });
            }
        },
        _ => {
            let mut own = obj! { "authMethod": "device_code" };
            if !device.is_empty() {
                own.set("deviceId", device);
            }
            js::spread(&js::omit(&usual(&data), &["scope"]), &obj! { "providerSpecificData": own })
        }
    };
    let made = keep(app, if provider == "kimi-coding" { "kimi" } else { provider }, &tokens)?;
    Ok(obj! { "success": true, "connection": js::omit(&short(&made), &["email", "displayName"]) })
}
/// `provider.pollToken(…)`: whether the answer is one, and what it says.
async fn polled(app: &App, provider: &str, code: &str, device: &str) -> Result<(bool, Value), Failed> {
    let c = config(provider);
    if provider == "kilocode" {
        let no = |error: &str, why: Value| Ok((false, js::defined(&obj! { "error": error, "error_description": why })));
        let mut up = get(app, &format!("{}/{code}", c.g("pollUrlBase").s()), &[]).await?;
        match up.status {
            202 => return no("authorization_pending", undefined()),
            403 => return no("access_denied", "Authorization denied by user".into()),
            410 => return no("expired_token", "Authorization code expired".into()),
            status if !up.ok() => return no("poll_failed", format!("Poll failed: {status}").into()),
            _ => {}
        }
        let data = up.json().await?;
        if of(&data, "status")? != "approved" || !data.g("token").t() {
            return no("authorization_pending", undefined());
        }
        let auth = bearer(&js::to_string(data.g("token")));
        let organization = async {
            let mut up = get(app, &format!("{}/api/profile", c.g("apiBaseUrl").s()), &[("Authorization", &auth)]).await.ok().filter(|up| up.ok())?;
            Some(up.json().await.ok()?.g("organizations").at(0).g("id").clone())
        };
        let organization = organization.await.unwrap_or_default();
        return Ok((true, obj! { "access_token": data.g("token").clone(), "_userEmail": field(&data, "userEmail"), "_orgId": organization }));
    }
    let id = client_id(provider);
    let mut head = headers(&[FORM, ACCEPT], &NULL);
    let fields = match provider {
        "muse" => {
            head.push((MUSE_API.0.into(), MUSE_API.1.into()));
            [("grant_type", DEVICE_GRANT), ("device_code", code), ("client_id", &*id)]
        }
        "nous" => [("grant_type", DEVICE_GRANT), ("client_id", &*id), ("device_code", code)],
        _ => {
            executor::hook("kimiHeaders", &mut head, &obj! { "providerSpecificData": obj! { "deviceId": device } });
            [("grant_type", DEVICE_GRANT), ("client_id", &*id), ("device_code", code)]
        }
    };
    let mut up = wire::send(app, Call::post(c.g("tokenUrl").s(), head, form(&fields), &Route::default())).await?;
    let (is_ok, read) = (up.ok(), up.json().await);
    let data = match (read, provider) {
        (Ok(data), _) => data,
        // Node reads the answer again there, and cannot.
        (Err(_), "muse") => return Err(Failed::new("Body is unusable: Body has already been read")),
        (Err(_), "nous") => obj! { "error": "invalid_response", "error_description": "" },
        (Err(_), _) => obj! { "error": "invalid_response", "error_description": "non-json token response" },
    };
    if provider.starts_with("kimi") {
        let error = of(&data, "error")?;
        return Ok((is_ok || data.g("access_token").t() || error.t(), data));
    }
    let waits = data.g("error") == "authorization_pending" || data.g("error") == "slow_down";
    Ok((is_ok || waits, data))
}

/// A key for the models of Nous; without one, the token does.
async fn nous_key(app: &App, token: &Value) -> Value {
    let auth = bearer(&js::to_string(token));
    let ask = async {
        let mut up = post(app, config("nous").g("agentKeyUrl").s(), &[JSON, ACCEPT, ("Authorization", &auth)], r#"{"min_ttl_seconds":7200}"#.into()).await?;
        if !up.ok() {
            let why = up.text().await.unwrap_or_default();
            log::err(&format!("[oauth] Nous agent key mint failed ({}): {why}", up.status));
            return Ok(Value::Null);
        }
        let key = up.json().await?;
        of(&key, "api_key")?;
        Ok::<_, Failed>(key)
    };
    ask.await.unwrap_or_else(|e| {
        log::err(&format!("[oauth] Nous agent key mint error: {}", e.message));
        Value::Null
    })
}

const MUSE_API: (&str, &str) = ("x-api-version", "1.0.0");
/// The key that belongs to a Muse Code subscription.
async fn muse_key(app: &App, token: &Value) -> Result<Value, Failed> {
    let auth = bearer(&js::to_string(token));
    let head = headers(&[ACCEPT, ("Authorization", &auth), JSON, MUSE_API], &NULL);
    let mut tries = 0;
    let mut up = loop {
        let direct = Route::default();
        let mut call = Call::post("https://api.meta.ai/muse-code/key", head.clone(), r#"{"onboard":true}"#, &direct);
        call.redirects = Redirects::Fail;
        let up = wire::send(app, call).await?;
        if (up.status != 429 && up.status < 500) || tries == 2 {
            break up;
        }
        tries += 1;
        tokio::time::sleep(Duration::from_secs(5 * tries)).await;
    };
    let said = up.text().await?;
    let read = js::parse_ok(&said);
    if !up.ok() {
        let known = read.unwrap_or_default();
        let parts: Vec<String> = ["title", "detail"].iter().map(|k| known.g(k)).filter(|v| v.t()).map(js::to_string).collect();
        let why = match known.g("action_url") {
            _ if parts.is_empty() => format!("{} {}", up.status, js::head(&said, 200)),
            url if url.t() => format!("{} — {}", parts.join(": "), js::to_string(url)),
            _ => parts.join(": "),
        };
        return Err(Failed::new(format!("Muse Code key mint failed: {why}")));
    }
    let key = read.ok_or_else(|| Failed::new("Muse Code key mint returned invalid JSON"))?;
    if of(&key, "is_subs_active")? == &Value::Bool(false) {
        return Err(Failed::new("Muse Code subscription is inactive — activate it on muse.ai first"));
    }
    if key.g("api_key").t() {
        return Ok(key);
    }
    let page = first(&[key.g("action_url"), key.g("require_payment_action_url")], Value::Null);
    Err(Failed::new(match page.t() {
        true => format!("Muse Code subscription required: {}", js::to_string(&page)),
        false if key.g("require_payment").t() => "Muse Code subscription required".into(),
        false => "Muse Code key response is missing api_key".into(),
    }))
}

// ── tokens somebody pastes ──────────────────────────────────────────────────

/// `POST /api/oauth/gitlab/pat`
async fn gitlab_token(ask: &Ask<'_>) -> Answer {
    let Ok(body) = &ask.sent else { return refuse(400, "Invalid request body") };
    if !body.is_object() {
        return Err(Stop::Node);
    }
    let (token, base) = (js::trim(text(body, "token")?), js::trim(text(body, "baseUrl")?));
    if token.is_empty() {
        return refuse(400, "Personal Access Token is required");
    }
    let base = if base.is_empty() { "https://gitlab.com" } else { base.strip_suffix('/').unwrap_or(base) };
    let work = async {
        let mut up = get(ask.app, &format!("{base}/api/v4/user"), &[("Private-Token", token), ACCEPT]).await?;
        if !up.ok() {
            return Ok(Err(format!("GitLab token verification failed: {}", up.text().await?)));
        }
        let user = up.json().await?;
        let email = first(&[of(&user, "email")?, user.g("public_email")], "".into());
        let or_empty = |k: &str| first(&[user.g(k)], "".into());
        let account = obj! {
            "provider": "gitlab", "authType": "oauth", "accessToken": token, "refreshToken": NULL.clone(), "expiresAt": NULL.clone(), "email": email.clone(),
            "displayName": first(&[user.g("name"), user.g("username")], email.clone()), "testStatus": "active",
            "providerSpecificData": obj! {
                "username": or_empty("username"), "email": email, "name": or_empty("name"), "baseUrl": base, "authKind": "personal_access_token"
            }
        };
        store(ask.app, &account).map(|_| Ok(()))
    };
    match work.await {
        Ok(Ok(())) => super::done(),
        Ok(Err(why)) => refuse(401, why),
        Err(e) => {
            log::err(&format!("GitLab PAT auth error: {}: {}", class(&e.message), e.message));
            Ok(Reply::plain(500, &obj! { "error": e.message }))
        }
    }
}

/// `POST /api/oauth/zed/import`
async fn zed(ask: &Ask<'_>) -> Answer {
    let body = match &ask.sent {
        Ok(body) => body,
        Err(why) => return Ok(thrown("Zed import token error", &Failed::new(why.clone()))),
    };
    let token = js::trim(body.g("accessToken").s());
    let user = if body.g("userId").is_null() { String::new() } else { js::trim(&js::to_string(body.g("userId"))).to_owned() };
    let system = Some(js::trim(body.g("systemId").s())).filter(|s| !s.is_empty()).map_or_else(js::uuid, str::to_owned);
    if token.is_empty() {
        return refuse(400, "Access token is required");
    }
    if user.is_empty() {
        return refuse(400, "User id is required");
    }
    let who = async {
        let auth = format!("{user} {token}");
        let mut up = get(ask.app, "https://cloud.zed.dev/client/users/me", &[ACCEPT, ("Authorization", &auth), ("x-zed-system-id", &system)]).await?;
        let said = up.text().await?;
        let read = js::parse_ok(&said).unwrap_or_else(|| obj! { "raw": said.clone() });
        if up.ok() {
            return Ok(if said.is_empty() { Value::Null } else { read });
        }
        let why = first(&[read.g("message"), read.g("error").g("message"), read.g("error"), &said.clone().into()], format!("HTTP {}", up.status).into());
        Err(Failed::new(js::to_string(&why)))
    };
    let who = match who.await {
        Ok(who) => who,
        Err(e) => return refuse(401, if e.message.is_empty() { "Zed token validation failed".into() } else { e.message }),
    };
    let all = who.g("organizations").arr();
    let own = all.iter().find(|o| o.g("is_personal").t()).or(all.first()).unwrap_or(&NULL);
    let organization = [who.g("default_organization_id"), who.g("defaultOrganizationId")].into_iter().find(|v| v.t()).map(zed_id).filter(|id| !id.is_empty());
    let account = obj! {
        "provider": "zed", "authType": "oauth", "accessToken": token, "refreshToken": NULL.clone(), "expiresAt": NULL.clone(),
        "email": first(&[who.g("email")], Value::Null),
        "displayName": first(&[who.g("name"), who.g("display_name"), who.g("username")], format!("Zed {user}").into()),
        "providerSpecificData": obj! { "authMethod": "imported", "userId": user, "systemId": system, "organizationId": organization.unwrap_or_else(|| zed_id(own.g("id"))) },
        "testStatus": "active"
    };
    match store(ask.app, &account) {
        Ok(c) => ok(&success(&c)),
        Err(e) => Ok(thrown("Zed import token error", &e)),
    }
}
/// `normalizeOrganizationId(value)`: a text, or something with one in it.
fn zed_id(v: &Value) -> String {
    [v, v.at(0), v.g("id")].into_iter().find_map(|v| v.as_str()).map_or_else(|| if v.t() { js::to_string(v) } else { String::new() }, str::to_owned)
}

// ── where xAI sends the browser back to ─────────────────────────────────────

/// The only address xAI accepts for this.
const XAI_PORT: u16 = 56121;
const XAI_WAITS: Duration = Duration::from_secs(300);

#[derive(Default)]
pub struct Expected {
    /// What was begun, by `state`.
    begun: Mutex<HashMap<String, Value>>,
    listening: Mutex<Option<CancellationToken>>,
}
impl Expected {
    fn begun(&self) -> std::sync::MutexGuard<'_, HashMap<String, Value>> {
        self.begun.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn listening(&self) -> std::sync::MutexGuard<'_, Option<CancellationToken>> {
        self.listening.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn expect(&self, state: &str, verifier: &str, back: &str) {
        let session = obj! { "codeVerifier": verifier, "redirectUri": back, "status": "pending", "createdAt": js::now_ms() };
        self.begun().insert(state.into(), session);
    }
    /// What the page asks for again and again; an end is told once.
    fn status(&self, state: &str) -> Value {
        let mut begun = self.begun();
        let Some(session) = begun.get(state) else { return obj! { "status": "unknown" } };
        if session.g("status") == "pending" { obj! { "status": "pending" } } else { begun.remove(state).unwrap_or_default() }
    }
    fn stop(&self) {
        if let Some(server) = self.listening().take() {
            server.cancel();
        }
    }
    /// Listens until somebody comes back, for five minutes.
    async fn start(&self, app: &Arc<App>, dashboard: String) -> Value {
        if self.listening().is_some() {
            return obj! { "success": true };
        }
        // One that was just stopped needs a moment to let go of the port.
        let mut tries = 0;
        let socket = loop {
            match tokio::net::TcpListener::bind(("127.0.0.1", XAI_PORT)).await {
                Ok(socket) => break socket,
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && tries < 5 => tries += 1,
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => return obj! { "success": false, "reason": "port_busy" },
                Err(e) => return obj! { "success": false, "reason": e.to_string() },
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        };
        let over = CancellationToken::new();
        if let Some(other) = self.listening().replace(over.clone()) {
            other.cancel();
        }
        let server = axum::Router::new().fallback(come_back).with_state((app.clone(), dashboard));
        let until = over.clone();
        tokio::spawn(async move { axum::serve(socket, server).with_graceful_shutdown(async move { until.cancelled().await }).await });
        let app = app.clone();
        tokio::spawn(async move {
            if tokio::time::timeout(XAI_WAITS, over.cancelled()).await.is_err() {
                app.xai.stop();
            }
        });
        obj! { "success": true }
    }
}
/// The end of a sign-in at xAI.
async fn finish(app: &App, code: &str, session: &Value) -> Result<Value, Failed> {
    keep(app, "xai", &exchange(app, "xai", code, session.g("redirectUri").s(), session.g("codeVerifier").s(), &NULL).await?)
}
/// A code the user copied by hand (`completeXaiManualCode`).
async fn pasted(app: &App, code: &str, state: &str) -> Result<Value, Failed> {
    let session = app.xai.begun().get(state).cloned();
    let session = session.ok_or_else(|| Failed::new("xAI OAuth session not found; restart the login flow and paste the code again"))?;
    if code.is_empty() {
        return Err(Failed::new("Missing xAI authorization code"));
    }
    let made = finish(app, code, &session).await;
    app.xai.begun().remove(state);
    app.xai.stop();
    Ok(success(&made?))
}
async fn come_back(State((app, dashboard)): State<(Arc<App>, String)>, headers: HeaderMap, request: Request) -> Response {
    if !matches!(request.uri().path(), "/callback" | "/auth/callback") {
        return (axum::http::StatusCode::NOT_FOUND, axum::body::Body::from("Not found")).into_response();
    }
    let page = |status: u16, is_good: bool, message: &str| {
        let head = [(header::CONTENT_TYPE, "text/html; charset=utf-8")];
        (axum::http::StatusCode::from_u16(status).unwrap_or_default(), head, page(is_good, message)).into_response()
    };
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()).unwrap_or_default();
    if !origin.is_empty() && !jsre!(r"^http:\/\/(127\.0\.0\.1|localhost)(:\d+)?$").test(origin) {
        return page(403, false, "Cross-origin callback rejected");
    }
    let query = request.uri().query().unwrap_or_default();
    let given: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes()).into_owned().collect();
    let named = |k: &str| given.iter().find(|(name, _)| name == k).map(|(_, v)| v.as_str()).filter(|v| !v.is_empty());
    let state = named("state").unwrap_or_default();
    let session = app.xai.begun().get(state).cloned();
    let Some(session) = session else {
        app.xai.stop();
        let to = format!("http://localhost:{dashboard}/callback{}{query}", if query.is_empty() { "" } else { "?" });
        return (axum::http::StatusCode::FOUND, [(header::LOCATION, to)]).into_response();
    };
    let made = match (named("error"), named("code")) {
        (Some(error), _) => Err(Failed::new(named("error_description").unwrap_or(error))),
        (_, None) => Err(Failed::new("No authorization code received")),
        (_, Some(code)) => finish(&app, code, &session).await,
    };
    let answer = match &made {
        Ok(_) => page(200, true, "You can close this window."),
        Err(e) => page(200, false, &e.message),
    };
    if let Some(session) = app.xai.begun().get_mut(state) {
        match made {
            Ok(c) => {
                session.set("status", "done");
                session.set("connectionId", c.g("id").clone());
                session.set_opt("email", c.opt("email").cloned());
            }
            Err(e) => {
                session.set("status", "error");
                session.set("error", e.message);
            }
        }
    }
    app.xai.stop();
    answer
}
/// What the browser shows then (`renderCodexResultPage`).
fn page(is_good: bool, message: &str) -> String {
    let (color, icon, title) = if is_good { ("#22c55e", "&#10003;", "Authentication Successful") } else { ("#ef4444", "&#10007;", "Authentication Failed") };
    let message = message.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;");
    format!(r##"<!DOCTYPE html>
<html><head><meta charset="utf-8"><title>{title}</title>
<style>body{{font-family:system-ui;display:flex;justify-content:center;align-items:center;height:100vh;margin:0;background:#f5f5f5}}.c{{text-align:center;padding:2rem;background:#fff;border-radius:8px;box-shadow:0 2px 10px rgba(0,0,0,.1)}}.i{{color:{color};font-size:3rem}}h1{{margin:1rem 0}}p{{color:#666}}</style>
</head><body><div class="c"><div class="i">{icon}</div><h1>{title}</h1><p>{message}</p><p>Closing in <span id="cd">3</span>s...</p>
<script>let n=3;const c=document.getElementById("cd");const t=setInterval(()=>{{n--;c.textContent=n;if(n<=0){{clearInterval(t);window.close();}}}},1000);</script>
</div></body></html>"##)
}
