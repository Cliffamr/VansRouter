//! What JavaScript's `Intl` does: names of languages and regions in English,
//! and the order people expect names in.

use crate::js::{Value, J};
use crate::tables::NAMES;
use icu_collator::options::CollatorOptions;
use icu_collator::{Collator, CollatorBorrowed};
use std::cmp::Ordering;
use std::sync::LazyLock;

static ORDER: LazyLock<CollatorBorrowed<'static>> = LazyLock::new(|| Collator::try_new(Default::default(), CollatorOptions::default()).expect("the order of the root language"));
/// `a.localeCompare(b)`
pub fn compare(a: &str, b: &str) -> Ordering {
    ORDER.compare(a, b)
}

fn is(part: &str, sizes: &[usize], kind: fn(&u8) -> bool) -> bool {
    sizes.contains(&part.len()) && part.bytes().all(|b| kind(&b))
}
fn titled(part: &str) -> String {
    part[..1].to_uppercase() + &part[1..].to_lowercase()
}
/// `new Intl.DisplayNames(["en"], { type: "language" }).of(code)`, and the code
/// itself where that throws.
pub fn language(code: &str) -> String {
    let known = |table: &str, key: &str| NAMES.g(table).g(key).as_str().map(str::to_owned);
    let mut parts = code.split('-').peekable();
    let language = parts.next().unwrap_or_default();
    if !is(language, &[2, 3, 5, 6, 7, 8], u8::is_ascii_alphabetic) {
        return code.to_owned();
    }
    let script = parts.next_if(|p| is(p, &[4], u8::is_ascii_alphabetic)).map(titled);
    let region = parts.next_if(|p| is(p, &[2], u8::is_ascii_alphabetic) || is(p, &[3], u8::is_ascii_digit)).map(str::to_uppercase);
    if parts.next().is_some() {
        return code.to_owned();
    }
    let region = region.map(|r| known("aliases", &r).unwrap_or(r));
    let language = language.to_lowercase();
    // Names of their own have only those with one more part.
    let own = match (&script, &region) {
        (Some(part), None) | (None, Some(part)) => known("own", &format!("{language}-{part}")),
        _ => None,
    };
    if let Some(name) = own {
        return name;
    }
    let name = known("languages", &language).unwrap_or(language);
    let inside = |s: String| s.replace('(', "[").replace(')', "]");
    let named = |(table, part): (&str, Option<String>)| part.map(|p| inside(known(table, &p).unwrap_or(p)));
    let rest: Vec<String> = ["scripts", "regions"].into_iter().zip([script, region]).filter_map(named).collect();
    if rest.is_empty() { name } else { format!("{} ({})", inside(name), rest.join(", ")) }
}
/// `new Intl.DisplayNames(["en"], { type: "region" }).of(code)`, and the code
/// itself where that throws.
pub fn region(code: &str) -> String {
    let known: &Value = NAMES.g("regions").g(code);
    known.as_str().unwrap_or(code).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for (code, name) in [
            ("en", "English"), ("EN", "English"), ("en-us", "American English"), ("zh-CN", "Chinese (China)"), ("zh-HK", "Chinese (Hong Kong SAR China)"), ("zh-hans", "Simplified Chinese"), ("sr-Latn", "Serbian (Latin)"),
            ("iw", "Hebrew"), ("multi", "multi"), ("Custom", "custom"), ("en_US", "en_US"), ("", ""), ("x", "x"), ("und", "root"), ("xx", "xx"), ("en-UK", "British English"), ("my-MM", "Burmese (Myanmar [Burma])"),
            ("zh-Hans-CN", "Chinese (Simplified, China)"), ("sr-Latn-RS", "Serbian (Latin, Serbia)"), ("en-Latn-US", "English (Latin, United States)"), ("es-419", "Latin American Spanish"),
        ] {
            assert_eq!(language(code), name, "{code}");
        }
        for (code, name) in [("US", "United States"), ("us", "us"), ("en", "en"), ("419", "Latin America"), ("", "")] {
            assert_eq!(region(code), name, "{code}");
        }
    }
    #[test]
    fn order() {
        let mut all = ["b", "A", "a", "B", "é", "e", "z", "Ä", "_", "1", "-", " ", "中", "丁", "10", "9", "a-b", "ab", "a b"];
        all.sort_by(|a, b| compare(a, b));
        assert_eq!(all, [" ", "_", "-", "1", "10", "9", "a", "A", "Ä", "a b", "a-b", "ab", "b", "B", "e", "é", "z", "丁", "中"]);
    }
}
