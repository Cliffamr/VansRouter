//! The settings of the command line tools on this computer
//! (`src/app/api/cli-tools`): shown, pointed at this gateway, put back.
//!
//! These files belong to others. When one holds something else than expected,
//! the call goes to Node before anything has been written.

mod codex;
pub mod cowork;
mod desktop;
mod grok;
mod hermes;
mod omp;
mod providers;
mod toml;

use super::{ok, voices, Answer, Ask, Handler, Stop};
use crate::devin;
use crate::reply::Reply;
use crate::state::blocking;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;
use vr_core::js::{self, J, JMut, Value};
use vr_core::{jsre, obj};
use vr_store::keys;

/// What a call answers with.
type Said = Result<Value, Stop>;
type Call = fn(&Ask) -> Said;
struct Tool {
    show: Call,
    apply: Call,
    reset: Call,
}

/// The tools with settings of their own, as the page knows them.
const TOOLS: [(&str, &str, Tool); 19] = [
    ("claude", "claude-settings", Tool { show: desktop::claude, apply: desktop::set_claude, reset: desktop::reset_claude }),
    ("codex", "codex-settings", Tool { show: codex::show, apply: codex::apply, reset: codex::reset }),
    ("opencode", "opencode-settings", Tool { show: providers::opencode, apply: providers::set_opencode, reset: providers::reset_opencode }),
    ("droid", "droid-settings", Tool { show: desktop::droid, apply: desktop::set_droid, reset: desktop::reset_droid }),
    ("openclaw", "openclaw-settings", Tool { show: providers::openclaw, apply: providers::set_openclaw, reset: providers::reset_openclaw }),
    ("hermes", "hermes-settings", Tool { show: hermes::show, apply: hermes::apply, reset: hermes::reset }),
    ("cowork", "cowork-settings", Tool { show: cowork::show, apply: cowork::apply, reset: cowork::reset }),
    ("copilot", "copilot-settings", Tool { show: desktop::copilot, apply: desktop::set_copilot, reset: desktop::reset_copilot }),
    ("cline", "cline-settings", Tool { show: desktop::cline, apply: desktop::set_cline, reset: desktop::reset_cline }),
    ("kilo", "kilo-settings", Tool { show: desktop::kilo, apply: desktop::set_kilo, reset: desktop::reset_kilo }),
    ("deepseek-tui", "deepseek-tui-settings", Tool { show: codex::deepseek, apply: codex::set_deepseek, reset: codex::reset_deepseek }),
    ("jcode", "jcode-settings", Tool { show: codex::jcode, apply: codex::set_jcode, reset: codex::reset_jcode }),
    ("grok-build", "grok-build-settings", Tool { show: grok::show, apply: grok::apply, reset: grok::reset }),
    ("pi", "pi-settings", Tool { show: providers::pi, apply: providers::set_pi, reset: providers::reset_pi }),
    ("omp", "omp-settings", Tool { show: omp::show, apply: omp::apply, reset: omp::reset }),
    ("crush", "crush-settings", Tool { show: providers::crush, apply: providers::set_crush, reset: providers::reset_crush }),
    ("forge", "forge-settings", Tool { show: codex::forge, apply: codex::set_forge, reset: codex::reset_forge }),
    ("smelt", "smelt-settings", Tool { show: desktop::smelt, apply: desktop::set_smelt, reset: desktop::reset_smelt }),
    ("codewhale", "codewhale-settings", Tool { show: codex::codewhale, apply: codex::set_codewhale, reset: codex::reset_codewhale }),
];

pub fn route(method: &str, tool: &str) -> Option<Handler> {
    match (method, tool) {
        ("GET", "codex-profiles") => return Some(|_| said(codex::profiles())),
        ("POST", "codex-profiles") => return Some(|a| said(codex::add_profile(a))),
        ("DELETE", "codex-profiles") => return Some(|a| said(codex::delete_profile(a))),
        ("GET", "hermes-profiles") => return Some(|_| said(hermes::profiles().map(|all| obj! { "profiles": all }))),
        ("PATCH", "opencode-settings") => return Some(|a| said(providers::unset_opencode(a))),
        _ => {}
    }
    find(tool)?;
    Some(match method {
        "GET" => |a| said((find(&a.id).ok_or(Stop::Node)?.show)(a)),
        "POST" => |a| said((find(&a.id).ok_or(Stop::Node)?.apply)(a)),
        "DELETE" => |a| said((find(&a.id).ok_or(Stop::Node)?.reset)(a)),
        _ => return None,
    })
}
fn find(tool: &str) -> Option<&'static Tool> {
    TOOLS.iter().find(|(_, path, _)| *path == tool).map(|(_, _, tool)| tool)
}
fn said(said: Said) -> Answer {
    ok(&said?)
}

/// All of them at once, for the page.
pub async fn statuses(ask: &Ask<'_>) -> Answer {
    // They are asked as if nobody had said for which profile.
    let ask = Ask { app: ask.app, id: String::new(), query: vec![], headers: Default::default(), body: Value::Null, sent: Ok(Value::Null), open: vec![], news: Default::default() };
    let devin = devin_status().await;
    blocking(|| {
        let mut all = js::empty();
        for (name, _, tool) in &TOOLS {
            all.set(name, (tool.show)(&ask)?);
            if *name == "grok-build" {
                all.set("devin", devin.clone());
            }
        }
        ok(&all)
    })
}

/// How long a program may take to say its version.
const TO_SAY: Duration = Duration::from_secs(30);

pub async fn devin(_: &Ask<'_>) -> Answer {
    ok(&devin_status().await)
}
async fn devin_status() -> Value {
    let program = devin::program();
    let name = show(&program);
    let is_a_place = name.contains(['/', '\\']);
    if !blocking(|| if is_a_place { program.exists() } else { is_on_path(&name) }) {
        return obj! {
            "installed": false,
            "message": "Devin CLI is not installed. Install it from https://cli.devin.ai and run `devin auth login`.",
            "installUrl": "https://cli.devin.ai",
        };
    }
    let version = tokio::time::timeout(TO_SAY, voices::said_by(&name, &["--version"])).await.ok().flatten().unwrap_or_default();
    let version = js::trim(&version).split('\n').next().filter(|v| !v.is_empty()).map(str::to_owned);
    obj! {
        "installed": true, "source": if is_a_place { name.as_str() } else { "path" }, "version": version,
        "message": "Devin CLI detected. Make sure `devin auth login` has been run.",
    }
}

// ── what they share ─────────────────────────────────────────────────────────

fn env(name: &str) -> Option<String> {
    js::env(name).filter(|v| !v.is_empty())
}
/// `path.join(os.homedir(), …)`
fn at_home(place: &str) -> Result<PathBuf, Stop> {
    let home = PathBuf::from(env(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).ok_or(Stop::Node)?);
    if home.is_absolute() { Ok(place.split('/').fold(home, |at, part| at.join(part))) } else { Err(Stop::Node) }
}
/// The same below the folder for settings, which may be elsewhere.
fn in_config(place: &str) -> Result<PathBuf, Stop> {
    let Some(own) = env("XDG_CONFIG_HOME") else { return at_home(&format!(".config/{place}")) };
    let own = PathBuf::from(own);
    if own.is_absolute() { Ok(place.split('/').fold(own, |at, part| at.join(part))) } else { Err(Stop::Node) }
}
fn show(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `which program`
fn is_on_path(program: &str) -> bool {
    let path = env("PATH").unwrap_or_default();
    let mut places: Vec<PathBuf> = std::env::split_paths(&path).collect();
    if cfg!(windows) {
        places.extend(env("APPDATA").map(|own| Path::new(&own).join("npm")));
        let kinds = env("PATHEXT").unwrap_or(".COM;.EXE;.BAT;.CMD".into());
        return places.iter().any(|at| kinds.split(';').any(|kind| at.join(format!("{program}{kind}")).is_file()));
    }
    places.iter().any(|at| is_program(&at.join(program)))
}
#[cfg(unix)]
pub fn is_program(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}
#[cfg(not(unix))]
pub fn is_program(file: &Path) -> bool {
    file.is_file()
}
/// `probeCliInstalled(program, places)`
fn is_installed(program: &str, places: &[&Path]) -> bool {
    is_on_path(program) || places.iter().any(|p| p.exists())
}

/// The text of a file; `None` when there is none.
fn read(file: &Path) -> Result<Option<String>, Stop> {
    match std::fs::read(file) {
        Ok(all) => Ok(Some(String::from_utf8_lossy(&all).into_owned())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(Stop::Node),
    }
}
/// The same when it does not matter why it cannot be read.
fn text_of(file: &Path) -> Option<String> {
    read(file).ok().flatten()
}
/// `readJsoncFile(file)`: `Null` for whatever cannot be read.
fn read_json(file: &Path) -> Value {
    text_of(file).and_then(|text| js::parse_ok(&jsre!(r",(\s*[}\]])", "g").replace_all(&text, "$1"))).unwrap_or_default()
}
/// `JSON.parse` of a file; `Null` for whatever cannot be read.
fn read_strictly(file: &Path) -> Value {
    text_of(file).and_then(|text| js::parse_ok(&text)).unwrap_or_default()
}
/// The same, but a file that is no JSON is not to be written over.
fn read_carefully(file: &Path) -> Result<Option<Value>, Stop> {
    read(file)?.map(|text| js::parse(&text).map_err(|_| Stop::Node)).transpose()
}
fn write(file: &Path, text: &str) -> Result<(), Stop> {
    std::fs::write(file, js::to_utf8(text).as_bytes()).map_err(|_| Stop::Node)
}
fn write_json(file: &Path, value: &Value) -> Result<(), Stop> {
    write(file, &js::stringify_pretty(value))
}
/// `fs.rm(file, { force: true })`
fn remove(file: &Path) -> Result<(), Stop> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(Stop::Node),
        _ => Ok(()),
    }
}
/// `fs.mkdir(path.dirname(file), { recursive: true })`
fn make_room(file: &Path) -> Result<(), Stop> {
    std::fs::create_dir_all(file.parent().ok_or(Stop::Node)?).map_err(|_| Stop::Node)
}

/// `value || {}` where only an object will do.
fn object(value: Value) -> Said {
    match value {
        v if !v.t() => Ok(js::empty()),
        v if v.is_object() => Ok(v),
        _ => Err(Stop::Node),
    }
}
/// `if (!value.key) value.key = {}`, and what is there then.
fn slot<'a>(value: &'a mut Value, key: &str) -> Result<&'a mut Value, Stop> {
    if !value.g(key).t() {
        value.set(key, js::empty());
    }
    value.gm(key).filter(|v| v.is_object()).ok_or(Stop::Node)
}
/// An object in an object: `None` when it is missing, or anything falsy.
fn inner<'a>(value: &'a mut Value, key: &str) -> Result<Option<&'a mut Value>, Stop> {
    match value.gm(key) {
        Some(v) if v.is_object() => Ok(Some(v)),
        Some(v) if v.t() => Err(Stop::Node),
        _ => Ok(None),
    }
}
/// `delete value.key` when there is nothing in it any more.
fn drop_if_empty(value: &mut Value, key: &str) {
    if value.g(key).as_object().is_some_and(js::Obj::is_empty) {
        value.del(key);
    }
}
fn is_empty(value: &Value) -> bool {
    value.as_object().is_some_and(js::Obj::is_empty)
}
/// A list, or `[]` for a falsy value.
fn list<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], Stop> {
    match value.g(key) {
        Value::Array(all) => Ok(all),
        v if !v.t() => Ok(&[]),
        _ => Err(Stop::Node),
    }
}

/// `url.endsWith("/v1") ? url : url + "/v1"`
fn with_v1(url: &str) -> String {
    if url.ends_with("/v1") { url.to_owned() } else { format!("{url}/v1") }
}
/// `resolveCliApiKey(key)`: the caller's, or the first one that works here.
fn key_for(ask: &Ask, key: &Value) -> Result<String, Stop> {
    if key.t() && !key.is_string() {
        return Err(Stop::Node);
    }
    let own = js::trim(key.s());
    if !own.is_empty() && own != "sk_9router" {
        return Ok(own.to_owned());
    }
    Ok(keys::list(&ask.app.db)?.iter().find(|k| k.g("isActive").t()).map_or(String::new(), |k| k.g("key").s().to_owned()))
}

/// Some of these calls wrap what they complain about.
fn complain<T>(why: &str) -> Result<T, Stop> {
    Err(Stop::Refused(Reply::plain(400, &obj! { "error": obj! { "message": why } })))
}
fn missing(what: &str, message: &str) -> Value {
    let mut said = obj! { "installed": false };
    said.set(what, Value::Null);
    said.set("message", message);
    said
}
fn success(message: &str) -> Value {
    obj! { "success": true, "message": message }
}
/// The same, and where the settings are now.
fn applied(message: &str, place: &str, file: &Path) -> Value {
    let mut said = success(message);
    said.set(place, show(file));
    said
}
