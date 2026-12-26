//! Codex, CodeWhale, ForgeCode, jcode and DeepSeek TUI: their settings are TOML.

use super::toml::{self, Document};
use super::{applied, at_home, complain, in_config, inner, is_empty, is_installed, key_for, make_room, missing, read, read_carefully, remove, show as shown, slot, success, text_of, with_v1, write, write_json, Said};
use crate::api::{refuse, stored_text, text, Ask, Stop};
use std::path::{Path, PathBuf};
use vr_core::js::{self, J, JMut, Value};
use vr_core::{intl, jsre, obj};

// ── Codex ───────────────────────────────────────────────────────────────────

const CODEX: &str = ".codex/config.toml";

pub fn show(_: &Ask) -> Said {
    let file = at_home(CODEX)?;
    if !is_installed("codex", &[&file]) {
        return Ok(missing("config", "Codex CLI is not installed"));
    }
    let config = read(&file)?;
    let is_set = config.as_ref().is_some_and(|c| c.contains("model_provider = \"9router\"") || c.contains("[model_providers.9router]"));
    Ok(obj! { "installed": true, "config": config, "has9Router": is_set, "configPath": shown(&file) })
}
/// The settings; `None` when there are none.
fn codex(file: &Path) -> Result<Option<Document>, Stop> {
    read(file)?.filter(|text| !text.is_empty()).map(|text| toml::parse(&text)).transpose()
}
pub fn apply(ask: &Ask) -> Said {
    let sent = &ask.body;
    if ["baseUrl", "apiKey", "model"].iter().any(|k| !sent.g(k).t()) {
        return refuse(400, "baseUrl, apiKey and model are required");
    }
    let (base, key, model) = (with_v1(text(sent, "baseUrl")?), text(sent, "apiKey")?, text(sent, "model")?);
    let helper = text(sent, "subagentModel")?;
    let file = at_home(CODEX)?;
    let mut config = codex(&file)?.unwrap_or_else(Document::empty);
    config.table.set("model", model);
    config.table.set("model_provider", "9router");
    slot(&mut config.table, "model_providers")?.set("9router", obj! {
        "name": "9Router", "base_url": base, "wire_api": "responses", "http_headers": obj! { "Authorization": format!("Bearer {key}") },
    });
    let agents = slot(&mut config.table, "agents")?;
    agents.del("subagent");
    agents.set("default_subagent_model", if helper.is_empty() { model } else { helper });
    make_room(&file)?;
    write(&file, &toml::stringify(&config)?)?;
    Ok(applied("Codex settings applied successfully!", "configPath", &file))
}
pub fn reset(_: &Ask) -> Said {
    let (file, login) = (at_home(CODEX)?, at_home(".codex/auth.json")?);
    let Some(mut config) = codex(&file)? else { return Ok(success("No config file to reset")) };
    if config.table.g("model_provider") == "9router" {
        config.table.del("model");
        config.table.del("model_provider");
    }
    if let Some(providers) = inner(&mut config.table, "model_providers")? {
        providers.del("9router");
    }
    if let Some(agents) = inner(&mut config.table, "agents")? {
        agents.del("default_subagent_model");
        agents.del("subagent");
    }
    let mut account = read_carefully(&login)?.unwrap_or_default();
    if account.t() && !account.is_object() {
        return Err(Stop::Node);
    }
    write(&file, &toml::stringify(&config)?)?;
    if account.t() {
        account.del("OPENAI_API_KEY");
        account.del("auth_mode");
        if is_empty(&account) { remove(&login)? } else { write_json(&login, &account)? }
    }
    Ok(success("9Router settings removed successfully"))
}

// Codex's profiles: `<name>.config.toml` beside its settings.

const OF_PROFILE: &str = ".config.toml";

fn profile(name: &str, model: &str) -> Value {
    obj! { "name": name, "model": model, "command": format!("codex -p {name}") }
}
pub fn profiles() -> Said {
    let folder = at_home(".codex")?;
    let files = match std::fs::read_dir(&folder) {
        Ok(files) => files,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(obj! { "profiles": Vec::<Value>::new() }),
        Err(_) => return Err(Stop::Node),
    };
    let mut names = vec![];
    for file in files {
        let file = file.map_err(|_| Stop::Node)?.file_name().to_string_lossy().into_owned();
        names.extend(file.strip_suffix(OF_PROFILE).map(str::to_owned));
    }
    names.sort_by(|a, b| intl::compare(a, b));
    let all: Vec<Value> = names.iter().map(|name| {
        let config = text_of(&folder.join(format!("{name}{OF_PROFILE}"))).unwrap_or_default();
        let model = jsre!(r#"^\s*model\s*=\s*(["'])([^"\n]+)\1"#, "m").exec(&config).map_or(String::new(), |m| m.get(&config, 2).to_owned());
        profile(name, &model)
    }).collect();
    Ok(obj! { "profiles": all })
}
/// The name a profile is stored under; `None` when it cannot be one.
fn profile_name(sent: &Value) -> Option<String> {
    let name = js::trim(sent.g("name").s()).to_lowercase();
    (jsre!(r"^[a-zA-Z0-9_-]+$").test(&name) && name.len() <= 64 && name != "config").then_some(name)
}
pub fn add_profile(ask: &Ask) -> Said {
    let Some(name) = profile_name(&ask.body) else {
        return refuse(400, "Profile name can only contain alphanumeric characters, dashes, underscores and cannot be 'config'");
    };
    let model = js::trim(ask.body.g("model").s());
    if model.is_empty() || js::len(model) > 256 || model.contains(['\r', '\n', '"']) {
        return refuse(400, "Invalid model name");
    }
    let file = at_home(&format!(".codex/{name}{OF_PROFILE}"))?;
    make_room(&file)?;
    write(&file, &format!("# codex -p {name}\nmodel = \"{model}\"\nmodel_provider = \"9router\"\n"))?;
    Ok(obj! { "success": true, "profile": profile(&name, model) })
}
pub fn delete_profile(ask: &Ask) -> Said {
    let Some(name) = profile_name(&ask.body) else { return refuse(400, "Invalid profile name") };
    match std::fs::remove_file(at_home(&format!(".codex/{name}{OF_PROFILE}"))?) {
        Ok(()) => Ok(success(&format!("Profile {name} deleted"))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => refuse(404, "Profile not found"),
        Err(_) => Err(Stop::Node),
    }
}

// ── CodeWhale and ForgeCode ─────────────────────────────────────────────────

struct Openai {
    program: &'static str,
    file: &'static str,
    /// What the file is called in its first line.
    title: &'static str,
    name: &'static str,
    full_name: &'static str,
    key_first: bool,
}
const WHALE: Openai = Openai { program: "codewhale", file: ".codewhale/config.toml", title: "CodeWhale", name: "CodeWhale", full_name: "CodeWhale CLI", key_first: false };
const FORGE: Openai = Openai { program: "forge", file: ".forge/config.toml", title: "Forge", name: "ForgeCode", full_name: "ForgeCode CLI", key_first: true };

impl Openai {
    fn show(&self) -> Said {
        let file = at_home(self.file)?;
        if !is_installed(self.program, &[&file]) {
            return Ok(missing("config", &format!("{} is not installed", self.full_name)));
        }
        let text = text_of(&file).unwrap_or_default();
        let config = if text.is_empty() { Value::Null } else { toml::parse(&text)?.table };
        let is_set = text.contains("managed by 9Router") || text.contains("localhost:20128");
        Ok(obj! { "installed": true, "config": config, "has9Router": is_set, "configPath": shown(&file) })
    }
    fn apply(&self, ask: &Ask) -> Said {
        let sent = &ask.body;
        if !sent.g("baseUrl").t() {
            return complain("baseUrl is required");
        }
        let (base, model) = (with_v1(text(sent, "baseUrl")?), text(sent, "model")?);
        let file = at_home(self.file)?;
        let mut config = text_of(&file).map_or(Ok(Document::empty()), |text| toml::parse(&text))?;
        let key = key_for(ask, sent.g("apiKey"))?;
        let model = if model.is_empty() { "provider/model-id" } else { model };
        config.table.set("openai", if self.key_first {
            obj! { "api_key": key, "base_url": base, "model": model }
        } else {
            obj! { "base_url": base, "api_key": key, "model": model }
        });
        make_room(&file)?;
        write(&file, &format!("# {} config — managed by 9Router\n\n{}", self.title, toml::stringify(&config)?))?;
        Ok(applied(&format!("{} settings applied successfully!", self.name), "configPath", &file))
    }
    fn reset(&self) -> Said {
        let file = at_home(self.file)?;
        let Some(text) = text_of(&file) else { return Ok(success("No config file to reset")) };
        let mut config = toml::parse(&text)?;
        config.table.del("openai");
        if is_empty(&config.table) { remove(&file)? } else { write(&file, &toml::stringify(&config)?)? }
        Ok(success(&format!("9Router removed from {}", self.name)))
    }
}
pub fn codewhale(_: &Ask) -> Said {
    WHALE.show()
}
pub fn set_codewhale(ask: &Ask) -> Said {
    WHALE.apply(ask)
}
pub fn reset_codewhale(_: &Ask) -> Said {
    WHALE.reset()
}
pub fn forge(_: &Ask) -> Said {
    FORGE.show()
}
pub fn set_forge(ask: &Ask) -> Said {
    FORGE.apply(ask)
}
pub fn reset_forge(_: &Ask) -> Said {
    FORGE.reset()
}

// ── jcode ───────────────────────────────────────────────────────────────────

const OWN: &str = "VansRoute";
const OWN_KEY: &str = "JCODE_VansRoute_API_KEY";

fn jcode_file() -> Result<PathBuf, Stop> {
    at_home(".jcode/config.toml")
}
fn jcode_config() -> Result<Document, Stop> {
    let Some(text) = text_of(&jcode_file()?) else {
        let mut none = Document::empty();
        none.table.set("providers", js::empty());
        return Ok(none);
    };
    toml::parse(&text)
}
/// `provider-VansRoute.env`, and what it holds.
fn jcode_vars() -> Result<(PathBuf, Value), Stop> {
    let file = in_config("jcode/provider-VansRoute.env")?;
    let mut vars = js::empty();
    let text = text_of(&file).unwrap_or_default();
    for line in text.split('\n').map(js::trim).filter(|l| !l.starts_with('#')) {
        let Some((key, value)) = line.split_once('=').filter(|(key, _)| !key.is_empty()) else { continue };
        let value = js::trim(value);
        let bare = ['"', '\''].into_iter().find_map(|q| if value == q.to_string() { Some("") } else { value.strip_prefix(q)?.strip_suffix(q) });
        vars.set(js::trim(key), bare.unwrap_or(value));
    }
    Ok((file, vars))
}
fn jcode_lines(vars: &Value) -> String {
    let lines = vars.as_object().into_iter().flatten().map(|(k, v)| format!("{k}=\"{}\"\n", v.s()));
    format!("# jcode provider environment variables\n{}", lines.collect::<String>())
}
pub fn jcode(_: &Ask) -> Said {
    if !is_installed("jcode", &[&at_home(".jcode")?]) {
        return Ok(obj! {
            "installed": false,
            "message": "jcode not installed. Install via: curl -fsSL https://raw.githubusercontent.com/1jehuang/jcode/v1.0.0/scripts/install.sh | bash",
        });
    }
    let config = jcode_config()?.table;
    let mut is_set = config.g("providers").g(OWN).t();
    for (_, provider) in config.g("providers").as_object().into_iter().flatten() {
        is_set = is_set || stored_text(provider, "base_url")?.contains("localhost:20128");
    }
    Ok(obj! { "installed": true, "config": config, "hasVansRoute": is_set, "configPath": shown(&jcode_file()?) })
}
pub fn set_jcode(ask: &Ask) -> Said {
    let sent = &ask.body;
    if !sent.g("baseUrl").t() || !sent.g("apiKey").t() {
        return refuse(400, "baseUrl and apiKey are required");
    }
    let (base, key) = (with_v1(text(sent, "baseUrl")?), text(sent, "apiKey")?);
    let model = match sent.g("models") {
        Value::Array(all) if !all.is_empty() => all[0].as_str().ok_or(Stop::Node)?,
        Value::Array(_) | Value::Null => "cc/claude-opus-4-7",
        _ => return Err(Stop::Node),
    };
    let mut config = jcode_config()?;
    slot(&mut config.table, "providers")?.set(OWN, obj! {
        "type": "openai-compatible", "base_url": base, "auth": "bearer", "api_key_env": OWN_KEY, "env_file": "provider-VansRoute.env",
        "default_model": model, "requires_api_key": true,
    });
    let (file, text) = (jcode_file()?, toml::stringify(&config)?);
    let (secrets, mut vars) = jcode_vars()?;
    vars.set(OWN_KEY, key);
    make_room(&file)?;
    write(&file, &text)?;
    make_room(&secrets)?;
    write(&secrets, &jcode_lines(&vars))?;
    Ok(applied("jcode configured successfully. Use: jcode --provider-profile VansRoute", "configPath", &file))
}
pub fn reset_jcode(_: &Ask) -> Said {
    let mut config = jcode_config()?;
    let Some(providers) = inner(&mut config.table, "providers")? else { return Ok(success("No configuration to remove")) };
    providers.del(OWN);
    let text = toml::stringify(&config)?;
    let (secrets, mut vars) = jcode_vars()?;
    vars.del(OWN_KEY);
    // Neither file is touched when the second has no folder to go to.
    if !secrets.parent().is_some_and(|folder| folder.exists()) {
        return Err(Stop::Node);
    }
    write(&jcode_file()?, &text)?;
    write(&secrets, &jcode_lines(&vars))?;
    Ok(success("VansRoute configuration removed from jcode"))
}

// ── DeepSeek TUI ────────────────────────────────────────────────────────────

const DEEPSEEK: &str = ".deepseek/config.toml";

/// `parseToml(text)`: the page has a simpler idea of this file.
fn simple(text: &str) -> Said {
    let mut all = js::empty();
    let mut section: Option<String> = None;
    for line in text.split('\n').map(js::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        if let Some(m) = jsre!(r"^\[([^\]]+)\]$").exec(line) {
            let name = super::super::name(m.get(line, 1))?;
            slot(&mut all, name)?;
            section = Some(name.to_owned());
            continue;
        }
        let (m, value) = if let Some(m) = jsre!(r#"^(\w+)\s*=\s*"([^"]*)"$"#).exec(line) {
            let value = m.get(line, 2);
            (m, value)
        } else if let Some(m) = jsre!(r"^(\w+)\s*=\s*(.+)$").exec(line) {
            let value = js::trim(m.get(line, 2));
            (m, value)
        } else {
            continue;
        };
        let at = match &section {
            Some(name) => slot(&mut all, name)?,
            None => &mut all,
        };
        at.set(super::super::name(m.get(line, 1))?, value);
    }
    js::normalize(&mut all);
    Ok(all)
}
pub fn deepseek(_: &Ask) -> Said {
    let file = at_home(DEEPSEEK)?;
    if !is_installed("deepseek", &[&file]) {
        return Ok(missing("settings", "DeepSeek TUI is not installed"));
    }
    let config = simple(&read(&file)?.unwrap_or_default())?;
    let is_set = config.g("provider") == "openai" && jsre!(r"localhost|127\.0\.0\.1|0\.0\.0\.0").test(config.g("providers.openai").g("base_url").s());
    Ok(obj! { "installed": true, "settings": config, "has9Router": is_set, "configPath": shown(&file) })
}
pub fn set_deepseek(ask: &Ask) -> Said {
    let sent = &ask.body;
    if !sent.g("baseUrl").t() || !sent.g("model").t() {
        return refuse(400, "baseUrl and model are required");
    }
    let (base, model) = (with_v1(text(sent, "baseUrl")?), text(sent, "model")?);
    let key = key_for(ask, sent.g("apiKey"))?;
    let file = at_home(DEEPSEEK)?;
    make_room(&file)?;
    write(&file, &format!("provider = \"openai\"\n\n[providers.openai]\nbase_url = \"{base}\"\napi_key = \"{key}\"\nmodel = \"{model}\"\n"))?;
    Ok(applied("DeepSeek TUI settings applied successfully!", "configPath", &file))
}
pub fn reset_deepseek(_: &Ask) -> Said {
    let file = at_home(DEEPSEEK)?;
    if !file.exists() {
        return Ok(success("No config file to reset"));
    }
    write(&file, "provider = \"deepseek\"\n")?;
    Ok(success("9router config reset to DeepSeek defaults"))
}
