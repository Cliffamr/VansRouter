//! A web page as text, from a provider that reads it:
//! `open-sse/handlers/fetch/index.js`.

use super::*;
use std::time::{Duration, Instant};
use vr_core::js::M;

pub fn config(provider: &str) -> &'static Value {
    PROVIDER_MEDIA.g(provider).g("fetchConfig")
}
#[derive(Clone, Copy, PartialEq)]
enum Reader {
    Tinyfish,
    Firecrawl,
    Jina,
    Tavily,
    Exa,
    Ollama,
}
fn reader(provider: &str) -> Option<Reader> {
    Some(match provider {
        "tinyfish" => Reader::Tinyfish,
        "firecrawl" => Reader::Firecrawl,
        "jina-reader" => Reader::Jina,
        "tavily" => Reader::Tavily,
        "exa" => Reader::Exa,
        "ollama" => Reader::Ollama,
        _ => return None,
    })
}
/// What this port does not know yet.
pub fn is_in_node(provider: &str) -> bool {
    reader(provider).is_none() && config(provider).t()
}

/// `truncate(text, max)`
fn cut(text: &Value, most: &Value) -> Value {
    let (s, max) = (text.s(), js::to_number(most));
    if !text.t() {
        "".into()
    } else if text.is_string() && most.t() && max > 0.0 && js::len(s) as f64 > max {
        js::head(s, max as usize).into_owned().into()
    } else {
        text.clone()
    }
}
/// `parseJinaTitle(text)`
fn title_of(text: &str) -> Option<String> {
    let line = [jsre!(r"^\s*Title:\s*(.+)$", "mi"), jsre!(r"^\s*#\s+(.+)$", "m")].into_iter().find_map(|re| Some(re.exec(text)?.get(text, 1).to_owned()));
    line.map(|t| js::trim(&t).to_owned())
}

/// `handleFetchCore({ … })`
pub async fn ask(o: &Order<'_>, body: &Value, account: &Value) -> Result<Reply, Fault> {
    let (provider, page, key) = (o.provider, body.g("url"), account.g("apiKey").s());
    let config = config(provider);
    let format = js::or(body.g("format"), &"markdown".into()).clone();
    let known = config.g("formats").arr();
    if !known.is_empty() && !known.contains(&format) {
        return Err(fault(400, format!("Unsupported format for {provider}. Supported: {}", js::join(known, ", "))));
    }
    let Some(reader) = reader(provider) else { return Err(fault(400, format!("Unsupported provider: {provider}"))) };
    let list = |v: &Value| Value::Array(vec![v.clone()]);
    let own = config.g("baseUrl").s();
    let (url, request) = match reader {
        Reader::Tinyfish => (own, obj! { "urls": list(page), "format": format.clone() }),
        Reader::Firecrawl => ("https://api.firecrawl.dev/v1/scrape", obj! { "url": page.clone(), "formats": list(&format) }),
        Reader::Jina => ("https://r.jina.ai/", obj! { "url": page.clone() }),
        Reader::Tavily => ("https://api.tavily.com/extract", obj! { "urls": list(page), "extract_depth": "basic", "format": format.clone() }),
        Reader::Exa => ("https://api.exa.ai/contents", obj! { "ids": list(page), "text": true }),
        Reader::Ollama => (own, obj! { "url": page.clone() }),
    };
    let mut head = headers(&[JSON], &NULL);
    if reader == Reader::Jina {
        head.push(("x-respond-with".into(), js::to_string(&format)));
    }
    match reader {
        _ if key.is_empty() && reader != Reader::Tinyfish => {}
        Reader::Tinyfish | Reader::Exa => head.push(("x-api-key".into(), key.to_owned())),
        _ => head.push(("authorization".into(), bearer(key))),
    }
    let start = Instant::now();
    let limit = Duration::from_millis(config.g("timeoutMs").num().unwrap_or(15_000.0) as u64);
    let mut up = within(limit, post(&o.job.app, url, latin(head), &request)).await.map_err(|(status, e)| fault(status, e.message))?;
    let waited = start.elapsed().as_millis() as i64;
    let is_json = up.header("content-type").contains("application/json") && reader != Reader::Jina;
    // An answer that is cut off crashes Node's route.
    let text = if is_json { up.text().await.unwrap_or_default() } else { up.text().await.map_err(|e| fault(502, e.message))? };
    let answer = if is_json { js::parse(&text).unwrap_or_default() } else { Value::Null };
    if !up.ok() {
        let start = if text.is_empty() || is_json { Value::Null } else { js::head(&text, 500).as_ref().into() };
        let (name, said) = match reader {
            Reader::Tinyfish => ("TinyFish", answer.g("error").g("message")),
            Reader::Firecrawl => ("Firecrawl", answer.g("error")),
            Reader::Tavily => ("Tavily", answer.g("error")),
            Reader::Exa => ("Exa", answer.g("error")),
            Reader::Jina => ("Jina", &start),
            Reader::Ollama => ("Ollama", js::or(js::or(answer.g("error"), answer.g("message")), &start)),
        };
        let unnamed = format!("{name} error: {}", up.status).into();
        return Err(Fault { status: up.status, message: js::or(said, &unnamed).clone() });
    }
    let first = answer.g("results").at(0);
    let (title, content, links) = match reader {
        Reader::Tinyfish => {
            let failed = answer.g("errors").at(0);
            if failed.t() {
                let status = failed.g("status").num().filter(|n| (200.0..600.0).contains(n)).unwrap_or(502.0);
                let why = js::to_string(js::or(failed.g("error"), &"unknown error".into()));
                return Err(fault(status as u16, format!("TinyFish fetch failed: {why}")));
            }
            if !first.g("text").is_string() {
                return Err(fault(502, "TinyFish returned no extractable content"));
            }
            (first.g("title").clone(), first.g("text"), first.g("links"))
        }
        Reader::Firecrawl => {
            let d = answer.g("data");
            (d.g("metadata").g("title").clone(), js::or(js::or(d.g("markdown"), d.g("html")), d.g("text")), &NULL)
        }
        Reader::Jina => (title_of(&text).into(), &Value::from(text.as_str()), &NULL),
        Reader::Tavily => (Value::Null, first.g("raw_content"), &NULL),
        Reader::Exa => (first.g("title").clone(), first.g("text"), &NULL),
        Reader::Ollama if !answer.g("content").is_string() => return Err(fault(502, "Ollama returned an empty or invalid web fetch response")),
        Reader::Ollama => (answer.g("title").clone(), answer.g("content"), answer.g("links")),
    };
    let or_null = |v: &Value| js::or(v, &NULL).clone();
    let content = cut(content, body.g("max_characters"));
    let size = M(length(&content));
    let about = if reader == Reader::Tinyfish { first } else { &NULL };
    let mut out = obj! {
        "provider": provider, "url": page.clone(), "title": or_null(&title),
        "content": obj! { "format": format, "text": content, "length": size },
        "metadata": obj! { "author": or_null(about.g("author")), "published_at": or_null(about.g("published_date")), "language": or_null(about.g("language")) },
        "usage": obj! { "fetch_cost_usd": config.g("costPerQuery").clone() },
        "metrics": obj! { "response_time_ms": start.elapsed().as_millis() as i64, "upstream_latency_ms": waited },
    };
    if links.is_array() {
        out.set("links", links.clone());
    }
    Ok(Reply::json(200, &out))
}
