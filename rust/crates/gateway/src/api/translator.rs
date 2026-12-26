//! `/api/translator/translate` and `/send`: the page that shows what becomes of a
//! request on its way.

use super::{ok, quotas, Answer, Ask, Stop};
use crate::executor::{self, Request, Thrown, Upstream};
use crate::http::{Failed, Route};
use crate::reply::{Body, Reply};
use crate::state::{blocking, App};
use crate::{bedrock, devin, log, names, tokens, vertex};
use tokio_util::sync::CancellationToken;
use vr_core::js::{self, J, JMut, Value};
use vr_core::{obj, tables};
use vr_store::connections;

fn refused(status: u16, why: impl Into<String>) -> Answer {
    Ok(Reply::plain(status, &obj! { "success": false, "error": why.into() }))
}
/// `connections.find((c) => c.isActive !== false)`
fn account_of(app: &App, provider: &str) -> Result<Option<Value>, Stop> {
    let all = blocking(|| connections::list(&app.db, Some(provider), None))?;
    Ok(all.into_iter().find(|c| c.g("isActive") != &Value::Bool(false)))
}
fn no_account(provider: &str) -> Answer {
    refused(400, format!("No active connection for provider: {provider}"))
}
/// The fields of an account an executor looks at.
fn credentials_of(c: &Value, more: &[&str]) -> Value {
    let mut out = js::empty();
    for k in ["apiKey", "accessToken", "refreshToken", "projectId", "providerSpecificData"].iter().chain(more) {
        out.set_opt(k, c.opt(k).cloned());
    }
    out
}
/// `translateRequest(source, target, model, body, stream, null, provider)`
fn translated(source: &str, target: &str, model: &str, mut body: Value, provider: &str) -> Value {
    let mut r = vr_translate::Request {
        source,
        target,
        model,
        stream: body.g("stream") != &Value::Bool(false),
        credentials: &mut js::empty(),
        provider,
        strip: &[],
        connection: "",
    };
    let mut out = vr_translate::translate_request(&mut r, &mut body);
    out.del("_toolNameMap");
    out
}

pub async fn translate(ask: &Ask<'_>) -> Answer {
    let (step, body) = (ask.body.g("step"), ask.body.g("body"));
    if !step.t() || !body.t() {
        return refused(400, "Step and body required");
    }
    let request = js::or(body.g("body"), body);
    let done = |result: Value| ok(&obj! { "success": true, "result": result });
    match step.num() {
        Some(1.0 | 2.0) => {
            // Node stumbles over what is no name.
            let Some(name) = request.g("model").nes().filter(|_| request.is_object()) else { return Err(Stop::Node) };
            let found = blocking(|| names::find(&ask.app.db, name))?;
            let source = tables::detect_format(request);
            let (provider, model) = match &found {
                Some((provider, model)) => (Value::from(provider.as_str()), model.as_str()),
                None => (Value::Null, name.strip_prefix("combo/").unwrap_or(name)),
            };
            if step.num() == Some(1.0) {
                return done(obj! { "provider": provider.clone(), "model": model, "sourceFormat": source, "targetFormat": tables::target_format(provider.s(), &js::NULL) });
            }
            done(obj! { "body": translated(source, "openai", model, request.clone(), provider.s()) })
        }
        Some(3.0) => {
            let (provider, model) = (body.g("provider"), body.g("model"));
            if !provider.t() || !model.t() {
                return refused(400, "provider and model required");
            }
            let (Some(provider), Some(model), true) = (provider.as_str(), model.as_str(), request.is_object()) else { return Err(Stop::Node) };
            let Some(c) = account_of(ask.app, provider)? else { return no_account(provider) };
            // Their requests are signed, or are none.
            if !executor::is_native(provider) || bedrock::serves(provider) || vertex::serves(provider) || devin::serves(provider) {
                return Err(Stop::Node);
            }
            let stream = request.g("stream") != &Value::Bool(false);
            let sent = translated("openai", tables::target_format(provider, &js::NULL), model, request.clone(), provider);
            let credentials = credentials_of(&c, &["copilotToken"]);
            let r = Request { provider, model, body: &sent, stream, credentials: &credentials, route: &Route::default(), accounts: 0 };
            match executor::ready(ask.app, &r, &CancellationToken::new()).await {
                Ok(ready) => {
                    let mut headers = js::empty();
                    for (k, v) in &ready.headers {
                        headers.set(k, v.as_str());
                    }
                    done(obj! { "url": ready.url, "headers": headers, "body": (*ready.body).clone() })
                }
                Err(e) => {
                    let why = why(e);
                    log::err(&format!("Error in translator: Error: {}", why.message));
                    refused(500, why.message)
                }
            }
        }
        _ => refused(400, "Invalid step (1-3)"),
    }
}
fn why(e: Thrown) -> Failed {
    match e {
        Thrown::Aborted => Failed::new("This operation was aborted"),
        Thrown::Failed(e) => e,
    }
}

pub async fn send(ask: &Ask<'_>) -> Answer {
    let (app, provider, model, body) = (ask.app, ask.body.g("provider"), ask.body.g("model"), ask.body.g("body"));
    if !provider.t() || !model.t() || !body.t() {
        return refused(400, "provider, model, and body required");
    }
    let (Some(provider), Some(model), true) = (provider.as_str(), model.as_str(), body.is_object()) else { return Err(Stop::Node) };
    let Some(c) = account_of(app, provider)? else { return no_account(provider) };
    if !executor::is_native(provider) || vertex::serves(provider) {
        return Err(Stop::Node);
    }
    let mut credentials = credentials_of(&c, &["idToken", "lastRefreshAt"]);
    credentials.set("connectionId", c.g("id").clone());
    match asked(app, &c, &mut credentials, provider, model, body).await {
        Ok(mut up) if !up.ok() => {
            let text = up.text().await.unwrap_or_default();
            log::err(&format!("[Translator] Provider error {}: {}", up.status, js::head(&text, 500)));
            Ok(Reply::plain(up.status, &obj! { "success": false, "error": format!("Provider error: {}", up.status), "details": text }))
        }
        Ok(up) => {
            let headers = [("content-type", "text/event-stream"), ("cache-control", "no-cache")];
            Ok(Reply { status: 200, headers: headers.map(|(k, v)| (k.to_owned(), v.to_owned())).into(), body: Body::Stream(up.stream()) })
        }
        Err(e) => {
            log::err(&format!("[Translator] Send error: {}: {}", if e.message == "fetch failed" { "TypeError" } else { "Error" }, e.message));
            refused(500, e.message)
        }
    }
}
/// The provider's answer, with a new token if it does not take the old one.
async fn asked(app: &App, c: &Value, credentials: &mut Value, provider: &str, model: &str, body: &Value) -> Result<Upstream, Failed> {
    let (cancel, route) = (CancellationToken::new(), Route::default());
    let mut renewed = false;
    loop {
        let r = Request { provider, model, body, stream: body.g("stream") != &Value::Bool(false), credentials, route: &route, accounts: 0 };
        let ready = executor::ready(app, &r, &cancel).await.map_err(why)?;
        let up = executor::execute(app, &r, &ready, &cancel).await.map_err(why)?;
        if renewed || !matches!(up.status, 401 | 403) {
            return Ok(up);
        }
        let new = tokens::renew_once(app, provider, credentials).await;
        if !new.g("accessToken").t() {
            return Ok(up);
        }
        let kept = quotas::keep(app, c.g("id").s(), &new).map_err(Failed::new)?;
        *credentials = js::spread(credentials, &js::spread(&new, &kept));
        renewed = true;
    }
}
