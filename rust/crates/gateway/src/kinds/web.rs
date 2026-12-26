//! `/v1/search` and `/v1/web/fetch`, where requests name a provider in place of
//! a model: `src/sse/handlers/{search,fetch}.js`.

use super::*;

/// The provider asked for, or a combo of them.
fn asked(body: &Value) -> Option<&Value> {
    body.opt(if body.g("provider").t() { "provider" } else { "model" })
}
pub fn is_ours(db: &Db, settings: &Value, kind: Kind, body: &Value) -> vr_store::Result<bool> {
    let ours = |name: &str| {
        let provider = tables::resolve_provider_id(name);
        let usual = kind == Kind::Fetch || search::is_usual(provider, body);
        let lender = search::borrows_from(kind, provider);
        Ok(usual && super::is_ours(db, kind, provider, "")? && lender.map_or(Ok(true), |p| super::is_ours(db, kind, p, ""))?)
    };
    match asked(body).and_then(|name| name.nes()) {
        Some(name) if body.is_object() => all_ours(db, settings, kind, name, ours),
        _ => Ok(body.is_object()),
    }
}

pub async fn handle(mut job: Job, kind: Kind, body: Value) -> Reply {
    let asked = asked(&body);
    announce(&job, &js::opt_to_string(asked));
    let asked = asked.unwrap_or(&NULL);
    if let Err(refusal) = admit(&mut job, kind, asked) {
        return refusal;
    }
    if kind == Kind::Search && js::trim(body.g("query").s()).is_empty() {
        return missing(kind, "query");
    }
    if kind == Kind::Fetch && let Err(refusal) = check_page(body.g("url")).await {
        return refusal;
    }
    let asked = asked.s().to_owned();
    over_models(job, kind, body, &asked).await
}
/// Pages inside the user's own network are not fetched.
async fn check_page(page: &Value) -> Result<(), Reply> {
    let Some(page) = page.nes() else { return Err(missing(Kind::Fetch, "url")) };
    let (line, text) = match url::Url::parse(page) {
        Err(_) => ("Invalid URL", "Invalid URL format"),
        Ok(url) => match media::public_address(&url).await {
            Ok(_) => return Ok(()),
            Err(why) => ("Blocked URL", why),
        },
    };
    log::warn(Kind::Fetch.tag(), log::with(line, &obj! { "url": page }));
    Err(error(400, text))
}

/// `handleSingleProviderSearch(…)` and `handleSingleProviderFetch(…)`
pub async fn one(job: &Job, kind: Kind, body: &Value, asked: &str) -> Reply {
    let (tag, search) = (kind.tag(), kind == Kind::Search);
    let refuse = |status, line: &str, data: Value, text: String| {
        log::warn(tag, log::with(line, &data));
        error(status, &text)
    };
    let entry = tables::ui_provider(asked);
    let Some(provider) = entry.g("id").nes() else {
        return refuse(400, "Unknown provider", obj! { "provider": asked }, format!("Unknown provider: {asked}"));
    };
    let (what, able) = if search { ("web search", search::is_able(provider)) } else { ("web fetch", fetch::config(provider).t()) };
    if !able {
        let line = format!("Provider does not support {what}");
        return refuse(400, &line, obj! { "provider": provider }, format!("Provider {provider} does not support {what}"));
    }
    if let Err(refusal) = admit_provider(job, kind, provider) {
        return refusal;
    }
    let (place, name) = if search { ("search", "Search") } else { ("fetch", "Fetch") };
    let model = format!("{}/{place}", tables::ui_alias(entry).unwrap_or(provider));
    if !models::is_allowed(&job.app, &model, &job.client.key).await {
        let text = format!("Model \"{model}\" is not available. Only models listed in /v1/models can be used.");
        return refuse(404, &format!("{name} model not in available models list"), obj! { "model": model }, text);
    }
    if asked == provider {
        log::info("ROUTING", format!("Provider: {provider}"));
    } else {
        log::info("ROUTING", format!("{asked} → {provider}"));
    }
    let order = Order { job, kind, provider, model: "" };
    if !entry.g("noAuth").t() {
        return order.serve(&Lookup(body)).await;
    }
    log::info("AUTH", format!("\x1b[32m{provider} no-auth mode\x1b[0m"));
    let refuse = |f| if search { search::refusal(f) } else { f.reply() };
    Lookup(body).ask(&order, &NULL).await.unwrap_or_else(refuse)
}
/// Body of the request.
struct Lookup<'a>(&'a Value);
impl Work for Lookup<'_> {
    async fn ask(&self, o: &Order<'_>, account: &Value) -> Result<Reply, Fault> {
        match o.kind {
            Kind::Search => search::ask(o, self.0, account).await,
            _ => fetch::ask(o, self.0, account).await,
        }
    }
}
