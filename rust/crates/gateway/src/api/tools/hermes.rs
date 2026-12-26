//! Hermes (`hermes-settings`): its YAML is edited as text. There is one home
//! for everybody and one for each profile.

use super::{at_home, is_installed, make_room, missing, read, show as shown, with_v1, write, Said};
use crate::api::{refuse, text, Ask, Stop};
use crate::reply::Reply;
use std::path::PathBuf;
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::re::JsRegex;
use vr_core::{intl, jsre, obj};

const KEY: &str = "${OPENAI_API_KEY}";

// ── the YAML ────────────────────────────────────────────────────────────────

fn many(source: &str) -> JsRegex {
    JsRegex::new(source, "m")
}
/// A block at the left edge, with what is under it.
fn block(name: &str) -> JsRegex {
    many(&format!(r"^{name}:[ \t]*\r?\n((?:[ \t]+.*\r?\n?|[ \t]*\r?\n)*)"))
}
/// The same one step to the right.
fn inner_block(name: &str) -> JsRegex {
    many(&format!(r"^  {name}:[ \t]*\r?\n((?:[ \t]{{4,}}.*\r?\n?|[ \t]*\r?\n)*)"))
}
/// What is under a block.
fn body(yaml: &str, block: &JsRegex) -> Option<String> {
    block.exec(yaml).map(|m| m.get(yaml, 1).to_owned())
}
fn field(body: &str, key: &str) -> Option<String> {
    many(&format!(r#"^[ \t]+{key}:[ \t]*["']?([^"'\r\n]+)["']?"#)).exec(body).map(|m| js::trim(m.get(body, 1)).to_owned())
}
fn whole_lines(text: &str) -> String {
    if text.is_empty() || text.ends_with('\n') { text.to_owned() } else { format!("{text}\n") }
}

/// The main model (`parseModelBlock`).
fn main_model(yaml: &str) -> Value {
    body(yaml, &block("model")).map_or(Value::Null, |own| obj! {
        "default": field(&own, "default"), "provider": field(&own, "provider"), "base_url": field(&own, "base_url"), "api_key": field(&own, "api_key"),
    })
}
fn model_in(body: &str) -> Value {
    obj! { "model": field(body, "model"), "provider": field(body, "provider"), "base_url": field(body, "base_url") }
}
fn delegation(yaml: &str) -> Value {
    body(yaml, &block("delegation")).map_or(Value::Null, |own| model_in(&own))
}
/// `parseAuxRoles(yaml)`: a model for each role.
fn roles(yaml: &str) -> Said {
    let mut all = js::empty();
    let own = body(yaml, &block("auxiliary")).unwrap_or_default();
    for m in jsre!(r"^  ([A-Za-z0-9_]+):[ \t]*\r?\n((?:[ \t]{4,}.*\r?\n?|[ \t]*\r?\n)*)", "gm").match_all(&own) {
        all.set(super::super::name(m.get(&own, 1))?, model_in(m.get(&own, 2)));
    }
    js::normalize(&mut all);
    Ok(all)
}
/// The fields under `model:`, `delegation:` and a role.
fn fields(names: [&str; 2], model: &str, base: &str, by: &str) -> String {
    let own = |name: &str| if name == "provider" { "custom".to_owned() } else { model.to_owned() };
    format!("{by}{}: \"{}\"\n{by}{}: \"{}\"\n{by}base_url: \"{base}\"\n{by}api_key: {KEY}\n", names[0], own(names[0]), names[1], own(names[1]))
}
fn set_main(yaml: &str, model: &str, base: &str) -> String {
    let own = format!("model:\n{}", fields(["default", "provider"], model, base, "  "));
    let one_line = jsre!(r"^model:[ \t]*[^\r\n]*\r?\n?", "m");
    if block("model").test(yaml) {
        block("model").replace(yaml, &own).into_owned()
    } else if one_line.test(yaml) {
        one_line.replace(yaml, &own).into_owned()
    } else if yaml.is_empty() {
        own
    } else {
        format!("{own}\n{yaml}")
    }
}
fn set_delegation(yaml: &str, model: &str, base: &str) -> String {
    let own = format!("delegation:\n{}", fields(["model", "provider"], model, base, "  "));
    let old = block("delegation");
    if old.test(yaml) { old.replace(yaml, &own).into_owned() } else { whole_lines(yaml) + &own }
}
fn set_role(yaml: &str, role: &str, model: &str, base: &str) -> String {
    let own = format!("  {role}:\n{}", fields(["provider", "model"], model, base, "    "));
    let all = block("auxiliary");
    let Some(old) = body(yaml, &all) else { return format!("{}auxiliary:\n{own}", whole_lines(yaml)) };
    let one = inner_block(role);
    let body = if one.test(&old) { one.replace(&old, &own).into_owned() } else { old + &own };
    all.replace(yaml, &format!("auxiliary:\n{body}")).into_owned()
}
fn delete_role(yaml: &str, role: &str) -> String {
    let all = block("auxiliary");
    let Some(old) = body(yaml, &all) else { return yaml.to_owned() };
    let body = inner_block(role).replace(&old, "");
    let own = if js::trim(&body).is_empty() { String::new() } else { format!("auxiliary:\n{body}") };
    all.replace(yaml, &own).into_owned()
}
fn is_custom(model: &Value) -> bool {
    model.g("provider") == "custom"
}
/// Whether a model comes from this gateway.
fn is_here(model: &Value) -> bool {
    is_custom(model) && jsre!(r"localhost|127\.0\.0\.1|0\.0\.0\.0").test(model.g("base_url").s())
}
fn uses_gateway(main: &Value, delegation: &Value, roles: &Value) -> bool {
    is_here(main) || is_here(delegation) || roles.as_object().is_some_and(|all| all.values().any(is_here))
}

// ── hearing ─────────────────────────────────────────────────────────────────

/// `parseSttBlock(yaml)`: what turns speech into text.
fn hearing(yaml: &str) -> Value {
    let Some(own) = body(yaml, &block("stt")) else { return Value::Null };
    let unquoted = |v: &str| js::trim(&jsre!(r#"^[ \t]*["']|["'][ \t]*$"#, "g").replace_all(v, "")).to_owned();
    let (mut direct, mut openai) = (js::empty(), js::empty());
    let mut at = String::new();
    for line in own.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)) {
        if jsre!(r"^  \S").test(line) {
            at.clear();
            let Some(m) = jsre!(r"^  ([A-Za-z0-9_]+):[ \t]*(.*)$").exec(line) else { continue };
            // A name without a value begins a block.
            match m.get(line, 2) {
                "" => at = m.get(line, 1).to_owned(),
                value => direct.set(m.get(line, 1), unquoted(value)),
            }
        } else if at == "openai" {
            if let Some(m) = jsre!(r"^ {4,}([A-Za-z0-9_]+):[ \t]*(.*)$").exec(line).filter(|m| !m.get(line, 2).is_empty()) {
                openai.set(m.get(line, 1), unquoted(m.get(line, 2)));
            }
        }
    }
    obj! {
        "enabled": direct.g("enabled").clone(), "provider": direct.g("provider").clone(),
        "model": openai.g("model").clone(), "base_url": openai.g("base_url").clone(), "api_key": openai.g("api_key").clone(),
    }
}
/// `is9RouterStt(cfg)`
fn hears_here(own: &Value) -> bool {
    own.g("provider") == "openai" && own.g("base_url").t() && own.g("api_key") == KEY
}
/// `upsertStt9Router(yaml, model, baseUrl)`
fn set_hearing(yaml: &str, model: &str, base: &str) -> String {
    let all = block("stt");
    let Some(mut own) = body(yaml, &all) else {
        return format!("{}stt:\n  enabled: true\n  provider: \"openai\"\n  openai:\n    model: \"{model}\"\n    base_url: \"{base}\"\n    api_key: {KEY}\n", whole_lines(yaml));
    };
    for line in ["  enabled: true", "  provider: \"openai\""] {
        own = set_line(&own, line);
    }
    let openai = inner_block("openai");
    for line in [format!("    model: \"{model}\""), format!("    base_url: \"{base}\""), format!("    api_key: {KEY}")] {
        own = match body(&own, &openai) {
            None => format!("{}  openai:\n{line}\n", whole_lines(&own)),
            Some(under) => openai.replace(&own, &format!("  openai:\n{}", set_line(&under, &line))).into_owned(),
        };
    }
    all.replace(yaml, &format!("stt:\n{own}")).into_owned()
}
/// Puts a line in the place of the one with the same name, or at the end.
fn set_line(body: &str, line: &str) -> String {
    let name = line.split(':').next().unwrap_or_default();
    let old = many(&format!(r"^{name}:[^\r\n]*"));
    if old.test(body) { old.replace(body, line).into_owned() } else { format!("{}{line}\n", whole_lines(body)) }
}
/// `removeStt9Router(yaml)`
fn delete_hearing(yaml: &str) -> String {
    let all = block("stt");
    let Some(own) = body(yaml, &all) else { return yaml.to_owned() };
    let own = jsre!(r#"^  enabled:[ \t]*["']?true["']?[ \t]*\r?\n?"#, "m").replace(&own, "").into_owned();
    let mut own = jsre!(r#"^  provider:[ \t]*["']?openai["']?[ \t]*\r?\n?"#, "m").replace(&own, "").into_owned();
    let openai = inner_block("openai");
    if let Some(mut under) = body(&own, &openai) {
        for key in ["model", "base_url", "api_key"] {
            under = many(&format!(r"^ {{4}}{key}:[^\r\n]*\r?\n?")).replace(&under, "").into_owned();
        }
        let under = if js::trim(&under).is_empty() { String::new() } else { format!("  openai:\n{under}") };
        own = openai.replace(&own, &under).into_owned();
    }
    if js::trim(&own).is_empty() {
        return all.replace(yaml, "").trim_start_matches('\n').to_owned();
    }
    all.replace(yaml, &format!("stt:\n{own}")).into_owned()
}

// ── homes ───────────────────────────────────────────────────────────────────

struct Home {
    /// `""`: the one for everybody.
    profile: String,
    folder: PathBuf,
}
/// `resolveHermesHome(profile)`
fn home(profile: &str) -> Result<Home, Stop> {
    let profile = js::trim(profile);
    let folder = at_home(".hermes")?;
    if profile.is_empty() || profile == "default" {
        return Ok(Home { profile: String::new(), folder });
    }
    if !may_be_profile(profile) {
        return refuse(400, "Invalid Hermes profile name (letters, digits, - and _ only, max 64 chars)");
    }
    Ok(Home { profile: profile.to_owned(), folder: folder.join("profiles").join(profile) })
}
fn may_be_profile(name: &str) -> bool {
    jsre!(r"^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$").test(name) && !name.eq_ignore_ascii_case("default")
}
/// The home that a call is about, if it exists.
fn home_for(sent: &Value, ask: &Ask) -> Result<Home, Stop> {
    let named = sent.g("profile");
    let home = home(if named.is_null() { ask.query("profile") } else { named.s() })?;
    if !home.profile.is_empty() && !home.folder.is_dir() {
        let why = format!("Hermes profile \"{}\" not found", home.profile);
        return Err(Stop::Refused(Reply::plain(404, &obj! { "error": why })));
    }
    Ok(home)
}
impl Home {
    fn is_default(&self) -> bool {
        self.profile.is_empty()
    }
    fn name(&self) -> &str {
        if self.is_default() { "default" } else { &self.profile }
    }
    fn config(&self) -> PathBuf {
        self.folder.join("config.yaml")
    }
    fn yaml(&self) -> Result<String, Stop> {
        Ok(read(&self.config())?.unwrap_or_default())
    }
    fn describe(&self) -> Value {
        obj! { "name": self.name(), "dir": shown(&self.folder), "isDefault": self.is_default() }
    }
    fn write(&self, yaml: &str) -> Result<(), Stop> {
        if self.is_default() {
            make_room(&self.config())?;
        }
        write(&self.config(), yaml)
    }
    /// `writeHomeEnv(home, apiKey)`
    fn write_key(&self, key: &str) -> Result<(), Stop> {
        if key.is_empty() {
            return Ok(());
        }
        let file = self.folder.join(".env");
        let vars = read(&file)?.unwrap_or_default();
        let (old, line) = (jsre!(r"^OPENAI_API_KEY=.*$", "m"), format!("OPENAI_API_KEY={key}"));
        let vars = if old.test(&vars) { old.replace(&vars, &line).into_owned() } else { format!("{}{line}\n", whole_lines(&vars)) };
        write(&file, &vars)
    }
    /// `buildEntry(name, dir, isDefault)`
    fn entry(&self) -> Said {
        let yaml = self.yaml()?;
        let main = main_model(&yaml);
        let about = read(&self.folder.join("profile.yaml"))?.unwrap_or_default();
        let name = jsre!(r#"^display_name:[ \t]*["']?([^"'\r\n]+)["']?"#, "m").exec(&about).map(|m| js::trim(m.get(&about, 1)).to_owned());
        let or_null = |v: &Value| if v.t() { v.clone() } else { Value::Null };
        Ok(obj! {
            "name": self.name(), "dir": shown(&self.folder), "isDefault": self.is_default(), "displayName": name,
            "command": if self.is_default() { "hermes".to_owned() } else { format!("hermes -p {}", self.profile) },
            "alias": (!self.is_default()).then_some(self.profile.as_str()),
            "model": or_null(main.g("default")), "baseUrl": or_null(main.g("base_url")),
            "has9Router": uses_gateway(&main, &delegation(&yaml), &roles(&yaml)?),
        })
    }
}
/// The one for everybody, and the profiles by name.
fn homes() -> Result<Vec<Home>, Stop> {
    let mut all = vec![home("")?];
    let folder = all[0].folder.join("profiles");
    let entries = match std::fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(all),
        Err(_) => return Err(Stop::Node),
    };
    let mut names = vec![];
    for entry in entries {
        let entry = entry.map_err(|_| Stop::Node)?;
        names.extend(entry.file_name().into_string().ok().filter(|name| may_be_profile(name) && entry.file_type().is_ok_and(|t| t.is_dir())));
    }
    names.sort_by(|a, b| intl::compare(a, b));
    // Hermes knows a home by one of these.
    let is_home = |name: &String| ["config.yaml", ".env", "SOUL.md", "profile.yaml", "auth.json", "state.db"].iter().any(|f| folder.join(name).join(f).exists());
    for name in names.iter().filter(|name| is_home(name)) {
        all.push(home(name)?);
    }
    Ok(all)
}
pub fn profiles() -> Result<Vec<Value>, Stop> {
    homes()?.iter().map(Home::entry).collect()
}

// ── the calls ───────────────────────────────────────────────────────────────

pub fn show(ask: &Ask) -> Said {
    if !is_installed("hermes", &[&home("")?.config()]) {
        return Ok(missing("settings", "Hermes Agent is not installed"));
    }
    let home = home_for(&NULL, ask)?;
    let yaml = home.yaml()?;
    let (main, delegation, roles, hearing) = (main_model(&yaml), delegation(&yaml), roles(&yaml)?, hearing(&yaml));
    let (is_set, hears) = (uses_gateway(&main, &delegation, &roles), hears_here(&hearing));
    Ok(obj! {
        "installed": true, "profile": home.describe(),
        "settings": obj! { "model": main, "delegation": delegation, "auxiliary": roles, "stt": hearing },
        "has9Router": is_set, "has9RouterStt": hears, "configPath": shown(&home.config()),
    })
}
fn is_yes(v: &Value) -> bool {
    *v == true || v == "true" || v == "1"
}
/// What would break out of quotes.
fn breaks_out(s: &str) -> bool {
    s.contains(['"', '\r', '\n'])
}
/// The roles, each with its model.
fn selected(sent: &Value) -> Result<Vec<(String, String)>, Stop> {
    let all: Vec<&Value> = sent.g("selections").arr().iter().filter(|s| s.g("role").t() && s.g("model").t()).collect();
    let main = obj! { "role": "default", "model": sent.g("model").clone() };
    let all = if all.is_empty() && sent.g("model").t() { vec![&main] } else { all };
    let mut out = vec![];
    for s in all {
        let (role, model) = (s.g("role").s(), s.g("model").s());
        if role.is_empty() || role.len() > 32 || jsre!(r"[^A-Za-z0-9_-]").test(role) {
            return refuse(400, "Role must be 1-32 characters of letters, digits, dash or underscore");
        }
        if model.is_empty() || breaks_out(model) {
            return refuse(400, format!("Invalid model for role \"{role}\""));
        }
        out.push((role.to_owned(), model.to_owned()));
    }
    Ok(out)
}
pub fn apply(ask: &Ask) -> Said {
    let sent = &ask.body;
    let chosen = selected(sent)?;
    let base = sent.g("baseUrl").s();
    if base.is_empty() || breaks_out(base) {
        return refuse(400, "Invalid baseUrl");
    }
    let main = chosen.iter().find(|(role, _)| role == "default").map(|(_, model)| model.as_str());
    let audio = sent.g("audio");
    if main.is_none() && !audio.t() {
        return refuse(400, "baseUrl and model are required");
    }
    let (hears, ears) = (is_yes(audio.g("enabled")), js::trim(audio.g("model").s()));
    if hears && ears.is_empty() {
        return refuse(400, "audio.model is required when enabling audio transcription");
    }
    if breaks_out(ears) {
        return refuse(400, "Invalid audio model");
    }
    let (base, key) = (with_v1(base), text(sent, "apiKey")?);
    let everywhere = sent.g("applyToAll");
    let everywhere = if everywhere.is_null() { is_yes(&ask.query("applyToAll").into()) } else { is_yes(everywhere) };
    if everywhere {
        return apply_to_all(&base, key, main);
    }
    let home = home_for(sent, ask)?;
    let mut yaml = home.yaml()?;
    for (role, model) in &chosen {
        yaml = match role.as_str() {
            "default" => set_main(&yaml, model, &base),
            "delegation" => set_delegation(&yaml, model, &base),
            _ => set_role(&yaml, role, model, &base),
        };
    }
    if audio.t() && hears {
        yaml = set_hearing(&yaml, ears, &base);
    } else if audio.t() && hears_here(&hearing(&yaml)) {
        yaml = delete_hearing(&yaml);
    }
    home.write(&yaml)?;
    home.write_key(key)?;
    Ok(obj! {
        "success": true,
        "message": if home.is_default() { "Hermes settings applied successfully!".to_owned() } else { format!("Hermes settings applied to profile \"{}\"!", home.profile) },
        "profile": home.describe(), "stt9Router": hears_here(&hearing(&yaml)), "configPath": shown(&home.config()),
    })
}
/// `applyToAllProfiles(…)`: profiles keep their models, only the address changes.
fn apply_to_all(base: &str, key: &str, model: Option<&str>) -> Said {
    let mut results = vec![];
    let mut updated = 0;
    // Reads all of them first, like the page does.
    let all = homes()?;
    for home in &all {
        home.entry()?;
    }
    for home in all {
        let mut yaml = home.yaml()?;
        let main = main_model(&yaml);
        let own = main.g("default").s();
        let model = if own.is_empty() { model } else { Some(own).filter(|_| is_custom(&main)) };
        let Some(model) = model else {
            let why = if own.is_empty() {
                "no main model configured".to_owned()
            } else {
                format!("main model uses provider \"{}\" — configure this profile individually", main.g("provider").nes().unwrap_or("unknown"))
            };
            results.push(obj! { "profile": home.name(), "status": "skipped", "reason": why });
            continue;
        };
        yaml = set_main(&yaml, model, base);
        if !own.is_empty() {
            let helper = delegation(&yaml);
            if helper.g("model").t() && is_custom(&helper) {
                yaml = set_delegation(&yaml, helper.g("model").s(), base);
            }
            for (role, helper) in roles(&yaml)?.as_object().into_iter().flatten() {
                if helper.g("model").t() && is_custom(helper) {
                    yaml = set_role(&yaml, role, helper.g("model").s(), base);
                }
            }
        }
        home.write(&yaml)?;
        home.write_key(key)?;
        updated += 1;
        results.push(obj! { "profile": home.name(), "status": "updated", "model": model });
    }
    let skipped = results.len() - updated;
    Ok(obj! {
        "success": updated > 0, "bulk": true, "results": results, "updated": updated, "skipped": skipped,
        "message": format!("Updated endpoint on {updated} profile(s)"),
    })
}
pub fn reset(ask: &Ask) -> Said {
    let sent = ask.sent.as_ref().unwrap_or(&NULL);
    let home = home_for(sent, ask)?;
    let Some(mut yaml) = read(&home.config())? else {
        return Ok(obj! { "success": true, "profile": home.name(), "message": "No config file to reset" });
    };
    let mut kept: Vec<Value> = vec![];
    let main = main_model(&yaml);
    if is_custom(&main) {
        yaml = block("model").replace(&yaml, "").trim_start_matches('\n').to_owned();
    } else if main.t() {
        kept.push("model".into());
    }
    let helper = delegation(&yaml);
    if is_custom(&helper) {
        yaml = block("delegation").replace(&yaml, "").into_owned();
    } else if helper.t() {
        kept.push("delegation".into());
    }
    let mut gone: Vec<Value> = vec![];
    for (role, model) in roles(&yaml)?.as_object().into_iter().flatten() {
        if is_custom(model) {
            yaml = delete_role(&yaml, role);
            gone.push(role.as_str().into());
        }
    }
    let hearing_before = hearing(&yaml);
    let heard = hears_here(&hearing_before);
    if heard {
        yaml = delete_hearing(&yaml);
    }
    if hearing_before.t() && (!heard || hearing(&yaml).t()) {
        kept.push("stt".into());
    }
    home.write(yaml.trim_start_matches('\n'))?;
    let place = if home.is_default() { String::new() } else { format!(" in profile \"{}\"", home.profile) };
    Ok(obj! {
        "success": true, "profile": home.name(),
        "removed": obj! { "model": is_custom(&main), "delegation": is_custom(&helper), "auxiliary": gone, "stt": heard },
        "kept": kept, "message": format!("9router model blocks removed{place}"),
    })
}
