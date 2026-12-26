//! Proxy pools from elsewhere: whether one works, lists of public proxies, and
//! relays put on somebody's servers (`src/app/api/proxy-pools/*`).

use super::{made, ok, probe, refuse, trimmed, Answer, Ask, Stop};
use crate::executor::Upstream;
use crate::http::{Call, Failed, Headers, Route};
use crate::kinds::wire;
use crate::kinds::forms::{multipart, Part, Upload};
use crate::log;
use crate::state::{blocking, App};
use bytes::Bytes;
use reqwest::{Method, StatusCode};
use std::collections::HashSet;
use std::time::Duration;
use tokio::time::{sleep, Instant};
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::tables::DASHBOARD;
use vr_core::{jsre, obj};
use vr_store::pools;

// ── trying one ──────────────────────────────────────────────────────────────

/// `testVercelRelay(relayUrl)`
async fn try_relay(app: &App, url: &str) -> Value {
    let begun = Instant::now();
    let headers = vec![("x-relay-target".into(), "https://httpbin.org".into()), ("x-relay-path".into(), "/get".into())];
    let route = Route { direct: true, ..Default::default() };
    let failed = |why: &str| obj! { "ok": false, "status": 500, "error": why };
    let call = Call { fresh: true, ..Call::get(url, headers, &route) };
    match tokio::time::timeout(Duration::from_secs(10), wire::send(app, call)).await {
        Err(_) => failed("Relay test timed out"),
        Ok(Err(e)) => failed(&e.message),
        Ok(Ok(up)) => obj! { "ok": up.ok(), "status": up.status, "statusText": StatusCode::from_u16(up.status).ok().and_then(|s| s.canonical_reason()).unwrap_or_default(), "elapsedMs": begun.elapsed().as_millis() as i64 },
    }
}
pub async fn test(ask: &Ask<'_>) -> Answer {
    let app = ask.app;
    let Some(pool) = blocking(|| pools::get(&app.db, &ask.id))? else { return refuse(404, "Proxy pool not found") };
    let url = pool.g("proxyUrl");
    let result = match pool.g("type").s() {
        "vercel" | "cloudflare" | "deno" | "netlify" => try_relay(app, url.s()).await,
        _ => probe::test(app, url, &NULL, &NULL).await,
    };
    let (now, works) = (js::iso_now(), result.g("ok").clone());
    let or_null = |key: &str| js::or(result.g(key), &NULL).clone();
    let why = if works.t() { NULL.clone() } else { js::or(result.g("error"), &format!("Proxy test failed with status {}", js::to_string(result.g("status"))).into()).clone() };
    let change = obj! { "testStatus": if works.t() { "active" } else { "error" }, "lastTestedAt": now.clone(), "lastError": why, "isActive": works.clone() };
    blocking(|| pools::update(&app.db, &ask.id, &change))?;
    ok(&obj! {
        "ok": works, "status": result.g("status").clone(), "statusText": or_null("statusText"), "error": or_null("error"),
        "elapsedMs": js::or(result.g("elapsedMs"), &0.into()).clone(), "testedAt": now,
    })
}

// ── lists of public proxies ─────────────────────────────────────────────────

const LEVELS: [&str; 3] = ["elite", "anonymous", "transparent"];
/// `normalizeProxyUrlKey(value)`
fn address(v: &Value) -> String {
    let text = js::trim(v.s());
    url::Url::parse(text).map_or_else(|_| text.to_owned(), |u| u.to_string())
}
/// What somebody wants to have (`parseImportRequest`).
struct Wish<'a> {
    protocol: &'a str,
    count: usize,
    country: String,
    level: String,
    https: bool,
    speed: Option<f64>,
    order: &'a str,
}
fn wish<'a>(body: &'a Value, source: &Value) -> Result<Wish<'a>, Stop> {
    let (label, can) = (source.g("label").s(), |what: &str| source.g(what).t());
    let number = |key: &str| js::to_string(body.g(key));
    let known = |key: &str| source.g(key).num().unwrap_or_default();
    let count = js::parse_int(&number("count")).map_or(known("defaultCount"), |n| n.max(known("minCount")).min(known("maxCount")));
    let country = trimmed(body, "country").to_uppercase();
    if !country.is_empty() && !(can("supportsCountry") && jsre!(r"^[A-Za-z]{2}(,[A-Za-z]{2})*$").test(&country)) {
        return refuse(400, format!("Invalid country filter for {label}"));
    }
    let level = trimmed(body, "anonymity").to_lowercase();
    if !level.is_empty() && !LEVELS.contains(&level.as_str()) {
        return refuse(400, "Invalid anonymity filter");
    }
    let speed = js::parse_float(&number("maxSpeed")).filter(|n| n.is_finite() && *n > 0.0);
    if speed.is_some() && !can("supportsMaxSpeed") {
        return refuse(400, format!("Speed filter is not supported for {label}"));
    }
    let order = body.g("orderBy").nes().unwrap_or("success");
    if !can("supportsOrderBy") && order != "success" {
        return refuse(400, format!("Ordering is not supported for {label}"));
    }
    let protocol = body.g("protocol");
    let protocol = if source.g("protocols").arr().contains(protocol) { protocol.s() } else { "http" };
    Ok(Wish { protocol, count: count as usize, country, level, https: body.g("httpsOnly") == &Value::Bool(true), speed, order })
}
/// `resolveVpsLabFile(options)`
fn file(wish: &Wish) -> String {
    match (wish.protocol, wish.level.as_str(), wish.https) {
        ("socks5", ..) => "socks5_all.txt".into(),
        (_, "" | "transparent", true) => "http_ssl.txt".into(),
        (_, level, true) => format!("http_ssl_{level}.txt"),
        (_, "", false) => "http_all.txt".into(),
        (_, level, false) => format!("http_{level}.txt"),
    }
}
/// `parseVpsLabText(text, options)`: a name and an address each.
fn lines(text: &str, wish: &Wish) -> Vec<(String, String)> {
    let (mut out, mut seen) = (vec![], HashSet::new());
    let scheme = if wish.protocol == "socks5" { "socks5" } else { "http" };
    for line in jsre!(r"\r\n|\n|\r", "g").split(text) {
        let line = js::trim(line);
        let Some(m) = jsre!(r"^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3}):(\d{1,5})$").exec(line) else { continue };
        if (1..=4).any(|i| m.get(line, i).parse::<u16>().is_ok_and(|n| n > 255)) {
            continue;
        }
        let url = address(&format!("{scheme}://{line}").into());
        if !seen.insert(url.clone()) {
            continue;
        }
        out.push((format!("VPSLab {line}"), url));
        if out.len() >= wish.count {
            break;
        }
    }
    out
}
/// `buildFreeProxyDbUrl(options)`
fn search(wish: &Wish) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("protocol", wish.protocol);
    for (key, value) in [("country", &wish.country), ("anonymity", &wish.level)] {
        if !value.is_empty() {
            query.append_pair(key, value);
        }
    }
    if wish.https {
        query.append_pair("https", "1");
    }
    if let Some(speed) = wish.speed {
        query.append_pair("speed", &format!("0,{}", js::num_to_string(speed)));
    }
    query.append_pair("page_size", &wish.count.max(100).to_string()).append_pair("order_by", "last_checked").append_pair("order_dir", "desc");
    format!("https://freeproxydb.com/api/proxy/search?{}", query.finish())
}
/// The smallest first. What is no number stays where it is, as in JS; the sort of
/// the standard library does not put up with that.
fn put_in_order(rows: &mut [&Value], key: impl Fn(&Value) -> f64) {
    for i in 1..rows.len() {
        let mut at = i;
        while at > 0 && key(rows[at]) < key(rows[at - 1]) {
            rows.swap(at, at - 1);
            at -= 1;
        }
    }
}
/// `parseFreeProxyDbPayload(payload, options)`
fn rows(all: &Value, wish: &Wish) -> Vec<(String, String)> {
    let mut seen = HashSet::new();
    let mut good: Vec<&Value> = vec![];
    for row in all.g("data").g("data").arr() {
        let link = row.g("connect_string");
        let is_known = matches!(js::trim(link.s()).split("://").next(), Some("http" | "socks5"));
        if row.g("is_valid").num() == Some(1.0) && is_known && seen.insert(address(link)) {
            good.push(row);
        }
    }
    let number = |row: &Value, key: &str| js::to_number(js::or(row.g(key), &0.into()));
    let speed = |row: &Value| Some(number(row, "speed")).filter(|n| *n > 0.0).unwrap_or(f64::INFINITY);
    match wish.order {
        "success" => put_in_order(&mut good, |row| -number(row, "check_success_count")),
        "latency" => put_in_order(&mut good, speed),
        _ => {}
    }
    good.truncate(wish.count);
    let named = |row: &Value| {
        let mut words = vec!["FreeProxyDB".to_owned()];
        words.extend(row.g("country").nes().map(str::to_owned));
        words.extend(row.g("anonymity").as_str().filter(|l| LEVELS.contains(l)).map(str::to_owned));
        words.extend(Some(speed(row)).filter(|n| n.is_finite()).map(|n| format!("{}s", js::to_fixed(n, 1))));
        let ip = row.opt("ip").map_or("undefined".into(), js::to_string);
        words.push(if row.g("port").t() { format!("{ip}:{}", js::to_string(row.g("port"))) } else { ip });
        words.join(" ")
    };
    good.into_iter().map(|row| (named(row), address(row.g("connect_string")))).collect()
}
/// `fetchUpstream(url)`; the time limit is over once the answer begins.
async fn list(app: &App, url: &str, label: &str) -> Result<Upstream, (u16, String)> {
    let headers = vec![("accept".into(), "application/json, text/plain, */*".into())];
    let route = Route::default();
    let answer = tokio::time::timeout(Duration::from_secs(20), async {
        let mut up = wire::send(app, Call::get(url, headers, &route)).await.map_err(|e| (502, e.message))?;
        if up.ok() {
            return Ok(up);
        }
        let said = up.text().await.unwrap_or_default();
        let said = if said.is_empty() { said } else { format!(": {}", js::head(&said, 200)) };
        let hint = if up.status == 429 { format!(" {label} public rate limit reached — retry in a minute or lower the count.") } else { String::new() };
        Err((if up.status == 429 { 429 } else { 502 }, format!("{label} returned HTTP {}{said}.{hint}", up.status)))
    });
    answer.await.unwrap_or_else(|_| Err((502, format!("{label} request timed out after 20000ms."))))
}
pub async fn import(ask: &Ask<'_>) -> Answer {
    let (app, body) = (ask.app, ask.sent.as_ref().unwrap_or(&NULL));
    let id = body.g("source").s();
    let Some(source) = DASHBOARD.g("proxySources").opt(id) else { return refuse(400, "Unknown proxy source") };
    let (wish, label) = (wish(body, source)?, source.g("label").s());
    let work = async {
        if id == "vpslab" {
            let url = format!("https://raw.githubusercontent.com/VPSLabCloud/VPSLab-Free-Proxy-List/main/{}", file(&wish));
            let text = list(app, &url, label).await?.text().await.map_err(|e| (502, e.message))?;
            return Ok(lines(&text, &wish));
        }
        let all = list(app, &search(&wish), label).await?.json().await;
        all.map(|all| rows(&all, &wish)).map_err(|_| (502, "FreeProxyDB returned a non-JSON payload.".to_owned()))
    };
    let found = match work.await {
        Ok(found) => found,
        Err((status, why)) => return refuse(status, why),
    };
    let fetched = found.len();
    let (mut created, mut twice, mut failed) = (vec![], 0, 0);
    blocking(|| {
        let mut there: HashSet<String> = pools::list(&app.db, None, None)?.iter().map(|p| address(p.g("proxyUrl"))).collect();
        for (name, url) in found {
            if !there.insert(url.clone()) {
                twice += 1;
                continue;
            }
            match pools::create(&app.db, &obj! { "name": name, "proxyUrl": url, "noProxy": "", "isActive": true, "type": "http" }) {
                Ok(pool) => created.push(obj! { "id": pool.g("id").clone(), "name": pool.g("name").clone(), "proxyUrl": pool.g("proxyUrl").clone() }),
                Err(_) => failed += 1,
            }
        }
        Ok::<_, vr_store::Error>(())
    })?;
    let mut out = obj! {
        "source": id, "file": if id == "vpslab" { file(&wish).into() } else { NULL.clone() }, "fetched": fetched,
        "imported": created.len(), "duplicates": twice, "failed": failed, "created": created,
    };
    if fetched == 0 {
        out.set("reason", "No currently-valid proxies matched these filters — relax the filters, switch the ordering, or try again later (the list refreshes continuously).");
    }
    ok(&out)
}

// ── relays ──────────────────────────────────────────────────────────────────

/// A deployment that did not work out: refused, or broken off.
enum Halt {
    Said(u16, String),
    Broke(Failed),
}
impl From<Failed> for Halt {
    fn from(e: Failed) -> Self {
        Halt::Broke(e)
    }
}
fn said<T>(status: u16, why: impl Into<String>) -> Result<T, Halt> {
    Err(Halt::Said(status, why.into()))
}
fn broke<T>(why: impl Into<String>) -> Result<T, Halt> {
    Err(Halt::Broke(Failed::new(why.into())))
}
/// Somebody's API with the key for it.
struct Api<'a> {
    app: &'a App,
    base: String,
    headers: Headers,
}
impl<'a> Api<'a> {
    fn new(app: &'a App, base: impl Into<String>, token: &str) -> Self {
        Api { app, base: base.into(), headers: vec![("authorization".into(), wire::bearer(token))] }
    }
    async fn ask(&self, method: Method, path: &str, kind: Option<&str>, body: Option<Bytes>) -> Result<Upstream, Failed> {
        let mut headers = self.headers.clone();
        headers.extend(kind.map(|k| ("content-type".into(), k.into())));
        let url = format!("{}{path}", self.base);
        wire::send(self.app, Call { method, body, ..Call::get(&url, headers, &Route::default()) }).await
    }
    async fn send(&self, method: Method, path: &str, body: &Value) -> Result<Upstream, Failed> {
        self.ask(method, path, Some("application/json"), Some(wire::text(body))).await
    }
    async fn get(&self, path: &str) -> Result<Upstream, Failed> {
        self.ask(Method::GET, path, None, None).await
    }
}
/// The JSON of an error, or an empty object.
async fn why(up: &mut Upstream) -> Value {
    up.json().await.ok().filter(|v| !v.is_null()).unwrap_or_else(js::empty)
}
/// `v.trim()` of a field that may be missing. What is no text only Node knows.
fn word(body: &Value, key: &str) -> Result<String, Stop> {
    super::text(body, key).map(|s| js::trim(s).to_owned())
}
fn some_name() -> String {
    format!("relay-{}", js::base36(js::now_ms() as u64))
}
/// Stores the pool for a relay that runs.
fn finish(app: &App, kind: &str, who: &str, work: Result<(String, String), Halt>) -> Answer {
    match work {
        Ok((name, url)) => {
            let pool = obj! { "name": name, "proxyUrl": url.clone(), "type": kind, "noProxy": "", "isActive": true, "strictProxy": false };
            match blocking(|| pools::create(&app.db, &pool)) {
                Ok(pool) => made(&obj! { "proxyPool": pool, "deployUrl": url }),
                Err(e) => refuse(500, e.to_string()),
            }
        }
        Err(Halt::Said(status, why)) => refuse(status, why),
        Err(Halt::Broke(e)) => {
            log::out(&format!("Error deploying {who} relay: {e}"));
            refuse(500, if e.message.is_empty() { "Deploy failed" } else { &e.message })
        }
    }
}

pub async fn vercel(ask: &Ask<'_>) -> Answer {
    let (body, token) = (&ask.body, super::text(&ask.body, "vercelToken")?);
    let name = Some(word(body, "projectName")?).filter(|n| !n.is_empty()).unwrap_or_else(some_name);
    if token.is_empty() {
        return refuse(400, "Vercel API token is required");
    }
    finish(ask.app, "vercel", "Vercel", on_vercel(ask.app, token, name).await)
}
async fn on_vercel(app: &App, token: &str, name: String) -> Result<(String, String), Halt> {
    let api = Api::new(app, "https://api.vercel.com", token);
    let file = |name: &str, data: Value| obj! { "file": name, "data": data };
    let mut up = api.send(Method::POST, "/v13/deployments", &obj! {
        "name": name.as_str(),
        "files": vec![
            file("api/relay.js", DASHBOARD.g("relays").g("vercel").clone()),
            file("package.json", js::stringify(&obj! { "name": name.as_str(), "version": "1.0.0" }).into()),
            file("vercel.json", r#"{"rewrites":[{"source":"/(.*)","destination":"/api/relay"}]}"#.into()),
        ],
        "projectSettings": obj! { "framework": Value::Null }, "target": "production",
    }).await?;
    if !up.ok() {
        let said_why = why(&mut up).await;
        return said(up.status, js::to_string(js::or(said_why.g("error").g("message"), &"Failed to create Vercel deployment".into())));
    }
    let new = up.json().await?;
    let named = |v: &Value| v.opt("id").filter(|v| v.t()).or(v.opt("uid")).map_or("undefined".into(), js::to_string);
    let project = if new.g("projectId").t() { js::to_string(new.g("projectId")) } else { name.clone() };
    // Anybody may use it, not only those with an account there.
    api.send(Method::PATCH, &format!("/v9/projects/{project}"), &obj! { "ssoProtection": Value::Null }).await?;
    let until = Instant::now() + Duration::from_secs(120);
    loop {
        let state = api.get(&format!("/v13/deployments/{}", named(&new))).await?.json().await?;
        match state.g("readyState").s() {
            "READY" => return Ok((name, format!("https://{}", state.opt("url").map_or("undefined".into(), js::to_string)))),
            s @ ("ERROR" | "CANCELED") => return broke(format!("Deployment failed: {s}")),
            _ if Instant::now() >= until => return broke("Deployment timed out"),
            _ => sleep(Duration::from_secs(3)).await,
        }
    }
}

pub async fn cloudflare(ask: &Ask<'_>) -> Answer {
    let (account, token) = (word(&ask.body, "accountId")?, word(&ask.body, "apiToken")?);
    let name = Some(word(&ask.body, "projectName")?).filter(|n| !n.is_empty()).unwrap_or_else(some_name);
    if account.is_empty() || token.is_empty() {
        return refuse(400, "Cloudflare Account ID and API Token are required");
    }
    finish(ask.app, "cloudflare", "Cloudflare", on_cloudflare(ask.app, &account, &token, name).await)
}
async fn on_cloudflare(app: &App, account: &str, token: &str, name: String) -> Result<(String, String), Halt> {
    let api = Api::new(app, format!("https://api.cloudflare.com/client/v4/accounts/{account}/workers"), token);
    let part = |name: &str, mime: &str, text: String| Upload { name: name.into(), mime: mime.into(), bytes: text.into() };
    let code = part("index.js", "application/javascript+module", DASHBOARD.g("relays").g("cloudflare").s().into());
    let about = part("metadata.json", "application/json", r#"{"main_module":"index.js","compatibility_date":"2024-03-20","observability":{"enabled":true}}"#.into());
    let (kind, form) = multipart(&[("index.js", Part::File(&code)), ("metadata", Part::File(&about))]);
    let script = format!("/scripts/{name}");
    let mut up = api.ask(Method::PUT, &script, Some(&kind), Some(form)).await?;
    if !up.ok() {
        let err = why(&mut up).await;
        log::err(&format!("Cloudflare upload error: {}", js::stringify(&err)));
        return said(up.status, js::to_string(js::or(err.g("errors").at(0).g("message"), &"Failed to upload Worker to Cloudflare".into())));
    }
    let mut up = api.send(Method::POST, &format!("{script}/subdomain"), &obj! { "enabled": true }).await?;
    if !up.ok() {
        log::err(&format!("Cloudflare subdomain enable error: {}", js::stringify(&why(&mut up).await)));
    }
    let mut up = api.ask(Method::GET, "/subdomain", Some("application/json"), None).await?;
    if up.ok() {
        let answer = up.json().await?;
        let owner = answer.g("result").g("subdomain");
        if owner.t() {
            let url = format!("https://{name}.{}.workers.dev", js::to_string(owner));
            return Ok((name, url));
        }
    }
    said(400, "Worker deployed but failed to retrieve workers.dev subdomain. Make sure you have setup a workers.dev subdomain in Cloudflare Dashboard.")
}

pub async fn deno(ask: &Ask<'_>) -> Answer {
    let (token, owner) = (word(&ask.body, "denoToken")?, word(&ask.body, "orgDomain")?);
    let name = Some(word(&ask.body, "projectName")?).filter(|n| !n.is_empty()).unwrap_or_else(some_name);
    if owner.is_empty() {
        return refuse(400, "Organization domain is required");
    }
    if token.is_empty() {
        return refuse(400, "Deno Deploy API token is required");
    }
    finish(ask.app, "deno", "Deno Deploy", on_deno(ask.app, &token, &owner, name).await)
}
async fn on_deno(app: &App, token: &str, owner: &str, name: String) -> Result<(String, String), Halt> {
    let api = Api::new(app, "https://api.deno.com/v2", token);
    let mut up = api.send(Method::POST, "/apps", &obj! {
        "slug": name.as_str(), "labels": obj! { "custom.kind": "9router-relay" },
        "config": obj! { "install": "deno install", "runtime": obj! { "type": "dynamic", "entrypoint": "main.ts" } },
    }).await?;
    if up.status == 409 {
        return said(409, format!("App \"{name}\" already exists. Choose a different name."));
    }
    if !up.ok() {
        let text = up.text().await.unwrap_or_default();
        return said(up.status, format!("Failed to create app ({}): {text}", up.status));
    }
    let word = |v: &Value, key: &str| v.opt(key).map_or("undefined".into(), js::to_string);
    let place = format!("/apps/{}", word(&up.json().await?, "id"));
    let code = obj! { "kind": "file", "content": DASHBOARD.g("relays").g("deno").clone(), "encoding": "utf-8" };
    let mut up = api.send(Method::POST, &format!("{place}/deploy"), &obj! { "assets": obj! { "main.ts": code } }).await?;
    if !up.ok() {
        let text = up.text().await.unwrap_or_default();
        log::err(&format!("Deno Deploy error: {} {text}", up.status));
        let _ = api.ask(Method::DELETE, &place, None, None).await;
        return said(up.status, format!("Deploy failed ({}): {text}", up.status));
    }
    let new = up.json().await?;
    let mut state = word(&new, "status");
    let until = Instant::now() + Duration::from_secs(60);
    while state == "queued" || state == "building" {
        if Instant::now() >= until {
            return broke("Deploy timed out after 60 seconds");
        }
        sleep(Duration::from_secs(2)).await;
        let mut up = api.get(&format!("/revisions/{}", word(&new, "id"))).await?;
        if !up.ok() {
            break;
        }
        state = word(&up.json().await?, "status");
    }
    if state != "succeeded" {
        let _ = api.ask(Method::DELETE, &place, None, None).await;
        return said(500, format!("Deploy failed with status: {state}"));
    }
    let url = format!("https://{name}.{}.deno.net", owner.split('.').next().unwrap_or_default());
    log::out(&format!("Deno deployUrl: {url}"));
    Ok((name, url))
}

/// `sanitizeSiteName(raw)`
fn site_name(raw: &Value) -> String {
    let name = js::trim(raw.s()).to_lowercase();
    let clean = jsre!("[^a-z0-9-]", "g").replace_all(&name, "-").into_owned();
    let clean = jsre!("-+", "g").replace_all(&clean, "-").into_owned();
    Some(clean.trim_matches('-')).filter(|n| !n.is_empty()).map_or_else(some_name, str::to_owned)
}
pub async fn netlify(ask: &Ask<'_>) -> Answer {
    let token = word(&ask.body, "netlifyToken")?;
    let name = [ask.body.g("projectName"), ask.body.g("siteName")].into_iter().find(|v| !v.is_null()).unwrap_or(&NULL);
    if token.is_empty() {
        return refuse(400, "Netlify API token is required");
    }
    finish(ask.app, "netlify", "Netlify", on_netlify(ask.app, &token, site_name(name)).await)
}
/// What Netlify says about a failure.
async fn complaint(up: &mut Upstream, usual: &str) -> String {
    let all = why(up).await;
    js::to_string([all.g("message"), all.g("error")].into_iter().find(|v| v.t()).unwrap_or(&usual.into()))
}
async fn on_netlify(app: &App, token: &str, name: String) -> Result<(String, String), Halt> {
    let mut api = Api::new(app, "https://api.netlify.com/api/v1", token);
    api.headers.push(("user-agent".into(), "9Router".into()));
    let mut up = api.send(Method::POST, "/sites", &obj! { "name": name.as_str() }).await?;
    if !up.ok() {
        let taken = up.status == 422;
        let hint = if taken { format!(" Site name \"{name}\" is taken — choose a different name.") } else { String::new() };
        let said_why = complaint(&mut up, "Failed to create Netlify site").await;
        return said(if taken { 409 } else { up.status }, format!("{said_why}.{hint}"));
    }
    let site = up.json().await?;
    let first = |v: &Value, keys: [&str; 2]| keys.iter().map(|k| v.g(k)).find(|v| v.t()).map(js::to_string);
    let (Some(id), Some(url)) = (first(&site, ["id", "site_id"]), first(&site, ["ssl_url", "url"])) else {
        return said(502, "Netlify site created but no site URL returned");
    };
    let own = DASHBOARD.g("relays").g("netlify");
    let what = obj! { "files": obj! { "/index.html": own.g("sha1").clone() }, "functions": obj! { "relay": own.g("sha256").clone() } };
    let mut up = api.send(Method::POST, &format!("/sites/{id}/deploys"), &what).await?;
    if !up.ok() {
        return said(up.status, complaint(&mut up, "Failed to create Netlify deploy").await);
    }
    let new = up.json().await?;
    if !new.g("id").t() {
        return said(502, "Netlify deploy created but no deploy ID returned");
    }
    let place = format!("/deploys/{}", js::to_string(new.g("id")));
    let files = [
        ("required", "sha1", "files/index.html", Bytes::from_static(own.g("page").s().as_bytes()), "Failed to upload site file to Netlify"),
        ("required_functions", "sha256", "functions/relay?runtime=js", js::b64_decode(own.g("zip").s()).into(), "Failed to upload relay function to Netlify"),
    ];
    for (missing, sum, to, bytes, usual) in files {
        if new.g(missing).arr().contains(own.g(sum)) {
            let mut up = api.ask(Method::PUT, &format!("{place}/{to}"), Some("application/octet-stream"), Some(bytes)).await?;
            if !up.ok() {
                return said(up.status, complaint(&mut up, usual).await);
            }
        }
    }
    let begun = Instant::now();
    loop {
        let state = why(&mut api.get(&place).await?).await;
        match state.g("state").s() {
            "ready" => return Ok((name, format!("{}/.netlify/functions/relay", url.strip_suffix('/').unwrap_or(&url)))),
            "error" => return broke(js::to_string(js::or(state.g("error_message"), &"Netlify deploy failed".into()))),
            _ if begun.elapsed() > Duration::from_secs(120) => return broke("Netlify deploy timed out"),
            _ => sleep(Duration::from_secs(3)).await,
        }
    }
}
