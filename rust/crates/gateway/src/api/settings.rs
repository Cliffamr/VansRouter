//! `/api/settings`

use super::{login, ok, refuse, Answer, Ask, Stop};
use crate::guard;
use crate::reply::Reply;
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;
use vr_store::{backup, settings};

pub fn show(ask: &Ask) -> Answer {
    let all = settings::get(&ask.app.db)?;
    let mut out = without_secrets(&all);
    let on = |name: &str| js::env(name).as_deref() == Some("true");
    out.set("enableRequestLogs", on("ENABLE_REQUEST_LOGS"));
    out.set("enableTranslator", on("ENABLE_TRANSLATOR"));
    out.set("hasPassword", all.g("password").t());
    unstored(Reply::plain(200, &out))
}
fn unstored(mut reply: Reply) -> Answer {
    reply.headers.push(("cache-control".into(), "no-store".into()));
    Ok(reply)
}
fn without_secrets(all: &Value) -> Value {
    let mut out = js::omit(all, &["password", "oidcClientSecret"]);
    out.set("oidcConfigured", ["oidcIssuerUrl", "oidcClientId", "oidcClientSecret"].iter().all(|k| all.g(k).t()));
    out
}

pub fn change(ask: &Ask) -> Answer {
    let mut body = js::omit(&ask.body, &["password", "mitmSudoEncrypted"]);
    let sent = |key: &str| match ask.body.g(key) {
        v if !v.t() => Ok(""),
        Value::String(s) => Ok(&**s),
        _ => Err(Stop::Node),
    };
    // Somebody who has to choose a password may do nothing else before.
    if guard::session(ask.app, &ask.headers).is_none() && guard::may_change_password(ask.app, &ask.headers) {
        let keys: Vec<&String> = body.as_object().into_iter().flat_map(|b| b.keys()).collect();
        if keys.is_empty() || !keys.iter().all(|k| matches!(k.as_str(), "newPassword" | "currentPassword")) || !ask.body.g("currentPassword").t() {
            return unstored(Reply::plain(403, &obj! { "error": "Password change required: set only newPassword and currentPassword" }));
        }
        if login::initial().is_none_or(|p| ask.body.g("currentPassword") != &*p) {
            return unstored(Reply::plain(401, &obj! { "error": "Invalid current password" }));
        }
    }
    if ask.body.g("newPassword").t() {
        let new = ask.body.g("newPassword").s();
        if !login::is_strong(new) {
            return refuse(400, login::WEAK);
        }
        let (stored, current) = (settings::get(&ask.app.db)?.g("password").clone(), sent("currentPassword")?);
        let is_right = if stored.t() {
            if current.is_empty() {
                return refuse(400, "Current password required");
            }
            login::matches(current, stored.s())
        } else {
            current.is_empty() || current == "123456"
        };
        if !is_right {
            return refuse(401, "Invalid current password");
        }
        body.set("password", login::hash(new)?);
        body = js::omit(&body, &["newPassword", "currentPassword"]);
    }
    if !body.g("oidcClientSecret").t() || js::trim(&js::to_string(body.g("oidcClientSecret"))).is_empty() {
        body = js::omit(&body, &["oidcClientSecret"]);
    }
    let all = settings::update(&ask.app.db, &body)?;
    if ["comboStrategy", "comboStickyRoundRobinLimit", "comboStrategies"].iter().any(|k| body.has(k)) {
        ask.app.rotations.reset(None);
    }
    // These act on Node itself.
    const FELT: [&str; 8] = [
        "outboundProxyEnabled", "outboundProxyUrl", "outboundNoProxy", "comboStrategy", "comboStickyRoundRobinLimit", "comboStrategies",
        "claudeAutoPing", "codexAutoPing",
    ];
    let felt: Vec<Value> = FELT.iter().filter(|k| body.has(k)).map(|k| (*k).into()).collect();
    if !felt.is_empty() {
        ask.tell(obj! { "settings": felt });
    }
    unstored(Reply::plain(200, &without_secrets(&all)))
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

// ── backup ──────────────────────────────────────────────────────────────────

/// Whether somebody who signed in has given the password again. This gateway's
/// own tools need none.
fn is_confirmed(ask: &Ask, password: &str) -> Result<bool, Stop> {
    Ok(guard::is_own_tool(ask.app, &ask.headers) || login::is_password(ask, password)?)
}
pub fn export(ask: &Ask) -> Answer {
    if !is_confirmed(ask, ask.header("x-9r-password"))? {
        return refuse(401, "Invalid password");
    }
    ok(&backup::export(&ask.app.db)?)
}
pub fn import(ask: &Ask) -> Answer {
    if !is_confirmed(ask, ask.body.g("password").s())? {
        return refuse(401, "Invalid password");
    }
    backup::import(&ask.app.db, &js::omit(&ask.body, &["password"]))?;
    ask.app.models.forget();
    ask.tell(obj! { "settings": ["outboundProxyEnabled"], "models": true });
    super::done()
}
