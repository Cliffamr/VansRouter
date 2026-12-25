//! What a model name means: port of `src/sse/services/model.js`.

use vr_core::js::{Value, J};
use vr_core::tables;
use vr_store::{combos, connections, models, nodes, Db, Result};

/// First parts of model names that always mean a built-in provider.
fn is_reserved(prefix: &str) -> bool {
    matches!(prefix, "xmtp" | "xiaomi-tokenplan") || tables::is_provider_name(prefix)
}
/// `getModelInfo(modelStr)`: provider and model, or nothing for a combo and for
/// a name that means nothing.
pub fn find(db: &Db, model: &str) -> Result<Option<(String, String)>> {
    if let Some(name) = model.strip_prefix("combo/") {
        if combos::by_name(db, name)?.is_some() {
            return Ok(None);
        }
    }
    if let Some((prefix, rest)) = model.split_once('/') {
        if !is_reserved(prefix) {
            for kind in ["openai-compatible", "anthropic-compatible", "custom-embedding"] {
                if let Some(n) = nodes::list(db, Some(kind))?.iter().find(|n| n.g("prefix") == prefix) {
                    return Ok(Some((n.g("id").s().to_owned(), rest.to_owned())));
                }
            }
        }
        let provider = if prefix == "xmtp" { "xiaomi-tokenplan" } else { tables::resolve_provider_alias(prefix) };
        return Ok(Some((provider.to_owned(), rest.to_owned())));
    }
    if model.is_empty() || combos::by_name(db, model)?.is_some() {
        return Ok(None);
    }
    let (mut provider, name) = tables::model_info(model, &models::aliases(db)?);
    if provider == "anthropic" {
        let active = |p| connections::list(db, Some(p), Some(true)).map(|l| !l.is_empty());
        if !active("anthropic")? && active("claude")? {
            provider = "claude".into();
        }
    }
    Ok(Some((provider, name)))
}
/// `getComboModels(modelStr)`
pub fn members(db: &Db, model: &str) -> Result<Option<Vec<Value>>> {
    let name = match model.strip_prefix("combo/") {
        Some(name) => name,
        None if model.contains('/') => return Ok(None),
        None => model,
    };
    Ok(combos::by_name(db, name)?.map(|c| c.g("models").arr().to_vec()).filter(|m| !m.is_empty()))
}
