//! Port of `helpers/kvStore.js`.

use crate::{json, Conn, Db, Result};
use vr_core::js::{self, J, JMut, Value};

const UPSERT: &str =
    "INSERT INTO kv(scope, key, value) VALUES(?, ?, ?) ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value";

pub fn get(c: &Conn, scope: &str, key: &str) -> Result<Option<Value>> {
    let row = c.get("SELECT value FROM kv WHERE scope = ? AND key = ?", &[scope.into(), key.into()])?;
    Ok(row.map(|r| json(r.g("value"), Value::Null)))
}

pub fn put(c: &Conn, scope: &str, key: &str, value: &Value) -> Result<()> {
    c.run(UPSERT, &[scope.into(), key.into(), js::stringify(value).into()])?;
    Ok(())
}

pub fn remove(c: &Conn, scope: &str, key: &str) -> Result<()> {
    c.run("DELETE FROM kv WHERE scope = ? AND key = ?", &[scope.into(), key.into()])?;
    Ok(())
}

/// Every key of a scope as one object; `fallback` stands in for unreadable JSON.
pub fn all(db: &Db, scope: &str, fallback: Value) -> Result<Value> {
    let rows = db.read(|c| c.all("SELECT key, value FROM kv WHERE scope = ?", &[scope.into()]))?;
    let mut out = js::empty();
    for r in &rows {
        out.set(r.g("key").s(), json(r.g("value"), fallback.clone()));
    }
    js::normalize(&mut out); // JS lists number-like keys first
    Ok(out)
}
