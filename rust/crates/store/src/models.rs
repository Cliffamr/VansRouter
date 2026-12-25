//! Port of `repos/aliasRepo.js`, `disabledModelsRepo.js` and `cachedModelsRepo.js`.

use crate::{json, kv, Db, Result};
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;

const ALIASES: &str = "modelAliases";
const CUSTOM: &str = "customModels";
const MITM: &str = "mitmAlias";
const DISABLED: &str = "disabledModels";

pub fn aliases(db: &Db) -> Result<Value> {
    kv::all(db, ALIASES, Value::Null)
}

pub fn set_alias(db: &Db, alias: &str, model: &Value) -> Result<()> {
    db.write(|c| kv::put(c, ALIASES, alias, model))
}

pub fn delete_alias(db: &Db, alias: &str) -> Result<()> {
    db.write(|c| kv::remove(c, ALIASES, alias))
}

pub fn custom(db: &Db) -> Result<Vec<Value>> {
    Ok(match kv::all(db, CUSTOM, Value::Null)? {
        Value::Object(o) => o.into_iter().map(|(_, v)| v).collect(),
        _ => vec![],
    })
}

fn custom_key(model: &Value) -> String {
    let kind = model.opt("type").map_or_else(|| "llm".into(), js::to_string);
    format!("{}|{}|{kind}", js::to_string(model.g("providerAlias")), js::to_string(model.g("id")))
}

/// Adds a custom model or updates the given fields of an existing one. `true` when added.
pub fn add_custom(db: &Db, model: &Value) -> Result<bool> {
    let key = custom_key(model);
    db.write(|c| {
        if let Some(prev) = kv::get(c, CUSTOM, &key)? {
            let mut next = js::spread(&js::empty(), &prev);
            for k in ["name", "caps", "transport"] {
                if model.g(k).t() {
                    next.set(k, model.g(k).clone());
                }
            }
            kv::put(c, CUSTOM, &key, &next)?;
            return Ok(false);
        }
        kv::put(c, CUSTOM, &key, &new_custom(model, true))?;
        Ok(true)
    })
}

fn new_custom(model: &Value, extras: bool) -> Value {
    let mut out = js::empty();
    out.set_opt("providerAlias", model.opt("providerAlias").cloned());
    out.set_opt("id", model.opt("id").cloned());
    out.set("type", model.opt("type").cloned().unwrap_or("llm".into()));
    out.set("name", js::or(model.g("name"), model.g("id")).clone());
    for k in ["caps", "transport"] {
        if extras && model.g(k).t() {
            out.set(k, model.g(k).clone());
        }
    }
    out
}

pub fn add_custom_bulk(db: &Db, models: &[Value]) -> Result<usize> {
    if models.is_empty() {
        return Ok(0);
    }
    db.write(|c| {
        let mut added = 0;
        for m in models.iter().filter(|m| m.g("providerAlias").t() && m.g("id").t()) {
            let key = custom_key(m);
            if kv::get(c, CUSTOM, &key)?.is_none() {
                kv::put(c, CUSTOM, &key, &new_custom(m, false))?;
                added += 1;
            }
        }
        Ok(added)
    })
}

pub fn delete_custom(db: &Db, model: &Value) -> Result<()> {
    db.write(|c| kv::remove(c, CUSTOM, &custom_key(model)))
}

pub fn mitm_aliases(db: &Db, tool: Option<&str>) -> Result<Value> {
    match tool {
        Some(t) => Ok(db.read(|c| kv::get(c, MITM, t))?.filter(|v| v.t()).unwrap_or_else(js::empty)),
        None => kv::all(db, MITM, Value::Null),
    }
}

pub fn set_mitm_aliases(db: &Db, tool: &str, mappings: &Value) -> Result<()> {
    let v = if mappings.t() { mappings.clone() } else { js::empty() };
    db.write(|c| kv::put(c, MITM, tool, &v))
}

pub fn disabled(db: &Db) -> Result<Value> {
    kv::all(db, DISABLED, Value::Array(vec![]))
}

pub fn disable(db: &Db, provider: &str, ids: &[Value]) -> Result<()> {
    if provider.is_empty() {
        return Ok(());
    }
    db.write(|c| {
        let mut merged: Vec<Value> = Vec::new();
        for id in kv::get(c, DISABLED, provider)?.unwrap_or(Value::Null).arr().iter().chain(ids) {
            if !merged.contains(id) {
                merged.push(id.clone());
            }
        }
        kv::put(c, DISABLED, provider, &Value::Array(merged))
    })
}

/// Without ids every model of the provider is enabled again.
pub fn enable(db: &Db, provider: &str, ids: &[Value]) -> Result<()> {
    if provider.is_empty() {
        return Ok(());
    }
    db.write(|c| {
        if ids.is_empty() {
            return kv::remove(c, DISABLED, provider);
        }
        let mut left = kv::get(c, DISABLED, provider)?.unwrap_or(Value::Null).arr().to_vec();
        left.retain(|id| !ids.contains(id));
        if left.is_empty() { kv::remove(c, DISABLED, provider) } else { kv::put(c, DISABLED, provider, &Value::Array(left)) }
    })
}

/// Last known model list, used when every live source fails.
pub fn cached(db: &Db) -> Vec<Value> {
    let rows = db.read(|c| c.all("SELECT providerId, modelId, kind, ownedBy, capabilities, updatedAt FROM cachedProviderModels", &[]));
    let mut out = Vec::new();
    for r in rows.unwrap_or_default() {
        let id = r.g("modelId").s();
        let mut m = obj! {
            "id": if id.contains('/') { id.to_string() } else { format!("{}/{id}", js::to_string(r.g("ownedBy"))) },
            "object": "model",
            "owned_by": r.g("ownedBy").clone(),
        };
        if r.g("kind").s() != "llm" {
            m.set("kind", r.g("kind").clone());
        }
        m.set("capabilities", json(r.g("capabilities"), Value::Null));
        m.set("updatedAt", r.g("updatedAt").clone());
        out.push(m);
    }
    out
}

pub fn save_cached(db: &Db, models: &[Value]) -> Result<()> {
    if models.is_empty() {
        return Ok(());
    }
    let now = js::now_ms();
    db.write(|c| {
        for m in models.iter().filter(|m| m.g("id").t()) {
            let id = m.g("id").s();
            let owner = match m.g("owned_by").nes() {
                Some(o) => o,
                None if id.contains('/') => id.split('/').next().unwrap_or(""),
                None => "combo",
            };
            let caps = m.g("capabilities");
            c.run(
                "INSERT INTO cachedProviderModels (providerId, modelId, kind, ownedBy, capabilities, updatedAt)
    VALUES (?, ?, ?, ?, ?, ?)
    ON CONFLICT(providerId, modelId) DO UPDATE SET
      kind = excluded.kind,
      ownedBy = excluded.ownedBy,
      capabilities = excluded.capabilities,
      updatedAt = excluded.updatedAt",
                &[
                    owner.into(),
                    id.into(),
                    js::or(m.g("kind"), &"llm".into()).clone(),
                    owner.into(),
                    if caps.t() { js::stringify(caps).into() } else { Value::Null },
                    now.into(),
                ],
            )?;
        }
        Ok(())
    })
}

pub fn clear_cached(db: &Db) {
    let _ = db.write(|c| c.run("DELETE FROM cachedProviderModels", &[]));
}

/// Unreadable rows count as an empty list.
pub fn disabled_for(db: &Db, provider: &str) -> Result<Vec<Value>> {
    let row = db.read(|c| c.get("SELECT value FROM kv WHERE scope = ? AND key = ?", &[DISABLED.into(), provider.into()]))?;
    Ok(row.map(|r| json(r.g("value"), Value::Null).arr().to_vec()).unwrap_or_default())
}
