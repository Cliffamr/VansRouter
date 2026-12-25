//! Port of `repos/nodesRepo.js` (user-defined compatible endpoints).

use crate::{unfold, Conn, Db, Result};
use vr_core::js::{self, J, JMut, Value};

const COLUMNS: [&str; 5] = ["id", "type", "name", "createdAt", "updatedAt"];

fn from_row(row: &Value) -> Value {
    unfold(row, &COLUMNS)
}

fn upsert(c: &Conn, n: &Value) -> Result<()> {
    let col = |k: &str| n.g(k).clone();
    c.run(
        "INSERT INTO providerNodes(id, type, name, data, createdAt, updatedAt)
     VALUES(?, ?, ?, ?, ?, ?)
     ON CONFLICT(id) DO UPDATE SET
       type=excluded.type, name=excluded.name, data=excluded.data, updatedAt=excluded.updatedAt",
        &[
            col("id"),
            col("type"),
            col("name"),
            js::stringify(&js::omit(n, &COLUMNS)).into(),
            col("createdAt"),
            col("updatedAt"),
        ],
    )?;
    Ok(())
}

pub fn list(db: &Db, kind: Option<&str>) -> Result<Vec<Value>> {
    let rows = db.read(|c| match kind {
        Some(k) => c.all("SELECT * FROM providerNodes WHERE type = ?", &[k.into()]),
        None => c.all("SELECT * FROM providerNodes", &[]),
    })?;
    Ok(rows.iter().map(from_row).collect())
}

pub fn get(db: &Db, id: &str) -> Result<Option<Value>> {
    let row = db.read(|c| c.get("SELECT * FROM providerNodes WHERE id = ?", &[id.into()]))?;
    Ok(row.as_ref().map(from_row))
}

pub fn create(db: &Db, data: &Value) -> Result<Value> {
    let now = js::iso_now();
    let mut node = js::empty();
    node.set("id", if data.g("id").t() { data.g("id").clone() } else { js::uuid().into() });
    for k in ["type", "name", "prefix", "apiType", "baseUrl"] {
        node.set_opt(k, data.opt(k).cloned());
    }
    node.set("createdAt", now.clone());
    node.set("updatedAt", now);
    db.write(|c| upsert(c, &node))?;
    Ok(node)
}

pub fn update(db: &Db, id: &str, data: &Value) -> Result<Option<Value>> {
    db.write(|c| {
        let Some(row) = c.get("SELECT * FROM providerNodes WHERE id = ?", &[id.into()])? else { return Ok(None) };
        let mut merged = js::spread(&from_row(&row), data);
        merged.set("updatedAt", js::iso_now());
        upsert(c, &merged)?;
        Ok(Some(merged))
    })
}

pub fn delete(db: &Db, id: &str) -> Result<Option<Value>> {
    db.write(|c| {
        let Some(row) = c.get("SELECT * FROM providerNodes WHERE id = ?", &[id.into()])? else { return Ok(None) };
        c.run("DELETE FROM providerNodes WHERE id = ?", &[id.into()])?;
        c.run("DELETE FROM kv WHERE scope = 'customModels' AND key LIKE ?", &[format!("{id}|%").into()])?;
        c.run("DELETE FROM kv WHERE scope = 'disabledModels' AND key = ?", &[id.into()])?;
        Ok(Some(from_row(&row)))
    })
}

