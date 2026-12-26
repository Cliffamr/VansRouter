//! Web search by chat models that can do it:
//! `open-sse/handlers/search/chatSearch.js`.

use super::*;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(15);

pub fn config(provider: &str) -> &'static Value {
    PROVIDER_MEDIA.g(provider).g("searchViaChat")
}
#[derive(Clone, Copy, PartialEq)]
enum Model {
    Gemini,
    OpenAi,
    Xai,
    Kimi,
    MiniMax,
    Perplexity,
    PerplexityAgent,
}
fn model(provider: &str) -> Option<Model> {
    Some(match provider {
        "gemini" => Model::Gemini,
        "openai" => Model::OpenAi,
        "xai" => Model::Xai,
        "kimi" => Model::Kimi,
        "minimax" => Model::MiniMax,
        "perplexity" => Model::Perplexity,
        "perplexity-agent" => Model::PerplexityAgent,
        _ => return None,
    })
}
/// Node cannot search with Vercel's gateway either.
pub fn is_known(provider: &str) -> bool {
    model(provider).is_some() || provider == "vercel-ai-gateway"
}

fn question(by: Model, query: &str, name: &str) -> Value {
    let tool = |t: Value| Value::Array(vec![t]);
    let web = || tool(obj! { "type": "web_search" });
    let messages = || Value::Array(vec![obj! { "role": "user", "content": query }]);
    match by {
        Model::Gemini => {
            let parts = Value::Array(vec![obj! { "text": query }]);
            obj! { "contents": Value::Array(vec![obj! { "role": "user", "parts": parts }]), "tools": tool(obj! { "google_search": obj! {} }) }
        }
        Model::OpenAi if jsre!("search", "i").test(name) => obj! { "model": name, "messages": messages() },
        Model::OpenAi | Model::MiniMax => obj! { "model": name, "messages": messages(), "tools": web() },
        Model::Xai => obj! { "model": name, "input": messages(), "tools": web() },
        Model::Kimi => {
            let search = obj! { "type": "builtin_function", "function": obj! { "name": "$web_search" } };
            obj! { "model": name, "messages": messages(), "tools": tool(search) }
        }
        Model::Perplexity => obj! { "model": name, "messages": messages() },
        Model::PerplexityAgent => obj! { "model": name, "input": query, "tools": web() },
    }
}

/// `normalizeCitation(c)`
fn citation(c: &Value) -> Option<Value> {
    if c.nes().is_some() { Some(obj! { "url": c.clone() }) } else { (c.is_object() && c.g("url").t()).then(|| c.clone()) }
}
/// A found page as models describe it, under several names.
fn page(v: &Value, snippets: &[&str]) -> Option<Value> {
    let some = |keys: &[&str]| keys.iter().map(|k| v.g(k)).find(|x| x.t()).cloned();
    let blank = || "".into();
    Some(obj! { "url": some(&["url", "link"])?, "title": some(&["title"]).unwrap_or_else(blank), "snippet": some(snippets).unwrap_or_else(blank) })
}
/// Pages in the arguments of tool calls.
fn from_calls(message: &Value, lists: &[&str], snippets: &[&str]) -> Vec<Value> {
    let mut all = vec![];
    for call in message.g("tool_calls").arr() {
        let given = call.g("function").g("arguments");
        let parsed = given.as_str().and_then(js::parse_ok);
        let from = parsed.as_ref().unwrap_or(given);
        let list = lists.iter().map(|k| from.g(k)).find(|v| v.t()).unwrap_or(&NULL);
        all.extend(list.arr().iter().filter_map(|v| page(v, snippets)));
    }
    all
}
/// `extractAnswer(data)`: the answer's text, the pages, the tokens used.
fn read(by: Model, data: &Value) -> (Value, Vec<Value>, Value) {
    let message = data.g("choices").at(0).g("message");
    let cited = || data.g("citations").arr().iter().filter_map(citation).collect::<Vec<_>>();
    let mut tokens = data.g("usage").g("total_tokens");
    let mut text = message.g("content").clone();
    let pages = match by {
        Model::Gemini => {
            let candidate = data.g("candidates").at(0);
            text = candidate.g("content").g("parts").arr().iter().map(|p| p.g("text").s()).collect::<String>().into();
            tokens = data.g("usageMetadata").g("totalTokenCount");
            let web = candidate.g("groundingMetadata").g("groundingChunks").arr().iter().map(|c| c.g("web"));
            web.filter_map(|w| Some(js::or(w.g("uri"), w.g("url"))).filter(|u| u.t()).map(|u| obj! { "url": u.clone(), "title": js::or(w.g("title"), &"".into()).clone() })).collect()
        }
        Model::OpenAi => {
            let noted = message.g("annotations").arr().iter().map(|a| a.g("url_citation")).filter(|u| u.t());
            let noted: Vec<Value> = noted.map(|u| obj! { "url": js::M(u.opt("url").cloned()), "title": js::or(u.g("title"), &"".into()).clone() }).collect();
            if noted.is_empty() { cited() } else { noted }
        }
        Model::Perplexity => cited(),
        Model::Kimi => from_calls(message, &["search_results", "results", "references"], &["snippet", "summary"]),
        Model::MiniMax => {
            let direct: Vec<Value> = data.g("web_search_results").arr().iter().filter_map(|v| page(v, &["snippet", "summary"])).collect();
            if direct.is_empty() { from_calls(message, &["results", "search_results"], &["snippet"]) } else { direct }
        }
        Model::Xai | Model::PerplexityAgent => {
            let (mut said, mut all) = (String::new(), vec![]);
            for item in data.g("output").arr() {
                for part in item.g("content").arr() {
                    said.push_str(part.g("text").s());
                    let noted = part.g("annotations").arr().iter();
                    all.extend(noted.filter_map(|a| citation(if a.g("url").t() { a } else { a.g("url_citation") })));
                }
                if by == Model::PerplexityAgent {
                    all.extend(item.g("results").arr().iter().filter_map(|v| page(v, &["snippet"])));
                }
            }
            text = said.into();
            if all.is_empty() { cited() } else { all }
        }
    };
    (text, pages, tokens.clone())
}

/// `handleChatSearch({ … })`
pub async fn ask(o: &Order<'_>, query: &str, most: &Value, account: &Value) -> Result<Reply, Fault> {
    let (start, provider, config) = (Instant::now(), o.provider, config(o.provider));
    let Some(by) = model(provider) else { return Err(fault(400, format!("Unsupported chat-search provider: {provider}"))) };
    let token = token(account);
    if token.is_empty() {
        return Err(fault(401, "Missing credentials (apiKey or accessToken)"));
    }
    let most = most.num().filter(|n| *n > 0.0).map_or(10, |n| n as usize);
    let name = config.g("defaultModel").s();
    let url = config.g("endpoint").s().replacen("{model}", name, 1);
    let auth = bearer(token);
    let key = if by == Model::Gemini { ("x-goog-api-key", token) } else { ("authorization", auth.as_str()) };
    let question = question(by, query, name);
    let answer = within(LIMIT, post(&o.job.app, &url, headers(&[JSON, key], &NULL), &question)).await;
    let waited = start.elapsed().as_millis() as i64;
    let mut up = answer.map_err(|(status, e)| {
        // Node logs these without a message.
        if status == 504 {
            log::warn(&format!("[chatSearch] timeout provider={provider} url={url}"), "undefined");
        } else {
            log::error(&format!("[chatSearch] network error provider={provider}: {}", e.message), "undefined");
        }
        fault(502, "Network error: all search endpoints failed")
    })?;
    let data = up.json().await.unwrap_or_default();
    if !data.t() {
        return Err(fault(up.status, format!("Invalid upstream response (status {})", up.status)));
    }
    if !up.ok() {
        let said = [data.g("error").g("message"), data.g("error"), data.g("message")].into_iter().find(|v| v.t());
        log::warn(&format!("[chatSearch] upstream error provider={provider} status={}", up.status), "undefined");
        let said = said.map_or_else(|| format!("Upstream HTTP {}", up.status), |v| v.as_str().map_or_else(|| js::stringify(v), str::to_owned));
        return Err(fault(up.status, said));
    }
    let (text, pages, tokens) = read(by, &data);
    let now = js::iso_now();
    let or = |v: &Value, other: Value| js::or(v, &other).clone();
    let results: Vec<Value> = pages.iter().take(most).enumerate().map(|(i, c)| obj! {
        "title": or(c.g("title"), "".into()), "url": js::M(c.opt("url").cloned()), "snippet": or(c.g("snippet"), "".into()), "position": i + 1,
        "score": Value::Null, "published_at": Value::Null, "favicon_url": Value::Null, "content": or(c.g("content"), Value::Null), "metadata": obj! {},
        "citation": obj! { "provider": provider, "retrieved_at": now.as_str(), "rank": i + 1 }, "provider_raw": Value::Null,
    }).collect();
    Ok(Reply::json(200, &obj! {
        "provider": provider, "query": query, "results": results,
        "answer": obj! { "source": provider, "text": or(&text, "".into()), "model": name },
        "usage": obj! { "queries_used": 1, "search_cost_usd": 0, "llm_tokens": or(&tokens, 0.into()) },
        "metrics": obj! { "response_time_ms": start.elapsed().as_millis() as i64, "upstream_latency_ms": waited, "total_results_available": Value::Null }, "errors": Value::Array(vec![]),
    }))
}
