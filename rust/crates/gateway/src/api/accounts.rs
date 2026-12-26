//! `/api/providers`: the accounts at providers, without their secrets.

use super::{fields, made, ok, refuse, text, trimmed, whole, Answer, Ask, Stop};
use crate::models::{field, ui_entry};
use std::sync::LazyLock;
use vr_core::js::{self, J, JMut, Value};
use vr_core::tables::{self, is_anthropic_compatible, is_openai_compatible};
use vr_core::{jsre, obj};
use vr_store::{connections, nodes, pools, Db};

const SECRETS: [&str; 4] = ["apiKey", "accessToken", "refreshToken", "idToken"];

fn uses_aws_form(provider: &str) -> bool {
    ui_entry(provider).g("credentialForm") == "aws"
}
/// `toProviderConnectionResponse(connection)`
fn public(connection: &Value) -> Value {
    let mut out = js::omit(connection, &SECRETS);
    if uses_aws_form(connection.g("provider").s()) && connection.g("providerSpecificData").t() {
        out.set("providerSpecificData", js::omit(connection.g("providerSpecificData"), &["sessionToken"]));
    }
    out
}

// ── reading ─────────────────────────────────────────────────────────────────

pub fn list(ask: &Ask) -> Answer {
    // Names of the user's own servers and all known providers.
    static KNOWN: LazyLock<(Value, Value)> = LazyLock::new(|| {
        let (mut ids, mut providers) = (js::empty(), vec![]);
        for e in tables::ui_providers() {
            let (id, alias, aliases) = (e.g("id"), tables::ui_alias(e), e.g("aliases").arr());
            for a in alias.filter(|a| id != a).into_iter().chain(aliases.iter().map(|a| a.s())) {
                ids.set(a, id.clone());
            }
            providers.push(obj! {
                "id": id.clone(), "alias": alias, "aliases": aliases.to_vec(), "displayName": id.clone(), "noAuth": e.g("noAuth").t(),
                "serviceKinds": field(e, "serviceKinds").arr().to_vec(),
            });
        }
        js::normalize(&mut ids);
        (ids, providers.into())
    });
    let own = nodes::list(&ask.app.db, None).unwrap_or_default();
    let shown = |c: &Value| {
        let mut out = public(c);
        let provider = c.g("provider").s();
        if is_openai_compatible(provider) || is_anthropic_compatible(provider) {
            let node = own.iter().rev().find(|n| n.g("id") == provider && n.g("name").t());
            let names = [c.g("name"), node.g("name"), c.g("providerSpecificData").g("nodeName")];
            out.set("name", names.into_iter().find(|n| n.t()).unwrap_or(c.g("provider")).clone());
        }
        out.set("alias", tables::ui_alias(ui_entry(provider)));
        out
    };
    let accounts: Vec<Value> = connections::list(&ask.app.db, None, None)?.iter().map(shown).collect();
    ok(&obj! { "connections": accounts, "aliasMap": KNOWN.0.clone(), "providers": KNOWN.1.clone() })
}
pub fn show(ask: &Ask) -> Answer {
    match connections::get(&ask.app.db, &ask.id)? {
        Some(c) => ok(&obj! { "connection": public(&c) }),
        None => refuse(404, "Connection not found"),
    }
}

/// `sanitize(connection)`
fn masked(c: &Value) -> Value {
    const FIELDS: [&str; 19] = [
        "id", "provider", "authType", "name", "email", "displayName", "priority", "globalPriority", "isActive", "defaultModel", "testStatus",
        "lastError", "lastErrorAt", "errorCode", "expiresAt", "lastUsedAt", "consecutiveUseCount", "createdAt", "updatedAt",
    ];
    const DATA: [&str; 22] = [
        "baseUrl", "azureEndpoint", "deployment", "apiVersion", "accountId", "region", "projectId", "resourceUrl", "proxyPoolId",
        "connectionProxyEnabled", "connectionProxyUrl", "connectionNoProxy", "githubLogin", "githubName", "githubEmail", "githubUserId",
        "username", "firstName", "lastName", "authMethod", "authKind", "profileArn",
    ];
    let pick = |from: &Value, names: &[&str]| {
        let mut out = js::empty();
        names.iter().for_each(|k| out.set_opt(k, from.opt(k).cloned()));
        out
    };
    let mut out = pick(c, &FIELDS);
    // A long name may be a key.
    let name = c.g("name").s();
    if js::len(name) > 16 && jsre!("[a-zA-Z0-9_-]{32,}").test(name) {
        out.set("name", format!("{}***", js::head(name, 8)));
    }
    if c.g("providerSpecificData").t() {
        out.set("providerSpecificData", pick(c.g("providerSpecificData"), &DATA));
    }
    out
}
/// `GET /api/providers/client`: the accounts whose quota can be shown, page by page.
pub fn with_quota(ask: &Ask) -> Answer {
    /// Providers that tell a quota, and those among them that tell it to an API key.
    static TELLS: LazyLock<(Vec<&str>, Vec<&str>)> = LazyLock::new(|| {
        let with = |feature: &str| tables::REGISTRY.arr().iter().filter(|e| e.g("features").g(feature).t()).map(|e| e.g("id").s()).collect();
        (with("usage"), with("usageApikey"))
    });
    let place = |c: &Value| TELLS.0.iter().position(|id| c.g("provider") == *id);
    let all = connections::list(&ask.app.db, None, None)?;
    let codex = |c: &&Value| c.g("provider") == "codex" && c.g("authType") == "oauth" && c.g("idToken").t();
    if all.iter().filter(codex).any(|c| !c.g("email").t() || !c.g("providerSpecificData").g("chatgptAccountId").t()) {
        // Node reads what is missing from the token.
        return Err(Stop::Node);
    }
    let number = |name: &str, missing: f64| js::parse_int(ask.query(name)).filter(|n| n.is_finite() && *n > 0.0).unwrap_or(missing);
    let (page, size) = (number("page", 1.0), number("pageSize", 20.0).min(500.0));

    let eligible: Vec<&Value> = all.iter().filter(|c| place(c).is_some() && (c.g("authType") == "oauth" || TELLS.1.contains(&c.g("provider").s()))).collect();
    let mut options: Vec<&str> = eligible.iter().map(|c| c.g("provider").s()).collect();
    options.sort_by(|a, b| js::cmp(a, b));
    options.dedup();
    let wanted: Vec<&Value> = eligible.iter().copied().filter(|c| ["", "all", c.g("provider").s()].contains(&ask.query("provider"))).collect();
    let is_on = |c: &Value| c.g("isActive").is_null() || c.g("isActive").t();
    let mut shown: Vec<&Value> = wanted.iter().copied().filter(|c| match ask.query("accountStatus") {
        "active" => is_on(c),
        "inactive" => !is_on(c),
        _ => true,
    }).collect();
    if ask.query("sort") == "provider" {
        shown.sort_by_key(|c| place(c));
    } else {
        let rank = |c: &Value| if c.g("priority").is_null() { f64::MAX } else { js::to_number(c.g("priority")) };
        shown.sort_by(|a, b| rank(a).total_cmp(&rank(b)).then_with(|| js::cmp(a.g("provider").s(), b.g("provider").s())));
    }
    let total = shown.len() as f64;
    let pages = (total / size).ceil().max(1.0);
    let page = page.min(pages);
    let of_page: Vec<Value> = shown.iter().skip(((page - 1.0) * size) as usize).take(size as usize).map(|c| masked(c)).collect();
    ok(&obj! {
        "connections": of_page, "providerOptions": options,
        "pagination": obj! { "page": js::n(page), "pageSize": js::n(size), "total": js::n(total), "totalPages": js::n(pages) },
        "totals": obj! { "eligibleConnections": eligible.len(), "providerFilteredConnections": wanted.len() },
    })
}

// ── adding ──────────────────────────────────────────────────────────────────

/// `normalizeProviderId(provider)`
pub fn provider_id(given: &str) -> Result<String, Stop> {
    let given = super::name(js::trim(given))?;
    if ui_entry(given).t() {
        return Ok(given.to_owned());
    }
    let lower = given.to_lowercase();
    let slug = jsre!("[^a-z0-9]+").replace_all(&lower, "-");
    let slug = slug.strip_prefix('-').unwrap_or(&slug);
    let slug = super::name(slug.strip_suffix('-').unwrap_or(slug))?;
    if ui_entry(slug).t() {
        return Ok(slug.to_owned());
    }
    let named = tables::ui_providers().iter().find(|e| e.g("display").g("name").nes().is_some_and(|n| n.to_lowercase() == given.to_lowercase()));
    Ok(named.map_or(given, |e| e.g("id").s()).to_owned())
}
fn is_custom_embedding(provider: &str) -> bool {
    provider.starts_with("custom-embedding-")
}
/// What the user's own servers are called when one is missing; `None` for
/// other providers.
pub fn own_kind(provider: &str) -> Option<&'static str> {
    if is_openai_compatible(provider) {
        Some("OpenAI Compatible")
    } else if is_anthropic_compatible(provider) {
        Some("Anthropic Compatible")
    } else {
        is_custom_embedding(provider).then_some("Custom Embedding")
    }
}
/// Copies the address of the user's own server into an account.
fn copy_node(data: &mut Value, provider: &str, node: &Value) {
    data.set_opt("prefix", node.opt("prefix").cloned());
    if is_openai_compatible(provider) {
        data.set_opt("apiType", node.opt("apiType").cloned());
    }
    data.set_opt("baseUrl", node.opt("baseUrl").cloned());
    data.set_opt("nodeName", node.opt("name").cloned());
}

/// `normalizeProxyConfig(body)`: the account's own proxy.
fn proxy_of(body: &Value) -> Result<Value, Stop> {
    let on = body.g("connectionProxyEnabled") == &Value::Bool(true);
    let url = trimmed(body, "connectionProxyUrl");
    if on && url.is_empty() {
        return refuse(400, "Connection proxy URL is required when connection proxy is enabled");
    }
    Ok(obj! { "connectionProxyEnabled": on, "connectionProxyUrl": url, "connectionNoProxy": trimmed(body, "connectionNoProxy") })
}
/// The pool a body names, if any.
fn pool_of(db: &Db, given: &Value) -> Result<Option<String>, Stop> {
    if given.is_null() {
        return Ok(None);
    }
    let id = js::to_string(given);
    match js::trim(&id) {
        "" => Ok(None),
        _ if id == "__none__" => Ok(None),
        id if pools::get(db, id)?.is_some() => Ok(Some(id.to_owned())),
        _ => refuse(400, "Proxy pool not found"),
    }
}

pub fn create(ask: &Ask) -> Answer {
    let (db, body) = (&ask.app.db, &ask.body);
    let provider = provider_id(text(body, "provider")?)?;
    let proxy = proxy_of(body)?;
    let pool = pool_of(db, body.g("proxyPoolId"))?;
    let entry = ui_entry(&provider);
    let category = entry.g("category").s();
    let by_cookie = category == "webCookie";
    let takes_key = by_cookie || matches!(category, "apikey" | "freeTier") || entry.g("authModes").arr().iter().any(|m| m == "apikey");
    if provider.is_empty() || !(takes_key || own_kind(&provider).is_some()) {
        return refuse(400, "Invalid provider");
    }
    let given = fields(body, "providerSpecificData")?;
    let instead = entry.g("apiKeyOptionalWith").nes().is_some_and(|k| given.g(k).t());
    if !body.g("apiKey").t() && provider != "ollama-local" && !instead {
        return refuse(400, format!("{} is required", if by_cookie { "Cookie value" } else { "API Key" }));
    }
    let name = [text(body, "name")?, text(body, "displayName")?, entry.g("display").g("name").s()].into_iter().find(|n| !n.is_empty());
    let Some(name) = name else { return refuse(400, "Name is required") };

    let mut data = js::spread(&js::empty(), given);
    if provider == "ollama-local" {
        let url = [given.g("baseUrl"), body.g("baseUrl"), body.g("baseURL"), body.g("ollamaHostUrl")].into_iter().find(|v| v.t());
        if url.is_some_and(|u| !u.is_string()) {
            return Err(Stop::Node);
        }
        if !js::trim(url.s()).is_empty() {
            data.set("baseUrl", js::trim(url.s()));
        }
    }
    if let Some(kind) = own_kind(&provider) {
        let Some(node) = nodes::get(db, &provider)? else { return refuse(404, format!("{kind} node not found")) };
        copy_node(&mut data, &provider, &node);
    }
    let mut data = js::spread(&data, &proxy);
    if let Some(pool) = pool {
        data.set("proxyPoolId", pool);
    }
    let or = |k: &str, other: Value| js::or(body.g(k), &other).clone();
    let priority = whole(&or("priority", 1.into()))?.clone();
    let account = obj! {
        "provider": provider, "authType": if by_cookie { "cookie" } else { "apikey" }, "name": name, "apiKey": or("apiKey", "".into()),
        "priority": priority, "globalPriority": or("globalPriority", Value::Null), "defaultModel": or("defaultModel", Value::Null),
        "providerSpecificData": data, "isActive": true, "testStatus": or("testStatus", "unknown".into()),
    };
    made(&obj! { "connection": public(&connections::create(db, &account)?) })
}
/// `POST /api/providers/bulk`: up to 500 accounts, all or none.
pub fn create_all(ask: &Ask) -> Answer {
    let items = ask.body.g("items").arr();
    if items.is_empty() || items.len() > 500 {
        return refuse(400, "items must contain 1-500 connections");
    }
    let mut accounts = vec![];
    for item in items {
        if !item.is_object() {
            return Err(Stop::Node);
        }
        let mut account = obj! {
            "provider": provider_id(text(item, "provider")?)?, "apiKey": trimmed(item, "apiKey"), "name": trimmed(item, "name"),
            "priority": if item.g("priority").is_i64() { item.g("priority").clone() } else { 1.into() }, "testStatus": "unknown",
        };
        account.set_opt("providerSpecificData", item.opt("providerSpecificData").cloned());
        accounts.push(account);
    }
    let valid = |p: &str| matches!(ui_entry(p).g("category").s(), "apikey" | "freeTier" | "webCookie") || own_kind(p).is_some();
    if accounts.iter().any(|a| !valid(a.g("provider").s()) || a.g("apiKey") == "" || a.g("name") == "") {
        return refuse(400, "Every item requires a valid API-key provider, name, and apiKey");
    }
    let mut seen: Vec<String> = vec![];
    for account in &mut accounts {
        let provider = account.g("provider").s().to_owned();
        let key = format!("{provider}:{}", account.g("name").s());
        if seen.contains(&key) {
            return refuse(409, "Duplicate provider/name in batch");
        }
        seen.push(key);
        let Some(kind) = own_kind(&provider) else { continue };
        let Some(node) = nodes::get(&ask.app.db, &provider)? else { return refuse(404, format!("{kind} node not found")) };
        let mut data = js::spread(&js::empty(), fields(account, "providerSpecificData")?);
        copy_node(&mut data, &provider, &node);
        account.set("providerSpecificData", data);
    }
    made(&obj! { "results": connections::create_bulk(&ask.app.db, &accounts)? })
}

// ── changing ────────────────────────────────────────────────────────────────

/// The pools an account goes through: one, or several and how it chooses.
type Pools = (Option<String>, Vec<String>, String);
/// `normalizeProxyPoolUpdate(body)`; `None` when the body does not name them.
fn pools_of(db: &Db, body: &Value) -> Result<Option<Pools>, Stop> {
    if !body.has("proxyPoolIds") {
        let one = body.opt("proxyPoolId").map(|id| pool_of(db, id)).transpose()?;
        return Ok(one.map(|id| (id, vec![], String::new())));
    }
    let mut ids: Vec<String> = vec![];
    for id in body.g("proxyPoolIds").arr() {
        let id = js::trim(&js::to_string(id)).to_owned();
        if !id.is_empty() && !ids.contains(&id) {
            ids.push(id);
        }
    }
    let how = body.g("proxyRotationStrategy").as_str().map_or_else(|| "none".into(), |s| js::trim(s).to_lowercase());
    if !["none", "fill-first", "round-robin", "random", "smart"].contains(&how.as_str()) {
        return refuse(400, "Invalid proxy rotation strategy");
    }
    for id in &ids {
        if pools::get(db, id)?.is_none() {
            return refuse(400, "Proxy pool not found");
        }
    }
    Ok(Some((None, ids, how)))
}
pub fn update(ask: &Ask) -> Answer {
    let (db, body) = (&ask.app.db, &ask.body);
    let Some(existing) = connections::get(db, &ask.id)? else { return refuse(404, "Connection not found") };
    let names_proxy = ["connectionProxyEnabled", "connectionProxyUrl", "connectionNoProxy"].iter().any(|k| body.has(k));
    let proxy = names_proxy.then(|| proxy_of(body)).transpose()?;
    let pools = pools_of(db, body)?;
    text(body, "name")?;
    whole(body.g("priority"))?;
    let mut change = js::empty();
    for k in ["name", "priority", "globalPriority", "defaultModel", "isActive"] {
        change.set_opt(k, body.opt(k).cloned());
    }
    if body.g("apiKey").t() && existing.g("authType") == "apikey" {
        change.set("apiKey", body.g("apiKey").clone());
    }
    for k in ["testStatus", "lastError", "lastErrorAt", "projectId", "isProjectIdManual"] {
        change.set_opt(k, body.opt(k).cloned());
    }
    if existing.has("providerSpecificData") || body.has("providerSpecificData") || proxy.is_some() || pools.is_some() {
        let mut given = js::spread(&js::empty(), fields(body, "providerSpecificData")?);
        // The form cannot show the stored token: empty means unchanged, `null`
        // takes it away.
        let token = uses_aws_form(existing.g("provider").s()).then(|| given.opt("sessionToken").cloned()).flatten();
        if token == Some("".into()) {
            given.del("sessionToken");
        }
        let mut data = js::spread(existing.g("providerSpecificData"), &given);
        if token == Some(Value::Null) {
            data.del("sessionToken");
        }
        if let Some(proxy) = &proxy {
            data = js::spread(&data, proxy);
        }
        if let Some((pool, many, how)) = pools {
            data.set_opt("proxyPoolId", pool.map(Value::from));
            let how = (!many.is_empty()).then(|| Value::from(how));
            data.set_opt("proxyPoolIds", how.is_some().then(|| many.into()));
            data.set_opt("proxyRotationStrategy", how);
        }
        change.set("providerSpecificData", data);
    }
    let updated = connections::update(db, &ask.id, &change)?.ok_or(Stop::Node)?;
    ok(&obj! { "connection": public(&updated) })
}
pub fn delete(ask: &Ask) -> Answer {
    if !connections::delete(&ask.app.db, &ask.id)? {
        return refuse(404, "Connection not found");
    }
    ok(&obj! { "message": "Connection deleted successfully" })
}
