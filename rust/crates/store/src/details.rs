//! Port of `repos/requestDetailsRepo.js`: the request inspector's records.

use crate::{json, settings, Db, Result};
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;

const DEFAULT_JSON_KB: f64 = 5.0;
const MAX_JSON_KB: f64 = 64.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub enabled: bool,
    pub max_records: i64,
    pub batch_size: usize,
    pub flush_ms: u64,
    pub max_json: usize,
}

/// `resolveMaxJsonSize(settings)`: size limit of one stored body, in bytes.
pub fn max_json_size(settings: &Value) -> usize {
    let set = settings.opt("observabilityMaxJsonSize").map_or(f64::NAN, js::to_number);
    let kb = if set.is_finite() {
        set
    } else {
        js::env("OBSERVABILITY_MAX_JSON_SIZE").and_then(|v| js::parse_int(&v)).unwrap_or(f64::NAN)
    };
    let kb = if (1.0..=MAX_JSON_KB).contains(&kb) { kb } else { DEFAULT_JSON_KB };
    (kb * 1024.0) as usize
}

pub fn config(db: &Db) -> Config {
    let Ok(s) = settings::get(db) else {
        return Config { enabled: false, max_records: 200, batch_size: 20, flush_ms: 5000, max_json: 5 * 1024 };
    };
    let number = |key: &str, env: &str, fallback: f64| match s.g(key) {
        v if v.t() => js::to_number(v),
        _ => js::env(env).filter(|v| !v.is_empty()).map_or(Some(fallback), |v| js::parse_int(&v)).unwrap_or(f64::NAN),
    };
    Config {
        enabled: match s.g("enableObservability2") {
            Value::Bool(b) => *b,
            _ => js::env("OBSERVABILITY_ENABLED").as_deref() != Some("false"),
        },
        max_records: number("observabilityMaxRecords", "OBSERVABILITY_MAX_RECORDS", 200.0) as i64,
        batch_size: number("observabilityBatchSize", "OBSERVABILITY_BATCH_SIZE", 20.0) as usize,
        flush_ms: number("observabilityFlushIntervalMs", "OBSERVABILITY_FLUSH_INTERVAL_MS", 5000.0) as u64,
        max_json: max_json_size(&s),
    }
}

/// `truncateField(obj, maxSize)`
pub fn truncate(v: &Value, cap: usize) -> Value {
    let v = if v.t() { v.clone() } else { js::empty() };
    let text = js::stringify(&v);
    let bytes = js::to_utf8(&text).len();
    if bytes > cap.min(MAX_JSON_KB as usize * 1024) {
        return obj! { "_truncated": true, "_originalSize": bytes, "_preview": js::head(&text, 200).into_owned() };
    }
    v
}

fn sanitize(headers: &Value) -> Value {
    let Value::Object(o) = headers else { return js::empty() };
    let secret = |k: &str| {
        let k = k.to_lowercase();
        ["authorization", "x-api-key", "cookie", "token", "api-key"].iter().any(|s| k.contains(s))
    };
    Value::Object(o.iter().filter(|(k, _)| !secret(k)).map(|(k, v)| (k.clone(), v.clone())).collect())
}

fn new_id(model: &str) -> String {
    let part: String = model.encode_utf16().map(|u| match char::from_u32(u as u32) {
        Some(c) if c.is_ascii_alphanumeric() || c == '-' => c,
        _ => '-',
    }).collect();
    format!("{}-{}-{}", js::iso_now(), js::random_base36(6), if model.is_empty() { "unknown" } else { &part })
}

/// The stored form of a detail: ids filled in, secrets removed, large bodies cut.
pub fn record(detail: &Value, max_json: usize) -> Value {
    let or = |k: &str, fallback: Value| if detail.g(k).t() { detail.g(k).clone() } else { fallback };
    let mut request = detail.g("request").clone();
    if request.g("headers").t() {
        let clean = sanitize(request.g("headers"));
        request.set("headers", clean);
    }
    obj! {
        "id": or("id", new_id(detail.g("model").s()).into()),
        "provider": or("provider", Value::Null),
        "model": or("model", Value::Null),
        "connectionId": or("connectionId", Value::Null),
        "apiKey": or("apiKey", Value::Null),
        "apiKeyName": or("apiKeyName", Value::Null),
        "timestamp": or("timestamp", js::iso_now().into()),
        "status": or("status", Value::Null),
        "latency": or("latency", js::empty()),
        "tokens": or("tokens", js::empty()),
        "request": truncate(&request, max_json),
        "providerRequest": truncate(detail.g("providerRequest"), max_json),
        "providerResponse": truncate(detail.g("providerResponse"), max_json),
        "response": truncate(detail.g("response"), max_json),
    }
}

/// Writes a batch of records and keeps the table within its limit.
pub fn write(db: &Db, records: &[Value], max_records: i64) -> Result<()> {
    db.write(|c| {
        for r in records {
            let col = |k: &str| r.g(k).clone();
            c.run(
                "INSERT INTO requestDetails(id, timestamp, provider, model, connectionId, apiKey, apiKeyName, status, data) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(id) DO UPDATE SET timestamp = excluded.timestamp, provider = excluded.provider, model = excluded.model, connectionId = excluded.connectionId, apiKey = excluded.apiKey, apiKeyName = excluded.apiKeyName, status = excluded.status, data = excluded.data",
                &[
                    col("id"), col("timestamp"), col("provider"), col("model"), col("connectionId"), col("apiKey"),
                    col("apiKeyName"), col("status"), js::stringify(r).into(),
                ],
            )?;
        }
        let n = c.get("SELECT COUNT(*) as c FROM requestDetails", &[])?.and_then(|r| r.g("c").as_i64()).unwrap_or(0);
        if n > max_records {
            c.run(
                "DELETE FROM requestDetails WHERE id IN (SELECT id FROM requestDetails ORDER BY timestamp ASC LIMIT ?)",
                &[(n - max_records).into()],
            )?;
        }
        Ok(())
    })
}

/// `getRequestDetails(filter)`
pub fn list(db: &Db, filter: &Value) -> Result<Value> {
    let mut clause = String::new();
    let mut params: Vec<Value> = Vec::new();
    let mut add = |sql: &str, v: Value| {
        clause.push_str(if params.is_empty() { "WHERE " } else { " AND " });
        clause.push_str(sql);
        params.push(v);
    };
    for k in ["provider", "model", "connectionId", "status"] {
        if filter.g(k).t() {
            add(&format!("{k} = ?"), filter.g(k).clone());
        }
    }
    for (k, sql) in [("startDate", "timestamp >= ?"), ("endDate", "timestamp <= ?")] {
        if let Some(t) = Some(filter.g(k)).filter(|v| v.t()).and_then(js::date_value) {
            add(sql, js::iso(t).into());
        }
    }
    let count = db.read(|c| c.get(&format!("SELECT COUNT(*) as c FROM requestDetails {clause}"), &params))?;
    let total = count.and_then(|r| r.g("c").as_i64()).unwrap_or(0);
    let or = |k: &str, d: i64| filter.g(k).num().filter(|v| *v != 0.0).map_or(d, |v| v as i64);
    let (page, size) = (or("page", 1), or("pageSize", 50));
    let pages = (total as f64 / size as f64).ceil() as i64;
    params.push(size.into());
    params.push(((page - 1) * size).into());
    let rows = db.read(|c| {
        c.all(&format!("SELECT data FROM requestDetails {clause} ORDER BY timestamp DESC LIMIT ? OFFSET ?"), &params)
    })?;
    let details: Vec<Value> = rows.iter().map(|r| json(r.g("data"), js::empty())).collect();
    Ok(obj! {
        "details": details,
        "pagination": obj! {
            "page": page, "pageSize": size, "totalItems": total, "totalPages": pages,
            "hasNext": page < pages, "hasPrev": page > 1,
        },
    })
}

pub fn providers(db: &Db) -> Result<Vec<Value>> {
    let rows = db.read(|c| {
        c.all("SELECT DISTINCT provider FROM requestDetails WHERE provider IS NOT NULL ORDER BY provider ASC", &[])
    })?;
    Ok(rows.iter().map(|r| r.g("provider").clone()).collect())
}

pub fn get(db: &Db, id: &str) -> Result<Option<Value>> {
    let row = db.read(|c| c.get("SELECT data FROM requestDetails WHERE id = ?", &[id.into()]))?;
    Ok(row.map(|r| json(r.g("data"), Value::Null)))
}
