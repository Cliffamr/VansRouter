//! Port of `translator/concerns/{prefetch,image}.js`: pictures given as links
//! are fetched for providers that only take them inline.

use crate::http::{Failed, Headers, Http, Pinned};
use bytes::Bytes;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;
use vr_core::js::{self, J, JMut, Value};
use vr_core::jsre;
use vr_core::obj;
use vr_translate::concerns::parse_data_uri;

const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);
const OMITTED: &str = "[image omitted: the image could not be inlined for this model]";
const BLOCKED_HOSTS: [&str; 6] = ["localhost", "127.0.0.1", "0.0.0.0", "::1", "169.254.169.254", "metadata.google.internal"];

// ── fetching ────────────────────────────────────────────────────────────────

fn is_private(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            matches!(a, 10 | 127 | 0)
                || (a == 172 && (16..=31).contains(&b))
                || (a == 192 && b == 168)
                || (a == 169 && b == 254)
                || (a == 100 && (64..=127).contains(&b))
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            v6.is_loopback() || v6.is_unspecified() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
        }
    }
}
/// The address to connect to; `None` when any of the host's addresses is refused.
async fn address_of(url: &url::Url, refused: fn(IpAddr) -> bool) -> Option<SocketAddr> {
    let host = url.host_str()?.trim_matches(['[', ']']);
    let all: Vec<SocketAddr> = tokio::net::lookup_host((host, url.port_or_known_default()?)).await.ok()?.collect();
    if all.iter().any(|a| refused(a.ip())) { None } else { all.first().copied() }
}
/// `isBlockedIpv4(host)` and `isBlockedIpv6(host)`
fn is_internal(ip: &str) -> bool {
    let ip = ip.trim_matches(['[', ']']).to_lowercase();
    let v4 = ip.strip_prefix("::ffff:").unwrap_or(&ip).parse::<Ipv4Addr>();
    match v4.map(|v| v.octets()) {
        Ok([a, b, ..]) => matches!(a, 0 | 10 | 127 | 224..) || matches!((a, b), (169, 254) | (172, 16..=31) | (192, 168) | (100, 64..=127)),
        Err(_) => matches!(ip.as_str(), "::" | "::1") || (ip.contains(':') && ["::ffff:", "fe80:", "fc", "fd"].iter().any(|p| ip.starts_with(p))),
    }
}
/// `assertPublicUrl(url)`: the address of a server on the internet, or why this
/// is none.
pub async fn public_address(url: &url::Url) -> Result<SocketAddr, &'static str> {
    let host = url.host_str().unwrap_or("").to_lowercase();
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some_and(|p| !p.is_empty()) {
        return Err("Blocked URL: unsupported target");
    }
    if ["localhost", "ip6-localhost", "ip6-loopback"].contains(&host.as_str()) || [".internal", ".local", ".localhost"].iter().any(|s| host.ends_with(s)) {
        return Err("Blocked URL: internal host");
    }
    if is_internal(&host) {
        return Err("Blocked URL: private IP");
    }
    // Node looks for `[2001:db8::1]` by this name, which is none.
    let known = if host.starts_with('[') { None } else { tokio::net::lookup_host((host.as_str(), url.port_or_known_default().unwrap_or(0))).await.ok() };
    let all: Vec<SocketAddr> = known.ok_or("Blocked URL: DNS lookup failed")?.collect();
    match all.first() {
        Some(first) if !all.iter().any(|a| is_internal(&a.ip().to_string())) => Ok(*first),
        _ => Err("Blocked URL: private IP"),
    }
}
/// `guardedFetch(url, …)`: only from servers on the internet, and by no other
/// way. Unlike Node's it checks the servers a redirect leads to as well.
pub async fn guarded_fetch(http: &Http, url: &str, mut headers: Headers, mut body: Option<Bytes>) -> Result<reqwest::Response, Failed> {
    let mut url = url::Url::parse(url).map_err(|_| Failed::new("Invalid URL"))?;
    for _ in 0..=20 {
        let address = public_address(&url).await.map_err(Failed::new)?;
        let answer = http.fetch_pinned(Pinned { url: &url, address, headers: headers.clone(), body: body.clone(), env_proxy: false }).await?;
        let status = answer.status().as_u16();
        let Some(place) = answer.headers().get("location").filter(|_| matches!(status, 301..=303 | 307 | 308)) else { return Ok(answer) };
        let next = place.to_str().ok().and_then(|p| url.join(p).ok()).ok_or_else(|| Failed::new("fetch failed"))?;
        if body.is_some() && status <= 303 {
            body = None;
            headers.retain(|(k, _)| !k.starts_with("content-"));
        }
        if next.origin() != url.origin() {
            headers.retain(|(k, _)| !matches!(k.as_str(), "authorization" | "proxy-authorization" | "cookie"));
        }
        url = next;
    }
    Err(Failed { message: "fetch failed".into(), cause: Some("redirect count exceeded".into()) })
}
fn image_type(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0x89, 0x50, 0x4e, 0x47]) {
        Some("image/png")
    } else if b.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if b.starts_with(b"GIF8") {
        Some("image/gif")
    } else if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else if b.starts_with(b"BM") {
        Some("image/bmp")
    } else {
        None
    }
}
pub async fn fetch_image(http: &Http, link: &str) -> Option<(&'static str, String)> {
    let url = url::Url::parse(link).ok()?;
    if BLOCKED_HOSTS.contains(&url.host_str()?.trim_matches(['[', ']']).to_lowercase().as_str()) {
        return None;
    }
    let address = address_of(&url, is_private).await?;
    let load = async {
        let mut r = http.fetch_pinned(Pinned { url: &url, address, headers: vec![], body: None, env_proxy: true }).await.ok()?;
        if !r.status().is_success() {
            return None;
        }
        let mut all = Vec::new();
        while let Some(chunk) = r.chunk().await.ok()? {
            all.extend_from_slice(&chunk);
            if all.len() > MAX_IMAGE_BYTES {
                return None;
            }
        }
        Some((image_type(&all)?, js::b64(&all)))
    };
    tokio::time::timeout(TIMEOUT, load).await.ok()?
}

// ── references inside a request ─────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    OpenAi,
    Responses,
    Claude,
    Gemini,
}
/// Picture parts of the request, in order.
fn each_part<'a>(body: &'a mut Value, source: &str) -> Vec<(Shape, &'a mut Value)> {
    let (shape, list) = match source {
        "claude" => (Shape::Claude, body.gm("messages")),
        "gemini" | "gemini-cli" | "vertex" => (Shape::Gemini, body.gm("contents")),
        "antigravity" => (Shape::Gemini, body.gm("request").and_then(|r| r.gm("contents"))),
        "openai-responses" => (Shape::Responses, body.gm("input")),
        _ => (Shape::OpenAi, body.gm("messages")),
    };
    let is_picture = move |p: &Value| match shape {
        Shape::OpenAi => p.g("type") == "image_url",
        Shape::Responses => p.g("type") == "input_image",
        Shape::Claude => p.g("type") == "image" && p.g("source").g("type") == "url",
        Shape::Gemini => p.g("fileData").g("fileUri").is_string(),
    };
    let key = if shape == Shape::Gemini { "parts" } else { "content" };
    list.and_then(|l| l.arr_mut())
        .into_iter()
        .flatten()
        .filter_map(|m| m.gm(key).and_then(|c| c.arr_mut()))
        .flatten()
        .filter(|p| is_picture(p))
        .map(|p| (shape, p))
        .collect()
}
fn link_of(shape: Shape, part: &Value) -> Option<String> {
    let v = match shape {
        Shape::Claude => part.g("source").g("url"),
        Shape::Gemini => part.g("fileData").g("fileUri"),
        _ if part.g("image_url").is_string() => part.g("image_url"),
        _ => part.g("image_url").g("url"),
    };
    v.as_str().map(str::to_owned)
}
fn inline(shape: Shape, part: &mut Value, mime: &str, data: &str) {
    let uri = || format!("data:{mime};base64,{data}");
    match shape {
        Shape::Claude => part.set("source", obj! { "type": "base64", "media_type": mime, "data": data }),
        Shape::Gemini => {
            part.del("fileData");
            part.set("inlineData", obj! { "mimeType": mime, "data": data });
        }
        _ if part.g("image_url").is_string() => part.set("image_url", uri()),
        _ => {
            if let Some(link) = part.gm("image_url") {
                link.set("url", uri());
            }
        }
    }
}
fn omit(shape: Shape, part: &mut Value) {
    if shape == Shape::Gemini {
        part.del("fileData");
        part.set("text", OMITTED);
        return;
    }
    part.set("type", if shape == Shape::Responses { "input_text" } else { "text" });
    part.set("text", OMITTED);
    for key in ["image_url", "source", "detail"] {
        let ours = match key {
            "image_url" => shape != Shape::Claude,
            "source" => shape == Shape::Claude,
            _ => shape == Shape::Responses,
        };
        if ours {
            part.del(key);
        }
    }
}
/// A picture pasted as bare base64, without `data:`.
fn bare_base64(link: &str) -> Option<(&'static str, String)> {
    let compact: String = link.chars().filter(|c| !js::is_js_space(*c)).collect();
    if compact.len() < 64 || !compact.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')) {
        return None;
    }
    let mime = [("iVBORw0KGgo", "image/png"), ("/9j/", "image/jpeg"), ("R0lGOD", "image/gif"), ("UklGR", "image/webp")];
    mime.iter().find(|(prefix, _)| compact.starts_with(prefix)).map(|(_, m)| (*m, compact.clone()))
}

enum Plan {
    Keep,
    Inline(String, String),
    Omit(&'static str),
}
async fn plan(http: &Http, link: Option<String>, target: &str, fetch: bool) -> Plan {
    let link = link.unwrap_or_default();
    if let Some((mime, data)) = parse_data_uri(&link) {
        if !jsre!(r"^image\/", "i").test(mime) {
            return Plan::Omit("not-an-image");
        }
        let compact: String = data.chars().filter(|c| !js::is_js_space(*c)).collect();
        return if compact.is_empty() {
            Plan::Omit("empty-data-uri")
        } else if compact != data {
            Plan::Inline(mime.to_owned(), compact)
        } else {
            Plan::Keep
        };
    }
    if link.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("data:")) {
        return Plan::Omit("invalid-data-uri");
    }
    if let Some((mime, data)) = bare_base64(&link) {
        return Plan::Inline(mime.to_owned(), data);
    }
    if link.starts_with("gs://") {
        let gemini = matches!(target, "gemini" | "gemini-cli" | "vertex" | "antigravity");
        return if gemini { Plan::Keep } else { Plan::Omit("unsupported-uri") };
    }
    let remote = jsre!(r"^https?:\/\/", "i").test(&link) && url::Url::parse(&link).is_ok_and(|u| u.host_str().is_some_and(|h| !h.is_empty()));
    if !remote {
        return Plan::Omit("invalid-url");
    }
    if !fetch {
        return Plan::Keep;
    }
    match fetch_image(http, &link).await {
        Some((mime, data)) => Plan::Inline(mime.to_owned(), data),
        None => Plan::Omit("fetch-failed"),
    }
}

/// `prefetchRemoteImages(body, source, target, { force, onDrop })`: how many
/// pictures were rewritten.
pub async fn prefetch(http: &Http, body: &mut Value, source: &str, target: &str, force: bool, mut dropped: impl FnMut(&str)) -> usize {
    let fetch = force || matches!(target, "gemini" | "gemini-cli" | "vertex" | "antigravity" | "ollama" | "kiro" | "commandcode");
    let mut parts = each_part(body, source);
    if parts.is_empty() {
        return 0;
    }
    let links: Vec<Option<String>> = parts.iter().map(|(shape, p)| link_of(*shape, p)).collect();
    let plans = futures_util::future::join_all(links.into_iter().map(|l| plan(http, l, target, fetch))).await;
    let mut changed = 0;
    for ((shape, part), plan) in parts.iter_mut().zip(plans) {
        match plan {
            Plan::Keep => {}
            Plan::Inline(mime, data) => {
                inline(*shape, part, &mime, &data);
                changed += 1;
            }
            Plan::Omit(why) => {
                omit(*shape, part);
                dropped(why);
            }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn private_addresses() {
        for ip in ["10.1.2.3", "127.0.0.1", "0.0.0.0", "172.16.0.1", "192.168.1.1", "169.254.169.254", "100.64.0.1", "::1", "::", "fd00::1", "fe80::1", "::ffff:10.0.0.1"] {
            assert!(is_private(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "172.32.0.1", "100.128.0.1", "2606:4700::1111"] {
            assert!(!is_private(ip.parse().unwrap()), "{ip}");
        }
    }

    #[tokio::test]
    async fn repairs_and_drops_pictures() {
        let http = Http::default();
        let mut body = json!({ "messages": [{ "role": "user", "content": [
            { "type": "text", "text": "x" },
            { "type": "image_url", "image_url": { "url": "data:image/png;base64,AA\nBB" } },
            { "type": "image_url", "image_url": "ftp://x/y.png" },
            { "type": "image_url", "image_url": { "url": "http://127.0.0.1/a.png" } },
            { "type": "image_url", "image_url": { "url": "gs://bucket/a.png" } },
        ] }] });
        let mut why = vec![];
        let n = prefetch(&http, &mut body, "openai", "gemini", false, |r| why.push(r.to_owned())).await;
        assert_eq!((n, why), (1, vec!["invalid-url".to_owned(), "fetch-failed".into()]));
        let parts = body.g("messages").at(0).g("content");
        assert_eq!(parts.at(1).g("image_url").g("url"), "data:image/png;base64,AABB");
        assert_eq!(parts.at(2), &json!({ "type": "text", "text": OMITTED }));
        assert_eq!(parts.at(4).g("image_url").g("url"), "gs://bucket/a.png");
    }
}
