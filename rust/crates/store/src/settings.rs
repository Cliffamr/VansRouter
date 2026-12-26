//! Port of `repos/settingsRepo.js`.

use crate::{json, Conn, Db, Result};
use std::sync::Arc;
use vr_core::js::{self, Value, J};
use vr_core::obj;

const TTL_MS: i64 = 5_000;
const REVISION: &str = "settings_revision";

pub(crate) struct Cached {
    value: Arc<Value>,
    revision: f64,
    at: i64,
}

fn defaults() -> Value {
    obj! {
        "cloudEnabled": false,
        "tunnelEnabled": false,
        "tunnelUrl": "",
        "tunnelProvider": "cloudflare",
        "tailscaleEnabled": false,
        "tailscaleUrl": "",
        "stickyRoundRobinLimit": 3,
        "providerStrategies": js::empty(),
        "comboStrategy": "fallback",
        "comboStickyRoundRobinLimit": 1,
        "comboStrategies": js::empty(),
        "requireLogin": true,
        "requireApiKey": js::env("REQUIRE_API_KEY").as_deref() == Some("true"),
        "allowRemoteNoApiKey": false,
        "tunnelDashboardAccess": true,
        "authMode": "password",
        "oidcIssuerUrl": "",
        "oidcClientId": "",
        "oidcClientSecret": "",
        "oidcScopes": "openid profile email",
        "oidcLoginLabel": "Sign in with OIDC",
        "enableObservability": true,
        "observabilityMaxRecords": 1000,
        "observabilityBatchSize": 20,
        "observabilityFlushIntervalMs": 5000,
        "observabilityMaxJsonSize": 5,
        "outboundProxyEnabled": false,
        "outboundProxyUrl": "",
        "outboundNoProxy": "",
        "mitmRouterBaseUrl": "http://localhost:20128",
        "dnsToolEnabled": js::empty(),
        "rtkEnabled": true,
        "headroomEnabled": false,
        "headroomUrl": js::env("HEADROOM_URL").filter(|s| !s.is_empty()).unwrap_or_else(|| "http://localhost:8787".into()),
        "headroomCompressUserMessages": false,
        "headroomTimeoutMs": 3000,
        "cavemanEnabled": false,
        "cavemanLevel": "full",
        "ponytailEnabled": false,
        "ponytailLevel": "full",
        "customPromptEnabled": false,
        "customPrompt": "",
    }
}

pub(crate) fn raw(c: &Conn) -> Result<Value> {
    let row = c.get("SELECT data FROM settings WHERE id = 1", &[])?;
    Ok(row.map_or_else(js::empty, |r| json(r.g("data"), js::empty())))
}

fn revision(c: &Conn) -> Result<f64> {
    Ok(c.meta(REVISION)?.map_or(0.0, |v| js::str_to_number(&v)))
}

pub(crate) fn bump(c: &Conn) -> Result<()> {
    c.set_meta(REVISION, &js::num_to_string(revision(c)? + 1.0))
}

/// Settings with defaults filled in. Node bumps a revision on every change, so an edit in
/// the dashboard is seen by the next request here too.
pub fn get(db: &Db) -> Result<Arc<Value>> {
    let now = js::now_ms();
    db.read(|c| {
        let rev = revision(c)?;
        if let Some(hit) = &*db.settings.lock().unwrap() {
            if hit.revision == rev && now - hit.at < TTL_MS {
                return Ok(hit.value.clone());
            }
        }
        let value = Arc::new(js::spread(&defaults(), &raw(c)?));
        *db.settings.lock().unwrap() = Some(Cached { value: value.clone(), revision: rev, at: now });
        Ok(value)
    })
}

pub fn update(db: &Db, updates: &Value) -> Result<Value> {
    let next = db.write(|c| {
        let next = js::spread(&raw(c)?, updates);
        bump(c)?;
        c.run(
            "INSERT INTO settings(id, data) VALUES(1, ?) ON CONFLICT(id) DO UPDATE SET data = excluded.data",
            &[js::stringify(&next).into()],
        )?;
        Ok(next)
    })?;
    *db.settings.lock().unwrap() = None;
    Ok(js::spread(&defaults(), &next))
}

/// `settings.x !== false && settings.x !== 0`: features that are on unless switched off.
pub fn on_by_default(settings: &Value, key: &str) -> bool {
    let v = settings.g(key);
    v != &Value::Bool(false) && v.num() != Some(0.0)
}

