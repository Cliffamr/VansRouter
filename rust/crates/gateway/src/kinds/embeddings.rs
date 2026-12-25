//! `/v1/embeddings` and `/v1/systemone`, which differ only in what they send:
//! `src/sse/handlers/{embeddings,systemone}.js`, `open-sse/handlers/
//! {embeddingsCore,systemoneCore}.js` and `embeddingProviders/`.

use super::*;

pub async fn handle(mut job: Job, kind: Kind, body: Value) -> Reply {
    let asked = body.g("model");
    log::request(&format!("POST {} | {}", job.client.path, js::opt_to_string(body.opt("model"))));
    log::debug("AUTH", || match auth::api_key(&job.client.headers) {
        "" => "No API key provided (local mode)".into(),
        key => format!("API Key: {}", log::mask_key(key)),
    });
    if let Err(refusal) = admit(&mut job, kind, asked) {
        return refusal;
    }
    let absent = match kind {
        Kind::Embeddings => (!body.g("input").t()).then_some("input"),
        _ if body.g("state").is_null() => Some("state"),
        _ => (!js::is_obj(body.g("questions"))).then_some("questions"),
    };
    if let Some(field) = absent {
        return missing(kind, field);
    }
    let asked = asked.s();
    let (provider, model) = match resolve(&job, kind, asked).await {
        Ok(found) => found,
        Err(refusal) => return refusal,
    };
    if asked == format!("{provider}/{model}") {
        log::info("ROUTING", format!("Provider: {provider}, Model: {model}"));
    } else {
        log::info("ROUTING", format!("{asked} → {provider}/{model}"));
    }
    Order { job: &job, kind, provider: &provider, model: &model }.serve(&Question(&body)).await
}
/// Body of the request.
struct Question<'a>(&'a Value);
impl Work for Question<'_> {
    async fn ask(&self, o: &Order<'_>, account: &Value) -> Result<Reply, Fault> {
        match o.kind {
            Kind::Embeddings => embed(o, self.0, account).await,
            _ => decide(o, self.0, account).await,
        }
    }
}

// ── embeddings ──────────────────────────────────────────────────────────────

/// How a provider takes embeddings requests.
enum Form {
    /// Address and headers from the provider table.
    OpenAi,
    /// A server of the user's own.
    Custom,
    Ollama,
    Gemini,
}
fn form(provider: &str) -> Option<Form> {
    Some(match provider {
        "openai" | "openrouter" | "mistral" | "voyage-ai" | "fireworks" | "together" | "nebius" | "nvidia" | "jina-ai" | "vercel-ai-gateway" => Form::OpenAi,
        "gemini" | "google_ai_studio" => Form::Gemini,
        "ollama-local" => Form::Ollama,
        p if p.starts_with("openai-compatible-") || p.starts_with("custom-embedding-") => Form::Custom,
        _ => return None,
    })
}
/// `Number(dimensions)` when it is a usable count.
fn dimensions(v: &Value) -> Option<f64> {
    Some(js::to_number(v)).filter(|n| !v.is_null() && n.is_finite() && *n > 0.0)
}
fn gemini_request(model: &str, input: &Value, size: Option<f64>) -> Value {
    let one = |text: &Value| {
        let mut r = obj! { "model": model, "content": obj! { "parts": Value::Array(vec![obj! { "text": js::to_string(text) }]) } };
        r.set_opt("outputDimensionality", size.map(js::n));
        r
    };
    match input {
        Value::Array(all) => obj! { "requests": all.iter().map(one).collect::<Vec<_>>() },
        text => one(text),
    }
}
fn gemini_answer(answer: Value, model: &str) -> Value {
    if answer.g("object") == "list" && answer.g("data").is_array() {
        return answer;
    }
    let item = |(i, values): (usize, &Value)| obj! { "object": "embedding", "index": i, "embedding": js::or(values, &Value::Array(vec![])).clone() };
    let one = answer.g("embedding").g("values");
    let data: Vec<Value> = match answer.g("embeddings") {
        Value::Array(all) => all.iter().map(|e| e.g("values")).enumerate().map(item).collect(),
        _ if one.t() => vec![item((0, one))],
        _ => vec![],
    };
    obj! { "object": "list", "data": data, "model": model, "usage": obj! { "prompt_tokens": 0, "total_tokens": 0 } }
}
/// `exactEmbeddingUsage(raw)`: only what the provider counted itself.
fn exact_usage(raw: &Value) -> Option<Value> {
    let count = |a: &str, b: &str| js::nullish(raw.g(a), raw.g(b)).num().filter(|n| n.fract() == 0.0 && *n <= 9_007_199_254_740_991.0);
    let input = count("prompt_tokens", "input_tokens").filter(|n| *n > 0.0)?;
    let output = js::nullish(raw.g("completion_tokens"), raw.g("output_tokens"));
    let exact = js::is_obj(raw) && raw.g("estimated") != &Value::Bool(true) && (output.is_null() || output.num() == Some(0.0)) && raw.g("total_tokens").num() == Some(input);
    exact.then(|| obj! { "prompt_tokens": js::n(input), "completion_tokens": 0, "total_tokens": js::n(input) })
}

/// `handleEmbeddingsCore({ … })`
async fn embed(o: &Order<'_>, body: &Value, account: &Value) -> Result<Reply, Fault> {
    let (provider, input) = (o.provider, body.g("input"));
    if !input.is_string() && !input.is_array() {
        return Err(fault(400, "input must be a string or array of strings"));
    }
    let Some(form) = form(provider) else {
        return Err(fault(400, format!("Provider '{provider}' does not support embeddings.")));
    };
    let config = PROVIDER_MEDIA.g(provider).g("embeddingConfig");
    let own = account.g("providerSpecificData").g("baseUrl");
    let auth = bearer(token(account));
    let gemini_model = if o.model.starts_with("models/") { o.model.to_owned() } else { format!("models/{}", o.model) };
    let (url, head) = match form {
        Form::OpenAi => (config.g("baseUrl").nes().unwrap_or("https://api.jina.ai/v1/embeddings").to_owned(), headers(&[JSON, ("authorization", &auth)], config)),
        Form::Custom => {
            let base = own.nes().unwrap_or("https://api.openai.com/v1");
            let base = base.strip_suffix('/').unwrap_or(base);
            (format!("{}/embeddings", base.strip_suffix("/embeddings").unwrap_or(base)), headers(&[JSON, ("authorization", &auth)], &NULL))
        }
        Form::Ollama => {
            let host = crate::executor::ollama_host(account).trim_end_matches('/');
            let host = host.strip_suffix("/v1/embeddings").unwrap_or(host);
            let mut head = headers(&[JSON], &NULL);
            if let Some(key) = account.g("apiKey").nes() {
                head.push(("authorization".into(), bearer(key)));
            }
            (format!("{}/v1/embeddings", host.strip_suffix("/v1").unwrap_or(host)), head)
        }
        Form::Gemini => {
            let how = if input.is_array() { "batchEmbedContents" } else { "embedContent" };
            let key = js::encode_uri_component(token(account));
            (format!("https://generativelanguage.googleapis.com/v1beta/{gemini_model}:{how}?key={key}"), headers(&[JSON], &NULL))
        }
    };
    let size = dimensions(body.g("dimensions"));
    let request = if matches!(form, Form::Gemini) {
        gemini_request(&gemini_model, input, size)
    } else {
        let format = js::or(body.g("encoding_format"), &"float".into()).clone();
        let mut r = obj! { "model": o.model, "input": input.clone(), "encoding_format": format };
        r.set_opt("dimensions", size.map(js::n));
        r
    };
    let upper = provider.to_uppercase();
    log::debug("EMBEDDINGS", || {
        let kind = if input.is_array() { format!("array[{}]", input.arr().len()) } else { "string".into() };
        format!("{upper} | {} | input_type={kind}", o.model)
    });
    let mut answer = finish(o, post(&o.job.app, &url, head, &request).await).await?;
    if matches!(form, Form::Gemini) {
        answer = gemini_answer(answer, o.model);
    }
    let usage = answer.g("usage");
    log::debug("EMBEDDINGS", || format!("Success | usage={}", js::stringify(js::or(usage, &js::empty()))));
    if let Some(tokens) = exact_usage(usage) {
        o.save_usage(account, tokens);
    }
    Ok(Reply::json(200, &answer))
}
/// The provider's answer as JSON, or what went wrong.
async fn finish(o: &Order<'_>, answer: Result<Upstream, Failed>) -> Result<Value, Fault> {
    let (tag, provider) = (o.kind.tag(), o.provider);
    let mut up = answer.map_err(|e| {
        let f = network_error(&e);
        log::debug(tag, || format!("Fetch error: {}", f.message));
        f
    })?;
    if !up.ok() {
        if o.kind == Kind::Embeddings && matches!(up.status, 401 | 403) && !tables::provider(provider).g("noAuth").t() {
            log::warn("TOKEN", format!("{} | refresh failed", provider.to_uppercase()));
        }
        let text = format_provider_error(up.status, &upstream_error(&mut up).await, None);
        log::debug(tag, || format!("Provider error: {text}"));
        return Err(fault(up.status, text));
    }
    let text = up.text().await.unwrap_or_default();
    js::parse(&text).map_err(|_| fault(502, format!("Invalid JSON response from {provider}")))
}

// ── system one ──────────────────────────────────────────────────────────────

/// `buildSystemoneUrl(override, cfg)`: an address of the user's own may leave
/// out the path, or only its last part.
fn systemone_url(own: &str, config: &Value) -> String {
    let (base, path) = (js::trim(own), config.g("path").s());
    if base.is_empty() {
        return config.g("baseUrl").s().to_owned();
    }
    if path.is_empty() {
        return base.to_owned();
    }
    let (host, path) = (base.trim_end_matches('/'), path.trim_end_matches('/'));
    let prefix = path.rsplit_once('/').map_or("", |(p, _)| p);
    if host.ends_with(path) {
        host.to_owned()
    } else if !prefix.is_empty() && host.ends_with(prefix) {
        format!("{host}{}", &path[prefix.len()..])
    } else {
        format!("{host}{path}")
    }
}

/// `handleSystemoneCore({ … })`
async fn decide(o: &Order<'_>, body: &Value, account: &Value) -> Result<Reply, Fault> {
    let (provider, model) = (o.provider, o.model);
    let config = PROVIDER_MEDIA.g(provider).g("systemoneConfig");
    let data = account.g("providerSpecificData");
    let mut url = systemone_url(data.g("baseUrl").s(), config);
    if url.is_empty() || !config.t() {
        return Err(fault(400, format!("Provider '{provider}' does not support System One.")));
    }
    if url.contains("{accountId}") {
        let Some(id) = data.g("accountId").nes() else {
            return Err(fault(400, format!("Provider '{provider}' requires accountId in providerSpecificData.")));
        };
        url = url.replacen("{accountId}", id, 1);
    }
    url = url.replace("{model}", model);
    let token = token(account);
    let mut head = headers(&[JSON], &NULL);
    if !token.is_empty() {
        head.push(("authorization".into(), bearer(token)));
    }
    for (k, v) in headers(&[], config) {
        http::set(&mut head, &k, v);
    }
    if !token.is_empty() && config.g("authHeader") == "x-api-key" {
        http::remove(&mut head, "authorization");
        http::set(&mut head, "x-api-key", token);
    }
    let mut request = body.clone();
    request.set("model", tables::model_upstream_id(provider, model, &NULL));
    log::debug("SYSTEMONE", || format!("{} | {model}", provider.to_uppercase()));
    let answer = post(&o.job.app, &url, head, &request);
    let answer = tokio::time::timeout(crate::executor::connect_timeout(""), answer).await;
    let answer = answer.unwrap_or_else(|_| Err(Failed::new("The operation was aborted due to timeout")));
    let answer = finish(o, answer).await?;
    let usage = answer.g("usage");
    if usage.t() {
        let count = |a: &str, b: &str| js::nullish(js::nullish(usage.g(a), usage.g(b)), &Value::from(0)).clone();
        let (input, output) = (count("prompt_tokens", "input_tokens"), count("completion_tokens", "output_tokens"));
        let total = js::n(js::to_number(&input) + js::to_number(&output));
        o.save_usage(account, obj! { "prompt_tokens": input, "completion_tokens": output, "total_tokens": total });
    }
    Ok(Reply::json(200, &answer))
}
