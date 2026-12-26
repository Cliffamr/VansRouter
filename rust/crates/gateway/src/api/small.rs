//! Calls that need little more than a table or a file.

use super::{ok, refuse, Answer, Ask, Stop};
use crate::executor::VERSION;
use crate::http::{Call, Route};
use crate::kinds::wire;
use crate::reply::Reply;
use crate::log;
use std::path::PathBuf;
use std::time::Duration;
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::tables::{self, DASHBOARD};
use vr_core::obj;
use vr_store::{combos, connections, settings};

// ── the server itself ───────────────────────────────────────────────────────

fn for_anybody(mut reply: Reply) -> Answer {
    for (k, v) in [("access-control-allow-origin", "*"), ("access-control-allow-methods", "GET, OPTIONS"), ("access-control-allow-headers", "*")] {
        crate::http::set(&mut reply.headers, k, v);
    }
    Ok(reply)
}
pub fn health(_: &Ask) -> Answer {
    for_anybody(Reply::plain(200, &obj! { "ok": true }))
}
pub fn before_health(_: &Ask) -> Answer {
    for_anybody(Reply::empty(204))
}
pub fn tags(_: &Ask) -> Answer {
    for_anybody(Reply::plain(200, DASHBOARD.g("ollamaModels")))
}
pub fn before_tags(_: &Ask) -> Answer {
    for_anybody(Reply::empty(200))
}
pub fn ready(ask: &Ask) -> Answer {
    let is_there = settings::get(&ask.app.db);
    let mut reply = match &is_there {
        Ok(_) => Reply::plain(200, &obj! { "ok": true, "database": "ready" }),
        Err(e) => {
            log::err(&format!("[ready] database check failed: {e}"));
            Reply::plain(503, &obj! { "ok": false, "database": "unavailable" })
        }
    };
    reply.headers.push(("cache-control".into(), "no-store".into()));
    Ok(reply)
}
pub fn init(_: &Ask) -> Answer {
    Ok(Reply::full(200, vec![("content-type".into(), "text/plain;charset=UTF-8".into())], "Initialized"))
}
/// Only a server for development can be switched off this way, and only Node
/// runs as one.
pub fn shutdown(_: &Ask) -> Answer {
    if js::env("NODE_ENV").is_some_and(|v| v != "production") {
        return Err(Stop::Node);
    }
    Ok(Reply::plain(403, &obj! { "success": false, "message": "Not allowed in production" }))
}

/// The newest version on npm: found when, and when it was last looked for in vain.
#[derive(Default)]
struct Newest {
    version: Option<String>,
    found: i64,
    failed: i64,
}
static NEWEST: tokio::sync::Mutex<Option<Newest>> = tokio::sync::Mutex::const_new(None);
async fn newest(ask: &Ask<'_>) -> Option<String> {
    let mut known = NEWEST.lock().await;
    let known = known.get_or_insert_default();
    let now = js::now_ms();
    if known.version.is_some() && now - known.found < 300_000 || now - known.failed < 30_000 {
        return known.version.clone();
    }
    let look = async {
        let direct = Route::default();
        let mut up = wire::send(ask.app, Call::get("https://registry.npmjs.org/vansrouter/latest", vec![], &direct)).await.ok()?;
        up.json().await.ok()?.g("version").nes().map(str::to_owned)
    };
    match tokio::time::timeout(Duration::from_secs(4), look).await.ok().flatten() {
        Some(version) => *known = Newest { version: Some(version), found: js::now_ms(), failed: 0 },
        None => {
            known.failed = js::now_ms();
            return None;
        }
    }
    known.version.clone()
}
/// `compareVersions(a, b) > 0`
fn is_newer(a: &str, b: &str) -> bool {
    let part = |s: &str, i: usize| s.split('.').nth(i).map_or(f64::NAN, js::str_to_number);
    for i in 0..3 {
        let (x, y) = (part(a, i), part(b, i));
        if x > y || x < y {
            return x > y;
        }
    }
    false
}
pub async fn version(ask: &Ask<'_>) -> Answer {
    let is_off = ["VANSROUTER_SKIP_UPDATE_CHECK", "VANROUTER_SKIP_UPDATE_CHECK"].iter().any(|k| js::env(k).as_deref() == Some("1"));
    let latest = if is_off { None } else { newest(ask).await };
    let build = js::env("RELEASE_BUILD_ID").filter(|b| !b.is_empty());
    ok(&obj! {
        "currentVersion": VERSION, "latestVersion": latest.as_deref().map_or(Value::Null, Value::from),
        "hasUpdate": latest.as_deref().is_some_and(|v| is_newer(v, VERSION)), "buildId": build.map_or(Value::Null, Value::from),
    })
}

pub fn locale(ask: &Ask) -> Answer {
    let Ok(sent) = &ask.sent else { return refuse(500, "Failed to set locale") };
    if sent.is_null() {
        return refuse(500, "Failed to set locale");
    }
    let locale = sent.g("locale");
    if !DASHBOARD.g("locales").arr().contains(locale) {
        return refuse(400, "Invalid locale");
    }
    let mut reply = Reply::plain(200, &obj! { "success": true, "locale": locale.clone() });
    const YEAR: i64 = 365 * 86_400;
    let until = super::login::date(js::now_s() + YEAR);
    reply.headers.push(("set-cookie".into(), format!("locale={}; Path=/; Expires={until}; Max-Age={YEAR}", js::encode_uri_component(locale.s()))));
    Ok(reply)
}

// ── ready-made combos ───────────────────────────────────────────────────────

/// The combos of a source: name, models and whether there is one already.
fn presets(ask: &Ask, source: &Value) -> Result<Vec<Value>, Stop> {
    let known = DASHBOARD.g("presets");
    if !source.is_string() || !known.has(source.s()) {
        return refuse(400, "source must be 'cursor' or 'claude'");
    }
    // Node asks Cursor which models the account has.
    if source == "cursor" && !connections::list(&ask.app.db, Some("cursor"), Some(true))?.is_empty() {
        return Err(Stop::Node);
    }
    let there = combos::list(&ask.app.db)?;
    let is_there = |name: &Value| there.iter().any(|c| c.g("name") == name);
    Ok(known.g(source.s()).arr().iter().map(|item| js::spread(item, &obj! { "exists": is_there(item.g("name")) })).collect())
}
pub fn show_presets(ask: &Ask) -> Answer {
    let source = ask.query("source").into();
    let items = presets(ask, &source)?;
    let there = items.iter().filter(|i| i.g("exists").t()).count();
    let new = items.len() - there;
    ok(&obj! { "source": source, "items": items, "toCreate": new, "toSkip": there })
}
pub fn add_presets(ask: &Ask) -> Answer {
    let source = ask.sent.as_ref().map_or(&NULL, |b| b.g("source"));
    let (old, new): (Vec<Value>, Vec<Value>) = presets(ask, source)?.into_iter().partition(|i| i.g("exists").t());
    let mut created = vec![];
    for item in &new {
        created.push(combos::create(&ask.app.db, &obj! { "name": item.g("name").clone(), "models": item.g("models").clone() })?);
    }
    if !created.is_empty() {
        ask.app.models.forget();
        ask.tell(obj! { "models": true });
    }
    let skipped: Vec<Value> = old.iter().map(|i| i.g("name").clone()).collect();
    let (made, left) = (created.len(), skipped.len());
    ok(&obj! { "source": source.clone(), "created": created, "skipped": skipped, "createdCount": made, "skippedCount": left })
}

// ── headers of the user's own for a provider ────────────────────────────────

const BLOCKED: [&str; 7] = ["host", "content-length", "content-type", "connection", "transfer-encoding", "authorization", "cookie"];
/// `normalizeOverride(body)`: the headers that are left, or none.
fn own_headers(given: &Value) -> Result<Option<Value>, Stop> {
    if given.is_null() {
        return Ok(None);
    }
    let Some(all) = given.as_object() else { return refuse(400, "headers must be an object") };
    let all: Vec<_> = all.iter().filter(|(_, v)| !v.is_null() && *v != "").collect();
    if all.len() > 20 {
        return refuse(400, "Too many headers (max 20)");
    }
    let mut out = js::empty();
    for (name, value) in all {
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return refuse(400, format!("Invalid header name: {name}"));
        }
        if !value.is_string() || value.s().contains(['\r', '\n']) {
            return refuse(400, format!("Invalid value for header {name}"));
        }
        if js::len(value.s()) > 8192 {
            return refuse(400, format!("Header {name} value too long (max 8192)"));
        }
        if BLOCKED.contains(&name.to_lowercase().as_str()) {
            return refuse(400, format!("Header {name} cannot be overridden"));
        }
        out.set(name, value.clone());
    }
    Ok(Some(out).filter(|o| o.as_object().is_some_and(|o| !o.is_empty())))
}
pub fn overrides(ask: &Ask) -> Answer {
    let id = super::name(tables::resolve_provider_id(&ask.id))?;
    if tables::node_only(id) {
        return Err(Stop::Node);
    }
    let all = settings::get(&ask.app.db)?;
    let headers = |v: &Value| js::or(v.g("headers"), &js::empty()).clone();
    ok(&obj! { "headers": headers(all.g("providerOverrides").g(id)), "builtinHeaders": headers(tables::provider(id)) })
}
pub fn set_overrides(ask: &Ask) -> Answer {
    let id = super::name(tables::resolve_provider_id(&ask.id))?;
    let headers = match &ask.sent {
        Ok(sent) if sent.is_null() => return Err(Stop::Node),
        Ok(sent) => own_headers(sent.g("headers"))?,
        Err(_) => None,
    };
    let mut all = js::or(settings::get(&ask.app.db)?.g("providerOverrides"), &js::empty()).clone();
    all.set_opt(id, headers.clone().map(|h| obj! { "headers": h }));
    settings::update(&ask.app.db, &obj! { "providerOverrides": all })?;
    ask.tell(obj! { "settings": ["providerOverrides"] });
    ok(&obj! { "headers": headers.unwrap_or_else(js::empty) })
}

// ── the files of the translator page ────────────────────────────────────────

const FILES: [&str; 8] =
    ["1_req_client.json", "2_req_source.json", "3_req_openai.json", "4_req_target.json", "5_res_provider.txt", "6_res_openai.txt", "7_res_client.txt", "7_res_client.json"];
fn bad(status: u16, why: &str) -> Answer {
    Ok(Reply::plain(status, &obj! { "success": false, "error": why }))
}
fn folder(ask: &Ask) -> PathBuf {
    ask.app.data_dir.join("logs").join("translator")
}
pub fn load(ask: &Ask) -> Answer {
    let file = ask.query("file");
    if file.is_empty() {
        return bad(400, "File parameter required");
    }
    if !FILES.contains(&file) {
        return bad(400, "Invalid file name");
    }
    match std::fs::read(folder(ask).join(file)) {
        Ok(all) => ok(&obj! { "success": true, "content": String::from_utf8_lossy(&all).into_owned() }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bad(404, "File not found"),
        Err(_) => Err(Stop::Node),
    }
}
pub fn save(ask: &Ask) -> Answer {
    let (file, content) = (ask.body.g("file"), ask.body.opt("content"));
    let (true, Some(content)) = (file.t(), content) else { return bad(400, "File and content required") };
    if !file.is_string() || !FILES.contains(&file.s()) {
        return bad(400, "Invalid file name");
    }
    if !content.is_string() {
        return Err(Stop::Node);
    }
    let folder = folder(ask);
    let write = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(folder.join(file.s()), js::to_utf8(content.s()).as_bytes()));
    if write.is_ok() { super::done() } else { Err(Stop::Node) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn newer_versions() {
        for (a, b, newer) in [("1.0.0", "0.92.9", true), ("0.92.10", "0.92.9", true), ("0.92.9", "0.92.9", false), ("0.92.8", "0.92.9", false), ("0.93", "0.92.9", true), ("x", "0.92.9", false), ("0.92.9-1", "0.92.8", false)] {
            assert_eq!(super::is_newer(a, b), newer, "{a} {b}");
        }
    }
}
