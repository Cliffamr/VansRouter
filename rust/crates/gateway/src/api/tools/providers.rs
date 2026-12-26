//! OpenCode, Pi, Open Claw and Crush: their settings list providers, and this
//! gateway becomes one of them.

use super::desktop::chosen;
use super::{applied, at_home, complain, drop_if_empty, in_config, inner, is_installed, key_for, make_room, missing, object, read_carefully, read_json, read_strictly, show, slot, success, text_of, with_v1, write_json, Said};
use crate::api::{refuse, stored_text, text, Ask, Stop};
use std::path::{Path, PathBuf};
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::{jsre, obj, tables};

/// The settings in a file, `{}` when there are none or they make no sense.
fn existing(config: Option<Value>) -> Said {
    match config {
        None => Ok(js::empty()),
        Some(config) if config.is_object() => Ok(config),
        Some(_) => Err(Stop::Node),
    }
}
/// `value ? value : null`
fn or_null(value: &Value) -> Value {
    if value.t() { value.clone() } else { Value::Null }
}
/// The address people have to send. Some calls wrap what they complain about.
fn base<'a>(sent: &'a Value) -> Result<&'a str, Stop> {
    if sent.g("baseUrl").t() { text(sent, "baseUrl") } else { complain("baseUrl is required") }
}
/// Whether this gateway is one of the providers.
fn is_among(config: &Value, address: &str) -> Result<bool, Stop> {
    let providers = object(config.g("providers").clone())?;
    if providers.g("9router").g(address).t() {
        return Ok(true);
    }
    for (_, provider) in providers.as_object().into_iter().flatten() {
        if provider.is_null() {
            return Err(Stop::Node);
        }
        if stored_text(provider, address)?.contains("20128") {
            return Ok(true);
        }
    }
    Ok(false)
}
/// Takes this gateway out of the providers; `None` when it was not there.
fn without(mut config: Value) -> Result<Option<Value>, Stop> {
    match inner(&mut config, "providers")? {
        Some(providers) if providers.g("9router").t() => providers.del("9router"),
        _ => return Ok(None),
    };
    drop_if_empty(&mut config, "providers");
    Ok(Some(config))
}

// ── OpenCode ────────────────────────────────────────────────────────────────

const OPENCODE: &str = ".config/opencode/opencode.json";
const OWN: &str = "VansRoute";
/// What this gateway was called there before.
const FORMER: &str = "9router";

/// The id of a model without the name of the provider in front of it.
fn own_model(model: &Value) -> Option<&str> {
    let (provider, id) = model.s().split_once('/')?;
    [OWN, FORMER].contains(&provider).then_some(id)
}
pub fn opencode(_: &Ask) -> Said {
    let file = at_home(OPENCODE)?;
    if !is_installed("opencode", &[&file]) {
        return Ok(missing("config", "OpenCode CLI is not installed"));
    }
    let config = read_json(&file);
    let providers = config.g("provider");
    let own = js::or(providers.g(OWN), providers.g(FORMER));
    let models = object(own.g("models").clone())?;
    let active = config.g("model");
    if !active.is_null() && !active.is_string() {
        return Err(Stop::Node);
    }
    Ok(obj! {
        "installed": true, "config": config.clone(), "hasVansRoute": own.t(), "has9Router": own.t(), "configPath": show(&file),
        "opencode": obj! {
            "models": models.as_object().into_iter().flatten().map(|(k, _)| k.as_str().into()).collect::<Vec<Value>>(),
            "activeModel": own_model(active),
            "baseURL": or_null(own.g("options").g("baseURL")),
        },
    })
}
/// `buildEffortVariants(model)`: how hard a model can be told to think.
fn efforts(model: &str) -> Option<Value> {
    let (alias, id) = model.split_once('/').filter(|(alias, _)| !alias.is_empty())?;
    let levels = tables::thinking_levels(tables::provider_of_alias(alias), id)?;
    let mut all = js::empty();
    for level in &levels {
        all.set(level, obj! { "reasoningEffort": *level });
    }
    (!levels.is_empty()).then_some(all)
}
pub fn set_opencode(ask: &Ask) -> Said {
    let sent = &ask.body;
    let models = chosen(sent);
    if !sent.g("baseUrl").t() || models.is_empty() {
        return refuse(400, "baseUrl and at least one model are required");
    }
    let (base, active, helper) = (text(sent, "baseUrl")?, text(sent, "activeModel")?, text(sent, "subagentModel")?);
    let first = models[0].as_str().ok_or(Stop::Node)?;
    let file = at_home(OPENCODE)?;
    if !url::Url::parse(base).is_ok_and(|url| matches!(url.scheme(), "http" | "https")) {
        make_room(&file)?;
        return refuse(400, "Invalid baseURL");
    }
    let key = key_for(ask, sent.g("apiKey"))?;
    let mut config = existing(text_of(&file).and_then(|t| js::parse_ok(&t)))?;
    let providers = slot(&mut config, "provider")?;
    if !providers.g(OWN).t() {
        providers.set(OWN, obj! { "npm": "@ai-sdk/openai-compatible", "options": js::empty(), "models": js::empty() });
    }
    let own = slot(providers, OWN)?;
    let mut options = object(own.g("options").clone())?;
    options.set("baseURL", with_v1(base));
    options.set("apiKey", key);
    own.set("options", options);
    let known = slot(own, "models")?;
    for m in models.iter().filter_map(|m| m.nes()) {
        let old = known.g(m).g("variants");
        let variants = if old.t() { Some(old.clone()) } else { efforts(m) };
        let mut entry = obj! { "name": m, "modalities": obj! { "input": vec!["text", "image"], "output": vec!["text"] } };
        entry.set_opt("variants", variants);
        known.set(m, entry);
    }
    providers.del(FORMER);
    if sent.g("activeModel") == "" {
        config.set("model", "");
    } else {
        let model = if active.is_empty() { first } else { active };
        if !model.is_empty() {
            config.set("model", format!("{OWN}/{model}"));
        }
    }
    let helper = if helper.is_empty() { first } else { helper };
    slot(&mut config, "agent")?.set("explorer", obj! {
        "description": "Fast explorer subagent for codebase exploration", "mode": "subagent", "model": format!("{OWN}/{helper}"),
    });
    make_room(&file)?;
    write_json(&file, &config)?;
    Ok(applied("OpenCode settings applied successfully!", "configPath", &file))
}
pub fn unset_opencode(ask: &Ask) -> Said {
    let file = at_home(OPENCODE)?;
    let Some(config) = read_carefully(&file)? else { return Ok(success("No config file found")) };
    let mut config = existing(Some(config))?;
    if ask.body.g("clearActiveModel") == true && own_model(config.g("model")).is_some() {
        config.set("model", "");
    }
    write_json(&file, &config)?;
    Ok(success("Settings updated"))
}
pub fn reset_opencode(ask: &Ask) -> Said {
    let model = ask.query("model");
    let file = at_home(OPENCODE)?;
    let Some(config) = read_carefully(&file)? else { return Ok(success("No config file to reset")) };
    let mut config = existing(Some(config))?;
    let one_only = !model.is_empty() && config.g("provider").g(OWN).g("models").t();
    let mut is_gone = !one_only;
    if let Some(providers) = inner(&mut config, "provider")? {
        let mut next = None;
        if one_only {
            let models = slot(slot(providers, OWN)?, "models")?;
            models.del(model);
            next = models.as_object().and_then(|all| all.keys().next().cloned());
        }
        is_gone = next.is_none();
        if is_gone {
            providers.del(OWN);
            providers.del(FORMER);
        }
        if let Some(next) = next.filter(|_| config.g("model").s() == format!("{OWN}/{model}")) {
            config.set("model", format!("{OWN}/{next}"));
        }
    }
    if is_gone && own_model(config.g("model")).is_some() {
        config.del("model");
    }
    if stored_text(config.g("agent").g("explorer"), "model")?.starts_with("9router/") {
        slot(&mut config, "agent")?.del("explorer");
        drop_if_empty(&mut config, "agent");
    }
    write_json(&file, &config)?;
    Ok(success(&if model.is_empty() { "9Router settings removed from OpenCode".to_owned() } else { format!("Model \"{model}\" removed") }))
}

// ── Pi ──────────────────────────────────────────────────────────────────────

/// `resolveModelsJsonPath()`: the file is in one of two places.
fn pi_file() -> Result<PathBuf, Stop> {
    let (usual, other) = (at_home(".pi/agent/models.json")?, at_home(".pi/models.json")?);
    Ok(if !usual.exists() && other.exists() { other } else { usual })
}
/// `parseJsonc(text)`
fn read_pi(file: &Path) -> Option<Value> {
    let text = text_of(file)?;
    let text = jsre!(r"^\s*\/\/.*$", "gm").replace_all(&text, "");
    let text = jsre!(r"\/\*[\s\S]*?\*\/", "g").replace_all(&text, "");
    js::parse_ok(&jsre!(r",\s*([}\]])", "g").replace_all(&text, "$1"))
}
pub fn pi(_: &Ask) -> Said {
    let file = pi_file()?;
    if !is_installed("pi", &[&file]) {
        return Ok(missing("config", "Pi CLI is not installed"));
    }
    let config = read_pi(&file).unwrap_or_default();
    let is_set = is_among(&config, "baseUrl")?;
    Ok(obj! { "installed": true, "config": config, "has9Router": is_set, "configPath": show(&file) })
}
/// A number of tokens that makes sense, or the usual one.
fn tokens(own: &Value, old: &Value, usual: i64, most: f64) -> Value {
    let n = js::to_number(js::nullish(own, old));
    if n > 0.0 && n <= most { js::n(n) } else { usual.into() }
}
pub fn set_pi(ask: &Ask) -> Said {
    let sent = &ask.body;
    let base = with_v1(base(sent)?);
    let file = pi_file()?;
    let mut config = existing(read_pi(&file))?;
    let own = object(slot(&mut config, "providers")?.g("9router").clone())?;
    let named = |m: &Value| if m.is_string() { obj! { "id": m.clone() } } else { m.clone() };
    let old: Vec<Value> = own.g("models").arr().iter().map(named).filter(|m| m.g("id").t()).collect();
    let mut models = match sent.g("models").arr() {
        [] => vec![obj! { "id": js::or(sent.g("model"), &"provider/model-id".into()).clone() }],
        all => all.iter().map(|m| {
            let mut own = named(m);
            if m.is_object() && !m.g("id").t() {
                own.set("id", "provider/model-id");
            }
            own
        }).collect(),
    };
    for m in &mut models {
        if !m.is_object() {
            return Err(Stop::Node);
        }
        let id = m.g("id").clone();
        // Of two with the same id the last one counts.
        let old = old.iter().rfind(|old| *old.g("id") == id).unwrap_or(&NULL);
        let mut all = js::spread(old, m);
        let name = if m.g("name").t() && *m.g("name") != id { m.g("name") } else { js::or(old.g("name"), &id) };
        all.set("name", name.clone());
        all.set("contextWindow", tokens(m.g("contextWindow"), old.g("contextWindow"), 200_000, 2e6));
        all.set("maxTokens", tokens(m.g("maxTokens"), old.g("maxTokens"), 64_000, 2e5));
        *m = all;
    }
    let key = match [sent.g("apiKey"), own.g("apiKey")].into_iter().find(|k| k.t()) {
        Some(key) => key.clone(),
        None => key_for(ask, &NULL)?.into(),
    };
    let api = if own.g("api").t() { own.g("api").clone() } else { "openai-completions".into() };
    let own = js::spread(&own, &obj! { "baseUrl": base, "apiKey": key, "api": api, "models": models });
    slot(&mut config, "providers")?.set("9router", own);
    make_room(&file)?;
    write_json(&file, &config)?;
    Ok(applied("Pi settings applied! Use /model in Pi to select the 9Router model.", "configPath", &file))
}
pub fn reset_pi(_: &Ask) -> Said {
    let file = pi_file()?;
    let Some(config) = read_pi(&file) else { return Ok(success("No config file to reset")) };
    if let Some(config) = without(existing(Some(config))?)? {
        write_json(&file, &config)?;
    }
    Ok(success("9Router removed from Pi"))
}

// ── Crush ───────────────────────────────────────────────────────────────────

const CRUSH: &str = "crush/crush.json";

pub fn crush(_: &Ask) -> Said {
    let file = in_config(CRUSH)?;
    if !is_installed("crush", &[&file]) {
        return Ok(missing("config", "Crush CLI is not installed"));
    }
    let config = read_strictly(&file);
    let is_set = is_among(&config, "base_url")?;
    Ok(obj! { "installed": true, "config": config, "has9Router": is_set, "configPath": show(&file) })
}
pub fn set_crush(ask: &Ask) -> Said {
    let sent = &ask.body;
    let base = with_v1(base(sent)?);
    let file = in_config(CRUSH)?;
    let mut config = existing(text_of(&file).and_then(|t| js::parse_ok(&t)))?;
    let model = js::or(sent.g("model"), &"provider/model-id".into()).clone();
    slot(&mut config, "providers")?.set("9router", obj! {
        "type": "openai-compat", "base_url": base, "api_key": key_for(ask, sent.g("apiKey"))?,
        "models": vec![obj! { "id": model.clone(), "name": model, "context_window": 128_000 }],
    });
    make_room(&file)?;
    write_json(&file, &config)?;
    Ok(applied("Crush settings applied successfully!", "configPath", &file))
}
pub fn reset_crush(_: &Ask) -> Said {
    let file = in_config(CRUSH)?;
    let Some(config) = text_of(&file).and_then(|t| js::parse_ok(&t)) else { return Ok(success("No config file to reset")) };
    if let Some(config) = without(existing(Some(config))?)? {
        write_json(&file, &config)?;
    }
    Ok(success("9Router removed from Crush"))
}

// ── Open Claw ───────────────────────────────────────────────────────────────

const CLAW: &str = ".openclaw/openclaw.json";

/// `resolveAgentModel(model)`: a name, or an object that holds it.
fn model_of(agent: &Value) -> &Value {
    static NONE: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| "".into());
    match agent.g("model") {
        m if m.is_string() => m,
        m if !m.g("primary").is_null() => m.g("primary"),
        _ => &NONE,
    }
}
/// The agents; anything but objects is for Node.
fn agents(settings: &Value) -> Result<&[Value], Stop> {
    let all = super::list(settings.g("agents"), "list")?;
    if all.iter().all(Value::is_object) { Ok(all) } else { Err(Stop::Node) }
}
/// Where an agent keeps its models. A place that is not a full path depends on
/// where the server runs.
fn models_of(agent: &Value) -> Result<Option<PathBuf>, Stop> {
    match Path::new(stored_text(agent, "agentDir")?) {
        at if at.as_os_str().is_empty() => Ok(None),
        at if at.is_absolute() => Ok(Some(at.join("models.json"))),
        _ => Err(Stop::Node),
    }
}
pub fn openclaw(_: &Ask) -> Said {
    let file = at_home(CLAW)?;
    if !is_installed("openclaw", &[&file]) {
        return Ok(missing("settings", "Open Claw CLI is not installed"));
    }
    let settings = read_json(&file);
    let mut all = vec![];
    for agent in agents(&settings)? {
        let own = models_of(agent)?.map(|at| read_strictly(&at)).unwrap_or_default();
        let current = or_null(own.g("providers").g("9router").g("models").at(0).g("id"));
        let mut agent = agent.clone();
        agent.set("model", model_of(&agent).clone());
        agent.set("currentModel", current);
        all.push(agent);
    }
    let is_set = settings.g("models").g("providers").g("9router").t();
    Ok(obj! { "installed": true, "settings": settings, "agents": all, "has9Router": is_set, "settingsPath": show(&file) })
}
pub fn set_openclaw(ask: &Ask) -> Said {
    let sent = &ask.body;
    if !sent.g("baseUrl").t() || !sent.g("model").t() {
        return refuse(400, "baseUrl and model are required");
    }
    let (base, model) = (with_v1(text(sent, "baseUrl")?), text(sent, "model")?);
    let none = js::empty();
    let wanted = sent.opt("agentModels").unwrap_or(&none);
    let mut ids = vec![model];
    for (_, m) in wanted.as_object().ok_or(Stop::Node)? {
        let m = if m.t() { m.as_str().ok_or(Stop::Node)? } else { continue };
        if !ids.contains(&m) {
            ids.push(m);
        }
    }
    let provider = |ids: &[&str]| obj! {
        "baseUrl": base.as_str(), "apiKey": if sent.g("apiKey").t() { sent.g("apiKey").clone() } else { "your_api_key".into() }, "api": "openai-completions",
        "models": ids.iter().map(|m| obj! { "id": *m, "name": m.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or(m) }).collect::<Vec<_>>(),
    };
    let wanted_by = |agent: &Value| wanted.g(&js::opt_to_string(agent.opt("id"))).nes();

    let file = at_home(CLAW)?;
    let mut settings = object(read_json(&file))?;
    let mut list = agents(&settings)?.to_vec();
    let has_list = settings.g("agents").g("list").t();
    let mut own = vec![];
    for agent in &mut list {
        if model_of(agent).as_str().ok_or(Stop::Node)?.starts_with("9router/") {
            agent.del("model");
        }
        let model = wanted_by(agent);
        if let Some(model) = model {
            agent.set("model", format!("9router/{model}"));
        }
        if let Some(file) = models_of(agent)? {
            let mut models = existing(text_of(&file).and_then(|t| js::parse_ok(&t)))?;
            slot(&mut models, "providers")?.set("9router", provider(&[model.unwrap_or(ids[0])]));
            own.push((file, models));
        }
    }
    let all = slot(&mut settings, "agents")?;
    let usual = slot(all, "defaults")?;
    slot(usual, "model")?;
    let models = slot(usual, "models")?;
    let old = models.as_object().into_iter().flatten().filter(|(k, _)| k.starts_with("9router/")).map(|(k, _)| k.clone());
    for key in old.collect::<Vec<_>>() {
        models.del(&key);
    }
    for id in &ids {
        models.set(&format!("9router/{id}"), js::empty());
    }
    slot(usual, "model")?.set("primary", format!("9router/{model}"));
    if has_list {
        all.set("list", list);
    }
    slot(slot(&mut settings, "models")?, "providers")?.set("9router", provider(&ids));
    make_room(&file)?;
    for (file, models) in &own {
        make_room(file)?;
        write_json(file, models)?;
    }
    write_json(&file, &settings)?;
    Ok(applied("Open Claw settings applied successfully!", "settingsPath", &file))
}
pub fn reset_openclaw(_: &Ask) -> Said {
    let file = at_home(CLAW)?;
    let settings = read_json(&file);
    if !settings.t() {
        return Ok(success("No settings file to reset"));
    }
    let mut settings = object(settings)?;
    if let Some(models) = inner(&mut settings, "models")? {
        if let Some(providers) = inner(models, "providers")? {
            providers.del("9router");
        }
        drop_if_empty(models, "providers");
    }
    if let Some(agents) = inner(&mut settings, "agents")? {
        if let Some(usual) = inner(agents, "defaults")? {
            if let Some(models) = inner(usual, "models")? {
                *models = Value::Object(models.as_object().into_iter().flatten().filter(|(k, _)| !k.starts_with("9router/")).map(|(k, v)| (k.clone(), v.clone())).collect());
            }
            drop_if_empty(usual, "models");
            if stored_text(usual.g("model"), "primary")?.starts_with("9router/") {
                slot(usual, "model")?.del("primary");
            }
        }
    }
    write_json(&file, &settings)?;
    Ok(success("9Router settings removed successfully"))
}
#[cfg(test)]
mod tests {
    #[test]
    fn names_of_models() {
        for (model, own) in [("VansRoute/a/b", Some("a/b")), ("9router/x", Some("x")), ("9router/", Some("")), ("9router", None), ("x/9router/y", None)] {
            assert_eq!(super::own_model(&model.into()), own);
        }
    }
}
