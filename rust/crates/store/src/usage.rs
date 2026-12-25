//! Port of `repos/usageRepo.js`: usage records, daily totals and the dashboard's figures.
//! The live part (pending requests, events) belongs to the server process.

use crate::{connections, json, keys, nodes, pricing, Db, Result};
use chrono::Datelike;
use vr_core::js::{self, J, JMut, Value};
use vr_core::{jsre, obj};

pub const RING_CAP: usize = 50;
const DAY_MS: i64 = 86_400_000;

fn num(v: &Value) -> f64 {
    v.num().unwrap_or(0.0)
}

/// `a || b || 0`
fn first(t: &Value, keys: &[&str]) -> f64 {
    keys.iter().map(|k| t.g(k)).find(|v| v.t()).map_or(0.0, js::to_number)
}

fn first_raw(t: &Value, keys: &[&str]) -> Value {
    keys.iter().map(|k| t.g(k)).find(|v| v.t()).cloned().unwrap_or(0.into())
}

const PROMPT: [&str; 2] = ["prompt_tokens", "input_tokens"];
const COMPLETION: [&str; 2] = ["completion_tokens", "output_tokens"];
const CACHED: [&str; 2] = ["cached_tokens", "cache_read_input_tokens"];

fn mask(key: &Value) -> Value {
    let Some(k) = key.nes() else { return Value::Null };
    let t = js::trim(k);
    if js::len(t) <= 12 {
        return format!("{}***", js::head(t, 1)).into();
    }
    format!("{}***{}", js::head(t, 8), js::slice(t, -4, None)).into()
}

fn day_key(d: &impl Datelike) -> String {
    format!("{}-{:02}-{:02}", d.year(), d.month(), d.day())
}

fn local_day(timestamp: &Value) -> String {
    day_key(&js::local(js::date_value(timestamp).unwrap_or(0)))
}

#[derive(Clone, Copy, Default)]
struct Amounts {
    prompt: f64,
    completion: f64,
    cached: f64,
    cost: f64,
}

/// Adds to `target[key]`, creating the counter on first use.
fn count(target: &mut Value, key: &str, requests: f64, a: Amounts, create: impl FnOnce() -> Value) {
    if !target.g(key).t() {
        let mut c = obj! { "requests": 0, "promptTokens": 0, "completionTokens": 0, "cachedTokens": 0, "cost": 0 };
        for (k, v) in create().as_object().into_iter().flatten() {
            c.set(k, v.clone());
        }
        target.set(key, c);
    }
    let Some(c) = target.gm(key) else { return };
    for (k, v) in [
        ("requests", requests),
        ("promptTokens", a.prompt),
        ("completionTokens", a.completion),
        ("cachedTokens", a.cached),
        ("cost", a.cost),
    ] {
        c.set(k, js::n(num(c.g(k)) + v));
    }
}

fn text(v: &Value) -> String {
    js::to_string(v)
}

/// `aggregateEntryToDay(day, entry)`
fn aggregate(day: &mut Value, entry: &Value) {
    let t = entry.g("tokens");
    let a = Amounts {
        prompt: first(t, &PROMPT),
        completion: first(t, &COMPLETION),
        cached: first(t, &CACHED),
        cost: num(entry.g("cost")),
    };
    for (k, v) in [
        ("requests", 1.0),
        ("promptTokens", a.prompt),
        ("completionTokens", a.completion),
        ("cachedTokens", a.cached),
        ("cost", a.cost),
    ] {
        day.set(k, js::n(num(day.g(k)) + v));
    }
    for k in ["byProvider", "byModel", "byAccount", "byApiKey", "byEndpoint"] {
        if !day.g(k).t() {
            day.set(k, js::empty());
        }
    }
    let (provider, model) = (entry.g("provider"), entry.opt("model"));
    let mut meta = |table: &str, key: &str, fields: Vec<(&str, Option<Value>)>| {
        let Some(target) = day.gm(table) else { return };
        count(target, key, 1.0, a, js::empty);
        if let Some(c) = target.gm(key) {
            for (k, v) in fields {
                c.set_opt(k, v);
            }
        }
    };
    let raw = || ("rawModel", model.cloned());
    let by = || ("provider", entry.opt("provider").cloned());
    let model_name = js::opt_to_string(model);
    if provider.t() {
        meta("byProvider", &text(provider), vec![]);
    }
    let model_key = if provider.t() { format!("{model_name}|{}", text(provider)) } else { model_name.clone() };
    meta("byModel", &model_key, vec![raw(), by()]);
    if entry.g("connectionId").t() {
        meta("byAccount", &text(entry.g("connectionId")), vec![raw(), by()]);
    }
    let known = if provider.t() { text(provider) } else { "unknown".into() };
    let api_key = entry.g("apiKey").nes().unwrap_or("local-no-key");
    let own_key = js::or(entry.g("apiKey"), &js::NULL).clone();
    meta("byApiKey", &format!("{api_key}|{model_name}|{known}"), vec![raw(), by(), ("apiKey", Some(own_key))]);
    let endpoint = js::or(entry.g("endpoint"), &"Unknown".into()).clone();
    meta(
        "byEndpoint",
        &format!("{}|{model_name}|{known}", text(&endpoint)),
        vec![("endpoint", Some(endpoint)), raw(), by()],
    );
}

/// `saveRequestUsage(entry)`: fills in timestamp and cost, `true` when a new row was written.
pub fn save(db: &Db, entry: &mut Value) -> Result<bool> {
    if !entry.g("timestamp").t() {
        entry.set("timestamp", js::iso_now());
    }
    let cost = pricing::cost(db, entry.g("provider"), entry.g("model"), entry.g("tokens"));
    entry.set("cost", js::n(cost));
    let tokens = if entry.g("tokens").t() { entry.g("tokens").clone() } else { js::empty() };
    let (prompt, completion) = (first_raw(&tokens, &PROMPT), first_raw(&tokens, &COMPLETION));
    let or_null = |k: &str| js::or(entry.g(k), &js::NULL).clone();
    db.write(|c| {
        let ts = entry.g("timestamp").clone();
        let existing = c.get(
            "SELECT id, endpoint FROM usageHistory
         WHERE timestamp = ?
           AND COALESCE(provider, '') = COALESCE(?, '')
           AND COALESCE(model, '') = COALESCE(?, '')
           AND COALESCE(connectionId, '') = COALESCE(?, '')
           AND COALESCE(apiKey, '') = COALESCE(?, '')
           AND promptTokens = ?
           AND completionTokens = ?
         ORDER BY id DESC LIMIT 1",
            &[
                ts.clone(),
                or_null("provider"),
                or_null("model"),
                or_null("connectionId"),
                or_null("apiKey"),
                prompt.clone(),
                completion.clone(),
            ],
        )?;
        if let Some(row) = existing {
            if !row.g("endpoint").t() && entry.g("endpoint").t() {
                c.run("UPDATE usageHistory SET endpoint = ? WHERE id = ?", &[entry.g("endpoint").clone(), row.g("id").clone()])?;
            }
            return Ok(false);
        }
        c.run(
            "INSERT INTO usageHistory(timestamp, provider, model, connectionId, apiKey, endpoint, promptTokens, completionTokens, cost, status, tokens, meta) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                ts.clone(),
                or_null("provider"),
                or_null("model"),
                or_null("connectionId"),
                or_null("apiKey"),
                or_null("endpoint"),
                prompt,
                completion,
                js::or(entry.g("cost"), &0.into()).clone(),
                js::or(entry.g("status"), &"ok".into()).clone(),
                js::stringify(&tokens).into(),
                "{}".into(),
            ],
        )?;
        let key = local_day(&ts);
        let row = c.get("SELECT data FROM usageDaily WHERE dateKey = ?", &[key.clone().into()])?;
        let mut day = match row {
            Some(r) => json(r.g("data"), js::empty()),
            None => obj! {
                "requests": 0, "promptTokens": 0, "completionTokens": 0, "cost": 0,
                "byProvider": js::empty(), "byModel": js::empty(), "byAccount": js::empty(),
                "byApiKey": js::empty(), "byEndpoint": js::empty(),
            },
        };
        aggregate(&mut day, entry);
        c.run(
            "INSERT INTO usageDaily(dateKey, data) VALUES(?, ?) ON CONFLICT(dateKey) DO UPDATE SET data = excluded.data",
            &[key.into(), js::stringify(&day).into()],
        )?;
        let total = c.meta("totalRequestsLifetime")?.map_or(Some(0.0), |v| js::parse_int(&v)).unwrap_or(f64::NAN) + 1.0;
        c.set_meta("totalRequestsLifetime", &js::num_to_string(total))?;
        Ok(true)
    })
}

/// The last requests, oldest first (`ensureRingInitialized`).
pub fn latest(db: &Db) -> Result<Vec<Value>> {
    let rows = db.read(|c| {
        c.all(
            "SELECT timestamp, provider, model, connectionId, apiKey, endpoint, cost, status, tokens FROM usageHistory ORDER BY id DESC LIMIT ?",
            &[(RING_CAP as i64).into()],
        )
    })?;
    Ok(rows
        .into_iter()
        .rev()
        .map(|mut r| {
            let tokens = json(r.g("tokens"), js::empty());
            r.set("tokens", tokens);
            r
        })
        .collect())
}

/// Requests worth showing, without repeats inside the same minute.
fn distinct(items: impl Iterator<Item = Value>) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    items
        .filter(|e| {
            if num(e.g("promptTokens")) == 0.0 && num(e.g("completionTokens")) == 0.0 {
                return false;
            }
            let minute = js::head(e.g("timestamp").s(), 16);
            seen.insert(format!(
                "{}|{}|{}|{}|{minute}",
                text(e.g("model")),
                text(e.g("provider")),
                text(e.g("promptTokens")),
                text(e.g("completionTokens")),
            ))
        })
        .take(20)
        .collect()
}

/// `recentRequests` of the live view, from the in-memory ring.
pub fn recent(ring: &[Value]) -> Vec<Value> {
    let mut items: Vec<&Value> = ring.iter().collect();
    items.sort_by_key(|e| std::cmp::Reverse(js::date_value(e.g("timestamp")).unwrap_or(0)));
    distinct(items.into_iter().map(|e| {
        let t = e.g("tokens");
        obj! {
            "timestamp": e.g("timestamp").clone(),
            "model": e.g("model").clone(),
            "provider": js::or(e.g("provider"), &"".into()).clone(),
            "promptTokens": first_raw(t, &PROMPT),
            "completionTokens": first_raw(t, &COMPLETION),
            "status": js::or(e.g("status"), &"ok".into()).clone(),
        }
    }))
}

/// Connection id → label (`name || email || id`).
pub fn account_names(db: &Db) -> Value {
    let mut out = js::empty();
    for c in connections::list(db, None, None).unwrap_or_default() {
        let label = js::or(js::or(c.g("name"), c.g("email")), c.g("id")).clone();
        out.set(c.g("id").s(), label);
    }
    out
}

fn account_label(names: &Value, id: &str) -> Value {
    if names.g(id).t() { names.g(id).clone() } else { format!("Account {}...", js::head(id, 8)).into() }
}

/// `activeRequests` from `{ connection: { "model (provider)": count } }`.
pub fn active(by_account: &Value, names: &Value, label_no_auth: bool) -> Vec<Value> {
    let mut out = Vec::new();
    for (id, models) in by_account.as_object().into_iter().flatten() {
        for (key, n) in models.as_object().into_iter().flatten() {
            if num(n) <= 0.0 {
                continue;
            }
            let account =
                if label_no_auth && id == "no-auth" { "Free / No Auth".into() } else { account_label(names, id) };
            let m = jsre!(r"^(.*) \((.*)\)$").exec(key);
            out.push(obj! {
                "model": m.as_ref().map_or(key.as_str(), |m| m.get(key, 1)),
                "provider": m.as_ref().map_or("unknown", |m| m.get(key, 2)),
                "account": account,
                "count": n.clone(),
            });
        }
    }
    out
}

/// `getUsageHistory(filter)`
pub fn history(db: &Db, filter: &Value) -> Result<Vec<Value>> {
    let mut sql = String::from(
        "SELECT timestamp, provider, model, connectionId, apiKey, endpoint, cost, status, tokens FROM usageHistory ",
    );
    let mut params: Vec<Value> = Vec::new();
    for (key, clause) in
        [("provider", "provider = ?"), ("model", "model = ?"), ("startDate", "timestamp >= ?"), ("endDate", "timestamp <= ?")]
    {
        let v = filter.g(key);
        if !v.t() {
            continue;
        }
        sql.push_str(if params.is_empty() { "WHERE " } else { " AND " });
        sql.push_str(clause);
        params.push(if key.ends_with("Date") {
            js::iso(js::date_value(v).ok_or("Invalid time value")?).into()
        } else {
            v.clone()
        });
    }
    sql.push_str(" ORDER BY id ASC");
    let rows = db.read(|c| c.all(&sql, &params))?;
    Ok(rows
        .iter()
        .map(|r| {
            obj! {
                "timestamp": r.g("timestamp").clone(),
                "provider": r.g("provider").clone(),
                "model": r.g("model").clone(),
                "connectionId": r.g("connectionId").clone(),
                "apiKeyMasked": mask(r.g("apiKey")),
                "endpoint": r.g("endpoint").clone(),
                "cost": r.g("cost").clone(),
                "status": r.g("status").clone(),
                "tokens": json(r.g("tokens"), js::empty()),
            }
        })
        .collect())
}

fn days_in_range(db: &Db, max_days: Option<i64>) -> Result<Vec<Value>> {
    db.read(|c| match max_days {
        None => c.all("SELECT dateKey, data FROM usageDaily", &[]),
        Some(n) => {
            let cutoff = js::local(js::now_ms()).date_naive() - chrono::Duration::days(n - 1);
            c.all("SELECT dateKey, data FROM usageDaily WHERE dateKey >= ?", &[day_key(&cutoff).into()])
        }
    })
}

/// Raises `target[key].lastUsed` when `ts` is later.
fn touch(target: &mut Value, key: &str, ts: &Value) {
    let Some(c) = target.gm(key) else { return };
    if let (Some(a), Some(b)) = (js::date_value(ts), js::date_value(c.g("lastUsed"))) {
        if a > b {
            c.set("lastUsed", ts.clone());
        }
    }
}

struct Names {
    accounts: Value,
    nodes: Value,
    keys: Value,
}

impl Names {
    fn load(db: &Db) -> Names {
        let mut n = Names { accounts: account_names(db), nodes: js::empty(), keys: js::empty() };
        for x in nodes::list(db, None).unwrap_or_default() {
            if x.g("id").t() && x.g("name").t() {
                n.nodes.set(x.g("id").s(), x.g("name").clone());
            }
        }
        for k in keys::list(db).unwrap_or_default() {
            if let Some(key) = k.g("key").nes() {
                n.keys.set(js::trim(key), k.g("name").clone());
            }
        }
        n
    }

    fn provider(&self, id: &Value) -> Value {
        let named = id.as_str().map_or(&js::NULL, |s| self.nodes.g(s));
        if named.t() { named.clone() } else { id.clone() }
    }
}

/// `getUsageStats(period)`; the live fields are filled from the caller's pending table.
pub fn stats(db: &Db, period: &str, pending: &Value, error_provider: &str) -> Result<Value> {
    let names = Names::load(db);
    let rows = db.read(|c| {
        c.all("SELECT timestamp, provider, model, tokens, status FROM usageHistory ORDER BY id DESC LIMIT 100", &[])
    })?;
    let recent = distinct(rows.iter().map(|r| {
        let t = json(r.g("tokens"), js::empty());
        obj! {
            "timestamp": r.g("timestamp").clone(),
            "model": r.g("model").clone(),
            "provider": js::or(r.g("provider"), &"".into()).clone(),
            "promptTokens": first_raw(&t, &PROMPT),
            "completionTokens": first_raw(&t, &COMPLETION),
            "cachedTokens": first_raw(&t, &CACHED),
            "status": js::or(r.g("status"), &"ok".into()).clone(),
        }
    }));

    let now = js::now_ms();
    let minute = now.div_euclid(60_000) * 60_000;
    let mut buckets = [(0.0, 0.0, 0.0, 0.0); 10];
    let from = minute - 9 * 60_000;
    let rows = db.read(|c| {
        c.all(
            "SELECT timestamp, promptTokens, completionTokens, cost FROM usageHistory WHERE timestamp >= ? AND timestamp <= ?",
            &[js::iso(from).into(), js::iso(now).into()],
        )
    })?;
    for r in &rows {
        let Some(t) = js::date_value(r.g("timestamp")) else { continue };
        let i = (t.div_euclid(60_000) * 60_000 - from) / 60_000;
        if let Some(b) = usize::try_from(i).ok().and_then(|i| buckets.get_mut(i)) {
            b.0 += 1.0;
            b.1 += num(r.g("promptTokens"));
            b.2 += num(r.g("completionTokens"));
            b.3 += num(r.g("cost"));
        }
    }
    let last10: Vec<Value> = buckets
        .iter()
        .map(|b| obj! { "requests": js::n(b.0), "promptTokens": js::n(b.1), "completionTokens": js::n(b.2), "cost": js::n(b.3) })
        .collect();

    let mut total = Amounts::default();
    let mut t = Tables::default();
    if period != "24h" && period != "today" {
        daily(db, period, &names, &mut total, &mut t)?;
    } else {
        let cutoff = if period == "today" {
            js::local_midnight(js::local(now).date_naive())
        } else {
            now - DAY_MS
        };
        direct(db, cutoff, &names, &mut total, &mut t)?;
    }
    let requests: f64 = t.provider.as_object().into_iter().flatten().map(|(_, p)| num(p.g("requests"))).sum();
    Ok(obj! {
        "totalRequests": js::n(requests),
        "totalPromptTokens": js::n(total.prompt),
        "totalCompletionTokens": js::n(total.completion),
        "totalCachedTokens": js::n(total.cached),
        "totalCost": js::n(total.cost),
        "byProvider": t.provider,
        "byModel": t.model,
        "byAccount": t.account,
        "byApiKey": t.key,
        "byEndpoint": t.endpoint,
        "last10Minutes": last10,
        "pending": pending.clone(),
        "activeRequests": active(pending.g("byAccount"), &names.accounts, false),
        "recentRequests": recent,
        "errorProvider": error_provider,
    })
}

struct Tables {
    provider: Value,
    model: Value,
    account: Value,
    key: Value,
    endpoint: Value,
}

impl Default for Tables {
    fn default() -> Self {
        Tables { provider: js::empty(), model: js::empty(), account: js::empty(), key: js::empty(), endpoint: js::empty() }
    }
}

fn amounts(v: &Value) -> (f64, Amounts) {
    (
        num(v.g("requests")),
        Amounts {
            prompt: num(v.g("promptTokens")),
            completion: num(v.g("completionTokens")),
            cached: num(v.g("cachedTokens")),
            cost: num(v.g("cost")),
        },
    )
}

/// Adds one daily counter and moves its `lastUsed` (a date) forward.
fn add_day(target: &mut Value, key: &str, from: &Value, day: &str, create: impl FnOnce() -> Value) {
    let (n, a) = amounts(from);
    count(target, key, n, a, create);
    if let Some(c) = target.gm(key) {
        if js::cmp(day, c.g("lastUsed").s()).is_gt() {
            c.set("lastUsed", day);
        }
    }
}

fn daily(db: &Db, period: &str, names: &Names, total: &mut Amounts, t: &mut Tables) -> Result<()> {
    let max_days = match period {
        "7d" => Some(7),
        "30d" => Some(30),
        "60d" => Some(60),
        _ => None,
    };
    let some = |v: &Value, fallback: &str| if v.t() { v.clone() } else { fallback.into() };
    for row in days_in_range(db, max_days)? {
        let key = row.g("dateKey").s();
        let day = json(row.g("data"), js::empty());
        let (_, a) = amounts(&day);
        total.prompt += a.prompt;
        total.completion += a.completion;
        total.cached += a.cached;
        total.cost += a.cost;
        let table = |k: &str| day.g(k).as_object().into_iter().flatten().collect::<Vec<_>>();
        for (id, p) in table("byProvider") {
            let (n, a) = amounts(p);
            count(&mut t.provider, id, n, a, js::empty);
        }
        for (id, m) in table("byModel") {
            let mut parts = id.split('|');
            let model = some(m.g("rawModel"), parts.next().unwrap_or(""));
            let provider = some(m.g("provider"), parts.next().unwrap_or(""));
            let k = if provider.t() { format!("{} ({})", text(&model), text(&provider)) } else { text(&model) };
            add_day(&mut t.model, &k, m, key, || {
                obj! { "rawModel": model.clone(), "provider": names.provider(&provider), "lastUsed": key }
            });
        }
        for (id, x) in table("byAccount") {
            let account = account_label(&names.accounts, id);
            let (model, provider) = (some(x.g("rawModel"), ""), some(x.g("provider"), ""));
            let k = format!("{} ({} - {})", text(&model), text(&provider), text(&account));
            add_day(&mut t.account, &k, x, key, || {
                obj! {
                    "rawModel": model.clone(), "provider": names.provider(&provider), "connectionId": id.as_str(),
                    "accountName": account.clone(), "lastUsed": key,
                }
            });
        }
        for (id, x) in table("byApiKey") {
            let (model, provider) = (some(x.g("rawModel"), ""), some(x.g("provider"), ""));
            add_day(&mut t.key, id, x, key, || {
                let raw = x.g("apiKey").nes().map(js::trim);
                let masked = raw.map_or(Value::Null, |k| mask(&k.into()));
                let named = raw.map_or(&js::NULL, |k| names.keys.g(k));
                let label = match raw {
                    _ if named.t() => named.clone(),
                    Some(k) if !k.is_empty() => {
                        if masked.t() { masked.clone() } else { format!("{}...", js::head(k, 8)).into() }
                    }
                    _ => "Local (No API Key)".into(),
                };
                obj! {
                    "rawModel": model.clone(), "provider": names.provider(&provider), "apiKeyMasked": masked.clone(),
                    "keyName": label, "apiKeyKey": some(&masked, "local-no-key"), "lastUsed": key,
                }
            });
        }
        for (id, x) in table("byEndpoint") {
            let mut endpoint = some(x.g("endpoint"), id.split('|').next().unwrap_or(""));
            if !endpoint.t() {
                endpoint = "Unknown".into();
            }
            let (model, provider) = (some(x.g("rawModel"), ""), some(x.g("provider"), ""));
            add_day(&mut t.endpoint, id, x, key, || {
                obj! {
                    "endpoint": endpoint.clone(), "rawModel": model.clone(), "provider": names.provider(&provider),
                    "lastUsed": key,
                }
            });
        }
    }
    // Days only carry a date; the last two days get their real time from the history.
    let now = js::now_ms();
    let cutoff = max_days.map_or(0, |d| now - d * DAY_MS).max(now - 2 * DAY_MS);
    let rows = db.read(|c| {
        c.all(
            "SELECT timestamp, provider, model, connectionId, apiKey, endpoint FROM usageHistory WHERE timestamp >= ?",
            &[js::iso(cutoff).into()],
        )
    })?;
    for e in &rows {
        let ts = e.g("timestamp");
        let (model, provider) = (text(e.g("model")), e.g("provider"));
        let known = if provider.t() { text(provider) } else { "unknown".into() };
        let k = if provider.t() { format!("{model} ({known})") } else { model.clone() };
        touch(&mut t.model, &k, ts);
        if let Some(id) = e.g("connectionId").nes() {
            let account = account_label(&names.accounts, id);
            touch(&mut t.account, &format!("{model} ({} - {})", text(provider), text(&account)), ts);
        }
        let k = match e.g("apiKey").nes() {
            Some(_) => format!("{}|{model}|{known}", text(&mask(e.g("apiKey")))),
            None => "local-no-key".into(),
        };
        touch(&mut t.key, &k, ts);
        let endpoint = some(e.g("endpoint"), "Unknown");
        touch(&mut t.endpoint, &format!("{}|{model}|{known}", text(&endpoint)), ts);
    }
    Ok(())
}

fn direct(db: &Db, cutoff: i64, names: &Names, total: &mut Amounts, t: &mut Tables) -> Result<()> {
    let rows = db.read(|c| {
        c.all(
            "SELECT timestamp, provider, model, connectionId, apiKey, endpoint, promptTokens, completionTokens, cost, tokens FROM usageHistory WHERE timestamp >= ?",
            &[js::iso(cutoff).into()],
        )
    })?;
    for r in &rows {
        let tokens = json(r.g("tokens"), js::empty());
        let pick = |keys: &[&str], column: &str| {
            let v = first(&tokens, keys);
            if v != 0.0 { v } else { num(r.g(column)) }
        };
        let a = Amounts {
            prompt: pick(&PROMPT, "promptTokens"),
            completion: pick(&COMPLETION, "completionTokens"),
            cached: first(&tokens, &CACHED),
            cost: num(r.g("cost")),
        };
        let (raw, provider, ts) = (r.g("model"), r.g("provider"), r.g("timestamp"));
        let (model, by) = (text(raw), names.provider(provider));
        let known = if provider.t() { text(provider) } else { "unknown".into() };
        total.prompt += a.prompt;
        total.completion += a.completion;
        total.cached += a.cached;
        total.cost += a.cost;
        count(&mut t.provider, &text(provider), 1.0, a, js::empty);

        let k = if provider.t() { format!("{model} ({known})") } else { model.clone() };
        let base = || obj! { "rawModel": raw.clone(), "provider": by.clone() };
        let with = |mut v: Value, more: Vec<(&str, Value)>| {
            for (k, x) in more {
                v.set(k, x);
            }
            v.set("lastUsed", ts.clone());
            v
        };
        count(&mut t.model, &k, 1.0, a, || with(base(), vec![]));
        touch(&mut t.model, &k, ts);
        if let Some(id) = r.g("connectionId").nes() {
            let account = account_label(&names.accounts, id);
            let k = format!("{model} ({} - {})", text(provider), text(&account));
            count(&mut t.account, &k, 1.0, a, || {
                with(base(), vec![("connectionId", id.into()), ("accountName", account.clone())])
            });
            touch(&mut t.account, &k, ts);
        }
        let (k, masked, label) = match r.g("apiKey").nes() {
            Some(raw_key) => {
                let trimmed = js::trim(raw_key);
                let masked = mask(&trimmed.into());
                let named = names.keys.g(trimmed);
                let label = if named.t() {
                    named.clone()
                } else if masked.t() {
                    masked.clone()
                } else {
                    format!("{}...", js::head(raw_key, 8)).into()
                };
                (format!("{}|{model}|{known}", text(&masked)), masked, label)
            }
            None => ("local-no-key".to_string(), Value::Null, "Local (No API Key)".into()),
        };
        count(&mut t.key, &k, 1.0, a, || {
            let id = if r.g("apiKey").nes().is_some() { masked.clone() } else { "local-no-key".into() };
            with(base(), vec![("apiKeyMasked", masked.clone()), ("keyName", label), ("apiKeyKey", id)])
        });
        touch(&mut t.key, &k, ts);
        let endpoint = js::or(r.g("endpoint"), &"Unknown".into()).clone();
        let k = format!("{}|{model}|{known}", text(&endpoint));
        count(&mut t.endpoint, &k, 1.0, a, || {
            with(obj! { "endpoint": endpoint, "rawModel": raw.clone(), "provider": by.clone() }, vec![])
        });
        touch(&mut t.endpoint, &k, ts);
    }
    Ok(())
}

/// `getChartData(period)`
pub fn chart(db: &Db, period: &str) -> Result<Vec<Value>> {
    let now = js::now_ms();
    let point = |label: String, b: (f64, f64, f64)| {
        obj! { "label": label, "tokens": js::n(b.0), "cost": js::n(b.1), "requests": js::n(b.2) }
    };
    if period == "today" || period == "24h" {
        const HOUR: i64 = 3_600_000;
        let today = period == "today";
        let start = if today { js::local_midnight(js::local(now).date_naive()) } else { now - 24 * HOUR };
        let rows = db.read(|c| {
            c.all(
                "SELECT timestamp, promptTokens, completionTokens, cost FROM usageHistory WHERE timestamp >= ?",
                &[js::iso(start).into()],
            )
        })?;
        let mut buckets = [(0.0, 0.0, 0.0); 24];
        for r in &rows {
            let Some(t) = js::date_value(r.g("timestamp")) else { continue };
            if t < start || (today && t >= start + 24 * HOUR) || (!today && t > now) {
                continue;
            }
            let b = &mut buckets[(((t - start) / HOUR) as usize).min(23)];
            b.0 += num(r.g("promptTokens")) + num(r.g("completionTokens"));
            b.1 += num(r.g("cost"));
            b.2 += 1.0;
        }
        return Ok(buckets
            .iter()
            .enumerate()
            .map(|(i, b)| point(js::local(start + i as i64 * HOUR).format("%H:%M").to_string(), *b))
            .collect());
    }
    let days = match period {
        "7d" => 7,
        "30d" => 30,
        _ => 60,
    };
    let rows = days_in_range(db, (period != "all").then_some(days))?;
    let data: std::collections::BTreeMap<&str, Value> =
        rows.iter().map(|r| (r.g("dateKey").s(), json(r.g("data"), js::empty()))).collect();
    let today = js::local(now).date_naive();
    let start = if period == "all" {
        let Some(first) = data.keys().next() else { return Ok(vec![]) };
        match chrono::NaiveDate::parse_from_str(first, "%Y-%m-%d") {
            Ok(d) => d,
            Err(_) => return Ok(vec![]),
        }
    } else {
        today - chrono::Duration::days(days - 1)
    };
    let span = (today - start).num_days().max(0) + 1;
    Ok((0..span)
        .map(|i| {
            let d = start + chrono::Duration::days(i);
            let day = data.get(day_key(&d).as_str()).unwrap_or(&js::NULL);
            let label = d.format("%b %-d").to_string();
            point(label, (num(day.g("promptTokens")) + num(day.g("completionTokens")), num(day.g("cost")), num(day.g("requests"))))
        })
        .collect())
}

/// `getRecentLogs(limit)`
pub fn log_lines(db: &Db, limit: i64) -> Result<Vec<String>> {
    let rows = db.read(|c| {
        c.all(
            "SELECT timestamp, provider, model, connectionId, promptTokens, completionTokens, status, tokens FROM usageHistory ORDER BY id DESC LIMIT ?",
            &[limit.into()],
        )
    })?;
    if rows.is_empty() {
        return Ok(vec![]);
    }
    let mut names = js::empty();
    for c in connections::list(db, None, None).unwrap_or_default() {
        names.set(c.g("id").s(), js::or(js::or(c.g("name"), c.g("email")), &"".into()).clone());
    }
    let dash = |v: &Value| if v.is_null() { "-".to_string() } else { text(v) };
    Ok(rows
        .iter()
        .map(|r| {
            let ts = js::date_value(r.g("timestamp"))
                .map_or("NaN-NaN-NaN NaN:NaN:NaN".into(), |t| js::local(t).format("%d-%m-%Y %H:%M:%S").to_string());
            let id = r.g("connectionId").s();
            let account = match names.g(id) {
                v if v.t() => text(v),
                _ if !id.is_empty() => js::head(id, 8).into_owned(),
                _ => "-".into(),
            };
            let tokens = json(r.g("tokens"), js::empty());
            let sent = js::nullish(r.g("promptTokens"), tokens.g("prompt_tokens"));
            let got = js::nullish(r.g("completionTokens"), tokens.g("completion_tokens"));
            let or_dash = |v: &Value| if v.t() { text(v) } else { "-".into() };
            let provider = r.g("provider").nes().map_or("-".into(), |p| p.to_uppercase());
            format!(
                "{ts} | {} | {provider} | {account} | {} | {} | {}",
                or_dash(r.g("model")),
                dash(sent),
                dash(got),
                or_dash(r.g("status"))
            )
        })
        .collect())
}
