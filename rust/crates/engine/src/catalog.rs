//! What models.dev knows about models, where it differs from the tables here
//! (`src/lib/modelCatalog/sync.js`).

use std::collections::{HashMap, HashSet};
use vr_core::js::{self, J, JMut, Value};

/// Version of the file, and of `CATALOG_VERSION` there.
pub const VERSION: i64 = 2;
/// Smaller differences of a limit do not count.
const TOLERANCE: f64 = 0.1;

/// `"zai-org/GLM-4.6V:free"` → `"glm-4.6v"`
fn base_id(model: &str) -> String {
    let name = model.rsplit('/').next().unwrap_or(model).to_lowercase();
    name.split(':').next().unwrap_or_default().to_owned()
}
fn kind_of(input: &Value) -> Option<&'static str> {
    Some(match input.as_str()? {
        "image" => "vision",
        "pdf" => "pdf",
        "audio" => "audioInput",
        "video" => "videoInput",
        _ => return None,
    })
}
fn models(provider: &Value) -> impl Iterator<Item = (&String, &Value)> {
    provider.g("models").as_object().into_iter().flatten()
}

/// `build(catalog, entries)`. `names`: what providers are called there.
pub fn build(catalog: &Value, entries: &[Value], names: &Value) -> Value {
    let mut local: HashMap<&str, Vec<&str>> = HashMap::new();
    for e in entries {
        let id = e.g("provider").s();
        let ids = local.entry(names.g(id).nes().unwrap_or(id)).or_default();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let mut takes = js::empty();
    let mut known: HashMap<&str, HashMap<String, &Value>> = HashMap::new();
    for (id, provider) in catalog.as_object().into_iter().flatten() {
        let ids = local.get(id.as_str()).cloned().unwrap_or_else(|| vec![id]);
        let (mut own, mut seen) = (HashMap::new(), HashSet::new());
        for (name, model) in models(provider) {
            let base = base_id(name);
            own.insert(base.clone(), model);
            if !seen.insert(base.clone()) {
                continue;
            }
            let mut declared = js::empty();
            model.g("modalities").g("input").arr().iter().filter_map(kind_of).for_each(|k| declared.set(k, true));
            if declared.as_object().is_none_or(|d| d.is_empty()) {
                continue;
            }
            for place in ids.iter().copied().chain((!ids.contains(&id.as_str())).then_some(id.as_str())) {
                takes.set(&format!("{place}:{base}"), declared.clone());
            }
        }
        known.insert(id, own);
    }
    let mut limits = js::empty();
    for e in entries {
        let (provider, model, now) = (e.g("provider").s(), e.g("model").s(), e.g("current"));
        let Some(entry) = [provider, names.g(provider).s()].iter().find(|id| catalog.g(id).t()).and_then(|id| known.get(id)?.get(&base_id(model))) else { continue };
        let changed = |name: &str, own: &str| {
            let (there, here) = (js::to_number(entry.g("limit").g(name)), js::to_number(now.g(own)));
            (there > 0.0 && (there - here).abs() / here > TOLERANCE).then(|| entry.g("limit").g(name).clone())
        };
        let mut delta = js::empty();
        if !e.g("contextLength").t() && let Some(n) = changed("context", "contextWindow") {
            delta.set("contextWindow", n);
        }
        if let Some(n) = changed("output", "maxOutput") {
            delta.set("maxOutput", n);
        }
        if delta.as_object().is_some_and(|d| !d.is_empty()) {
            js::ensure_obj(&mut limits, provider).set(model, delta);
        }
    }
    vr_core::obj! { "models": takes, "providers": limits }
}

/// `slim(catalog)`: the same list with less about each model.
pub fn slim(catalog: &Value) -> Value {
    let mut out = js::empty();
    for (id, provider) in catalog.as_object().into_iter().flatten() {
        let mut all = js::empty();
        for (name, model) in models(provider) {
            let inputs: Vec<Value> = model.g("modalities").g("input").arr().iter().filter(|x| *x != "text").cloned().collect();
            let mut short = vr_core::obj! { "i": inputs };
            short.set_opt("c", model.g("limit").opt("context").cloned());
            short.set_opt("o", model.g("limit").opt("output").cloned());
            short.set_opt("r", Some(model.g("reasoning")).filter(|r| r.t()).cloned());
            all.set(name, short);
        }
        out.set(id, all);
    }
    out
}
