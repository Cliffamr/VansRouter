//! Port of `translator/concerns/thinkingUnified.js` and `concerns/thinking.js`:
//! read the client's thinking intent in any shape and write it in the
//! provider's native one.

use vr_core::js::{self, *};
use vr_core::tables::{capabilities, is_openai_compatible, provider as provider_of, thinking_levels};
use vr_core::{jsre, obj};

/// `effortToBudget(effort)`
pub fn effort_to_budget(effort: &str) -> Option<f64> {
    Some(match effort.to_lowercase().as_str() {
        "none" => 0.0,
        "minimal" => 512.0,
        "low" => 1024.0,
        "medium" => 8192.0,
        "high" => 24576.0,
        "xhigh" => 32768.0,
        "max" => 128000.0,
        _ => return None,
    })
}
/// `effortToThinkingLevel(effort)` for Gemini 3 levels.
pub fn effort_to_thinking_level(effort: &str) -> String {
    let e = effort.to_lowercase();
    match js::trim(&e) {
        "none" | "off" => "minimal".into(),
        "xhigh" | "max" => "high".into(),
        e => e.to_string(),
    }
}
/// `budgetToLevel(budget)`
pub fn budget_to_level(b: f64) -> Option<&'static str> {
    if b.is_nan() || b <= 0.0 {
        return None;
    }
    Some(match b {
        _ if b <= 768.0 => "minimal",
        _ if b <= 4096.0 => "low",
        _ if b <= 16384.0 => "medium",
        _ if b <= 28672.0 => "high",
        _ if b <= 80384.0 => "xhigh",
        _ => "max",
    })
}
/// `budgetToEffort(budget)`
pub fn budget_to_effort(b: f64) -> Option<&'static str> {
    if b.is_nan() || b <= 0.0 {
        return None;
    }
    Some(if b <= 2048.0 {
        "low"
    } else if b <= 16384.0 {
        "medium"
    } else {
        "high"
    })
}

fn mode(m: &str) -> Value {
    json!({ "mode": m })
}
fn level(l: &str) -> Value {
    json!({ "mode": "level", "level": l })
}
fn budget(b: f64) -> Value {
    json!({ "mode": "budget", "budget": js::n(b) })
}

/// `parseSuffix(model)`: `model(high)` → clean model plus override.
pub fn parse_suffix(model: &str) -> (String, Value) {
    let Some(m) = jsre!(r"^(.*)\(([^()]+)\)\s*$").exec(model) else { return (model.to_string(), Value::Null) };
    let clean = js::trim(m.get(model, 1)).to_string();
    let raw = js::trim(m.get(model, 2)).to_lowercase();
    let cfg = match raw.as_str() {
        "none" | "off" => mode("none"),
        "auto" => mode("auto"),
        _ if raw.bytes().all(|b| b.is_ascii_digit()) => budget(raw.parse().unwrap_or(0.0)),
        _ if effort_to_budget(&raw).is_some() => level(&raw),
        _ => Value::Null,
    };
    (clean, cfg)
}
fn from_effort(e: &str) -> Value {
    match e.to_lowercase().as_str() {
        "none" | "off" => mode("none"),
        "auto" => mode("auto"),
        e => level(e),
    }
}
/// `extractThinking(body)`; `Null` when the client expressed no preference.
pub fn extract_thinking(body: &Value) -> Value {
    if !body.objlike() {
        return Value::Null;
    }
    if let Some(e) = body.g("output_config").g("effort").nes() {
        return from_effort(e);
    }
    let effort = nullish(body.g("reasoning_effort"), body.g("reasoning").g("effort"));
    if let Some(e) = effort.nes() {
        return from_effort(e);
    }
    let t = body.g("thinking");
    match t.g("type").s() {
        "disabled" => return mode("none"),
        "adaptive" | "enabled" => {
            let b = opt_to_number(t.opt("budget_tokens"));
            return if b.is_finite() && b > 0.0 { budget(b) } else { mode("auto") };
        }
        _ => {}
    }
    let tc = [body.g("thinkingConfig"), body.g("generationConfig").g("thinkingConfig"), body.g("request").g("generationConfig").g("thinkingConfig")]
        .into_iter()
        .find(|v| v.t())
        .unwrap_or(&NULL);
    if tc.objlike() {
        if let Value::String(l) = tc.g("thinkingLevel") {
            return level(&l.to_lowercase());
        }
        let b = opt_to_number(tc.opt("thinkingBudget"));
        if b.is_finite() {
            return if b == 0.0 {
                mode("none")
            } else if b < 0.0 {
                mode("auto")
            } else {
                budget(b)
            };
        }
    }
    match body.g("enable_thinking") {
        Value::Bool(false) => mode("none"),
        Value::Bool(true) => {
            let b = opt_to_number(body.opt("thinking_budget"));
            if b.is_finite() && b > 0.0 { budget(b) } else { mode("auto") }
        }
        _ => Value::Null,
    }
}
/// `captureThinking(body)`: the intent plus whether summaries were asked for.
pub fn capture_thinking(body: &Value) -> Value {
    let mut cfg = extract_thinking(body);
    if !cfg.t() || cfg.g("mode").s() == "none" {
        return cfg;
    }
    let r = body.g("reasoning");
    let summarized = if r.objlike() { r.g("summary").nes().is_some_and(|s| s != "none") } else { body.g("reasoning_effort").is_string() };
    if summarized {
        cfg.set("display", "summarized");
    }
    cfg
}

const NATIVE_ONLY: [&str; 5] = ["gemini-level", "gemini-budget", "claude-budget", "claude-adaptive", "kiro"];
fn resolve_format(target: &str, provider: &str, caps: &Value) -> String {
    if target == "commandcode" {
        return "commandcode".into();
    }
    let p = provider_of(provider);
    let transport = p.g("transports").arr().iter().find(|t| t.g("format").s() == target).map_or(&NULL, |t| t.g("thinkingFormat"));
    if let Some(f) = transport.nes().or(p.g("thinkingFormat").nes()) {
        return f.into();
    }
    let openai_wire = target == "openai" || target == "openai-responses";
    if let Some(f) = caps.g("thinkingFormat").nes().filter(|f| !(openai_wire && NATIVE_ONLY.contains(f))) {
        return f.into();
    }
    match target {
        "claude" => "claude-budget",
        "gemini" | "gemini-cli" | "vertex" | "antigravity" => "gemini-budget",
        "kiro" => "kiro",
        _ => "openai",
    }
    .into()
}

type Levels = Option<Vec<&'static str>>;
fn supports(l: &Levels, x: &str) -> bool {
    l.as_ref().is_some_and(|l| l.contains(&x))
}
fn openai_level(lvl: &str, levels: &Levels) -> String {
    if (lvl != "max" && lvl != "ultra") || supports(levels, lvl) {
        return lvl.into();
    }
    if lvl == "ultra" && supports(levels, "max") { "max".into() } else { "xhigh".into() }
}
/// `toBudget(cfg, range)`; -1 is "dynamic".
fn to_budget(cfg: &Value, range: &Value) -> Option<f64> {
    let mut b = match cfg.g("mode").s() {
        "budget" => cfg.g("budget").num()?,
        "level" => effort_to_budget(cfg.g("level").s())?,
        "auto" => return Some(-1.0),
        _ => return None,
    };
    if let Some(min) = range.g("min").num() {
        b = b.max(min);
    }
    if let Some(max) = range.g("max").num() {
        b = b.min(max);
    }
    Some(b)
}
fn to_level(cfg: &Value) -> Option<String> {
    match cfg.g("mode").s() {
        "level" => Some(cfg.g("level").s().into()),
        "budget" => Some(budget_to_level(js::to_number(cfg.g("budget"))).unwrap_or("medium").into()),
        "auto" => Some("auto".into()),
        _ => None,
    }
    .filter(|l: &String| !l.is_empty())
}

fn gemini_generation_config(body: &mut Value) -> &mut Value {
    if body.g("request").objlike() {
        return ensure_obj(body.gm("request").unwrap(), "generationConfig");
    }
    ensure_obj(body, "generationConfig")
}
fn set_gemini_thinking(body: &mut Value, tc: Value) {
    gemini_generation_config(body).set("thinkingConfig", tc);
}
fn ensure_gemini_output_floor(body: &mut Value, floor: f64, caps: &Value) {
    let target = floor.min(caps.g("maxOutput").num().unwrap_or(floor));
    let gc = gemini_generation_config(body);
    let current = opt_to_number(gc.opt("maxOutputTokens"));
    if !current.is_finite() || current < target {
        gc.set("maxOutputTokens", js::n(target));
    }
}
/// Remove every thinking field, whatever dialect it was written in.
fn strip_all(body: &mut Value) {
    for k in ["thinking", "reasoning_effort", "reasoning", "thinkingConfig", "enable_thinking", "thinking_budget"] {
        body.del(k);
    }
    if let Some(oc) = body.gm("output_config") {
        oc.del("effort");
        if oc.as_object().is_some_and(|m| m.is_empty()) {
            body.del("output_config");
        }
    }
    if let Some(g) = body.gm("generationConfig") {
        g.del("thinkingConfig");
    }
    if let Some(g) = body.gm("request").and_then(|r| r.gm("generationConfig")) {
        g.del("thinkingConfig");
    }
    if let Some(p) = body.gm("params") {
        p.del("reasoning_effort");
        p.del("thinking");
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_format(fmt: &str, body: &mut Value, cfg: &Value, caps: &Value, levels: &Levels, display: Option<&Value>, model: &str, budget_passthrough: bool) {
    let none = cfg.g("mode").s() == "none";
    let can_disable = caps.g("thinkingCanDisable") != &Value::Bool(false);
    let off = none && can_disable;
    let forced = level("minimal");
    let eff = if none && !can_disable { &forced } else { cfg };
    let shown = |mut v: Value| {
        if let Some(d) = display {
            v.set("display", d.clone());
        }
        v
    };
    match fmt {
        "openai" => {
            if off {
                body.set("reasoning_effort", "none");
            } else if let Some(l) = to_level(eff) {
                body.set("reasoning_effort", openai_level(&l, levels));
            }
        }
        "openai-responses" => {
            if off {
                body.del("reasoning");
                return;
            }
            if let Some(l) = to_level(eff) {
                let mut r = if body.g("reasoning").is_object() { body.g("reasoning").clone() } else { obj! {} };
                r.set("effort", openai_level(&l, levels));
                if !r.g("summary").t() {
                    r.set("summary", "auto");
                }
                body.set("reasoning", r);
            }
            body.del("reasoning_effort");
        }
        "claude-adaptive" => {
            if off {
                body.set("thinking", json!({ "type": "disabled" }));
                return;
            }
            let lvl = to_level(eff);
            let l = lvl.as_deref().unwrap_or("");
            if can_disable || (display.is_some() && l != "minimal" && jsre!("claude", "i").test(model)) {
                body.set("thinking", shown(json!({ "type": "adaptive" })));
            } else {
                body.del("thinking");
            }
            let effort: Option<Value> = match l {
                "auto" => Some("high".into()),
                "minimal" => Some("low".into()),
                "xhigh" if !supports(levels, "xhigh") => Some("high".into()),
                "" => None,
                l => Some(l.into()),
            };
            let mut oc = if body.g("output_config").is_object() { body.g("output_config").clone() } else { obj! {} };
            oc.set_opt("effort", effort);
            body.set("output_config", oc);
        }
        "claude-budget" => {
            if off {
                body.set("thinking", json!({ "type": "disabled" }));
                return;
            }
            let b = to_budget(eff, caps.g("thinkingRange"));
            let t = if b == Some(-1.0) {
                json!({ "type": "enabled" })
            } else {
                json!({ "type": "enabled", "budget_tokens": js::n(b.filter(|b| *b != 0.0).unwrap_or(8192.0)) })
            };
            body.set("thinking", shown(t));
        }
        "gemini-level" => {
            let mut l = if none {
                "minimal".to_string()
            } else {
                let raw = if eff.g("mode").s() == "auto" { "high".into() } else { to_level(eff).unwrap_or("high".into()) };
                effort_to_thinking_level(&raw)
            };
            if let Some(list) = levels {
                if let Some(lowest) = list.iter().find(|x| **x != "none") {
                    if !list.contains(&l.as_str()) {
                        l = lowest.to_string();
                    }
                }
            }
            set_gemini_thinking(body, json!({ "thinkingLevel": l, "includeThoughts": l != "minimal" }));
            let floor = match l.as_str() {
                "minimal" => 4096.0,
                "low" => 8192.0,
                "medium" => 16384.0,
                _ => 65535.0,
            };
            ensure_gemini_output_floor(body, floor, caps);
        }
        "gemini-budget" => {
            if off {
                set_gemini_thinking(body, json!({ "thinkingBudget": 0, "includeThoughts": false }));
                return;
            }
            let b = to_budget(eff, caps.g("thinkingRange")).unwrap_or(-1.0);
            set_gemini_thinking(body, json!({ "thinkingBudget": js::n(b), "includeThoughts": true }));
            let floor = match b {
                -1.0 => 32768.0,
                _ if b <= 1024.0 => 8192.0,
                _ if b <= 8192.0 => 16384.0,
                _ if b <= 24576.0 => 32768.0,
                _ => 65535.0,
            };
            ensure_gemini_output_floor(body, floor, caps);
        }
        "zai" => {
            if off {
                body.set("enable_thinking", false);
                body.del("thinking");
                return;
            }
            body.set("thinking", json!({ "type": "enabled" }));
            if caps.g("thinkingEffortSupported").t() {
                let e = match to_level(eff).as_deref() {
                    Some("low" | "minimal") => "low",
                    Some("high" | "medium") => "high",
                    _ => "max",
                };
                body.set("reasoning_effort", e);
            }
        }
        "qwen" => {
            body.set("enable_thinking", !off);
            if !off {
                if let Some(b) = to_budget(eff, caps.g("thinkingRange")).filter(|b| *b > 0.0) {
                    body.set("thinking_budget", js::n(b));
                }
            }
        }
        "deepseek" => {
            if off {
                body.set("thinking", json!({ "type": "disabled" }));
                return;
            }
            let b = cfg.g("budget").num().filter(|b| budget_passthrough && cfg.g("mode").s() == "budget" && *b > 0.0);
            body.set("thinking", obj! { "type": "enabled", "budget_tokens": M(b.map(js::n)) });
            let want = match to_level(eff).as_deref() {
                Some("xhigh" | "max") => "max",
                Some("low" | "minimal") if supports(levels, "low") => "low",
                _ => "high",
            };
            body.set("reasoning_effort", if want == "max" && levels.is_some() && !supports(levels, "max") { "high" } else { want });
        }
        "kimi" => {
            if off {
                body.set("thinking", json!({ "type": "disabled" }));
                return;
            }
            let e = match to_level(eff).as_deref() {
                Some("auto") => "high",
                Some("minimal") => "low",
                Some("xhigh") => "max",
                Some("low") => "low",
                Some("medium") => "medium",
                Some("high") => "high",
                Some("max") => "max",
                _ => return,
            };
            body.set("reasoning_effort", e);
        }
        "minimax" => body.set("thinking", json!({ "type": if off { "disabled" } else { "adaptive" } })),
        "hunyuan" => {
            if off {
                body.set("thinking", json!({ "type": "disabled" }));
                return;
            }
            let b = to_budget(eff, caps.g("thinkingRange"));
            let tokens = (b != Some(-1.0)).then(|| js::n(b.filter(|b| *b != 0.0).unwrap_or(8192.0)));
            body.set("thinking", obj! { "type": "enabled", "budget_tokens": M(tokens) });
        }
        "step" if !off => {
            if let Some(l) = to_level(eff) {
                body.set("reasoning_effort", if l == "xhigh" || l == "max" { "high".into() } else { l });
            }
        }
        "nous" if !off => {
            let l = if eff.g("mode").s() == "auto" { Some("medium".into()) } else { to_level(eff) };
            body.set("reasoning", obj! { "enabled": true, "effort": M(l.map(Value::from)) });
        }
        "tokenrouter" if !none && eff.g("mode").s() != "auto" => {
            if let Some(l) = to_level(eff) {
                body.set("reasoning_effort", l);
            }
        }
        "commandcode" => {
            let params = ensure_obj(body, "params");
            if off {
                params.del("reasoning_effort");
                return;
            }
            let raw = to_level(eff).unwrap_or_default();
            let l = match raw.as_str() {
                "auto" => "high",
                "minimal" => "low",
                l => l,
            };
            if ["off", "low", "medium", "high", "xhigh", "max"].contains(&l) {
                params.set("reasoning_effort", l);
            }
        }
        _ => {}
    }
}

/// `applyThinking(targetFormat, model, body, provider, intent)`
pub fn apply_thinking(target: &str, model: &str, body: &mut Value, provider: &str, intent: &Value) {
    if !body.objlike() {
        return;
    }
    let (clean, over) = parse_suffix(model);
    let mut cfg = if over.t() {
        over
    } else if intent.t() {
        intent.clone()
    } else {
        extract_thinking(body)
    };
    let caps = capabilities(provider, &clean);
    if !caps.g("reasoning").t() {
        strip_all(body);
        return;
    }
    let fmt = resolve_format(target, provider, &caps);
    let can_disable = caps.g("thinkingCanDisable") != &Value::Bool(false);
    if !cfg.t() && provider == "agentrouter" && jsre!("^glm-5", "i").test(&clean) && can_disable {
        cfg = mode("none");
    }
    if !cfg.t() {
        let resolved = provider_of(provider).g("thinkingFormat").nes().or(caps.g("thinkingFormat").nes()).unwrap_or(&fmt);
        if resolved == "gemini-budget" || resolved == "gemini-level" {
            set_gemini_thinking(body, json!({ "thinkingBudget": -1, "includeThoughts": true }));
        }
        return;
    }
    let own = body.g("thinking").g("display");
    let display = Some(if own.is_string() { own } else { intent.g("display") }).filter(|d| d.t()).cloned();
    strip_all(body);
    let levels = thinking_levels(provider, &clean);
    apply_format(&fmt, body, &cfg, &caps, &levels, display.as_ref(), &clean, is_openai_compatible(provider));
}
/// `normalizeThinkingConfig(body)` (services/provider.js)
pub fn normalize_thinking_config(body: &mut Value) {
    let list = or(body.g("messages"), body.g("contents"));
    let last_is_user = length(list) == 0 || list.at(length(list) - 1).g("role").s() == "user";
    let last_is_tool = body.g("messages").arr().last().is_some_and(|m| m.g("role").s() == "tool");
    if !last_is_user && !last_is_tool {
        body.del("thinking");
    }
}
