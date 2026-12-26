//! `/api/auth/oidc`: signing in with the account of another service (`src/lib/auth/oidc.js`).

use super::login::{self, cookie, no_cookie, OIDC_COOKIES};
use super::{ok, refuse, Answer, Ask, Stop};
use crate::http::{Call, Failed, Headers, Redirects, Route};
use crate::reply::Reply;
use crate::{guard, jwt};
use std::time::Duration;
use url::form_urlencoded::Serializer;
use vr_core::js::{self, J, Value};
use vr_core::{jsre, obj};
use vr_store::settings;

pub const LABEL: &str = "Sign in with OIDC";
const SCOPES: &str = "openid profile email";
const TEN_MINUTES: i64 = 600;
const TIMEOUT: Duration = Duration::from_secs(5);

fn without_slashes(s: &str) -> &str {
    js::trim(s).trim_end_matches('/')
}
/// `isOidcConfigured(settings)`
pub fn is_configured(settings: &Value) -> bool {
    !without_slashes(settings.g("oidcIssuerUrl").s()).is_empty() && ["oidcClientId", "oidcClientSecret"].iter().all(|k| !js::trim(settings.g(k).s()).is_empty())
}
/// Where the browser sees this server (`getPublicOrigin`).
fn origin(ask: &Ask) -> Result<String, Stop> {
    let set = ["BASE_URL", "NEXT_PUBLIC_BASE_URL"].iter().find_map(|n| js::env(n).filter(|v| !v.is_empty()));
    let base = match set {
        Some(set) => without_slashes(&set).to_owned(),
        None => {
            let named = |a: &str, b: &str| if a.is_empty() { b.to_owned() } else { a.to_owned() };
            let host = named(ask.header("x-forwarded-host"), ask.header("host"));
            let scheme = named(ask.header("x-forwarded-proto"), "http");
            format!("{}://{host}", scheme.strip_suffix(':').unwrap_or(&scheme)).trim_end_matches('/').to_owned()
        }
    };
    // Node has its own words for an address that is none.
    url::Url::parse(&base).map(|_| base).map_err(|_| Stop::Node)
}
/// To a page of the dashboard.
fn go(ask: &Ask, page: &str, cookies: Headers) -> Answer {
    let at = url::Url::parse(&origin(ask)?).and_then(|u| u.join(page)).map_err(|_| Stop::Node)?;
    Ok(redirect(at.as_str(), cookies))
}
fn redirect(to: &str, cookies: Headers) -> Reply {
    let mut reply = Reply::empty(307);
    reply.headers.push(("location".into(), to.into()));
    reply.headers.extend(cookies);
    reply
}
fn failed(ask: &Ask, why: &str, cookies: Headers) -> Answer {
    go(ask, &format!("/login?error={}", js::encode_uri_component(why)), cookies)
}
fn forget() -> Headers {
    OIDC_COOKIES.iter().map(|name| no_cookie(name)).collect()
}

struct Config {
    issuer: String,
    client: String,
    secret: String,
    scopes: String,
}
impl Config {
    fn of(settings: &Value) -> Option<Config> {
        let own = |key: &str| js::trim(settings.g(key).s()).to_owned();
        let scopes = Some(own("oidcScopes")).filter(|s| !s.is_empty());
        (matches!(settings.g("authMode").s(), "oidc" | "both") && is_configured(settings)).then(|| Config {
            issuer: without_slashes(settings.g("oidcIssuerUrl").s()).to_owned(),
            client: own("oidcClientId"),
            secret: own("oidcClientSecret"),
            scopes: scopes.unwrap_or_else(|| SCOPES.into()),
        })
    }
}

// ── the other service ───────────────────────────────────────────────────────

async fn text(answer: reqwest::Response) -> Result<String, Failed> {
    let bytes = answer.bytes().await.map_err(|_| Failed::new("terminated"))?;
    Ok(crate::executor::decode(&bytes).to_string())
}
async fn discover(ask: &Ask<'_>, issuer: &str) -> Result<Value, String> {
    let address = format!("{}/.well-known/openid-configuration", without_slashes(issuer));
    let answer = ask.app.http.fetch(Call::get(&address, vec![], &Route::default())).await.map_err(|e| e.message)?;
    if !answer.status().is_success() {
        return Err(format!("Failed to load OIDC discovery document from {address}"));
    }
    jwt::json(&text(answer).await.map_err(|e| e.message)?)
}
/// The status and what it says; an answer that is no JSON says nothing.
async fn exchange(ask: &Ask<'_>, endpoint: &Value, form: &[(&str, &str)]) -> Result<(u16, Value), String> {
    let body = Serializer::new(String::new()).extend_pairs(form).finish();
    let headers = vec![("Content-Type".into(), "application/x-www-form-urlencoded".into())];
    let to = endpoint.nes().ok_or("The OpenID service names no token endpoint")?;
    let answer = ask.app.http.fetch(Call::post(to, headers, body, &Route::default())).await.map_err(|e| e.message)?;
    let status = answer.status().as_u16();
    Ok((status, text(answer).await.ok().and_then(|t| js::parse_ok(&t)).unwrap_or_else(js::empty)))
}
async fn keys(ask: &Ask<'_>, address: &Value) -> Result<Value, String> {
    let address = url::Url::parse(address.s()).map_err(|_| "Invalid URL")?;
    let headers = vec![("accept".into(), "application/json, application/jwk-set+json".into())];
    let direct = Route::default();
    let mut call = Call::get(address.as_str(), headers, &direct);
    call.redirects = Redirects::Return;
    let work = async {
        let answer = ask.app.http.fetch(call).await.map_err(|e| e.message)?;
        if answer.status().as_u16() != 200 {
            return Err("Expected 200 OK from the JSON Web Key Set HTTP response".into());
        }
        text(answer).await.ok().and_then(|t| js::parse_ok(&t)).ok_or_else(|| "Failed to parse the JSON Web Key Set HTTP response as JSON".into())
    };
    tokio::time::timeout(TIMEOUT, work).await.unwrap_or_else(|_| Err("request timed out".into()))
}

// ── the calls ───────────────────────────────────────────────────────────────

/// Sends the browser to the other service.
pub async fn start(ask: &Ask<'_>) -> Answer {
    let is = |name: &str, usual: &str| ask.header(name).is_empty() || ask.header(name) == usual;
    let refused = if ["sec-purpose", "purpose"].iter().any(|h| ask.header(h).to_lowercase() == "prefetch") {
        Some("Prefetch not allowed")
    } else if !is("sec-fetch-mode", "navigate") {
        Some("Invalid request mode")
    } else if !is("sec-fetch-dest", "document") {
        Some("Invalid request destination")
    } else {
        None
    };
    if let Some(why) = refused {
        return refuse(403, why);
    }
    let Some(config) = Config::of(&*settings::get(&ask.app.db)?) else { return failed(ask, "oidc_not_configured", vec![]) };
    let secret = js::b64url(js::random_bytes::<32>());
    let (state, nonce) = (js::b64url(js::random_bytes::<16>()), js::b64url(js::random_bytes::<16>()));
    let back = format!("{}/api/auth/oidc/callback", origin(ask)?);
    let found = match discover(ask, &config.issuer).await {
        Ok(found) => found,
        Err(why) => return failed(ask, &why, vec![]),
    };
    let Ok(mut to) = url::Url::parse(found.g("authorization_endpoint").s()) else { return failed(ask, "Invalid URL", vec![]) };
    let challenge = js::b64url(js::hex_decode(&js::sha256_hex(&secret)).unwrap_or_default());
    set_query(&mut to, &[
        ("response_type", "code"), ("client_id", &config.client), ("redirect_uri", &back), ("scope", &config.scopes),
        ("state", &state), ("nonce", &nonce), ("code_challenge", &challenge), ("code_challenge_method", "S256"),
    ]);
    let kept = OIDC_COOKIES.iter().zip([&state, &nonce, &secret]).map(|(name, value)| cookie(ask, name, value, TEN_MINUTES));
    Ok(redirect(to.as_str(), kept.collect()))
}
/// `url.searchParams.set(name, value)` for each.
pub fn set_query(url: &mut url::Url, new: &[(&str, &str)]) {
    let mut all: Vec<(String, String)> = url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    for (name, value) in new {
        match all.iter().position(|(k, _)| k == name) {
            Some(i) => {
                all[i].1 = (*value).to_owned();
                let mut n = 0;
                all.retain(|(k, _)| { n += 1; k != name || n == i + 1 });
            }
            None => all.push(((*name).to_owned(), (*value).to_owned())),
        }
    }
    url.query_pairs_mut().clear().extend_pairs(all);
}

/// The browser comes back with a code, which is good for one token.
pub async fn callback(ask: &Ask<'_>) -> Answer {
    if !ask.query("error").is_empty() {
        return failed(ask, ask.query("error"), vec![]);
    }
    let (code, state) = (ask.query("code"), ask.query("state"));
    if code.is_empty() || state.is_empty() {
        return failed(ask, "oidc_missing_code", vec![]);
    }
    let [kept, nonce, secret] = OIDC_COOKIES.map(|name| guard::cookie(&ask.headers, name).unwrap_or_default());
    if kept.is_empty() || nonce.is_empty() || secret.is_empty() || !jwt::same(kept.as_bytes(), state.as_bytes()) {
        return failed(ask, "oidc_invalid_state", forget());
    }
    let Some(config) = Config::of(&*settings::get(&ask.app.db)?) else { return failed(ask, "oidc_not_configured", forget()) };
    let back = format!("{}/api/auth/oidc/callback", origin(ask)?);
    let who = match identify(ask, &config, code, &back, &secret, &nonce).await {
        Ok(who) => who,
        Err(why) => return failed(ask, js::or(&why.into(), &"oidc_callback_failed".into()).s(), forget()),
    };
    let first = |keys: &[&str]| keys.iter().map(|k| who.g(k)).find(|v| v.t()).cloned();
    let name = first(&["preferred_username", "email", "name", "given_name", "sub"]).unwrap_or_else(|| "OIDC user".into());
    let more = obj! { "oidc": true, "oidcSub": first(&["sub"]).unwrap_or_default(), "oidcEmail": first(&["email"]).unwrap_or_default(), "oidcName": name };
    let mut cookies = forget();
    cookies.push(login::session(ask, &more)?);
    go(ask, "/dashboard", cookies)
}
async fn identify(ask: &Ask<'_>, config: &Config, code: &str, back: &str, secret: &str, nonce: &str) -> Result<Value, String> {
    let found = discover(ask, &config.issuer).await?;
    let mut form = vec![("grant_type", "authorization_code"), ("client_id", &*config.client), ("code", code), ("redirect_uri", back), ("code_verifier", secret)];
    if !config.secret.is_empty() {
        form.push(("client_secret", &config.secret));
    }
    let (status, told) = exchange(ask, found.g("token_endpoint"), &form).await?;
    if !(200..300).contains(&status) {
        let why = [told.g("error_description"), told.g("error")].into_iter().find(|v| v.t());
        return Err(why.map_or_else(|| format!("OIDC token exchange failed ({status})"), js::to_string));
    }
    if !told.g("id_token").t() {
        return Err("OIDC provider did not return an id_token".into());
    }
    let token = jwt::Token::of(told.g("id_token").s())?;
    let issuer = js::or(found.g("issuer"), &config.issuer.as_str().into()).clone();
    let set = keys(ask, found.g("jwks_uri")).await?;
    let who = token.verify(&set, &issuer, &config.client, js::now_s() as f64)?;
    // Node does not look at it. A token made for another visit has another one.
    if who.g("nonce").t() && who.g("nonce") != nonce {
        return Err("unexpected \"nonce\" claim value".into());
    }
    Ok(who)
}

/// Tries the settings of the page before they are saved.
pub async fn test(ask: &Ask<'_>) -> Answer {
    if !guard::may_use_dashboard(ask.app, &ask.headers) {
        return refuse(401, "Unauthorized");
    }
    let sent = ask.sent.as_ref().ok().filter(|b| b.is_object()).cloned().unwrap_or_else(js::empty);
    let all = settings::get(&ask.app.db)?;
    let given = |key: &str, stored: &str, usual: &str| {
        let v = [sent.g(key), all.g(stored)].into_iter().find(|v| v.t()).map_or(String::new(), js::to_string);
        Some(js::trim(&v).to_owned()).filter(|v| !v.is_empty()).unwrap_or_else(|| usual.into())
    };
    let (issuer, client, scopes) = (given("issuerUrl", "oidcIssuerUrl", ""), given("clientId", "oidcClientId", ""), given("scopes", "oidcScopes", SCOPES));
    let secret = if sent.has("clientSecret") { js::trim(&js::to_string(sent.g("clientSecret"))).to_owned() } else { given("", "oidcClientSecret", "") };
    if issuer.is_empty() {
        return refuse(400, "Issuer URL is required");
    }
    if client.is_empty() {
        return refuse(400, "Client ID is required");
    }
    let back = format!("{}/api/auth/oidc/callback", origin(ask)?);
    let work = async {
        let found = discover(ask, &issuer).await?;
        let (tested, valid, why) = probe(ask, found.g("token_endpoint"), &client, &secret, &back).await?;
        Ok::<_, String>((found, tested, valid, why))
    };
    let (found, tested, valid, why) = match work.await {
        Ok(done) => done,
        Err(why) => return refuse(500, why),
    };
    let is_wrong = valid == Value::Bool(false);
    let place = |key: &str| js::or(found.g(key), &"".into()).clone();
    let mut out = obj! {
        "ok": !is_wrong, "discoveryOk": true, "clientSecretTested": tested, "clientSecretValid": valid,
        "issuerUrl": issuer, "clientId": client, "scopes": scopes, "redirectUri": back,
        "authorizationEndpoint": place("authorization_endpoint"), "tokenEndpoint": place("token_endpoint"), "jwksUri": place("jwks_uri"),
    };
    use vr_core::js::JMut;
    if is_wrong {
        out.set("error", format!("Discovery loaded, but the client secret is not valid: {why}"));
    } else {
        out.set("message", why);
    }
    ok(&out)
}
/// Asks for a token with a code that cannot be good: the answer tells whether the
/// secret was (`probeOidcClientSecret`).
async fn probe(ask: &Ask<'_>, endpoint: &Value, client: &str, secret: &str, back: &str) -> Result<(bool, Value, String), String> {
    if secret.is_empty() {
        return Ok((false, Value::Null, "No client secret was provided, so secret validation was skipped.".into()));
    }
    let form = [
        ("grant_type", "authorization_code"), ("client_id", client), ("client_secret", secret), ("code", "__oidc_test_invalid_code__"),
        ("redirect_uri", back), ("code_verifier", "__oidc_test_invalid_verifier__"),
    ];
    let (status, told) = exchange(ask, endpoint, &form).await?;
    let error = told.g("error").s().to_lowercase();
    let why = [told.g("error_description"), told.g("error")].into_iter().find(|v| v.t()).map_or(String::new(), js::to_string);
    let (valid, why): (Value, String) = if (200..300).contains(&status) {
        (true.into(), "Client secret was accepted by the token endpoint.".into())
    } else if matches!(&*error, "invalid_client" | "unauthorized_client") || jsre!("client.*(invalid|failed|mismatch)", "i").test(&why) {
        (false.into(), if why.is_empty() { "Client secret is not valid.".into() } else { why })
    } else if matches!(&*error, "invalid_grant" | "invalid_code") || jsre!("grant|code", "i").test(&why) {
        (true.into(), "Client secret was accepted; the token exchange failed only because the test authorization code is invalid.".into())
    } else {
        (Value::Null, if why.is_empty() { format!("Token endpoint responded with {status}") } else { why })
    };
    Ok((true, valid, why))
}
