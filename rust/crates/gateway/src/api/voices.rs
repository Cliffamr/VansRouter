//! The voices providers offer: `/api/media-providers/tts/…`,
//! `src/lib/ttsVoices.js` and `/v1/audio/voices`. Those of Microsoft's browser
//! are asked for by Node.

use super::{Answer, Ask, Stop};
use crate::http::{Failed, Headers};
use crate::kinds::wire;
use crate::models::ui_entry;
use crate::reply::Reply;
use crate::state::{blocking, App};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use tokio::process::Command;
use tokio::sync::OnceCell;
use vr_core::js::{self, J, JMut, Value, NULL};
use vr_core::tables::DASHBOARD;
use vr_core::{intl, jsre, obj};
use vr_store::connections;

/// The status and what goes with it.
type Found = Result<(u16, Value), Failed>;

// ── voices under their languages ────────────────────────────────────────────

#[derive(Default)]
struct Languages(Vec<Language>);
struct Language {
    code: String,
    name: String,
    voices: Vec<Value>,
}
impl Languages {
    fn add(&mut self, code: &str, name: impl FnOnce() -> String, voice: Value) {
        let at = self.0.iter().position(|l| l.code == code).unwrap_or_else(|| {
            self.0.push(Language { code: code.into(), name: name(), voices: vec![] });
            self.0.len() - 1
        });
        self.0[at].voices.push(voice);
    }
    /// The same voice is listed once for each language.
    fn add_new(&mut self, code: &str, name: impl FnOnce() -> String, voice: Value) {
        if !self.0.iter().any(|l| l.code == code && l.voices.iter().any(|v| v.g("id") == voice.g("id"))) {
            self.add(code, name, voice);
        }
    }
    /// `{ languages, byLang }`, or the voices of the language that is asked for.
    fn shown(mut self, wanted: &str) -> Value {
        if !wanted.is_empty() {
            let own = self.0.into_iter().find(|l| l.code == wanted);
            return obj! { "voices": own.map_or(vec![], |l| l.voices) };
        }
        let one = |l: &Language| obj! { "code": l.code.as_str(), "name": l.name.as_str(), "voices": l.voices.clone() };
        let mut by_code = js::empty();
        for l in &self.0 {
            by_code.set(&l.code, one(l));
        }
        self.0.sort_by(|a, b| intl::compare(&a.name, &b.name));
        obj! { "languages": self.0.iter().map(one).collect::<Vec<_>>(), "byLang": by_code }
    }
}
fn failed(why: impl Into<String>, status: u16) -> Found {
    Ok((status, obj! { "error": why.into() }))
}
/// The first that counts as true.
fn first<'a>(v: &'a Value, names: &[&str]) -> &'a Value {
    names.iter().map(|n| v.g(n)).find(|v| v.t()).unwrap_or(&NULL)
}
/// `data[name] || []`
fn listed<'a>(data: &'a Value, name: &str) -> Result<&'a [Value], Failed> {
    if data.is_null() { Err(Failed::new(format!("Cannot read properties of null (reading '{name}')"))) } else { Ok(data.g(name).arr()) }
}
fn or_empty(v: &Value) -> Value {
    js::or(v, &"".into()).clone()
}

// ── the providers ───────────────────────────────────────────────────────────

/// The key of the first account that is switched on.
fn key_of(app: &App, provider: &str) -> Result<Option<String>, Failed> {
    let all = blocking(|| connections::list(&app.db, Some(provider), Some(true))).map_err(|e| Failed::new(e.to_string()))?;
    Ok(all.first().and_then(|c| c.g("apiKey").nes()).map(str::to_owned))
}
/// What Deepgram or Inworld answers, or what went wrong.
async fn asked(app: &App, name: &str, url: &str, scheme: &str) -> Result<Result<Value, (u16, Value)>, Failed> {
    let Some(key) = key_of(app, &name.to_lowercase())? else { return Ok(Err((400, obj! { "error": format!("No {name} connection found") }))) };
    let headers = wire::headers(&[("authorization", &format!("{scheme} {key}"))], &NULL);
    let mut up = wire::get(app, Some(&url.into()), headers).await?;
    if !up.ok() {
        let text = up.text().await.unwrap_or_default();
        return Ok(Err((502, obj! { "error": format!("{name} API {}: {}", up.status, if text.is_empty() { "Failed" } else { &text }) })));
    }
    Ok(Ok(up.json().await?))
}
async fn deepgram(app: &App, wanted: &str) -> Found {
    let data = match asked(app, "Deepgram", "https://api.deepgram.com/v1/models", "Token").await? {
        Ok(data) => data,
        Err(refused) => return Ok(refused),
    };
    let mut all = Languages::default();
    for m in listed(&data, "tts")? {
        let own = m.g("canonical_name").s().rsplit('-').next().filter(|code| !code.is_empty()).unwrap_or("en").into();
        let codes = Some(m.g("languages").arr()).filter(|l| !l.is_empty()).unwrap_or(std::slice::from_ref(&own));
        let id = first(m, &["canonical_name", "name"]);
        let gender = m.g("metadata").g("tags").arr().iter().find(|t| matches!(t.s(), "masculine" | "feminine"));
        for code in codes.iter().map(js::to_string) {
            let voice = obj! { "id": id.clone(), "name": js::or(m.g("name"), id).clone(), "gender": gender.cloned().unwrap_or("".into()), "lang": code.as_str() };
            all.add_new(&code, || intl::language(&code), voice);
        }
    }
    Ok((200, all.shown(wanted)))
}
async fn inworld(app: &App, wanted: &str) -> Found {
    let data = match asked(app, "Inworld", "https://api.inworld.ai/tts/v1/voices", "Basic").await? {
        Ok(data) => data,
        Err(refused) => return Ok(refused),
    };
    let mut all = Languages::default();
    let usual = Value::from("en");
    for v in listed(&data, "voices")? {
        let codes = Some(v.g("languages").arr()).filter(|l| !l.is_empty()).unwrap_or(std::slice::from_ref(&usual));
        for code in codes.iter().map(js::to_string) {
            let mut voice = js::empty();
            voice.set_opt("id", v.opt("voiceId").cloned());
            voice.set_opt("name", v.g("displayName").t().then(|| v.g("displayName").clone()).or_else(|| v.opt("voiceId").cloned()));
            voice.set("gender", or_empty(v.g("gender")));
            voice.set("lang", code.as_str());
            all.add_new(&code, || intl::language(&code), voice);
        }
    }
    Ok((200, all.shown(wanted)))
}

/// `fetchElevenLabsVoices(apiKey)`: the list, remembered for a day.
async fn from_elevenlabs(app: &App, key: &str) -> Result<Arc<Vec<Value>>, Failed> {
    const DAY_MS: i64 = 24 * 60 * 60 * 1000;
    type Known = HashMap<String, (i64, Arc<Vec<Value>>)>;
    static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);
    let known = || KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if key.is_empty() {
        return Err(Failed::new("ElevenLabs API key required"));
    }
    let now = js::now_ms();
    if let Some((_, voices)) = known().get(key).filter(|(at, _)| now - at < DAY_MS) {
        return Ok(voices.clone());
    }
    let headers: Headers = wire::headers(&[("xi-api-key", key), wire::JSON], &NULL);
    let mut up = wire::get(app, Some(&"https://api.elevenlabs.io/v1/voices".into()), headers).await?;
    if !up.ok() {
        return Err(Failed::new(format!("ElevenLabs voices fetch failed: {}", up.status)));
    }
    let voices = Arc::new(listed(&up.json().await?, "voices")?.to_vec());
    let mut all = known();
    all.retain(|_, (at, _)| now - *at < DAY_MS);
    all.insert(key.into(), (now, voices.clone()));
    Ok(voices)
}
async fn elevenlabs(app: &App, wanted: &str) -> Found {
    let Some(key) = key_of(app, "elevenlabs")? else { return failed("No ElevenLabs connection found", 400) };
    let mut all = Languages::default();
    for v in from_elevenlabs(app, &key).await?.iter() {
        let own = js::to_string(js::or(v.g("labels").g("language"), &"en".into()));
        let others = v.g("verified_languages").arr().iter().map(|l| l.g("language")).filter(|l| l.t()).map(js::to_string).filter(|l| *l != own);
        for code in std::iter::once(own.clone()).chain(others) {
            let mut voice = js::empty();
            voice.set_opt("id", v.opt("voice_id").cloned());
            voice.set_opt("name", v.opt("name").cloned());
            voice.set("gender", or_empty(v.g("labels").g("gender")));
            voice.set("lang", code.as_str());
            voice.set("free_users_allowed", v.g("category") == "premade" || v.g("is_owner") == &Value::Bool(true));
            all.add_new(&code, || intl::language(&code), voice);
        }
    }
    Ok((200, all.shown(wanted)))
}

/// MiniMax sorts its voices by where they come from.
async fn minimax(app: &App, provider: &str, kind: &str, wanted: &str) -> Found {
    let (provider, url) = if provider == "minimax-cn" { (provider, "https://api.minimaxi.com/v1/get_voice") } else { ("minimax", "https://api.minimax.io/v1/get_voice") };
    let Some(key) = key_of(app, provider)? else { return failed(format!("No {provider} connection found"), 400) };
    let headers = wire::headers(&[("authorization", &wire::bearer(&key)), wire::JSON], &NULL);
    let mut up = wire::post(app, url, headers, &obj! { "voice_type": if kind.is_empty() { "all" } else { kind } }).await?;
    let raw = up.text().await?;
    let data = js::parse(&raw).unwrap_or_else(|_| js::empty());
    if data.is_null() {
        return Err(Failed::new("Cannot read properties of null (reading 'base_resp')"));
    }
    let state = first(&data, &["base_resp", "baseResp"]);
    let code = js::nullish(state.g("status_code"), state.g("statusCode"));
    let why = js::or(first(state, &["status_msg", "statusMsg"]), data.g("message"));
    let why = if why.t() { js::to_string(why) } else { String::new() };
    if !up.ok() {
        let why = [why.as_str(), &raw, "Failed"].into_iter().find(|w| !w.is_empty()).unwrap_or_default().to_owned();
        return failed(format!("MiniMax API {}: {why}", up.status), 502);
    }
    if !code.is_null() && js::to_number(code) != 0.0 {
        return failed(if why.is_empty() { "MiniMax voice API error" } else { &why }, 502);
    }
    const CUSTOM: &str = "Custom";
    let mut all = Languages::default();
    for (group, title) in [("system_voice", ""), ("voice_cloning", "Cloned"), ("voice_generation", "Generated"), ("music_generation", "Music")] {
        for item in data.g(group).arr() {
            let id = first(item, &["voice_id", "voiceId"]);
            if !id.t() {
                continue;
            }
            let name = js::to_string(js::or(first(item, &["voice_name", "voiceName"]), id));
            let language = js::trim(id.s()).split_once('_').map(|(language, _)| language).filter(|l| title.is_empty() && !l.is_empty()).unwrap_or(CUSTOM);
            let name = if title.is_empty() { name } else { format!("{name} · {title}") };
            all.add_new(language, || language.to_owned(), obj! { "id": id.clone(), "name": name, "lang": language, "category": group });
        }
    }
    // Under `byLang` are the same lists as under `languages`.
    for l in &mut all.0 {
        l.voices.sort_by(|a, b| intl::compare(a.g("name").s(), b.g("name").s()));
    }
    let mut shown = all.shown(wanted);
    if let Some(Value::Array(list)) = shown.get_mut("languages") {
        list.sort_by_key(|l| l.g("code") == CUSTOM);
    }
    Ok((200, shown))
}

// ── the voices of this computer ─────────────────────────────────────────────

const ON_WINDOWS: &str = "Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
$s.GetInstalledVoices() | ForEach-Object { $v = $_.VoiceInfo; [PSCustomObject]@{ Name=$v.Name; Culture=$v.Culture.Name; Gender=$v.Gender } } | ConvertTo-Json -Compress";
pub async fn said_by(program: &str, args: &[&str]) -> Option<String> {
    let mut command = Command::new(program);
    // No window for it.
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let done = command.args(args).kill_on_drop(true).output().await.ok()?;
    done.status.success().then(|| String::from_utf8_lossy(&done.stdout).into_owned())
}
fn local(name: &str, language: &str, country: &str, locale: String, gender: &str) -> Value {
    obj! {
        "id": name, "name": name, "locale": locale, "lang": language, "country": country,
        "countryName": intl::region(country), "langName": intl::language(language), "gender": gender,
    }
}
/// `fetchLocalDeviceVoices()`; what fails is tried again the next time.
async fn of_this_computer() -> &'static [Value] {
    static KNOWN: OnceCell<Vec<Value>> = OnceCell::const_new();
    let ask = async {
        if cfg!(windows) {
            let text = said_by("powershell.exe", &["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", ON_WINDOWS]).await.ok_or(())?;
            let text = js::trim(&text);
            let list = if text.is_empty() { Value::Array(vec![]) } else { js::parse(text).map_err(drop)? };
            let list = if list.is_array() { list } else { Value::Array(vec![list]) };
            return Ok::<_, ()>(list.arr().iter().map(|v| {
                let culture = v.g("Culture").nes().unwrap_or("en-US");
                let mut parts = culture.split('-');
                let (language, country) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
                let gender = match (v.g("Gender").num(), v.g("Gender").s()) {
                    (Some(1.0), _) | (_, "Male") => "Male",
                    (Some(2.0), _) | (_, "Female") => "Female",
                    _ => "",
                };
                local(v.g("Name").s(), language, country, culture.to_owned(), gender)
            }).collect());
        }
        let text = said_by("say", &["-v", "?"]).await.ok_or(())?;
        let line = jsre!(r"^([^\s].*?)\s{2,}([a-z]{2}_[A-Z]{2})");
        Ok(text.split('\n').filter_map(|row| {
            let found = line.exec(row)?;
            let (name, locale) = (js::trim(found.get(row, 1)), found.get(row, 2));
            let (language, country) = locale.split_once('_')?;
            Some(local(name, language, country, locale.replacen('_', "-", 1), ""))
        }).collect::<Vec<_>>())
    };
    KNOWN.get_or_try_init(|| ask).await.map_or(&[], |all: &Vec<Value>| all.as_slice())
}

/// `listTtsVoices(provider, langFilter, apiKey)`
async fn all_of(app: &App, provider: &str, wanted: &str, key: &str) -> Found {
    /// ElevenLabs and Gemini describe their voices alike.
    fn labelled(v: &Value) -> Value {
        let locale = js::to_string(js::or(v.g("labels").g("language"), &"en".into()));
        let language = locale.split('-').next().unwrap_or_default();
        let mut out = js::empty();
        out.set_opt("id", v.opt("voice_id").cloned());
        out.set_opt("name", v.opt("name").cloned());
        for (k, v) in [("locale", locale.as_str()), ("lang", language), ("country", ""), ("countryName", ""), ("langName", &intl::language(language))] {
            out.set(k, v);
        }
        out.set("gender", or_empty(v.g("labels").g("gender")));
        out.set_opt("category", v.opt("category").cloned());
        out
    }
    let mut voices: Vec<Value> = match provider {
        "local-device" => of_this_computer().await.to_vec(),
        "elevenlabs" => from_elevenlabs(app, key).await?.iter().map(labelled).collect(),
        "gemini" => DASHBOARD.g("geminiVoices").arr().iter().map(labelled).collect(),
        _ => return failed(format!("Provider '{provider}' does not support voice listing"), 400),
    };
    voices.retain(|v| wanted.is_empty() || v.g("lang") == wanted);
    let mut all = Languages::default();
    for v in &voices {
        all.add(v.g("lang").s(), || v.g("langName").s().to_owned(), v.clone());
    }
    let mut out = obj! { "voices": voices };
    let shown = all.shown("");
    for k in ["languages", "byLang"] {
        out.set(k, shown.g(k).clone());
    }
    Ok((200, out))
}

// ── the calls ───────────────────────────────────────────────────────────────

const EDGE: &str = "edge-tts";
fn answered(found: Found, otherwise: &str) -> Answer {
    let (status, body) = found.unwrap_or_else(|e| (502, obj! { "error": if e.message.is_empty() { otherwise } else { &e.message } }));
    Ok(Reply::plain(status, &body))
}
fn query<'a>(ask: &'a Ask<'_>, name: &str) -> &'a str {
    ask.query.iter().find(|(k, _)| k == name).map_or("", |(_, v)| v)
}
pub async fn list(ask: &Ask<'_>) -> Answer {
    let provider = Some(query(ask, "provider")).filter(|p| !p.is_empty()).unwrap_or(EDGE);
    if provider == EDGE {
        return Err(Stop::Node);
    }
    answered(all_of(ask.app, provider, query(ask, "lang"), query(ask, "apiKey")).await, "Failed to fetch voices")
}
pub async fn of_provider(ask: &Ask<'_>) -> Answer {
    let (app, wanted) = (ask.app, query(ask, "lang"));
    let (found, otherwise) = match ask.id.as_str() {
        "deepgram" => (deepgram(app, wanted).await, "Failed to fetch voices"),
        "elevenlabs" => (elevenlabs(app, wanted).await, "Failed to fetch voices"),
        "inworld" => (inworld(app, wanted).await, "Failed to fetch voices"),
        "minimax" => (minimax(app, query(ask, "provider"), query(ask, "voice_type"), wanted).await, "Failed to fetch MiniMax voices"),
        _ => return Err(Stop::Node),
    };
    answered(found, otherwise)
}

/// `/v1/audio/voices`; `None` where Node has to ask.
pub async fn public(app: &App, provider: &str, wanted: &str) -> Option<Reply> {
    let refused = |status, why: String, kind: &str| Reply::json(status, &obj! { "error": obj! { "message": why, "type": kind } });
    let found = match provider {
        EDGE => return None,
        "local-device" => all_of(app, provider, wanted, "").await,
        "elevenlabs" => elevenlabs(app, wanted).await,
        "deepgram" => deepgram(app, wanted).await,
        "inworld" => inworld(app, wanted).await,
        _ => return Some(refused(400, "provider must be one of: elevenlabs, deepgram, inworld, edge-tts, local-device".into(), "invalid_request_error")),
    };
    let (status, data) = found.unwrap_or_else(|e| (502, obj! { "error": e.message }));
    if data.g("error").t() {
        return Some(refused(status, js::to_string(data.g("error")), "server_error"));
    }
    let entry = ui_entry(provider);
    let alias = ["uiAlias", "alias"].iter().find_map(|k| entry.g(k).nes()).unwrap_or(provider);
    let by_code = data.g("byLang").as_object().into_iter().flat_map(|all| all.values()).flat_map(|l| l.g("voices").arr());
    let voices: Vec<&Value> = if wanted.is_empty() { by_code.collect() } else { data.g("voices").arr().iter().collect() };
    let rows: Vec<Value> = voices.into_iter().map(|v| {
        let mut row = js::empty();
        row.set_opt("id", v.opt("id").cloned());
        row.set_opt("name", v.opt("name").cloned());
        row.set("lang", or_empty(v.g("lang")));
        row.set("gender", or_empty(v.g("gender")));
        row.set("model", format!("{alias}/{}", js::opt_to_string(v.opt("id"))));
        row
    }).collect();
    Some(Reply::json(200, &obj! { "object": "list", "data": rows }))
}
