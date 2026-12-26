//! `/api/proxy-pools`: the proxies accounts can go through.

use super::{done, made, ok, refuse, trimmed, Answer, Ask};
use std::collections::{HashMap, HashSet};
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;
use vr_store::{connections, pools};

fn kind_of(body: &Value) -> &str {
    let kind = body.g("type").s();
    if ["http", "vercel", "cloudflare", "deno", "netlify"].contains(&kind) { kind } else { "http" }
}
fn is_true(body: &Value, key: &str) -> bool {
    body.g(key) == &Value::Bool(true)
}
/// The pools an account may go through.
fn pools_of(connection: &Value) -> HashSet<&str> {
    let data = connection.g("providerSpecificData");
    std::iter::once(data.g("proxyPoolId")).chain(data.g("proxyPoolIds").arr()).filter_map(|id| id.nes()).collect()
}

pub fn list(ask: &Ask) -> Answer {
    let active = match ask.query("isActive") {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    };
    let mut all = pools::list(&ask.app.db, active, None)?;
    if ask.query("includeUsage") == "true" {
        let accounts = connections::list(&ask.app.db, None, None)?;
        let mut uses: HashMap<&str, usize> = HashMap::new();
        accounts.iter().flat_map(pools_of).for_each(|id| *uses.entry(id).or_default() += 1);
        for pool in &mut all {
            let n = uses.get(pool.g("id").s()).copied().unwrap_or(0);
            pool.set("boundConnectionCount", n);
        }
    }
    ok(&obj! { "proxyPools": all })
}
pub fn create(ask: &Ask) -> Answer {
    let body = &ask.body;
    let (name, url) = (trimmed(body, "name"), trimmed(body, "proxyUrl"));
    if name.is_empty() {
        return refuse(400, "Name is required");
    }
    if url.is_empty() {
        return refuse(400, "Proxy URL is required");
    }
    let pool = obj! {
        "name": name, "proxyUrl": url, "noProxy": trimmed(body, "noProxy"), "isActive": !body.has("isActive") || is_true(body, "isActive"),
        "strictProxy": is_true(body, "strictProxy"), "type": kind_of(body),
    };
    made(&obj! { "proxyPool": pools::create(&ask.app.db, &pool)? })
}
pub fn show(ask: &Ask) -> Answer {
    match pools::get(&ask.app.db, &ask.id)? {
        Some(pool) => ok(&obj! { "proxyPool": pool }),
        None => refuse(404, "Proxy pool not found"),
    }
}
pub fn update(ask: &Ask) -> Answer {
    let body = &ask.body;
    if pools::get(&ask.app.db, &ask.id)?.is_none() {
        return refuse(404, "Proxy pool not found");
    }
    let mut change = js::empty();
    for (key, missing) in [("name", "Name is required"), ("proxyUrl", "Proxy URL is required")] {
        if body.has(key) {
            if trimmed(body, key).is_empty() {
                return refuse(400, missing);
            }
            change.set(key, trimmed(body, key));
        }
    }
    if body.has("noProxy") {
        change.set("noProxy", trimmed(body, "noProxy"));
    }
    for key in ["isActive", "strictProxy"] {
        if body.has(key) {
            change.set(key, is_true(body, key));
        }
    }
    if body.has("type") {
        change.set("type", kind_of(body));
    }
    ok(&obj! { "proxyPool": pools::update(&ask.app.db, &ask.id, &change)?.unwrap_or_default() })
}
pub fn delete(ask: &Ask) -> Answer {
    if pools::get(&ask.app.db, &ask.id)?.is_none() {
        return refuse(404, "Proxy pool not found");
    }
    let bound = connections::list(&ask.app.db, None, None)?.iter().filter(|c| pools_of(c).contains(ask.id.as_str())).count();
    if bound > 0 {
        return Ok(crate::reply::Reply::plain(409, &obj! { "error": "Proxy pool is currently in use", "boundConnectionCount": bound }));
    }
    pools::delete(&ask.app.db, &ask.id)?;
    done()
}
