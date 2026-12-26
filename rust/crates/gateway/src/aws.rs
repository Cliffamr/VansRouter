//! Keys of a profile of Amazon's command line tools: port of `fromIni` in
//! `@aws-sdk/credential-providers`, and of the memory `shared/awsCredentials.js`
//! has of it.
//!
//! A profile holds keys, or says where to get some: from a role, a program, a
//! browser sign-in (`aws sso login`, `aws login`), or the machine this runs on.

use crate::bedrock::sign;
use crate::executor::Upstream;
use crate::http::{Call, Failed, Headers, Http, Redirects, Route};
use crate::log;
use bytes::Bytes;
use reqwest::Method;
use ring::signature::{EcdsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};
use std::time::Duration;
use tokio::sync::OnceCell;
use vr_core::js::{self, J, JMut, Value};
use vr_core::{jsre, json_error, obj};

/// Finding the keys may take this long.
const LIMIT: Duration = Duration::from_secs(10);
/// Keys this close to their end are replaced.
const LEAD_MS: f64 = 5.0 * 60e3;
/// Keys that never end are looked up again after this time.
const ENDLESS_MS: f64 = 60e3;
/// The least time between two tries to renew a sign-in.
const PAUSE_MS: i64 = 30_000;
/// The computer itself answers this fast.
const NEAR: Duration = Duration::from_secs(1);

#[derive(Clone, Default)]
pub struct Keys {
    pub id: String,
    pub secret: String,
    /// Comes with temporary keys.
    pub session: String,
}
/// Keys, and when they end; NaN is a time nobody can read.
#[derive(Clone)]
struct Found {
    keys: Keys,
    ends: Option<f64>,
}
impl Found {
    fn new(id: &Value, secret: &Value, session: &Value, ends: Option<f64>) -> Self {
        Found { keys: Keys { id: id.s().into(), secret: secret.s().into(), session: session.s().into() }, ends }
    }
}
fn time(v: &Value) -> f64 {
    js::date_value(v).map_or(f64::NAN, |ms| ms as f64)
}
fn now() -> f64 {
    js::now_ms() as f64
}
fn fail<T>(message: impl Into<String>) -> Result<T, Failed> {
    Err(Failed::new(message))
}

/// `resolveAwsCredentials(credentials)` for an account that names a profile.
pub async fn keys(profile: &Value) -> Result<Keys, Failed> {
    type Slot = Arc<OnceCell<Result<Found, Failed>>>;
    static KNOWN: LazyLock<Mutex<HashMap<String, (Slot, f64)>>> = LazyLock::new(Mutex::default);
    let known = || KNOWN.lock().unwrap_or_else(PoisonError::into_inner);

    let Some(name) = profile.as_str().filter(|p| jsre!(r"^[\w@+.%: -]{1,64}$").test(p)) else {
        return fail(format!(
            "Invalid AWS profile name {}. Use the profile's name as it appears in ~/.aws/config or ~/.aws/credentials: letters, digits, \
             spaces and _ - @ + . % :, up to 64 characters.",
            js::stringify(profile)
        ));
    };
    let asked = now();
    let slot = {
        let mut all = known();
        let (slot, first) = all.entry(name.to_owned()).or_insert_with(|| (Slot::default(), asked));
        if slot.get().is_some_and(|r| r.as_ref().is_ok_and(|f| !(until(f, *first) > asked))) {
            (*slot, *first) = (Slot::default(), asked);
        }
        slot.clone()
    };
    let found = slot.get_or_init(|| read(name)).await.clone();
    if found.is_err() {
        known().retain(|_, (other, _)| !Arc::ptr_eq(other, &slot));
    }
    Ok(found?.keys)
}
/// `computeExpiresAt(resolvedCredentials, now)`
fn until(found: &Found, asked: f64) -> f64 {
    found.ends.map_or(asked + ENDLESS_MS, |ends| ends - LEAD_MS)
}

/// `readProfileCredentials(…)`
async fn read(name: &str) -> Result<Found, Failed> {
    let asked = Asked { http: Arc::new(Http::default()), files: Files::read(), profile: name, region: OnceLock::new(), place: OnceLock::new() };
    let found = tokio::time::timeout(LIMIT, asked.profile(name, &[], false)).await;
    let found = found.unwrap_or_else(|_| fail(format!("Resolving AWS profile \"{name}\" timed out after {}s", LIMIT.as_secs())));
    let found = found.map_err(|e| {
        let why = heard(&e).1;
        Failed::new(format!("Could not resolve AWS credentials for profile \"{name}\": {why}. If this profile uses IAM Identity Center, run: aws sso login --profile {name}"))
    })?;
    if found.keys.id.is_empty() || found.keys.secret.is_empty() {
        return fail(format!("AWS profile \"{name}\" resolved without usable credentials. Check that the profile exists in ~/.aws/config and grants Bedrock access."));
    }
    let ends = found.ends.map(|e| if e.is_nan() { fail("Invalid time value") } else { Ok(js::iso(e as i64)) }).transpose()?;
    log::debug("BEDROCK", || format!("Resolved credentials from AWS profile \"{name}\"{}", ends.map_or(String::new(), |e| format!(" (expire {e})"))));
    Ok(found)
}

// ── files ───────────────────────────────────────────────────────────────────

fn env(name: &str) -> Option<String> {
    js::env(name).filter(|v| !v.is_empty())
}
fn home() -> PathBuf {
    let drive = || Some(format!("{}{}", env("HOMEDRIVE").unwrap_or("C:\\".into()), env("HOMEPATH")?));
    env("HOME").or_else(|| env("USERPROFILE")).or_else(drive).unwrap_or_default().into()
}
fn cache(kind: &str, name: &str) -> PathBuf {
    home().join(".aws").join(kind).join("cache").join(format!("{name}.json"))
}

/// `parseIni(iniData)`: the sections of a file.
fn sections(text: &str) -> Option<Value> {
    let mut all = js::empty();
    let (mut section, mut group) = (None, None);
    for line in text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)) {
        let bare = js::trim(jsre!(r"(^|\s)[;#]").split(line)[0]);
        if let Some(name) = bare.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            if matches!(name, "__proto__" | "profile __proto__") {
                return None;
            }
            (section, group) = (title(name), None);
            continue;
        }
        let (Some(section), Some((name, value))) = (&section, bare.split_once('=')) else { continue };
        if name.is_empty() {
            continue;
        }
        let (name, value) = (js::trim(name), js::trim(value));
        if value.is_empty() {
            group = Some(name.to_owned());
            continue;
        }
        group = group.filter(|_| js::trim_start(line) != line);
        let key = group.as_ref().map_or(name.to_owned(), |g| format!("{g}.{name}"));
        js::ensure_obj(&mut all, section).set(&key, value);
    }
    Some(all)
}
/// `profile x` is `profile.x`. A kind nobody knows has no name.
fn title(name: &str) -> Option<String> {
    let word = |s: &str, more: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || more.contains(c));
    let split = name.char_indices().find(|(_, c)| js::is_js_space(*c)).map(|(i, c)| (&name[..i], &name[i + c.len_utf8()..]));
    let Some((kind, rest)) = split.filter(|(kind, _)| word(kind, "")) else { return Some(name.to_owned()) };
    let quoted = ['"', '\''].iter().find_map(|q| rest.strip_prefix(*q)?.strip_suffix(*q));
    let rest = quoted.unwrap_or(rest);
    if !word(rest, "@+.%:/") {
        return Some(name.to_owned());
    }
    matches!(kind, "profile" | "sso-session" | "services").then(|| format!("{kind}.{rest}"))
}

/// What the two files hold.
struct Files {
    profiles: Value,
    /// Browser sign-ins several profiles share, `sso-session.<name>`.
    config: Value,
}
impl Files {
    fn read() -> Self {
        let file = |variable: &str, name: &str| {
            let at = env(variable).map_or_else(|| home().join(".aws").join(name), |p| p.strip_prefix("~/").map(|rest| home().join(rest)).unwrap_or(p.into()));
            std::fs::read(at).ok().and_then(|b| sections(&String::from_utf8_lossy(&b))).unwrap_or_else(js::empty)
        };
        let (config, credentials) = (file("AWS_CONFIG_FILE", "config"), file("AWS_SHARED_CREDENTIALS_FILE", "credentials"));
        let mut profiles = js::empty();
        profiles.set_opt("default", config.opt("default").cloned());
        for (name, value) in config.as_object().into_iter().flatten() {
            if let Some(name) = name.strip_prefix("profile.") {
                profiles.set(name, value.clone());
            }
        }
        for (name, value) in credentials.as_object().into_iter().flatten() {
            profiles.set(name, js::spread(profiles.g(name), value));
        }
        Files { profiles, config }
    }
    /// What the profile says that all programs of Amazon use.
    fn usual(&self) -> &Value {
        self.profiles.g(&env("AWS_PROFILE").unwrap_or("default".into()))
    }
}

/// Whether nothing asks for other servers than the usual ones of Amazon.
pub fn is_readable() -> bool {
    let asked = |name: &str| js::env(name).is_some();
    if ["AWS_ENDPOINT_URL", "AWS_ENDPOINT_URL_STS", "AWS_ENDPOINT_URL_SSO", "AWS_ENDPOINT_URL_SSO_OIDC", "AWS_ENDPOINT_URL_SIGNIN", "AWS_USE_FIPS_ENDPOINT", "AWS_USE_DUALSTACK_ENDPOINT"].into_iter().any(asked) {
        return false;
    }
    let files = Files::read();
    !["endpoint_url", "services", "use_fips_endpoint", "use_dualstack_endpoint"].iter().any(|k| files.usual().has(k))
}

// ── asking ──────────────────────────────────────────────────────────────────

/// How Node's own client calls and words a failure.
fn heard(e: &Failed) -> (&'static str, String) {
    let Some(cause) = &e.cause else { return ("Error", e.message.clone()) };
    let (code, text) = cause.split_once(": ").unwrap_or(("", cause));
    match code {
        "UND_ERR_SOCKET" | "ECONNRESET" => ("TimeoutError", "socket hang up".into()),
        "ETIMEDOUT" => ("TimeoutError", text.into()),
        _ => ("Error", text.into()),
    }
}
struct Said {
    status: u16,
    code: String,
    text: String,
}
impl Said {
    fn ok(&self) -> bool {
        self.status < 300
    }
    fn json(&self) -> Result<Value, Failed> {
        let hint = "Deserialization error: to see the raw response, inspect the hidden field {error}.$response on this object.";
        js::parse(&self.text).map_err(|_| Failed::new(format!("SyntaxError: {}\n  {hint}", json_error::message(&self.text))))
    }
    /// What `String(error)` gives in Amazon's library.
    fn failure(&self) -> Failed {
        let body = match self.json() {
            Err(e) if !self.text.is_empty() => return e,
            body => body.unwrap_or_default(),
        };
        let code = Some(self.code.as_str()).filter(|c| !c.is_empty()).unwrap_or("Unknown");
        Failed::new(format!("{code}: {}", js::or(body.g("message"), body.g("Message")).nes().unwrap_or("UnknownError")))
    }
}
/// Asks up to three times. Each try has headers of its own.
async fn ask(http: &Http, method: Method, url: &str, body: &str, headers: impl Fn() -> Result<Headers, Failed>) -> Result<Said, Failed> {
    let route = Route::default();
    for n in 0.. {
        let body = (method != Method::GET).then(|| Bytes::from(body.to_owned()));
        let call = Call { method: method.clone(), url, headers: headers()?, body, route: &route, fresh: false, redirects: Redirects::Return };
        let answer = async {
            let mut up = Upstream::new(http.fetch(call).await?, url);
            let code = up.header("x-amzn-errortype").split([':', ',']).next().unwrap_or_default().to_owned();
            let text = up.text().await?;
            let code = Some(code).filter(|c| !c.is_empty()).or_else(|| tag(&text, "Code"));
            Ok(Said { status: up.status, code: code.unwrap_or_default(), text })
        }
        .await;
        let busy = |a: &Said| a.status == 429 || jsre!("Throttl|TooManyRequests|RequestLimitExceeded|SlowDown|PriorRequestNotComplete").test(&a.code);
        let (again, base) = match &answer {
            Ok(a) => (busy(a) || matches!(a.status, 500 | 502 | 503 | 504), if busy(a) { 500.0 } else { 100.0 }),
            Err(_) => (true, 100.0),
        };
        if !again || n == 2 {
            return answer;
        }
        tokio::time::sleep(Duration::from_millis((js::random() * base * f64::from(1 << n)) as u64)).await;
    }
    unreachable!()
}
/// The text of the first element with this name, an answer of STS is small.
fn tag(xml: &str, name: &str) -> Option<String> {
    let (_, rest) = xml.split_once(&format!("<{name}>"))?;
    let (text, _) = rest.split_once(&format!("</{name}>"))?;
    Some(jsre!(r"&(#x[0-9a-fA-F]+|#\d+|\w+);", "g").replace_all_fn(text, |m| {
        let known = [("amp", '&'), ("lt", '<'), ("gt", '>'), ("quot", '"'), ("apos", '\'')];
        let name = m.get(text, 1);
        let code = name.strip_prefix('#').and_then(|n| n.strip_prefix('x').map_or_else(|| n.parse().ok(), |hex| u32::from_str_radix(hex, 16).ok()));
        let letter = known.iter().find(|(n, _)| *n == name).map(|(_, c)| *c).or_else(|| code.and_then(char::from_u32));
        letter.map_or_else(|| m.get(text, 0).to_owned(), String::from)
    }))
}
/// The end of Amazon's addresses in a region.
fn suffix(region: &str) -> &'static str {
    const OTHERS: [(&str, &str); 6] = [("cn-", "amazonaws.com.cn"), ("eusc-", "amazonaws.eu"), ("us-iso-", "c2s.ic.gov"), ("us-isob-", "sc2s.sgov.gov"), ("eu-isoe-", "cloud.adc-e.uk"), ("us-isof-", "csp.hci.ic.gov")];
    OTHERS.iter().find(|(start, _)| region.starts_with(start)).map_or("amazonaws.com", |(_, end)| end)
}
/// A region is part of a host name.
fn checked(region: &str) -> Result<&str, Failed> {
    if jsre!(r"^[a-zA-Z0-9]([a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?$").test(region) {
        return Ok(region);
    }
    fail(format!("Region not accepted: region=\"{region}\" is not a valid hostname component."))
}

// ── profiles ────────────────────────────────────────────────────────────────

struct Asked<'a> {
    http: Arc<Http>,
    files: Files,
    /// The one the account names.
    profile: &'a str,
    /// The region of the first profile with a role; the others follow it.
    region: OnceLock<Option<String>>,
    place: OnceLock<String>,
}
impl Asked<'_> {
    /// `resolveProfileData(…)`. `before` are the profiles that led here, `relays`
    /// says that this one only names the source of its keys.
    async fn profile(&self, name: &str, before: &[&str], relays: bool) -> Result<Found, Failed> {
        let p = self.files.profiles.g(name);
        let has_keys = p.has("aws_access_key_id") && p.has("aws_secret_access_key");
        let has_role = p.has("role_arn") && p.has("source_profile") != p.has("credential_source");
        if has_keys && (!before.is_empty() || !(relays || has_role)) {
            return Ok(Found::new(p.g("aws_access_key_id"), p.g("aws_secret_access_key"), p.g("aws_session_token"), None));
        }
        if relays || has_role {
            return Box::pin(self.role(name, p, before)).await;
        }
        if p.has("web_identity_token_file") && p.has("role_arn") {
            return self.visitor(p).await;
        }
        if let Some(line) = p.g("credential_process").nes() {
            return program(name, line).await.map_err(Failed::new);
        }
        if ["sso_start_url", "sso_account_id", "sso_session", "sso_region", "sso_role_name"].iter().any(|k| p.has(k)) {
            return self.portal(name, p).await;
        }
        if let Some(session) = p.g("login_session").nes() {
            return self.login(session, p).await;
        }
        fail(format!("Could not resolve credentials using profile: [{name}] in configuration/credentials file(s)."))
    }

    /// `resolveAssumeRoleCredentials(…)`
    async fn role(&self, name: &str, p: &Value, before: &[&str]) -> Result<Found, Failed> {
        self.region.get_or_init(|| p.g("region").nes().map(str::to_owned));
        let source = p.g("source_profile").nes();
        if source.is_some_and(|s| before.contains(&s)) {
            return fail(format!("Detected a cycle attempting to resolve credentials for profile {}. Profiles visited: {}", self.profile, before.join(", ")));
        }
        if p.has("role_arn") && p.has("mfa_serial") {
            return fail(format!("Profile {name} requires multi-factor authentication, but no MFA code callback was provided."));
        }
        let found = match source {
            Some(source) => {
                let next = self.files.profiles.g(source);
                self.profile(source, &[before, &[source]].concat(), !next.has("role_arn") && next.has("credential_source")).await?
            }
            None => self.surroundings(name, p.g("credential_source").s()).await?,
        };
        let Some(role) = p.g("role_arn").nes() else { return Ok(found) };
        let mut form = vec![
            ("RoleArn", role.to_owned()),
            ("RoleSessionName", p.g("role_session_name").nes().map_or_else(|| format!("vansrouter-{}", js::now_ms()), str::to_owned)),
            ("DurationSeconds", js::num_to_string(js::parse_int(p.g("duration_seconds").nes().unwrap_or("3600")).unwrap_or(f64::NAN))),
        ];
        form.extend(p.g("external_id").nes().map(|id| ("ExternalId", id.to_owned())));
        self.assume("AssumeRole", "assumeRole", role, form, Some(&found.keys)).await
    }
    /// `resolveWebIdentityCredentials(…)`
    async fn visitor(&self, p: &Value) -> Result<Found, Failed> {
        let (file, role) = (p.g("web_identity_token_file").s(), p.g("role_arn").s());
        let token = std::fs::read(file).map_err(|e| Failed::new(unread(&e, Path::new(file))))?;
        let session = p.g("role_session_name").nes().map_or_else(|| format!("vansrouter-session-{}", js::now_ms()), str::to_owned);
        // The region of the profile does not count here.
        self.region.get_or_init(|| None);
        let form = vec![("RoleArn", role.to_owned()), ("RoleSessionName", session), ("WebIdentityToken", String::from_utf8_lossy(&token).into_owned())];
        self.assume("AssumeRoleWithWebIdentity", "assumeRoleWithWebIdentity", role, form, None).await
    }
    /// The region to ask for a role.
    fn place(&self) -> &str {
        self.place.get_or_init(|| {
            let own = self.region.get().cloned().flatten();
            own.or_else(|| env("AWS_REGION")).or_else(|| self.files.usual().g("region").nes().map(str::to_owned)).unwrap_or_else(|| {
                log::err("@aws-sdk - WARN - default STS region of us-east-1 used. See @aws-sdk/credential-providers README and set a region explicitly.");
                "us-east-1".into()
            })
        })
    }
    async fn assume(&self, action: &str, call: &str, role: &str, form: Vec<(&str, String)>, keys: Option<&Keys>) -> Result<Found, Failed> {
        let region = checked(self.place())?;
        let url = format!("https://sts.{region}.{}/", suffix(region));
        let body = url::form_urlencoded::Serializer::new(String::new()).append_pair("Action", action).append_pair("Version", "2011-06-15").extend_pairs(form).finish();
        let said = ask(&self.http, Method::POST, &url, &body, || {
            let headers = vec![("content-type".into(), "application/x-www-form-urlencoded".into())];
            keys.map_or(Ok(headers.clone()), |keys| sign(&url, headers.clone(), body.as_bytes(), keys, region, "sts", js::now_ms()))
        })
        .await?;
        if !said.ok() {
            return fail(tag(&said.text, "Message").unwrap_or("Unknown".into()));
        }
        let get = |name: &str| Value::from(tag(&said.text, name).unwrap_or_default());
        let (id, secret, ends) = (get("AccessKeyId"), get("SecretAccessKey"), get("Expiration"));
        if !id.t() || !secret.t() {
            return fail(format!("Invalid response from STS.{call} call with role {role}"));
        }
        Ok(Found::new(&id, &secret, &get("SessionToken"), ends.t().then(|| time(&ends))))
    }
}

/// `resolveProcessCredentials(…)`: what a program prints.
async fn program(name: &str, line: &str) -> Result<Found, String> {
    let (shell, option) = if cfg!(windows) { ("cmd.exe", "/c") } else { ("/bin/sh", "-c") };
    let ran = tokio::process::Command::new(shell).arg(option).arg(line).stdin(std::process::Stdio::null()).output().await.map_err(|e| e.to_string())?;
    if !ran.status.success() {
        return Err(format!("Command failed: {line}\n{}", String::from_utf8_lossy(&ran.stderr)));
    }
    let Some(said) = js::parse_ok(js::trim(&String::from_utf8_lossy(&ran.stdout))) else {
        return Err(format!("Profile {name} credential_process returned invalid JSON."));
    };
    if said.is_null() {
        return Err("Cannot read properties of null (reading 'Version')".into());
    }
    if said.g("Version").as_f64() != Some(1.0) {
        return Err(format!("Profile {name} credential_process did not return Version 1."));
    }
    if !said.has("AccessKeyId") || !said.has("SecretAccessKey") {
        return Err(format!("Profile {name} credential_process returned invalid credentials."));
    }
    let ends = said.opt("Expiration").filter(|v| v.t()).map(time);
    if ends.is_some_and(|e| e < now()) {
        return Err(format!("Profile {name} credential_process returned expired credentials."));
    }
    Ok(Found::new(said.g("AccessKeyId"), said.g("SecretAccessKey"), said.g("SessionToken"), ends))
}
/// How Node words that a file cannot be read.
fn unread(e: &std::io::Error, file: &Path) -> String {
    let what = match e.kind() {
        std::io::ErrorKind::NotFound => "ENOENT: no such file or directory",
        std::io::ErrorKind::PermissionDenied => "EACCES: permission denied",
        _ => return e.to_string(),
    };
    format!("{what}, open '{}'", file.display())
}

// ── keys of the machine ─────────────────────────────────────────────────────

/// Why the metadata of the machine cannot be had.
struct Unheard {
    status: u16,
    text: &'static str,
}
/// An answer of the computer itself; no proxy knows it.
async fn near(http: &Http, method: Method, url: &str, headers: Headers) -> Result<String, Unheard> {
    let route = Route { direct: true, ..Route::default() };
    let call = Call { method, url, headers, body: None, route: &route, fresh: true, redirects: Redirects::Return };
    let lost = |_| Unheard { status: 0, text: "Unable to connect to instance metadata service" };
    let answer = async {
        let mut up = Upstream::new(http.fetch(call).await.map_err(lost)?, url);
        if !up.ok() {
            return Err(Unheard { status: up.status, text: "Error response received from instance metadata service" });
        }
        up.text().await.map_err(lost)
    };
    tokio::time::timeout(NEAR, answer).await.unwrap_or(Err(Unheard { status: 0, text: "TimeoutError from instance metadata service" }))
}
/// `fromImdsCredentials(JSON.parse(text))`
fn listed(text: &str) -> Result<Found, Failed> {
    let said = js::parse(text).map_err(|_| Failed::new(json_error::message(text)))?;
    if !["AccessKeyId", "SecretAccessKey", "Token", "Expiration"].iter().all(|k| said.g(k).is_string()) {
        return fail("Invalid response received from instance metadata service.");
    }
    Ok(Found::new(said.g("AccessKeyId"), said.g("SecretAccessKey"), said.g("Token"), Some(time(said.g("Expiration")))))
}
impl Asked<'_> {
    /// `resolveCredentialSource(credentialSource, profileName)`
    async fn surroundings(&self, name: &str, source: &str) -> Result<Found, Failed> {
        match source {
            "Environment" => {
                let get = |name: &str| Value::from(env(name).unwrap_or_default());
                let (id, secret, ends) = (get("AWS_ACCESS_KEY_ID"), get("AWS_SECRET_ACCESS_KEY"), get("AWS_CREDENTIAL_EXPIRATION"));
                if !id.t() || !secret.t() {
                    return fail("Unable to find environment variable credentials.");
                }
                Ok(Found::new(&id, &secret, &get("AWS_SESSION_TOKEN"), ends.t().then(|| time(&ends))))
            }
            "EcsContainer" => self.container().await,
            "Ec2InstanceMetadata" => {
                let mut found = self.machine().await?;
                if let Some(ends) = found.ends.as_mut().filter(|ends| **ends < now()) {
                    // The service has a problem; old keys may still do.
                    *ends = now() + 300e3 + (js::random() * 300.0).floor() * 1e3;
                    log::err(&format!("Attempting credential expiration extension due to a credential service availability issue. A refresh of these credentials will be attempted after {}.", js::iso(*ends as i64)));
                }
                Ok(found)
            }
            _ => fail(format!("Unsupported credential source in profile {name}. Got {source}, expected EcsContainer or Ec2InstanceMetadata or Environment.")),
        }
    }
    /// `fromInstanceMetadata(…)`
    async fn machine(&self) -> Result<Found, Failed> {
        const TOKEN: &str = "x-aws-ec2-metadata-token";
        let usual = |variable: &str, key: &str| env(variable).or_else(|| self.files.usual().g(key).nes().map(str::to_owned));
        let base = match usual("AWS_EC2_METADATA_SERVICE_ENDPOINT", "ec2_metadata_service_endpoint") {
            Some(url) => url,
            None => match usual("AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE", "ec2_metadata_service_endpoint_mode").as_deref() {
                None | Some("IPv4") => "http://169.254.169.254".into(),
                Some("IPv6") => "http://[fd00:ec2::254]".into(),
                Some(mode) => return fail(format!("Unsupported endpoint mode: {mode}. Select from IPv4,IPv6")),
            },
        };
        let base = base.trim_end_matches('/');
        let ttl = vec![("x-aws-ec2-metadata-token-ttl-seconds".into(), "21600".into())];
        let headers: Headers = match near(&self.http, Method::PUT, &format!("{base}/latest/api/token"), ttl).await {
            Ok(token) => vec![(TOKEN.into(), token)],
            Err(e) if e.status == 400 => return fail("EC2 Metadata token request returned error"),
            Err(_) => {
                // The older way, without a token, unless somebody forbids it.
                let forbids = |v: &str| !v.is_empty() && v != "false";
                let cause = match js::env("AWS_EC2_METADATA_V1_DISABLED") {
                    Some(v) => forbids(&v).then_some("process environment variable (AWS_EC2_METADATA_V1_DISABLED)"),
                    None => forbids(self.files.profiles.g(self.profile).g("ec2_metadata_v1_disabled").s()).then_some("config file profile (ec2_metadata_v1_disabled)"),
                };
                if let Some(cause) = cause {
                    return fail(format!("AWS EC2 Metadata v1 fallback has been blocked by AWS SDK configuration in the following: [{cause}]."));
                }
                Headers::new()
            }
        };
        let get = async |path: &str| near(&self.http, Method::GET, &format!("{base}/latest/meta-data/iam/security-credentials/{path}"), headers.clone()).await.map_err(|e| Failed::new(e.text));
        let role = get("").await?;
        listed(&get(js::trim(&role)).await?)
    }
    /// `chain(fromHttp(…), fromContainerMetadata(…))`
    async fn container(&self) -> Result<Found, Failed> {
        let url = match (env("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI"), env("AWS_CONTAINER_CREDENTIALS_FULL_URI")) {
            (Some(path), _) => format!("http://169.254.170.2{path}"),
            (None, Some(url)) => url,
            (None, None) => return fail("No HTTP credential provider host provided.\nSet AWS_CONTAINER_CREDENTIALS_FULL_URI or AWS_CONTAINER_CREDENTIALS_RELATIVE_URI."),
        };
        let at = url::Url::parse(&url).map_err(|_| Failed::new("Invalid URL"))?;
        let host = at.host_str().unwrap_or_default();
        let known = matches!(host, "169.254.170.2" | "169.254.170.23" | "[fd00:ec2::23]" | "[::1]" | "localhost");
        let own = host.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback());
        if at.scheme() != "https" && !known && !own {
            return fail("URL not accepted. It must either be HTTPS or match one of the following:\n  - loopback CIDR 127.0.0.0/8 or [::1/128]\n  - ECS container host 169.254.170.2\n  - EKS container host 169.254.170.23 or [fd00:ec2::23]");
        }
        let given = |text: String| if text.contains("\r\n") { fail("Authorization token contains invalid \\r\\n sequence.") } else { Ok(vec![("authorization".into(), text)]) };
        for n in 0..4 {
            let headers = match (env("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE"), env("AWS_CONTAINER_AUTHORIZATION_TOKEN")) {
                (Some(file), _) => given(String::from_utf8_lossy(&std::fs::read(&file).map_err(|e| Failed::new(unread(&e, Path::new(&file))))?).into_owned()),
                (None, Some(token)) => given(token),
                (None, None) => Ok(Headers::new()),
            };
            if let Ok(headers) = headers {
                if let Ok(found) = near(&self.http, Method::GET, &url, headers).await.map(|text| listed(&text)) {
                    return found;
                }
            }
            if n < 3 {
                tokio::time::sleep(NEAR).await;
            }
        }
        if !host.starts_with("169.254.170.2") && !matches!(host, "localhost" | "127.0.0.1") || host == "169.254.170.23" {
            return fail(format!("{host} is not a valid container metadata service hostname"));
        }
        let headers = env("AWS_CONTAINER_AUTHORIZATION_TOKEN").map(|t| ("authorization".into(), t)).into_iter().collect();
        listed(&near(&self.http, Method::GET, &url, headers).await.map_err(|e| Failed::new(e.text))?)
    }
}

// ── signing in with a browser ───────────────────────────────────────────────

const AGAIN: &str = "To refresh this SSO session run 'aws sso login' with the corresponding profile.";

/// A stored sign-in.
fn stored(file: &Path) -> Result<Value, String> {
    let text = std::fs::read(file).map_err(|e| format!("Error: {}", unread(&e, file)))?;
    let text = String::from_utf8_lossy(&text);
    js::parse(&text).map_err(|_| format!("SyntaxError: {}", json_error::message(&text)))
}
impl Asked<'_> {
    /// `fromSSO(…)`
    async fn portal(&self, name: &str, p: &Value) -> Result<Found, Failed> {
        let mut p = p.clone();
        let session = p.g("sso_session").nes().map(str::to_owned);
        if let Some(session) = &session {
            let shared = self.files.config.g(&format!("sso-session.{session}"));
            if !shared.t() {
                return fail("Cannot read properties of undefined (reading 'sso_region')");
            }
            for k in ["sso_region", "sso_start_url"] {
                p.set(k, shared.g(k).clone());
            }
        }
        let [start, account, region, role] = ["sso_start_url", "sso_account_id", "sso_region", "sso_role_name"].map(|k| p.g(k).s());
        if [start, account, region, role].contains(&"") {
            let given: Vec<_> = p.as_object().into_iter().flatten().map(|(k, _)| k.as_str()).collect();
            return fail(format!(
                "Profile is configured with invalid SSO credentials. Required parameters \"sso_account_id\", \"sso_region\", \"sso_role_name\", \
                 \"sso_start_url\". Got {}\nReference: https://docs.aws.amazon.com/cli/latest/userguide/cli-configure-sso.html",
                given.join(", ")
            ));
        }
        let hint = "To refresh this SSO session run aws sso login with the corresponding profile.";
        let (token, ends) = match &session {
            Some(session) => {
                let http = self.http.clone();
                let (session, region, name) = (session.clone(), region.to_owned(), name.to_owned());
                // A token is good for one renewal: it goes on whoever waits.
                let task = tokio::spawn(async move { shared_token(&http, &session, &region, &name).await });
                let (token, ends) = task.await.unwrap_or_else(|e| fail(e.to_string()))?;
                if ends.is_nan() {
                    return fail("Invalid time value");
                }
                (token, ends)
            }
            None => match stored(&cache("sso", &js::sha1_hex(start))) {
                Ok(token) => (token.g("accessToken").s().to_owned(), token.opt("expiresAt").map_or(f64::NAN, time)),
                Err(_) => return fail(format!("The SSO session associated with this profile is invalid. {hint}")),
            },
        };
        if ends <= now() {
            return fail(format!("The SSO session associated with this profile has expired. {hint}"));
        }
        let region = checked(region)?;
        let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("account_id", account).append_pair("role_name", role).finish().replace('+', "%20");
        let url = format!("https://portal.sso.{region}.{}/federation/credentials?{query}", suffix(region));
        let bearer: Headers = Some(token).filter(|t| !t.is_empty()).map(|t| ("x-amz-sso_bearer_token".into(), t)).into_iter().collect();
        let said = ask(&self.http, Method::GET, &url, "", || Ok(bearer.clone())).await.map_err(|e| {
            let (class, text) = heard(&e);
            Failed::new(format!("{class}: {text}"))
        })?;
        if !said.ok() {
            return Err(said.failure());
        }
        let said = said.json()?;
        let keys = said.g("roleCredentials");
        if !["accessKeyId", "secretAccessKey", "sessionToken", "expiration"].iter().all(|k| keys.g(k).t()) {
            return fail("SSO returns an invalid temporary credential.");
        }
        Ok(Found::new(keys.g("accessKeyId"), keys.g("secretAccessKey"), keys.g("sessionToken"), Some(time(keys.g("expiration")))))
    }
}
/// `fromSso(…)` of `@aws-sdk/token-providers`: the token of a sign-in several
/// profiles share, and when it ends.
async fn shared_token(http: &Http, session: &str, region: &str, profile: &str) -> Result<(String, f64), Failed> {
    static TRIED: LazyLock<tokio::sync::Mutex<HashMap<String, i64>>> = LazyLock::new(Default::default);
    let mut tried = TRIED.lock().await;
    let file = cache("sso", &js::sha1_hex(session));
    let Ok(mut token) = stored(&file) else {
        return fail(format!("The SSO session token associated with profile={profile} was not found or is invalid. {AGAIN}"));
    };
    let needs = |from: &Value, names: &[&str], end: &str| names.iter().find(|k| !from.has(k)).map_or(Ok(()), |k| fail(format!("Value not present for '{k}' in SSO Token{end}. {AGAIN}")));
    needs(&token, &["accessToken", "expiresAt"], "")?;
    let old = (token.g("accessToken").s().to_owned(), time(token.g("expiresAt")));
    let old_one = |old: (String, f64)| if old.1 < now() { fail(format!("Token is expired. {AGAIN}")) } else { Ok(old) };
    if old.1 - now() > LEAD_MS {
        return Ok(old);
    }
    if tried.get(session).is_some_and(|at| js::now_ms() - at < PAUSE_MS) {
        return old_one(old);
    }
    needs(&token, &["clientId", "clientSecret", "refreshToken"], ". Cannot refresh")?;
    tried.insert(session.to_owned(), js::now_ms());
    let renewed = async {
        let region = checked(region)?;
        let body = obj! { "clientId": token.g("clientId").clone(), "clientSecret": token.g("clientSecret").clone(), "grantType": "refresh_token", "refreshToken": token.g("refreshToken").clone() };
        let said = ask(http, Method::POST, &format!("https://oidc.{region}.{}/token", suffix(region)), &js::stringify(&body), || Ok(vec![("content-type".into(), "application/json".into())])).await?;
        let new = if said.ok() { said.json()? } else { return Err(said.failure()) };
        needs(&new, &["accessToken", "expiresIn"], "")?;
        Ok(new)
    };
    let Ok(new) = renewed.await else { return old_one(old) };
    let ends = now() + js::to_number(new.g("expiresIn")) * 1e3;
    token.set("accessToken", new.g("accessToken").clone());
    token.set("expiresAt", js::iso(ends as i64));
    token.set_opt("refreshToken", new.opt("refreshToken").cloned());
    // The token is good even if it cannot be kept.
    let _ = std::fs::write(&file, js::stringify_pretty(&token));
    Ok((new.g("accessToken").s().to_owned(), ends))
}

/// Shows that this program has the key of a sign-in: `generateDpop(…)`.
fn proof(pem: &str, url: &str) -> Result<String, Failed> {
    // The only form `aws login` writes: a P-256 key with its public half.
    let der = js::b64_decode(&jsre!(r"-----(?:BEGIN|END) EC PRIVATE KEY-----|\s", "g").replace_all(pem, ""));
    let curve = *b"\xa0\x0a\x06\x08\x2a\x86\x48\xce\x3d\x03\x01\x07\xa1\x44\x03\x42\x00";
    let fits = der.len() == 121 && der[..7] == *b"\x30\x77\x02\x01\x01\x04\x20" && der[39..56] == curve;
    let random = ring::rand::SystemRandom::new();
    let pair = fits.then(|| EcdsaKeyPair::from_private_key_and_public_key(&ECDSA_P256_SHA256_FIXED_SIGNING, &der[7..39], &der[56..], &random).ok()).flatten();
    let unusable = || Failed::new("CredentialsProviderError: Failed to generate Dpop proof: error:1E08010C:DECODER routines::unsupported");
    let pair = pair.ok_or_else(unusable)?;
    let part = |b: &[u8]| Value::from(js::b64url(b));
    let head = obj! { "alg": "ES256", "typ": "dpop+jwt", "jwk": obj! { "kty": "EC", "crv": "P-256", "x": part(&der[57..89]), "y": part(&der[89..]) } };
    let claims = obj! { "jti": js::uuid(), "htm": "POST", "htu": url, "iat": js::now_s() };
    let text = format!("{}.{}", js::b64url(js::stringify(&head)), js::b64url(js::stringify(&claims)));
    let signature = pair.sign(&random, text.as_bytes()).map_err(|_| unusable())?;
    Ok(format!("{text}.{}", js::b64url(signature.as_ref())))
}
impl Asked<'_> {
    /// `fromLoginCredentials(…)`
    async fn login(&self, session: &str, p: &Value) -> Result<Found, Failed> {
        static TURN: LazyLock<Arc<tokio::sync::Mutex<()>>> = LazyLock::new(Default::default);
        let name = js::sha256_hex(session);
        let file = js::env("AWS_LOGIN_CACHE_DIRECTORY").map_or_else(|| cache("login", &name), |d| Path::new(&d).join(format!("{name}.json")));
        let turn = TURN.clone().lock_owned().await;
        let token = stored(&file).and_then(|token| {
            let mut missing: Vec<_> = ["accessToken", "clientId", "refreshToken", "dpopKey"].into_iter().filter(|k| !token.g(k).t()).collect();
            missing.extend((!token.g("accessToken").g("accountId").t()).then_some("accountId"));
            if missing.is_empty() { Ok(token) } else { Err(format!("CredentialsProviderError: Token validation failed, missing fields: {}", missing.join(", "))) }
        });
        let token = token.map_err(|e| Failed::new(format!("Failed to load token from {}: {e}", file.display())))?;
        let keys = |token: &Value| {
            let k = token.g("accessToken");
            Found::new(k.g("accessKeyId"), k.g("secretAccessKey"), k.g("sessionToken"), Some(k.opt("expiresAt").map_or(f64::NAN, time)))
        };
        let old = keys(&token);
        let ends = old.ends.unwrap_or(f64::NAN);
        if !(ends - now() <= LEAD_MS) {
            return Ok(old);
        }
        let region = p.g("region").nes().map(str::to_owned).or_else(|| env("AWS_REGION")).or_else(|| self.files.usual().g("region").nes().map(str::to_owned));
        let http = self.http.clone();
        let renewed = tokio::spawn(async move {
            let _turn = turn;
            let new = renew(&http, &token, region.as_deref()).await?;
            let mut token = token;
            let end = now() + new.g("expiresIn").as_f64().unwrap_or(900.0) * 1e3;
            let mut fresh = token.g("accessToken").clone();
            for k in ["accessKeyId", "secretAccessKey", "sessionToken"] {
                fresh.set(k, new.g("accessToken").g(k).clone());
            }
            fresh.set("expiresAt", js::iso(end as i64));
            token.set("accessToken", fresh);
            token.set("refreshToken", new.g("refreshToken").clone());
            if let Some(dir) = file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            std::fs::write(&file, js::stringify_pretty(&token)).map_err(|e| Refused::Else(format!("Error: {}", unread(&e, &file))))?;
            Ok(token)
        });
        match renewed.await.unwrap_or_else(|e| Err(Refused::Else(e.to_string()))) {
            Ok(token) => Ok(keys(&token)),
            Err(Refused::Told(why)) => fail(why),
            Err(Refused::Else(_)) if ends > now() => Ok(old),
            Err(Refused::Else(why)) => fail(format!("Failed to refresh token: {why}. Please re-authenticate using aws login")),
        }
    }
}
enum Refused {
    /// Amazon says that one has to sign in again.
    Told(String),
    Else(String),
}
/// The answer to a renewal of `aws login`.
async fn renew(http: &Http, token: &Value, region: Option<&str>) -> Result<Value, Refused> {
    let other = |e: Failed| Refused::Else(e.message);
    let region = checked(region.ok_or_else(|| Refused::Else("Error: Region is missing".into()))?).map_err(|e| Refused::Else(format!("Error: {}", e.message)))?;
    let host = match suffix(region) {
        "amazonaws.com.cn" => "amazonaws.cn",
        "amazonaws.com" if region.starts_with("us-gov-") => "amazonaws-us-gov.com",
        "amazonaws.com" => "aws.amazon.com",
        other => other,
    };
    let url = format!("https://{region}.signin.{host}/v1/token");
    let pem = token.g("dpopKey").s();
    proof(pem, &url).map_err(other)?;
    let body = obj! { "clientId": token.g("clientId").clone(), "grantType": "refresh_token", "refreshToken": token.g("refreshToken").clone() };
    let body = js::stringify(&body);
    let said = ask(http, Method::POST, &url, &body, || Ok(vec![("content-type".into(), "application/json".into()), ("DPoP".into(), proof(pem, &url)?)]));
    let said = said.await.map_err(|e| {
        let (class, text) = heard(&e);
        Refused::Else(format!("{class}: {text}"))
    })?;
    if said.code == "AccessDeniedException" {
        return Err(Refused::Told(match js::parse_ok(&said.text).unwrap_or_default().g("error").s() {
            "TOKEN_EXPIRED" => "Your session has expired. Please reauthenticate.".into(),
            "USER_CREDENTIALS_CHANGED" => "Unable to refresh credentials because of a change in your password. Please reauthenticate with your new password.".into(),
            "INSUFFICIENT_PERMISSIONS" => "Unable to refresh credentials due to insufficient permissions. You may be missing permission for the 'CreateOAuth2Token' action.".into(),
            _ => format!("Failed to refresh token: {}. Please re-authenticate using `aws login`", said.failure().message),
        }));
    }
    if !said.ok() {
        return Err(other(said.failure()));
    }
    let new = said.json().map_err(other)?;
    let keys = new.g("accessToken");
    if !["accessKeyId", "secretAccessKey", "sessionToken"].iter().all(|k| keys.g(k).t()) || !new.g("refreshToken").t() {
        return Err(Refused::Else("CredentialsProviderError: Token refresh response missing required fields".into()));
    }
    Ok(new)
}
