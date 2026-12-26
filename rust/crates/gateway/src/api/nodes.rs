//! `/api/provider-nodes`: servers of the user's own that speak a known format.

use super::{done, made, ok, refuse, text, Answer, Ask, Stop};
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;
use vr_store::{connections, nodes};

const OPENAI: &str = "openai-compatible";
const ANTHROPIC: &str = "anthropic-compatible";
const EMBEDDING: &str = "custom-embedding";

/// The address without what the user may have copied too much of.
fn base_url(kind: &str, given: &str) -> String {
    let given = js::trim(given);
    if kind == OPENAI {
        return given.to_owned();
    }
    let base = given.strip_suffix('/').unwrap_or(given);
    if kind == EMBEDDING {
        return base.strip_suffix("/embeddings").unwrap_or(base).to_owned();
    }
    let base = base.strip_suffix("/messages").unwrap_or(base);
    if base.ends_with("/v1") { base.to_owned() } else { format!("{base}/v1") }
}
/// `chat` or `responses`; `None` is refused.
fn api_type(body: &Value) -> Option<&str> {
    Some(body.g("apiType").s()).filter(|t| ["chat", "responses"].contains(t))
}
const NO_API_TYPE: &str = "Invalid OpenAI compatible API type";

pub fn list(ask: &Ask) -> Answer {
    ok(&obj! { "nodes": nodes::list(&ask.app.db, None)? })
}
pub fn create(ask: &Ask) -> Answer {
    let body = &ask.body;
    let name = js::trim(text(body, "name")?);
    if name.is_empty() {
        return refuse(400, "Name is required");
    }
    let prefix = js::trim(text(body, "prefix")?);
    if prefix.is_empty() {
        return refuse(400, "Prefix is required");
    }
    let kind = match body.g("type") {
        t if !t.t() => OPENAI,
        t => t.s(),
    };
    let (id, usual) = match kind {
        OPENAI => match api_type(body) {
            Some(t) => (format!("{OPENAI}-{t}-{}", js::uuid()), "https://api.openai.com/v1"),
            None => return refuse(400, NO_API_TYPE),
        },
        EMBEDDING => (format!("{EMBEDDING}-{}", js::uuid()), "https://api.openai.com/v1"),
        ANTHROPIC => (format!("{ANTHROPIC}-{}", js::uuid()), "https://api.anthropic.com/v1"),
        _ => return refuse(400, "Invalid provider node type"),
    };
    let given = match body.g("baseUrl") {
        v if !v.t() => usual,
        Value::String(url) => url,
        _ => return Err(Stop::Node),
    };
    let mut node = obj! { "id": id, "type": kind, "prefix": prefix };
    if kind == OPENAI {
        node.set("apiType", body.g("apiType").clone());
    }
    node.set("baseUrl", base_url(kind, given));
    node.set("name", name);
    made(&obj! { "node": nodes::create(&ask.app.db, &node)? })
}
pub fn update(ask: &Ask) -> Answer {
    let (db, body) = (&ask.app.db, &ask.body);
    let Some(node) = nodes::get(db, &ask.id)? else { return refuse(404, "Provider node not found") };
    let kind = node.g("type").s();
    let name = js::trim(text(body, "name")?);
    if name.is_empty() {
        return refuse(400, "Name is required");
    }
    let prefix = js::trim(text(body, "prefix")?);
    if prefix.is_empty() {
        return refuse(400, "Prefix is required");
    }
    let api_type = if kind == OPENAI { api_type(body) } else { None };
    if kind == OPENAI && api_type.is_none() {
        return refuse(400, NO_API_TYPE);
    }
    if js::trim(text(body, "baseUrl")?).is_empty() {
        return refuse(400, "Base URL is required");
    }
    // Other kinds are kept as they were given.
    let url = base_url(if [ANTHROPIC, EMBEDDING].contains(&kind) { kind } else { OPENAI }, text(body, "baseUrl")?);
    let mut change = obj! { "name": name, "prefix": prefix, "baseUrl": url.as_str() };
    change.set_opt("apiType", api_type.map(Value::from));
    let accounts = connections::list(db, Some(&ask.id), None)?;
    let updated = nodes::update(db, &ask.id, &change)?.ok_or(Stop::Node)?;
    // Accounts carry a copy.
    for c in accounts {
        let mut data = js::spread(c.g("providerSpecificData"), &obj! { "prefix": prefix });
        data.set_opt("apiType", api_type.map(Value::from));
        data.set("baseUrl", url.as_str());
        data.set("nodeName", updated.g("name").clone());
        connections::update(db, c.g("id").s(), &obj! { "providerSpecificData": data })?;
    }
    ok(&obj! { "node": updated })
}
/// The accounts go with their server.
pub fn delete(ask: &Ask) -> Answer {
    let db = &ask.app.db;
    if nodes::get(db, &ask.id)?.is_none() {
        return refuse(404, "Provider node not found");
    }
    connections::delete_by_provider(db, &ask.id)?;
    nodes::delete(db, &ask.id)?;
    done()
}
