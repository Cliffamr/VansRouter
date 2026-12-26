//! Claude Desktop's "Cowork": which gateway and which tool servers it uses,
//! and what there is to choose from.

use super::{at_home, env, make_room, missing, read, read_json, show as shown, success, write, write_json, Said};
use crate::api::{ok, refuse, stored_text, Answer, Ask, Stop};
use crate::executor::Upstream;
use crate::http::{Call, Failed, Headers, Redirects, Route};
use crate::kinds::wire;
use crate::reply::Reply;
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::Mutex;
use vr_core::js::{self, J, JMut, Value, U};
use vr_core::tables::DASHBOARD;
use vr_core::{jsre, obj};

// ── its files ───────────────────────────────────────────────────────────────

/// `getCandidateRoots()`: the folder for a gateway of one's own comes first.
fn roots() -> Result<Vec<PathBuf>, Stop> {
    let below = |at: PathBuf| [at.join("Claude-3p"), at.join("Claude")];
    if cfg!(windows) {
        let own = |name: &str, usual: &str| env(name).map_or_else(|| at_home(usual), |own| Ok(own.into()));
        let ([a, c], [b, d]) = (below(own("LOCALAPPDATA", "AppData/Local")?), below(own("APPDATA", "AppData/Roaming")?));
        return Ok(vec![a, b, c, d]);
    }
    Ok(below(at_home(if cfg!(target_os = "macos") { "Library/Application Support" } else { ".config" })?).into())
}
/// Where the program itself may be.
fn programs() -> Result<Vec<PathBuf>, Stop> {
    if cfg!(target_os = "macos") {
        return Ok(vec!["/Applications/Claude.app".into(), at_home("Applications/Claude.app")?]);
    }
    if !cfg!(windows) {
        return Ok(vec![]);
    }
    let local = env("LOCALAPPDATA").map_or_else(|| at_home("AppData/Local"), |own| Ok(own.into()))?;
    let all = PathBuf::from(env("ProgramFiles").unwrap_or("C:\\Program Files".into()));
    Ok(vec![local.join("AnthropicClaude"), all.join("Claude"), all.join("AnthropicClaude")])
}
/// The folder with its settings, and the name of those in use.
fn library() -> Result<(PathBuf, Option<String>), Stop> {
    let all = roots()?;
    let folder = all.iter().find(|at| at.join("configLibrary").exists()).unwrap_or(&all[0]).join("configLibrary");
    let in_use = stored_text(&read_json(&folder.join("_meta.json")), "appliedId")?.to_owned();
    Ok((folder, Some(in_use).filter(|id| !id.is_empty())))
}
fn plugins(kind: &str) -> &'static [Value] {
    DASHBOARD.g("coworkPlugins").g(kind).arr()
}
fn named(plugins: &'static [Value], name: &Value) -> Option<&'static Value> {
    plugins.iter().find(|p| p.g("name") == name)
}

pub fn show(_: &Ask) -> Said {
    if !roots()?.iter().chain(&programs()?).any(|at| at.exists()) {
        return Ok(missing("config", "Claude Desktop (Cowork mode) not detected"));
    }
    let (folder, in_use) = library()?;
    let file = in_use.as_ref().map(|id| folder.join(format!("{id}.json")));
    let config = file.as_ref().map(|file| read_json(file)).unwrap_or_default();
    let or_null = |key: &str| if config.g(key).t() { config.g(key).clone() } else { Value::Null };
    let models = config.g("inferenceModels").arr().iter().map(|m| if m.is_string() { m } else { m.g("name") });
    let (mut remote, mut local, mut custom) = (vec![], vec![], vec![]);
    for server in config.g("managedMcpServers").arr() {
        if !server.is_object() {
            return Err(Stop::Node);
        }
        let (name, is_bridged) = (server.g("name"), server.g("url").s().contains("/api/mcp/"));
        let is_local = named(plugins("local"), name).is_some();
        let is_custom = server.g("custom").t();
        if is_local && is_bridged {
            local.push(name.clone());
        }
        if is_custom || (!is_local && is_bridged) {
            custom.push(obj! { "name": U(server.opt("name")), "url": U(server.opt("url")), "transport": U(server.opt("transport")), "custom": true });
        }
        if !is_custom && !(is_local && is_bridged) {
            remote.push(obj! {
                "name": U(server.opt("name")), "url": U(server.opt("url")), "transport": U(server.opt("transport")), "oauth": server.g("oauth").t(),
                "toolNames": tools_of(server)?,
            });
        }
    }
    Ok(obj! {
        "installed": true, "config": config.clone(),
        "has9Router": config.g("inferenceProvider") == "gateway" && config.g("inferenceGatewayBaseUrl").t(),
        "configPath": file.as_deref().map(shown),
        "cowork": obj! {
            "appliedId": in_use, "baseUrl": or_null("inferenceGatewayBaseUrl"), "models": models.filter(|m| m.t()).cloned().collect::<Vec<_>>(),
            "provider": or_null("inferenceProvider"), "plugins": remote, "localPlugins": local, "customPlugins": custom,
        },
        "defaultPlugins": plugins("remote").to_vec(), "localStdioPlugins": plugins("local").to_vec(),
    })
}
/// The tools of a server: as known here, or those it has rules for.
fn tools_of(server: &Value) -> Result<Vec<Value>, Stop> {
    if let Some(known) = named(plugins("remote"), server.g("name")) {
        return Ok(known.g("toolNames").arr().to_vec());
    }
    let rules = match server.g("toolPolicy") {
        rules if !rules.t() || rules.is_object() => rules,
        _ => return Err(Stop::Node),
    };
    let prefix = format!("{}-", js::opt_to_string(server.opt("name")));
    let mut names: Vec<Value> = vec![];
    for (rule, _) in rules.as_object().into_iter().flatten() {
        let name = Value::from(rule.trim_start_matches(prefix.as_str()));
        if !names.contains(&name) {
            names.push(name);
        }
    }
    Ok(names)
}
pub fn apply(_: &Ask) -> Said {
    refuse(403, "Cowork is disabled")
}
pub fn reset(_: &Ask) -> Said {
    let (folder, in_use) = library()?;
    let Some(in_use) = in_use else { return Ok(success("No active config to reset")) };
    // Nobody has to be asked about the tools of a server that is gone.
    let approvals = roots()?.swap_remove(0).join("config.json");
    let others = match read(&approvals)?.map(|text| js::parse(&text)) {
        None => Some(js::empty()),
        Some(Ok(own)) if own.is_object() => Some(own),
        Some(Ok(own)) if own.t() => return Err(Stop::Node),
        Some(Ok(_)) => Some(js::empty()),
        // Not to be written over.
        Some(Err(_)) => None,
    };
    let desktop = roots()?.pop().ok_or(Stop::Node)?.join("claude_desktop_config.json");
    let mut servers = read_json(&desktop);
    if servers.g("mcpServers").is_array() {
        return Err(Stop::Node);
    }
    let file = folder.join(format!("{in_use}.json"));
    if folder.exists() {
        write(&file, "{}")?;
    }
    if let Some(mut others) = others {
        others.set("operonSkipMcpApprovals", js::empty());
        let _ = make_room(&approvals).and_then(|()| write_json(&approvals, &others));
    }
    if let Some(own) = servers.gm("mcpServers").filter(|s| s.is_object()) {
        for plugin in plugins("local") {
            own.del(plugin.g("name").s());
        }
        super::drop_if_empty(&mut servers, "mcpServers");
        let _ = make_room(&desktop).and_then(|()| write_json(&desktop, &servers));
    }
    Ok(success("Cowork config reset"))
}

// ── servers to choose from ──────────────────────────────────────────────────

const REGISTRY: &str = "https://api.anthropic.com/mcp-registry/v0/servers?limit=500&visibility=commercial,gsuite,gsuite-google";
const FRESH_FOR: i64 = 60 * 60 * 1000;
/// The public list of tool servers, and when it was asked for.
static KNOWN: Mutex<Option<(i64, Value)>> = Mutex::const_new(None);

/// Whether a server can be asked without going through somebody's account.
fn is_open(url: &str) -> bool {
    let closed = jsre!(r"^https?:\/\/[^/]*\bmcp\.claude\.com\b", "i").test(url) || jsre!(r"^https?:\/\/api\.anthropic\.com\/mcp\b", "i").test(url);
    !closed && !url.contains(['<', '{']) && jsre!(r"^https:\/\/", "i").test(url)
}
/// What the page shows of a server.
fn listed(item: &Value) -> Option<Value> {
    let (server, about) = (item.g("server"), item.g("_meta").g("com.anthropic.api/mcp-registry"));
    let remote = server.g("remotes").at(0);
    if !is_open(remote.g("url").s()) || js::length(about.g("requiredFields")) > 0 {
        return None;
    }
    let first = |all: &[&Value]| all.iter().find(|v| v.t()).map(|v| (*v).clone());
    let tools = about.g("toolNames").arr();
    let mut said = obj! { "name": U(server.opt("name")) };
    said.set_opt("slug", first(&[about.g("slug"), server.g("name")]));
    said.set_opt("title", first(&[server.g("title"), about.g("displayName"), server.g("name")]));
    said.set("description", first(&[server.g("description"), about.g("oneLiner")]).unwrap_or("".into()));
    said.set("url", remote.g("url").clone());
    said.set("transport", if remote.g("type") == "sse" { "sse" } else { "http" });
    said.set("oauth", !about.g("isAuthless").t());
    said.set("toolNames", tools.to_vec());
    said.set("toolCount", tools.len());
    said.set("iconUrl", first(&[about.g("iconUrl")]));
    Some(said)
}
async fn load(ask: &Ask<'_>) -> Result<Vec<Value>, Failed> {
    let mut all: Vec<Value> = vec![];
    let mut next = String::new();
    for _ in 0..20 {
        let url = if next.is_empty() { REGISTRY.to_owned() } else { format!("{REGISTRY}&cursor={}", js::encode_uri_component(&next)) };
        let mut up = wire::get(ask.app, Some(&url.into()), vec![("accept".into(), "application/json".into())]).await?;
        if !up.ok() {
            break;
        }
        let page = up.json().await?;
        for server in page.g("servers").arr().iter().filter_map(listed) {
            if !all.iter().any(|known| known.g("url") == server.g("url")) {
                all.push(server);
            }
        }
        next = page.g("metadata").g("nextCursor").s().to_owned();
        if next.is_empty() {
            break;
        }
    }
    Ok(all)
}
pub async fn registry(ask: &Ask<'_>) -> Answer {
    let mut known = KNOWN.lock().await;
    let answer = |is_old: bool, all: &Value| ok(&obj! { "cached": is_old, "servers": all.clone(), "total": all.arr().len() });
    if let Some((_, all)) = known.as_ref().filter(|(at, _)| ask.query("refresh") != "1" && js::now_ms() - at < FRESH_FOR) {
        return answer(true, all);
    }
    match load(ask).await {
        Ok(all) => {
            let (_, all) = known.insert((js::now_ms(), all.into()));
            answer(false, all)
        }
        Err(e) => Ok(Reply::plain(500, &obj! { "error": e.message, "servers": Vec::<Value>::new(), "total": 0 })),
    }
}

// ── the tools of a server ───────────────────────────────────────────────────

const PROTOCOL: &str = "2025-06-18";
const PATIENCE: Duration = Duration::from_secs(8);

pub async fn server(ask: &Ask<'_>) -> Answer {
    let Some(url) = ask.body.g("url").nes() else { return refuse(400, "url required") };
    let none = Vec::<Value>::new;
    match tokio::time::timeout(PATIENCE, tools_at(ask, url)).await {
        Ok(Ok(said)) => ok(&said),
        Ok(Err(e)) => ok(&obj! { "error": e.message, "tools": none() }),
        Err(_) => ok(&obj! { "error": "timeout", "tools": none() }),
    }
}
/// `probeMcp(url)`
async fn tools_at(ask: &Ask<'_>, url: &str) -> Result<Value, Failed> {
    let none = Vec::<Value>::new;
    let mut headers: Headers = [wire::JSON, ("accept", "application/json, text/event-stream"), ("mcp-protocol-version", PROTOCOL)].map(|(k, v)| (k.to_owned(), v.to_owned())).into();
    let hello = obj! { "protocolVersion": PROTOCOL, "capabilities": js::empty(), "clientInfo": obj! { "name": "9router", "version": "1" } };
    let mut up = say(ask, url, &headers, obj! { "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": hello }).await?;
    let wants_login = || obj! { "requiresAuth": true, "tools": none() };
    if matches!(up.status, 401 | 403) {
        return Ok(wants_login());
    }
    if !up.ok() {
        return Ok(obj! { "error": format!("init {}", up.status), "tools": none() });
    }
    let session = up.header("mcp-session-id").to_owned();
    let _ = up.text().await;
    if !session.is_empty() {
        headers.push(("mcp-session-id".into(), session));
    }
    let _ = say(ask, url, &headers, obj! { "jsonrpc": "2.0", "method": "notifications/initialized", "params": js::empty() }).await;
    let mut up = say(ask, url, &headers, obj! { "jsonrpc": "2.0", "id": 2, "method": "tools/list" }).await?;
    if matches!(up.status, 401 | 403) {
        return Ok(wants_login());
    }
    let said = if up.header("content-type").contains("text/event-stream") {
        let text = up.text().await?;
        let mut events = text.split('\n').filter_map(|l| js::parse_ok(l.strip_prefix("data:")?));
        events.find(|e| *e.g("id") == 2 && e.g("result").t()).unwrap_or_default()
    } else {
        up.json().await.unwrap_or_default()
    };
    let tools = said.g("result").g("tools").arr().iter().map(|t| obj! {
        "name": U(t.opt("name")), "description": if t.g("description").t() { t.g("description").clone() } else { "".into() },
    });
    Ok(obj! { "tools": tools.collect::<Vec<_>>() })
}
async fn say(ask: &Ask<'_>, url: &str, headers: &Headers, what: Value) -> Result<Upstream, Failed> {
    let direct = Route::default();
    let mut call = Call::post(url, headers.clone(), wire::text(&what), &direct);
    call.redirects = Redirects::Return;
    wire::send(ask.app, call).await
}
