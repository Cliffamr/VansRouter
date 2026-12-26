//! Port of `repos/pricingRepo.js`: user prices over the built-in table.

use crate::{kv, Db, Result};
use std::sync::Arc;
use vr_core::js::{self, J, JMut, Value};
use vr_core::tables;

const TTL_MS: i64 = 5_000;
const SCOPE: &str = "pricing";

pub(crate) struct Cached {
    user: Arc<Value>,
    until: i64,
}

fn user(db: &Db) -> Result<Arc<Value>> {
    let now = js::now_ms();
    if let Some(hit) = &*db.pricing.lock().unwrap() {
        if hit.until > now {
            return Ok(hit.user.clone());
        }
    }
    let user = Arc::new(kv::all(db, SCOPE, Value::Null)?);
    *db.pricing.lock().unwrap() = Some(Cached { user: user.clone(), until: now + TTL_MS });
    Ok(user)
}

/// `getPricing()`: the built-in prices with the user's over them.
pub fn all(db: &Db) -> Result<Value> {
    let mut out = tables::PRICING.g("provider").clone();
    for (provider, models) in user(db)?.as_object().into_iter().flatten().filter(|(_, m)| m.t()) {
        let all = js::ensure_obj(&mut out, provider);
        for (model, own) in models.as_object().into_iter().flatten() {
            let price = if all.g(model).t() { js::spread(all.g(model), own) } else { own.clone() };
            all.set(model, price);
        }
    }
    js::normalize(&mut out);
    Ok(out)
}

/// Price record for a model, `None` when nothing is known about it.
pub fn for_model(db: &Db, provider: &str, model: &str) -> Result<Option<Value>> {
    if model.is_empty() {
        return Ok(None);
    }
    let user = user(db)?;
    let built_in = tables::provider_pricing(provider, model);
    let own = user.g(provider).opt(model).filter(|v| !v.is_null());
    let exact = match (built_in, own) {
        (Some(base), Some(over)) if base.t() => Some(js::spread(base, over)),
        (_, Some(over)) => Some(over.clone()),
        (Some(base), None) => Some(base.clone()),
        (None, None) => None,
    };
    if let Some(p) = exact.filter(|p| !provider.is_empty() && p.t()) {
        return Ok(Some(p));
    }
    Ok(Some(tables::pricing_for_model(provider, model)).filter(|p| p.t()).cloned())
}

/// `calculateCost(provider, model, tokens)`
pub fn cost(db: &Db, provider: &Value, model: &Value, tokens: &Value) -> f64 {
    if !tokens.t() || !provider.t() || !model.t() {
        return 0.0;
    }
    match for_model(db, provider.s(), model.s()) {
        Ok(Some(p)) => tables::cost_from_tokens(tokens, &p),
        _ => 0.0,
    }
}

pub fn invalidate(db: &Db) {
    *db.pricing.lock().unwrap() = None;
}

/// `updatePricing(data)`: `{ provider: { model: prices } }`
pub fn update(db: &Db, data: &Value) -> Result<Value> {
    db.write(|c| {
        for (provider, models) in data.as_object().into_iter().flatten() {
            let mut merged = js::spread(&js::empty(), &kv::get(c, SCOPE, provider)?.unwrap_or(Value::Null));
            for (model, price) in models.as_object().into_iter().flatten() {
                merged.set(model, price.clone());
            }
            kv::put(c, SCOPE, provider, &merged)?;
        }
        Ok(())
    })?;
    invalidate(db);
    kv::all(db, SCOPE, Value::Null)
}

/// Drops the user's price of one model, of a provider, or (without provider) of nothing.
pub fn reset(db: &Db, provider: &str, model: &str) -> Result<Value> {
    if !provider.is_empty() {
        db.write(|c| {
            if model.is_empty() {
                return kv::remove(c, SCOPE, provider);
            }
            let mut left = js::spread(&js::empty(), &kv::get(c, SCOPE, provider)?.unwrap_or(Value::Null));
            left.del(model);
            if left.as_object().is_none_or(|o| o.is_empty()) {
                kv::remove(c, SCOPE, provider)
            } else {
                kv::put(c, SCOPE, provider, &left)
            }
        })?;
        invalidate(db);
    }
    kv::all(db, SCOPE, Value::Null)
}

pub fn reset_all(db: &Db) -> Result<()> {
    db.write(|c| c.run("DELETE FROM kv WHERE scope = ?", &[SCOPE.into()]))?;
    invalidate(db);
    Ok(())
}
