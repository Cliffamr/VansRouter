//! OpenCode Go, and OpenCode Zen with the user's own key: port of
//! `executors/opencode-go.js` and of what `executors/opencode.js` does for them.
//!
//! The free models of Zen are only for OpenCode's own program. The code that
//! makes requests look like that program (its name, ids in its form, tools it
//! has) is not here, and requests for these models go to Node. What a paid key
//! may use is asked for under the name of this program.

use crate::executor::{apply_auth, reasoning_content, Request, Sending};
use crate::http::{self, Headers};
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::{jsre, obj, tables};
use vr_translate::session::resolve_session_identity;

const GO: &str = "https://opencode.ai/inference/go";
const ZEN: &str = "https://opencode.ai/zen/v1";
/// Models of Go that speak Claude's format when nothing else is said.
const MESSAGES: [&str; 8] = ["minimax-m3", "minimax-m2.7", "minimax-m2.5", "qwen3.8-max", "qwen3.8-flash", "qwen3.7-max", "qwen3.7-plus", "qwen3.6-plus"];

pub fn serves(provider: &str) -> bool {
    matches!(provider, "opencode-go" | "opencode-zen")
}
/// Whether only OpenCode's own program may use a model of Zen.
pub fn is_free(provider: &str, model: &str) -> bool {
    let model = base_model(model);
    provider == "opencode-zen" && (model.contains("free") || crate::models::OPENCODE_FREE.contains(&model.as_str()))
}
/// Accounts Node has to serve: without a key they count as OpenCode's own
/// program, and with a proxy pool Node looks for another way out.
pub fn can_sign_in(provider: &str, account: &Value) -> bool {
    let own = account.g("providerSpecificData");
    let pool = ["proxyPoolId", "connectionProxyPoolId", "connectionProxyEnabled"].iter().any(|k| own.g(k).t());
    provider != "opencode-zen" || ((account.g("apiKey").t() || account.g("accessToken").t()) && !pool)
}

/// `baseModelId(model)`
fn base_model(model: &str) -> String {
    js::trim(&jsre!(r"\([^()]+\)\s*$").replace(model, "")).to_owned()
}
/// `isResponsesModel(model)` for Go, `laneFor(model, credentials)` for Zen: the
/// format to send.
fn lane(r: &Request<'_>) -> &'static str {
    let transport = r.credentials.g("runtimeTransport").g("format");
    let named = |f: &str| ["openai", "claude", "openai-responses"].into_iter().find(|k| *k == f);
    if r.provider == "opencode-go" {
        let responses = |m: &str| tables::model_target_format("opencode-go", m) == Some("openai-responses");
        let model = base_model(r.model);
        return if responses(r.model) {
            "openai-responses"
        } else if let Some(format) = named(transport.s()) {
            format
        } else if MESSAGES.contains(&model.as_str()) {
            "claude"
        } else if responses(&model) {
            "openai-responses"
        } else {
            "openai"
        };
    }
    let alias = tables::alias_of(r.provider);
    let clean = base_model(r.model);
    let own = tables::model_target_format(alias, &clean).or_else(|| {
        let known = tables::provider_models(alias).iter().any(|m| m.g("id") == clean.as_str());
        if known { None } else { tables::model_target_format("oc", &clean) }
    });
    if own == Some("openai-responses") {
        return "openai-responses";
    }
    named(transport.s()).unwrap_or(if own == Some("claude") { "claude" } else { "openai" })
}
pub fn url(r: &Request<'_>) -> String {
    let lane = lane(r);
    let path = match lane {
        "claude" => "messages",
        "openai-responses" => "responses",
        _ => "chat/completions",
    };
    if r.provider == "opencode-go" {
        let transport = r.credentials.g("runtimeTransport");
        return match transport.g("baseUrl").nes() {
            Some(base) if transport.g("format") == lane => format!("{base}{}", transport.g("urlSuffix").s()),
            _ => format!("{GO}/{}/v1/{path}", if lane == "claude" { "anthropic" } else { "openai" }),
        };
    }
    tables::resolve_transport(r.provider, lane).g("baseUrl").nes().map_or_else(|| format!("{ZEN}/{path}"), str::to_owned)
}

/// `normalizeOpencodeReasoning(model, body)`
fn reasoning(model: &str, body: &mut Value) {
    let now = Some(body.g("reasoning")).filter(|r| js::is_obj(r)).cloned();
    let asked = body.g("reasoning_effort").as_str().or_else(|| now.as_ref().and_then(|r| r.g("effort").as_str()));
    let Some(asked) = asked else { return };
    let mut effort = js::trim(&asked.to_lowercase()).to_owned();
    let model = base_model(if model.is_empty() { body.g("model").s() } else { model });
    let levels = tables::thinking_levels("opencode", &model).unwrap_or_default();
    if matches!(effort.as_str(), "max" | "ultra") && !levels.is_empty() && !levels.contains(&effort.as_str()) {
        if effort == "ultra" && levels.contains(&"max") {
            effort = "max".into();
        } else if levels.contains(&"xhigh") {
            effort = "xhigh".into();
        }
    }
    let mut reasoning = now.unwrap_or_else(js::empty);
    reasoning.set("effort", effort);
    if !reasoning.g("summary").t() {
        reasoning.set("summary", "auto");
    }
    body.set("reasoning", reasoning);
    body.del("reasoning_effort");
}
/// `transformRequest(model, body, stream, credentials)`
pub fn transform(r: &Request<'_>) -> Sending {
    let mut body = Sending::of(r.body.clone());
    let zen = r.provider == "opencode-zen";
    if zen && r.stream {
        body.set("stream", true);
    }
    let responses = lane(r) == "openai-responses" || r.credentials.g("runtimeTransport").g("format") == "openai-responses";
    if responses {
        if body.opt("max_output_tokens").is_none() {
            let most = body.opt("max_completion_tokens").or(body.opt("max_tokens")).cloned();
            body.set_opt("max_output_tokens", most);
        }
        body.del("max_tokens");
        body.del("max_completion_tokens");
        reasoning(r.model, &mut body);
    }
    reasoning_content(r.provider, r.model, &mut body);
    body
}

/// What OpenCode's own program says about itself is passed on when the client
/// is that program. Everybody else is introduced as what they are.
pub fn headers(r: &Request<'_>) -> Headers {
    let raw = r.credentials.g("rawHeaders");
    let transport = r.credentials.g("runtimeTransport");
    let mut h: Headers = vec![("Content-Type".into(), "application/json".into())];
    if r.provider == "opencode-go" {
        for (k, v) in transport.g("headers").as_object().into_iter().flatten() {
            http::set(&mut h, k, js::to_string(v));
        }
    }
    // Requests of one conversation are recognized by this.
    let session = raw.g("x-opencode-session").nes().map(str::to_owned);
    let session = session.unwrap_or_else(|| resolve_session_identity(raw, r.body, r.credentials.g("connectionId").s(), &NULL, r.provider).0);
    http::set(&mut h, "x-opencode-session", session);
    http::set(&mut h, "x-opencode-client", raw.g("x-opencode-client").nes().unwrap_or("vansrouter"));
    for name in ["x-opencode-request", "x-opencode-project"] {
        if let Some(value) = raw.g(name).nes() {
            http::set(&mut h, name, value);
        }
    }
    let claude = lane(r) == "claude";
    let usual = if claude && r.provider == "opencode-go" {
        obj! { "combined": true, "header": "x-api-key", "scheme": "raw", "anthropicVersion": true }
    } else {
        obj! { "combined": true, "header": "Authorization", "scheme": "bearer", "anthropicVersion": claude }
    };
    apply_auth(&mut h, if transport.g("auth").t() { transport.g("auth") } else { &usual }, r.credentials);
    if r.stream {
        http::set(&mut h, "Accept", "text/event-stream");
    }
    h
}
