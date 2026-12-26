//! Grok Build (`lib/grokBuildConfig.js`): its TOML is edited as text, so that
//! everything else in it stays as it is.

use super::{applied, at_home, is_installed, key_for, make_room, missing, read, success, with_v1, write, Said};
use crate::api::{refuse, text, Ask, Stop};
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::re::JsRegex;
use vr_core::{jsre, obj, tables};

const FILE: &str = ".grok/config.toml";
const MAIN: &str = "9router";
const HELPERS: [&str; 3] = ["general-purpose", "explore", "plan"];
const OF_HELPERS: &str = "subagents.models";
/// What a note says when there was nothing before.
const UNSET: &str = "__9router_unset__";

fn slot(helper: &str) -> String {
    format!("{MAIN}-{helper}")
}

// ── editing the text ────────────────────────────────────────────────────────

fn many(source: &str) -> JsRegex {
    JsRegex::new(source, "m")
}
fn escaped(s: &str) -> String {
    jsre!(r"[.*+?^${}()|[\]\\]", "g").replace_all(s, r"\$&").into_owned()
}
/// `text.replace(old, new)` with a text to look for.
fn replaced(all: &str, old: &str, new: &str) -> String {
    JsRegex::new(&escaped(old), "").replace(all, new).into_owned()
}
fn section(name: &str) -> JsRegex {
    many(&format!(r"^\[{}\][ \t]*\r?\n((?:(?!\[)[^\r\n]*\r?\n?)*)", escaped(name)))
}
/// The section with its title, and without.
fn found<'a>(toml: &'a str, name: &str) -> Option<(&'a str, &'a str)> {
    section(name).exec(toml).map(|m| (m.get(toml, 0), m.get(toml, 1)))
}
/// `getSectionField(toml, section, key)`
fn field(toml: &str, name: &str, key: &str) -> Option<String> {
    let body = found(toml, name)?.1;
    many(&format!(r#"^[ \t]*{}[ \t]*=[ \t]*"([^"]*)""#, escaped(key))).exec(body).map(|m| m.get(body, 1).to_owned())
}
fn set_field(toml: &str, name: &str, key: &str, value: &str) -> String {
    let line = format!("{key} = {}", js::quote(value));
    let Some((all, body)) = found(toml, name) else { return format!("{}\n[{name}]\n{line}\n", whole_lines(toml)) };
    let own = many(&format!(r#"^[ \t]*{}[ \t]*=[ \t]*"[^"]*""#, escaped(key)));
    let body = if own.test(body) { own.replace(body, &line).into_owned() } else { format!("{line}\n{body}") };
    replaced(toml, all, &format!("[{name}]\n{body}"))
}
fn delete_field(toml: &str, name: &str, key: &str) -> String {
    let Some((all, body)) = found(toml, name) else { return toml.to_owned() };
    let body = many(&format!(r"^[ \t]*{}[ \t]*=[^\r\n]*\r?\n?", escaped(key))).replace(body, "");
    if js::trim(&body).is_empty() {
        return without_gaps(&replaced(toml, all, ""));
    }
    replaced(toml, all, &format!("[{name}]\n{body}"))
}
/// The text, with an end of line where it has none.
fn whole_lines(toml: &str) -> String {
    if toml.is_empty() || toml.ends_with('\n') { toml.to_owned() } else { format!("{toml}\n") }
}
fn without_gaps(toml: &str) -> String {
    jsre!(r"\n{3,}", "g").replace_all(toml, "\n\n").into_owned()
}

// ── models ──────────────────────────────────────────────────────────────────

/// A model, and how much it can take in.
struct Model {
    id: String,
    window: Option<f64>,
}
/// `parseModelSection(toml, slot)`
fn model(toml: &str, slot: &str) -> Value {
    let name = format!("model.{slot}");
    let Some((_, body)) = found(toml, &name) else { return Value::Null };
    let window = jsre!(r"^[ \t]*context_window[ \t]*=[ \t]*([0-9]+(?:\.[0-9]+)?)", "m").exec(body).map(|m| js::str_to_number(m.get(body, 1)));
    let own = |key| field(toml, &name, key);
    obj! {
        "model": own("model"), "base_url": own("base_url"), "name": own("name"), "api_key": own("api_key"), "api_backend": own("api_backend"),
        "context_window": window.filter(|n| *n > 0.0).map(js::n), "raw": body,
    }
}
/// `upsertModelSection(toml, …)`
fn set_model(toml: &str, slot: &str, name: &str, model: &Model, base: &str, key: &str) -> String {
    let mut own = format!(
        "[model.{slot}]\nmodel = {}\nbase_url = {}\nname = {}\ndescription = \"Routed via 9Router gateway\"\napi_backend = \"chat_completions\"\n",
        js::quote(&model.id), js::quote(base), js::quote(name)
    );
    if !key.is_empty() {
        own += &format!("api_key = {}\n", js::quote(key));
    }
    if let Some(window) = model.window.filter(|n| *n > 0.0) {
        own += &format!("context_window = {}\n", js::num_to_string(window.floor()));
    }
    let old = section(&format!("model.{slot}"));
    if old.test(toml) { old.replace(toml, &own).into_owned() } else { format!("{}\n{own}", whole_lines(toml)) }
}
fn delete_model(toml: &str, slot: &str) -> String {
    without_gaps(&section(&format!("model.{slot}")).replace(toml, ""))
}

// ── notes on what was there before ──────────────────────────────────────────

fn note(of: &str) -> JsRegex {
    many(&format!(r##"^# 9router-prev-{} = "([^"]*)"[ \t]*\r?\n?"##, escaped(of)))
}
/// `insertMarker(toml, marker)`
fn add_note(toml: &str, of: &str, was: &str) -> String {
    let line = format!("# 9router-prev-{of} = {}\n", js::quote(was));
    let main = section(&format!("model.{MAIN}"));
    if main.test(toml) { main.replace_fn(toml, |m| format!("{line}{}", m.get(toml, 0))) } else { whole_lines(toml) + &line }
}
/// What the note says, and the text without it.
fn take_note(toml: &str, of: &str) -> (Option<String>, String) {
    let note = note(of);
    let was = note.exec(toml).map(|m| m.get(toml, 1).to_owned()).filter(|was| !was.is_empty());
    (was, note.replace(toml, "").into_owned())
}
fn restore_helper(toml: &str, helper: &str) -> String {
    let (was, toml) = take_note(toml, &format!("subagent-{helper}"));
    if field(&toml, OF_HELPERS, helper) != Some(slot(helper)) {
        return toml;
    }
    match was.filter(|was| was != UNSET) {
        Some(was) => set_field(&toml, OF_HELPERS, helper, &was),
        None => delete_field(&toml, OF_HELPERS, helper),
    }
}

// ── the calls ───────────────────────────────────────────────────────────────

pub fn show(_: &Ask) -> Said {
    let file = at_home(FILE)?;
    if !is_installed("grok", &[&at_home(".grok/bin/grok")?, &file]) {
        return Ok(missing("settings", "Grok Build is not installed"));
    }
    let toml = read(&file)?.unwrap_or_default();
    let (mut models, mut mappings) = (js::empty(), js::empty());
    for helper in HELPERS {
        let mapped = field(&toml, OF_HELPERS, helper);
        models.set(helper, if mapped == Some(slot(helper)) { model(&toml, &slot(helper)) } else { Value::Null });
        mappings.set(helper, mapped);
    }
    let main = model(&toml, MAIN);
    let is_set = main.g("base_url").t();
    Ok(obj! {
        "installed": true,
        "settings": obj! { "model": main, "default": field(&toml, "models", "default"), "subagentModels": models, "subagentMappings": mappings },
        "has9Router": is_set, "configPath": super::show(&file),
    })
}
/// `normalizeContextWindow(value, model)`
fn sized(id: &str, window: &Value) -> Model {
    let own = js::to_number(window);
    if own.is_finite() && own > 0.0 {
        return Model { id: id.to_owned(), window: Some(own.floor()) };
    }
    let (provider, name) = id.split_once('/').filter(|(p, _)| !p.is_empty()).unwrap_or(("", id));
    Model { id: id.to_owned(), window: tables::capabilities(provider, name).g("contextWindow").num() }
}
pub fn apply(ask: &Ask) -> Said {
    let sent = &ask.body;
    let main = js::trim(sent.g("model").s());
    if !sent.g("baseUrl").t() || main.is_empty() {
        return refuse(400, "baseUrl and model are required");
    }
    let base = with_v1(text(sent, "baseUrl")?);
    // Without the field nothing changes about the helpers.
    let mut helpers = vec![];
    if let Some(wanted) = sent.opt("subagentModels") {
        for helper in HELPERS {
            let entry = wanted.g(helper);
            let id = if entry.is_string() { entry } else { entry.g("model") };
            if !id.is_null() && !id.is_string() {
                return Err(Stop::Node);
            }
            let id = js::trim(id.s());
            // Not a number, which a missing one is not either.
            let window = entry.opt("contextWindow").unwrap_or(&NULL);
            helpers.push((helper, (!id.is_empty()).then(|| sized(id, window))));
        }
    }
    let key = key_for(ask, sent.g("apiKey"))?;
    let file = at_home(FILE)?;
    let mut toml = read(&file)?.unwrap_or_default();

    if !note("default").test(&toml) {
        if let Some(was) = field(&toml, "models", "default").filter(|was| !was.is_empty() && was != MAIN) {
            toml = add_note(&toml, "default", &was);
        }
    }
    toml = set_model(&toml, MAIN, "9Router", &sized(main, sent.g("contextWindow")), &base, &key);
    toml = set_field(&toml, "models", "default", MAIN);
    for (helper, model) in &helpers {
        let (slot, of) = (slot(helper), format!("subagent-{helper}"));
        if let Some(model) = model {
            if !note(&of).test(&toml) {
                toml = add_note(&toml, &of, &field(&toml, OF_HELPERS, helper).unwrap_or(UNSET.into()));
            }
            toml = set_model(&toml, &slot, &format!("9Router {helper}"), model, &base, &key);
            toml = set_field(&toml, OF_HELPERS, helper, &slot);
        } else {
            toml = delete_model(&restore_helper(&toml, helper), &slot);
        }
    }
    make_room(&file)?;
    write(&file, &toml)?;
    let mut said = applied("Grok Build settings applied successfully!", "configPath", &file);
    said.set("modelSlot", MAIN);
    Ok(said)
}
pub fn reset(_: &Ask) -> Said {
    let file = at_home(FILE)?;
    let Some(mut toml) = read(&file)? else { return Ok(success("No config file to reset")) };
    for helper in HELPERS {
        toml = delete_model(&restore_helper(&toml, helper), &slot(helper));
    }
    toml = delete_model(&toml, MAIN);
    let (was, mut toml) = take_note(&toml, "default");
    if field(&toml, "models", "default").as_deref() == Some(MAIN) {
        toml = set_field(&toml, "models", "default", was.as_deref().unwrap_or("grok-build"));
    }
    write(&file, &without_gaps(&toml))?;
    Ok(success("9router model slots removed from Grok Build"))
}
