//! Port of `repos/connectionsRepo.js`.

use crate::{unfold, Conn, Db, Result};
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;

const COLUMNS: [&str; 9] =
    ["id", "provider", "authType", "name", "email", "priority", "isActive", "createdAt", "updatedAt"];

const OPTIONAL_FIELDS: [&str; 21] = [
    "displayName", "email", "globalPriority", "defaultModel", "accessToken", "refreshToken", "expiresAt",
    "tokenType", "scope", "projectId", "apiKey", "testStatus", "lastTested", "lastError", "lastErrorAt",
    "rateLimitedUntil", "expiresIn", "errorCode", "consecutiveUseCount", "idToken", "lastRefreshAt",
];

const MODEL_LOCK_PREFIX: &str = "modelLock_";

/// Marking an account active again clears what the last failure left behind.
fn reset_health(existing: &Value, patch: &Value) -> Value {
    if patch.g("testStatus").s() != "active" {
        return patch.clone();
    }
    let mut p = patch.clone();
    for (key, value) in [
        ("lastError", patch.g("lastError").clone()),
        ("lastErrorAt", patch.g("lastErrorAt").clone()),
        ("errorCode", Value::Null),
        ("rateLimitedUntil", Value::Null),
        ("backoffLevel", 0.into()),
    ] {
        p.set(key, value);
    }
    if let Value::Object(o) = existing {
        for key in o.keys().filter(|k| k.starts_with(MODEL_LOCK_PREFIX)) {
            p.set(key, Value::Null);
        }
    }
    p
}

fn from_row(row: &Value) -> Value {
    unfold(row, &COLUMNS)
}

fn upsert(c: &Conn, conn: &Value) -> Result<()> {
    let col = |k: &str| conn.g(k).clone();
    c.run(
        "INSERT INTO providerConnections(id, provider, authType, name, email, priority, isActive, data, createdAt, updatedAt)
     VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
     ON CONFLICT(id) DO UPDATE SET
       provider=excluded.provider, authType=excluded.authType, name=excluded.name,
       email=excluded.email, priority=excluded.priority, isActive=excluded.isActive,
       data=excluded.data, updatedAt=excluded.updatedAt",
        &[
            col("id"),
            col("provider"),
            col("authType"),
            col("name"),
            col("email"),
            col("priority"),
            ((conn.g("isActive") != &Value::Bool(false)) as i64).into(),
            js::stringify(&js::omit(conn, &COLUMNS)).into(),
            col("createdAt"),
            col("updatedAt"),
        ],
    )?;
    Ok(())
}

/// `cleanupProviderConnections()`: takes away fields that hold nothing.
pub fn tidy(db: &Db) -> Result<()> {
    const FIELDS: [&str; 18] = [
        "displayName", "email", "globalPriority", "defaultModel", "accessToken", "refreshToken", "expiresAt", "tokenType", "scope",
        "projectId", "apiKey", "testStatus", "lastTested", "lastError", "lastErrorAt", "rateLimitedUntil", "expiresIn", "consecutiveUseCount",
    ];
    db.write(|c| {
        for row in c.all("SELECT * FROM providerConnections", &[])? {
            let mut conn = from_row(&row);
            // Columns without a value stay as they are.
            let (is_empty, more) = (|v: &Value| v.as_object().is_some_and(|o| o.is_empty()), "providerSpecificData");
            let gone: Vec<&str> = FIELDS.into_iter().filter(|f| !COLUMNS.contains(f) && conn.opt(f).is_some_and(Value::is_null)).chain(is_empty(conn.g(more)).then_some(more)).collect();
            if !gone.is_empty() {
                gone.iter().for_each(|f| drop(conn.del(f)));
                upsert(c, &conn)?;
            }
        }
        Ok(())
    })
}

fn priority(c: &Value, missing: f64) -> f64 {
    c.g("priority").num().filter(|p| *p != 0.0).unwrap_or(missing)
}

fn by_priority(list: &mut [Value]) {
    list.sort_by(|a, b| priority(a, 999.0).total_cmp(&priority(b, 999.0)));
}

/// `getProviderConnections(filter)`
pub fn list(db: &Db, provider: Option<&str>, active: Option<bool>) -> Result<Vec<Value>> {
    let mut sql = String::from("SELECT * FROM providerConnections");
    let mut params = Vec::new();
    let mut add = |clause: &str, v: Value| {
        sql.push_str(if params.is_empty() { " WHERE " } else { " AND " });
        sql.push_str(clause);
        params.push(v);
    };
    if let Some(p) = provider {
        add("provider = ?", p.into());
    }
    if let Some(a) = active {
        add("isActive = ?", (a as i64).into());
    }
    let mut out: Vec<Value> = db.read(|c| c.all(&sql, &params))?.iter().map(from_row).collect();
    by_priority(&mut out);
    Ok(out)
}

pub fn count(db: &Db, provider: &str) -> Result<usize> {
    let row = db.read(|c| c.get("SELECT COUNT(*) AS n FROM providerConnections WHERE provider = ?", &[provider.into()]))?;
    Ok(row.and_then(|r| r.g("n").num()).unwrap_or(0.0) as usize)
}

pub fn get(db: &Db, id: &str) -> Result<Option<Value>> {
    let row = db.read(|c| c.get("SELECT * FROM providerConnections WHERE id = ?", &[id.into()]))?;
    Ok(row.as_ref().map(from_row))
}

fn reorder(c: &Conn, provider: &str) -> Result<()> {
    let mut list: Vec<Value> = c
        .all("SELECT * FROM providerConnections WHERE provider = ?", &[provider.into()])?
        .iter()
        .map(from_row)
        .collect();
    let updated = |v: &Value| js::date_value(js::or(v.g("updatedAt"), &0.into())).unwrap_or(0);
    list.sort_by(|a, b| priority(a, 0.0).total_cmp(&priority(b, 0.0)).then_with(|| updated(b).cmp(&updated(a))));
    for (i, conn) in list.iter().enumerate() {
        let want = i as i64 + 1;
        if priority(conn, 0.0) != want as f64 {
            c.run("UPDATE providerConnections SET priority = ? WHERE id = ?", &[want.into(), conn.g("id").clone()])?;
        }
    }
    Ok(())
}

/// `updateProviderConnection(id, patch)`: merged record, `None` when the id is unknown.
pub fn update(db: &Db, id: &str, patch: &Value) -> Result<Option<Value>> {
    db.write(|c| {
        let Some(row) = c.get("SELECT * FROM providerConnections WHERE id = ?", &[id.into()])? else { return Ok(None) };
        let existing = from_row(&row);
        let mut merged = js::spread(&existing, &reset_health(&existing, patch));
        merged.set("updatedAt", js::iso_now());
        upsert(c, &merged)?;
        if patch.has("priority") {
            reorder(c, existing.g("provider").s())?;
        }
        Ok(Some(merged))
    })
}

fn derived_name(data: &Value, fallback: String) -> Value {
    if data.g("provider").s() == "github" {
        let psd = data.g("providerSpecificData");
        for v in [psd.g("githubLogin"), psd.g("githubEmail"), data.g("email"), psd.g("githubName")] {
            if v.t() {
                return v.clone();
            }
        }
    }
    fallback.into()
}

/// The stored account a new login belongs to, if any.
fn same_account(all: &[Value], data: &Value) -> Option<Value> {
    let psd = data.g("providerSpecificData");
    let provider = data.g("provider").s();
    let oauth = data.g("authType").s() == "oauth";
    if provider == "cursor" && oauth && psd.g("machineId").t() {
        return all.iter().find(|c| c.g("providerSpecificData").g("machineId") == psd.g("machineId")).cloned();
    }
    if oauth && data.g("email").t() {
        let (user, workspace) = (psd.g("username"), psd.g("chatgptAccountId"));
        return all
            .iter()
            .find(|c| {
                if c.g("authType").s() != "oauth" || c.g("email") != data.g("email") {
                    return false;
                }
                let has = c.g("providerSpecificData");
                let (their_user, their_ws) = (has.g("username"), has.g("chatgptAccountId"));
                if provider == "codex" {
                    return workspace.t() && their_ws.t() && workspace == their_ws;
                }
                if workspace.t() || their_ws.t() {
                    return workspace.t() && their_ws.t() && workspace == their_ws;
                }
                if user.t() || their_user.t() {
                    return user.t() && their_user.t() && user == their_user;
                }
                true
            })
            .cloned();
    }
    if data.g("authType").s() == "apikey" && data.g("name").t() {
        return all.iter().find(|c| c.g("authType").s() == "apikey" && c.g("name") == data.g("name")).cloned();
    }
    None
}

/// `createProviderConnection(data)`; fields may be [`js::undefined`].
pub fn create(db: &Db, given: &Value) -> Result<Value> {
    let now = js::iso_now();
    let data = &js::defined(given);
    db.write(|c| {
        let provider = data.g("provider").clone();
        let all: Vec<Value> = c
            .all("SELECT * FROM providerConnections WHERE provider = ?", &[provider.clone()])?
            .iter()
            .map(from_row)
            .collect();
        if let Some(existing) = same_account(&all, data) {
            let mut merged = js::defined(&js::spread(&existing, &reset_health(&existing, given)));
            merged.set("updatedAt", now.clone());
            upsert(c, &merged)?;
            return Ok(merged);
        }
        let mut name = js::or(data.g("name"), &js::NULL).clone();
        if !name.t() && matches!(data.g("authType").s(), "oauth" | "access_token") {
            let fallback = data.g("email").nes().map_or_else(|| format!("Account {}", all.len() + 1), str::to_string);
            name = derived_name(data, fallback);
        }
        let mut rank = data.g("priority").clone();
        if !rank.t() {
            let top = c.get("SELECT MAX(priority) AS m FROM providerConnections WHERE provider = ?", &[provider.clone()])?;
            rank = js::n(top.and_then(|r| r.g("m").num()).unwrap_or(0.0) + 1.0);
        }
        let mut conn = obj! {
            "id": js::uuid(),
            "provider": provider.clone(),
            "authType": js::or(data.g("authType"), &"oauth".into()).clone(),
            "name": name,
            "priority": rank,
            "isActive": data.opt("isActive").cloned().unwrap_or(true.into()),
            "createdAt": now.clone(),
            "updatedAt": now.clone(),
        };
        for f in OPTIONAL_FIELDS {
            if js::present(data.opt(f)) {
                conn.set(f, data.g(f).clone());
            }
        }
        if given.g("providerSpecificData").as_object().is_some_and(|o| !o.is_empty()) {
            conn.set("providerSpecificData", data.g("providerSpecificData").clone());
        }
        if let Some(email) = data.opt("email") {
            conn.set("email", email.clone());
        }
        upsert(c, &conn)?;
        if data.g("priority").t() {
            reorder(c, provider.s())?;
        }
        Ok(conn)
    })
}

pub fn delete(db: &Db, id: &str) -> Result<bool> {
    db.write(|c| {
        let Some(row) = c.get("SELECT provider FROM providerConnections WHERE id = ?", &[id.into()])? else {
            return Ok(false);
        };
        c.run("DELETE FROM providerConnections WHERE id = ?", &[id.into()])?;
        reorder(c, row.g("provider").s())?;
        Ok(true)
    })
}

pub fn delete_by_provider(db: &Db, provider: &str) -> Result<usize> {
    db.write(|c| c.run("DELETE FROM providerConnections WHERE provider = ?", &[provider.into()]))
}

pub fn reorder_provider(db: &Db, provider: &str) -> Result<()> {
    db.write(|c| reorder(c, provider))
}

/// `createProviderConnectionsBulk(items)`
pub fn create_bulk(db: &Db, items: &[Value]) -> Result<Vec<Value>> {
    if items.is_empty() || items.len() > 500 {
        return Err("Bulk connection batch must contain 1-500 items".into());
    }
    db.write(|c| {
        let mut results = Vec::new();
        for data in items {
            if !data.g("provider").t() || !data.g("apiKey").t() || !data.g("name").t() {
                let name = js::or(data.g("name"), &js::NULL).clone();
                results.push(obj! { "name": name, "ok": false, "error": "provider, apiKey, and name are required" });
                continue;
            }
            let existing = c
                .all("SELECT * FROM providerConnections WHERE provider = ?", &[data.g("provider").clone()])?
                .iter()
                .map(from_row)
                .find(|x| x.g("authType").s() == "apikey" && x.g("name") == data.g("name"));
            let now = js::iso_now();
            let updated = existing.is_some();
            let conn = match existing {
                Some(existing) => {
                    let mut next = js::spread(&existing, data);
                    let psd = data.opt("providerSpecificData").or(existing.opt("providerSpecificData")).cloned();
                    match psd {
                        Some(v) => next.set("providerSpecificData", v),
                        None => {
                            next.del("providerSpecificData");
                        }
                    }
                    next.set("authType", "apikey");
                    next.set("updatedAt", now);
                    next
                }
                None => {
                    let mut next = obj! {
                        "id": js::uuid(),
                        "provider": data.g("provider").clone(),
                        "authType": "apikey",
                        "name": data.g("name").clone(),
                        "priority": js::or(data.g("priority"), &1.into()).clone(),
                        "isActive": true,
                        "createdAt": now.clone(),
                        "updatedAt": now,
                        "apiKey": data.g("apiKey").clone(),
                        "testStatus": js::or(data.g("testStatus"), &"unknown".into()).clone(),
                    };
                    next.set_opt("providerSpecificData", data.opt("providerSpecificData").cloned());
                    next
                }
            };
            upsert(c, &conn)?;
            results.push(obj! { "name": data.g("name").clone(), "ok": true, "id": conn.g("id").clone(), "updated": updated });
        }
        let mut seen: Vec<&str> = Vec::new();
        for item in items {
            let p = item.g("provider").s();
            if !seen.contains(&p) {
                seen.push(p);
                reorder(c, p)?;
            }
        }
        Ok(results)
    })
}
