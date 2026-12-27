//! The dashboard's pages and their files. `next build` has already written most
//! pages; this hands them out with the rules of `src/dashboardGuard.js` and
//! `next.config.mjs`. Pages that Next builds for each request come from Node.

use crate::http::Headers;
use crate::reply::Reply;
use crate::state::{blocking, App};
use crate::{guard, log};
use axum::http::header::HeaderMap;
use axum::http::{Method, Uri};
use axum::response::Response;
use chrono::{DateTime, Utc};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;
use vr_core::js::{self, J, Value};
use vr_core::jsre;
use vr_core::re::JsRegex;
use vr_store::settings;

/// What Next has built, beside `custom-server.js`.
pub struct Pages {
    /// The finished pages, `.next/server/app`.
    made: PathBuf,
    /// Scripts, styles and fonts, `.next/static`.
    parts: PathBuf,
    public: PathBuf,
    /// Headers of `next.config.mjs` by path.
    headers: Vec<(JsRegex, Headers)>,
    /// Paths that Next knows but builds for each request.
    others: Vec<JsRegex>,
    /// What comes before the name in paths whose page was built without one, the
    /// longest first.
    nameless: Vec<String>,
    vary: String,
}

/// The kind of answer the page's own script asks for.
enum Form {
    Html,
    /// The whole page as React's data.
    Data,
    /// One part of it, asked for in advance.
    Part(String),
}

const PATHS_OF_NODE: [&str; 9] = ["/api", "/v1", "/v1beta", "/codex", "/responses", "/systemone", "/_next", "/404", "/500"];
/// Files the guard does not look at (the matcher of `src/proxy.js`).
const UNGUARDED: [&str; 7] = ["/_next/static", "/favicon.", "/providers/", "/icons/", "/i18n/", "/manifest.webmanifest", "/sw.js"];
/// With one of these, Next does something else.
const SPECIAL: [&str; 9] = [
    "range", "if-match", "if-unmodified-since", "next-action", "x-middleware-prefetch", "x-nextjs-data", "x-prerender-revalidate", "x-matched-path", "upgrade",
];
/// Stands for a name in those (`src/shared/constants/builtPages.js`).
const ANY_NAME: &str = "__any__";
const NEVER_KEPT: &str = "private, no-cache, no-store, max-age=0, must-revalidate";

impl Pages {
    /// `None` if there is no build beside this script, or none that is understood.
    pub fn find(script: &Path) -> Option<Pages> {
        let root = script.parent()?;
        let build = root.join(".next");
        let read = |name: &str| js::parse_bytes(&std::fs::read(build.join(name)).ok()?).ok();
        let (routes, made) = (read("routes-manifest.json")?, read("prerender-manifest.json")?);
        let pages = Self::of(root, &routes, &made);
        if pages.is_none() {
            log::err("[Gateway] the list of pages is not understood; Node answers for them");
        }
        pages
    }
    fn of(root: &Path, list: &Value, built: &Value) -> Option<Pages> {
        let regex = |v: &Value| JsRegex::try_new(v.g("regex").as_str()?, "").ok();
        let made = root.join(".next/server/app");
        let headers = list.g("headers").arr().iter().map(|rule| {
            let of = |h: &Value| Some((h.g("key").as_str()?.to_lowercase(), h.g("value").as_str()?.to_owned()));
            Some((regex(rule)?, rule.g("headers").arr().iter().map(of).collect::<Option<_>>()?))
        });
        let is_other = |page: &&Value| !made.join(format!("{}.meta", page.g("page").s().trim_start_matches('/'))).is_file();
        let mut nameless: Vec<String> = built.g("routes").as_object()?.keys().filter_map(|p| Some(p.strip_suffix(ANY_NAME)?.to_owned())).collect();
        nameless.sort_by_key(|p| std::cmp::Reverse(p.len()));
        let known = ["staticRoutes", "dynamicRoutes"].into_iter().flat_map(|name| list.g(name).arr());
        Some(Pages {
            parts: root.join(".next/static"),
            public: root.join("public"),
            headers: headers.collect::<Option<_>>()?,
            others: known.filter(is_other).map(regex).collect::<Option<_>>()?,
            nameless,
            vary: list.g("rsc").g("varyHeader").as_str()?.to_owned(),
            made,
        })
    }

    /// `None`: Node answers.
    pub async fn answer(&self, app: &App, method: &Method, uri: &Uri, sent: &HeaderMap) -> Option<Response> {
        let path = uri.path();
        let whole = method == Method::GET;
        if !(whole || method == Method::HEAD) || SPECIAL.iter().any(|h| sent.contains_key(*h)) {
            return None;
        }
        let is_file = path.starts_with("/_next/static/");
        if !is_file && PATHS_OF_NODE.iter().any(|p| path.strip_prefix(p).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))) {
            return None;
        }
        // Names Next has for itself.
        if !is_file && path.starts_with("/_") {
            return None;
        }
        // The usual spelling only.
        let usual = if is_file { jsre!(r"^(\/[\w.~()%@-]+)+$") } else { jsre!(r"^\/([\w.~-]+\/)*[\w.~-]*$") };
        if !usual.test(path) || path.split('/').any(|p| p == "." || p == "..") {
            return None;
        }
        if let Some(bare) = path.strip_suffix('/').filter(|p| !p.is_empty()) {
            return redirect(bare, uri.query());
        }
        let mut reply = self.find_answer(app, path, sent).await?;
        if let Some((_, own)) = self.headers.iter().rev().find(|(of, _)| of.test(path)).filter(|_| reply.header("cache-control") != NEVER_KEPT) {
            own.iter().for_each(|(k, v)| crate::http::set(&mut reply.headers, k, v));
        }
        if !reply.header("etag").is_empty() && is_fresh(sent, &reply) {
            reply.headers.retain(|(k, _)| !k.starts_with("content-"));
            (reply.status, reply.body) = (304, crate::reply::Body::Full(Default::default()));
        }
        let mut response = reply.into_response(Default::default());
        if !whole {
            let size = axum::body::HttpBody::size_hint(response.body()).exact();
            *response.body_mut() = Default::default();
            if let Some(size) = size {
                response.headers_mut().insert("content-length", size.into());
            }
        }
        Some(response)
    }
    async fn find_answer(&self, app: &App, path: &str, sent: &HeaderMap) -> Option<Reply> {
        if let Some(name) = path.strip_prefix("/_next/static/") {
            return match file(&self.parts, name).await? {
                Some(found) => Some(found),
                None => Some(Reply::full(404, pairs(&[("cache-control", NEVER_KEPT), ("content-type", "text/plain; charset=utf-8")]), "Not Found")),
            };
        }
        if !UNGUARDED.iter().any(|p| path.starts_with(p))
            && let Some(to) = blocking(|| sent_to(app, sent, path))?
        {
            return Some(Reply::full(307, pairs(&[("location", to)]), to));
        }
        let form = form(sent)?;
        if path != "/" && let Some(found) = file(&self.public, &path[1..]).await? {
            return Some(found);
        }
        if let Some(found) = self.page(path, &form, None).await {
            return Some(found);
        }
        // Other names look different on the page here and there.
        let is_usual = |name: &&str| jsre!(r"^[a-z\d-]+$").test(name);
        let named = self.nameless.iter().find_map(|p| Some((p, path.strip_prefix(p.as_str()).filter(is_usual)?)));
        if let Some((before, name)) = named {
            return self.page(&format!("{before}{ANY_NAME}"), &form, Some(name)).await;
        }
        if self.others.iter().any(|r| r.test(path)) {
            return None;
        }
        let mut lost = self.page("/_not-found", &form, None).await?;
        crate::http::set(&mut lost.headers, "cache-control", NEVER_KEPT);
        lost.status = 404;
        Some(lost)
    }
    /// A page that `next build` has finished, but for a name it did not know.
    async fn page(&self, path: &str, form: &Form, name: Option<&str>) -> Option<Reply> {
        let base = path.trim_start_matches('/');
        let read = |name: String| tokio::fs::read(self.made.join(name));
        let meta = js::parse_bytes(&read(format!("{base}.meta")).await.ok()?).ok()?;
        let own = |name: &str| meta.g("headers").g(name).as_str().map(|v| (name.to_owned(), v.to_owned()));
        let mut headers = pairs(&[("vary", &self.vary), ("x-nextjs-cache", "HIT"), ("cache-control", "s-maxage=31536000")]);
        if let Ok(body) = read(format!("{base}.body")).await {
            for (k, v) in ["cache-control", "content-type"].into_iter().filter_map(own) {
                crate::http::set(&mut headers, &k, v);
            }
            return Some(Reply::full(200, headers, body));
        }
        headers.extend(own("x-nextjs-prerender"));
        let (file, mime) = match form {
            Form::Html => (format!("{base}.html"), "text/html; charset=utf-8"),
            Form::Data => (format!("{base}.rsc"), "text/x-component"),
            Form::Part(part) => (format!("{base}.segments{part}.segment.rsc"), "text/x-component"),
        };
        if matches!(form, Form::Part(_)) {
            headers.push(("x-nextjs-postponed".into(), "2".into()));
        }
        let body = match (read(file).await, form) {
            (Ok(body), _) => body,
            (Err(_), Form::Part(_)) => return Some(Reply::full(204, headers, "")),
            _ => return None,
        };
        headers.push(("content-type".into(), mime.into()));
        let body = match name {
            Some(name) => String::from_utf8(body).ok()?.replace(ANY_NAME, name).into_bytes(),
            None => body,
        };
        let status = meta.opt("status").filter(|_| !matches!(form, Form::Part(_))).map_or(200.0, js::to_number) as u16;
        if !matches!(form, Form::Part(_)) {
            headers.extend(own("x-nextjs-stale-time"));
        }
        if matches!(form, Form::Html) {
            headers.extend(pairs(&[("x-powered-by", "Next.js"), ("etag", &mark_of(std::str::from_utf8(&body).ok()?))]));
        }
        Some(Reply::full(status, headers, body))
    }
}

fn pairs(list: &[(&str, &str)]) -> Headers {
    list.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}
fn text<'a>(sent: &'a HeaderMap, name: &str) -> &'a str {
    sent.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default()
}
/// `None`: a request that Next's own scripts do not make.
fn form(sent: &HeaderMap) -> Option<Form> {
    if !sent.contains_key("rsc") {
        return Some(Form::Html);
    }
    if text(sent, "rsc") != "1" {
        return None;
    }
    if !sent.contains_key("next-router-segment-prefetch") {
        return Some(Form::Data);
    }
    let part = text(sent, "next-router-segment-prefetch");
    let is_usual = text(sent, "next-router-prefetch") == "1" && jsre!(r"^(\/[\w!$-]+)+$").test(part);
    is_usual.then(|| Form::Part(part.to_owned()))
}

/// `proxy(request)` for pages: where somebody has to go instead. The outer
/// `None`: Node decides.
fn sent_to(app: &App, sent: &HeaderMap, path: &str) -> Option<Option<&'static str>> {
    let is_dashboard = path.starts_with("/dashboard");
    if !is_dashboard && !matches!(path, "/" | "/masuk" | "/login") {
        return Some(None);
    }
    if path == "/login" {
        return Some(Some("/masuk"));
    }
    let settings = settings::get(&app.db).ok()?;
    let is_known = || guard::session(app, sent).is_some() || settings.g("requireLogin") == &Value::Bool(false);
    if !is_dashboard {
        return Some(if is_known() { Some("/dashboard") } else { (path == "/").then_some("/masuk") });
    }
    let is_tunnel = settings.g("tunnelDashboardAccess") != &Value::Bool(true) && {
        let host = text(sent, "host").split(':').next().unwrap_or_default().to_lowercase();
        let of = |name: &str| match settings.g(name) {
            v if !v.t() => Some(String::new()),
            v => Some(url::Url::parse(v.as_str()?).ok()?.host_str().unwrap_or_default().to_lowercase()),
        };
        // An address that cannot be read ends the check.
        of("tunnelUrl").zip(of("tailscaleUrl")).is_some_and(|(a, b)| [a, b].iter().any(|h| !h.is_empty() && *h == host))
    };
    Some((is_tunnel || !is_known()).then_some("/masuk"))
}

/// Without the `/` at the end.
fn redirect(to: &str, query: Option<&str>) -> Option<Response> {
    if query.is_some_and(|q| !jsre!(r"^[\w=&.-]+$").test(q)) {
        return None;
    }
    let to = query.map_or(to.to_owned(), |q| format!("{to}?{q}"));
    let headers = pairs(&[("location", &to), ("refresh", &format!("0;url={to}"))]);
    Some(Reply::full(308, headers, to).into_response(Default::default()))
}

// ── files ───────────────────────────────────────────────────────────────────

/// Types the way Next's `send` names them.
fn mime(name: &str) -> Option<&'static str> {
    Some(match name.rsplit_once('.')?.1 {
        "js" => "application/javascript; charset=UTF-8",
        "css" => "text/css; charset=UTF-8",
        "json" => "application/json; charset=UTF-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "webp" => "image/webp",
        "woff2" => "font/woff2",
        _ => return None,
    })
}
/// A file below `root`; the outer `None`: Node decides.
async fn file(root: &Path, name: &str) -> Option<Option<Reply>> {
    let name = String::from_utf8(js::percent_decode(name)).ok()?;
    let name = Path::new(&name);
    if name.to_str()?.contains(['\\', '\0']) || !name.components().all(|c| matches!(c, Component::Normal(n) if !n.as_encoded_bytes().starts_with(b"."))) {
        return None;
    }
    let at = root.join(name);
    let Ok(about) = tokio::fs::metadata(&at).await else { return Some(None) };
    if !about.is_file() {
        return Some(None);
    }
    let (mime, body) = (mime(name.to_str()?)?, tokio::fs::read(&at).await.ok()?);
    // Rounded the way Node does.
    let ms = (about.modified().ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_nanos() + 500_000) / 1_000_000;
    let changed = DateTime::<Utc>::from_timestamp_millis(ms as i64)?.format("%a, %d %b %Y %H:%M:%S GMT").to_string();
    let mark = format!("W/\"{:x}-{ms:x}\"", body.len());
    let headers = [("accept-ranges", "bytes"), ("cache-control", "public, max-age=0"), ("last-modified", &changed), ("etag", &mark), ("content-type", mime)];
    Some(Some(Reply::full(200, pairs(&headers), body)))
}

/// `fresh(request.headers, response.headers)`: the client has it already.
fn is_fresh(sent: &HeaderMap, reply: &Reply) -> bool {
    let (since, marks) = (text(sent, "if-modified-since"), text(sent, "if-none-match"));
    if (since.is_empty() && marks.is_empty()) || jsre!(r"(?:^|,)\s*?no-cache\s*?(?:,|$)").test(text(sent, "cache-control")) {
        return false;
    }
    if !marks.is_empty() && marks != "*" {
        let bare = |m: &str| m.strip_prefix("W/").unwrap_or(m).to_owned();
        let own = reply.header("etag");
        if own.is_empty() || !marks.split(',').any(|m| bare(m.trim_matches(' ')) == bare(own)) {
            return false;
        }
    }
    let known = || Some(js::date_parse(reply.header("last-modified"))? <= js::date_parse(since)?);
    since.is_empty() || known() == Some(true)
}

/// `generateETag(payload)` of Next: FNV-1a with 52 bits over UTF-16 units.
fn mark_of(text: &str) -> String {
    let (mut v0, mut v1, mut v2, mut v3) = (0x2325_u64, 0x8422_u64, 0x9ce4_u64, 0xcbf2_u64);
    let mut size = 0;
    for unit in text.encode_utf16() {
        size += 1;
        v0 ^= u64::from(unit);
        let t0 = v0 * 435;
        let t1 = v1 * 435 + (t0 >> 16);
        let t2 = v2 * 435 + (v0 << 8) + (t1 >> 16);
        let t3 = v3 * 435 + (v1 << 8) + (t2 >> 16);
        (v0, v1, v2, v3) = (t0 & 0xffff, t1 & 0xffff, t2 & 0xffff, t3 & 0xffff);
    }
    let sum = ((v3 & 15) << 48) + (v2 << 32) + (v1 << 16) + (v0 ^ (v3 >> 4));
    format!("\"{}{}\"", base36(sum), base36(size))
}
fn base36(mut n: u64) -> String {
    let mut digits = vec![];
    loop {
        digits.push(char::from_digit((n % 36) as u32, 36).unwrap_or('0'));
        n /= 36;
        if n == 0 {
            return digits.iter().rev().collect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_are_those_of_next() {
        // require("next/dist/server/lib/etag").generateETag(…)
        assert_eq!(mark_of(""), "\"78p3gz236i0\"");
        assert_eq!(mark_of("halo é 🌏"), "\"eiujo7uo3z9\"");
    }
    #[tokio::test]
    async fn files_stay_below_their_folder() {
        let root = std::env::temp_dir();
        for name in ["../etc/passwd.js", "..%2Fx.js", "%2e%2e/x.js", "a/../b.js", "%2Fetc/x.js", "a%5C..%5Cb.js", "a%00.js", ".env.js"] {
            assert!(file(&root, name).await.is_none(), "{name}");
        }
        assert!(file(&root, "tak/ada.js").await.is_some_and(|f| f.is_none()));
    }
}
