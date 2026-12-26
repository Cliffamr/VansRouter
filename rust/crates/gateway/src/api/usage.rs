//! `/api/usage`: what was used, by whom. What is running right now is added in
//! `dashboard.rs`.

use super::{ok, refuse, Answer, Ask, Stop};
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;
use vr_core::tables;
use vr_store::{details, nodes, usage};

pub fn chart(ask: &Ask) -> Answer {
    let period = Some(ask.query("period")).filter(|p| !p.is_empty()).unwrap_or("7d");
    if !["today", "24h", "7d", "30d", "60d", "all"].contains(&period) {
        return refuse(400, "Invalid period");
    }
    ok(&usage::chart(&ask.app.db, period)?.into())
}
/// The fields of the address that narrow a list down.
fn filter(ask: &Ask, names: &[&str]) -> Value {
    let mut out = js::empty();
    names.iter().filter(|n| !ask.query(n).is_empty()).for_each(|n| out.set(n, ask.query(n)));
    out
}
pub fn history(ask: &Ask) -> Answer {
    ok(&usage::history(&ask.app.db, &filter(ask, &["provider", "model", "startDate", "endDate"]))?.into())
}
pub fn lines(ask: &Ask) -> Answer {
    ok(&usage::log_lines(&ask.app.db, 200)?.into())
}
pub fn providers(ask: &Ask) -> Answer {
    let nodes = nodes::list(&ask.app.db, None)?;
    let name_of = |id: &Value| {
        let node = nodes.iter().rev().find(|n| n.g("id") == id).map(|n| n.g("name")).filter(|n| n.t());
        let known = || Some(tables::ui_provider(id.s()).g("display").g("name")).filter(|n| n.t());
        node.or_else(known).unwrap_or(id).clone()
    };
    let all: Vec<Value> = details::providers(&ask.app.db)?.iter().map(|id| obj! { "id": id.clone(), "name": name_of(id) }).collect();
    ok(&obj! { "providers": all })
}
pub fn requests(ask: &Ask) -> Answer {
    let number = |name: &str, missing: f64| js::parse_int(ask.query(name)).unwrap_or(missing);
    let (page, size) = (number("page", 1.0), number("pageSize", 20.0));
    if page < 1.0 {
        return refuse(400, "Page must be >= 1");
    }
    if page > 1e9 {
        return Err(Stop::Node);
    }
    if !(1.0..=100.0).contains(&size) {
        return refuse(400, "PageSize must be between 1 and 100");
    }
    let mut filter = filter(ask, &["provider", "model", "connectionId", "status", "startDate", "endDate"]);
    filter.set("page", js::n(page));
    filter.set("pageSize", js::n(size));
    let mut found = details::list(&ask.app.db, &filter)?;
    if !found.g("details").arr().iter().all(Value::is_object) {
        return Err(Stop::Node);
    }
    // What was said is shown for one request at a time.
    for detail in js::items_mut(&mut found, "details") {
        for part in ["request", "providerRequest", "providerResponse", "response"] {
            if detail.has(part) {
                detail.set(part, obj! { "redacted": true });
            }
        }
    }
    ok(&found)
}
pub fn request(ask: &Ask) -> Answer {
    match details::get(&ask.app.db, &ask.id)?.filter(|d| d.t()) {
        Some(detail) => ok(&obj! { "detail": detail }),
        None => refuse(404, "Not found"),
    }
}
