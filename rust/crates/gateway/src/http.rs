//! Outgoing requests: port of `proxyAwareFetch` (`open-sse/utils/proxyFetch.js`).
//!
//! HTTP/1.1 only, like the Node build. The Node build also answers for hosts
//! its own MITM feature redirects; those belong to providers that stay there.

use crate::log;
use bytes::Bytes;
use std::error::Error as _;
use std::sync::{LazyLock, Mutex, PoisonError, RwLock};
use std::time::Duration;
use reqwest::header::{HeaderMap, HeaderName};
use vr_core::js::{self, J, Value};

const MAX_CLIENTS: usize = 20;
/// Limits of undici, the HTTP library in Node: until a connection stands, and
/// how long a server may stay silent.
const CONNECT: Duration = Duration::from_secs(10);
pub const SILENCE: Duration = Duration::from_secs(300);

pub type Headers = Vec<(String, String)>;

/// How a connection wants to reach the internet (`proxyOptions`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Route {
    pub enabled: bool,
    pub url: String,
    pub no_proxy: String,
    pub relay: String,
    pub strict: bool,
    pub pool: Option<String>,
    /// Not even through the proxy of the environment.
    pub direct: bool,
}
impl Route {
    pub fn of(psd: &Value) -> Route {
        Route {
            enabled: psd.g("connectionProxyEnabled") == &Value::Bool(true),
            url: psd.g("connectionProxyUrl").s().trim().to_owned(),
            no_proxy: psd.g("connectionNoProxy").s().to_owned(),
            relay: psd.g("vercelRelayUrl").s().trim().to_owned(),
            strict: psd.g("strictProxy") == &Value::Bool(true),
            pool: psd.g("proxyPoolId").nes().or(psd.g("connectionProxyPoolId").nes()).map(str::to_owned),
            direct: false,
        }
    }
}

/// A request that got no answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Failed {
    pub message: String,
    /// `CODE: message`
    pub cause: Option<String>,
}
impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Failed {}
impl Failed {
    pub fn new(message: impl Into<String>) -> Self {
        Failed { message: message.into(), cause: None }
    }
    fn is_certificate(&self) -> bool {
        const CODES: [&str; 3] = ["UNABLE_TO_VERIFY_LEAF_SIGNATURE", "CERT_HAS_EXPIRED", "ERR_TLS_CERT_ALTNAME_INVALID"];
        self.cause.as_deref().is_some_and(|c| CODES.iter().any(|code| c.starts_with(code)))
    }
}

/// Names the failure the way Node does; the texts end up in error rules and logs.
pub fn describe(e: &reqwest::Error, url: &str) -> Failed {
    let mut chain = Vec::new();
    let mut os = None;
    let mut next: Option<&(dyn std::error::Error + 'static)> = e.source();
    while let Some(s) = next {
        chain.push(s.to_string());
        if let Some(io) = s.downcast_ref::<std::io::Error>() {
            os = os.or(io.raw_os_error());
        }
        next = s.source();
    }
    let all = chain.join(": ");
    let at = url::Url::parse(url).ok();
    let host = at.as_ref().and_then(|u| u.host_str()).unwrap_or_default().to_owned();
    let place = format!("{host}:{}", at.as_ref().and_then(|u| u.port_or_known_default()).unwrap_or(443));
    let last = chain.last().cloned().unwrap_or_default();
    let cause = if e.is_connect() && e.is_timeout() {
        format!("UND_ERR_CONNECT_TIMEOUT: Connect Timeout Error (attempted address: {place}, timeout: {}ms)", CONNECT.as_millis())
    } else if all.contains("dns error") || all.contains("failed to lookup address") {
        // glibc and musl word it differently.
        let code = if all.contains("Temporary failure") || all.contains("Try again") { "EAI_AGAIN" } else { "ENOTFOUND" };
        format!("{code}: getaddrinfo {code} {host}")
    } else if let Some(code) = os.and_then(|n| match n {
        111 | 61 | 10061 => Some("ECONNREFUSED"),
        110 | 60 | 10060 => Some("ETIMEDOUT"),
        113 | 65 | 10065 => Some("EHOSTUNREACH"),
        101 | 51 | 10051 => Some("ENETUNREACH"),
        _ => None,
    }) {
        format!("{code}: connect {code} {place}")
    } else if matches!(os, Some(104 | 54 | 10054)) {
        "ECONNRESET: read ECONNRESET".into()
    } else if all.contains("certificate expired") || all.contains("Expired") {
        "CERT_HAS_EXPIRED: certificate has expired".into()
    } else if all.contains("not valid for name") || all.contains("NotValidForName") {
        format!("ERR_TLS_CERT_ALTNAME_INVALID: Hostname/IP does not match certificate's altnames: Host: {host}.")
    } else if all.contains("invalid peer certificate") {
        "UNABLE_TO_VERIFY_LEAF_SIGNATURE: unable to verify the first certificate".into()
    } else if all.contains("closed") || all.contains("incomplete") || all.contains("eof") {
        "UND_ERR_SOCKET: other side closed".into()
    } else {
        last
    };
    Failed { message: "fetch failed".into(), cause: (!cause.is_empty()).then_some(cause) }
}

/// What `new Headers(…)` makes of texts: no white space around them, a byte for
/// each character.
fn header_map(headers: &[(String, String)]) -> Result<HeaderMap, Failed> {
    let mut out = HeaderMap::new();
    for (k, v) in headers {
        if let Some((i, unit)) = v.encode_utf16().enumerate().find(|(_, unit)| *unit > 255) {
            return Err(Failed::new(format!("Cannot convert argument to a ByteString because the character at index {i} has a value of {unit} which is greater than 255.")));
        }
        let v = v.trim_matches(['\t', '\n', '\r', ' ']);
        let name = HeaderName::try_from(k).map_err(|_| Failed::new(format!("Headers.append: \"{k}\" is an invalid header name.")))?;
        let value = crate::node::header_value(v).map_err(|_| Failed::new(format!("Headers.append: \"{v}\" is an invalid header value.")))?;
        out.append(name, value);
    }
    Ok(out)
}

fn host_of(url: &str) -> Option<String> {
    url::Url::parse(url).ok()?.host_str().map(str::to_lowercase)
}
/// `shouldBypassByNoProxy`
fn bypasses(url: &str, no_proxy: &str) -> bool {
    let Some(host) = host_of(url) else { return false };
    no_proxy.split(',').map(|p| js::trim(p).to_lowercase()).filter(|p| !p.is_empty()).any(|p| {
        if p == "*" {
            true
        } else if let Some(bare) = p.strip_prefix('.') {
            host.ends_with(&p) || host == bare
        } else {
            host == p || host.ends_with(&format!(".{p}"))
        }
    })
}
fn first_env(names: &[&str]) -> Option<String> {
    names.iter().find_map(|n| js::env(n).filter(|v| !v.is_empty()))
}
/// The proxy set on the dashboard (`applyOutboundProxyEnv`). Node writes it over
/// the environment, for both directions.
#[derive(Clone, Default, PartialEq)]
struct Outbound {
    url: Option<String>,
    no_proxy: Option<String>,
}
impl Outbound {
    fn of(settings: &Value) -> Self {
        let text = |k: &str| Some(js::trim(settings.g(k).s()).to_owned()).filter(|v| settings.g("outboundProxyEnabled").t() && !v.is_empty());
        let usable = |u: String| {
            let known = ["http", "https", "socks5", "socks4", "socks5h", "socks4a"];
            let parsed = url::Url::parse(&u).ok().filter(|p| known.contains(&p.scheme()) && !u.contains(['\n', '\r', '`', '$']))?;
            Some(parsed.to_string())
        };
        Outbound { url: text("outboundProxyUrl").and_then(usable), no_proxy: text("outboundNoProxy") }
    }
}
static OUTBOUND: LazyLock<RwLock<Outbound>> = LazyLock::new(RwLock::default);

pub fn use_settings(settings: &Value) {
    let new = Outbound::of(settings);
    if *OUTBOUND.read().unwrap_or_else(PoisonError::into_inner) != new {
        *OUTBOUND.write().unwrap_or_else(PoisonError::into_inner) = new;
    }
}
fn env_proxy(url: &str) -> Option<String> {
    let set = OUTBOUND.read().unwrap_or_else(PoisonError::into_inner);
    let no_proxy = set.no_proxy.clone().or_else(|| first_env(&["NO_PROXY", "no_proxy"]));
    if bypasses(url, &no_proxy.unwrap_or_default()) {
        return None;
    }
    if set.url.is_some() {
        return set.url.clone();
    }
    if url.starts_with("https:") {
        first_env(&["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"])
    } else {
        first_env(&["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"])
    }
}
fn with_scheme(proxy: &str) -> String {
    let p = js::trim(proxy);
    // `host:1080` parses as scheme `host`; Node does the same and then fails, so be kinder.
    if p.contains("://") { p.to_owned() } else { format!("http://{p}") }
}

#[derive(Clone, PartialEq)]
struct Kind {
    proxy: Option<String>,
    insecure: bool,
    fresh: bool,
    redirects: bool,
}
pub struct Http {
    clients: Mutex<Vec<(Kind, reqwest::Client)>>,
    extra_roots: Vec<reqwest::Certificate>,
    strict_tls: bool,
    keep_alive: Duration,
    agent: String,
}
impl Default for Http {
    fn default() -> Self {
        let pem = js::env("NODE_EXTRA_CA_CERTS").and_then(|f| std::fs::read(f).ok()).unwrap_or_default();
        Http {
            clients: Mutex::default(),
            extra_roots: reqwest::Certificate::from_pem_bundle(&pem).unwrap_or_default(),
            strict_tls: matches!(js::env("STRICT_SSL").as_deref(), Some("true" | "1")),
            keep_alive: Duration::from_millis(js::env("FETCH_KEEPALIVE_TIMEOUT_MS").and_then(|v| v.parse().ok()).unwrap_or(4000)),
            agent: format!("VansRouter/{}", env!("CARGO_PKG_VERSION")),
        }
    }
}

impl Http {
    fn client(&self, kind: Kind) -> Result<reqwest::Client, Failed> {
        let mut all = self.clients.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, c)) = all.iter().find(|(k, _)| *k == kind) {
            return Ok(c.clone());
        }
        let mut b = reqwest::Client::builder()
            .no_proxy()
            .user_agent(&self.agent)
            .pool_idle_timeout(self.keep_alive)
            .connect_timeout(CONNECT)
            .tcp_nodelay(true)
            // Addresses can have a key in them, which is nobody else's business.
            .referer(false)
            .danger_accept_invalid_certs(kind.insecure);
        if kind.fresh {
            b = b.pool_max_idle_per_host(0);
        }
        b = b.redirect(if kind.redirects { reqwest::redirect::Policy::limited(20) } else { reqwest::redirect::Policy::none() });
        for c in &self.extra_roots {
            b = b.add_root_certificate(c.clone());
        }
        if let Some(p) = &kind.proxy {
            b = b.proxy(reqwest::Proxy::all(p).map_err(|e| Failed::new(format!("Invalid proxy URL: {e}")))?);
        }
        let c = b.build().map_err(|e| Failed::new(e.to_string()))?;
        if all.len() >= MAX_CLIENTS {
            all.remove(0);
        }
        all.push((kind, c.clone()));
        Ok(c)
    }

    async fn send(&self, call: &Call<'_>, url: &str, headers: &[(String, String)], proxy: Option<&str>, fresh: bool) -> Result<reqwest::Response, Failed> {
        match url::Url::parse(url) {
            Err(_) => return Err(Failed { message: format!("Failed to parse URL from {url}"), cause: Some("ERR_INVALID_URL: Invalid URL".into()) }),
            Ok(u) if !matches!(u.scheme(), "http" | "https") => return Err(Failed { message: "fetch failed".into(), cause: Some("unknown scheme".into()) }),
            Ok(_) => {}
        }
        let headers = header_map(headers)?;
        let once = async |insecure: bool| {
            let client = self.client(Kind { proxy: proxy.map(str::to_owned), insecure, fresh, redirects: call.redirects == Redirects::Follow })?;
            let mut r = client.request(call.method.clone(), url).headers(headers.clone());
            if let Some(body) = &call.body {
                r = r.body(body.clone());
            }
            match r.send().await {
                Ok(r) if call.redirects == Redirects::Fail && matches!(r.status().as_u16(), 301..=303 | 307 | 308) => Err(Failed { message: "fetch failed".into(), cause: Some("unexpected redirect".into()) }),
                answer => answer.map_err(|e| describe(&e, url)),
            }
        };
        match once(false).await {
            Err(e) if !self.strict_tls && e.is_certificate() => {
                let code = e.cause.as_deref().and_then(|c| c.split(':').next()).unwrap_or_default();
                log::err(&format!("[ProxyFetch] TLS cert verification failed ({code}), retrying with insecure TLS: {url}"));
                once(true).await
            }
            r => r,
        }
    }

    /// Sends the request the way the connection wants: relay, its own proxy,
    /// the environment's proxy, or directly.
    pub async fn fetch(&self, call: Call<'_>) -> Result<reqwest::Response, Failed> {
        let (route, fresh) = (call.route, call.fresh);
        if !route.relay.is_empty() {
            let target = url::Url::parse(call.url).map_err(|_| Failed::new("Invalid URL"))?;
            let mut headers = call.headers.clone();
            let host = match target.port() {
                Some(p) => format!("{}:{p}", target.host_str().unwrap_or_default()),
                None => target.host_str().unwrap_or_default().to_owned(),
            };
            headers.push(("x-relay-target".into(), format!("{}://{host}", target.scheme())));
            headers.push(("x-relay-path".into(), format!("{}{}", target.path(), target.query().map_or(String::new(), |q| format!("?{q}")))));
            return self.send(&call, &route.relay, &headers, None, fresh).await;
        }
        let own = (route.enabled && !route.url.is_empty() && !bypasses(call.url, &route.no_proxy)).then(|| route.url.clone());
        if let Some(proxy) = own.or_else(|| env_proxy(call.url).filter(|_| !route.direct)).map(|p| with_scheme(&p)) {
            return match self.send(&call, call.url, &call.headers, Some(&proxy), fresh).await {
                Err(e) if route.strict => {
                    Err(Failed::new(format!("[ProxyFetch] Proxy required but failed (strictProxy=true): {}", e.message)))
                }
                Err(e) => {
                    log::err(&format!("[ProxyFetch] Proxy failed, falling back to direct: {}", e.message));
                    self.direct(&call).await
                }
                ok => ok,
            };
        }
        if route.strict && (route.pool.is_some() || route.enabled || !route.url.is_empty()) {
            return Err(Failed::new("[ProxyFetch] Proxy required but none resolved (strictProxy=true)"));
        }
        self.direct(&call).await
    }
    /// A connection that was kept open can turn out to be dead. What only reads
    /// is asked again on a new one.
    async fn direct(&self, call: &Call<'_>) -> Result<reqwest::Response, Failed> {
        let answer = self.send(call, call.url, &call.headers, None, call.fresh).await;
        let is_dead = |e: &Failed| e.cause.as_deref().is_some_and(|c| c.starts_with("UND_ERR_SOCKET") || c.starts_with("ECONNRESET"));
        let may_repeat = !call.fresh && matches!(call.method, reqwest::Method::GET | reqwest::Method::HEAD);
        match answer {
            Err(e) if may_repeat && is_dead(&e) && !matches!(js::env("FETCH_FRESH_RETRY").as_deref().map(js::trim).map(str::to_lowercase).as_deref(), Some("off" | "0" | "false" | "no")) => {
                self.send(call, call.url, &call.headers, None, true).await
            }
            answer => answer,
        }
    }
}

impl Http {
    /// Asks for an address through a proxy and nothing else: the status.
    pub async fn head_through(&self, proxy: &str, url: &str) -> Result<reqwest::StatusCode, Failed> {
        let bad = || Failed { message: format!("Failed to parse URL from {url}"), cause: Some("ERR_INVALID_URL: Invalid URL".into()) };
        url::Url::parse(url).map_err(|_| bad())?;
        let client = self.client(Kind { proxy: Some(proxy.to_owned()), insecure: false, fresh: true, redirects: true })?;
        let answer = client.head(url).header("user-agent", "VansRouter").send().await;
        answer.map(|r| r.status()).map_err(|e| {
            // Without a connection it is the proxy that did not answer.
            let failed = describe(&e, if e.is_connect() { proxy } else { url });
            let refused = failed.cause.as_deref().is_some_and(|c| c.contains("tunnel"));
            if refused { Failed { cause: Some("UND_ERR_ABORTED: Proxy response !== 200 when HTTP Tunneling".into()), ..failed } } else { failed }
        })
    }
}

/// A request to an address that was checked before.
pub struct Pinned<'a> {
    pub url: &'a url::Url,
    pub address: std::net::SocketAddr,
    pub headers: Headers,
    /// With a body it is a POST.
    pub body: Option<Bytes>,
    /// Whether a proxy from the environment is used.
    pub env_proxy: bool,
}
impl Http {
    /// Leaves redirects to the caller.
    pub async fn fetch_pinned(&self, p: Pinned<'_>) -> Result<reqwest::Response, Failed> {
        let mut b = reqwest::Client::builder().user_agent(&self.agent).connect_timeout(CONNECT).redirect(reqwest::redirect::Policy::none()).no_proxy();
        for c in &self.extra_roots {
            b = b.add_root_certificate(c.clone());
        }
        b = match env_proxy(p.url.as_str()).filter(|_| p.env_proxy) {
            Some(proxy) => b.proxy(reqwest::Proxy::all(with_scheme(&proxy)).map_err(|e| Failed::new(e.to_string()))?),
            None => b.resolve(p.url.host_str().unwrap_or_default(), p.address),
        };
        let client = b.build().map_err(|e| Failed::new(e.to_string()))?;
        let r = match p.body {
            Some(body) => client.post(p.url.clone()).body(body),
            None => client.get(p.url.clone()),
        };
        r.headers(header_map(&p.headers)?).send().await.map_err(|e| describe(&e, p.url.as_str()))
    }
}

pub struct Call<'a> {
    pub method: reqwest::Method,
    pub url: &'a str,
    pub headers: Headers,
    pub body: Option<Bytes>,
    pub route: &'a Route,
    /// Do not reuse an idle connection.
    pub fresh: bool,
    pub redirects: Redirects,
}
/// What to do when the answer points somewhere else.
#[derive(Clone, Copy, PartialEq)]
pub enum Redirects {
    Follow,
    /// Such an answer is a failure.
    Fail,
    Return,
}
impl<'a> Call<'a> {
    pub fn post(url: &'a str, headers: Headers, body: impl Into<Bytes>, route: &'a Route) -> Self {
        Call { method: reqwest::Method::POST, url, headers, body: Some(body.into()), route, fresh: false, redirects: Redirects::Follow }
    }
    pub fn get(url: &'a str, headers: Headers, route: &'a Route) -> Self {
        Call { method: reqwest::Method::GET, url, headers, body: None, route, fresh: false, redirects: Redirects::Follow }
    }
}

/// Sets a header, replacing one of the same name in any case.
pub fn set(headers: &mut Headers, name: &str, value: impl Into<String>) {
    let value = value.into();
    match headers.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(name)) {
        Some(h) => h.1 = value,
        None => headers.push((name.to_owned(), value)),
    }
}
pub fn remove(headers: &mut Headers, name: &str) {
    headers.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
}
pub fn get<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_proxy_patterns() {
        let u = "https://api.example.com/v1";
        for (p, hit) in [("*", true), (".example.com", true), ("example.com", true), ("api.example.com", true), ("ample.com", false), ("", false), (" x , EXAMPLE.com", true)] {
            assert_eq!(bypasses(u, p), hit, "{p}");
        }
    }
}
