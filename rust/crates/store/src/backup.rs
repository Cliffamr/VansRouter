//! The whole configuration as one object, out and in (`exportDb`, `importDb`).

use crate::{json, settings, unfold, Conn, Db, Result};
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;

const KINDS: [&str; 4] = ["modelAliases", "customModels", "mitmAlias", "pricing"];

pub fn export(db: &Db) -> Result<Value> {
    db.read(|c| {
        let table = |name: &str, columns: &[&str]| -> Result<Value> { Ok(c.all(&format!("SELECT * FROM {name}"), &[])?.iter().map(|r| unfold(r, columns)).collect::<Vec<_>>().into()) };
        let keys = c.all("SELECT * FROM apiKeys", &[])?;
        let combos = c.all("SELECT * FROM combos", &[])?;
        let pick = |r: &Value, names: &[&str]| {
            let mut out = js::empty();
            names.iter().for_each(|n| out.set(n, r.g(n).clone()));
            out
        };
        let mut out = obj! {
            "settings": settings::raw(c)?,
            "providerConnections": table("providerConnections", &["id", "provider", "authType", "name", "email", "priority", "isActive", "createdAt", "updatedAt"])?,
            "providerNodes": table("providerNodes", &["id", "type", "name", "createdAt", "updatedAt"])?,
            "proxyPools": table("proxyPools", &["id", "isActive", "testStatus", "createdAt", "updatedAt"])?,
            "proxyPoolFitness": c.all("SELECT * FROM proxyPoolFitness ORDER BY poolId, scope", &[])?,
            "apiKeys": keys.iter().map(|r| {
                let mut key = pick(r, &["id", "key", "name", "machineId", "isActive", "createdAt"]);
                key.set("isActive", r.g("isActive").as_i64() == Some(1));
                key
            }).collect::<Vec<_>>(),
            "combos": combos.iter().map(|r| {
                let mut combo = pick(r, &["id", "name", "kind", "models", "context_length", "createdAt", "updatedAt"]);
                combo.set("models", json(r.g("models"), Value::Array(vec![])));
                combo
            }).collect::<Vec<_>>(),
        };
        for kind in KINDS {
            let rows = c.all("SELECT key, value FROM kv WHERE scope = ?", &[kind.into()])?;
            let rows = rows.iter().map(|r| (js::to_string(r.g("key")), json(r.g("value"), Value::Null)));
            out.set(kind, if kind == "customModels" { Value::Array(rows.map(|(_, v)| v).collect()) } else { Value::Object(rows.collect()) });
        }
        Ok(out)
    })
}

/// Puts a backup in place of what is there. `Err` for one with anything odd in it,
/// which changes nothing.
pub fn import(db: &Db, all: &Value) -> Result<()> {
    let odd = || "not what a backup looks like".to_owned();
    let list = |key: &str| match all.g(key) {
        v if !v.t() => Ok(&[][..]),
        Value::Array(list) if list.iter().all(Value::is_object) => Ok(&list[..]),
        _ => Err(odd()),
    };
    let named = |key: &str| match all.g(key) {
        v if !v.t() => Ok(vec![]),
        Value::Object(o) => Ok(o.iter().collect()),
        _ => Err(odd()),
    };
    // A text column: what is falsy becomes `usual`.
    let text = |r: &Value, key: &str, usual: Value| match r.g(key) {
        v if !v.t() => Ok(usual),
        Value::String(s) => Ok(s.clone().into()),
        _ => Err(odd()),
    };
    // One that has to be there.
    let must = |r: &Value, key: &str| r.g(key).as_str().map(Value::from).ok_or_else(odd);
    let whole = |v: &Value| if v.is_null() || v.is_i64() { Ok(v.clone()) } else { Err(odd()) };
    let now = || Value::from(js::iso_now());
    let on = |r: &Value| Value::from(i64::from(r.g("isActive") != &Value::Bool(false)));
    let given = all.g("settings");
    if given.t() && !given.is_object() {
        return Err(odd());
    }
    db.write(|c: &Conn| {
        for t in ["settings", "providerConnections", "providerNodes", "proxyPools", "proxyPoolFitness", "apiKeys", "combos"] {
            c.run(&format!("DELETE FROM {t}"), &[])?;
        }
        c.run("DELETE FROM kv WHERE scope IN ('modelAliases', 'customModels', 'mitmAlias', 'pricing')", &[])?;
        if given.t() {
            c.run("INSERT INTO settings(id, data) VALUES(1, ?)", &[js::stringify(given).into()])?;
        }
        let rest = |r: &Value, columns: &[&str]| Value::from(js::stringify(&js::omit(r, columns)));
        for r in list("providerConnections")? {
            let data = rest(r, &["id", "provider", "authType", "name", "email", "priority", "isActive", "createdAt", "updatedAt"]);
            let priority = if r.g("priority").t() { whole(r.g("priority"))? } else { Value::Null };
            c.run(
                "INSERT OR REPLACE INTO providerConnections(id, provider, authType, name, email, priority, isActive, data, createdAt, updatedAt) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &[must(r, "id")?, must(r, "provider")?, text(r, "authType", "oauth".into())?, text(r, "name", Value::Null)?, text(r, "email", Value::Null)?, priority, on(r), data, text(r, "createdAt", now())?, text(r, "updatedAt", now())?],
            )?;
        }
        for r in list("providerNodes")? {
            let data = rest(r, &["id", "type", "name", "createdAt", "updatedAt"]);
            c.run(
                "INSERT OR REPLACE INTO providerNodes(id, type, name, data, createdAt, updatedAt) VALUES(?, ?, ?, ?, ?, ?)",
                &[must(r, "id")?, text(r, "type", Value::Null)?, text(r, "name", Value::Null)?, data, text(r, "createdAt", now())?, text(r, "updatedAt", now())?],
            )?;
        }
        for r in list("proxyPools")? {
            let data = rest(r, &["id", "isActive", "testStatus", "createdAt", "updatedAt"]);
            c.run(
                "INSERT OR REPLACE INTO proxyPools(id, isActive, testStatus, data, createdAt, updatedAt) VALUES(?, ?, ?, ?, ?, ?)",
                &[must(r, "id")?, on(r), text(r, "testStatus", "unknown".into())?, data, text(r, "createdAt", now())?, text(r, "updatedAt", now())?],
            )?;
        }
        for r in list("proxyPoolFitness")? {
            if !r.g("until").is_i64() {
                return Err(odd());
            }
            c.run(
                "INSERT OR REPLACE INTO proxyPoolFitness(poolId, scope, until, reason, createdAt, updatedAt) VALUES(?, ?, ?, ?, ?, ?)",
                &[must(r, "poolId")?, must(r, "scope")?, r.g("until").clone(), text(r, "reason", "".into())?, text(r, "createdAt", now())?, text(r, "updatedAt", now())?],
            )?;
        }
        for r in list("apiKeys")? {
            c.run(
                "INSERT OR REPLACE INTO apiKeys(id, key, name, machineId, isActive, createdAt) VALUES(?, ?, ?, ?, ?, ?)",
                &[must(r, "id")?, must(r, "key")?, text(r, "name", Value::Null)?, text(r, "machineId", Value::Null)?, on(r), text(r, "createdAt", now())?],
            )?;
        }
        for r in list("combos")? {
            let models = if r.g("models").t() { r.g("models").clone() } else { Value::Array(vec![]) };
            c.run(
                "INSERT OR REPLACE INTO combos(id, name, kind, models, context_length, createdAt, updatedAt) VALUES(?, ?, ?, ?, ?, ?, ?)",
                &[must(r, "id")?, must(r, "name")?, text(r, "kind", Value::Null)?, js::stringify(&models).into(), whole(r.g("context_length"))?, text(r, "createdAt", now())?, text(r, "updatedAt", now())?],
            )?;
        }
        let keep = |scope: &str, key: &str, value: &Value| c.run("INSERT OR REPLACE INTO kv(scope, key, value) VALUES(?, ?, ?)", &[scope.into(), key.into(), js::stringify(value).into()]);
        for r in list("customModels")? {
            let part = |k: &str| js::opt_to_string(r.opt(k));
            let kind = if r.g("type").t() { part("type") } else { "llm".into() };
            keep("customModels", &format!("{}|{}|{kind}", part("providerAlias"), part("id")), r)?;
        }
        for (scope, or_empty) in [("modelAliases", false), ("mitmAlias", true), ("pricing", true)] {
            for (key, value) in named(scope)? {
                keep(scope, key, if or_empty && !value.t() { &EMPTY } else { value })?;
            }
        }
        settings::bump(c)
    })?;
    db.forget();
    Ok(())
}
static EMPTY: std::sync::LazyLock<Value> = std::sync::LazyLock::new(js::empty);
