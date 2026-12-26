//! Exa checks its many options here already: `open-sse/handlers/search/exa.js`.

use super::*;

const TYPES: [&str; 6] = ["instant", "fast", "auto", "deep-lite", "deep", "deep-reasoning"];
const CATEGORIES: [&str; 6] = ["company", "people", "publication", "news", "personal site", "financial report"];
const SECTIONS: [&str; 7] = ["header", "navigation", "banner", "body", "sidebar", "footer", "metadata"];
const CONTENTS: [&str; 10] = ["text", "highlights", "summary", "context", "livecrawl", "livecrawlTimeout", "maxAgeHours", "subpages", "subpageTarget", "extras"];

type Checked<T = ()> = Result<T, String>;

/// Where a request says what it wants of Exa.
pub fn options(body: &Value) -> &Value {
    [body.g("exa_options"), body.g("exa")].into_iter().find(|v| v.t()).unwrap_or(body)
}

fn invalid<T>(name: &str, why: &str) -> Checked<T> {
    Err(format!("Exa {name}: {why}"))
}
fn is_blank(v: &Value) -> bool {
    js::trim(v.s()).is_empty()
}
fn one_of(v: &Value, all: &[&str]) -> bool {
    v.as_str().is_some_and(|s| all.contains(&s))
}
/// `optionalString(value, name, max)`
fn text<'a>(v: &'a Value, name: &str, most: usize) -> Checked<Option<&'a str>> {
    if v.is_null() {
        return Ok(None);
    }
    if is_blank(v) {
        return invalid(name, "must be a non-empty string");
    }
    if js::len(v.s()) > most { invalid(name, &format!("must be at most {most} characters")) } else { Ok(v.as_str()) }
}
fn integer(v: &Value, name: &str, low: i64, high: i64) -> Checked {
    let fits = v.num().is_some_and(|n| n.fract() == 0.0 && (low as f64..=high as f64).contains(&n));
    if fits { Ok(()) } else { invalid(name, &format!("must be an integer from {low} to {high}")) }
}
/// The same for an option that may be missing (`null` counts as a value).
fn integers(from: &Value, place: &str, names: &[&str], low: i64, high: i64) -> Checked {
    names.iter().filter(|k| from.has(k)).try_for_each(|k| integer(from.g(k), &format!("{place}.{k}"), low, high))
}
fn flag(v: &Value, name: &str) -> Checked<Option<bool>> {
    if v.is_null() || v.is_boolean() { Ok(v.as_bool()) } else { invalid(name, "must be boolean") }
}
fn domains<'a>(v: &'a Value, name: &str) -> Checked<&'a [Value]> {
    if v.is_null() || (v.is_array() && v.arr().len() <= 1200 && !v.arr().iter().any(is_blank)) {
        return Ok(v.arr());
    }
    invalid(name, "must be an array of up to 1200 non-empty strings")
}
fn texts(v: &Value, name: &str, most: usize, longest: usize) -> Checked {
    let fits = |x: &Value| !is_blank(x) && js::len(x.s()) <= longest;
    if v.is_null() || ((1..=most).contains(&v.arr().len()) && v.arr().iter().all(fits)) {
        return Ok(());
    }
    invalid(name, &format!("must contain 1-{most} non-empty strings"))
}
/// `validateOutputSchema(schema, name)`
fn schema(v: &Value, name: &str) -> Checked {
    fn visit(v: &Value, depth: usize, count: &mut usize, name: &str) -> Checked {
        if !v.is_object() {
            return Ok(());
        }
        if depth > 2 {
            return invalid(name, "nesting depth must be at most 2");
        }
        if let Some(fields) = v.g("properties").as_object() {
            *count += fields.len();
            if *count > 10 {
                return invalid(name, "supports at most 10 properties");
            }
            fields.values().try_for_each(|field| visit(field, depth + 1, count, name))?;
        }
        visit(v.g("items"), depth + 1, count, name)?;
        let required = v.g("required");
        if v.has("required") && !(required.is_array() && required.arr().iter().all(|k| k.is_string())) {
            return invalid(name, "required must be an array of strings");
        }
        Ok(())
    }
    if !v.is_object() {
        return invalid(name, "must be an object");
    }
    if !one_of(v.g("type"), &["text", "object"]) {
        return invalid(name, "type must be text or object");
    }
    visit(v, 0, &mut 0, name)
}

/// `contentContext(value, name)`
fn context(v: &Value, name: &str) -> Checked {
    if v.is_null() || v.is_boolean() {
        return Ok(());
    }
    if !v.objlike() { invalid(name, "must be boolean or object") } else { integers(v, name, &["maxCharacters"], 1, 10_000) }
}
fn page_text(v: &Value) -> Checked {
    let name = "contents.text";
    context(v, name)?;
    flag(v.g("includeHtmlTags"), "contents.text.includeHtmlTags")?;
    if v.has("verbosity") && !one_of(v.g("verbosity"), &["compact", "standard", "full"]) {
        return invalid("contents.text.verbosity", "is invalid");
    }
    for key in ["includeSections", "excludeSections"] {
        let list = v.g(key);
        if v.has(key) && !(list.is_array() && list.arr().iter().all(|s| one_of(s, &SECTIONS))) {
            return invalid(&format!("{name}.{key}"), "contains an invalid section");
        }
    }
    Ok(())
}
fn highlights(v: &Value) -> Checked {
    let name = "contents.highlights";
    if v.is_null() || v.is_boolean() {
        return Ok(());
    }
    if !v.objlike() {
        return invalid(name, "must be boolean or object");
    }
    text(v.g("query"), "contents.highlights.query", usize::MAX)?;
    integers(v, name, &["maxCharacters", "numSentences", "highlightsPerUrl"], 1, 10_000)
}
fn summary(v: &Value) -> Checked {
    if v.is_null() {
        return Ok(());
    }
    if !v.objlike() {
        return invalid("contents.summary", "must be an object");
    }
    text(v.g("query"), "contents.summary.query", usize::MAX)?;
    if v.has("schema") { schema(v.g("schema"), "contents.summary.schema") } else { Ok(()) }
}
/// `buildContents(options)`
fn contents(options: &Value) -> Checked<Value> {
    let mut out = obj! { "highlights": true };
    for (k, v) in options.g("contents").as_object().into_iter().flatten() {
        out.set(k, v.clone());
    }
    for k in CONTENTS {
        out.set_opt(k, options.opt(&format!("contents.{k}")).or(out.opt(k)).cloned());
    }
    let mut c = js::empty();
    CONTENTS.iter().for_each(|k| c.set_opt(k, out.opt(k).cloned()));
    page_text(c.g("text"))?;
    highlights(c.g("highlights"))?;
    summary(c.g("summary"))?;
    context(c.g("context"), "contents.context")?;
    if c.has("livecrawl") && !one_of(c.g("livecrawl"), &["never", "always", "fallback", "preferred"]) {
        return invalid("contents.livecrawl", "is invalid");
    }
    integers(&c, "contents", &["livecrawlTimeout"], 1, 90_000)?;
    integers(&c, "contents", &["maxAgeHours"], -1, 720)?;
    integers(&c, "contents", &["subpages"], 0, 100)?;
    let target = c.g("subpageTarget");
    if target.is_string() {
        text(target, "contents.subpageTarget", 100)?;
    } else {
        texts(target, "contents.subpageTarget", 100, 100)?;
    }
    if c.has("livecrawl") && c.has("maxAgeHours") {
        return invalid("contents", "livecrawl and maxAgeHours cannot be combined");
    }
    if c.has("extras") {
        if !c.g("extras").objlike() {
            return invalid("contents.extras", "must be an object");
        }
        integers(c.g("extras"), "contents.extras", &["links", "imageLinks", "richImageLinks", "richLinks", "codeBlocks"], 0, 1000)?;
    }
    Ok(c)
}

/// `buildExaBody(params)`
pub fn question(query: &str, kind: &Value, most: f64, request: &Value) -> Checked<Value> {
    let options = options(request);
    let (mut only, mut not) = (vec![], vec![]);
    for d in domains(request.g("domain_filter"), "domainFilter")? {
        match d.s().strip_prefix('-') {
            Some(d) => not.push(Value::from(d)),
            None => only.push(d.clone()),
        }
    }
    let usual = if one_of(kind, &["web", "news"]) { "auto".into() } else { kind.clone() };
    let mut b = obj! { "query": query, "type": js::nullish(options.g("type"), &usual).clone(), "numResults": js::nullish(options.g("numResults"), &js::n(most)).clone() };
    if (options.has("type") && !one_of(options.g("type"), &TYPES)) || !one_of(b.g("type"), &TYPES) {
        return invalid("type", "is invalid");
    }
    integer(b.g("numResults"), "numResults", 1, 100)?;
    if options.has("category") {
        let category = text(options.g("category"), "category", usize::MAX)?.ok_or("Cannot read properties of undefined (reading 'length')")?;
        if !CATEGORIES.contains(&category) && js::len(category) > 100 {
            return invalid("category", "is too long");
        }
        b.set("category", category);
    } else if kind == "news" {
        b.set("category", "news");
    }
    if options.has("userLocation") {
        let place = text(options.g("userLocation"), "userLocation", usize::MAX)?.unwrap_or("undefined");
        if place.len() != 2 || !place.chars().all(|c| c.is_ascii_alphabetic()) {
            return invalid("userLocation", "must be a two-letter ISO country code");
        }
        b.set("userLocation", place.to_uppercase());
    }
    for (key, filter) in [("includeDomains", only), ("excludeDomains", not)] {
        let filter = Value::from(filter);
        let list = domains(js::nullish(options.g(key), &filter), key)?;
        if !list.is_empty() {
            b.set(key, list.to_vec());
        }
    }
    for key in ["startPublishedDate", "endPublishedDate", "startCrawlDate", "endCrawlDate"] {
        if let Some(date) = text(options.g(key), key, usize::MAX)? {
            js::date_parse(date).ok_or_else(|| format!("Exa {key}: must be an ISO 8601 date"))?;
            b.set(key, date);
        }
    }
    if options.has("context") {
        context(options.g("context"), "context")?;
        b.set("context", options.g("context").clone());
    }
    if let Some(on) = flag(options.g("moderation"), "moderation")? {
        b.set("moderation", on);
    }
    let more = options.g("additionalQueries");
    texts(more, "additionalQueries", 10, usize::MAX)?;
    if !more.is_null() {
        if !b.g("type").s().starts_with("deep") {
            return invalid("additionalQueries", "requires a deep search type");
        }
        b.set("additionalQueries", more.clone());
    }
    for key in ["systemPrompt", "compliance"] {
        if let Some(v) = text(options.g(key), key, usize::MAX)? {
            b.set(key, v);
        }
    }
    let hipaa = b.g("compliance") == "hipaa";
    if b.has("compliance") && !hipaa {
        return invalid("compliance", "must be hipaa");
    }
    if options.has("outputSchema") {
        schema(options.g("outputSchema"), "outputSchema")?;
        b.set("outputSchema", options.g("outputSchema").clone());
    }
    if let Some(on) = flag(options.g("stream"), "stream")? {
        b.set("stream", on);
        if on && !b.has("outputSchema") {
            return invalid("stream", "requires outputSchema");
        }
    }
    b.set("contents", contents(options)?);
    if one_of(b.g("category"), &["company", "people"]) && ["excludeDomains", "startPublishedDate", "endPublishedDate"].iter().any(|k| b.has(k)) {
        return invalid("category", "does not support excludeDomains or publication dates");
    }
    let c = b.g("contents");
    if hipaa && (!one_of(b.g("type"), &["instant", "fast"]) || c.g("maxAgeHours").num() != Some(-1.0) || c.has("summary") || c.has("livecrawl")) {
        return invalid("compliance", "hipaa requires instant/fast, cache-only content, and no summary/livecrawl");
    }
    Ok(b)
}
