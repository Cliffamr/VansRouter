//! Asks a search engine: `open-sse/handlers/search/{index,callers,normalizers}.js`.

use super::*;
use crate::reply::Body as Content;
use std::time::{Duration, Instant};
use url::form_urlencoded::Serializer;
use vr_core::js::M;

const LIMIT_MS: f64 = 15_000.0;

fn config(provider: &str) -> &'static Value {
    PROVIDER_MEDIA.g(provider).g("searchConfig")
}
#[derive(Clone, Copy, PartialEq)]
enum Engine {
    Serper,
    Brave,
    Exa,
    Tavily,
    GooglePse,
    Linkup,
    SearchApi,
    YouCom,
    Searxng,
    Xquik,
    Tinyfish,
    Ollama,
    Glm,
    /// Nothing is known about its questions and answers.
    Kimchi,
}
fn engine(provider: &str) -> Option<Engine> {
    Some(match provider {
        "serper" => Engine::Serper,
        "brave-search" => Engine::Brave,
        "exa" => Engine::Exa,
        "tavily" => Engine::Tavily,
        "google-pse" => Engine::GooglePse,
        "linkup" => Engine::Linkup,
        "searchapi" => Engine::SearchApi,
        "youcom" => Engine::YouCom,
        "searxng" => Engine::Searxng,
        "xquik" => Engine::Xquik,
        "tinyfish" => Engine::Tinyfish,
        "ollama-search" => Engine::Ollama,
        "glm" => Engine::Glm,
        "kimchi" => Engine::Kimchi,
        _ => return None,
    })
}
pub fn is_able(provider: &str) -> bool {
    config(provider).t() || chat_search::config(provider).t()
}
/// What this port does not know yet.
pub fn is_in_node(provider: &str) -> bool {
    match (config(provider).t(), chat_search::config(provider).t()) {
        (true, true) => true,
        (true, false) => engine(provider).is_none(),
        (false, true) => !chat_search::is_known(provider),
        (false, false) => false,
    }
}
/// Requests that Node refuses with an error message of its own program code,
/// and dates that only it can read, are left to it.
pub fn is_usual(provider: &str, body: &Value) -> bool {
    let filter = body.g("domain_filter");
    let is_text = |v: &Value| !v.t() || v.is_string();
    let options = exa::options(body);
    let dates = ["startPublishedDate", "endPublishedDate", "startCrawlDate", "endCrawlDate"];
    is_text(body.g("country"))
        && !filter.is_string()
        && filter.arr().iter().all(|d| d.is_string())
        && (provider != "exa" || dates.iter().all(|k| options.g(k).nes().is_none_or(|d| js::date_parse(d).is_some())))
}
/// The provider whose accounts are used when a search engine has none.
pub fn borrows_from(kind: Kind, provider: &str) -> Option<&'static str> {
    tables::registry_entry(provider).g("credentialFallback").nes().filter(|_| kind == Kind::Search)
}
/// `errorResult(status, error).response`
pub fn refusal(f: Fault) -> Reply {
    Reply::json(f.status, &obj! { "error": obj! { "message": f.message, "code": f.status } })
}

/// `sanitizeQuery(query)`
fn clean(query: &str) -> Result<String, Fault> {
    if jsre!(r"[\x00-\x08\x0B\x0C\x0E-\x1F\x7F]").test(query) {
        return Err(fault(400, "Query contains invalid control characters"));
    }
    use unicode_normalization::UnicodeNormalization;
    let plain: String = query.nfkc().collect();
    let clean = jsre!(r"\s+", "g").replace_all(js::trim(&plain), " ").into_owned();
    if clean.is_empty() { Err(fault(400, "Query is empty after normalization")) } else { Ok(clean) }
}
/// `handleSearchCore({ … })`
pub async fn ask(o: &Order<'_>, body: &Value, account: &Value) -> Result<Reply, Fault> {
    let query = clean(js::trim(body.g("query").s()))?;
    match engine(o.provider) {
        Some(engine) => dedicated(o, engine, &query, body, account).await,
        None => chat_search::ask(o, &query, body.g("max_results"), account).await,
    }
}

// ── the question ────────────────────────────────────────────────────────────

struct Wish<'a> {
    query: &'a str,
    /// `web`, `news` or what else an engine knows.
    kind: &'a Value,
    /// How many results, as in JavaScript: possibly `NaN`.
    most: f64,
    token: &'a str,
    /// The client's request.
    body: &'a Value,
    /// Settings of the account.
    own: &'a Value,
}
/// Query of an address.
#[derive(Default)]
struct Query(Vec<(&'static str, String)>);
impl Query {
    fn set(&mut self, key: &'static str, value: impl Into<String>) {
        self.0.push((key, value.into()));
    }
    fn set_some(&mut self, key: &'static str, value: &Value) {
        if value.t() {
            self.set(key, js::to_string(value));
        }
    }
    fn set_list(&mut self, key: &'static str, values: &[&str]) {
        if !values.is_empty() {
            self.set(key, values.join(","));
        }
    }
    fn after(&self, url: &str) -> String {
        format!("{url}?{}", Serializer::new(String::new()).extend_pairs(&self.0).finish())
    }
}
impl Wish<'_> {
    fn is_news(&self) -> bool {
        self.kind == "news"
    }
    /// `getProviderSetting(params, key)`
    fn setting(&self, key: &str) -> Option<&str> {
        [self.body.g("provider_options"), self.own].into_iter().map(|from| js::trim(from.g(key).s())).find(|v| !v.is_empty())
    }
    /// `parseDomainFilter(domainFilter)`
    fn domains(&self) -> (Vec<&str>, Vec<&str>) {
        let (out, only): (Vec<&str>, Vec<&str>) = self.body.g("domain_filter").arr().iter().map(|d| d.s()).partition(|d| d.starts_with('-'));
        (only, out.into_iter().map(|d| &d[1..]).collect())
    }
    /// `timeRange && timeRange !== "any"`
    fn since(&self) -> Option<&Value> {
        Some(self.body.g("time_range")).filter(|t| t.t() && *t != "any")
    }
    fn offset(&self) -> Option<f64> {
        self.body.g("offset").num().filter(|n| *n > 0.0)
    }
    /// `toPageNumber(offset, maxResults)`
    fn page(&self) -> Option<f64> {
        self.offset().map(|n| (n / self.most).floor() + 1.0).filter(|n| self.most > 0.0 && n.is_finite())
    }
    /// `resolveBaseUrl(config, params)`
    async fn base(&self, config: &Value) -> Result<String, String> {
        let own = self.setting("baseUrl");
        if let Some(own) = own {
            let url = url::Url::parse(own).map_err(|_| format!("Invalid baseUrl: {own}"))?;
            if !matches!(url.scheme(), "http" | "https") {
                return Err(format!("Invalid baseUrl protocol: {}:", url.scheme()));
            }
            media::public_address(&url).await?;
        }
        Ok(own.unwrap_or(config.g("baseUrl").s()).trim_end_matches('/').to_owned())
    }
}
struct Question {
    url: String,
    headers: Headers,
    body: Option<Value>,
}
/// `buildSearchRequest(provider, params)`
async fn question(engine: Engine, config: &Value, w: &Wish<'_>) -> Result<Question, String> {
    let (body, news) = (w.body, w.is_news());
    let (country, language) = (body.g("country"), body.g("language"));
    let most = js::num_to_string(w.most);
    let get = |url: String, name: &str| {
        let mut head = headers(&[("accept", "application/json")], &NULL);
        if !name.is_empty() {
            head.push((name.into(), w.token.into()));
        }
        Question { url, headers: head, body: None }
    };
    let post = |url: String, body: Value| {
        let mut head = headers(&[JSON], &NULL);
        if !w.token.is_empty() {
            head.push(("authorization".into(), bearer(w.token)));
        }
        Question { url, headers: head, body: Some(body) }
    };
    let mut q = Query::default();
    Ok(match engine {
        Engine::Serper => {
            let mut b = obj! { "q": w.query, "num": js::n(w.most) };
            if country.t() {
                b.set("gl", js::lower(country.s()));
            }
            if language.t() {
                b.set("hl", language.clone());
            }
            let mut ask = post(format!("{}/{}", w.base(config).await?, if news { "news" } else { "search" }), b);
            ask.headers = headers(&[JSON, ("x-api-key", w.token)], &NULL);
            ask
        }
        Engine::Brave => {
            q.set("q", w.query);
            q.set("count", most);
            q.set_some("country", country);
            q.set_some("search_lang", language);
            get(q.after(&format!("{}/{}/search", w.base(config).await?, if news { "news" } else { "web" })), "x-subscription-token")
        }
        Engine::Exa => {
            let b = exa::question(w.query, w.kind, w.most, body)?;
            post(w.base(config).await?, b)
        }
        Engine::Tavily => {
            let (only, not) = w.domains();
            let mut b = obj! { "query": w.query, "max_results": js::n(w.most), "topic": if news { "news" } else { "general" } };
            if !only.is_empty() {
                b.set("include_domains", only);
            }
            if !not.is_empty() {
                b.set("exclude_domains", not);
            }
            if country.t() {
                b.set("country", country.clone());
            }
            post(w.base(config).await?, b)
        }
        Engine::GooglePse => {
            let Some(cx) = w.setting("cx") else { return Err("Google Programmable Search requires both apiKey and cx".into()) };
            q.set("key", w.token);
            q.set("cx", cx);
            q.set("q", w.query);
            q.set("num", js::num_to_string(js::min(w.most, 10.0)));
            q.set_some("gl", &js::lower(country.s()).into());
            q.set_some("hl", language);
            if let Some((_, short)) = [("day", "d1"), ("week", "w1"), ("month", "m1"), ("year", "y1")].iter().find(|(name, _)| w.since().is_some_and(|t| t == name)) {
                q.set("dateRestrict", *short);
            }
            if let Some(n) = w.offset() {
                q.set("start", js::num_to_string(js::min(n + 1.0, 91.0)));
            }
            get(q.after(&w.base(config).await?), "")
        }
        Engine::Linkup => {
            let (only, not) = w.domains();
            let depth = w.setting("depth").filter(|d| ["fast", "standard", "deep"].contains(d)).unwrap_or("standard");
            let mut b = obj! { "q": w.query, "depth": depth, "outputType": "searchResults", "maxResults": js::n(w.most) };
            if !only.is_empty() {
                b.set("includeDomains", only);
            }
            if !not.is_empty() {
                b.set("excludeDomains", not);
            }
            if let Some(range) = w.since() {
                let today = js::iso_now()[..10].to_owned();
                b.set("fromDate", days_ago(&today, range.s()));
                b.set("toDate", today);
            }
            post(w.base(config).await?, b)
        }
        Engine::SearchApi => {
            q.set("engine", if news { "google_news" } else { "google" });
            q.set("q", w.query);
            q.set("api_key", w.token);
            q.set_some("gl", &js::lower(country.s()).into());
            q.set_some("hl", language);
            if let Some(page) = w.page() {
                q.set("page", js::num_to_string(page));
            }
            get(q.after(&w.base(config).await?), "")
        }
        Engine::YouCom => {
            let (only, not) = w.domains();
            q.set("query", w.query);
            q.set("count", js::num_to_string(js::min(w.most, 100.0)));
            q.set_some("freshness", w.since().unwrap_or(&NULL));
            if let Some(n) = w.offset().filter(|_| w.most > 0.0) {
                q.set("offset", js::num_to_string(js::min((n / w.most).floor(), 9.0)));
            }
            q.set_some("country", country);
            q.set_some("language", language);
            q.set_list("include_domains", &only);
            q.set_list("exclude_domains", &not);
            let wanted = body.g("content_options");
            if wanted.g("full_page").t() {
                q.set("livecrawl", if news { "news" } else { "web" });
                q.set("livecrawl_formats", if wanted.g("format") == "markdown" { "markdown" } else { "html" });
            }
            get(q.after(&w.base(config).await?), "x-api-key")
        }
        Engine::Searxng => {
            let base = w.base(config).await?;
            q.set("q", w.query);
            q.set("format", "json");
            q.set("categories", if news { "news" } else { "general" });
            q.set_some("language", language);
            q.set_some("time_range", w.since().unwrap_or(&NULL));
            if let Some(page) = w.page() {
                q.set("pageno", js::num_to_string(page));
            }
            get(q.after(&if base.ends_with("/search") { base } else { format!("{base}/search") }), "")
        }
        Engine::Xquik => {
            let order = w.setting("queryType").unwrap_or("");
            if !["", "Latest", "Top"].contains(&order) {
                return Err("Xquik queryType must be Latest or Top".into());
            }
            q.set("q", w.query);
            q.set("limit", most);
            q.set_some("cursor", &w.setting("cursor").unwrap_or("").into());
            q.set_some("queryType", &order.into());
            q.set_some("language", language);
            get(q.after(&w.base(config).await?), "x-api-key")
        }
        Engine::Tinyfish => {
            if !["web", "news", "research_paper"].iter().any(|k| w.kind == k) {
                return Err("Unsupported TinyFish search type".into());
            }
            q.set("query", w.query);
            if w.kind != "web" {
                q.set("domain_type", w.kind.s());
            }
            q.set_some("location", country);
            q.set_some("language", language);
            let (only, not) = w.domains();
            q.set_list("include_domains", &only);
            q.set_list("exclude_domains", &not);
            if let Some(n) = w.offset().filter(|n| n.fract() == 0.0) {
                if n >= 110.0 {
                    return Err("TinyFish search offset exceeds available pages".into());
                }
                if n % 10.0 + w.most > 10.0 {
                    return Err("TinyFish search offset and max_results must fit within one page".into());
                }
                q.set("page", js::num_to_string((n / 10.0).floor()));
            }
            get(q.after(config.g("baseUrl").s()), "x-api-key")
        }
        Engine::Ollama => {
            let mut b = obj! { "query": w.query, "max_results": js::n(w.most) };
            for (k, v) in [("country", country), ("language", language)] {
                if v.t() {
                    b.set(k, v.clone());
                }
            }
            post(w.base(config).await?, b)
        }
        Engine::Glm => {
            let call = obj! { "name": "web_search_prime", "arguments": obj! { "search_query": w.query, "count": js::n(w.most) } };
            let b = obj! { "jsonrpc": "2.0", "id": format!("9r-{}", js::now_ms()), "method": "tools/call", "params": call };
            post(w.base(config).await?, b)
        }
        Engine::Kimchi => post(w.base(config).await?, obj! { "query": w.query, "max_results": js::n(w.most), "search_type": w.kind.clone() }),
    })
}
/// The day this far before `today`. The 31st of a short month is one of the next.
fn days_ago(today: &str, range: &str) -> String {
    use chrono::{Datelike, Days, Months, NaiveDate};
    let Ok(day) = NaiveDate::parse_from_str(today, "%Y-%m-%d") else { return today.to_owned() };
    let months = |n| day.with_day(1).and_then(|d| d.checked_sub_months(Months::new(n))).and_then(|d| d.checked_add_days(Days::new(day.day0() as u64)));
    let from = match range {
        "day" => day.checked_sub_days(Days::new(1)),
        "week" => day.checked_sub_days(Days::new(7)),
        "month" => months(1),
        "year" => months(12),
        _ => None,
    };
    from.unwrap_or(day).format("%Y-%m-%d").to_string()
}

// ── the answer ──────────────────────────────────────────────────────────────

/// `list.slice(from, to)`
fn slice(list: &[Value], from: f64, to: f64) -> Vec<Value> {
    let place = |i: f64| if i.is_nan() { 0.0 } else if i < 0.0 { (list.len() as f64 + i.trunc()).max(0.0) } else { i.min(list.len() as f64) } as usize;
    list.get(place(from)..place(to)).unwrap_or_default().to_vec()
}
/// An answer passed on as it comes. The time limit of the request holds until
/// something arrives; after that, a pause that is too long is the end.
fn passed_on(up: Upstream, first: Duration, pause: Duration) -> Reply {
    let status = up.status;
    let stream = futures_util::stream::unfold(Some((up, None)), move |state| async move {
        let (mut up, limit) = state?;
        match tokio::time::timeout(limit.unwrap_or(first), up.chunk()).await {
            Ok(Ok(chunk)) => Some((Ok(chunk?), Some((up, Some(pause))))),
            Ok(Err(e)) => Some((Err(e), None)),
            Err(_) if limit.is_none() => Some((Err(Failed::new("This operation was aborted")), None)),
            Err(_) => None,
        }
    });
    let head = [("content-type", "text/event-stream"), ("cache-control", "no-cache")];
    Reply { status, headers: headers(&head, &NULL), body: Content::Stream(Box::pin(stream)) }
}
/// `tryDedicatedProvider({ … })`
async fn dedicated(o: &Order<'_>, engine: Engine, query: &str, body: &Value, account: &Value) -> Result<Reply, Fault> {
    let start = Instant::now();
    let (provider, config, token) = (o.provider, config(o.provider), token(account));
    if config.g("authType") != "none" && token.is_empty() {
        return Err(fault(401, format!("No credentials for provider: {provider}")));
    }
    let asked = if engine == Engine::Exa { exa::options(body).g("numResults") } else { body.g("max_results") };
    let usual = |k: &str, n: i64| js::or(config.g(k), &n.into()).clone();
    let most = js::min(js::to_number(js::or(asked, &usual("defaultMaxResults", 5))), js::to_number(&usual("maxMaxResults", 100)));
    let kind = js::or(body.g("search_type"), js::or(config.g("searchTypes").at(0), &"web".into())).clone();
    let w = Wish { query, kind: &kind, most, token, body, own: account.g("providerSpecificData") };
    let question = question(engine, config, &w).await.map_err(|why| fault(400, why))?;
    let question = Question { headers: latin(question.headers), ..question };

    let left = LIMIT_MS - start.elapsed().as_millis() as f64;
    let limit = Duration::from_millis(js::min(config.g("timeoutMs").num().unwrap_or(10_000.0), js::max(left, 1000.0)) as u64);
    let tag = o.kind.tag();
    log::info(tag, format!("{provider} | \"{}\" | type={}", js::head(query, 80), js::to_string(&kind)));
    let started = Instant::now();
    let app = &*o.job.app;
    let route = Route::default();
    let call = async {
        if body.g("provider_options").g("baseUrl").is_string() {
            let answer = media::guarded_fetch(&app.http, &question.url, question.headers.clone(), question.body.as_ref().map(text)).await?;
            return Ok(Upstream::new(answer, &question.url));
        }
        match &question.body {
            Some(b) => post(app, &question.url, question.headers.clone(), b).await,
            None => send(app, Call::get(&question.url, question.headers.clone(), &route)).await,
        }
    };
    let failed = |status: u16, why: String| {
        let text = format!("{provider} {}: {why}", if status == 504 { "timeout" } else { "error" });
        log::error(tag, &text);
        fault(status, text)
    };
    let mut up = within(limit, call).await.map_err(|(status, e)| failed(status, e.message))?;
    if !up.ok() {
        let text = up.text().await.unwrap_or_default();
        let said = js::head(&text, 200);
        log::error(tag, format!("{provider} {}: {said}", up.status));
        return Err(fault(up.status, format!("{provider} returned {}: {said}", up.status)));
    }
    if up.header("content-type").contains("text/event-stream") {
        if matches!(up.status, 204 | 205) {
            return Err(fault(502, format!("{provider} returned an empty event stream")));
        }
        return Ok(passed_on(up, limit.saturating_sub(started.elapsed()), limit));
    }
    let data = up.json().await.map_err(|e| failed(502, e.message))?;
    let found = answer(engine, provider, &data, &kind).map_err(|why| failed(502, why))?;
    let from = if engine == Engine::Tinyfish { w.offset().filter(|n| n.fract() == 0.0).unwrap_or(0.0) % 10.0 } else { 0.0 };
    let results = slice(&found.results, from, from + most);
    let took = start.elapsed().as_millis() as i64;
    let own = found.exa.as_ref().map(|m| m.g("costDollars").g("total")).filter(|c| c.is_number());
    let mut usage = obj! { "queries_used": 1, "search_cost_usd": own.unwrap_or(config.g("costPerQuery")).clone() };
    if let Some(each) = config.g("creditsPerResult").num() {
        usage.set("provider_credits_used", js::n(results.len() as f64 * each));
    }
    Ok(Reply::json(200, &obj! {
        "provider": provider, "query": query, "results": results, "exa": M(found.exa), "answer": Value::Null, "usage": usage, "pagination": M(found.pagination),
        "metrics": obj! { "response_time_ms": took, "upstream_latency_ms": took, "total_results_available": found.total }, "errors": Value::Array(vec![]),
    }))
}

#[derive(Default)]
struct Found {
    results: Vec<Value>,
    total: Value,
    exa: Option<Value>,
    pagination: Option<Value>,
}
/// A field of something that has to be there.
fn read<'a>(v: &'a Value, key: &str) -> Result<&'a Value, String> {
    if v.is_null() { Err(format!("Cannot read properties of null (reading '{key}')")) } else { Ok(v.g(key)) }
}
/// The first of these fields with something in it.
fn first(v: &Value, keys: &[&str]) -> Value {
    keys.iter().map(|k| v.g(k)).find(|v| v.t()).unwrap_or(&NULL).clone()
}
/// `makeResult(providerId, item, idx, now)`
fn result(provider: &str, item: &Value, i: usize, now: &str) -> Result<Value, String> {
    let or = |k: &str, other: Value| js::or(item.g(k), &other).clone();
    let url = or("url", "".into());
    let shown = match url.as_str() {
        Some("") => None,
        Some(u) => Some(jsre!(r"^https?:\/\/(www\.)?").replace(u, "").split('?').next().unwrap_or_default().into()),
        None => return Err("url.replace is not a function".into()),
    };
    let text = item.g("full_text");
    Ok(obj! {
        "title": or("title", "".into()), "url": url, "display_url": M(shown), "snippet": or("snippet", "".into()), "position": i + 1,
        "score": item.g("score").num().map_or(Value::Null, |n| js::n(js::min(1.0, js::max(0.0, n)))),
        "published_at": or("published_at", Value::Null), "favicon_url": or("favicon_url", Value::Null),
        "content": if text.t() { obj! { "format": or("text_format", "text".into()), "text": text.clone(), "length": M(length(text)) } } else { Value::Null },
        "metadata": obj! { "author": or("author", Value::Null), "language": Value::Null, "source_type": or("source_type", Value::Null), "image_url": or("image_url", Value::Null) },
        "citation": obj! { "provider": provider, "retrieved_at": now, "rank": i + 1 },
        "provider_raw": or("provider_data", Value::Null),
    })
}
/// `normalizeSearchResponse(providerId, data, query, searchType)`
fn answer(engine: Engine, provider: &str, data: &Value, kind: &Value) -> Result<Found, String> {
    let news = kind == "news";
    let mut found = Found::default();
    let glm = data.g("result").g("content").at(0).g("text").as_str().and_then(js::parse_ok);
    let items = match engine {
        Engine::Serper => read(data, if news { "news" } else { "organic" })?,
        Engine::Brave if news => js::or(read(data, "news")?, data).g("results"),
        Engine::Brave => read(data, "web")?.g("results"),
        Engine::Exa | Engine::Tavily | Engine::Linkup | Engine::Searxng | Engine::Ollama => read(data, "results")?,
        Engine::Tinyfish => data.g("results"),
        Engine::GooglePse => read(data, "items")?,
        Engine::SearchApi => Some(read(data, "organic_results")?).filter(|v| v.is_array()).unwrap_or(data.g("top_stories")),
        Engine::YouCom => data.g("results").g(if news { "news" } else { "web" }),
        Engine::Xquik => read(data, "tweets")?,
        Engine::Glm => {
            let data = glm.as_ref().unwrap_or(data);
            [data.g("results"), data.g("items"), data].into_iter().find(|v| v.is_array()).unwrap_or(&NULL)
        }
        Engine::Kimchi => return Ok(found),
    };
    if engine == Engine::Exa {
        let mut about = js::empty();
        for (k, from) in [("requestId", &["requestId"][..]), ("resolvedSearchType", &["resolvedSearchType", "searchType"]), ("costDollars", &["costDollars"]), ("output", &["output"])] {
            about.set(k, first(data, from));
        }
        found.exa = Some(about);
    }
    let now = js::iso_now();
    for (i, item) in items.arr().iter().enumerate() {
        found.results.push(result(provider, &item_of(engine, item, kind)?, i, &now)?);
    }
    let count = Value::from(items.arr().len());
    found.total = match engine {
        Engine::Serper if items.is_array() => data.g("searchParameters").g("totalResults").num().map_or(Value::Null, js::n),
        Engine::Brave if items.is_array() => (if news { js::or(data.g("news"), data) } else { data.g("web") }).g("totalCount").clone(),
        Engine::Exa | Engine::Tavily if items.is_array() => count,
        Engine::Serper | Engine::Brave | Engine::Exa | Engine::Tavily | Engine::Xquik | Engine::Kimchi => Value::Null,
        Engine::Tinyfish => data.g("total_results").clone(),
        Engine::GooglePse => {
            let said = js::nullish(data.g("searchInformation").g("totalResults"), data.g("queries").g("request").at(0).g("totalResults"));
            counted(said).unwrap_or(Value::Null)
        }
        Engine::SearchApi => counted(data.g("search_information").g("total_results")).unwrap_or(count),
        Engine::Linkup | Engine::YouCom | Engine::Searxng | Engine::Ollama | Engine::Glm => count,
    };
    if engine == Engine::Xquik {
        found.pagination = Some(obj! { "has_more": data.g("has_next_page") == &Value::Bool(true), "next_cursor": data.g("next_cursor").nes().map_or(Value::Null, Value::from) });
    }
    Ok(found)
}
/// A number, or a text with one.
fn counted(v: &Value) -> Option<Value> {
    let n = v.num().or_else(|| v.as_str().map(js::str_to_number))?;
    n.is_finite().then(|| js::n(n))
}
/// What an engine calls the parts of a result.
fn item_of(engine: Engine, item: &Value, kind: &Value) -> Result<Value, String> {
    let get = |keys: &[&str]| first(item, keys);
    let start = match engine {
        Engine::Linkup => "name",
        Engine::YouCom => "snippets",
        _ => "title",
    };
    if engine != Engine::Xquik {
        read(item, start)?;
    }
    let author = |v: &Value| if v.is_array() { js::join(v.arr(), ", ").into() } else { Value::Null };
    Ok(match engine {
        Engine::Serper => obj! { "title": get(&["title"]), "url": get(&["link"]), "snippet": get(&["snippet", "description"]), "published_at": get(&["date"]) },
        Engine::Brave => obj! {
            "title": get(&["title"]), "url": get(&["url"]), "snippet": get(&["description"]), "published_at": get(&["page_age", "age"]),
            "favicon_url": js::or(item.g("meta_url").g("favicon"), item.g("favicon")).clone(),
        },
        Engine::Exa => {
            let mut raw = obj! { "id": M(item.opt("id").cloned()) };
            for k in ["publishedDate", "author", "image", "favicon", "highlightScores", "summary", "subpages", "extras"] {
                raw.set(k, get(&[k]));
            }
            let start = js::head(item.g("text").s(), 300).into_owned();
            obj! {
                "title": get(&["title"]), "url": get(&["url"]), "snippet": js::or(item.g("highlights").at(0), &start.into()).clone(), "score": item.g("score").clone(),
                "published_at": get(&["publishedDate"]), "favicon_url": get(&["favicon"]), "author": get(&["author"]), "image_url": get(&["image"]),
                "full_text": get(&["text"]), "provider_data": raw,
            }
        }
        Engine::Tavily => obj! {
            "title": get(&["title"]), "url": get(&["url"]), "snippet": get(&["content"]), "score": item.g("score").clone(),
            "published_at": get(&["published_date"]), "full_text": get(&["raw_content"]),
        },
        Engine::Tinyfish => obj! {
            "title": get(&["title"]), "url": get(&["url"]), "snippet": get(&["snippet"]), "published_at": get(&["date"]),
            "source_type": get(&["publisher"]), "author": author(item.g("authors")),
        },
        Engine::GooglePse => {
            let map = item.g("pagemap");
            let picture = [map.g("cse_image").at(0).g("src"), map.g("cse_thumbnail").at(0).g("src"), map.g("metatags").at(0).g("og:image")];
            obj! { "title": get(&["title"]), "url": get(&["link"]), "snippet": get(&["snippet"]), "image_url": picture.into_iter().find(|p| p.t()).unwrap_or(&NULL).clone() }
        }
        Engine::Linkup => obj! {
            "title": get(&["name", "title"]), "url": get(&["url"]), "snippet": get(&["content", "snippet"]), "source_type": js::or(item.g("type"), &"web".into()).clone(),
            "image_url": get(&["image_url", "imageUrl"]), "full_text": get(&["content"]),
        },
        Engine::SearchApi => obj! {
            "title": get(&["title"]), "url": get(&["link"]), "snippet": get(&["snippet", "description"]), "published_at": get(&["date", "published_at"]),
            "favicon_url": get(&["favicon"]), "author": get(&["source"]), "image_url": get(&["thumbnail"]),
        },
        Engine::YouCom => {
            let snippet = item.g("snippets").arr().iter().find(|s| s.is_string()).unwrap_or(item.g("description"));
            let page = [("markdown", item.g("markdown")), ("html", item.g("html"))].into_iter().find(|(_, t)| t.is_string());
            obj! {
                "title": get(&["title"]), "url": get(&["url"]), "snippet": if snippet.is_string() { snippet.clone() } else { Value::Null }, "published_at": get(&["page_age"]),
                "favicon_url": get(&["favicon_url"]), "image_url": get(&["thumbnail_url"]), "source_type": kind.clone(),
                "full_text": page.map_or(Value::Null, |(_, t)| t.clone()), "text_format": page.map_or(Value::Null, |(f, _)| f.into()),
            }
        }
        Engine::Searxng => obj! {
            "title": get(&["title"]), "url": get(&["url"]), "snippet": get(&["content", "snippet"]), "published_at": get(&["publishedDate", "published_date"]),
            "source_type": if item.g("engines").is_array() { author(item.g("engines")) } else { get(&["engine", "category"]) }, "image_url": get(&["thumbnail", "img_src"]),
        },
        Engine::Xquik => {
            let (user, name) = (item.g("author").g("username").s(), item.g("author").g("name").s());
            let id = if item.g("id").t() { js::to_string(item.g("id")) } else { String::new() };
            let place = if user.is_empty() { "i/web".into() } else { js::encode_uri_component(user) };
            let url = if id.is_empty() { String::new() } else { format!("https://x.com/{place}/status/{}", js::encode_uri_component(&id)) };
            let who = if user.is_empty() { name.to_owned() } else { format!("@{user}") };
            let picture = item.g("media").arr().iter().map(|m| m.g("mediaUrl")).find(|u| u.is_string()).unwrap_or(&NULL);
            obj! {
                "title": if who.is_empty() { "X post".into() } else { format!("{who} on X") }, "url": url, "snippet": item.g("text").s(),
                "published_at": item.g("createdAt").s(), "author": who, "image_url": picture.clone(), "source_type": "x_post", "full_text": item.g("text").s(),
            }
        }
        Engine::Ollama => obj! { "title": get(&["title"]), "url": get(&["url"]), "snippet": get(&["content"]), "published_at": get(&["published_at"]), "full_text": get(&["content"]) },
        Engine::Glm => obj! {
            "title": get(&["title"]), "url": get(&["link", "url"]), "snippet": get(&["content"]), "published_at": get(&["publish_time", "published_at"]),
            "author": get(&["source"]), "image_url": get(&["icon"]), "source_type": "mcp_web_search_prime", "full_text": get(&["content"]),
        },
        Engine::Kimchi => Value::Null,
    })
}
