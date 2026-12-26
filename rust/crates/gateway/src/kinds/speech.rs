//! `/v1/audio/speech`: `src/sse/handlers/tts.js`,
//! `open-sse/handlers/ttsCore.js` and `ttsProviders/`.

use super::*;
use crate::executor;

pub async fn handle(mut job: Job, body: Value) -> Reply {
    let (asked, format, language) = (body.g("model"), format_of(&job, &body), body.g("language").s());
    let hint = if language.is_empty() { String::new() } else { format!(" | lang={language}") };
    log::request(&format!("POST {} | {} | format={format}{hint}", job.client.path, js::opt_to_string(body.opt("model"))));
    if let Err(refusal) = admit(&mut job, Kind::Speech, asked) {
        return refusal;
    }
    if !body.g("input").t() {
        return missing(Kind::Speech, "input");
    }
    let asked = asked.s().to_owned();
    over_models(job, Kind::Speech, body, &asked).await
}
fn format_of(job: &Job, body: &Value) -> String {
    let asked = job.client.query("response_format");
    if asked.is_empty() { body.g("response_format").nes().unwrap_or("mp3").to_owned() } else { asked }
}

/// `handleSingleModelTts(…)`
pub async fn one(job: &Job, body: &Value, asked: &str) -> Reply {
    let (provider, model) = match resolve(job, Kind::Speech, asked).await {
        Ok(found) => found,
        Err(refusal) => return refusal,
    };
    log::info("ROUTING", format!("Provider: {provider}, Voice: {model}"));
    let order = Order { job, kind: Kind::Speech, provider: &provider, model: &model };
    let entry = tables::registry_entry(&provider);
    let kinds = js::nullish(entry.g("media").g("serviceKinds"), entry.g("serviceKinds"));
    let has_accounts = kinds.arr().iter().any(|k| k == "tts") && !entry.g("noAuth").t() && config(&provider).g("authType") != "none";
    if !has_accounts {
        return Text(body).ask(&order, &NULL).await.unwrap_or_else(Fault::reply);
    }
    order.serve(&Text(body)).await
}

fn config(provider: &str) -> &'static Value {
    PROVIDER_MEDIA.g(provider).g("ttsConfig")
}
/// How a provider turns text into sound.
#[derive(Clone, Copy)]
enum Voice {
    OpenAi,
    ElevenLabs,
    OpenRouter,
    Gemini,
    Mimo,
    Ollama,
    MiniMax,
    FishAudio,
    Inworld,
    Cartesia,
    PlayHt,
    Coqui,
    Tortoise,
    /// The program of this computer that reads aloud.
    Local,
}
fn voice(provider: &str) -> Option<Voice> {
    Some(match (provider, config(provider).g("format").s()) {
        ("openai", _) => Voice::OpenAi,
        ("elevenlabs", _) => Voice::ElevenLabs,
        ("openrouter", _) => Voice::OpenRouter,
        ("gemini", _) => Voice::Gemini,
        ("xiaomi-mimo", _) => Voice::Mimo,
        ("ollama-local", _) => Voice::Ollama,
        ("local-device", _) => Voice::Local,
        (_, "minimax-tts") => Voice::MiniMax,
        (_, "fish-audio") => Voice::FishAudio,
        (_, "inworld") => Voice::Inworld,
        (_, "cartesia") => Voice::Cartesia,
        (_, "playht") => Voice::PlayHt,
        (_, "coqui") => Voice::Coqui,
        (_, "tortoise") => Voice::Tortoise,
        _ => return None,
    })
}
/// Edge and Google, where Node asks as a browser does, and what this port does
/// not know yet.
pub fn is_in_node(provider: &str) -> bool {
    voice(provider).is_none() && config(provider).t()
}

enum Sound {
    Bytes(Vec<u8>),
    /// As the provider wrote it.
    Base64(String),
}
/// Body of the request.
struct Text<'a>(&'a Value);
impl Work for Text<'_> {
    /// `handleTtsCore({ … })`
    async fn ask(&self, o: &Order<'_>, account: &Value) -> Result<Reply, Fault> {
        let text = js::trim(self.0.g("input").s());
        if text.is_empty() {
            return Err(fault(400, "Missing required field: input"));
        }
        let Some(voice) = voice(o.provider) else {
            return Err(fault(400, format!("Provider '{}' does not support TTS via this route.", o.provider)));
        };
        let wanted = format_of(o.job, self.0);
        let style = js::head(self.0.g("style").s(), 1000);
        let wish = Wish { text, model: o.model, key: account.g("apiKey").s(), language: self.0.g("language").s(), style: &style, format: &wanted };
        let made = speak(voice, &o.job.app, o.provider, &wish, account).await;
        let (sound, format) = made.map_err(|e| fault(502, if e.message.is_empty() { "TTS synthesis failed" } else { &e.message }))?;
        if wanted == "json" {
            let base64 = match sound {
                Sound::Bytes(bytes) => js::b64(bytes),
                Sound::Base64(text) => text,
            };
            return Ok(Reply::json(200, &obj! { "audio": base64, "format": format }));
        }
        let bytes = match sound {
            Sound::Bytes(bytes) => bytes,
            Sound::Base64(text) => js::b64_decode(&text),
        };
        let mime = format!("audio/{format}");
        Ok(Reply::full(200, headers(&[("content-type", &mime), ("access-control-allow-origin", "*")], &NULL), bytes))
    }
}

struct Wish<'a> {
    text: &'a str,
    /// Model and voice in one, as in `tts-1/alloy`.
    model: &'a str,
    key: &'a str,
    language: &'a str,
    style: &'a str,
    format: &'a str,
}
/// Asks for the sound; with it comes the name of its format.
async fn speak(voice: Voice, app: &App, provider: &str, w: &Wish<'_>, account: &Value) -> Result<(Sound, String), Failed> {
    let (config, key, text) = (config(provider), w.key, w.text);
    let missing_key = match voice {
        Voice::OpenAi => "No OpenAI API key configured".into(),
        Voice::ElevenLabs => "ElevenLabs API key required".into(),
        Voice::OpenRouter => "No OpenRouter API key configured".into(),
        Voice::Gemini => "No Gemini API key configured".into(),
        Voice::Coqui | Voice::Tortoise | Voice::Ollama | Voice::Local => String::new(),
        _ => format!("{provider} API key required"),
    };
    if key.is_empty() && !missing_key.is_empty() {
        return Err(Failed::new(missing_key));
    }
    let auth = bearer(key);
    let head = |name: &str, value: &str| headers(&[JSON, (name, value)], &NULL);
    let (base, bearing) = (config.g("baseUrl").s(), head("authorization", &auth));
    let known: Vec<&str> = tables::provider_models(provider).iter().filter(|m| js::or(m.g("kind"), m.g("type")) == "tts").map(|m| m.g("id").s()).collect();
    let (model, name) = split_model(w.model, known.first().unwrap_or(&""), "", &known);
    let or = |s: &str, other: &str| if s.is_empty() { other.to_owned() } else { s.to_owned() };
    match voice {
        Voice::OpenAi => {
            let default = config.g("defaultModel").s();
            let (model, name) = match w.model.split('/').collect::<Vec<_>>()[..] {
                [""] => (default, "alloy"),
                [name] => (default, name),
                [model, name] => (model, name),
                _ => (default, "alloy"),
            };
            let body = obj! { "model": model, "voice": name, "input": text };
            let mut up = post(app, "https://api.openai.com/v1/audio/speech", bearing, &body).await?;
            if !up.ok() {
                return Err(said(&mut up, |e| e.g("error").g("message"), "OpenAI TTS").await);
            }
            Ok((Sound::Bytes(up.bytes().await?), "mp3".into()))
        }
        Voice::ElevenLabs => {
            let (model, name) = match w.model.split_once('/') {
                Some((model, name)) => (model, name.split('/').next().unwrap_or("")),
                None => ("eleven_flash_v2_5", w.model),
            };
            let tuning = obj! { "stability": 0.5, "similarity_boost": 0.75 };
            let body = obj! { "text": text, "model_id": model, "voice_settings": tuning };
            let url = format!("https://api.elevenlabs.io/v1/text-to-speech/{name}");
            let mut up = post(app, &url, headers(&[("xi-api-key", key), JSON], &NULL), &body).await?;
            if !up.ok() {
                return Err(said(&mut up, |e| e.g("detail").g("message"), "ElevenLabs TTS").await);
            }
            let bytes = up.bytes().await?;
            if bytes.len() < 1024 {
                return Err(Failed::new("ElevenLabs TTS returned empty audio"));
            }
            Ok((Sound::Bytes(bytes), "mp3".into()))
        }
        Voice::OpenRouter => {
            let (model, name) = match w.model.rsplit_once('/') {
                Some((model, name)) if model.contains('/') => (model, name),
                _ => (config.g("defaultModel").s(), if w.model.is_empty() { "alloy" } else { w.model }),
            };
            let said_by_user = vec![obj! { "role": "user", "content": text }];
            let body = obj! {
                "model": model, "modalities": Value::from(vec!["text", "audio"]), "audio": obj! { "voice": name, "format": "wav" },
                "stream": true, "messages": said_by_user
            };
            let mut up = post(app, base, headers(&[JSON, ("authorization", &auth)], config), &body).await?;
            if !up.ok() {
                return Err(said(&mut up, |e| e.g("error").g("message"), "OpenRouter TTS").await);
            }
            let events = up.text().await?;
            // What follows the last line break is not complete.
            let whole = events.rsplit_once('\n').map_or("", |(whole, _)| whole);
            let data = whole.split('\n').filter_map(|line| js::parse(line.strip_prefix("data: ")?).ok());
            let all: String = data.map(|d| d.g("choices").at(0).g("delta").g("audio").g("data").clone()).filter(|d| d.t()).map(|d| js::to_string(&d)).collect();
            if all.is_empty() {
                return Err(Failed::new("OpenRouter TTS returned no audio data"));
            }
            Ok((Sound::Base64(all), "wav".into()))
        }
        Voice::Gemini => {
            let (model, name) = gemini_voice(w.model);
            let prompt = match w.language {
                _ if jsre!(r":\s").test(text) => text.to_owned(),
                "" => format!("Say: {text}"),
                language => format!("Say in {language}: {text}"),
            };
            let speaker = obj! { "voiceConfig": obj! { "prebuiltVoiceConfig": obj! { "voiceName": name } } };
            let body = obj! {
                "contents": vec![obj! { "parts": vec![obj! { "text": prompt }] }],
                "generationConfig": obj! { "responseModalities": Value::from(vec!["AUDIO"]), "speechConfig": speaker }
            };
            let mut up = post(app, &format!("{base}/{model}:generateContent?key={key}"), headers(&[JSON], &NULL), &body).await?;
            if !up.ok() {
                return Err(said(&mut up, |e| e.g("error").g("message"), "Gemini TTS").await);
            }
            let data = up.json().await?;
            let first = data.g("candidates").at(0);
            let sound = first.g("content").g("parts").arr().iter().map(|p| p.g("inlineData").g("data")).find(|d| d.t());
            let Some(sound) = sound else {
                let reason = [first.g("finishReason"), data.g("promptFeedback").g("blockReason")].into_iter().find(|r| r.t());
                let reason = reason.map_or("unknown".into(), js::to_string);
                return Err(Failed::new(format!("Gemini TTS returned no audio (finishReason: {reason}, voice: {name}, model: {model})")));
            };
            Ok((Sound::Bytes(wav(&js::b64_decode(sound.s()))), "wav".into()))
        }
        Voice::Mimo => {
            let default = "mimo-v2.5-tts";
            let (model, name) = split_model(w.model, default, "mimo_default", &[default]);
            let mut wishes = vec![];
            if !w.language.is_empty() {
                wishes.push(format!("Speak in {}.", w.language));
            }
            if !w.style.is_empty() {
                wishes.push(w.style.to_owned());
            }
            let mut messages = vec![obj! { "role": "assistant", "content": text }];
            if !wishes.is_empty() {
                messages.insert(0, obj! { "role": "user", "content": wishes.join(" ") });
            }
            let audio = obj! { "format": "wav", "voice": or(name, "mimo_default") };
            let body = obj! { "model": model, "stream": false, "messages": messages, "audio": audio };
            let mut up = post(app, "https://api.xiaomimimo.com/v1/chat/completions", bearing, &body).await?;
            let data = js::parse(&up.text().await?).unwrap_or_default();
            let detail = data.g("error").g("message");
            if !up.ok() {
                let detail = if detail.t() { format!(": {}", js::to_string(detail)) } else { String::new() };
                return Err(Failed::new(format!("MiMo TTS request failed ({}){detail}", up.status)));
            }
            let audio = data.g("choices").at(0).g("message").g("audio");
            if !audio.g("data").t() {
                return Err(Failed::new(if detail.t() { js::to_string(detail) } else { "MiMo TTS returned no audio".into() }));
            }
            Ok((Sound::Base64(js::to_string(audio.g("data"))), or(audio.g("format").s(), "wav")))
        }
        Voice::Ollama => ollama(app, w, account).await,
        Voice::Local => aloud(text, w.model).await,
        Voice::MiniMax => {
            let speaker = obj! { "voice_id": or(name, "English_expressive_narrator"), "speed": 1, "vol": 1, "pitch": 0 };
            let body = obj! {
                "model": or(model, "speech-2.8-hd"), "text": text, "stream": false, "language_boost": "auto", "output_format": "hex",
                "voice_setting": speaker, "audio_setting": obj! { "sample_rate": 32000, "bitrate": 128000, "format": "mp3", "channel": 1 }
            };
            let mut up = post(app, base, bearing, &body).await?;
            let raw = up.text().await?;
            let data = js::parse(&raw).unwrap_or_default();
            let state = js::or(data.g("base_resp"), data.g("baseResp"));
            let message = [state.g("status_msg"), state.g("statusMsg"), data.g("message")].into_iter().find(|m| m.t()).map(js::to_string);
            if !up.ok() {
                return Err(Failed::new(message.unwrap_or_else(|| or(&raw, &format!("MiniMax TTS error ({})", up.status)))));
            }
            let code = js::nullish(state.g("status_code"), state.g("statusCode"));
            if !code.is_null() && js::to_number(code) != 0.0 {
                return Err(Failed::new(message.unwrap_or("MiniMax TTS upstream error".into())));
            }
            let hex = js::trim(data.g("data").g("audio").s());
            if hex.is_empty() {
                return Err(Failed::new("MiniMax TTS returned no audio"));
            }
            let bytes = js::hex_decode(hex).ok_or_else(|| Failed::new("MiniMax TTS returned invalid audio"))?;
            let format = [data.g("extra_info").g("audio_format"), data.g("extraInfo").g("audioFormat")].into_iter().find(|f| f.t());
            Ok((Sound::Bytes(bytes), format.map_or("mp3".into(), js::to_string)))
        }
        Voice::Inworld => {
            let body = obj! {
                "text": text, "voiceId": or(name, "Alex"), "modelId": or(model, "inworld-tts-1.5-mini"), "audioConfig": obj! { "audioEncoding": "MP3" }
            };
            let mut up = post(app, base, head("authorization", &format!("Basic {key}")), &body).await?;
            if !up.ok() {
                return Err(refused(&mut up).await);
            }
            let data = up.json().await?;
            if !data.g("audioContent").t() {
                return Err(Failed::new("Inworld TTS returned no audio"));
            }
            Ok((Sound::Base64(js::to_string(data.g("audioContent"))), "mp3".into()))
        }
        Voice::Cartesia => {
            let mut body = obj! { "model_id": or(model, "sonic-2"), "transcript": text };
            body.set_opt("voice", (!name.is_empty()).then(|| obj! { "mode": "id", "id": name }));
            body.set("output_format", obj! { "container": "mp3", "bit_rate": 128000, "sample_rate": 44100 });
            let head = headers(&[JSON, ("x-api-key", key), ("cartesia-version", "2024-06-10")], &NULL);
            sound_of(post(app, base, head, &body).await?, "mp3").await
        }
        Voice::PlayHt => {
            let mut parts = key.split(':');
            let (user, secret) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            let sample = "s3://voice-cloning-zero-shot/d9ff78ba-d016-47f6-b0ef-dd630f59414e/female-cs/manifest.json";
            let body = obj! { "text": text, "voice": or(name, sample), "voice_engine": or(model, "PlayDialog"), "output_format": "mp3", "speed": 1 };
            let auth = bearer(&or(secret, key));
            let head = headers(&[JSON, ("accept", "audio/mpeg"), ("x-user-id", user), ("authorization", &auth)], &NULL);
            sound_of(post(app, base, head, &body).await?, "mp3").await
        }
        Voice::FishAudio => {
            let mut body = obj! { "text": text, "format": "mp3" };
            body.set_opt("reference_id", (!name.is_empty()).then(|| name.into()));
            let head = headers(&[JSON, ("authorization", &auth), ("model", &or(model, "s2.1-pro-free"))], &NULL);
            sound_of(post(app, base, head, &body).await?, "mp3").await
        }
        Voice::Coqui => {
            let mut body = obj! { "text": text };
            body.set_opt("speaker_id", (!name.is_empty()).then(|| name.into()));
            sound_of(post(app, base, headers(&[JSON], &NULL), &body).await?, "wav").await
        }
        Voice::Tortoise => {
            let body = obj! { "text": text, "voice": or(name, "random") };
            sound_of(post(app, base, headers(&[JSON], &NULL), &body).await?, "wav").await
        }
    }
}

/// A directory that goes with the one who made it.
struct Workplace(std::path::PathBuf);
impl Workplace {
    fn new() -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("tts-{}", js::random_base36(6)));
        std::fs::create_dir(&dir).map(|()| Workplace(dir))
    }
}
impl Drop for Workplace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
/// `execFile(program, args)`
async fn run(program: &str, args: &[&str]) -> Result<(), Failed> {
    let done = tokio::process::Command::new(program).args(args).stdin(std::process::Stdio::null()).kill_on_drop(true).output().await;
    let done = done.map_err(|e| Failed::new(if e.kind() == std::io::ErrorKind::NotFound { format!("spawn {program} ENOENT") } else { e.to_string() }))?;
    if done.status.success() {
        return Ok(());
    }
    Err(Failed::new(format!("Command failed: {program} {}\n{}", args.join(" "), String::from_utf8_lossy(&done.stderr))))
}
/// The programs `say` and `ffmpeg`, as on a Mac.
async fn aloud(text: &str, voice: &str) -> Result<(Sound, String), Failed> {
    let broken = |e: std::io::Error| Failed::new(e.to_string());
    let dir = Workplace::new().map_err(broken)?;
    let at = |name: &str| dir.0.join(name).to_string_lossy().into_owned();
    let (raw, made) = (at("out.aiff"), at("out.mp3"));
    // A text is no option of the program.
    let text = if text.starts_with('-') { format!(" {text}") } else { text.to_owned() };
    let args = ["-v", voice, "-o", &raw, &text];
    run("say", if voice.is_empty() { &args[2..] } else { &args }).await?;
    run("ffmpeg", &["-y", "-i", &raw, "-codec:a", "libmp3lame", "-qscale:a", "4", &made]).await?;
    let sound = tokio::fs::read(&made).await.map_err(broken)?;
    Ok((Sound::Bytes(sound), "mp3".into()))
}

/// Ollama on the user's own computer. When it does not have the model or the
/// voice, one that it has is tried.
async fn ollama(app: &App, w: &Wish<'_>, account: &Value) -> Result<(Sound, String), Failed> {
    let host = executor::ollama_host(account).trim_end_matches('/');
    let host = host.strip_suffix("/v1/audio/speech").unwrap_or(host);
    let host = host.strip_suffix("/v1").unwrap_or(host);
    let (default, plain) = ("phonon:multilingual", "default");
    let parts: Vec<&str> = w.model.split('/').filter(|p| !p.is_empty()).collect();
    let (mut model, voice) = match parts[..] {
        [] => (default.to_owned(), plain.to_owned()),
        [one] if one.starts_with("phonon") => (one.to_owned(), plain.to_owned()),
        [one] => (default.to_owned(), one.to_owned()),
        [model, ref voice @ ..] => (model.to_owned(), voice.join("/")),
    };
    let format = if w.format == "pcm" { "pcm" } else { "wav" };
    let mut head = headers(&[JSON], &NULL);
    if !w.key.is_empty() {
        head.push(("authorization".into(), bearer(w.key)));
    }
    let url = format!("{host}/v1/audio/speech");
    let ask = async |model: &str, voice: &str| {
        let body = obj! { "model": model, "input": w.text, "voice": voice, "response_format": format };
        post(app, &url, head.clone(), &body).await.map_err(|e| {
            if e.message.contains("fetch failed") {
                return Failed::new(format!("Cannot connect to Ollama at {host}. Please ensure Ollama is running (e.g. 'ollama serve')."));
            }
            e
        })
    };
    let mut up = ask(&model, &voice).await?;
    if up.status == 404 && model.starts_with("phonon") {
        let tags = get(app, Some(&format!("{host}/api/tags").into()), vec![]).await;
        let tags = match tags {
            Ok(mut tags) if tags.ok() => tags.json().await.unwrap_or_default(),
            _ => Value::Null,
        };
        let installed = tags.g("models").arr().iter().map(|m| js::or(m.g("name"), m.g("model")).s());
        let other = installed.filter(|m| m.starts_with("phonon") && *m != model).map(str::to_owned).next();
        let other = other.or_else(|| match model.as_str() {
            "phonon" => Some("phonon:multilingual".into()),
            "phonon:multilingual" => Some("phonon:latest".into()),
            _ => None,
        });
        if let Some(other) = other {
            up = ask(&other, &voice).await?;
            if up.ok() {
                return sound_of(up, w.format).await;
            }
            model = other;
        }
    }
    if up.status == 400 && voice != plain {
        let why = up.text().await.unwrap_or_default();
        if why.contains("voice") && why.contains("not found") {
            let again = ask(&model, plain).await?;
            if again.ok() {
                return sound_of(again, w.format).await;
            }
        }
        up.unread(why.into());
    }
    sound_of(up, w.format).await
}

/// `parseModelVoice(model, defaultModel, defaultVoice, knownModels)`
fn split_model<'a>(asked: &'a str, model: &'a str, voice: &'a str, known: &[&'a str]) -> (&'a str, &'a str) {
    if asked.is_empty() {
        return (model, voice);
    }
    let mut known: Vec<&str> = known.iter().copied().filter(|id| !id.is_empty()).collect();
    known.sort_by_key(|id| std::cmp::Reverse(js::len(id)));
    for id in known {
        match asked.strip_prefix(id) {
            Some("") => return (id, voice),
            Some(rest) if rest.starts_with('/') => return (id, &rest[1..]),
            _ => {}
        }
    }
    match asked.rsplit_once('/') {
        Some((model, voice)) if !model.is_empty() => (model, voice),
        _ => (if model.is_empty() { asked } else { model }, if voice.is_empty() { asked } else { voice }),
    }
}
/// `parseGeminiModelVoice(input)`
fn gemini_voice(asked: &str) -> (&str, &str) {
    let own = tables::provider_models("gemini").iter().filter(|m| js::or(m.g("kind"), m.g("type")) == "tts");
    let all = config("gemini").g("models").arr().iter().chain(tables::provider_models("gemini-tts-models")).chain(own);
    let known: Vec<&str> = all.filter_map(|m| m.g("id").nes()).collect();
    let default = known.first().copied().unwrap_or("gemini-3.1-flash-tts-preview");
    for id in &known {
        match asked.strip_prefix(id) {
            Some("") => return (id, "Kore"),
            Some(rest) if rest.starts_with('/') => return (id, &rest[1..]),
            _ => {}
        }
    }
    (default, if asked.is_empty() { "Kore" } else { asked })
}
/// Puts the header of a WAV file (24 kHz, mono, 16 bits) in front of samples.
fn wav(samples: &[u8]) -> Vec<u8> {
    let (rate, size) = (24_000u32, samples.len() as u32);
    let mut out = Vec::with_capacity(44 + samples.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + size).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    for n in [1u16, 1] {
        out.extend_from_slice(&n.to_le_bytes());
    }
    for n in [rate, rate * 2] {
        out.extend_from_slice(&n.to_le_bytes());
    }
    for n in [2u16, 16] {
        out.extend_from_slice(&n.to_le_bytes());
    }
    out.extend_from_slice(b"data");
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(samples);
    out
}

/// `responseToBase64(response, defaultFormat)`, or `throwUpstreamError(response)`
async fn sound_of(mut up: Upstream, default: &str) -> Result<(Sound, String), Failed> {
    if !up.ok() {
        return Err(refused(&mut up).await);
    }
    let bytes = up.bytes().await?;
    if bytes.len() < 100 {
        return Err(Failed::new("Upstream returned empty audio"));
    }
    let mime = up.header("content-type");
    let known = [("wav", "wav"), ("mpeg", "mp3"), ("mp3", "mp3"), ("ogg", "ogg"), ("pcm", "pcm")];
    let format = known.iter().find(|(part, _)| mime.contains(part)).map_or(default, |(_, format)| format);
    Ok((Sound::Bytes(bytes), format.to_owned()))
}
async fn refused(up: &mut Upstream) -> Failed {
    let text = up.text().await.unwrap_or_default();
    let e = js::parse(&text).unwrap_or_default();
    let detail = e.g("detail");
    let own = [e.g("error").g("message"), e.g("message"), detail.g("message"), if detail.is_string() { detail } else { &NULL }];
    Failed::new(match own.into_iter().find(|m| m.t()) {
        Some(message) => js::to_string(message),
        None if text.is_empty() => format!("Upstream error ({})", up.status),
        None => text,
    })
}
/// The message a provider put in its JSON.
async fn said(up: &mut Upstream, message: impl Fn(&Value) -> &Value, what: &str) -> Failed {
    let e = up.json().await.unwrap_or_default();
    let message = message(&e);
    Failed::new(if message.t() { js::to_string(message) } else { format!("{what} failed: {}", up.status) })
}
