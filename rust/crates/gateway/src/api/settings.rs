//! `/api/settings`: reading only. Changes go to Node, which keeps passwords and
//! applies some settings to itself.

use super::{ok, Answer, Ask};
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;
use vr_store::settings;

pub fn show(ask: &Ask) -> Answer {
    let all = settings::get(&ask.app.db)?;
    let mut out = js::omit(&all, &["password", "oidcClientSecret"]);
    out.set("oidcConfigured", ["oidcIssuerUrl", "oidcClientId", "oidcClientSecret"].iter().all(|k| all.g(k).t()));
    let on = |name: &str| js::env(name).as_deref() == Some("true");
    out.set("enableRequestLogs", on("ENABLE_REQUEST_LOGS"));
    out.set("enableTranslator", on("ENABLE_TRANSLATOR"));
    out.set("hasPassword", all.g("password").t());
    let mut reply = ok(&out)?;
    reply.headers.push(("cache-control".into(), "no-store".into()));
    Ok(reply)
}
/// What the login page has to know.
pub fn require_login(ask: &Ask) -> Answer {
    let all = settings::get(&ask.app.db)?;
    let on = |key: &str| all.g(key) != &Value::Bool(false);
    let address = |key: &str| js::or(all.g(key), &"".into()).clone();
    ok(&obj! {
        "requireLogin": on("requireLogin"), "tunnelDashboardAccess": on("tunnelDashboardAccess"),
        "tunnelUrl": address("tunnelUrl"), "tailscaleUrl": address("tailscaleUrl"),
    })
}
