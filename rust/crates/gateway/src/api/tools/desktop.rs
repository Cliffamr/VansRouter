//! Claude Code, Droid, Cline, Kilo Code, Copilot in VS Code and Smelt: each
//! keeps its settings in one or two JSON files.

use super::{applied, at_home, complain, drop_if_empty, env, inner, is_empty, is_installed, key_for, make_room, missing, object, read_carefully, read_json, read_strictly, remove, show, success, text_of, with_v1, write_json, Said};
use crate::api::{refuse, text, Ask, Stop};
use std::path::{Path, PathBuf};
use vr_core::js::{self, J, JMut, Value, U};
use vr_core::obj;
use vr_core::tables::DASHBOARD;

// ── Claude Code ─────────────────────────────────────────────────────────────

const CLAUDE: &str = ".claude/settings.json";
const OF_CLAUDE: [&str; 8] = [
    "ANTHROPIC_BASE_URL", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_DEFAULT_OPUS_MODEL", "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL", "ANTHROPIC_DEFAULT_FABLE_MODEL", "API_TIMEOUT_MS", "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
];

pub fn claude(_: &Ask) -> Said {
    let file = at_home(CLAUDE)?;
    if !is_installed("claude", &[&file]) {
        return Ok(missing("settings", "Claude CLI is not installed"));
    }
    let settings = read_json(&file);
    let servers = read_json(&at_home(".claude.json")?);
    Ok(obj! {
        "installed": true, "settings": settings.clone(), "has9Router": settings.g("env").g("ANTHROPIC_BASE_URL").t(),
        "exaMcpEnabled": servers.g("mcpServers").g("exa").t(), "settingsPath": show(&file),
    })
}
/// Claude's list of tool servers with or without the one for searches.
fn searching(wanted: bool) -> Result<(PathBuf, Value), Stop> {
    let file = at_home(".claude.json")?;
    let mut all = read_carefully(&file)?.unwrap_or_else(js::empty);
    if !all.is_object() {
        return Err(Stop::Node);
    }
    if wanted {
        let exa = DASHBOARD.g("coworkPlugins").g("remote").arr().iter().find(|p| p.g("name") == "exa").ok_or(Stop::Node)?;
        super::slot(&mut all, "mcpServers")?.set("exa", obj! { "type": exa.g("transport").clone(), "url": exa.g("url").clone() });
    } else if let Some(servers) = inner(&mut all, "mcpServers")? {
        servers.del("exa");
        drop_if_empty(&mut all, "mcpServers");
    }
    Ok((file, all))
}
pub fn set_claude(ask: &Ask) -> Said {
    let sent = &ask.body;
    if !sent.g("env").objlike() {
        return refuse(400, "Invalid env object");
    }
    let mut vars = object(sent.g("env").clone())?;
    let base = text(&vars, "ANTHROPIC_BASE_URL")?;
    if !base.is_empty() {
        vars.set("ANTHROPIC_BASE_URL", with_v1(base));
    }
    let file = at_home(CLAUDE)?;
    let mut settings = read_carefully(&file)?.unwrap_or_else(js::empty);
    if !settings.is_object() {
        return Err(Stop::Node);
    }
    let old = object(settings.g("env").clone())?;
    if old.g("ANTHROPIC_AUTH_TOKEN").t() {
        vars.del("ANTHROPIC_AUTH_TOKEN");
    }
    let mut vars = js::spread(&old, &vars);
    let window = sent.g("autoCompactWindow");
    vars.set_opt("CLAUDE_CODE_AUTO_COMPACT_WINDOW", window.t().then(|| js::to_string(window).into()));
    settings.set("hasCompletedOnboarding", true);
    settings.set("env", vars);
    let (servers, all) = searching(sent.g("exaMcpEnabled").t())?;
    make_room(&file)?;
    write_json(&file, &settings)?;
    write_json(&servers, &all)?;
    Ok(success("Settings updated successfully"))
}
pub fn reset_claude(_: &Ask) -> Said {
    let file = at_home(CLAUDE)?;
    let Some(mut settings) = read_carefully(&file)? else { return Ok(success("No settings file to reset")) };
    if !settings.is_object() {
        return Err(Stop::Node);
    }
    if let Some(vars) = inner(&mut settings, "env")? {
        for key in OF_CLAUDE {
            vars.del(key);
        }
        drop_if_empty(&mut settings, "env");
    }
    let (servers, all) = searching(false)?;
    write_json(&servers, &all)?;
    write_json(&file, &settings)?;
    Ok(success("Settings reset successfully"))
}

// ── Droid ───────────────────────────────────────────────────────────────────

const DROID: &str = ".factory/settings.json";

fn is_own_model(model: &Value) -> Result<bool, Stop> {
    if model.is_object() { Ok(text(model, "id")?.starts_with("custom:9Router")) } else { Err(Stop::Node) }
}
/// The models others have put there.
fn of_others(settings: &Value) -> Result<Vec<Value>, Stop> {
    let mut rest = vec![];
    for model in super::list(settings, "customModels")? {
        if !is_own_model(model)? {
            rest.push(model.clone());
        }
    }
    Ok(rest)
}
pub fn droid(_: &Ask) -> Said {
    let file = at_home(DROID)?;
    if !is_installed("droid", &[&file]) {
        return Ok(missing("settings", "Factory Droid CLI is not installed"));
    }
    let settings = read_json(&file);
    let is_set = of_others(&settings)?.len() < settings.g("customModels").arr().len();
    Ok(obj! { "installed": true, "settings": settings, "has9Router": is_set, "settingsPath": show(&file) })
}
/// `Array.isArray(models) ? models : typeof model === "string" ? [model] : []`
pub fn chosen(sent: &Value) -> Vec<Value> {
    match (sent.g("models"), sent.g("model")) {
        (Value::Array(all), _) => all.clone(),
        (_, one) if one.is_string() => vec![one.clone()],
        _ => vec![],
    }
}
pub fn set_droid(ask: &Ask) -> Said {
    let sent = &ask.body;
    let models = chosen(sent);
    if !sent.g("baseUrl").t() || models.is_empty() {
        return refuse(400, "baseUrl and at least one model are required");
    }
    let (base, key) = (with_v1(text(sent, "baseUrl")?), sent.g("apiKey"));
    let file = at_home(DROID)?;
    let mut settings = object(read_json(&file))?;
    let mut all = of_others(&settings)?;
    for (i, m) in models.iter().enumerate().filter(|(_, m)| m.nes().is_some()) {
        all.push(obj! {
            "model": m.clone(), "id": format!("custom:9Router-{i}"), "index": i, "baseUrl": base.as_str(),
            "apiKey": if key.t() { key.clone() } else { "your_api_key".into() },
            "displayName": m.clone(), "maxOutputTokens": 131_072, "noImageSupport": false, "provider": "openai",
        });
    }
    // The active one comes first; `""` leaves the order alone.
    let active = sent.g("activeModel");
    let first = if active == "" { None } else { Some(models.iter().position(|m| active.is_string() && m == active).unwrap_or(0)) };
    if let Some(first) = first.filter(|i| *i < all.len()) {
        let one = all.remove(first);
        all.insert(0, one);
        for (i, model) in all.iter_mut().enumerate() {
            model.set("index", i);
        }
    }
    settings.set("customModels", all);
    make_room(&file)?;
    write_json(&file, &settings)?;
    Ok(applied("Factory Droid settings applied successfully!", "settingsPath", &file))
}
pub fn reset_droid(_: &Ask) -> Said {
    let file = at_home(DROID)?;
    let mut settings = read_json(&file);
    if !settings.t() {
        return Ok(success("No settings file to reset"));
    }
    settings = object(settings)?;
    if settings.g("customModels").t() {
        let rest = of_others(&settings)?;
        settings.set_opt("customModels", (!rest.is_empty()).then(|| rest.into()));
    }
    write_json(&file, &settings)?;
    Ok(success("9Router settings removed successfully"))
}

// ── Cline ───────────────────────────────────────────────────────────────────

const CLINE: &str = ".cline/data/globalState.json";
const SECRETS: &str = ".cline/data/secrets.json";

/// Whether an address looks like this gateway.
fn is_here(url: &str) -> bool {
    ["localhost", "127.0.0.1", "9router"].iter().any(|at| url.contains(at))
}
pub fn cline(_: &Ask) -> Said {
    let file = at_home(CLINE)?;
    if !is_installed("cline", &[&file]) {
        return Ok(missing("settings", "Cline CLI is not installed"));
    }
    let state = read_json(&file);
    let is_openai = state.g("actModeApiProvider") == "openai" || state.g("planModeApiProvider") == "openai";
    Ok(obj! {
        "installed": true,
        "settings": obj! {
            "actModeApiProvider": U(state.opt("actModeApiProvider")), "planModeApiProvider": U(state.opt("planModeApiProvider")),
            "openAiBaseUrl": U(state.opt("openAiBaseUrl")), "openAiModelId": U(state.opt("openAiModelId")),
        },
        "has9Router": is_openai && is_here(super::super::stored_text(&state, "openAiBaseUrl")?),
        "globalStatePath": show(&file),
    })
}
/// The address, once address, key and model are all there.
fn all_three(sent: &Value) -> Result<&str, Stop> {
    if ["baseUrl", "apiKey", "model"].iter().any(|k| !sent.g(k).t()) {
        return refuse(400, "baseUrl, apiKey and model are required");
    }
    text(sent, "baseUrl")
}
pub fn set_cline(ask: &Ask) -> Said {
    let sent = &ask.body;
    let base = all_three(sent)?;
    let (file, secret) = (at_home(CLINE)?, at_home(SECRETS)?);
    let (mut state, mut secrets) = (object(read_json(&file))?, object(read_json(&secret))?);
    state.set("actModeApiProvider", "openai");
    state.set("planModeApiProvider", "openai");
    state.set("openAiBaseUrl", base.strip_suffix("/v1").unwrap_or(base));
    state.set("openAiModelId", sent.g("model").clone());
    state.set("planModeOpenAiModelId", sent.g("model").clone());
    secrets.set("openAiApiKey", sent.g("apiKey").clone());
    make_room(&file)?;
    write_json(&file, &state)?;
    write_json(&secret, &secrets)?;
    Ok(applied("Cline settings applied successfully!", "globalStatePath", &file))
}
pub fn reset_cline(_: &Ask) -> Said {
    let (file, secret) = (at_home(CLINE)?, at_home(SECRETS)?);
    let mut state = read_json(&file);
    if !state.t() {
        return Ok(success("No settings file to reset"));
    }
    state = object(state)?;
    let mut secrets = object(read_json(&secret))?;
    if state.g("actModeApiProvider") == "openai" {
        for key in ["openAiBaseUrl", "openAiModelId", "planModeOpenAiModelId"] {
            state.del(key);
        }
        state.set("actModeApiProvider", "cline");
        state.set("planModeApiProvider", "cline");
    }
    secrets.del("openAiApiKey");
    write_json(&file, &state)?;
    write_json(&secret, &secrets)?;
    Ok(success("9Router settings removed from Cline"))
}

// ── Kilo Code ───────────────────────────────────────────────────────────────

const KILO: &str = ".local/share/kilo/auth.json";
const VS_CODE: &str = ".config/Code/User/settings.json";

pub fn kilo(_: &Ask) -> Said {
    let file = at_home(KILO)?;
    if !is_installed("kilo", &[&file]) {
        return Ok(missing("settings", "Kilo Code CLI is not installed"));
    }
    let accounts = object(read_json(&file))?;
    let entry = js::or(accounts.g("openai-compatible"), accounts.g("9router"));
    let base = js::or(entry.g("baseUrl"), entry.g("baseURL"));
    if base.t() && !base.is_string() {
        return Err(Stop::Node);
    }
    let names: Vec<Value> = accounts.as_object().into_iter().flatten().map(|(k, _)| k.as_str().into()).collect();
    Ok(obj! { "installed": true, "settings": obj! { "auth": names }, "has9Router": is_here(base.s()), "authPath": show(&file) })
}
/// The settings of VS Code. A file that cannot be understood, for instance one
/// with comments, is left alone; Node writes a new one over it.
fn editor() -> Result<Option<(PathBuf, Value)>, Stop> {
    let file = at_home(VS_CODE)?;
    let settings = read_json(&file);
    let is_there = text_of(&file).is_some_and(|t| !js::trim(&t).is_empty());
    Ok(if is_there && !settings.is_object() { None } else { Some((file, settings)) })
}
pub fn set_kilo(ask: &Ask) -> Said {
    let sent = &ask.body;
    let base = with_v1(all_three(sent)?);
    let file = at_home(KILO)?;
    let mut accounts = object(read_json(&file))?;
    accounts.set("openai-compatible", obj! { "type": "api-key", "apiKey": sent.g("apiKey").clone(), "baseUrl": base.as_str(), "model": sent.g("model").clone() });
    let editor = editor()?;
    make_room(&file)?;
    write_json(&file, &accounts)?;
    if let Some((file, settings)) = editor {
        let mut settings = object(settings)?;
        settings.set("kilocode.customProvider", obj! { "name": "9Router", "baseURL": base, "apiKey": sent.g("apiKey").clone() });
        settings.set("kilocode.defaultModel", sent.g("model").clone());
        // It need not be installed.
        let _ = write_json(&file, &settings);
    }
    Ok(applied("Kilo Code settings applied successfully!", "authPath", &file))
}
pub fn reset_kilo(_: &Ask) -> Said {
    let file = at_home(KILO)?;
    let mut accounts = read_json(&file);
    if !accounts.t() {
        return Ok(success("No settings file to reset"));
    }
    accounts = object(accounts)?;
    accounts.del("openai-compatible");
    accounts.del("9router");
    let editor = editor()?;
    write_json(&file, &accounts)?;
    if let Some((file, mut settings)) = editor.filter(|(_, settings)| settings.is_object()) {
        settings.del("kilocode.customProvider");
        settings.del("kilocode.defaultModel");
        let _ = write_json(&file, &settings);
    }
    Ok(success("9Router settings removed from Kilo Code"))
}

// ── Copilot in VS Code ──────────────────────────────────────────────────────

fn copilot_file() -> Result<PathBuf, Stop> {
    const FILE: &str = "Code/User/chatLanguageModels.json";
    if cfg!(windows) {
        return Ok(env("APPDATA").map_or_else(|| at_home(""), |own| Ok(own.into()))?.join(Path::new(FILE)));
    }
    at_home(&format!("{}/{FILE}", if cfg!(target_os = "macos") { "Library/Application Support" } else { ".config" }))
}
fn is_own_entry(entry: &Value) -> bool {
    entry.g("name") == "9Router"
}
/// A list of objects, or nothing.
fn entries(config: &Value) -> Result<&[Value], Stop> {
    if config.arr().iter().any(Value::is_null) { Err(Stop::Node) } else { Ok(config.arr()) }
}
pub fn copilot(_: &Ask) -> Said {
    let file = copilot_file()?;
    let config = read_json(&file);
    let own = entries(&config)?.iter().find(|e| is_own_entry(e));
    let model = own.map_or(&js::NULL, |e| e.g("models").at(0));
    let or_null = |v: &Value| if v.t() { v.clone() } else { Value::Null };
    Ok(obj! {
        "installed": true, "config": config.clone(), "has9Router": own.is_some(), "configPath": show(&file),
        "currentModel": or_null(model.g("id")), "currentUrl": or_null(model.g("url")),
    })
}
pub fn set_copilot(ask: &Ask) -> Said {
    let sent = &ask.body;
    let models = sent.g("models");
    if !sent.g("baseUrl").t() || js::length(models) == 0 {
        return refuse(400, "baseUrl and models are required");
    }
    let Value::Array(models) = models else { return Err(Stop::Node) };
    let url = format!("{}/chat/completions#models.ai.azure.com", text(sent, "baseUrl")?);
    let models: Vec<Value> = models.iter().map(|id| obj! {
        "id": id.clone(), "name": id.clone(), "url": url.as_str(), "toolCalling": true, "vision": false, "maxInputTokens": 128_000, "maxOutputTokens": 16_000,
    }).collect();
    let own = obj! { "name": "9Router", "vendor": "azure", "apiKey": key_for(ask, sent.g("apiKey"))?, "models": models };
    let file = copilot_file()?;
    let config = read_json(&file);
    let mut all = entries(&config)?.to_vec();
    match all.iter().position(is_own_entry) {
        Some(at) => all[at] = own,
        None => all.push(own),
    }
    make_room(&file)?;
    write_json(&file, &all.into())?;
    Ok(applied("Copilot settings applied! Reload VS Code to take effect.", "configPath", &file))
}
pub fn reset_copilot(_: &Ask) -> Said {
    let file = copilot_file()?;
    let config = read_json(&file);
    if !config.t() {
        return Ok(success("No config file to reset"));
    }
    let rest: Vec<Value> = entries(&config)?.iter().filter(|e| !is_own_entry(e)).cloned().collect();
    write_json(&file, &rest.into())?;
    Ok(success("9Router removed from Copilot config"))
}

// ── Smelt ───────────────────────────────────────────────────────────────────

const SMELT: &str = ".smelt/config.json";

pub fn smelt(_: &Ask) -> Said {
    let file = at_home(SMELT)?;
    if !is_installed("smelt", &[&file]) {
        return Ok(missing("config", "Smelt CLI is not installed"));
    }
    let config = read_strictly(&file);
    let is_set = config.g("_managedBy") == "9router" || config.g("baseUrl").s().contains("20128");
    Ok(obj! { "installed": true, "config": config, "has9Router": is_set, "configPath": show(&file) })
}
pub fn set_smelt(ask: &Ask) -> Said {
    let sent = &ask.body;
    if !sent.g("baseUrl").t() {
        return complain("baseUrl is required");
    }
    let base = with_v1(text(sent, "baseUrl")?);
    let file = at_home(SMELT)?;
    let mut config = match text_of(&file).and_then(|t| js::parse_ok(&t)) {
        None => js::empty(),
        Some(config) if config.is_object() => config,
        Some(_) => return Err(Stop::Node),
    };
    let model = [sent.g("model"), config.g("model")].into_iter().find(|m| m.t()).cloned();
    config.set("baseUrl", base);
    config.set("apiKey", key_for(ask, sent.g("apiKey"))?);
    config.set("model", model.unwrap_or("provider/model-id".into()));
    config.set("_managedBy", "9router");
    make_room(&file)?;
    write_json(&file, &config)?;
    Ok(applied("Smelt settings applied successfully!", "configPath", &file))
}
pub fn reset_smelt(_: &Ask) -> Said {
    let file = at_home(SMELT)?;
    let Some(mut config) = text_of(&file).and_then(|t| js::parse_ok(&t)) else { return Ok(success("No config file to reset")) };
    if !config.is_object() {
        return Err(Stop::Node);
    }
    for key in ["baseUrl", "apiKey", "model", "_managedBy"] {
        config.del(key);
    }
    if is_empty(&config) { remove(&file)? } else { write_json(&file, &config)? }
    Ok(success("Smelt 9Router settings removed"))
}
