//! Port of `repos/combosRepo.js`.

use crate::{json, Db, Result};
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;

fn from_row(row: &Value) -> Value {
    obj! {
        "id": row.g("id").clone(),
        "name": row.g("name").clone(),
        "kind": row.g("kind").clone(),
        "models": json(row.g("models"), Value::Array(vec![])),
        "context_length": row.g("context_length").clone(),
        "createdAt": row.g("createdAt").clone(),
        "updatedAt": row.g("updatedAt").clone(),
    }
}

pub fn list(db: &Db) -> Result<Vec<Value>> {
    Ok(db.read(|c| c.all("SELECT * FROM combos ORDER BY createdAt ASC", &[]))?.iter().map(from_row).collect())
}

pub fn get(db: &Db, id: &str) -> Result<Option<Value>> {
    Ok(db.read(|c| c.get("SELECT * FROM combos WHERE id = ?", &[id.into()]))?.as_ref().map(from_row))
}

pub fn by_name(db: &Db, name: &str) -> Result<Option<Value>> {
    Ok(db.read(|c| c.get("SELECT * FROM combos WHERE name = ?", &[name.into()]))?.as_ref().map(from_row))
}

fn models(v: &Value) -> Value {
    if v.t() { v.clone() } else { Value::Array(vec![]) }
}

pub fn create(db: &Db, data: &Value) -> Result<Value> {
    let now = js::iso_now();
    let mut combo = obj! { "id": js::uuid() };
    combo.set_opt("name", data.opt("name").cloned());
    combo.set("kind", js::or(data.g("kind"), &js::NULL).clone());
    combo.set("models", models(data.g("models")));
    combo.set("context_length", data.g("context_length").clone());
    combo.set("createdAt", now.clone());
    combo.set("updatedAt", now);
    db.write(|c| {
        c.run(
            "INSERT INTO combos(id, name, kind, models, context_length, createdAt, updatedAt) VALUES(?, ?, ?, ?, ?, ?, ?)",
            &[
                combo.g("id").clone(),
                combo.g("name").clone(),
                combo.g("kind").clone(),
                js::stringify(combo.g("models")).into(),
                combo.g("context_length").clone(),
                combo.g("createdAt").clone(),
                combo.g("updatedAt").clone(),
            ],
        )
    })?;
    Ok(combo)
}

pub fn update(db: &Db, id: &str, data: &Value) -> Result<Option<Value>> {
    db.write(|c| {
        let Some(row) = c.get("SELECT * FROM combos WHERE id = ?", &[id.into()])? else { return Ok(None) };
        let mut merged = js::spread(&from_row(&row), data);
        merged.set("updatedAt", js::iso_now());
        c.run(
            "UPDATE combos SET name = ?, kind = ?, models = ?, context_length = ?, updatedAt = ? WHERE id = ?",
            &[
                merged.g("name").clone(),
                merged.g("kind").clone(),
                js::stringify(&models(merged.g("models"))).into(),
                merged.g("context_length").clone(),
                merged.g("updatedAt").clone(),
                id.into(),
            ],
        )?;
        Ok(Some(merged))
    })
}

pub fn delete(db: &Db, id: &str) -> Result<bool> {
    Ok(db.write(|c| c.run("DELETE FROM combos WHERE id = ?", &[id.into()]))? > 0)
}
