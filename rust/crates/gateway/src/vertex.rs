//! Google Vertex AI: port of `executors/vertex.js`, and of the parts of
//! `services/tokenRefresh.js` it signs in with.
//!
//! What the dashboard calls the API key of an account is a key, the file of a
//! service account, or the file `gcloud auth application-default login` writes.

use crate::executor::{Ready, Request, Upstream};
use crate::http::{Call, Failed, Headers, Route};
use crate::kinds::wire;
use crate::log;
use crate::state::{blocking, App};
use ring::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::{jsre, obj, tables};
use vr_store::connections;

const BASE: &str = "https://aiplatform.googleapis.com/v1";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
/// A token this close to its end is replaced.
const LEAD_MS: i64 = 5 * 60 * 1000;
/// How long the answer for a refresh token is used again.
const FRESH_MS: i64 = 10_000;
const MAX_KNOWN: usize = 500;

pub fn serves(provider: &str) -> bool {
    matches!(provider, "vertex" | "vertex-partner")
}

/// What Google said before.
#[derive(Default)]
pub struct Known {
    /// Tokens by the address of a service account, and when they end.
    minted: Mutex<HashMap<String, (String, i64)>>,
    /// The last answer for a refresh token, and until when it is used.
    refreshed: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Refreshed>>>>,
    /// Projects plain keys belong to.
    projects: Mutex<HashMap<String, String>>,
}
type Refreshed = Option<(Option<String>, i64)>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// ── keys ────────────────────────────────────────────────────────────────────

/// `parseVertexSaJson(apiKey)`: the file of a service account, or `null`.
pub fn service_account(account: &Value) -> Value {
    file(account, "service_account", &["client_email", "private_key", "project_id"])
}
/// `parseVertexAdcJson(apiKey)`: that of a person, or `null`.
fn user_account(account: &Value) -> Value {
    file(account, "authorized_user", &["client_id", "client_secret", "refresh_token"])
}
fn file(account: &Value, kind: &str, fields: &[&str]) -> Value {
    let key = account.g("apiKey").s();
    let file = if key.contains(kind) { js::parse(key).unwrap_or_default() } else { Value::Null };
    if file.g("type") == kind && fields.iter().all(|k| file.g(k).t()) { file } else { Value::Null }
}

/// The key a service account signs with, if this program can read it.
fn signer(file: &Value) -> Option<Arc<RsaKeyPair>> {
    static READ: LazyLock<Mutex<HashMap<String, Option<Arc<RsaKeyPair>>>>> = LazyLock::new(Mutex::default);
    let key = file.g("private_key").s();
    let mut read = lock(&READ);
    if let Some(found) = read.get(key) {
        return found.clone();
    }
    let pem = key.replace("\\n", "\n");
    let found = pem.starts_with("-----BEGIN PRIVATE KEY-----").then(|| {
        let text = jsre!(r"-----(?:BEGIN|END) PRIVATE KEY-----|\s", "g").replace_all(&pem, "");
        let der = js::b64_decode(&text);
        (js::b64(&der) == text).then(|| RsaKeyPair::from_pkcs8(&der).ok().map(Arc::new)).flatten()
    });
    if read.len() >= MAX_KNOWN {
        read.clear();
    }
    read.entry(key.to_owned()).or_insert(found.flatten()).clone()
}
/// Whether this program can sign in with an account.
pub fn is_readable(account: &Value) -> bool {
    let file = service_account(account);
    !file.t() || (file.g("client_email").is_string() && signer(&file).is_some())
}

// ── tokens ──────────────────────────────────────────────────────────────────

async fn ask(app: &App, form: &[(&str, &str)], accept: &str) -> Result<Upstream, Failed> {
    let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(form).finish();
    let headers = wire::headers(&[("content-type", "application/x-www-form-urlencoded"), ("accept", accept)], &NULL);
    wire::send(app, Call::post(TOKEN_URL, headers, body, &Route::default())).await
}
/// `refreshVertexToken(saJson)`: a token for a service account, and when it ends.
pub async fn token(app: &App, file: &Value) -> Option<(String, i64)> {
    let who = file.g("client_email").s();
    if let Some((token, ends)) = lock(&app.google.minted).get(who).filter(|(_, ends)| ends - js::now_ms() > LEAD_MS) {
        return Some((token.clone(), *ends));
    }
    log::debug("TOKEN_REFRESH", || format!("Vertex minting token for {who}"));
    match mint(app, file, who).await {
        Ok(Some(found)) => {
            let mut minted = lock(&app.google.minted);
            minted.retain(|_, (_, ends)| *ends > js::now_ms());
            minted.insert(who.to_owned(), found.clone());
            Some(found)
        }
        Ok(None) => None,
        Err(e) => {
            log::error("TOKEN_REFRESH", format!("Vertex token error: {e}"));
            None
        }
    }
}
async fn mint(app: &App, file: &Value, who: &str) -> Result<Option<(String, i64)>, Failed> {
    let signer = signer(file).ok_or_else(|| Failed::new("unreadable key"))?;
    let now = js::now_s();
    let claims = obj! { "scope": "https://www.googleapis.com/auth/cloud-platform", "iss": who, "aud": TOKEN_URL, "iat": now, "exp": now + 3600 };
    let text = format!("{}.{}", js::b64url(r#"{"alg":"RS256"}"#), js::b64url(js::stringify(&claims)));
    let mut signature = vec![0; signer.public().modulus_len()];
    signer.sign(&RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), text.as_bytes(), &mut signature).map_err(|_| Failed::new("cannot sign"))?;
    let assertion = format!("{text}.{}", js::b64url(signature));
    let mut up = ask(app, &[("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"), ("assertion", &assertion)], "*/*").await?;
    if !up.ok() {
        log::error("TOKEN_REFRESH", format!("Vertex token mint failed: {}", up.text().await?));
        return Ok(None);
    }
    let answer = up.json().await?;
    let seconds = js::to_number(js::nullish(answer.g("expires_in"), &3600.into()));
    log::info("TOKEN_REFRESH", format!("Vertex token minted for {who}"));
    Ok(answer.g("access_token").nes().map(|t| (t.to_owned(), js::now_ms() + (seconds * 1000.0) as i64)))
}

/// `refreshGoogleToken(…)`: requests at the same time share one answer.
async fn user_token(app: &App, file: &Value) -> Option<String> {
    let (id, refresh) = (js::to_string(file.g("client_id")), js::to_string(file.g("refresh_token")));
    let turn = {
        let mut all = lock(&app.google.refreshed);
        let now = js::now_ms();
        all.retain(|_, slot| Arc::strong_count(slot) > 1 || slot.try_lock().is_ok_and(|s| s.as_ref().is_some_and(|(_, until)| *until > now)));
        all.entry(format!("{id}:{refresh}")).or_default().clone()
    };
    let (mut slot, how) = match turn.try_lock() {
        Ok(slot) => (slot, "recent refresh result"),
        Err(_) => (turn.lock().await, "in-flight refresh"),
    };
    if let Some((token, _)) = slot.as_ref().filter(|(_, until)| *until > js::now_ms()) {
        log::info("TOKEN_REFRESH", format!("Reusing {how} for google:{id}"));
        return token.clone();
    }
    let secret = js::to_string(file.g("client_secret"));
    let form = [("grant_type", "refresh_token"), ("refresh_token", &*refresh), ("client_id", &*id), ("client_secret", &*secret)];
    let token = match refresh_once(app, &form).await {
        Ok(token) => token,
        Err(e) => {
            log::error("TOKEN_REFRESH", format!("Network error refreshing Google token: {e}"));
            None
        }
    };
    *slot = Some((token.clone(), js::now_ms() + FRESH_MS));
    token
}
async fn refresh_once(app: &App, form: &[(&str, &str)]) -> Result<Option<String>, Failed> {
    let mut up = ask(app, form, "application/json").await?;
    if !up.ok() {
        let error = up.text().await?;
        log::error("TOKEN_REFRESH", log::with("Failed to refresh Google token", &obj! { "status": up.status, "error": error }));
        return Ok(None);
    }
    let tokens = up.json().await?;
    let token = tokens.g("access_token");
    let mut said = obj! { "hasNewAccessToken": token.t() };
    said.set_opt("expiresIn", tokens.opt("expires_in").cloned());
    log::info("TOKEN_REFRESH", log::with("Successfully refreshed Google token", &said));
    Ok(token.nes().map(str::to_owned))
}

/// `resolveProjectId(apiKey)`: an error message of Google names the project.
async fn project_of(app: &App, key: &str) -> Result<Option<String>, Failed> {
    if let Some(known) = lock(&app.google.projects).get(key) {
        return Ok(Some(known.clone()));
    }
    let url = format!("{BASE}/publishers/google/models/__probe__:generateContent?key={key}");
    let said = wire::post(app, &url, wire::headers(&[wire::JSON], &NULL), &js::empty()).await?.json().await.unwrap_or_default();
    let message = js::or(said.at(0).g("error").g("message"), said.g("error").g("message"));
    let found = jsre!(r"projects\/([^/]+)\/").exec(message.s()).map(|m| m.get(message.s(), 1).to_owned());
    if let Some(project) = &found {
        lock(&app.google.projects).insert(key.to_owned(), project.clone());
    }
    Ok(found)
}

/// Keeps the token of a service account with the account, the way Node does
/// before it asks once more.
pub fn keep(app: &App, account: &Value, (token, ends): (String, i64)) {
    let id = account.g("connectionId").s();
    let seconds = ((ends - js::now_ms()).div_euclid(1000)).max(1);
    let kept = blocking(|| connections::update(&app.db, id, &obj! { "accessToken": token, "expiresAt": js::iso(ends), "expiresIn": seconds }));
    log::info("TOKEN_REFRESH", log::with("Credentials updated in localDb", &obj! { "connectionId": id, "success": kept.is_ok_and(|c| c.is_some()) }));
}

// ── request ─────────────────────────────────────────────────────────────────

/// `buildUrl(model, stream, 0, credentials)`; `key` is the plain key of an
/// account that has no token.
fn url(r: &Request<'_>, project: &str, key: Option<&str>) -> Result<String, Failed> {
    if r.provider == "vertex-partner" {
        if project.is_empty() {
            return Err(Failed::new("Vertex partner models require a project_id. Add it in providerSpecificData or use Service Account JSON."));
        }
        let key = key.map_or(String::new(), |k| format!("?key={k}"));
        return Ok(format!("{BASE}/projects/{project}/locations/global/endpoints/openapi/chat/completions{key}"));
    }
    if key.is_none() && project.is_empty() {
        return Err(Failed::new("Vertex OAuth/ADC requires a project_id. Add quota_project_id to your ADC JSON or set providerSpecificData.projectId."));
    }
    let usual = if key.is_some() { "global" } else { tables::find_model(r.provider, r.model).g("defaultLocation").nes().unwrap_or("us-central1") };
    let own = r.credentials.g("providerSpecificData").g("location");
    let location = if own.t() { js::to_string(own) } else { usual.to_owned() };
    let place = if project.is_empty() { String::new() } else { format!("projects/{project}/locations/{location}/") };
    let action = if r.stream { "streamGenerateContent?alt=sse" } else { "generateContent" };
    let key = key.map_or(String::new(), |k| format!("{}key={k}", if r.stream { '&' } else { '?' }));
    Ok(format!("{BASE}/{place}publishers/google/models/{}:{action}{key}", r.model))
}

pub async fn ready(app: &App, r: &Request<'_>) -> Result<Ready, Failed> {
    let account = r.credentials;
    let (service, user) = (service_account(account), user_account(account));
    let mut token = account.g("accessToken").s().to_owned();
    if service.t() {
        let minted = self::token(app, &service).await;
        token = minted.ok_or_else(|| Failed::new("Vertex: failed to mint access token from Service Account JSON"))?.0;
    }
    if user.t() {
        let refreshed = user_token(app, &user).await;
        token = refreshed.ok_or_else(|| Failed::new("Vertex: failed to refresh access token from ADC JSON (authorized_user)"))?;
    }
    let own = account.g("providerSpecificData").g("projectId");
    let named = [service.g("project_id"), user.g("quota_project_id"), own].into_iter().find(|p| p.t());
    let mut project = named.map_or(String::new(), js::to_string);
    let key = js::opt_to_string(account.opt("apiKey"));
    if r.provider == "vertex-partner" && !service.t() && !user.t() && !own.t() {
        let found = project_of(app, &key).await?;
        project = found.ok_or_else(|| Failed::new("Vertex: could not resolve project_id from API key. Please add it manually in provider settings."))?;
        log::debug("VERTEX", || format!("Resolved project_id: {project}"));
    }
    let url = url(r, &project, Some(&*key).filter(|_| token.is_empty()))?;
    let mut headers: Headers = vec![("Content-Type".into(), "application/json".into())];
    if !token.is_empty() {
        headers.push(("Authorization".into(), wire::bearer(&token)));
    }
    if r.stream {
        headers.push(("Accept".into(), "text/event-stream".into()));
    }
    let body = Arc::new(r.body.clone());
    Ok(Ready { seen: body.clone(), text: wire::text(&body), body, url, headers })
}

/// Where a video is made, and with what: `resolveAuth(credentials)`.
pub struct Studio {
    pub token: String,
    pub project: String,
    pub location: String,
}
impl Studio {
    pub async fn of(app: &App, account: &Value) -> Result<Studio, &'static str> {
        let (service, psd) = (service_account(account), account.g("providerSpecificData"));
        let project = [service.g("project_id"), account.g("projectId"), psd.g("projectId")].into_iter().find(|p| p.t());
        let project = project.ok_or("Vertex video requires a project_id — use Service Account JSON or set providerSpecificData.projectId")?;
        let usual = Value::from("us-central1");
        let location = js::or(psd.g("location"), &usual);
        if !is_plain(project.s()) || !is_plain(location.s()) {
            return Err("Vertex video requires a valid project_id and location");
        }
        let token = if service.t() {
            token(app, &service).await.ok_or("Vertex video: failed to mint access token from service account JSON")?.0
        } else {
            account.g("accessToken").s().to_owned()
        };
        if token.is_empty() {
            return Err("Vertex video requires Service Account JSON or an OAuth access token (raw API keys are not supported)");
        }
        Ok(Studio { token, project: project.s().to_owned(), location: location.s().to_owned() })
    }
}
/// `isSafeResourceSegment(value)`: may be one part of an address.
pub fn is_plain(part: &str) -> bool {
    jsre!(r"^[A-Za-z0-9._-]+$").test(part)
}
