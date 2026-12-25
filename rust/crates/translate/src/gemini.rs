//! Port of `formats/gemini.js`, the Gemini/Vertex/Antigravity request and
//! response translators and `services/thoughtSignatureStore.js`.
//!
//! The Antigravity and Gemini CLI *providers* are served by Node, so only the
//! directions other providers and clients need are here.

use crate::concerns::*;
use crate::openai_claude::{extract_text_content, post_increment};
use crate::thinking::budget_to_effort;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{LazyLock, Mutex};
use vr_core::js::{self, *};
use vr_core::obj;
use vr_core::tables::{is_gemini4_model, SIGNATURES};

// ── thought signatures ──────────────────────────────────────────────────────

const MAX_SIGNATURES: usize = 2000;
const SIGNATURE_TTL_MS: i64 = 60 * 60 * 1000;
struct Signature {
    value: String,
    family: Option<String>,
    expires: i64,
}
#[derive(Default)]
struct SignatureStore {
    map: HashMap<String, Signature>,
    order: VecDeque<String>,
}
static STORE: LazyLock<Mutex<SignatureStore>> = LazyLock::new(Default::default);

impl SignatureStore {
    fn prune(&mut self) {
        let now = now_ms();
        // Entries share one lifetime, so the oldest insertion expires first
        // unless it was refreshed in place.
        while let Some(k) = self.order.front() {
            if self.map.get(k).is_some_and(|s| s.expires > now) && self.map.len() <= MAX_SIGNATURES {
                break;
            }
            let k = self.order.pop_front().unwrap();
            self.map.remove(&k);
        }
    }
}
fn signature_family(model: &str) -> Option<String> {
    let m = model.to_lowercase();
    match () {
        _ if m.is_empty() => None,
        _ if m.contains("claude") => Some("claude".into()),
        _ if m.contains("gemini") => Some("gemini".into()),
        _ => Some(m),
    }
}
/// `storeGeminiThoughtSignature(toolCallId, signature, sessionId, model)`
pub fn store_thought_signature(id: &str, signature: &str, session: &str, model: &str) {
    if id.is_empty() || signature.is_empty() {
        return;
    }
    let mut s = STORE.lock().unwrap();
    s.prune();
    let keys = (!session.is_empty()).then(|| format!("{session}:{id}")).into_iter().chain([id.to_string()]);
    for k in keys {
        let entry = Signature { value: signature.into(), family: signature_family(model), expires: now_ms() + SIGNATURE_TTL_MS };
        if s.map.insert(k.clone(), entry).is_none() {
            s.order.push_back(k);
        }
    }
}
/// `getGeminiThoughtSignatureSync(toolCallId, sessionId, model)`
pub fn thought_signature(id: &str, session: &str, model: &str) -> Option<String> {
    if id.is_empty() {
        return None;
    }
    let family = signature_family(model);
    let mut s = STORE.lock().unwrap();
    s.prune();
    let find = |k: &str| {
        s.map.get(k).filter(|e| e.expires > now_ms() && (e.family.is_none() || family.is_none() || e.family == family)).map(|e| e.value.clone())
    };
    let scoped = if session.is_empty() { None } else { find(&format!("{session}:{id}")) };
    scoped.or_else(|| find(id))
}

// ── JSON Schema clean-up ────────────────────────────────────────────────────

const UNSUPPORTED: [&str; 62] = [
    "minLength", "maxLength", "exclusiveMinimum", "exclusiveMaximum", "minItems", "maxItems", "format", "multipleOf", "uniqueItems", "contains",
    "unevaluatedProperties", "unevaluatedItems", "contentSchema", "prefixItems", "additionalItems", "default", "examples", "$schema", "$defs",
    "definitions", "const", "$ref", "$comment", "deprecated", "readOnly", "writeOnly", "additionalProperties", "propertyNames", "patternProperties",
    "enumDescriptions", "anyOf", "oneOf", "allOf", "not", "dependencies", "dependentSchemas", "dependentRequired", "title", "optional", "~optional",
    "if", "then", "else", "contentMediaType", "contentEncoding", "cornerRadius", "fillColor", "fontFamily", "fontSize", "fontWeight", "gap",
    "padding", "strokeColor", "strokeThickness", "textColor", "errorMessage", "errorMessages", "markdownDescription", "doNotSuggest", "suggestSortText",
    "minProperties", "maxProperties",
];

/// Visit every nested object or array of `v`.
fn each_child(v: &mut Value, f: &mut dyn FnMut(&mut Value)) {
    match v {
        Value::Object(m) => m.values_mut().filter(|x| x.objlike()).for_each(f),
        Value::Array(a) => a.iter_mut().filter(|x| x.objlike()).for_each(f),
        _ => {}
    }
}
/// Like `each_child`, but the `properties` map itself is not a schema.
fn each_schema(v: &mut Value, f: &mut dyn FnMut(&mut Value)) {
    let Value::Object(m) = v else { return each_child(v, f) };
    for (k, x) in m.iter_mut().filter(|(_, x)| x.objlike()) {
        if k == "properties" && x.is_object() {
            each_child(x, f);
        } else {
            f(x);
        }
    }
}
fn remove_unsupported(v: &mut Value) {
    if let Value::Object(m) = v {
        m.retain(|k, _| !UNSUPPORTED.contains(&k.as_str()) && !k.starts_with("x-"));
    }
    each_child(v, &mut remove_unsupported);
}
fn const_to_enum(v: &mut Value) {
    if v.has("const") && !v.g("enum").t() {
        let c = v.g("const").clone();
        v.set("enum", vec![c]);
        v.del("const");
    }
    each_child(v, &mut const_to_enum);
}
fn enum_to_strings(v: &mut Value) {
    if let Value::Array(e) = v.g("enum") {
        let e: Vec<Value> = e.iter().map(|x| js::to_string(x).into()).collect();
        v.set("enum", e);
        if !v.g("type").t() {
            v.set("type", "string");
        }
    }
    each_child(v, &mut enum_to_strings);
}
fn merge_all_of(v: &mut Value) {
    if v.g("allOf").is_array() {
        let list = v.del("allOf").unwrap();
        let (mut props, mut required): (Option<Value>, Option<Vec<Value>>) = (None, None);
        for item in list.arr() {
            if item.g("properties").t() {
                props = Some(spread(&props.unwrap_or_else(|| obj! {}), item.g("properties")));
            }
            if let Value::Array(r) = item.g("required") {
                let req = required.get_or_insert_with(Vec::new);
                for x in r {
                    if !req.contains(x) {
                        req.push(x.clone());
                    }
                }
            }
        }
        if let Some(p) = props {
            let merged = spread(&spread(&obj! {}, v.g("properties")), &p);
            v.set("properties", merged);
        }
        if let Some(r) = required {
            let mut all = v.g("required").arr().to_vec();
            all.extend(r);
            v.set("required", all);
        }
    }
    each_child(v, &mut merge_all_of);
}
fn prefix_items(v: &mut Value) {
    if !v.g("prefixItems").arr().is_empty() {
        let list = v.g("prefixItems").arr();
        let mut variants: Vec<Value> = list.iter().filter(|s| s.t() && s.g("type").s() != "null").cloned().collect();
        if !v.g("items").t() {
            match variants.len() {
                0 => {}
                1 => v.set("items", variants.remove(0)),
                _ => v.set("items", json!({ "anyOf": variants })),
            }
        }
        v.del("prefixItems");
    }
    each_schema(v, &mut prefix_items);
}
fn pick_variant(v: &mut Value, key: &str) {
    let mut best: Option<(i32, &Value)> = None;
    for item in v.g(key).arr().iter().filter(|s| s.t() && s.g("type").s() != "null") {
        let ty = item.g("type");
        let score = if ty.s() == "object" || item.g("properties").t() {
            3
        } else if ty.s() == "array" || item.g("items").t() {
            2
        } else {
            ty.t() as i32
        };
        if best.is_none_or(|(b, _)| score > b) {
            best = Some((score, item));
        }
    }
    if let Some((_, chosen)) = best {
        let chosen = chosen.clone();
        v.del(key);
        if let Value::Object(m) = chosen {
            m.into_iter().for_each(|(k, x)| v.set(&k, x));
        }
    }
}
fn flatten_any_of(v: &mut Value) {
    pick_variant(v, "anyOf");
    pick_variant(v, "oneOf");
    each_child(v, &mut flatten_any_of);
}
fn flatten_types(v: &mut Value) {
    if let Value::Array(types) = v.g("type") {
        let types: Vec<Value> = types.iter().filter(|t| t.s() != "null").cloned().collect();
        let has = |t: &str| types.iter().any(|x| x.s() == t);
        let items = v.g("items");
        let next: Value = match types.len() {
            0 => "string".into(),
            1 => types[0].clone(),
            _ if v.g("properties").t() && has("object") => "object".into(),
            _ if items.objlike() && length(items) + items.as_object().map_or(0, |m| m.len()) > 0 && items.g("type").t() && has("array") => "array".into(),
            _ => ["string", "number", "integer", "boolean"].into_iter().find(|t| has(t)).map_or_else(|| types[0].clone(), Value::from),
        };
        v.set("type", next);
    }
    each_child(v, &mut flatten_types);
}
fn object_type(v: &mut Value) {
    if v.g("properties").t() && !v.g("type").t() {
        v.set("type", "object");
    }
    each_schema(v, &mut object_type);
}
fn default_items(v: &mut Value) {
    let items = v.g("items");
    let empty = match items {
        Value::Object(m) => m.is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => true,
    };
    if empty {
        v.set("items", json!({ "type": "string" }));
    } else if !items.g("type").t() {
        let t = if items.g("properties").t() {
            "object"
        } else if items.g("items").t() {
            "array"
        } else {
            "string"
        };
        v.gm("items").unwrap().set("type", t);
    }
}
fn array_items(v: &mut Value) {
    if v.g("items").t() && v.g("type").s() != "array" {
        if !v.has("type") && !v.g("properties").t() {
            v.set("type", "array");
        } else {
            v.del("items");
        }
    }
    if v.g("type").s() == "array" {
        default_items(v);
    }
    each_schema(v, &mut array_items);
}
fn cleanup_required(v: &mut Value) {
    if v.g("required").is_array() && v.g("properties").t() {
        let props = v.g("properties");
        let keep: Vec<Value> = v.g("required").arr().iter().filter(|f| props.has(&js::to_string(f))).cloned().collect();
        if keep.is_empty() {
            v.del("required");
        } else {
            v.set("required", keep);
        }
    }
    each_child(v, &mut cleanup_required);
}
fn add_placeholders(v: &mut Value) {
    let reason = || json!({ "reason": { "type": "string", "description": "Brief explanation of why you are calling this tool" } });
    if v.as_object().is_some_and(|m| m.is_empty()) {
        v.set("type", "object");
        v.set("properties", reason());
        v.set("required", json!(["reason"]));
        return;
    }
    if v.g("type").s() == "object" {
        let empty = match v.g("properties") {
            Value::Object(m) => m.is_empty(),
            Value::Array(a) => a.is_empty(),
            Value::String(s) => s.is_empty(),
            _ => true,
        };
        if empty {
            v.set("properties", reason());
            v.set("required", json!(["reason"]));
        }
    }
    each_child(v, &mut add_placeholders);
}
fn enforce_types(v: &mut Value) {
    each_schema(v, &mut enforce_types);
    if !v.is_object() {
        return;
    }
    let ty = v.g("type").s().to_string();
    if ty == "array" {
        default_items(v);
    } else {
        v.del("items");
    }
    if ty != "object" {
        v.del("properties");
        v.del("required");
    }
}
/// `cleanJSONSchemaForAntigravity(schema)`: reduce a schema to what Gemini takes.
pub fn clean_json_schema(mut v: Value) -> Value {
    if v.objlike() {
        const_to_enum(&mut v);
        enum_to_strings(&mut v);
        merge_all_of(&mut v);
        prefix_items(&mut v);
        flatten_any_of(&mut v);
        flatten_types(&mut v);
        object_type(&mut v);
        array_items(&mut v);
        remove_unsupported(&mut v);
        cleanup_required(&mut v);
        add_placeholders(&mut v);
        enforce_types(&mut v);
    }
    v
}

// ── contents ────────────────────────────────────────────────────────────────

fn safety_settings() -> Value {
    let cats = ["HATE_SPEECH", "DANGEROUS_CONTENT", "SEXUALLY_EXPLICIT", "HARASSMENT", "CIVIC_INTEGRITY"];
    Value::Array(cats.iter().map(|c| json!({ "category": format!("HARM_CATEGORY_{c}"), "threshold": "OFF" })).collect())
}
fn remote_image_mime(url: &str) -> &'static str {
    let path = url::Url::parse(url).map(|u| u.path().to_lowercase()).unwrap_or_default();
    match () {
        _ if path.ends_with(".jpg") || path.ends_with(".jpeg") => "image/jpeg",
        _ if path.ends_with(".webp") => "image/webp",
        _ if path.ends_with(".gif") => "image/gif",
        _ if path.ends_with(".bmp") => "image/bmp",
        _ => "image/png",
    }
}
fn inline_data(url: &str) -> Option<Value> {
    let (mime, data) = url.strip_prefix("data:")?.split_once(',')?;
    Some(json!({ "inlineData": { "mime_type": mime.split(';').next().unwrap(), "data": data } }))
}
/// `convertOpenAIContentToParts(content)`
pub fn openai_content_to_parts(content: &Value) -> Vec<Value> {
    if content.is_string() {
        return vec![json!({ "text": content })];
    }
    let mut parts = vec![];
    for item in content.arr() {
        match item.g("type").s() {
            "text" => parts.push(obj! { "text": U(item.opt("text")) }),
            "image_url" => {
                let url = item.g("image_url").g("url").s();
                if url.starts_with("data:") {
                    parts.extend(inline_data(url));
                } else if url.starts_with("http://") || url.starts_with("https://") {
                    parts.push(json!({ "fileData": { "fileUri": url, "mimeType": remote_image_mime(url) } }));
                }
            }
            "input_audio" if item.g("input_audio").g("data").t() => {
                let a = item.g("input_audio");
                let format = if a.g("format").t() { js::to_string(a.g("format")) } else { "wav".into() };
                let mime = if format == "mp3" { "audio/mpeg".into() } else { format!("audio/{format}") };
                parts.push(json!({ "inlineData": { "mime_type": mime, "data": a.g("data") } }));
            }
            "audio_url" => parts.extend(inline_data(item.g("audio_url").g("url").s())),
            "file" => parts.extend(inline_data(item.g("file").g("file_data").s())),
            _ => {}
        }
    }
    parts
}
/// `sanitizeFunctionResponsePayload(value)`: `$ref` keys are reserved.
pub fn sanitize_function_response(v: &Value) -> Value {
    match v {
        Value::Array(a) => Value::Array(a.iter().map(sanitize_function_response).collect()),
        Value::Object(m) => {
            let mut out = Obj::new();
            for (k, x) in m {
                out.insert(if k == "$ref" { "_ref".into() } else { k.clone() }, sanitize_function_response(x));
            }
            Value::Object(out)
        }
        _ => v.clone(),
    }
}
/// `normalizeGeminiContents(contents, model)`: alternate roles, start with the
/// user and never end on the model.
pub fn normalize_contents(contents: &[Value], model: &str) -> Vec<Value> {
    let responses_last = is_gemini4_model(model);
    let mut out: Vec<Value> = vec![];
    for c in contents {
        let Value::Array(parts) = c.g("parts") else { continue };
        if !c.g("role").t() {
            continue;
        }
        let parts: Vec<Value> = parts
            .iter()
            .filter(|p| p.as_object().map_or(length(p) > 0, |m| !m.is_empty()))
            .map(|p| {
                let mut p = p.clone();
                if p.g("functionResponse").g("response").objlike() {
                    let fr = p.gm("functionResponse").unwrap();
                    let clean = sanitize_function_response(fr.g("response"));
                    fr.set("response", clean);
                }
                p
            })
            .collect();
        if parts.is_empty() {
            continue;
        }
        match out.last_mut().filter(|l| l.g("role") == c.g("role")) {
            Some(last) => {
                let all = last.gm("parts").and_then(JMut::arr_mut).unwrap();
                all.extend(parts);
                if responses_last {
                    all.sort_by_key(|p| p.g("functionResponse").t());
                }
            }
            None => out.push(spread(c, &json!({ "parts": parts }))),
        }
    }
    if out.first().is_some_and(|c| c.g("role").s() != "user") {
        out.insert(0, json!({ "role": "user", "parts": [{ "text": "..." }] }));
    }
    if let Some(last) = out.last().filter(|c| c.g("role").s() == "model") {
        let calls = last.g("parts").arr().iter().map(|p| p.g("functionCall")).filter(|c| c.t());
        let mut parts: Vec<Value> = calls
            .map(|call| {
                let name = if call.g("name").t() { call.g("name").clone() } else { "tool".into() };
                let id = Some(call.g("id")).filter(|v| v.t());
                json!({ "functionResponse": obj! { "name": name, "response": json!({ "result": "Continue." }), "id": U(id) } })
            })
            .collect();
        if parts.is_empty() {
            parts.push(json!({ "text": "Continue." }));
        }
        out.push(json!({ "role": "user", "parts": parts }));
    }
    out
}
fn function_name(name: &Value) -> String {
    if !name.t() {
        return "_unknown".into();
    }
    let mut s = String::new();
    for c in name.s().chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-') {
            s.push(c);
        } else {
            (0..c.len_utf16()).for_each(|_| s.push('_'));
        }
    }
    if !s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
        s.insert(0, '_');
    }
    fit_tool_name(&s, 64, &HashSet::new())
}

// ── OpenAI → Gemini / Vertex request ────────────────────────────────────────

/// Gemini wants every functionCall id unique across the whole history.
#[derive(Default)]
struct UniqueIds(HashSet<String>);
impl UniqueIds {
    fn next(&mut self, id: Option<&Value>) -> Option<Value> {
        let id = id?;
        if !id.t() || self.0.insert(js::to_string(id)) {
            return Some(id.clone());
        }
        let base = js::to_string(id);
        let fresh = (2..).map(|n| format!("{base}-{n}")).find(|c| !self.0.contains(c)).unwrap();
        self.0.insert(fresh.clone());
        Some(fresh.into())
    }
}
fn parse_json_or_null(v: Option<&Value>) -> Option<Value> {
    match v {
        Some(Value::String(s)) => Some(js::parse_ok(s).unwrap_or(Value::Null)),
        v => v.cloned(),
    }
}
/// `openaiToGeminiRequest(model, body, stream, credentials)`
pub fn openai_to_gemini_request(model: &str, body: &Value, session: &str) -> Value {
    let signature = SIGNATURES.g("DEFAULT_THINKING_AG_SIGNATURE");
    let mut system = None;
    let mut contents: Vec<Value> = vec![];
    let messages = body.g("messages").arr();
    let mut names: HashMap<String, Value> = HashMap::new();
    let mut responses: HashMap<String, VecDeque<Option<&Value>>> = HashMap::new();
    for msg in messages {
        match msg.g("role").s() {
            "assistant" => {
                for tc in msg.g("tool_calls").arr() {
                    let name = tc.g("function").g("name");
                    if tc.g("type").s() == "function" && tc.g("id").t() && name.t() {
                        names.insert(js::to_string(tc.g("id")), name.clone());
                    }
                }
            }
            "tool" if msg.g("tool_call_id").t() => responses.entry(js::to_string(msg.g("tool_call_id"))).or_default().push_back(msg.opt("content")),
            _ => {}
        }
    }
    let mut ids = UniqueIds::default();
    for (i, msg) in messages.iter().enumerate() {
        let content = msg.g("content");
        match msg.g("role").s() {
            "system" if messages.len() > 1 => {
                system = Some(json!({ "role": "user", "parts": [{ "text": extract_text_content(content, "") }] }));
            }
            "user" | "system" => {
                let parts = openai_content_to_parts(content);
                if !parts.is_empty() {
                    contents.push(json!({ "role": "user", "parts": parts }));
                }
            }
            "assistant" => {
                let mut parts: Vec<Value> = vec![];
                if msg.g("reasoning_content").t() {
                    parts.push(json!({ "thought": true, "text": msg.g("reasoning_content") }));
                    parts.push(json!({ "thoughtSignature": signature, "text": "" }));
                }
                let text = extract_text_content(content, "");
                if !text.is_empty() {
                    parts.push(json!({ "text": text }));
                }
                let Value::Array(calls) = msg.g("tool_calls") else {
                    if !parts.is_empty() {
                        contents.push(json!({ "role": "model", "parts": parts }));
                    }
                    continue;
                };
                let mut emitted: Vec<(Option<&Value>, Option<Value>, &Value)> = vec![];
                for tc in calls.iter().filter(|tc| tc.g("type").s() == "function") {
                    let f = tc.g("function");
                    let args = if f.g("arguments").t() { parse_json_or_null(f.opt("arguments")).unwrap() } else { json!({}) };
                    let sig = thought_signature(tc.g("id").s(), session, model).map(Value::from).or_else(|| emitted.is_empty().then(|| signature.clone()));
                    let emit = ids.next(tc.opt("id"));
                    let call = obj! { "id": M(emit.clone()), "name": function_name(f.g("name")), "args": args };
                    parts.push(obj! { "functionCall": call, "thoughtSignature": M(sig) });
                    emitted.push((tc.opt("id"), emit, f.g("name")));
                }
                if !parts.is_empty() {
                    contents.push(json!({ "role": "model", "parts": parts }));
                }
                let answered = emitted.iter().any(|(id, ..)| responses.get(&js::opt_to_string(*id)).is_some_and(|q| !q.is_empty()));
                if !answered && i + 1 == messages.len() {
                    continue;
                }
                let mut results: Vec<Value> = vec![];
                for (original, emit, name) in emitted {
                    let id = js::opt_to_string(original);
                    let resp: Option<Value> = match responses.get_mut(&id).and_then(|q| q.pop_front()) {
                        Some(r) => r.cloned(),
                        None => Some("".into()),
                    };
                    let name = if name.t() {
                        name.clone()
                    } else if let Some(n) = names.get(&id) {
                        n.clone()
                    } else {
                        let parts: Vec<&str> = id.split('-').collect();
                        if parts.len() > 2 { parts[..parts.len() - 2].join("-").into() } else { original.cloned().unwrap_or(Value::Null) }
                    };
                    let parsed = match parse_json_or_null(resp.as_ref()) {
                        Some(Value::Null) => obj! { "result": M(resp) },
                        Some(v) if v.objlike() => v,
                        v => obj! { "result": M(v) },
                    };
                    results.push(json!({ "functionResponse": obj! { "id": M(emit), "name": function_name(&name), "response": json!({ "result": parsed }) } }));
                }
                if !results.is_empty() {
                    contents.push(json!({ "role": "user", "parts": results }));
                }
            }
            _ => {}
        }
    }
    let mut declarations = vec![];
    for t in body.g("tools").arr() {
        let f = t.g("function");
        let (from, schema) = if t.g("name").t() && t.g("input_schema").t() {
            (t, t.g("input_schema"))
        } else if t.g("type").s() == "function" && f.t() {
            (f, f.g("parameters"))
        } else {
            continue;
        };
        let schema = if schema.t() { schema.clone() } else { json!({ "type": "object", "properties": {} }) };
        let description = if from.g("description").t() { from.g("description").clone() } else { "".into() };
        declarations.push(json!({ "name": function_name(from.g("name")), "description": description, "parameters": clean_json_schema(schema) }));
    }
    let tools = (!declarations.is_empty()).then(|| json!([{ "functionDeclarations": declarations }]));
    obj! {
        "model": model,
        "contents": normalize_contents(&contents, model),
        "generationConfig": obj! {
            "temperature": U(body.opt("temperature")), "topP": U(body.opt("top_p")), "topK": U(body.opt("top_k")), "maxOutputTokens": U(body.opt("max_tokens")),
        },
        "safetySettings": safety_settings(),
        "systemInstruction": M(system),
        "tools": M(tools),
    }
}
/// `openaiToVertexRequest`: Vertex rejects call ids and foreign signatures.
pub fn openai_to_vertex_request(model: &str, body: &Value, session: &str) -> Value {
    let mut out = openai_to_gemini_request(model, body, session);
    for turn in items_mut(&mut out, "contents") {
        for part in items_mut(turn, "parts") {
            if part.has("thoughtSignature") {
                part.set("thoughtSignature", SIGNATURES.g("DEFAULT_THINKING_VERTEX_SIGNATURE").clone());
            }
            for k in ["functionCall", "functionResponse"] {
                if let Some(p) = part.gm(k) {
                    p.del("id");
                }
            }
        }
    }
    out
}

// ── Gemini / Antigravity → OpenAI request ───────────────────────────────────

fn instruction_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        _ => v.g("parts").arr().iter().map(|p| text_or_empty(p.g("text"))).collect(),
    }
}
fn call_id(v: &Value) -> Value {
    if v.g("id").t() { v.g("id").clone() } else { format!("call_{}", js::opt_to_string(v.opt("name"))).into() }
}
fn part_tool_call(fc: &Value) -> Value {
    let args = if fc.g("args").t() { js::stringify(fc.g("args")) } else { "{}".into() };
    obj! { "id": call_id(fc), "type": "function", "function": obj! { "name": U(fc.opt("name")), "arguments": args } }
}
fn part_tool_result(fr: &Value) -> Value {
    let r = or(fr.g("response").g("result"), fr.g("response"));
    json!({ "role": "tool", "tool_call_id": call_id(fr), "content": if r.t() { js::stringify(r) } else { "{}".into() } })
}
fn part_image(inline: &Value) -> Value {
    json!({ "type": "image_url", "image_url": { "url": encode_data_uri(inline.opt("mimeType"), inline.opt("data")) } })
}
fn gemini_generation(req: &Value, out: &mut Value, top_k: bool) {
    let config = req.g("generationConfig");
    if config.g("maxOutputTokens").t() {
        let probe = json!({ "max_tokens": config.g("maxOutputTokens"), "tools": req.g("tools") });
        out.set("max_tokens", adjust_max_tokens(&probe, DEFAULT_MAX_TOKENS));
    }
    for (from, to) in [("temperature", "temperature"), ("topP", "top_p"), ("topK", "top_k")] {
        if let Some(v) = config.opt(from).filter(|_| from != "topK" || top_k) {
            out.set(to, v.clone());
        }
    }
}
fn gemini_tools(req: &Value, schema: impl Fn(&Value) -> Value) -> Option<Value> {
    let Value::Array(tools) = req.g("tools") else { return None };
    let fns = tools.iter().flat_map(|t| t.g("functionDeclarations").arr()).map(|f| {
        let p = schema(f.g("parameters"));
        let description = if f.g("description").t() { f.g("description").clone() } else { "".into() };
        obj! { "type": "function", "function": obj! {
            "name": U(f.opt("name")), "description": description, "parameters": if p.t() { p } else { json!({ "type": "object", "properties": {} }) },
        }}
    });
    Some(Value::Array(fns.collect()))
}
/// `geminiToOpenAIRequest(model, body, stream)`
pub fn gemini_to_openai_request(model: &str, body: &Value, stream: bool) -> Value {
    let mut out = json!({ "model": model, "messages": [], "stream": stream });
    gemini_generation(body, &mut out, false);
    let mut messages = vec![];
    let system = instruction_text(body.g("systemInstruction"));
    if !system.is_empty() {
        messages.push(json!({ "role": "system", "content": system }));
    }
    for content in body.g("contents").arr() {
        let role = if content.g("role").s() == "user" { "user" } else { "assistant" };
        let (mut parts, mut calls) = (vec![], vec![]);
        for p in content.g("parts").arr() {
            if let Some(t) = p.opt("text") {
                parts.push(json!({ "type": "text", "text": t }));
            }
            if p.g("inlineData").t() {
                parts.push(part_image(p.g("inlineData")));
            }
            if p.g("functionCall").t() {
                calls.push(part_tool_call(p.g("functionCall")));
            }
            if p.g("functionResponse").t() {
                messages.push(part_tool_result(p.g("functionResponse")));
            }
        }
        if !calls.is_empty() {
            let content = match parts.len() {
                0 => None,
                1 => parts[0].opt("text").cloned(),
                _ => Some(Value::Array(parts)),
            };
            messages.push(obj! { "role": "assistant", "content": M(content), "tool_calls": calls });
        } else if !parts.is_empty() {
            messages.push(json!({ "role": role, "content": collapse_text_parts(parts, false) }));
        }
    }
    out.set("messages", messages);
    out.set_opt("tools", gemini_tools(body, Value::clone));
    out
}
fn lowercase_schema(v: &Value) -> Value {
    if !v.objlike() {
        return v.clone();
    }
    let mut out = v.clone();
    if let Value::String(t) = v.g("type") {
        out.set("type", t.to_lowercase());
    }
    out.del("enumDescriptions");
    match v.g("properties") {
        Value::Object(m) => out.set("properties", Value::Object(m.iter().map(|(k, x)| (k.clone(), lowercase_schema(x))).collect())),
        Value::Array(a) => out.set("properties", Value::Object(a.iter().enumerate().map(|(i, x)| (i.to_string(), lowercase_schema(x))).collect())),
        p if p.t() => out.set("properties", json!({})),
        _ => {}
    }
    if v.g("items").t() {
        out.set("items", lowercase_schema(v.g("items")));
    }
    out
}
/// `antigravityToOpenAIRequest(model, body, stream)`
pub fn antigravity_to_openai_request(model: &str, body: &Value, stream: bool) -> Value {
    let req = or(body.g("request"), body);
    let mut out = json!({ "model": model, "messages": [], "stream": stream });
    gemini_generation(req, &mut out, true);
    let budget = req.g("generationConfig").g("thinkingConfig").g("thinkingBudget");
    if let Some(e) = budget_to_effort(if budget.t() { js::to_number(budget) } else { 0.0 }) {
        out.set("reasoning_effort", e);
    }
    let mut messages = vec![];
    let system = instruction_text(req.g("systemInstruction"));
    if !system.is_empty() {
        messages.push(json!({ "role": "system", "content": system }));
    }
    for content in req.g("contents").arr() {
        let role = match content.g("role").s() {
            "model" => Some("assistant".into()),
            _ => content.opt("role").cloned(),
        };
        let (mut parts, mut calls, mut results, mut reasoning) = (vec![], vec![], vec![], String::new());
        for p in content.g("parts").arr() {
            if p.g("thought") == &Value::Bool(true) && p.g("text").t() {
                reasoning.push_str(&js::to_string(p.g("text")));
                continue;
            }
            if let Some(t) = p.opt("text") {
                parts.push(json!({ "type": "text", "text": t }));
                if p.g("thoughtSignature").t() {
                    continue;
                }
            }
            if p.g("inlineData").t() {
                parts.push(part_image(p.g("inlineData")));
            }
            if p.g("functionCall").t() {
                calls.push(part_tool_call(p.g("functionCall")));
            }
            if p.g("functionResponse").t() {
                results.push(part_tool_result(p.g("functionResponse")));
            }
        }
        if !results.is_empty() {
            messages.extend(results);
            continue;
        }
        if parts.is_empty() && calls.is_empty() && reasoning.is_empty() {
            continue;
        }
        let role = if calls.is_empty() { role } else { Some("assistant".into()) };
        let text = (!parts.is_empty()).then(|| collapse_text_parts(parts, false));
        let reasoning = (!reasoning.is_empty()).then(|| Value::from(reasoning));
        messages.push(obj! { "role": M(role), "content": M(text), "reasoning_content": M(reasoning), "tool_calls": M((!calls.is_empty()).then(|| calls.into())) });
    }
    out.set("messages", messages);
    out.set_opt("tools", gemini_tools(req, lowercase_schema));
    out
}

// ── Gemini → OpenAI stream ──────────────────────────────────────────────────

fn gemini_chunk(state: &Value, delta: Value, finish: impl Into<Value>) -> Value {
    build_chunk(format!("chatcmpl-{}", js::opt_to_string(state.opt("messageId"))), now_s(), state.opt("model"), delta, finish)
}
fn emit_function_call(fc: &Value, state: &mut Value, signature: &Value) -> Value {
    let raw = fc.g("name");
    let name = map::get(state.g("toolNameMap"), raw).filter(|v| v.t()).or(fc.opt("name")).cloned();
    let args = if fc.g("args").t() { js::stringify(fc.g("args")) } else { "{}".into() };
    let index = post_increment(state, "functionIndex");
    let id = if fc.g("id").t() { fc.g("id").clone() } else { format!("{}-{}-{}", js::opt_to_string(name.as_ref()), now_ms(), js::to_string(&index)).into() };
    if signature.t() {
        store_thought_signature(id.s(), signature.s(), state.g("sessionId").s(), state.g("model").s());
    }
    let count = if state.g("geminiToolCallCount").t() { js::to_number(state.g("geminiToolCallCount")) } else { 0.0 };
    state.set("geminiToolCallCount", js::n(count + 1.0));
    let call = json!({ "id": id, "index": index, "type": "function", "function": obj! { "name": M(name), "arguments": args } });
    gemini_chunk(state, json!({ "tool_calls": [call] }), Value::Null)
}
/// `geminiToOpenAIResponse(chunk, state)`
pub fn gemini_to_openai_response(chunk: &Value, state: &mut Value) -> Option<Vec<Value>> {
    let response = or(chunk.g("response"), chunk);
    let candidate = response.g("candidates").at(0);
    if !candidate.t() {
        return None;
    }
    let mut out = vec![];
    if !state.g("messageId").t() {
        let id = if response.g("responseId").t() { response.g("responseId").clone() } else { format!("msg_{}", now_ms()).into() };
        state.set("messageId", id);
        let model = [response.g("modelVersion"), state.g("model")].into_iter().find(|m| m.t()).cloned().unwrap_or("gemini".into());
        state.set("model", model);
        state.set("functionIndex", 0);
        state.set("geminiToolCallCount", 0);
        out.push(gemini_chunk(state, json!({ "role": "assistant" }), Value::Null));
    }
    for part in candidate.g("content").g("parts").arr() {
        let sig = or(part.g("thoughtSignature"), part.g("thought_signature"));
        if sig.nes().is_some() {
            state.set("pendingThoughtSignature", sig.clone());
        }
        if let Some(text) = part.opt("text").filter(|t| t.as_str() != Some("")) {
            if part.g("thought") == &Value::Bool(true) {
                out.push(gemini_chunk(state, reasoning_delta(text, false), Value::Null));
            } else {
                out.push(gemini_chunk(state, json!({ "content": text }), Value::Null));
                state.set("hasEmittedContent", true);
            }
        }
        if part.g("functionCall").t() {
            let sig = if sig.t() { sig.clone() } else { state.g("pendingThoughtSignature").clone() };
            out.push(emit_function_call(part.g("functionCall"), state, &sig));
            state.set("pendingThoughtSignature", Value::Null);
        }
        let inline = or(part.g("inlineData"), part.g("inline_data"));
        if !sig.t() && inline.g("data").t() {
            state.set("hasEmittedContent", true);
            let mime = [inline.g("mimeType"), inline.g("mime_type")].into_iter().find(|v| v.t()).cloned().unwrap_or("image/png".into());
            let url = encode_data_uri(Some(&mime), inline.opt("data"));
            out.push(gemini_chunk(state, json!({ "images": [{ "type": "image_url", "image_url": { "url": url } }] }), Value::Null));
        }
    }
    let usage = to_openai_usage(or(response.g("usageMetadata"), chunk.g("usageMetadata")), "gemini");
    if usage.t() {
        state.set("usage", usage);
    }
    let reason = candidate.g("finishReason");
    if reason.t() {
        let hidden = state.g("usage").g("completion_tokens_details").g("reasoning_tokens").clone();
        if js::to_number(&hidden) > 0.0 && !state.g("_reasoningSurfaced").t() {
            let note = format!("[thinking: {} tokens hidden by upstream]", js::to_string(&hidden));
            out.push(gemini_chunk(state, reasoning_delta(&note.into(), false), Value::Null));
            state.set("_reasoningSurfaced", true);
        }
        let calls = state.g("geminiToolCallCount").num();
        let mut finish = to_openai_finish(reason, "gemini");
        if finish.s() == "stop" && calls.is_some_and(|c| c > 0.0) {
            finish = "tool_calls".into();
        }
        if !state.g("hasEmittedContent").t() && calls == Some(0.0) {
            out.push(gemini_chunk(state, json!({ "content": "\n" }), Value::Null));
            state.set("hasEmittedContent", true);
        }
        let mut last = gemini_chunk(state, json!({}), finish.clone());
        if state.g("usage").t() {
            last.set("usage", state.g("usage").clone());
        }
        out.push(last);
        state.set("finishReason", finish);
    }
    (!out.is_empty()).then_some(out)
}

// ── OpenAI → Antigravity stream ─────────────────────────────────────────────

/// `openaiToAntigravityResponse(chunk, state)`
pub fn openai_to_antigravity_response(chunk: &Value, state: &mut Value) -> Option<Vec<Value>> {
    if !chunk.t() {
        return None;
    }
    let choice = chunk.g("choices").at(0);
    if !choice.t() {
        if chunk.g("usage").t() {
            state.set("_usage", chunk.g("usage").clone());
        }
        return None;
    }
    let (delta, finish) = (choice.g("delta"), choice.g("finish_reason"));
    if !state.g("_toolCallAccum").t() {
        state.set("_toolCallAccum", json!({}));
    }
    if !state.g("_responseId").t() {
        state.set("_responseId", if chunk.g("id").t() { chunk.g("id").clone() } else { format!("resp_{}", now_ms()).into() });
    }
    if !state.g("_modelVersion").t() {
        state.set("_modelVersion", if chunk.g("model").t() { chunk.g("model").clone() } else { "".into() });
    }
    let mut parts = vec![];
    if delta.g("reasoning_content").t() {
        parts.push(json!({ "thought": true, "text": delta.g("reasoning_content") }));
    }
    if delta.g("content").t() {
        parts.push(json!({ "text": delta.g("content") }));
    }
    if delta.g("tool_calls").t() {
        for tc in delta.g("tool_calls").arr() {
            let key = js::to_string(nullish(tc.g("index"), &json!(0)));
            let accum = state.gm("_toolCallAccum").unwrap();
            if !accum.g(&key).t() {
                accum.set(&key, json!({ "id": "", "name": "", "arguments": "" }));
                js::normalize(accum);
            }
            let slot = accum.gm(&key).unwrap();
            if tc.g("id").t() {
                slot.set("id", tc.g("id").clone());
            }
            for k in ["name", "arguments"] {
                let add = tc.g("function").g(k);
                if add.t() {
                    let next = format!("{}{}", js::to_string(slot.g(k)), js::to_string(add));
                    slot.set(k, next);
                }
            }
        }
        if parts.is_empty() && !finish.t() {
            return None;
        }
    }
    if finish.t() {
        for (_, accum) in state.g("_toolCallAccum").as_object().into_iter().flatten() {
            let args = js::parse_ok(accum.g("arguments").s()).unwrap_or_else(|| json!({}));
            let name = map::get(state.g("toolNameMap"), accum.g("name")).filter(|v| v.t()).unwrap_or(accum.g("name"));
            parts.push(json!({ "functionCall": { "name": name, "args": args } }));
        }
    }
    if parts.is_empty() {
        if !finish.t() {
            return None;
        }
        parts.push(json!({ "text": "" }));
    }
    let mut candidate = json!({ "content": { "role": "model", "parts": parts } });
    if finish.t() {
        let reason = match finish.s() {
            "length" => "MAX_TOKENS",
            "content_filter" => "SAFETY",
            _ => "STOP",
        };
        candidate.set("finishReason", reason);
    }
    let mut response = json!({ "candidates": [candidate], "modelVersion": state.g("_modelVersion"), "responseId": state.g("_responseId") });
    let usage = or(chunk.g("usage"), state.g("_usage"));
    if usage.t() {
        let n = |k: &str| if usage.g(k).t() { usage.g(k).clone() } else { json!(0) };
        let mut meta = json!({ "promptTokenCount": n("prompt_tokens"), "candidatesTokenCount": n("completion_tokens"), "totalTokenCount": n("total_tokens") });
        let thoughts = usage.g("completion_tokens_details").g("reasoning_tokens");
        if thoughts.t() {
            meta.set("thoughtsTokenCount", thoughts.clone());
        }
        let cached = usage.g("prompt_tokens_details").g("cached_tokens");
        if cached.t() {
            meta.set("cachedContentTokenCount", cached.clone());
        }
        response.set("usageMetadata", meta);
    }
    Some(vec![json!({ "response": response })])
}
