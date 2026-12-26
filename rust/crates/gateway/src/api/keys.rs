//! `/api/keys`: the keys clients use.

use super::{made, ok, refuse, Answer, Ask, Stop};
use std::path::{Path, PathBuf};
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;
use vr_store::keys;

/// The text in a file; `None` when there is none.
fn read(file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    Some(js::trim(&text).to_owned()).filter(|t| !t.is_empty())
}
fn set(name: &str) -> Option<String> {
    js::env(name).filter(|v| !v.is_empty())
}
/// `getConsistentMachineId()`
fn machine(data_dir: &Path) -> Option<String> {
    let salt = set("MACHINE_ID_SALT").unwrap_or_else(|| "endpoint-proxy-salt".into());
    if salt == "9r-cli-auth" {
        return None;
    }
    let id = read(&data_dir.join("machine-id"))?;
    Some(js::head(&js::sha256_hex(format!("{id}{salt}")), 16).into_owned())
}
/// `getApiKeySecret()`. Node makes one when there is none yet.
fn secret() -> Option<String> {
    if let Some(s) = set("API_KEY_SECRET") {
        return Some(s);
    }
    let own = js::env("DATA_DIR").map(|d| js::trim(&d).to_owned()).filter(|d| !d.is_empty());
    let dir = match own {
        Some(dir) => PathBuf::from(dir),
        None if cfg!(windows) => return None,
        None => PathBuf::from(set("HOME")?).join(".9router"),
    };
    read(&dir.join("auth").join("api-key-secret"))
}
/// `generateApiKeyWithMachine(machineId)`
fn generate(machine: &str) -> Option<String> {
    let id = js::random_base36(6);
    let crc = js::hmac_sha256(secret()?.as_bytes(), format!("{machine}{id}").as_bytes());
    let crc: String = crc[..4].iter().map(|b| format!("{b:02x}")).collect();
    Some(format!("sk-{machine}-{id}-{crc}"))
}

pub fn list(ask: &Ask) -> Answer {
    ok(&obj! { "keys": keys::list(&ask.app.db)? })
}
pub fn create(ask: &Ask) -> Answer {
    let name = match ask.body.g("name") {
        v if !v.t() => return refuse(400, "Name is required"),
        Value::String(_) => ask.body.g("name"),
        _ => return Err(Stop::Node),
    };
    let machine = machine(&ask.app.data_dir).ok_or(Stop::Node)?;
    let key = generate(&machine).ok_or(Stop::Node)?;
    let record = keys::create(&ask.app.db, name, &key, &machine)?;
    let mut out = js::empty();
    ["key", "name", "id", "machineId"].iter().for_each(|k| out.set(k, record.g(k).clone()));
    made(&out)
}
pub fn show(ask: &Ask) -> Answer {
    match keys::get(&ask.app.db, &ask.id)? {
        Some(key) => ok(&obj! { "key": key }),
        None => refuse(404, "Key not found"),
    }
}
pub fn update(ask: &Ask) -> Answer {
    let body = &ask.body;
    let mut change = js::empty();
    change.set_opt("isActive", body.opt("isActive").cloned());
    if !super::trimmed(body, "name").is_empty() {
        change.set("name", super::trimmed(body, "name"));
    }
    // Without a list everything is allowed.
    for k in ["allowedProviders", "allowedCombos", "allowedKinds"] {
        if let Some(v) = body.opt(k) {
            change.set(k, if v.is_array() { v.clone() } else { Value::Null });
        }
    }
    match keys::update(&ask.app.db, &ask.id, &change)? {
        Some(key) => ok(&obj! { "key": key }),
        None => refuse(404, "Key not found"),
    }
}
pub fn delete(ask: &Ask) -> Answer {
    if !keys::delete(&ask.app.db, &ask.id)? {
        return refuse(404, "Key not found");
    }
    ok(&obj! { "message": "Key deleted successfully" })
}
