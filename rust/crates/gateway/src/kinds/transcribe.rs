//! `/v1/audio/transcriptions`: `src/sse/handlers/stt.js` and
//! `open-sse/handlers/sttCore.js`.

use super::*;
use std::time::Duration;
use tokio::time::Instant;

pub async fn handle(mut job: Job, form: Value, file: Option<Upload>) -> Reply {
    let asked = form.g("model");
    log::request(&format!("POST /v1/audio/transcriptions | {}", js::to_string(asked)));
    if let Err(refusal) = admit(&mut job, Kind::Transcribe, asked) {
        return refusal;
    }
    let Some(file) = file else { return missing(Kind::Transcribe, "file") };
    let (provider, model) = match resolve(&job, Kind::Transcribe, asked.s()).await {
        Ok(found) => found,
        Err(refusal) => return refusal,
    };
    log::info("ROUTING", format!("Provider: {provider}, Model: {model}"));
    if !config(&provider).t() {
        return error(400, &format!("Provider '{provider}' does not support STT"));
    }
    let marker = blocking(|| marker(&job.app.db, &provider, &model));
    let order = Order { job: &job, kind: Kind::Transcribe, provider: &provider, model: &model };
    order.serve(&Recording { form: &form, file: &file, marker }).await
}

fn config(provider: &str) -> &'static Value {
    PROVIDER_MEDIA.g(provider).g("sttConfig")
}
/// How a model wants to be asked, when that is not what its provider does.
fn marker(db: &Db, provider: &str, model: &str) -> String {
    let custom = vr_store::models::custom(db).unwrap_or_default();
    let own = custom.iter().filter(|c| c.g("type") == "stt" && c.g("providerAlias") == provider && c.g("id") == model);
    let own = own.map(|c| js::trim(c.g("transport").s())).find(|t| !t.is_empty());
    let known = || {
        let list = tables::models_by_provider_id(provider);
        list.iter().find(|m| m.g("id") == model && m.g("kind") == "stt").map(|m| js::trim(m.g("transport").s()))
    };
    own.or_else(known).unwrap_or("").to_owned()
}
/// Gemini's live models talk over a web socket, Codex with a ChatGPT login.
pub fn is_in_node(db: &Db, provider: &str, model: &str) -> bool {
    provider == "codex" || marker(db, provider, model) == "gemini-live"
}

struct Recording<'a> {
    form: &'a Value,
    file: &'a Upload,
    marker: String,
}
impl Work for Recording<'_> {
    /// `handleSttCore({ … })`
    async fn ask(&self, o: &Order<'_>, account: &Value) -> Result<Reply, Fault> {
        let config = config(o.provider);
        let own = js::trim(account.g("providerSpecificData").g("baseUrl").s());
        let base = if own.is_empty() { config.g("baseUrl").s() } else { own.trim_end_matches('/') };
        let token = token(account);
        if token.is_empty() {
            return Err(fault(401, format!("No credentials for STT provider: {}", o.provider)));
        }
        let auth = match config.g("authHeader").s() {
            "token" => ("authorization", format!("Token {token}")),
            "x-api-key" => ("x-api-key", token.to_owned()),
            "xi-api-key" => ("xi-api-key", token.to_owned()),
            "key" => ("authorization", format!("Key {token}")),
            _ => ("authorization", bearer(token)),
        };
        let ask = Ask { app: &o.job.app, base, token, auth: headers(&[(auth.0, &auth.1)], &NULL), model: o.model, form: self.form, file: self.file, config };
        match js::or(&self.marker.as_str().into(), config.g("format")).s() {
            "deepgram" => ask.deepgram().await,
            "assemblyai" => ask.assembly().await,
            "nvidia-asr" => ask.nvidia().await,
            "huggingface-asr" => ask.hugging_face().await,
            "gemini-stt" => ask.gemini().await,
            "elevenlabs-stt" => ask.eleven_labs().await,
            _ => ask.openai().await,
        }
    }
}

struct Ask<'a> {
    app: &'a App,
    base: &'a str,
    token: &'a str,
    /// Header with the key.
    auth: Headers,
    model: &'a str,
    form: &'a Value,
    file: &'a Upload,
    config: &'static Value,
}
impl From<Failed> for Fault {
    fn from(e: Failed) -> Self {
        fault(502, if e.message.is_empty() { "STT request failed" } else { &e.message })
    }
}
fn just(text: &str) -> Reply {
    Reply::json(200, &obj! { "text": text })
}
fn plain(text: String) -> Reply {
    Reply::full(200, headers(&[("content-type", "text/plain; charset=utf-8"), ("access-control-allow-origin", "*")], &NULL), js::to_utf8(&text).into_owned())
}
impl Ask<'_> {
    /// Text of a field without the space around it.
    fn field(&self, name: &str) -> &str {
        js::trim(self.form.g(name).s())
    }
    /// Sends something; errors of the provider become our answer.
    async fn send(&self, url: &str, more: &[(&str, &str)], body: Bytes) -> Result<Upstream, Fault> {
        let mut head = self.auth.clone();
        head.extend(headers(more, &NULL));
        let mut up = send(self.app, Call::post(url, head, body, &Route::default())).await?;
        if up.ok() {
            return Ok(up);
        }
        let text = up.text().await.unwrap_or_default();
        let e = js::parse(&text).unwrap_or_default();
        let own = [e.g("error").g("message"), e.g("error"), e.g("message")].into_iter().find(|m| m.t());
        Err(match own {
            Some(m) => fault(up.status, m.as_str().map_or_else(|| js::stringify(m), str::to_owned)),
            None if text.is_empty() => fault(up.status, format!("Upstream error ({})", up.status)),
            None => fault(up.status, text),
        })
    }
    async fn send_form(&self, fields: &[(&str, Part<'_>)]) -> Result<Upstream, Fault> {
        let (kind, body) = multipart(fields);
        self.send(self.base, &[("content-type", &kind)], body).await
    }
    fn model_field(&self) -> Part<'_> {
        Part::Text(self.model.to_owned())
    }
    /// `resolveAudioContentType(file)`
    fn mime(&self) -> &str {
        let (mime, name) = (self.file.mime.as_str(), js::lower(&self.file.name));
        if mime.starts_with("audio/") {
            return mime;
        }
        match name.rsplit_once('.').map_or("", |(_, ending)| ending) {
            "mp3" => "audio/mpeg",
            "mp4" | "m4a" => "audio/mp4",
            "wav" => "audio/wav",
            "ogg" => "audio/ogg",
            "flac" => "audio/flac",
            "webm" => "audio/webm",
            "aac" => "audio/aac",
            "opus" => "audio/opus",
            _ => "application/octet-stream",
        }
    }

    async fn deepgram(&self) -> Result<Reply, Fault> {
        let mut url = url::Url::parse(self.base).map_err(|_| fault(502, "Invalid URL"))?;
        let language = self.field("language");
        let language = if language.is_empty() { ("detect_language", "true") } else { ("language", language) };
        let fields = [("model", self.model), ("smart_format", "true"), ("punctuate", "true"), language];
        let old: Vec<(String, String)> = url.query_pairs().into_owned().collect();
        let mut all = old.clone();
        for (name, value) in fields {
            match all.iter().position(|(k, _)| k == name) {
                Some(at) => {
                    all[at].1 = value.to_owned();
                    let mut n = 0;
                    all.retain(|(k, _)| k != name || { n += 1; n == 1 });
                }
                None => all.push((name.to_owned(), value.to_owned())),
            }
        }
        url.query_pairs_mut().clear().extend_pairs(all);
        let mut up = self.send(url.as_str(), &[("content-type", self.mime())], self.file.bytes.clone()).await?;
        let data = up.json().await?;
        let text = data.g("results").g("channels").at(0).g("alternatives").at(0).g("transcript");
        Ok(Reply::json(200, &obj! { "text": js::nullish(text, &"".into()).clone() }))
    }
    async fn assembly(&self) -> Result<Reply, Fault> {
        let raw = ("content-type", "application/octet-stream");
        let stored = self.send("https://api.assemblyai.com/v2/upload", &[raw], self.file.bytes.clone()).await?.json().await?;
        let mut order = js::empty();
        order.set_opt("audio_url", stored.opt("upload_url").cloned());
        order.set("speech_models", vec![Value::from(self.model)]);
        order.set("language_detection", true);
        let begun = self.send(self.base, &[JSON], text(&order)).await?.json().await?;
        let url = format!("{}/{}", self.base, js::opt_to_string(begun.opt("id"))).into();
        let until = Instant::now() + Duration::from_secs(120);
        while Instant::now() < until {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let mut up = get(self.app, Some(&url), self.auth.clone()).await?;
            if !up.ok() {
                continue;
            }
            let state = up.json().await?;
            match state.g("status").s() {
                "completed" => return Ok(Reply::json(200, &obj! { "text": js::or(state.g("text"), &"".into()).clone() })),
                "error" => {
                    let why = state.g("error");
                    return Err(fault(500, if why.t() { js::to_string(why) } else { "AssemblyAI failed".into() }));
                }
                _ => {}
            }
        }
        Err(fault(504, "AssemblyAI timeout after 120s"))
    }
    async fn nvidia(&self) -> Result<Reply, Fault> {
        let data = self.send_form(&[("file", Part::File(self.file)), ("model", self.model_field())]).await?.json().await?;
        Ok(just(js::or(data.g("text"), data.g("transcript")).s()))
    }
    async fn hugging_face(&self) -> Result<Reply, Fault> {
        if self.model.contains("..") || self.model.contains("//") {
            return Err(fault(400, "Invalid model ID"));
        }
        let url = format!("{}/{}", self.base.trim_end_matches('/'), self.model);
        let data = self.send(&url, &[("content-type", self.mime())], self.file.bytes.clone()).await?.json().await?;
        Ok(just(data.g("text").s()))
    }
    async fn gemini(&self) -> Result<Reply, Fault> {
        let (own, language) = (self.field("prompt"), self.field("language"));
        let mut prompt = if own.is_empty() { "Generate a transcript of the speech. Return only the transcribed text, no commentary." } else { own }.to_owned();
        if !language.is_empty() {
            prompt.push_str(&format!(" Language: {language}."));
        }
        let sound = obj! { "inline_data": obj! { "mime_type": self.mime(), "data": js::b64(&self.file.bytes) } };
        let body = obj! { "contents": vec![obj! { "parts": vec![obj! { "text": prompt }, sound] }] };
        let ask = Ask { auth: vec![], ..*self };
        let url = format!("{}/{}:generateContent?key={}", self.base, self.model, self.token);
        let data = ask.send(&url, &[JSON], text(&body)).await?.json().await?;
        let parts = data.g("candidates").at(0).g("content").g("parts").arr().iter();
        Ok(just(&parts.map(|p| p.g("text")).filter(|t| t.t()).map(js::to_string).collect::<String>()))
    }
    async fn eleven_labs(&self) -> Result<Reply, Fault> {
        let as_text = |s: &str| Part::Text(s.to_owned());
        let mut fields = vec![("file", Part::File(self.file)), ("model_id", self.model_field())];
        let (language, detail) = (self.field("language"), self.field("timestamps_granularity"));
        if !language.is_empty() {
            fields.push(("language_code", as_text(language)));
        }
        if matches!(detail, "word" | "character" | "none") {
            fields.push(("timestamps_granularity", as_text(detail)));
        }
        if self.field("tag_audio_events") == "true" {
            fields.push(("tag_audio_events", as_text("true")));
        }
        let speakers = js::str_to_number(self.field("num_speakers"));
        if self.field("diarize") == "true" {
            fields.push(("diarize", as_text("true")));
        } else if speakers.fract() == 0.0 && (1.0..=32.0).contains(&speakers) {
            fields.push(("num_speakers", Part::Text(js::num_to_string(speakers))));
        }
        let format = js::lower(self.field("response_format"));
        let names = self.config.g("responseFormats");
        let extra = match format.as_str() {
            "srt" => names.g("subtitles"),
            "vtt" => names.g("captions"),
            "verbose_json" => names.g("segments"),
            _ => &NULL,
        };
        if extra.t() {
            fields.push(("additional_formats", Part::Text(js::stringify(&vec![obj! { "format": extra.clone() }].into()))));
        }
        let data = self.send_form(&fields).await?.json().await?;
        let words = data.g("text").s();
        let found = data.g("additional_formats").arr().iter().find(|f| extra.t() && f.g("format") == extra);
        let segments = match found.map(|f| f.g("content")).and_then(|c| c.as_str()) {
            Some(content) if extra == "seg_json" => js::parse(content).unwrap_or_default(),
            Some(content) => content.into(),
            None => Value::Null,
        };
        match format.as_str() {
            "srt" | "vtt" if extra.t() => Ok(plain(segments.as_str().unwrap_or(words).to_owned())),
            "text" => Ok(plain(words.to_owned())),
            "verbose_json" => {
                let mut out = obj! { "text": words, "language": data.g("language_code").clone() };
                let some = |k: &str| Some(data.g(k)).filter(|v| !v.is_null()).cloned();
                out.set_opt("language_probability", some("language_probability"));
                out.set_opt("words", some("words").filter(|w| w.is_array()));
                out.set_opt("num_speakers", some("num_speakers"));
                out.set_opt("segments", segments.t().then_some(segments));
                Ok(Reply::json(200, &out))
            }
            _ => Ok(just(words)),
        }
    }
    async fn openai(&self) -> Result<Reply, Fault> {
        let mut fields = vec![("file", Part::File(self.file)), ("model", self.model_field())];
        for k in ["language", "prompt", "response_format", "temperature"] {
            if let Some(v) = self.form.g(k).nes() {
                fields.push((k, Part::Text(v.to_owned())));
            }
        }
        let mut up = self.send_form(&fields).await?;
        let text = up.text().await?;
        let kind = Some(up.header("content-type")).filter(|k| !k.is_empty()).unwrap_or("application/json");
        Ok(Reply::full(200, headers(&[("content-type", kind), ("access-control-allow-origin", "*")], &NULL), js::to_utf8(&text).into_owned()))
    }
}
