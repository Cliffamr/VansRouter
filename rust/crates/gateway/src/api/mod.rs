//! Dashboard calls that only read or write the database (`src/app/api`).
//!
//! What is out of the ordinary goes to Node just as it came: a body that is not
//! an object, a number where a name belongs, a database that fails. Node answers
//! it, and says so in the log. So a call either does all of its work here or none.

mod accounts;
mod keys;
mod lists;
mod nodes;
mod pools;
mod prices;
mod settings;
mod usage;

use crate::guard;
use crate::reply::Reply;
use crate::state::{blocking, App};
use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, Method};
use axum::response::Response;
use std::sync::Arc;
use vr_core::js::{self, J, Value};
use vr_core::obj;

/// Bodies above this size, and those of unknown size, go to Node.
const MAX_BODY: u64 = 8 * 1024 * 1024;

type Handler = fn(&Ask) -> Answer;
type Answer = Result<Reply, Stop>;
/// Why a call ends early.
enum Stop {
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
struct Ask<'a> {
    app: &'a App,
    /// The part of the path that names a record.
    id: String,
    query: Vec<(String, String)>,
    /// An object, or `Null` for a call without a body.
    body: Value,
    /// Public model lists, for the one call that needs them.
    open: Vec<(&'static Value, Vec<String>)>,
}
impl Ask<'_> {
    /// A field of the address, `""` when it is missing.
    fn query(&self, name: &str) -> &str {
        self.query.iter().find(|(k, _)| k == name).map_or("", |(_, v)| v)
    }
}

/// The one call that needs no login: whether there is one.
const PUBLIC: &str = "/api/settings/require-login";

/// What answers a call, and the record its path names. `None`: Node does.
fn route(method: &str, path: &str) -> Option<(Handler, String)> {
    let parts: Vec<&str> = path.strip_prefix("/api/")?.split('/').collect();
    let (handler, id): (Handler, &str) = match (method, parts.as_slice()) {
        ("GET", ["settings"]) => (settings::show, ""),
        ("GET", ["settings", "require-login"]) => (settings::require_login, ""),

        ("GET", ["keys"]) => (keys::list, ""),
        ("POST", ["keys"]) => (keys::create, ""),
        ("GET", ["keys", id]) => (keys::show, id),
        ("PUT", ["keys", id]) => (keys::update, id),
        ("DELETE", ["keys", id]) => (keys::delete, id),

        ("GET", ["combos"]) => (lists::combos, ""),
        ("GET", ["combos", id]) => (lists::combo, id),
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
        ("GET", ["proxy-pools", id]) => (pools::show, id),
        ("PUT", ["proxy-pools", id]) => (pools::update, id),
        ("DELETE", ["proxy-pools", id]) => (pools::delete, id),

        ("GET", ["provider-nodes"]) => (nodes::list, ""),
        ("POST", ["provider-nodes"]) => (nodes::create, ""),
        ("PUT", ["provider-nodes", id]) => (nodes::update, id),
        ("DELETE", ["provider-nodes", id]) => (nodes::delete, id),

        ("GET", ["providers"]) => (accounts::list, ""),
        ("POST", ["providers"]) => (accounts::create, ""),
        ("GET", ["providers", "client"]) => (accounts::with_quota, ""),
        ("POST", ["providers", "bulk"]) => (accounts::create_all, ""),
        ("GET", ["providers", id]) => (accounts::show, id),
        ("PUT", ["providers", id]) => (accounts::update, id),
        ("DELETE", ["providers", id]) => (accounts::delete, id),
        _ => return None,
    };
    let id = String::from_utf8(js::percent_decode(id)).ok()?;
    // Other calls that stand where a record would.
    let taken: &[&str] = match parts[0] {
        "combos" => &["presets"],
        "provider-nodes" => &["validate"],
        "providers" => &["bulk", "circuit-breakers", "client", "kilo", "suggested-models", "test-batch", "validate"],
        "proxy-pools" => &["cloudflare-deploy", "deno-deploy", "fitness", "import-public", "netlify-deploy", "vercel-deploy"],
        _ => &[],
    };
    // Next takes care of a slash too many.
    (!parts.contains(&"") && !taken.contains(&id.as_str())).then_some((handler, id))
}

/// Answers a call; `Err` holds it as it came, for Node.
pub async fn answer(app: &Arc<App>, request: Request) -> Result<Response, Request> {
    let path = request.uri().path();
    let Some((handler, id)) = route(request.method().as_str(), path) else { return Err(request) };
    if path != PUBLIC && !blocking(|| guard::may_use_dashboard(app, request.headers())) {
        return Err(request);
    }
    let query = request.uri().query().unwrap_or_default();
    let query = url::form_urlencoded::parse(query.as_bytes()).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    let mut ask = Ask { app, id, query, body: Value::Null, open: vec![] };
    let reads = request.method() == Method::GET;
    if reads && path == "/api/models" {
        ask.open = app.models.open(&app.http).await;
    }
    let (request, reply) = if reads || request.method() == Method::DELETE {
        let reply = blocking(|| handler(&ask));
        (request, reply)
    } else {
        let size = request.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
        if size.is_none_or(|n| n > MAX_BODY) {
            return Err(request);
        }
        let (parts, body) = request.into_parts();
        // The client has gone when this fails.
        let Ok(bytes) = axum::body::to_bytes(body, MAX_BODY as usize).await else { return Ok(Response::default()) };
        let reply = match js::parse_bytes(&bytes) {
            Ok(body) if body.is_object() => {
                ask.body = body;
                blocking(|| handler(&ask))
            }
            _ => Err(Stop::Node),
        };
        (Request::from_parts(parts, Body::from(bytes)), reply)
    };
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
