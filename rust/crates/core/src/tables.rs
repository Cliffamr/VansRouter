//! Provider, model, capability and pricing tables.
//!
//! The data lives in `../data/*.json`, generated from the JS sources by
//! `scripts/export-data.mjs`. The lookups mirror `open-sse/providers/*.js`,
//! `open-sse/config/providerModels.js` and `open-sse/services/{model,provider}.js`.

use crate::js::{self, *};
use crate::obj;
use crate::re::JsRegex;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{LazyLock, OnceLock, RwLock};

macro_rules! table {
    ($name:ident, $file:literal) => {
        pub static $name: LazyLock<Value> = LazyLock::new(|| js::parse(include_str!(concat!("../data/", $file))).expect($file));
    };
}
table!(REGISTRY, "registry.json");
table!(PROVIDERS, "providers.json");
table!(PROVIDER_MODELS, "models.json");
table!(PROVIDER_MEDIA, "media.json");
table!(ALIASES, "aliases.json");
table!(CAPS, "capabilities.json");
table!(PRICING, "pricing.json");
table!(THINKING, "thinking.json");
table!(ERRORS, "errors.json");
table!(SIGNATURES, "signatures.json");
table!(NODE_ONLY, "nodeOnly.json");
table!(DASHBOARD, "dashboard.json");
table!(NAMES, "names.json");
// The models models.dev is asked about, with the limits known here.
table!(CATALOG_ENTRIES, "catalog.json");

fn re_of(v: &Value) -> JsRegex {
    let r = v.g("$re");
    JsRegex::new(r.at(0).s(), r.at(1).s())
}

/// `PROVIDERS[id]`
pub fn provider(id: &str) -> &'static Value {
    PROVIDERS.g(id)
}
pub fn quirk(id: &str, name: &str) -> &'static Value {
    provider(id).g("quirks").g(name)
}
/// Providers whose requests only the Node side makes.
pub fn node_only(id: &str) -> bool {
    NODE_ONLY.arr().iter().any(|p| p == id)
}
/// Registry entry by provider id.
pub fn registry_entry(id: &str) -> &'static Value {
    static BY_ID: LazyLock<HashMap<&'static str, &'static Value>> = LazyLock::new(|| REGISTRY.arr().iter().map(|e| (e.g("id").s(), e)).collect());
    BY_ID.get(id).copied().unwrap_or(&NULL)
}

// ── glob matching ───────────────────────────────────────────────────────────

/// `matchPattern(pattern, model)`: `*` globs, case-insensitive, anchored.
pub fn match_pattern(pattern: &str, model: &str) -> bool {
    glob_lower(&pattern.to_lowercase(), &model.to_lowercase())
}
fn glob_lower(p: &str, m: &str) -> bool {
    let mut parts = p.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = m.strip_prefix(first) else { return false };
    let mids: Vec<&str> = parts.collect();
    let Some((last, mids)) = mids.split_last() else { return rest.is_empty() };
    for part in mids {
        match rest.find(part) {
            Some(i) => rest = &rest[i + part.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}
fn base_model(model: &str) -> &str {
    model.rsplit('/').next().unwrap_or(model)
}

struct Glob {
    pattern: String,
    provider: Option<&'static str>,
    value: &'static Value,
}
fn globs(list: &'static Value, value: &str) -> Vec<Glob> {
    list.arr()
        .iter()
        .map(|e| Glob { pattern: e.g("pattern").s().to_lowercase(), provider: e.g("provider").nes(), value: e.g(value) })
        .collect()
}

// ── synced model catalog (DATA_DIR/model-catalog.json) ──────────────────────

static CATALOG_FILE: OnceLock<PathBuf> = OnceLock::new();
type Catalog = Option<(std::time::SystemTime, std::sync::Arc<Value>)>;
static CATALOG: RwLock<Catalog> = RwLock::new(None);

/// `installCatalogSource()`: enable limits/modalities synced from models.dev.
pub fn install_catalog(file: PathBuf) {
    let _ = CATALOG_FILE.set(file);
}
fn catalog() -> Option<std::sync::Arc<Value>> {
    let file = CATALOG_FILE.get()?;
    let mtime = std::fs::metadata(file).and_then(|m| m.modified()).ok()?;
    if let Some((t, v)) = CATALOG.read().unwrap().as_ref() {
        if *t == mtime {
            return Some(v.clone());
        }
    }
    let v = std::sync::Arc::new(std::fs::read_to_string(file).ok().and_then(|t| js::parse_ok(&t)).unwrap_or(Value::Null));
    *CATALOG.write().unwrap() = Some((mtime, v.clone()));
    Some(v)
}
fn catalog_id(model: &str) -> String {
    let id = base_model(model).to_lowercase();
    id.split(':').next().unwrap_or("").to_string()
}

// ── capabilities ────────────────────────────────────────────────────────────

const NOT_VISION: &str = r"(^|[-_/:.])(image|img)([-_/:.]|$)|stable-image|gen[0-9]_image|nanobanana|imagine|t2v|i2v|flux|dall|sdxl|diffusion|embed|rerank|guard|moderation|tts|stt|whisper|voice|speech|audio";
const VISION_NAME: &str = r"(^|[-_/:.])(vision|vl|vlm|multimodal|omni|visual)([-_/:.]|$)|[0-9]\.[0-9]+v([-_/:.]|$)|(^|[-_/:.])glm-[0-9]+v([-_/:.]|$)|(^|[-_/:.])(llava|pixtral|internvl|cogvlm|minicpm-v|moondream|idefics|fuyu)";
pub fn looks_like_vision_model(id: &str) -> bool {
    !id.is_empty() && !jsre!(NOT_VISION, "i").test(id) && jsre!(VISION_NAME, "i").test(id)
}

fn refine(base: &Value, provider: &str, model: &str) -> Value {
    let mut r = spread(CAPS.g("default"), base);
    if let Some(c) = catalog() {
        if !provider.is_empty() {
            let id = catalog_id(model);
            let m = c.g("models").g(&format!("{provider}:{id}"));
            for k in ["vision", "pdf", "audioInput", "videoInput"] {
                if m.g(k) == &Value::Bool(true) {
                    r.set(k, true);
                }
            }
            let by = c.g("providers").g(provider);
            let limits = or(by.g(model), by.g(&id));
            for k in ["contextWindow", "maxOutput"] {
                if to_number(limits.g(k)) > 0.0 {
                    r.set(k, limits.g(k).clone());
                }
            }
        }
    }
    if !r.g("vision").t() && looks_like_vision_model(model) {
        r.set("vision", true);
    }
    r
}

fn commandcode_text_only(model: &str) -> bool {
    let key = model.to_lowercase();
    CAPS.g("commandcodeTextOnly").arr().iter().any(|id| {
        let base = base_model(id.s());
        id.s() == key || key == base || key.ends_with(&format!("/{base}"))
    })
}

/// `getCapabilitiesForModel(provider, model)`; an empty provider is `null`.
pub fn capabilities(provider: &str, model: &str) -> Value {
    static PATTERNS: LazyLock<Vec<Glob>> = LazyLock::new(|| globs(CAPS.g("pattern"), "caps"));
    let default = CAPS.g("default");
    if model.is_empty() {
        return default.clone();
    }
    let base = base_model(model);
    if provider == "commandcode" || provider == "cmc" {
        return spread(
            default,
            &json!({
                "reasoning": true, "thinkingFormat": "commandcode", "thinkingEffortSupported": true,
                "vision": !commandcode_text_only(model), "contextWindow": 1000000, "maxOutput": 384000,
            }),
        );
    }
    if !provider.is_empty() {
        let p = CAPS.g("provider").g(provider);
        for id in [model, base] {
            if p.g(id).t() {
                return spread(default, p.g(id));
            }
        }
    }
    for id in [base, model] {
        let m = CAPS.g("model").g(id);
        if m.t() {
            return refine(m, provider, model);
        }
    }
    let (b, m) = (base.to_lowercase(), model.to_lowercase());
    match PATTERNS.iter().find(|g| glob_lower(&g.pattern, &b) || glob_lower(&g.pattern, &m)) {
        Some(g) => refine(g.value, provider, model),
        None => refine(&NULL, provider, model),
    }
}
/// `capabilitiesFromServiceKind(kind)`
pub fn capabilities_from_service_kind(kind: &str) -> &'static Value {
    CAPS.g("serviceKind").g(kind)
}
pub fn is_gemini4_model(model: &str) -> bool {
    jsre!(r"(?:^|\/)gemini-4(?:$|[-.])", "i").test(model)
}

// ── pricing ─────────────────────────────────────────────────────────────────

/// `PROVIDER_PRICING[provider]?.[model]`
pub fn provider_pricing(provider: &str, model: &str) -> Option<&'static Value> {
    PRICING.g("provider").g(provider).opt(model)
}

/// `getPricingForModel(provider, model)`
pub fn pricing_for_model(provider: &str, model: &str) -> &'static Value {
    static PATTERNS: LazyLock<Vec<Glob>> = LazyLock::new(|| globs(PRICING.g("pattern"), "pricing"));
    if model.is_empty() {
        return &NULL;
    }
    let p = PRICING.g("provider").g(provider).g(model);
    if !provider.is_empty() && p.t() {
        return p;
    }
    let base = base_model(model);
    for id in [base, model] {
        let m = PRICING.g("model").g(id);
        if m.t() {
            return m;
        }
    }
    let (b, m) = (base.to_lowercase(), model.to_lowercase());
    PATTERNS.iter().find(|g| glob_lower(&g.pattern, &b) || glob_lower(&g.pattern, &m)).map_or(&NULL, |g| g.value)
}
/// `calculateCostFromTokens(tokens, pricing)`
pub fn cost_from_tokens(tokens: &Value, pricing: &Value) -> f64 {
    if !tokens.t() || !pricing.t() {
        return 0.0;
    }
    let first = |keys: &[&str]| keys.iter().map(|k| tokens.g(k)).find(|v| v.t()).map_or(0.0, to_number);
    let rate = |a: &str, b: &str| {
        let v = if pricing.g(a).t() { pricing.opt(a) } else { pricing.opt(b) };
        opt_to_number(v) / 1_000_000.0
    };
    let input = first(&["prompt_tokens", "input_tokens"]);
    let cached = first(&["cached_tokens", "cache_read_input_tokens"]);
    let creation = first(&["cache_creation_input_tokens"]);
    let mut cost = js::max(0.0, input - cached - creation) * rate("input", "input");
    if cached > 0.0 {
        cost += cached * rate("cached", "input");
    }
    cost += first(&["completion_tokens", "output_tokens"]) * rate("output", "output");
    let reasoning = first(&["reasoning_tokens"]);
    if reasoning > 0.0 {
        cost += reasoning * rate("reasoning", "output");
    }
    if creation > 0.0 {
        cost += creation * rate("cache_creation", "input");
    }
    cost
}

// ── thinking levels ─────────────────────────────────────────────────────────

/// `parseClaudeVersion` + `resolveKiroEffortPath(model)`
pub fn kiro_effort_path(model: &str) -> Option<&'static str> {
    let normalized = model.to_lowercase().replace('-', ".");
    if jsre!(r"(?:^|[/.])gpt[/.]5[/.]6(?:[/.]|$)").test(&normalized) {
        return Some("reasoning");
    }
    if !normalized.contains("claude") {
        return None;
    }
    let (major, minor) = parse_claude_version(model)?;
    let date_suffix = minor.is_some_and(|m| m >= 1000);
    if major < 4 || (major == 4 && (minor.is_none_or(|m| m <= 5) || date_suffix)) {
        None
    } else {
        Some("output_config")
    }
}
/// `getThinkingLevels(provider, model)`
pub fn thinking_levels(provider: &str, model: &str) -> Option<Vec<&'static str>> {
    static PATTERNS: LazyLock<Vec<Glob>> = LazyLock::new(|| globs(THINKING.g("patterns"), "levels"));
    if provider == "kiro" && kiro_effort_path(model).is_none() {
        return None;
    }
    let caps = capabilities(provider, model);
    if !caps.g("reasoning").t() {
        return None;
    }
    let base_id = jsre!(r"\([^()]+\)\s*$").replace(model, "");
    let m = model.to_lowercase();
    let list = |v: &'static Value| v.arr().iter().map(|x| x.s()).collect::<Vec<_>>();
    let own = if provider == "codex" {
        provider_models("cx").iter().find(|e| e.g("id").s() == base_id).map_or(&NULL, |e| e.g("thinkingLevels"))
    } else {
        &NULL
    };
    let hit = PATTERNS.iter().find(|g| g.provider.is_none_or(|p| p == provider) && glob_lower(&g.pattern, &m)).map_or(&NULL, |g| g.value);
    let formats = THINKING.g("formatLevels").g(caps.g("thinkingFormat").s());
    let mut levels = if own.t() {
        list(own)
    } else if hit.t() {
        list(hit)
    } else if is_openai_compatible(provider) && jsre!(r"(?:^|\/)gpt-(?:5\.6|6)(?:[.-]|$)", "i").test(&base_id) {
        list(THINKING.g("fullLadder"))
    } else if formats.t() {
        list(formats)
    } else {
        list(THINKING.g("base"))
    };
    if caps.g("thinkingCanDisable") == &Value::Bool(false) {
        levels.retain(|l| *l != "none");
    }
    Some(levels)
}

// ── model lists ─────────────────────────────────────────────────────────────

pub fn strip_thinking_suffix(model: &str) -> String {
    match jsre!(r"^(.*)\([^()]+\)\s*$").exec(model) {
        Some(m) => js::trim(m.get(model, 1)).to_string(),
        None => model.to_string(),
    }
}
pub fn normalize_model_id(id: &str) -> String {
    jsre!(r"(\d)-(\d)").replace_all(id, "$1.$2").into_owned()
}
pub fn provider_models(alias: &str) -> &'static [Value] {
    PROVIDER_MODELS.g(alias).arr()
}
pub fn default_model(alias: &str) -> Option<&'static str> {
    provider_models(alias).first().and_then(|m| m.g("id").nes())
}
pub fn alias_of(provider_id: &str) -> &str {
    ALIASES.g("idToAlias").g(provider_id).nes().unwrap_or(provider_id)
}
pub fn models_by_provider_id(provider_id: &str) -> &'static [Value] {
    provider_models(alias_of(provider_id))
}
fn is_opencode_alias(a: &str) -> bool {
    a.is_empty() || ["oc", "opencode", "ocg", "opencode-go", "ocz", "opencode-zen"].contains(&a)
}
pub fn is_muse_spark_model(id: &str) -> bool {
    let clean = jsre!(r"\([^()]+\)\s*$").replace(id, "");
    jsre!(r"^muse[-_]?spark(?:$|[-_:.\s])", "i").test(base_model(js::trim(&clean)))
}
pub fn is_deepseek_model(id: &str) -> bool {
    let clean = jsre!(r"\([^()]+\)\s*$").replace(id, "");
    base_model(js::trim(&clean)).to_lowercase().starts_with("deepseek-")
}
/// `opencodeFamilyFormats(modelId)`
pub fn opencode_family_formats(id: &str) -> &'static Value {
    static FAMILIES: LazyLock<Vec<(JsRegex, &'static Value)>> =
        LazyLock::new(|| ALIASES.g("opencodeFamilies").arr().iter().map(|f| (re_of(f.g("match")), f)).collect());
    let base = jsre!(r"\([^()]+\)\s*$").replace(id, "");
    let base = js::trim(&base);
    if id.is_empty() {
        return &NULL;
    }
    FAMILIES.iter().find(|(re, _)| re.test(base)).map_or(&NULL, |(_, f)| f)
}
/// `findModel(models, modelId, aliasOrId)`
pub fn find_model(alias: &str, id: &str) -> &'static Value {
    let models = provider_models(alias);
    let base = strip_thinking_suffix(id);
    let by = |want: &str| models.iter().find(|m| m.g("id").s() == want);
    if let Some(m) = models.iter().find(|m| m.g("id").s() == id || m.g("id").s() == base) {
        return m;
    }
    if !alias.is_empty() {
        if let Some(m) = by(&format!("{alias}/{base}")) {
            return m;
        }
    }
    if alias != "kr" && alias != "kiro" {
        return &NULL;
    }
    let normalized = normalize_model_id(&base);
    if normalized == base {
        return &NULL;
    }
    by(&normalized).unwrap_or(&NULL)
}
pub fn model_target_format(alias: &str, id: &str) -> Option<&'static str> {
    if is_opencode_alias(alias) && is_muse_spark_model(id) {
        return Some("openai-responses");
    }
    if !PROVIDER_MODELS.has(alias) {
        return None;
    }
    let found = find_model(alias, id);
    if found.t() {
        return found.g("targetFormat").nes();
    }
    if is_opencode_alias(alias) {
        return opencode_family_formats(id).g("targetFormat").nes();
    }
    None
}
pub fn model_supported_formats(alias: &str, id: &str) -> Value {
    if !PROVIDER_MODELS.has(alias) {
        return Value::Null;
    }
    let found = find_model(alias, id);
    if found.t() {
        let f = found.g("supportedFormats");
        return if f.t() { f.clone() } else { Value::Null };
    }
    if is_opencode_alias(alias) {
        let f = opencode_family_formats(id).g("supportedFormats");
        return if f.t() { f.clone() } else { json!(["openai"]) };
    }
    Value::Null
}
pub fn model_type(alias: &str, id: &str) -> Option<&'static str> {
    let f = find_model(alias, id);
    f.g("kind").nes().or(f.g("type").nes())
}
pub fn model_strip(alias: &str, id: &str) -> Vec<&'static str> {
    find_model(alias, id).g("strip").arr().iter().map(|s| s.s()).collect()
}
pub fn model_quota_family(alias: &str, id: &str) -> &'static str {
    find_model(alias, id).g("quotaFamily").nes().unwrap_or("normal")
}
fn split_suffix(id: &str) -> (&str, &str) {
    match jsre!(r"\([^()]+\)\s*$").find(id) {
        Some((a, _)) => (js::trim(&id[..a]), &id[a..]),
        None => (id, ""),
    }
}
/// `getModelUpstreamId(aliasOrId, modelId, clientBody)`
pub fn model_upstream_id(alias: &str, id: &str, client: &Value) -> String {
    let tier_of = |v: &str| match v {
        "xhigh" | "max" => "high".to_string(),
        "minimal" => "low".to_string(),
        _ => v.to_string(),
    };
    let (base, suffix) = split_suffix(id);
    // `suffix.slice(1, -1)`: a trailing space after the paren stays part of it.
    let mut tier = if suffix.is_empty() { String::new() } else { tier_of(&js::trim(&js::slice(suffix, 1, Some(-1))).to_lowercase()) };
    if tier.is_empty() && client.objlike() {
        let reasoning = client.g("reasoning").g("effort");
        let raw = or(or(client.g("reasoning_effort"), client.g("output_config").g("effort")), reasoning);
        if let Some(e) = raw.nes() {
            tier = tier_of(js::trim(&e.to_lowercase()));
        } else if client.g("thinking").objlike() {
            let b = opt_to_number(client.g("thinking").opt("budget_tokens"));
            if b.is_finite() && b > 0.0 {
                tier = if b > 16384.0 { "high" } else if b <= 4096.0 { "low" } else { "medium" }.into();
            }
        }
    }
    let mut found = &NULL;
    if !tier.is_empty() {
        found = find_model(alias, &format!("{base}-{tier}"));
    }
    if !found.t() {
        found = find_model(alias, base);
    }
    if let Some(resolved) = found.g("upstreamModelId").nes().or(found.g("id").nes()) {
        let (rbase, preset) = split_suffix(resolved);
        let tail = if !suffix.is_empty() {
            suffix.to_string()
        } else if !preset.is_empty() && !tier.is_empty() {
            format!("({tier})")
        } else {
            preset.to_string()
        };
        return format!("{rbase}{tail}");
    }
    if alias == "cx" {
        if let Some(b) = base.strip_suffix("-review") {
            return format!("{b}{suffix}");
        }
    }
    format!("{base}{suffix}")
}

// ── model strings ───────────────────────────────────────────────────────────

/// `resolveProviderAlias(aliasOrId)`
pub fn resolve_provider_alias(a: &str) -> &str {
    ALIASES.g("toProvider").g(a).nes().unwrap_or(a)
}
/// Whether a model prefix names a built-in provider (`RESERVED_PROVIDER_PREFIXES`).
pub fn is_provider_name(prefix: &str) -> bool {
    static NAMES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
        let names = |e: &'static Value| [e.g("id"), e.g("alias")].into_iter().chain(e.g("aliases").arr()).filter_map(|n| n.nes());
        REGISTRY.arr().iter().flat_map(names).collect()
    });
    NAMES.contains(prefix)
}
/// `AI_PROVIDERS`: the dashboard's providers, category by category.
pub fn ui_providers() -> &'static [&'static Value] {
    static LIST: LazyLock<Vec<&'static Value>> = LazyLock::new(|| {
        let of = |category: &'static str| REGISTRY.arr().iter().filter(move |e| e.g("category") == category);
        ["free", "freeTier", "oauth", "apikey", "webCookie"].into_iter().flat_map(of).collect()
    });
    &LIST
}
/// `alias` of a dashboard provider.
pub fn ui_alias(entry: &'static Value) -> Option<&'static str> {
    entry.g("uiAlias").nes().or(entry.g("alias").nes())
}
/// `getProviderByAlias(name)`: a dashboard provider by alias or id, else null.
pub fn ui_provider(name: &str) -> &'static Value {
    static BY_NAME: LazyLock<HashMap<&'static str, &'static Value>> = LazyLock::new(|| {
        let mut m = HashMap::new();
        for e in ui_providers() {
            for name in ui_alias(e).into_iter().chain([e.g("id").s()]).chain(e.g("aliases").arr().iter().map(|a| a.s())) {
                m.entry(name).or_insert(*e);
            }
        }
        m
    });
    BY_NAME.get(name).copied().unwrap_or(&NULL)
}
/// `resolveProviderId(aliasOrId)` of `shared/constants/providers.js`
pub fn resolve_provider_id(name: &str) -> &str {
    ui_provider(name).g("id").nes().unwrap_or(name)
}
/// `ALIAS_TO_ID[alias] || alias` of `shared/constants/providers.js`
pub fn id_of_alias(alias: &str) -> &str {
    let named = |e: &&&'static Value| ui_alias(e) == Some(alias) || e.g("aliases").arr().iter().any(|a| a == alias);
    ui_providers().iter().rev().find(named).map_or(alias, |e| e.g("id").s())
}
/// The provider behind the first part of a listed model id
/// (`ALIAS_TO_PROVIDER_ID` of `allowedModels.js`).
pub fn provider_of_alias(alias: &str) -> &str {
    static BY_ALIAS: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
        let mut m = HashMap::new();
        if let Value::Object(o) = ALIASES.g("idToAlias") {
            m.extend(o.iter().map(|(id, alias)| (alias.s(), id.as_str())));
        }
        for e in ui_providers() {
            let id = e.g("id").s();
            m.extend(ui_alias(e).into_iter().chain(e.g("aliases").arr().iter().map(|a| a.s())).map(|a| (a, id)));
        }
        m
    });
    BY_ALIAS.get(alias).copied().unwrap_or(alias)
}
/// `getProviderAlias(providerId)`
pub fn provider_alias(id: &str) -> &str {
    static BY_ID: LazyLock<HashMap<&'static str, &'static str>> =
        LazyLock::new(|| ui_providers().iter().filter_map(|e| Some((e.g("id").s(), ui_alias(e)?))).collect());
    BY_ID.get(id).copied().unwrap_or(id)
}
/// `parseModel(modelStr)`
pub fn parse_model(s: &str) -> Value {
    match s.split_once('/') {
        _ if s.is_empty() => json!({ "provider": null, "model": null, "isAlias": false, "providerAlias": null }),
        Some((p, m)) => json!({ "provider": resolve_provider_alias(p), "model": m, "isAlias": false, "providerAlias": p }),
        None => json!({ "provider": null, "model": s, "isAlias": true, "providerAlias": null }),
    }
}
/// `resolveModelAliasFromMap(alias, aliases)` → `(provider, model)`
pub fn resolve_model_alias(alias: &str, aliases: &Value) -> Option<(String, String)> {
    let r = aliases.g(alias);
    if let Some((p, m)) = r.s().split_once('/') {
        return Some((resolve_provider_alias(p).into(), m.into()));
    }
    let (p, m) = (r.g("provider"), r.g("model"));
    (p.t() && m.t()).then(|| (resolve_provider_alias(p.s()).into(), to_string(m)))
}
pub fn infer_provider(model: &str) -> &'static str {
    static PREFIXES: LazyLock<Vec<(JsRegex, &'static str)>> =
        LazyLock::new(|| ALIASES.g("modelPrefixes").arr().iter().map(|e| (re_of(e.at(0)), e.at(1).s())).collect());
    let m = model.to_lowercase();
    PREFIXES.iter().find(|(re, _)| re.test(&m)).map_or("openai", |(_, p)| p)
}
/// `getModelInfoCore(modelStr, aliases)` → `(provider, model)`
pub fn model_info(s: &str, aliases: &Value) -> (String, String) {
    if let Some((p, m)) = s.split_once('/') {
        return (resolve_provider_alias(p).into(), m.into());
    }
    resolve_model_alias(s, aliases)
        .or_else(|| resolve_model_alias(s, ALIASES.g("builtinModels")))
        .unwrap_or_else(|| (infer_provider(s).into(), s.into()))
}

// ── formats and transports (services/provider.js) ───────────────────────────

pub fn is_openai_compatible(p: &str) -> bool {
    p.starts_with("openai-compatible-")
}
pub fn is_anthropic_compatible(p: &str) -> bool {
    p.starts_with("anthropic-compatible-")
}
/// `resolveOpenAICompatibleApiType(provider, credentials)`
pub fn openai_compatible_api_type(p: &str, credentials: &Value) -> &'static str {
    match credentials.g("providerSpecificData").g("apiType").s() {
        "chat" => "chat",
        "responses" => "responses",
        _ if is_openai_compatible(p) && p.contains("responses") => "responses",
        _ => "chat",
    }
}
/// `getTargetFormat(provider, credentials)`
pub fn target_format(p: &str, credentials: &Value) -> &'static str {
    if is_openai_compatible(p) {
        return if openai_compatible_api_type(p, credentials) == "responses" { "openai-responses" } else { "openai" };
    }
    if is_anthropic_compatible(p) {
        return "claude";
    }
    let c = provider(p);
    or(c, provider("openai")).g("format").nes().unwrap_or("openai")
}
/// `resolveTransport(provider, sourceFormat)`
pub fn resolve_transport(p: &str, source: &str) -> &'static Value {
    provider(p).g("transports").arr().iter().find(|t| t.g("format").s() == source).unwrap_or(&NULL)
}
/// `detectFormat(body)`
pub fn detect_format(b: &Value) -> &'static str {
    let input = b.g("input");
    if input.t() && (input.is_array() || input.is_string()) && !b.g("messages").t() {
        return "openai-responses";
    }
    if b.g("request").g("contents").t() && b.g("userAgent").s() == "antigravity" {
        return "antigravity";
    }
    if b.g("contents").is_array() {
        return "gemini";
    }
    if ["stream_options", "response_format", "logit_bias", "user"].iter().any(|k| b.g(k).t())
        || ["logprobs", "top_logprobs", "n", "presence_penalty", "frequency_penalty"].iter().any(|k| b.has(k))
    {
        return "openai";
    }
    if let Value::Array(messages) = b.g("messages") {
        if !messages.is_empty() && !b.g("model").s().contains('/') {
            if b.g("system").t() || b.g("anthropic_version").t() {
                return "claude";
            }
            let (mut claude_image, mut openai_image, mut claude_tool) = (false, false, false);
            for c in messages.iter().flat_map(|m| m.g("content").arr()) {
                match c.g("type").s() {
                    "image" if c.g("source").g("type").s() == "base64" => claude_image = true,
                    "image_url" if c.g("image_url").g("url").t() => openai_image = true,
                    "tool_use" | "tool_result" => claude_tool = true,
                    _ => {}
                }
            }
            if claude_image || claude_tool {
                return "claude";
            }
            if openai_image {
                return "openai";
            }
        }
        if b.has("system") || b.g("anthropic_version").t() {
            return "claude";
        }
    }
    "openai"
}

/// `parseClaudeVersion(model)`
pub fn parse_claude_version(model: &str) -> Option<(i64, Option<i64>)> {
    let m = model.to_lowercase().replace('-', ".");
    let c = jsre!(r"(?:^|[/.])claude(?:[/.][a-z]+)*[/.](\d+)(?:[/.](\d+))?(?:[/.]|$)").exec(&m)?;
    Some((c.get(&m, 1).parse().ok()?, c.opt(&m, 2).and_then(|x| x.parse().ok())))
}

/// `{ id, name }` of a model for lists; unknown ids keep their own name.
pub fn model_name(alias: &str, id: &str) -> String {
    find_model(alias, id).g("name").nes().unwrap_or(id).to_string()
}
pub fn provider_config(p: &str) -> Value {
    if is_openai_compatible(p) {
        let format = if openai_compatible_api_type(p, &NULL) == "responses" { "openai-responses" } else { "openai" };
        return spread(provider("openai"), &obj! { "format": format, "baseUrl": "https://api.openai.com/v1" });
    }
    if is_anthropic_compatible(p) {
        return spread(provider("anthropic"), &obj! { "format": "claude", "baseUrl": "https://api.anthropic.com/v1" });
    }
    or(provider(p), provider("openai")).clone()
}
