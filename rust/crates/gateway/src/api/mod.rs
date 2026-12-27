//! Dashboard calls that only read or write the database (`src/app/api`).
//!
//! What is out of the ordinary goes to Node just as it came: a body that is not
//! an object, a number where a name belongs, a database that fails. Node answers
//! it, and says so in the log. So a call either does all of its work here or none.

mod accounts;
mod checks;
mod headroom;
mod keys;
mod lists;
pub mod login;
mod nodes;
pub mod oauth;
mod offers;
mod oidc;
mod pools;
mod prices;
mod quotas;
mod probe;
mod relays;
mod settings;
mod small;
mod tools;
mod translator;
pub mod voices;
mod usage;

use crate::{auth, guard};
use crate::reply::Reply;
use crate::state::{blocking, App};
use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, HeaderMap, Method};
use axum::response::Response;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use vr_core::js::{self, J, Value};
use vr_core::{json_error, obj};

/// Bodies above this size, and those of unknown size, go to Node.
const MAX_BODY: u64 = 8 * 1024 * 1024;

type Handler = fn(&Ask) -> Answer;
/// One that has to wait for others.
type Later = for<'a> fn(&'a Ask<'a>) -> Pin<Box<dyn Future<Output = Answer> + Send + 'a>>;
type Answer = Result<Reply, Stop>;
/// Why a call ends early.
pub enum Stop {
    /// Node has to answer it.
    Node,
    Refused(Reply),
}
impl From<vr_store::Error> for Stop {
    fn from(_: vr_store::Error) -> Self {
        Stop::Node
    }
}

/// One call.
pub struct Ask<'a> {
    app: &'a Arc<App>,
    /// The part of the path that names a record.
    id: String,
    query: Vec<(String, String)>,
    headers: HeaderMap,
    /// An object, or `Null` for a call without a body.
    body: Value,
    /// The same for calls that take anything: what was sent, or what is wrong with it.
    sent: Result<Value, String>,
    /// Public model lists, for the one call that needs them.
    open: Vec<(&'static Value, Vec<String>)>,
    /// What Node has to know about a change (`src/app/api/gateway/changed`).
    news: Mutex<Value>,
}
impl Ask<'_> {
    /// A field of the address, `""` when it is missing.
    fn query(&self, name: &str) -> &str {
        self.query.iter().find(|(k, _)| k == name).map_or("", |(_, v)| v)
    }
    fn tell(&self, news: Value) {
        *self.news.lock().unwrap_or_else(PoisonError::into_inner) = news;
    }
    /// `""` for a header that is missing or no text.
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default()
    }
}

/// Whether the client may make this call at all (`dashboardGuard.js`). Who is
/// refused here goes to Node, which checks again, writes the log line and answers.
fn may_come_in(app: &App, method: &str, path: &str, headers: &HeaderMap) -> bool {
    match path {
        "/api/settings/require-login" | "/api/auth/login" | "/api/auth/logout" | "/api/auth/status" => true,
        "/api/health" | "/api/ready" | "/api/init" | "/api/locale" | "/api/version" => true,
        "/api/shutdown" => guard::is_own_tool(app, headers) || guard::session(app, headers).is_some(),
        p if p.starts_with("/api/auth/oidc/") => true,
        "/api/auth/reset-password" | "/api/cli-tools/cowork-settings" => guard::may_change_machine(app, headers),
        "/api/headroom/start" | "/api/headroom/stop" => guard::may_change_machine(app, headers),
        p if p.starts_with("/api/mcp/") => guard::may_change_machine(app, headers),
        "/api/settings/database" => guard::is_own_tool(app, headers) || guard::session(app, headers).is_some(),
        "/api/settings" if method == "PATCH" && guard::may_change_password(app, headers) => true,
        _ => guard::may_use_dashboard(app, headers),
    }
}

/// What answers a call, and the record its path names. `None`: Node does.
fn route(method: &str, path: &str) -> Option<(Handler, String)> {
    let parts: Vec<&str> = path.strip_prefix("/api/")?.split('/').collect();
    let (handler, id): (Handler, &str) = match (method, parts.as_slice()) {
        ("GET", ["health"]) => (small::health, ""),
        ("OPTIONS", ["health"]) => (small::before_health, ""),
        ("GET", ["tags"]) => (small::tags, ""),
        ("OPTIONS", ["tags"]) => (small::before_tags, ""),
        ("GET", ["ready"]) => (small::ready, ""),
        ("GET", ["init"]) => (small::init, ""),
        ("POST", ["shutdown"]) => (small::shutdown, ""),
        ("POST", ["locale"]) => (small::locale, ""),
        ("GET", ["translator", "load"]) => (small::load, ""),
        ("POST", ["translator", "save"]) => (small::save, ""),

        ("GET", ["settings"]) => (settings::show, ""),
        ("GET", ["settings", "require-login"]) => (settings::require_login, ""),
        ("PATCH", ["settings"]) => (settings::change, ""),
        ("GET", ["settings", "database"]) => (settings::export, ""),
        ("POST", ["settings", "database"]) => (settings::import, ""),

        ("POST", ["auth", "login"]) => (login::login, ""),
        ("POST", ["auth", "logout"]) => (login::logout, ""),
        ("POST", ["auth", "reset-password"]) => (login::reset_password, ""),
        ("GET", ["auth", "status"]) => (login::status, ""),
        ("GET", ["auth", "check"]) => (login::check, ""),

        ("GET", ["keys"]) => (keys::list, ""),
        ("POST", ["keys"]) => (keys::create, ""),
        ("GET", ["keys", id]) => (keys::show, id),
        ("PUT", ["keys", id]) => (keys::update, id),
        ("DELETE", ["keys", id]) => (keys::delete, id),

        ("GET", ["combos"]) => (lists::combos, ""),
        ("POST", ["combos"]) => (lists::create_combo, ""),
        ("GET", ["combos", "presets"]) => (small::show_presets, ""),
        ("POST", ["combos", "presets"]) => (small::add_presets, ""),
        ("GET", ["combos", id]) => (lists::combo, id),
        ("PUT", ["combos", id]) => (lists::change_combo, id),
        ("DELETE", ["combos", id]) => (lists::delete_combo, id),
        ("GET", ["models"]) => (lists::models, ""),
        ("PUT", ["models"]) => (lists::rename, ""),
        ("GET", ["models", "alias"]) => (lists::aliases, ""),
        ("PUT", ["models", "alias"]) => (lists::set_alias, ""),
        ("DELETE", ["models", "alias"]) => (lists::delete_alias, ""),
        ("GET", ["models", "custom"]) => (lists::custom, ""),
        ("POST", ["models", "custom"]) => (lists::add_custom, ""),
        ("DELETE", ["models", "custom"]) => (lists::delete_custom, ""),
        ("GET", ["models", "disabled"]) => (lists::disabled, ""),
        ("POST", ["models", "disabled"]) => (lists::disable, ""),
        ("DELETE", ["models", "disabled"]) => (lists::enable, ""),
        ("GET", ["models", "availability"]) => (lists::locked, ""),
        ("POST", ["models", "availability"]) => (lists::unlock, ""),

        ("GET", ["usage", "chart"]) => (usage::chart, ""),
        ("GET", ["usage", "history"]) => (usage::history, ""),
        ("GET", ["usage", "logs" | "request-logs"]) => (usage::lines, ""),
        ("GET", ["usage", "providers"]) => (usage::providers, ""),
        ("GET", ["usage", "request-details"]) => (usage::requests, ""),
        ("GET", ["usage", "request-details", id]) => (usage::request, id),

        ("GET", ["pricing"]) => (prices::show, ""),
        ("PATCH", ["pricing"]) => (prices::change, ""),
        ("DELETE", ["pricing"]) => (prices::reset, ""),

        ("GET", ["proxy-pools"]) => (pools::list, ""),
        ("POST", ["proxy-pools"]) => (pools::create, ""),
        ("GET", ["proxy-pools", "fitness"]) => (pools::unfit, ""),
        ("POST", ["proxy-pools", "fitness", "clear-all"]) => (pools::forgive_all, ""),
        ("POST", ["proxy-pools", id, "fitness", "clear"]) => (pools::forgive, id),
        ("GET", ["proxy-pools", id]) => (pools::show, id),
        ("PUT", ["proxy-pools", id]) => (pools::update, id),
        ("DELETE", ["proxy-pools", id]) => (pools::delete, id),

        ("GET", ["provider-nodes"]) => (nodes::list, ""),
        ("POST", ["provider-nodes"]) => (nodes::create, ""),
        ("PUT", ["provider-nodes", id]) => (nodes::update, id),
        ("DELETE", ["provider-nodes", id]) => (nodes::delete, id),

        ("GET", ["mcp", id, "sse"]) => (headroom::no_events, id),
        ("POST", ["mcp", id, "message"]) => (headroom::no_message, id),
        (_, ["cli-tools", tool]) => (tools::route(method, tool)?, tool),

        ("GET", ["providers"]) => (accounts::list, ""),
        ("POST", ["providers"]) => (accounts::create, ""),
        ("GET", ["providers", "client"]) => (accounts::with_quota, ""),
        ("POST", ["providers", "bulk"]) => (accounts::create_all, ""),
        ("GET", ["providers", id, "overrides"]) => (small::overrides, id),
        ("PUT", ["providers", id, "overrides"]) => (small::set_overrides, id),
        ("GET", ["providers", id]) => (accounts::show, id),
        ("PUT", ["providers", id]) => (accounts::update, id),
        ("DELETE", ["providers", id]) => (accounts::delete, id),
        _ => return None,
    };
    let id = String::from_utf8(js::percent_decode(id)).ok()?;
    // Other calls that stand where a record would.
    let taken: &[&str] = match parts[0] {
        "provider-nodes" => &["validate"],
        "providers" => &["bulk", "circuit-breakers", "client", "kilo", "suggested-models", "test-batch", "validate"],
        "proxy-pools" => &["cloudflare-deploy", "deno-deploy", "fitness", "import-public", "netlify-deploy", "vercel-deploy"],
        _ => &[],
    };
    // Next takes care of a slash too many.
    (!parts.contains(&"") && !taken.contains(&id.as_str())).then_some((handler, id))
}

/// The same for calls that ask others before they answer.
fn later(method: &str, path: &str) -> Option<(Later, String)> {
    let path = path.strip_prefix("/api/")?;
    if let Some(id) = path.strip_prefix("oauth/") {
        let (provider, action) = id.split_once('/')?;
        let handler: Later = if method == "GET" { |a| Box::pin(oauth::read(a)) } else { |a| Box::pin(oauth::write(a)) };
        return oauth::serves(method, provider, action).then(|| (handler, id.to_owned()));
    }
    let handler: Later = match (method, path) {
        ("GET", "auth/oidc/start") => |a| Box::pin(oidc::start(a)),
        ("GET", "auth/oidc/callback") => |a| Box::pin(oidc::callback(a)),
        ("POST", "auth/oidc/test") => |a| Box::pin(oidc::test(a)),
        ("GET", "version") => |a| Box::pin(small::version(a)),
        ("GET", "headroom/status") => |a| Box::pin(headroom::status(a)),
        ("POST", "headroom/start") => |a| Box::pin(headroom::start(a)),
        ("POST", "headroom/stop") => |a| Box::pin(headroom::stop(a)),
        ("POST", "headroom/restart") => |a| Box::pin(headroom::restart(a)),
        ("GET", "headroom/extras") => |a| Box::pin(headroom::show_extras(a)),
        ("POST", "headroom/extras") => |a| Box::pin(headroom::add_extras(a)),
        ("DELETE", "headroom/extras") => |a| Box::pin(headroom::remove_extras(a)),
        ("GET", "cli-tools/all-statuses") => |a| Box::pin(tools::statuses(a)),
        ("GET", "cli-tools/devin-settings") => |a| Box::pin(tools::devin(a)),
        ("GET", "cli-tools/cowork-mcp-registry") => |a| Box::pin(tools::cowork::registry(a)),
        ("POST", "cli-tools/cowork-mcp-tools") => |a| Box::pin(tools::cowork::server(a)),
        ("POST", "settings/proxy-test") => |a| Box::pin(probe::proxy(a)),
        ("POST", "proxy-pools/import-public") => |a| Box::pin(relays::import(a)),
        ("POST", "proxy-pools/vercel-deploy") => |a| Box::pin(relays::vercel(a)),
        ("POST", "proxy-pools/cloudflare-deploy") => |a| Box::pin(relays::cloudflare(a)),
        ("POST", "proxy-pools/deno-deploy") => |a| Box::pin(relays::deno(a)),
        ("POST", "proxy-pools/netlify-deploy") => |a| Box::pin(relays::netlify(a)),
        ("POST", "providers/validate") => |a| Box::pin(checks::key(a)),
        ("POST", "providers/test-batch") => |a| Box::pin(checks::many(a)),
        ("POST", "provider-nodes/validate") => |a| Box::pin(checks::node(a)),
        ("POST", "translator/translate") => |a| Box::pin(translator::translate(a)),
        ("POST", "translator/send") => |a| Box::pin(translator::send(a)),
        ("GET", "media-providers/tts/voices") => |a| Box::pin(voices::list(a)),
        ("POST", "models/test") => |a| Box::pin(offers::try_model(a)),
        ("GET", "providers/suggested-models") => |a| Box::pin(offers::suggested(a)),
        ("GET", "providers/kilo/free-models") => |a| Box::pin(offers::kilo(a)),
        _ => {
            // One record, and what to do with it.
            let (id, handler): (&str, Later) = match (method, path.split('/').collect::<Vec<_>>().as_slice()) {
                ("GET", ["media-providers", "tts", id, "voices"]) => (id, |a| Box::pin(voices::of_provider(a))),
                ("GET", ["usage", id]) => (id, |a| Box::pin(quotas::of_account(a))),
                ("GET", ["usage", id, "codex-reset-credits"]) => (id, |a| Box::pin(quotas::resets(a))),
                ("POST", ["usage", id, "codex-reset-credits"]) => (id, |a| Box::pin(quotas::reset(a))),
                ("POST", ["usage", id, "claude-reset"]) => (id, |a| Box::pin(quotas::claude_reset(a))),
                ("POST", ["proxy-pools", id, "test"]) => (id, |a| Box::pin(relays::test(a))),
                ("POST", ["providers", id, "test"]) => (id, |a| Box::pin(checks::one(a))),
                ("GET", ["providers", id, "models"]) => (id, |a| Box::pin(offers::of_account(a))),
                ("POST", ["providers", id, "test-models"]) => (id, |a| Box::pin(offers::try_all(a))),
                _ => return None,
            };
            // Others stand where an account would.
            const TAKEN: [&str; 8] = ["chart", "history", "logs", "providers", "request-details", "request-logs", "stats", "stream"];
            if path.starts_with("usage/") && TAKEN.contains(&id) {
                return None;
            }
            let id = String::from_utf8(js::percent_decode(id)).ok().filter(|id| !id.is_empty())?;
            return Some((handler, id));
        }
    };
    Some((handler, String::new()))
}
/// Whether a call takes a body that is missing or broken, too.
fn takes_anything(method: &str, path: &str) -> bool {
    let ends = |all: &[&str]| all.iter().any(|end| path.ends_with(end));
    match path.strip_prefix("/api/").and_then(|p| p.split('/').next()) {
        Some("auth" | "oauth" | "locale" | "shutdown" | "headroom" | "mcp") => true,
        Some("providers") => ends(&["/test", "/test-models", "/overrides"]),
        Some("proxy-pools") => ends(&["/test", "/import-public", "/clear", "/clear-all"]),
        Some("usage") => ends(&["-reset", "/codex-reset-credits"]),
        Some("combos") => path == "/api/combos/presets",
        // Only where it takes something away.
        Some("cli-tools") => method == "DELETE" && path == "/api/cli-tools/hermes-settings",
        _ => false,
    }
}
enum Work {
    Now(Handler),
    Later(Later),
}
impl Work {
    async fn run(&self, ask: &Ask<'_>) -> Answer {
        match self {
            Work::Now(handler) => blocking(|| handler(ask)),
            Work::Later(handler) => handler(ask).await,
        }
    }
}

/// Answers a call; `Err` holds it as it came, for Node.
pub async fn answer(app: &Arc<App>, request: Request) -> Result<Response, Request> {
    if request.uri().path().starts_with(headroom::PAGES) {
        return headroom::page(app, request).await;
    }
    let (method, path) = (request.method().as_str(), request.uri().path());
    let found = later(method, path).map(|(h, id)| (Work::Later(h), id)).or_else(|| route(method, path).map(|(h, id)| (Work::Now(h), id)));
    let Some((work, id)) = found else { return Err(request) };
    if !blocking(|| may_come_in(app, method, path, request.headers())) {
        return Err(request);
    }
    let query = request.uri().query().unwrap_or_default();
    let query = url::form_urlencoded::parse(query.as_bytes()).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    let mut ask = Ask { app, id, query, headers: request.headers().clone(), body: Value::Null, sent: Ok(Value::Null), open: vec![], news: Mutex::default() };
    let reads = matches!(*request.method(), Method::GET | Method::OPTIONS);
    if reads && path == "/api/models" {
        ask.open = app.models.open(&app.http).await;
    }
    let takes_anything = takes_anything(method, path);
    let is_named_in_body = takes_anything || path == "/api/cli-tools/codex-profiles";
    let (request, reply) = if reads || (method == "DELETE" && !is_named_in_body) {
        let reply = work.run(&ask).await;
        (request, reply)
    } else {
        let size = request.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
        // A backup can be a large one.
        let most = if path == "/api/settings/database" { MAX_BODY * 16 } else { MAX_BODY };
        if size.is_none_or(|n| n > most) && !takes_anything {
            return Err(request);
        }
        let (parts, body) = request.into_parts();
        // The client has gone when this fails, or sends without end.
        let Ok(bytes) = axum::body::to_bytes(body, most as usize).await else { return Ok(Response::default()) };
        let sent = js::parse_bytes(&bytes);
        if takes_anything {
            ask.sent = sent.map_err(|_| json_error::message(&String::from_utf8_lossy(&bytes)));
        } else {
            ask.body = sent.unwrap_or_default();
        }
        let reply = if takes_anything || ask.body.is_object() { work.run(&ask).await } else { Err(Stop::Node) };
        (Request::from_parts(parts, Body::from(bytes)), reply)
    };
    let news = ask.news.into_inner().unwrap_or_else(PoisonError::into_inner);
    if news.t() {
        app.node.tell(&news, auth::cli_token(&app.data_dir)).await;
    }
    match reply {
        Ok(reply) | Err(Stop::Refused(reply)) => Ok(reply.into_response(Default::default())),
        Err(Stop::Node) => Err(request),
    }
}

// ── what the calls share ────────────────────────────────────────────────────

fn ok(body: &Value) -> Answer {
    Ok(Reply::plain(200, body))
}
fn made(body: &Value) -> Answer {
    Ok(Reply::plain(201, body))
}
fn done() -> Answer {
    ok(&obj! { "success": true })
}
fn refuse<T>(status: u16, why: impl Into<String>) -> Result<T, Stop> {
    Err(Stop::Refused(Reply::plain(status, &obj! { "error": why.into() })))
}
/// A text; `""` when the field is missing or `null`. Anything else is for Node.
fn text<'a>(body: &'a Value, key: &str) -> Result<&'a str, Stop> {
    match body.g(key) {
        Value::Null => Ok(""),
        Value::String(s) => Ok(s),
        _ => Err(Stop::Node),
    }
}
/// The same for something stored: any falsy value is no text.
fn stored_text<'a>(record: &'a Value, key: &str) -> Result<&'a str, Stop> {
    if record.g(key).t() { text(record, key) } else { Ok("") }
}
/// `typeof v === "string" ? v.trim() : ""`
fn trimmed<'a>(body: &'a Value, key: &str) -> &'a str {
    js::trim(body.g(key).s())
}
/// An object whose fields can be spread; `Null` when the field is missing or
/// falsy.
fn fields<'a>(body: &'a Value, key: &str) -> Result<&'a Value, Stop> {
    match body.g(key) {
        v if !v.t() => Ok(&js::NULL),
        v if v.is_object() => Ok(v),
        _ => Err(Stop::Node),
    }
}
/// A name that becomes a field of an object. Those every JS object has already
/// mean something else there.
fn name(s: &str) -> Result<&str, Stop> {
    const TAKEN: [&str; 12] = [
        "constructor", "hasOwnProperty", "isPrototypeOf", "propertyIsEnumerable", "toLocaleString", "toString", "valueOf",
        "__proto__", "__defineGetter__", "__defineSetter__", "__lookupGetter__", "__lookupSetter__",
    ];
    if TAKEN.contains(&s) { Err(Stop::Node) } else { Ok(s) }
}
/// Whole numbers are stored as they come; others only Node knows how to.
fn whole<'a>(v: &'a Value) -> Result<&'a Value, Stop> {
    if v.is_null() || v.is_i64() { Ok(v) } else { Err(Stop::Node) }
}
