//! `/v1/images/generations`: `src/sse/handlers/imageGeneration.js`,
//! `open-sse/handlers/imageGenerationCore.js` and `imageProviders/`.

use super::*;

pub async fn handle(mut job: Job, body: Value) -> Reply {
    let asked = body.g("model");
    if let Err(refusal) = admit(&mut job, Kind::Image, asked) {
        return refusal;
    }
    if !body.g("prompt").t() {
        return missing(Kind::Image, "prompt");
    }
    let asked = asked.s().to_owned();
    over_models(job, Kind::Image, body, &asked).await
}

/// `handleSingleModelImage(…)`
pub async fn one(job: &Job, body: &Value, asked: &str) -> Reply {
    let (provider, model) = match resolve(job, Kind::Image, asked).await {
        Ok(found) => found,
        Err(refusal) => return refusal,
    };
    let order = Order { job, kind: Kind::Image, provider: &provider, model: &model };
    // Programs on the user's own computer, without an account.
    if matches!(provider.as_str(), "sdwebui" | "comfyui") {
        return Picture(body).ask(&order, &NULL).await.unwrap_or_else(Fault::reply);
    }
    order.serve(&Picture(body)).await
}

/// How a provider makes pictures.
#[derive(Clone, Copy, PartialEq)]
enum Form {
    OpenAi,
    Gemini,
    SdWebUi,
    ComfyUi,
    HuggingFace,
    NanoBanana,
    Fal,
    Stability,
    Flux,
    Runway,
    Cloudflare,
}
fn form(provider: &str) -> Option<Form> {
    Some(match provider {
        "openai" | "minimax" | "openrouter" | "recraft" | "meta" | "tokenharbor" | "vercel-ai-gateway" | "xai" | "sensenova" | "sensenova-intl" => Form::OpenAi,
        "gemini" => Form::Gemini,
        "sdwebui" => Form::SdWebUi,
        "comfyui" => Form::ComfyUi,
        "huggingface" => Form::HuggingFace,
        "nanobanana" => Form::NanoBanana,
        "fal-ai" => Form::Fal,
        "stability-ai" => Form::Stability,
        "black-forest-labs" => Form::Flux,
        "runwayml" => Form::Runway,
        "cloudflare-ai" => Form::Cloudflare,
        _ => return None,
    })
}

/// The ChatGPT login, and what this port does not know yet.
pub fn is_in_node(provider: &str) -> bool {
    provider == "codex" || (form(provider).is_none() && PROVIDER_MEDIA.g(provider).g("imageConfig").t())
}

/// Body of the request.
struct Picture<'a>(&'a Value);
impl Work for Picture<'_> {
    /// `handleImageGenerationCore({ … })`
    async fn ask(&self, o: &Order<'_>, account: &Value) -> Result<Reply, Fault> {
        let (app, body) = (&*o.job.app, self.0);
        let Some(form) = form(o.provider) else {
            return Err(fault(400, format!("Provider '{}' does not support image generation", o.provider)));
        };
        let r = request(form, o, body, account).await.map_err(|why| fault(400, why))?;
        let sent = send(app, Call::post(&r.url, r.headers.clone(), r.body.clone(), &Route::default())).await;
        let mut up = sent.map_err(|e| network_error(&e))?;
        if !up.ok() {
            let text = upstream_error(&mut up).await;
            return Err(fault(up.status, format_provider_error(up.status, &text, None)));
        }
        let made = pictures(form, app, &mut up, &r, body.g("prompt")).await.map_err(|e| fault(502, e.message))?;
        if query(&o.job.client, "response_format") == "binary" {
            let first = made.g("data").at(0);
            let bytes = match first.g("b64_json").nes() {
                Some(b64) => js::b64_decode(b64),
                None if first.g("url").t() => download(app, first.g("url")).await.unwrap_or_default(),
                None => vec![],
            };
            if !bytes.is_empty() {
                let format = js::lower(body.g("output_format").nes().unwrap_or("png"));
                let (mime, ending) = match format.as_str() {
                    "jpeg" | "jpg" => ("image/jpeg", "jpg"),
                    "webp" => ("image/webp", "webp"),
                    other => ("image/png", other),
                };
                let name = format!("inline; filename=\"image.{ending}\"");
                let head = [("content-type", mime), ("content-disposition", &name), ("access-control-allow-origin", "*")];
                return Ok(Reply::full(200, headers(&head, &NULL), bytes));
            }
        }
        Ok(Reply::json(200, &made))
    }
}

/// `sizeToAspectRatio(size)`
fn ratio(size: &Value) -> &'static str {
    match size.s() {
        "1024x1792" => "9:16",
        "1792x1024" => "16:9",
        "1024x1536" => "2:3",
        "1536x1024" => "3:2",
        _ => "1:1",
    }
}
/// `size.split("x").map(Number)`
fn split_size(size: &str) -> [f64; 2] {
    let mut parts = size.split('x').map(js::str_to_number);
    [parts.next().unwrap_or(f64::NAN), parts.next().unwrap_or(f64::NAN)]
}
fn is_number(n: f64) -> bool {
    n != 0.0 && !n.is_nan()
}
/// The picture at an address (`urlToBase64`, before it is base64).
async fn download(app: &App, url: &Value) -> Result<Vec<u8>, Failed> {
    if let Some((kind, data)) = url.s().strip_prefix("data:").and_then(|u| u.split_once(',')) {
        let data = js::percent_decode(data);
        return Ok(if kind.to_lowercase().ends_with(";base64") { js::b64_decode(&String::from_utf8_lossy(&data)) } else { data });
    }
    let mut up = get(app, Some(url), vec![]).await?;
    if !up.ok() {
        return Err(Failed::new(format!("Failed to fetch image: {}", up.status)));
    }
    up.bytes().await
}
/// A picture in a request as base64: `data:` address, web address or base64.
async fn source(app: &App, value: &str) -> Result<Option<String>, String> {
    let value = js::trim(value);
    if value.is_empty() {
        return Ok(None);
    }
    if jsre!(r"^https?:\/\/", "i").test(value) {
        return Ok(Some(js::b64(download(app, &value.into()).await.map_err(|e| e.message)?)));
    }
    Ok(Some(jsre!(r"^data:image\/[^;]+;base64,(.+)$", "i").exec(value).map_or(value, |m| m.get(value, 1)).to_owned()))
}

// ── asking ──────────────────────────────────────────────────────────────────

struct Request {
    url: String,
    headers: Headers,
    body: Bytes,
}

/// `buildUrl`, `buildBody` and `buildHeaders` of a provider.
async fn request(form: Form, o: &Order<'_>, body: &Value, account: &Value) -> Result<Request, String> {
    let (app, model, prompt) = (&*o.job.app, o.model, body.g("prompt"));
    let (config, token) = (PROVIDER_MEDIA.g(o.provider).g("imageConfig"), token(account));
    let base = config.g("baseUrl").s();
    let auth = bearer(token);
    let mut head = headers(&[JSON], &NULL);
    if !token.is_empty() {
        head.push(("authorization".into(), auth.clone()));
    }
    let count = || js::or(body.g("n"), &1.into()).clone();
    let image = body.g("image");
    let (url, json) = match form {
        Form::OpenAi => {
            head = headers(&[JSON], config);
            if !token.is_empty() {
                http::set(&mut head, "authorization", auth);
            }
            (base.to_owned(), openai_body(model, body, config.g("bodyFields")))
        }
        Form::Gemini => {
            head = headers(&[JSON], &NULL);
            let id = model.strip_prefix("models/").unwrap_or(model);
            let mut parts = vec![obj! { "text": prompt.clone() }];
            if let Some(picture) = inline_data(js::or(image, body.g("images").at(0))) {
                parts.insert(0, picture);
            }
            let modes = Value::from(vec!["TEXT", "IMAGE"]);
            let json = obj! { "contents": Value::Array(vec![obj! { "parts": parts }]), "generationConfig": obj! { "responseModalities": modes } };
            (format!("{base}/{id}:generateContent?key={}", js::encode_uri_component(token)), json)
        }
        Form::SdWebUi => {
            let size = body.opt("size").cloned().unwrap_or("1024x1024".into());
            let Some(size) = size.as_str() else { return Err("size.split is not a function".into()) };
            let [width, height] = split_size(size).map(|n| js::n(if is_number(n) { n } else { 512.0 }));
            let count = body.opt("n").cloned().unwrap_or(1.into());
            (base.to_owned(), obj! { "prompt": prompt.clone(), "width": width, "height": height, "steps": 20, "batch_size": count })
        }
        Form::ComfyUi => (base.to_owned(), obj! { "prompt": prompt.clone() }),
        Form::HuggingFace => {
            let own = js::trim(account.g("providerSpecificData").g("baseUrl").s()).trim_end_matches('/');
            let entry = config.g("modelMap").g(model);
            let url = if !js::trim(account.g("providerSpecificData").g("baseUrl").s()).is_empty() {
                if model.contains("..") || model.contains("//") || model.contains(['?', '#']) {
                    return Err(format!("HuggingFace: invalid model ID \"{model}\""));
                }
                format!("{own}/{model}")
            } else if entry.t() {
                format!("{base}/{}", entry.as_str().unwrap_or(entry.g("path").s()))
            } else {
                return Err(format!(
                    "HuggingFace: no HuggingFace router mapping for model \"{model}\". Add it to imageConfig.modelMap in open-sse/providers/registry/huggingface.js, or set a custom base URL on the connection."
                ));
            };
            if entry.g("task") != "image-to-image" {
                (url, obj! { "inputs": prompt.clone() })
            } else if let Some(picture) = source(app, js::or(image, body.g("images").at(0)).s()).await? {
                (url, obj! { "inputs": picture, "parameters": obj! { "prompt": prompt.clone() } })
            } else {
                return Err(format!("HuggingFace: model \"{model}\" requires a source image. Send it as \"image\" (or \"images\") in the request body."));
            }
        }
        Form::NanoBanana => {
            let sources = body.g("images").arr();
            let edit = image.t() || !sources.is_empty();
            let mut json = obj! {
                "prompt": prompt.clone(), "type": if edit { "IMAGETOIAMGE" } else { "TEXTTOIAMGE" }, "numImages": count(),
                "image_size": ratio(body.g("size")), "callBackUrl": "https://localhost/callback"
            };
            if edit {
                json.set("imageUrls", sources.iter().chain([image]).filter(|v| v.t()).cloned().collect::<Vec<_>>());
            }
            (base.to_owned(), json)
        }
        Form::Fal => {
            head = headers(&[JSON, ("authorization", &format!("Key {token}"))], &NULL);
            let mut json = obj! { "prompt": prompt.clone(), "num_images": count() };
            json.set_opt("image_size", body.g("size").t().then(|| ratio(body.g("size")).into()));
            json.set_opt("image_url", image.t().then(|| image.clone()));
            (format!("{base}/{model}"), json)
        }
        Form::Stability => {
            head.push(("accept".into(), "application/json".into()));
            let format = js::lower(body.g("output_format").nes().unwrap_or("png"));
            let mut json = obj! { "prompt": prompt.clone(), "output_format": format };
            json.set_opt("aspect_ratio", body.g("size").t().then(|| ratio(body.g("size")).into()));
            json.set_opt("style_preset", body.g("style").t().then(|| body.g("style").clone()));
            json.set_opt("model", model.contains("sd3").then(|| model.into()));
            let kind = ["ultra", "sd3"].into_iter().find(|k| model.contains(k)).unwrap_or("core");
            (format!("{base}/{kind}"), json)
        }
        Form::Flux => {
            head = headers(&[JSON, ("x-key", token)], &NULL);
            let mut json = obj! { "prompt": prompt.clone() };
            if body.g("size").t() {
                let Some(size) = body.g("size").as_str() else { return Err("body.size.split is not a function".into()) };
                for (name, n) in ["width", "height"].into_iter().zip(split_size(size)) {
                    json.set_opt(name, is_number(n).then(|| js::n(n)));
                }
            }
            json.set_opt("image_prompt", image.t().then(|| image.clone()));
            (format!("{base}/{model}"), json)
        }
        Form::Runway => {
            head.push(("x-runway-version".into(), "2024-11-06".into()));
            let still = model.contains("image");
            let mut json = obj! { "promptText": prompt.clone(), "model": model, "ratio": ratio(body.g("size")) };
            if !still {
                json.set("duration", 5);
            }
            if image.t() && still {
                json.set("referenceImages", vec![obj! { "uri": image.clone() }]);
            } else if image.t() {
                json.set("promptImage", image.clone());
            }
            (format!("{base}/{}", if still { "text_to_image" } else { "image_to_video" }), json)
        }
        Form::Cloudflare => {
            let Some(id) = account.g("providerSpecificData").g("accountId").nes() else {
                return Err("cloudflare-ai requires accountId in providerSpecificData".into());
            };
            let (kind, body) = cloudflare_body(app, model, body).await?;
            http::set(&mut head, "content-type", kind);
            return Ok(Request { url: format!("{base}/{id}/ai/run/{model}"), headers: head, body });
        }
    };
    Ok(Request { url, headers: head, body: text(&json) })
}

/// With `only`, a list of the fields this provider knows.
fn openai_body(model: &str, body: &Value, only: &Value) -> Value {
    let or_else = |k: &str, d: Value| body.opt(k).cloned().unwrap_or(d);
    let mut all = obj! { "model": model, "prompt": body.g("prompt").clone(), "n": or_else("n", 1.into()), "size": or_else("size", "1024x1024".into()) };
    all.set_opt("output_format", body.opt("output_format").cloned());
    for k in ["quality", "style", "response_format"] {
        all.set_opt(k, body.g(k).t().then(|| body.g(k).clone()));
    }
    let Value::Array(only) = only else { return all };
    let mut out = js::empty();
    for k in only.iter().map(|k| k.s()) {
        let extra = if matches!(k, "watermark" | "prompt_extend") { body.opt(k) } else { None };
        out.set_opt(k, extra.or(all.opt(k)).cloned());
    }
    out
}
fn inline_data(image: &Value) -> Option<Value> {
    let image = image.s();
    let of = |mime: &str, data: &str| Some(obj! { "inlineData": obj! { "mimeType": mime, "data": data } });
    if let Some(m) = jsre!(r"^data:(image\/[^;]+);base64,(.+)$").exec(image) {
        return of(m.get(image, 1), m.get(image, 2));
    }
    let base64 = jsre!(r"^[A-Za-z0-9+/]").test(image) && js::len(image) > 100 && !image.starts_with("http");
    if base64 { of("image/png", image) } else { None }
}

/// Content type and body for Cloudflare. Pictures go along twice, as base64
/// and as a list of numbers.
async fn cloudflare_body(app: &App, model: &str, body: &Value) -> Result<(String, Bytes), String> {
    let mut fields = obj! { "prompt": body.g("prompt").clone() };
    let size = js::to_string(js::or(body.g("size"), &"".into()));
    if let Some(m) = jsre!(r"^(\d+)x(\d+)$").exec(&size) {
        fields.set("width", js::n(js::str_to_number(m.get(&size, 1))));
        fields.set("height", js::n(js::str_to_number(m.get(&size, 2))));
    }
    for k in ["width", "height"] {
        let n = js::opt_to_number(body.opt(k));
        if n.is_finite() {
            fields.set(k, js::n(n));
        }
    }
    for k in ["negative_prompt", "guidance", "seed", "num_steps", "steps", "strength"] {
        let v = body.g(k);
        if !v.is_null() && v != "" {
            fields.set(k, v.clone());
        }
    }
    let name = model.strip_prefix("@cf/black-forest-labs/");
    if matches!(name, Some("flux-2-dev" | "flux-2-klein-4b" | "flux-2-klein-9b")) {
        let fields: Vec<_> = fields.as_object().into_iter().flatten().map(|(k, v)| (k.as_str(), Part::Text(js::to_string(v)))).collect();
        return Ok(multipart(&fields));
    }
    let mut json = js::stringify(&fields);
    json.pop();
    let mask = ["mask_image", "maskImage", "mask"].iter().map(|k| body.g(k)).find(|v| v.t()).unwrap_or(&NULL);
    for (value, lists, b64) in [(body.g("image"), &["image"][..], "image_b64"), (mask, &["mask", "mask_image"], "mask_b64")] {
        let (list, text) = match value {
            Value::Array(bytes) => (js::stringify(value), js::b64(bytes.iter().map(|n| js::to_number(n) as i64 as u8).collect::<Vec<u8>>())),
            Value::String(s) => match source(app, s).await? {
                Some(b64) => {
                    let bytes: Vec<String> = js::b64_decode(&b64).iter().map(u8::to_string).collect();
                    (format!("[{}]", bytes.join(",")), b64)
                }
                None => continue,
            },
            _ => continue,
        };
        json.push_str(&format!(",\"{b64}\":{}", js::quote(&text)));
        lists.iter().for_each(|k| json.push_str(&format!(",\"{k}\":{list}")));
    }
    json.push('}');
    Ok(("application/json".into(), js::to_utf8(&json).into_owned().into()))
}

// ── the answer ──────────────────────────────────────────────────────────────

fn album(pictures: Vec<Value>) -> Value {
    obj! { "created": js::now_s(), "data": pictures }
}
/// `s.error || "… failed"`
fn why(reason: &Value, other: &str) -> Option<Result<(), String>> {
    Some(Err(if reason.t() { js::to_string(reason) } else { other.into() }))
}
/// `parseResponse` and `normalize`: `{ created, data: [{ url | b64_json }] }`.
/// Several providers only take the order first, and are asked until it is done.
async fn pictures(form: Form, app: &App, up: &mut Upstream, r: &Request, prompt: &Value) -> Result<Value, Failed> {
    if form == Form::HuggingFace || (form == Form::Cloudflare && up.header("content-type").to_lowercase().starts_with("image/")) {
        return Ok(album(vec![obj! { "b64_json": js::b64(up.bytes().await?) }]));
    }
    let answer = up.json().await?;
    let link = |v: &Value| obj! { "url": v.clone() };
    Ok(match form {
        Form::OpenAi | Form::ComfyUi | Form::HuggingFace => answer,
        Form::Gemini => {
            let data = answer.g("candidates").at(0).g("content").g("parts").arr().iter().map(|p| p.g("inlineData").g("data"));
            let found: Vec<Value> = data.filter(|d| d.t()).map(|d| obj! { "b64_json": d.clone() }).collect();
            album(if found.is_empty() { vec![obj! { "b64_json": "", "revised_prompt": prompt.clone() }] } else { found })
        }
        Form::SdWebUi => album(answer.g("images").arr().iter().map(|p| obj! { "b64_json": p.clone() }).collect()),
        Form::Stability => album(Some(answer.g("image")).filter(|p| p.t()).map(|p| obj! { "b64_json": p.clone() }).into_iter().collect()),
        Form::Cloudflare => cloudflare_pictures(answer),
        Form::Fal => {
            let end = |s: &Value| match s.g("status").s() {
                "COMPLETED" => Some(Ok(())),
                "FAILED" => why(s.g("error"), "Fal generation failed"),
                _ => None,
            };
            poll(app, "Fal", answer.opt("status_url"), &r.headers, end).await?;
            let made = get(app, answer.opt("response_url"), r.headers.clone()).await?.json().await?;
            let all = match made.g("images") {
                Value::Array(all) => all.clone(),
                _ => Some(made.g("image")).filter(|p| p.t()).cloned().into_iter().collect(),
            };
            album(all.iter().map(|p| link(js::or(p.g("url"), p))).collect())
        }
        Form::Flux => {
            if !answer.g("polling_url").t() {
                return Err(Failed::new("BFL: no polling_url returned"));
            }
            let head = headers(&[("x-key", http::get(&r.headers, "x-key").unwrap_or("")), ("accept", "application/json")], &NULL);
            let end = |s: &Value| match s.g("status").s() {
                "Ready" => Some(Ok(())),
                "Error" | "Failed" => why(s.g("error"), "BFL generation failed"),
                _ => None,
            };
            let made = poll(app, "BFL", answer.opt("polling_url"), &head, end).await?;
            album(Some(made.g("result").g("sample")).filter(|p| p.t()).map(link).into_iter().collect())
        }
        Form::Runway => {
            if !answer.g("id").t() {
                return Err(Failed::new("Runway: no task id returned"));
            }
            let base = PROVIDER_MEDIA.g("runwayml").g("imageConfig").g("baseUrl").s();
            let url = format!("{base}/tasks/{}", js::to_string(answer.g("id"))).into();
            let end = |s: &Value| match s.g("status").s() {
                "SUCCEEDED" => Some(Ok(())),
                "FAILED" | "CANCELLED" => why(s.g("failure"), "Runway task failed"),
                _ => None,
            };
            album(poll(app, "Runway", Some(&url), &r.headers, end).await?.g("output").arr().iter().map(link).collect())
        }
        Form::NanoBanana => {
            if answer.g("code").num() != Some(200.0) {
                let said = answer.g("msg");
                return Err(Failed::new(if said.t() { js::to_string(said) } else { "NanoBanana submit failed".into() }));
            }
            let id = answer.g("data").g("taskId");
            if !id.t() {
                return Err(Failed::new("NanoBanana: no taskId returned"));
            }
            let base = PROVIDER_MEDIA.g("nanobanana").g("imageConfig").g("pollUrl").s();
            let url = format!("{base}?taskId={}", js::encode_uri_component(&js::to_string(id))).into();
            let end = |s: &Value| match s.g("data").g("successFlag").num() {
                Some(1.0) => Some(Ok(())),
                Some(2.0 | 3.0) => why(s.g("data").g("errorMessage"), "NanoBanana generation failed"),
                _ => None,
            };
            let made = poll(app, "NanoBanana", Some(&url), &r.headers, end).await?;
            let links = made.g("data").g("response");
            let found = Some(js::or(links.g("resultImageUrl"), links.g("originImageUrl"))).filter(|p| p.t());
            album(found.map(|p| obj! { "url": p.clone(), "revised_prompt": prompt.clone() }).into_iter().collect())
        }
    })
}
/// `normalizeCloudflareResponse(responseBody)`
fn cloudflare_pictures(answer: Value) -> Value {
    if answer.g("created").t() && answer.g("data").is_array() {
        return answer;
    }
    let result = js::nullish(answer.g("result"), &answer);
    let queued = result.g("responses").arr().iter().find(|r| r.g("success") != &Value::Bool(false)).map(|r| r.g("result"));
    if let Some(queued) = queued.filter(|q| q.t()) {
        return cloudflare_pictures(queued.clone());
    }
    let first = result.g("data").at(0);
    let known = [result.g("image"), first.g("b64_json"), first.g("url")].into_iter().find(|v| v.t());
    let item = result.nes().or(known.and_then(|v| v.nes())).map(|text| {
        if let Some(m) = jsre!(r"^data:image\/[^;]+;base64,", "i").exec(text) {
            obj! { "b64_json": &text[m.get(text, 0).len()..] }
        } else if jsre!(r"^https?:\/\/", "i").test(text) {
            obj! { "url": text }
        } else {
            obj! { "b64_json": text }
        }
    });
    album(item.into_iter().collect())
}
