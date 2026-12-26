//! `/api/models` and `/api/combos`: which models there are, what they are called
//! and which are switched off.

use super::{done, name, ok, refuse, text, Answer, Ask, Stop};
use std::collections::HashSet;
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;
use vr_core::tables;
use vr_engine::fallback::MODEL_LOCK_PREFIX;
use vr_store::{combos, connections, models};

pub fn combos(ask: &Ask) -> Answer {
    ok(&obj! { "combos": combos::list(&ask.app.db)? })
}
pub fn combo(ask: &Ask) -> Answer {
    match combos::get(&ask.app.db, &ask.id)? {
        Some(combo) => ok(&combo),
        None => refuse(404, "Combo not found"),
    }
}
/// `VALID_NAME_REGEX`
fn combo_name(body: &Value) -> Result<&str, Stop> {
    let name = text(body, "name")?;
    if name.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c)) { Ok(name) } else { refuse(400, "Name can only contain letters, numbers, -, _ and .") }
}
/// `validateContextLength(value)`
fn context_length(v: &Value) -> Result<Value, Stop> {
    const MOST: f64 = 2_000_000.0;
    let n = match v {
        Value::Null => return Ok(Value::Null),
        Value::String(s) if s.is_empty() => return Ok(Value::Null),
        Value::Array(_) | Value::Object(_) => return Err(Stop::Node),
        v => js::to_number(v),
    };
    if !n.is_finite() || n.fract() != 0.0 || n <= 0.0 {
        return refuse(400, "context_length must be a positive integer");
    }
    if n > MOST { refuse(400, "context_length must not exceed 2000000") } else { Ok(js::n(n)) }
}
/// Rotations of these combos start anew, here and in Node.
fn combos_changed(ask: &Ask, names: &[&Value]) {
    let names: Vec<Value> = names.iter().filter(|n| n.t()).map(|n| (*n).clone()).collect();
    names.iter().for_each(|n| ask.app.rotations.reset(Some(n.s())));
    ask.app.models.forget();
    ask.tell(obj! { "combos": names, "models": true });
}
fn is_taken(ask: &Ask, name: &str) -> Result<bool, Stop> {
    Ok(combos::by_name(&ask.app.db, name)?.is_some_and(|c| c.g("id").s() != ask.id))
}
pub fn create_combo(ask: &Ask) -> Answer {
    let body = &ask.body;
    if !body.g("name").t() {
        return refuse(400, "Name is required");
    }
    let name = combo_name(body)?;
    let mut new = obj! { "name": name, "kind": text(body, "kind")?, "models": body.g("models").clone() };
    new.set("context_length", if body.g("context_length").is_null() { Value::Null } else { context_length(body.g("context_length"))? });
    if is_taken(ask, name)? {
        return refuse(400, "Combo name already exists");
    }
    let made = combos::create(&ask.app.db, &new)?;
    combos_changed(ask, &[]);
    super::made(&made)
}
pub fn change_combo(ask: &Ask) -> Answer {
    let mut body = ask.body.clone();
    if body.g("name").t() && is_taken(ask, combo_name(&ask.body)?)? {
        return refuse(400, "Combo name already exists");
    }
    if body.has("context_length") {
        body.set("context_length", context_length(ask.body.g("context_length"))?);
    }
    // Columns for texts, which only Node fills with something else.
    for key in ["name", "kind"] {
        text(&body, key)?;
    }
    let before = combos::get(&ask.app.db, &ask.id)?.unwrap_or_default();
    let Some(combo) = combos::update(&ask.app.db, &ask.id, &body)? else { return refuse(404, "Combo not found") };
    combos_changed(ask, &[before.g("name"), combo.g("name")]);
    ok(&combo)
}
pub fn delete_combo(ask: &Ask) -> Answer {
    let before = combos::get(&ask.app.db, &ask.id)?.unwrap_or_default();
    if !combos::delete(&ask.app.db, &ask.id)? {
        return refuse(404, "Combo not found");
    }
    combos_changed(ask, &[before.g("name")]);
    done()
}

// ── all models ──────────────────────────────────────────────────────────────

pub fn models(ask: &Ask) -> Answer {
    let (aliases, disabled) = (models::aliases(&ask.app.db)?, models::disabled(&ask.app.db)?);
    let mut out: Vec<Value> = vec![];
    let mut known = HashSet::new();
    for (provider, list) in tables::PROVIDER_MODELS.as_object().into_iter().flatten() {
        let alias = tables::provider_alias(provider);
        let off = js::or(disabled.g(alias), disabled.g(provider)).arr();
        for m in list.arr().iter().filter(|m| !off.contains(m.g("id"))) {
            let id = m.g("id").s();
            let full = format!("{provider}/{id}");
            let can = tables::capabilities(provider, id);
            let mut caps = js::empty();
            ["vision", "search", "reasoning", "contextWindow", "maxOutput"].iter().for_each(|k| caps.set_opt(k, can.opt(k).cloned()));
            out.push(obj! {
                "provider": provider.as_str(), "model": id, "name": js::U(m.opt("name")), "fullModel": full.as_str(), "routedModel": format!("{alias}/{id}"),
                "alias": js::or(aliases.g(&full), m.g("id")).clone(), "caps": caps,
            });
            known.insert(full);
        }
    }
    // Some providers without accounts tell their models to anyone.
    for (provider, list) in &ask.open {
        let provider = provider.g("id").s();
        let alias = tables::provider_alias(provider);
        for id in list {
            let full = format!("{provider}/{id}");
            if !known.contains(&full) {
                out.push(obj! {
                    "provider": alias, "model": id.as_str(), "name": id.as_str(), "fullModel": full, "routedModel": format!("{alias}/{id}"),
                    "alias": id.as_str(), "caps": js::empty(),
                });
            }
        }
    }
    ok(&obj! { "models": out })
}
/// `PUT /api/models`: another name for a model, unless it is taken.
pub fn rename(ask: &Ask) -> Answer {
    let (model, alias) = (ask.body.g("model"), ask.body.g("alias"));
    if !model.t() || !alias.t() {
        return refuse(400, "Model and alias required");
    }
    let key = name(text(&ask.body, "model")?)?;
    text(&ask.body, "alias")?;
    let aliases = models::aliases(&ask.app.db)?;
    if aliases.as_object().into_iter().flatten().any(|(k, v)| v == alias && k != key) {
        return refuse(400, "Alias already in use");
    }
    models::set_alias(&ask.app.db, key, alias)?;
    ok(&obj! { "success": true, "model": model.clone(), "alias": alias.clone() })
}

// ── aliases ─────────────────────────────────────────────────────────────────

pub fn aliases(ask: &Ask) -> Answer {
    ok(&obj! { "aliases": models::aliases(&ask.app.db)? })
}
pub fn set_alias(ask: &Ask) -> Answer {
    let (model, alias) = (ask.body.g("model"), ask.body.g("alias"));
    if !model.t() || !alias.t() {
        return refuse(400, "Model and alias required");
    }
    models::set_alias(&ask.app.db, name(text(&ask.body, "alias")?)?, model)?;
    ok(&obj! { "success": true, "model": model.clone(), "alias": alias.clone() })
}
pub fn delete_alias(ask: &Ask) -> Answer {
    if ask.query("alias").is_empty() {
        return refuse(400, "Alias required");
    }
    models::delete_alias(&ask.app.db, ask.query("alias"))?;
    done()
}

// ── the user's own models ───────────────────────────────────────────────────

pub fn custom(ask: &Ask) -> Answer {
    ok(&obj! { "models": models::custom(&ask.app.db)? })
}
/// One model, or many as `{ models: [...] }`.
pub fn add_custom(ask: &Ask) -> Answer {
    let body = &ask.body;
    if let Value::Array(many) = body.g("models") {
        let plain = |m: &Value| m.is_object() && ["providerAlias", "id", "type", "name"].iter().all(|k| text(m, k).is_ok());
        if !many.iter().all(plain) {
            return Err(Stop::Node);
        }
        return ok(&obj! { "success": true, "count": models::add_custom_bulk(&ask.app.db, many)? });
    }
    if !body.g("providerAlias").t() || !body.g("id").t() {
        return refuse(400, "providerAlias and id required");
    }
    let kind = Some(text(body, "type")?).filter(|t| !t.is_empty()).unwrap_or("llm");
    let mut model = obj! { "providerAlias": text(body, "providerAlias")?, "id": text(body, "id")?, "type": kind };
    model.set_opt("name", Some(text(body, "name")?).filter(|n| !n.is_empty()).map(Value::from));
    let mut caps = js::empty();
    ["vision", "reasoning"].iter().for_each(|k| caps.set_opt(k, body.g("caps").opt(k).filter(|v| v.is_boolean()).cloned()));
    if caps != js::empty() {
        model.set("caps", caps);
    }
    if kind == "stt" && super::trimmed(body, "transport") == "gemini-live" {
        model.set("transport", "gemini-live");
    }
    ok(&obj! { "success": true, "added": models::add_custom(&ask.app.db, &model)? })
}
pub fn delete_custom(ask: &Ask) -> Answer {
    let (provider, id, kind) = (ask.query("providerAlias"), ask.query("id"), ask.query("type"));
    if provider.is_empty() || id.is_empty() {
        return refuse(400, "providerAlias and id required");
    }
    models::delete_custom(&ask.app.db, &obj! { "providerAlias": provider, "id": id, "type": if kind.is_empty() { "llm" } else { kind } })?;
    done()
}

// ── models that are switched off ────────────────────────────────────────────

pub fn disabled(ask: &Ask) -> Answer {
    let all = models::disabled(&ask.app.db)?;
    match name(ask.query("providerAlias"))? {
        "" => ok(&obj! { "disabled": all }),
        provider => ok(&obj! { "ids": js::or(all.g(provider), &Value::Array(vec![])).clone() }),
    }
}
pub fn disable(ask: &Ask) -> Answer {
    let (provider, ids) = (ask.body.g("providerAlias"), ask.body.g("ids"));
    if !provider.t() || !ids.is_array() {
        return refuse(400, "providerAlias and ids[] required");
    }
    if !ids.arr().iter().all(Value::is_string) {
        return Err(Stop::Node);
    }
    models::disable(&ask.app.db, name(text(&ask.body, "providerAlias")?)?, ids.arr())?;
    done()
}
/// One model, or all of a provider.
pub fn enable(ask: &Ask) -> Answer {
    if ask.query("providerAlias").is_empty() {
        return refuse(400, "providerAlias required");
    }
    let ids: Vec<Value> = Some(ask.query("id")).filter(|id| !id.is_empty()).into_iter().map(Value::from).collect();
    models::enable(&ask.app.db, ask.query("providerAlias"), &ids)?;
    done()
}

// ── models that have to wait ────────────────────────────────────────────────

/// Accounts whose models are resting after a failure.
pub fn locked(ask: &Ask) -> Answer {
    let now = js::now_ms();
    let mut out: Vec<Value> = vec![];
    for c in connections::list(&ask.app.db, None, None)? {
        let mut entry = |model: &str, status: &str, until: Option<&Value>| {
            out.push(obj! {
                "provider": c.g("provider").clone(), "model": model, "status": status, "until": js::U(until), "connectionId": c.g("id").clone(),
                "connectionName": js::or(js::or(c.g("name"), c.g("email")), c.g("id")).clone(), "lastError": js::or(c.g("lastError"), &js::NULL).clone(),
            });
        };
        let mut rests = false;
        for (key, until) in c.as_object().into_iter().flatten() {
            let Some(model) = key.strip_prefix(MODEL_LOCK_PREFIX) else { continue };
            if until.t() && js::date_value(until).is_some_and(|t| t > now) {
                entry(if model.is_empty() { "__all" } else { model }, "cooldown", Some(until));
                rests = true;
            }
        }
        if !rests && c.g("testStatus") == "unavailable" {
            entry("__all", "unavailable", None);
        }
    }
    let count = out.len();
    ok(&obj! { "models": out, "unavailableCount": count })
}
/// Lets a model of a provider work again at once.
pub fn unlock(ask: &Ask) -> Answer {
    let (provider, model) = (ask.body.g("provider"), ask.body.g("model"));
    if ask.body.g("action") != "clearCooldown" || !provider.t() || !model.t() {
        return refuse(400, "Invalid request");
    }
    let lock = format!("{MODEL_LOCK_PREFIX}{}", text(&ask.body, "model")?);
    for c in connections::list(&ask.app.db, Some(text(&ask.body, "provider")?), None)?.iter().filter(|c| c.g(&lock).t()) {
        let mut change = js::empty();
        change.set(&lock, Value::Null);
        if c.g("testStatus") == "unavailable" {
            change.set("testStatus", "active");
            change.set("lastError", Value::Null);
            change.set("lastErrorAt", Value::Null);
            change.set("backoffLevel", 0);
        }
        connections::update(&ask.app.db, c.g("id").s(), &change)?;
    }
    ok(&obj! { "ok": true })
}
