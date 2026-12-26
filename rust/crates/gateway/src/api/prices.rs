//! `/api/pricing`: the built-in prices and the user's own.

use super::{name, ok, refuse, Answer, Ask, Stop};
use vr_core::js::J;
use vr_store::pricing;

pub fn show(ask: &Ask) -> Answer {
    ok(&pricing::all(&ask.app.db)?)
}
/// Body: `{ provider: { model: { input, output, … } } }`.
pub fn change(ask: &Ask) -> Answer {
    for (provider, models) in ask.body.as_object().into_iter().flatten() {
        name(provider)?;
        if !models.objlike() {
            return refuse(400, format!("Invalid pricing for provider: {provider}"));
        }
        for (model, price) in models.as_object().ok_or(Stop::Node)? {
            name(model)?;
            if !price.objlike() {
                return refuse(400, format!("Invalid pricing for model: {provider}/{model}"));
            }
            for (field, value) in price.as_object().ok_or(Stop::Node)? {
                if !["input", "output", "cached", "reasoning", "cache_creation"].contains(&field.as_str()) {
                    return refuse(400, format!("Invalid pricing field: {field} for {provider}/{model}"));
                }
                if value.num().is_none_or(|n| n < 0.0) {
                    return refuse(400, format!("Invalid pricing value for {field} in {provider}/{model}: must be non-negative number"));
                }
            }
        }
    }
    ok(&pricing::update(&ask.app.db, &ask.body)?)
}
pub fn reset(ask: &Ask) -> Answer {
    let (provider, model) = (name(ask.query("provider"))?, name(ask.query("model"))?);
    if provider.is_empty() {
        pricing::reset_all(&ask.app.db)?;
    } else {
        pricing::reset(&ask.app.db, provider, model)?;
    }
    show(ask)
}
