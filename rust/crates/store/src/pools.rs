//! Port of `repos/proxyPoolsRepo.js` and `proxyPoolFitnessRepo.js`.

use crate::{unfold, Conn, Db, Result};
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;

const COLUMNS: [&str; 5] = ["id", "isActive", "testStatus", "createdAt", "updatedAt"];

fn from_row(row: &Value) -> Value {
    unfold(row, &COLUMNS)
}

fn upsert(c: &Conn, p: &Value) -> Result<()> {
    let col = |k: &str| p.g(k).clone();
    c.run(
        "INSERT INTO proxyPools(id, isActive, testStatus, data, createdAt, updatedAt)
     VALUES(?, ?, ?, ?, ?, ?)
     ON CONFLICT(id) DO UPDATE SET
       isActive=excluded.isActive, testStatus=excluded.testStatus,
       data=excluded.data, updatedAt=excluded.updatedAt",
        &[
            col("id"),
            ((p.g("isActive") != &Value::Bool(false)) as i64).into(),
            col("testStatus"),
            js::stringify(&js::omit(p, &COLUMNS)).into(),
            col("createdAt"),
            col("updatedAt"),
        ],
    )?;
    Ok(())
}

pub fn list(db: &Db, active: Option<bool>, status: Option<&str>) -> Result<Vec<Value>> {
    let mut sql = String::from("SELECT * FROM proxyPools");
    let mut params = Vec::new();
    if let Some(a) = active {
        sql.push_str(" WHERE isActive = ?");
        params.push((a as i64).into());
    }
    if let Some(s) = status {
        sql.push_str(if params.is_empty() { " WHERE testStatus = ?" } else { " AND testStatus = ?" });
        params.push(s.into());
    }
    let mut out: Vec<Value> = db.read(|c| c.all(&sql, &params))?.iter().map(from_row).collect();
    let updated = |v: &Value| js::date_value(js::or(v.g("updatedAt"), &0.into())).unwrap_or(0);
    out.sort_by_key(|p| std::cmp::Reverse(updated(p)));
    Ok(out)
}

pub fn get(db: &Db, id: &str) -> Result<Option<Value>> {
    Ok(db.read(|c| c.get("SELECT * FROM proxyPools WHERE id = ?", &[id.into()]))?.as_ref().map(from_row))
}

pub fn create(db: &Db, data: &Value) -> Result<Value> {
    let now = js::iso_now();
    let pick = |k: &str, fallback: Value| if data.g(k).t() { data.g(k).clone() } else { fallback };
    let mut pool = obj! { "id": pick("id", js::uuid().into()) };
    pool.set_opt("name", data.opt("name").cloned());
    pool.set_opt("proxyUrl", data.opt("proxyUrl").cloned());
    pool.set("noProxy", pick("noProxy", "".into()));
    pool.set("type", pick("type", "http".into()));
    pool.set("isActive", data.opt("isActive").cloned().unwrap_or(true.into()));
    pool.set("strictProxy", data.g("strictProxy") == &Value::Bool(true));
    pool.set("testStatus", pick("testStatus", "unknown".into()));
    pool.set("lastTestedAt", pick("lastTestedAt", Value::Null));
    pool.set("lastError", pick("lastError", Value::Null));
    pool.set("createdAt", now.clone());
    pool.set("updatedAt", now);
    db.write(|c| upsert(c, &pool))?;
    Ok(pool)
}

pub fn update(db: &Db, id: &str, data: &Value) -> Result<Option<Value>> {
    db.write(|c| {
        let Some(row) = c.get("SELECT * FROM proxyPools WHERE id = ?", &[id.into()])? else { return Ok(None) };
        let mut merged = js::spread(&from_row(&row), data);
        merged.set("updatedAt", js::iso_now());
        upsert(c, &merged)?;
        Ok(Some(merged))
    })
}

pub fn delete(db: &Db, id: &str) -> Result<Option<Value>> {
    db.write(|c| {
        let Some(row) = c.get("SELECT * FROM proxyPools WHERE id = ?", &[id.into()])? else { return Ok(None) };
        c.run("DELETE FROM proxyPoolFitness WHERE poolId = ?", &[id.into()])?;
        c.run("DELETE FROM proxyPools WHERE id = ?", &[id.into()])?;
        Ok(Some(from_row(&row)))
    })
}

// ── which pools are resting for which provider/model ────────────────────────

fn fitness_row(row: &Value) -> Value {
    obj! {
        "poolId": row.g("poolId").clone(),
        "scope": row.g("scope").clone(),
        "until": row.g("until").clone(),
        "reason": js::or(row.g("reason"), &"".into()).clone(),
        "createdAt": row.g("createdAt").clone(),
        "updatedAt": row.g("updatedAt").clone(),
    }
}

pub fn list_fitness(db: &Db, pool: Option<&str>) -> Result<Vec<Value>> {
    let rows = db.read(|c| match pool {
        Some(p) => c.all("SELECT * FROM proxyPoolFitness WHERE poolId = ? ORDER BY scope", &[p.into()]),
        None => c.all("SELECT * FROM proxyPoolFitness ORDER BY poolId, scope", &[]),
    })?;
    Ok(rows.iter().map(fitness_row).collect())
}

pub fn upsert_fitness(db: &Db, pool: &str, scope: &str, until: f64, reason: &str) -> Result<()> {
    if pool.is_empty() || scope.is_empty() || !until.is_finite() {
        return Ok(());
    }
    let now = js::iso_now();
    db.write(|c| {
        c.run(
            "INSERT INTO proxyPoolFitness(poolId, scope, until, reason, createdAt, updatedAt)
     VALUES(?, ?, ?, ?, ?, ?)
     ON CONFLICT(poolId, scope) DO UPDATE SET
       until = excluded.until, reason = excluded.reason, updatedAt = excluded.updatedAt",
            &[pool.into(), scope.into(), js::n(until), reason.into(), now.clone().into(), now.clone().into()],
        )
    })?;
    Ok(())
}

pub fn delete_fitness(db: &Db, pool: &str, scope: &str) -> Result<()> {
    db.write(|c| c.run("DELETE FROM proxyPoolFitness WHERE poolId = ? AND scope = ?", &[pool.into(), scope.into()]))?;
    Ok(())
}

pub fn delete_expired_fitness(db: &Db, until: i64) -> Result<()> {
    db.write(|c| c.run("DELETE FROM proxyPoolFitness WHERE until <= ?", &[until.into()]))?;
    Ok(())
}

pub fn clear_fitness(db: &Db, provider: Option<&str>) -> Result<()> {
    db.write(|c| match provider {
        Some(p) => {
            let escaped: String = p.chars().flat_map(|c| if "\\%_".contains(c) { vec!['\\', c] } else { vec![c] }).collect();
            c.run("DELETE FROM proxyPoolFitness WHERE scope LIKE ? ESCAPE '\\'", &[format!("{escaped}::%").into()])
        }
        None => c.run("DELETE FROM proxyPoolFitness", &[]),
    })?;
    Ok(())
}
