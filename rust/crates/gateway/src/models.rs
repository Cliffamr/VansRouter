//! The model list: port of `src/sse/services/allowedModels.js` and the
//! `/v1/models` routes.
//!
//! A few providers are asked for their models with their own sign-in. That
//! code is in Node, so a list that needs it comes from there.

use crate::http::{Call, Headers, Http, Route};
use crate::reply::Reply;
use crate::state::{blocking, App};
use crate::{auth, log, media};
use futures_util::future::join_all;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::jsre;
use vr_core::obj;
use vr_core::tables::{self, is_anthropic_compatible, is_openai_compatible};
use vr_store::{combos, connections, models, settings, Db};

const LLM: &str = "llm";
const ALL_KINDS: [&str; 10] = [LLM, "tts", "embedding", "image", "imageToText", "stt", "video", "webSearch", "webFetch", "systemone"];
const LIST_TTL_MS: i64 = 15_000;
const ALLOWED_TTL_MS: i64 = 30_000;
const FETCHED_TTL_MS: i64 = 300_000;
/// `OPENCODE_FREE_MODEL_IDS`
pub const OPENCODE_FREE: [&str; 7] = [
    "beam-free",
    "mimo-v2.6-flash-free",
    "nemotron-3.5-super-vl-free",
    "deepseek-v4.1-flash-free",
    "glm-5.3-flash-free",
    "nemotron-3.5-lightning-free",
    "minimax-m3.1-flash-free",
];
/// Providers whose live model list Node fetches.
const LIVE_IN_NODE: [&str; 6] = ["commandcode", "kiro", "qoder", "github", "grok-cli", "cursor"];

/// The answer has to come from Node.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InNode;

type Timed<T> = Mutex<HashMap<String, (T, i64)>>;
#[derive(Default)]
pub struct Models {
    lists: Timed<Arc<Vec<Value>>>,
    allowed: Mutex<Option<(Arc<HashSet<String>>, i64)>>,
    fetched: Timed<Vec<String>>,
}
fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Entry {
    id: String,
    owner: String,
    kind: Option<String>,
    capabilities: Value,
}
impl Entry {
    fn new(owner: &str, model: &str) -> Self {
        Entry { id: format!("{owner}/{model}"), owner: owner.to_owned(), kind: None, capabilities: Value::Null }
    }
    fn of_kind(owner: &str, model: &str, kind: &str) -> Self {
        Entry { kind: Some(kind.to_owned()), ..Self::new(owner, model) }
    }
}

// ── provider facts ──────────────────────────────────────────────────────────

/// A field of the dashboard's provider entry.
pub fn field(entry: &'static Value, key: &str) -> &'static Value {
    entry.opt(key).unwrap_or_else(|| entry.g("media").g(key))
}
fn serves(entry: &'static Value, kind: &str) -> bool {
    field(entry, "serviceKinds").arr().iter().any(|k| k == kind)
}
fn has(kinds: &[&str], kind: &str) -> bool {
    kinds.contains(&kind)
}
fn matches_kinds(provider: &str, kinds: &[&str]) -> bool {
    let own = field(ui_entry(provider), "serviceKinds").arr();
    if own.is_empty() { has(kinds, LLM) } else { own.iter().any(|k| has(kinds, k.s())) }
}
/// `AI_PROVIDERS[id]`
pub fn ui_entry(id: &str) -> &'static Value {
    let e = tables::ui_provider(id);
    if e.g("id") == id { e } else { tables::ui_providers().iter().find(|e| e.g("id") == id).copied().unwrap_or(&NULL) }
}
fn kind_of(model: &Value) -> &'static str {
    match js::or(model.g("kind"), model.g("type")).s() {
        "image" => "image",
        "video" => "video",
        "tts" => "tts",
        "embedding" => "embedding",
        "stt" => "stt",
        "imageToText" => "imageToText",
        "systemone" => "systemone",
        _ => LLM,
    }
}
fn guess_kind(model: &str) -> &'static str {
    let m = model.to_lowercase();
    if m.contains("embed") {
        "embedding"
    } else if jsre!("tts|speech|audio|voice").test(&m) {
        "tts"
    } else if jsre!("image|imagen|dall-?e|flux|sdxl|sd-|stable-diffusion").test(&m) {
        "image"
    } else {
        LLM
    }
}
/// `isConfiguredMediaModel(alias, modelId)`
fn is_media_model(alias: &str, model: &str) -> bool {
    let p = tables::ui_provider(alias);
    if !p.t() {
        return false;
    }
    let by_name: &[(&str, &[&str], &str)] = &[
        ("search", &["searchConfig", "searchViaChat"], "webSearch"),
        ("fetch", &["fetchConfig"], "webFetch"),
        ("stt", &["sttConfig"], "stt"),
        ("tts", &["ttsConfig"], "tts"),
        ("image", &["imageConfig"], "image"),
        ("video", &["videoConfig"], "video"),
    ];
    by_name.iter().any(|(name, configs, kind)| *name == model && (configs.iter().any(|c| field(p, c).t()) || serves(p, kind)))
        || ["ttsConfig", "sttConfig", "imageConfig", "embeddingConfig"]
            .iter()
            .any(|c| field(p, c).g("models").arr().iter().any(|m| m.g("id") == model))
}
/// `appendConfiguredMediaModels(…)`
fn add_media(out: &mut Vec<Entry>, info: &'static Value, alias: &str, kinds: &[&str], off: impl Fn(&str) -> bool) {
    if !info.t() || alias.is_empty() {
        return;
    }
    for (kind, config, plain) in [("tts", "ttsConfig", true), ("stt", "sttConfig", true), ("image", "imageConfig", false), ("embedding", "embeddingConfig", false)] {
        if !has(kinds, kind) {
            continue;
        }
        let c = field(info, config);
        if c.g("models").is_array() {
            let ids = c.g("models").arr().iter().filter_map(|m| m.g("id").nes()).filter(|id| !off(id));
            out.extend(ids.map(|id| Entry::of_kind(alias, id, kind)));
        } else if plain && c.t() {
            out.push(Entry::of_kind(alias, kind, kind));
        }
    }
    if has(kinds, "webSearch") && (field(info, "searchConfig").t() || field(info, "searchViaChat").t() || serves(info, "webSearch")) {
        out.push(Entry::of_kind(alias, "search", "webSearch"));
    }
    if has(kinds, "webFetch") && (field(info, "fetchConfig").t() || serves(info, "webFetch")) {
        out.push(Entry::of_kind(alias, "fetch", "webFetch"));
    }
}

// ── combos ──────────────────────────────────────────────────────────────────

/// `comboSeatCapabilities(seat)`
fn seat_capabilities(seat: &str) -> Option<Value> {
    let (alias, model) = seat.split_once('/').filter(|(a, _)| !a.is_empty())?;
    Some(tables::capabilities(tables::provider_of_alias(alias), model))
}
/// `aggregateComboCapabilities(models, comboLookup, resolveCaps, depth)`
fn combo_capabilities(members: &Value, all: &[Value], depth: u32) -> Option<Value> {
    let names: Vec<&str> = members.arr().iter().filter_map(|m| m.as_str()).collect();
    if names.is_empty() || depth > 6 {
        return None;
    }
    let caps: Vec<Value> = names
        .iter()
        .map(|full| {
            let name = full.strip_prefix("combo/").unwrap_or(full);
            // As in `Object.fromEntries`, the last combo of a name counts.
            if let Some(c) = all.iter().rev().find(|c| c.g("name") == name).filter(|c| c.g("models").t()) {
                return combo_capabilities(c.g("models"), all, depth + 1).or_else(|| seat_capabilities(name)).unwrap_or_else(|| tables::capabilities("", name));
            }
            let (alias, model) = full.split_once('/').unwrap_or(("", full));
            let own = tables::capabilities(alias, model);
            seat_capabilities(full).map_or(own.clone(), |o| js::spread(&own, &o))
        })
        .collect();
    let any = |key: &str| caps.iter().any(|c| c.g(key) == &Value::Bool(true));
    let fold = |key: &str, start: f64, f: fn(f64, f64) -> f64| js::n(caps.iter().map(|c| js::opt_to_number(c.opt(key))).fold(start, f));
    let first = &caps[0];
    Some(obj! {
        "vision": any("vision"), "pdf": any("pdf"), "audioInput": any("audioInput"), "videoInput": any("videoInput"),
        "imageOutput": any("imageOutput"), "audioOutput": any("audioOutput"), "search": any("search"),
        "tools": caps.iter().all(|c| c.g("tools") == &Value::Bool(true)),
        "reasoning": js::U(first.opt("reasoning")), "thinkingFormat": js::U(first.opt("thinkingFormat")),
        "thinkingCanDisable": js::U(first.opt("thinkingCanDisable")), "thinkingRange": js::U(first.opt("thinkingRange")),
        "contextWindow": fold("contextWindow", f64::INFINITY, js::min), "maxOutput": fold("maxOutput", f64::NEG_INFINITY, js::max),
    })
}

// ── asking providers ────────────────────────────────────────────────────────

fn ids_of(raw: &[Value], wanted: impl Fn(&str) -> bool) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for m in raw {
        let id = [m.g("id"), m.g("name"), m.g("model")].into_iter().find(|v| v.t()).and_then(|v| v.as_str());
        if let Some(id) = id.filter(|id| wanted(id) && !out.iter().any(|o| o == id)) {
            out.push(id.to_owned());
        }
    }
    out
}
fn not_blank(id: &str) -> bool {
    !js::trim(id).is_empty()
}
async fn get_json(http: &Http, url: &str, headers: Headers, limit: u64) -> Option<Value> {
    let load = async {
        let r = http.fetch(Call::get(url, headers, &Route::default())).await.ok()?;
        if !r.status().is_success() {
            return Some(Value::Null);
        }
        js::parse_bytes(&r.bytes().await.ok()?).ok()
    };
    tokio::time::timeout(Duration::from_millis(limit), load).await.ok()?
}
fn json_header() -> Headers {
    vec![("content-type".into(), "application/json".into())]
}
fn values(v: &Value) -> Vec<Value> {
    v.as_object().map(|o| o.values().cloned().collect()).unwrap_or_default()
}

impl Models {
    /// Forgets lists after a change in the dashboard.
    pub fn forget(&self) {
        locked(&self.lists).clear();
        *locked(&self.allowed) = None;
        locked(&self.fetched).retain(|k, _| k.starts_with("catalog:"));
    }
    fn fresh(&self, key: &str) -> Option<Vec<String>> {
        locked(&self.fetched).get(key).filter(|(_, until)| *until > js::now_ms()).map(|(ids, _)| ids.clone())
    }
    fn stale(&self, key: &str) -> Vec<String> {
        locked(&self.fetched).get(key).map(|(ids, _)| ids.clone()).unwrap_or_default()
    }
    fn keep(&self, key: String, ids: &[String]) {
        locked(&self.fetched).insert(key, (ids.to_vec(), js::now_ms() + FETCHED_TTL_MS));
    }

    /// `fetchModelsFetcherIds(providerId, providerInfo)`
    pub async fn catalog(&self, http: &Http, provider: &str, info: &'static Value) -> Vec<String> {
        let fetcher = field(info, "modelsFetcher");
        let Some(url) = fetcher.g("url").nes() else { return vec![] };
        let key = format!("catalog:{provider}");
        if let Some(ids) = self.fresh(&key) {
            return ids;
        }
        let Some(data) = get_json(http, url, json_header(), 8000).await else { return self.stale(&key) };
        if data.is_null() {
            return vec![];
        }
        let raw = if data.is_array() {
            data.arr().to_vec()
        } else if data.g("data").is_array() {
            data.g("data").arr().to_vec()
        } else if data.g("models").is_object() {
            values(data.g("models"))
        } else if data.g("results").is_array() {
            data.g("results").arr().to_vec()
        } else {
            let entry = [provider, tables::ui_alias(info).unwrap_or("")].into_iter().map(|k| data.g(k)).find(|v| v.t()).unwrap_or(&NULL);
            values(entry.g("models"))
        };
        let free = fetcher.g("type") == "opencode-free";
        let ids = ids_of(&raw, |id| if free { OPENCODE_FREE.contains(&id) } else { not_blank(id) });
        self.keep(key, &ids);
        ids
    }

    /// The models of providers that need no account, as those tell anyone.
    pub async fn open(&self, http: &Http) -> Vec<(&'static Value, Vec<String>)> {
        let open = tables::ui_providers().iter().filter(|p| p.g("noAuth").t() && field(p, "modelsFetcher").t());
        join_all(open.map(|p| async { (*p, self.catalog(http, p.g("id").s(), p).await) })).await
    }

    /// `fetchCompatibleModelIds(connection)`
    async fn compatible(&self, http: &Http, c: &Value) -> Vec<String> {
        let (provider, api_key) = (c.g("provider").s(), c.g("apiKey").s());
        let base = js::trim(c.g("providerSpecificData").g("baseUrl").s());
        let base = base.strip_suffix('/').unwrap_or(base);
        if api_key.is_empty() || base.is_empty() {
            return vec![];
        }
        let key = format!("{provider}:{base}:{api_key}");
        if let Some(ids) = self.fresh(&key) {
            return ids;
        }
        let (mut url, mut headers) = (format!("{base}/models"), json_header());
        if is_openai_compatible(provider) {
            headers.push(("authorization".into(), format!("Bearer {api_key}")));
        } else {
            if let Some(b) = url.strip_suffix("/messages/models") {
                url = format!("{b}/models");
            }
            headers.push(("x-api-key".into(), api_key.to_owned()));
            headers.push(("anthropic-version".into(), "2023-06-01".into()));
        }
        let load = async {
            let r = media::guarded_fetch(http, &url, headers, None).await.ok()?;
            if !r.status().is_success() {
                return Some(None);
            }
            js::parse_bytes(&r.bytes().await.ok()?).ok().map(Some)
        };
        match tokio::time::timeout(Duration::from_secs(5), load).await.ok().flatten() {
            None => self.stale(&key),
            Some(None) => vec![],
            Some(Some(data)) => {
                let raw = if data.is_array() { &data } else { ["data", "models", "results"].into_iter().map(|k| data.g(k)).find(|v| v.t()).unwrap_or(&NULL) };
                let ids = ids_of(raw.arr(), not_blank);
                self.keep(key, &ids);
                ids
            }
        }
    }
}

/// `resolveClinepassModels(credentials)` for a connection with an API key.
async fn clinepass(http: &Http, key: &str) -> Vec<String> {
    let headers = vec![("accept".to_owned(), "application/json".to_owned()), ("authorization".to_owned(), format!("Bearer {key}"))];
    let data = get_json(http, "https://api.cline.bot/api/v1/models", headers, 5000).await.unwrap_or(Value::Null);
    let list = if data.is_array() { data.arr() } else { data.g("data").arr() };
    list.iter().filter_map(|m| m.g("id").s().strip_prefix("cline-pass/")).map(str::to_owned).collect()
}

// ── the list ────────────────────────────────────────────────────────────────

struct Data {
    /// The first active connection of each provider.
    active: Vec<Value>,
    combos: Vec<Value>,
    custom: Vec<Value>,
    aliases: Value,
    disabled: Value,
}
impl Data {
    fn load(db: &Db) -> Result<Data, InNode> {
        // Without connections or combos Node lists everything it knows.
        let all = connections::list(db, None, None).map_err(|_| InNode)?;
        let mut active: Vec<Value> = vec![];
        for c in all {
            if c.g("isActive") != &Value::Bool(false) && !active.iter().any(|a| a.g("provider") == c.g("provider")) {
                active.push(c);
            }
        }
        Ok(Data {
            active,
            combos: combos::list(db).map_err(|_| InNode)?,
            custom: models::custom(db).unwrap_or_default(),
            aliases: models::aliases(db).unwrap_or_default(),
            disabled: models::disabled(db).unwrap_or_default(),
        })
    }
    fn off(&self, alias: &str, model: &str) -> bool {
        self.disabled.g(alias).arr().iter().any(|m| m == model)
    }
    /// Models that have an alias of their own, for a provider known by `names`.
    fn aliased(&self, names: &[&str]) -> Vec<String> {
        let of = |full: &str| names.iter().find_map(|n| full.strip_prefix(n)?.strip_prefix('/').map(str::to_owned));
        values(&self.aliases).iter().filter_map(|v| of(v.as_str()?)).filter(|id| not_blank(id)).collect()
    }
}
fn unique(lists: impl IntoIterator<Item = Vec<String>>) -> Vec<String> {
    let mut seen = HashSet::new();
    lists.into_iter().flatten().filter(|id| seen.insert(id.clone())).collect()
}

struct Builder<'a> {
    app: &'a App,
    data: &'a Data,
    kinds: &'a [&'a str],
    /// Only what is known without asking a provider.
    offline: bool,
    /// Leave out lists that only Node can fetch instead of giving up.
    partial: bool,
}
impl Builder<'_> {
    async fn connected(&self, c: &Value) -> Result<Vec<Entry>, InNode> {
        let (d, kinds) = (self.data, self.kinds);
        let provider = c.g("provider").s();
        let psd = c.g("providerSpecificData");
        let short = tables::alias_of(provider);
        let alias = js::trim(psd.g("prefix").nes().unwrap_or_else(|| tables::provider_alias(provider)));
        let known = tables::provider_models(short);
        let info = ui_entry(provider);
        let chosen: Vec<String> = unique([psd.g("enabledModels").arr().iter().filter_map(|m| m.as_str()).filter(|m| not_blank(m)).map(str::to_owned).collect()]);
        let explicit = !psd.g("enabledModels").arr().is_empty();
        let mut raw = if explicit { chosen } else { known.iter().map(|m| m.g("id").s().to_owned()).collect() };
        let (compatible, ask) = (is_openai_compatible(provider) || is_anthropic_compatible(provider), !self.offline);
        if compatible && raw.is_empty() && ask && !jsre!(r"[-_][0-9a-f]{8,}$", "i").test(provider) {
            raw = self.app.models.compatible(&self.app.http, c).await;
        }
        if ask && !explicit {
            if field(info, "liveCatalog") == &Value::Bool(true) && field(info, "modelsFetcher").t() {
                raw = unique([raw, self.app.models.catalog(&self.app.http, provider, info).await]);
            }
            if provider == "clinepass" && c.g("apiKey").t() {
                raw = unique([raw, clinepass(&self.app.http, c.g("apiKey").s()).await]);
            } else if (LIVE_IN_NODE.contains(&provider) || provider == "clinepass") && !self.partial {
                return Err(InNode);
            }
        }
        let names = [alias, short, provider];
        let bare = |id: String| names.iter().find_map(|n| id.strip_prefix(n)?.strip_prefix('/')).map(str::to_owned).unwrap_or(id);
        let raw = raw.into_iter().map(bare).filter(|id| not_blank(id)).collect();
        let mut custom_kinds: HashMap<String, String> = HashMap::new();
        let mut custom = vec![];
        for m in d.custom.iter().filter(|m| m.g("id").t() && names.iter().any(|n| m.g("providerAlias") == n)) {
            let kind = js::or(m.g("kind"), m.g("type")).nes().unwrap_or(LLM);
            let id = js::to_string(m.g("id"));
            let id = js::trim(&id);
            if (has(kinds, kind) || (kind == "imageToText" && has(kinds, LLM))) && !id.is_empty() {
                custom_kinds.insert(id.to_owned(), kind.to_owned());
                custom.push(id.to_owned());
            }
        }
        let free = field(info, "modelsFetcher").g("type") == "opencode-free";
        let mut out = vec![];
        for id in unique([raw, custom, d.aliased(&names)]) {
            if free && !OPENCODE_FREE.contains(&id.as_str()) {
                continue;
            }
            let custom = custom_kinds.get(&id);
            let kind = known.iter().rev().find(|m| m.g("id") == id.as_str()).map(kind_of);
            let kind = kind.or(custom.map(String::as_str)).unwrap_or_else(|| guess_kind(&id));
            if !(has(kinds, kind) || (kind == "imageToText" && has(kinds, LLM))) || names.iter().any(|n| d.off(n, &id)) {
                continue;
            }
            let mut e = Entry::new(alias, &id);
            let service = tables::capabilities_from_service_kind(custom.map_or("", String::as_str));
            if service.t() {
                e.capabilities = service.clone();
            } else if kind == LLM {
                e.capabilities = tables::capabilities(provider, &id);
            }
            out.push(e);
        }
        add_media(&mut out, info, alias, kinds, |id| d.off(alias, id) || d.off(short, id));
        Ok(out)
    }
    /// Providers that need no account.
    async fn open(&self, info: &'static Value) -> Vec<Entry> {
        let (d, provider) = (self.data, info.g("id").s());
        let alias = tables::ui_alias(info).unwrap_or(provider);
        let known = tables::provider_models(alias);
        let fetched = self.app.models.catalog(&self.app.http, provider, info).await;
        let names = [alias, provider];
        let custom = d.custom.iter().filter(|m| m.g("id").t() && (!m.g("type").t() || m.g("type") == LLM) && names.iter().any(|n| m.g("providerAlias") == n));
        let custom = custom.map(|m| js::trim(&js::to_string(m.g("id"))).to_owned()).filter(|id| !id.is_empty()).collect();
        let free = field(info, "modelsFetcher").g("type") == "opencode-free";
        let mut out = vec![];
        for id in unique([known.iter().map(|m| m.g("id").s().to_owned()).collect(), fetched, custom, d.aliased(&names)]) {
            if free && !OPENCODE_FREE.contains(&id.as_str()) {
                continue;
            }
            let kind = known.iter().rev().find(|m| m.g("id") == id.as_str()).map_or_else(|| guess_kind(&id), kind_of);
            if has(self.kinds, kind) && !d.off(alias, &id) {
                out.push(Entry::new(alias, &id));
            }
        }
        add_media(&mut out, info, alias, self.kinds, |id| d.off(alias, id));
        out
    }
    /// `buildAllModelEntries(…)`
    async fn all(&self) -> Result<Vec<Entry>, InNode> {
        let (d, kinds) = (self.data, self.kinds);
        let mut out = vec![];
        for c in d.combos.iter().filter(|c| has(kinds, c.g("kind").nes().unwrap_or(LLM))) {
            let mut e = Entry::new("combo", &js::to_string(c.g("name")));
            match c.g("kind").s() {
                k @ ("webSearch" | "webFetch") => e.kind = Some(k.to_owned()),
                _ => e.capabilities = combo_capabilities(c.g("models"), &d.combos, 0).unwrap_or_default(),
            }
            out.push(e);
        }
        let connected = d.active.iter().filter(|c| matches_kinds(c.g("provider").s(), kinds));
        for entries in join_all(connected.map(|c| self.connected(c))).await {
            out.extend(entries?);
        }
        let open = tables::ui_providers().iter().filter(|p| {
            let id = p.g("id").s();
            !d.active.iter().any(|c| c.g("provider") == id)
                && matches_kinds(id, kinds)
                && (p.g("noAuth").t()
                    || (has(kinds, "webSearch") && (field(p, "searchConfig").t() || field(p, "searchViaChat").t()))
                    || (has(kinds, "webFetch") && field(p, "fetchConfig").t()))
        });
        out.extend(join_all(open.map(|p| self.open(p))).await.into_iter().flatten());
        Ok(out)
    }
}

/// `buildModelsList(kinds, { skipDynamicFetch })`
pub async fn list(app: &App, kinds: &[&str], offline: bool) -> Result<Arc<Vec<Value>>, InNode> {
    let mut sorted = kinds.to_vec();
    sorted.sort_unstable();
    let key = format!("{}:{offline}", sorted.join(","));
    let now = js::now_ms();
    if let Some((list, _)) = locked(&app.models.lists).get(&key).filter(|(_, until)| *until > now) {
        return Ok(list.clone());
    }
    let data = blocking(|| Data::load(&app.db))?;
    let entries = Builder { app, data: &data, kinds, offline, partial: false }.all().await?;
    let mut seen = HashSet::new();
    let mut out = vec![];
    for e in entries {
        if !seen.insert(e.id.clone()) {
            continue;
        }
        let (alias, model) = e.id.split_once('/').unwrap_or(("", ""));
        let owner = if e.owner.is_empty() { alias } else { &e.owner };
        let mut m = obj! { "id": e.id.as_str(), "object": "model", "owned_by": owner };
        if let Some(kind) = &e.kind {
            m.set("kind", kind.as_str());
        }
        if e.capabilities.t() {
            m.set("capabilities", e.capabilities.clone());
        }
        if e.kind.as_deref().is_none_or(|k| k == LLM) {
            for (name, cap) in [("context_length", "contextWindow"), ("max_completion_tokens", "maxOutput")] {
                if e.capabilities.g(cap).is_number() {
                    m.set(name, e.capabilities.g(cap).clone());
                }
            }
            if !alias.is_empty() {
                if let Some(levels) = tables::thinking_levels(tables::provider_of_alias(owner), model).filter(|l| !l.is_empty()) {
                    m.set("thinking_levels", Value::from(levels));
                }
            }
        }
        out.push(m);
    }
    if out.is_empty() {
        let hidden = |id: &str| id.strip_prefix("oc/").is_some_and(|m| !OPENCODE_FREE.contains(&m));
        out.extend(blocking(|| models::cached(&app.db)).into_iter().filter(|m| !hidden(m.g("id").s()) && seen.insert(m.g("id").s().to_owned())));
    }
    let out = Arc::new(out);
    locked(&app.models.lists).insert(key, (out.clone(), now + LIST_TTL_MS));
    if !out.is_empty() {
        let (db, list) = (app.db.clone(), out.clone());
        tokio::task::spawn_blocking(move || {
            let _ = models::save_cached(&db, &list);
        });
    }
    Ok(out)
}

/// `isModelAllowed(model, apiKeyInfo)` for providers this program talks to.
pub async fn is_allowed(app: &App, model: &str, key: &Value) -> bool {
    if !key.t() {
        return true;
    }
    let now = js::now_ms();
    let hit = locked(&app.models.allowed).as_ref().filter(|(_, until)| *until > now).map(|(ids, _)| ids.clone());
    let ids = match hit {
        Some(ids) => ids,
        None => {
            let Ok(data) = blocking(|| Data::load(&app.db)) else { return true };
            let all = Builder { app, data: &data, kinds: &ALL_KINDS, offline: false, partial: true }.all().await.unwrap_or_default();
            let ids = Arc::new(all.into_iter().map(|e| e.id).collect::<HashSet<_>>());
            *locked(&app.models.allowed) = Some((ids.clone(), now + ALLOWED_TTL_MS));
            ids
        }
    };
    ids.contains(model) || model.split_once('/').is_some_and(|(alias, m)| is_media_model(alias, m))
}

// ── routes ──────────────────────────────────────────────────────────────────

/// `GET /v1/models` and `GET /v1/models/{kind}`
pub async fn answer(app: &App, headers: &Value, kind: Option<&str>) -> Result<Reply, InNode> {
    let refuse = |status, message: String, kind: &str| Ok(Reply::json(status, &obj! { "error": obj! { "message": message, "type": kind } }));
    let kinds: &[&str] = match kind {
        None => &[LLM],
        Some("image") => &["image"],
        Some("tts") => &["tts"],
        Some("stt") => &["stt"],
        Some("embedding") => &["embedding"],
        Some("video") => &["video"],
        Some("image-to-text") => &["imageToText"],
        Some("web") => &["webSearch", "webFetch"],
        Some(k) => {
            let message = format!("Unknown model kind: {k}. Supported: image, tts, stt, embedding, video, image-to-text, web");
            return refuse(404, message, "invalid_request_error");
        }
    };
    let settings = blocking(|| settings::get(&app.db)).map_err(|_| InNode)?;
    let mut key = Value::Null;
    if settings.g("requireApiKey").t() {
        let given = auth::api_key(headers);
        if given.is_empty() {
            return refuse(401, "Missing API key".into(), "authentication_error");
        }
        key = blocking(|| vr_store::keys::validate(&app.db, given)).map_err(|_| InNode)?.unwrap_or_default();
        if !key.t() {
            return refuse(401, "Invalid API key".into(), "authentication_error");
        }
    }
    let data = |list: &[Value]| Ok(Reply::json(200, &obj! { "object": "list", "data": Value::Array(list.to_vec()) }));
    if kind.is_some() && key.t() && !kinds.iter().any(|k| auth::kind_allowed(&key, k)) {
        return data(&[]);
    }
    let offline = kind.is_none() && headers.g("x-9r-internal-models-fetch") == "1";
    let all = list(app, kinds, offline).await?;
    if !key.t() {
        return data(&all);
    }
    let mut owners: HashMap<String, bool> = HashMap::new();
    let mut may = |m: &Value| {
        let (id, owner) = (m.g("id").s(), m.g("owned_by").s());
        let combo = owner == "combo";
        let name = if combo { id.strip_prefix("combo/").unwrap_or(id) } else { id.split_once('/').map_or(owner, |(a, _)| a) };
        *owners.entry(format!("{combo}:{name}")).or_insert_with(|| {
            if combo { auth::combo_allowed(&key, name) } else { blocking(|| auth::provider_allowed(&app.db, &key, name)) }
        })
    };
    let own_kind = |m: &Value| kind.is_some() || auth::kind_allowed(&key, m.g("kind").nes().unwrap_or(LLM));
    let kept: Vec<Value> = all.iter().filter(|m| own_kind(m) && may(m)).cloned().collect();
    log::debug("AUTH", || format!("models: {} of {} for API key", kept.len(), all.len()));
    data(&kept)
}
