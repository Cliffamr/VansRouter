//! JavaScript regular expressions.
//!
//! Patterns are written exactly as in the JS source (`jsre!(r"foo.*bar", "i")`)
//! and translated once: `.` stops at every JS line terminator, `\d \w \b` are
//! ASCII, `\s` is the ECMAScript set. Patterns with look-around or
//! back-references run on `fancy-regex`.

use fancy_regex::Regex as Fancy;
use regex::Regex as Fast;
use std::borrow::Cow;

pub enum JsRegex {
    Fast(Fast),
    Fancy(Box<Fancy>),
}

/// One match: byte offsets plus capture groups.
#[derive(Debug, Clone)]
pub struct Match {
    pub start: usize,
    pub end: usize,
    pub groups: Vec<Option<(usize, usize)>>,
}
impl Match {
    /// `match[i]`, `""` when the group did not participate.
    pub fn get<'t>(&self, text: &'t str, i: usize) -> &'t str {
        self.opt(text, i).unwrap_or("")
    }
    pub fn opt<'t>(&self, text: &'t str, i: usize) -> Option<&'t str> {
        self.groups.get(i).copied().flatten().map(|(a, b)| &text[a..b])
    }
}

const SPACE: &str = r"\t\n\x0B\x0C\r \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";
const NON_SPACE: &str = r"[^\t\n\x0B\x0C\r \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}]";

/// Returns the translated pattern and whether it needs look-around support.
fn translate(src: &str, dot_all: bool) -> (String, bool) {
    let c: Vec<char> = src.chars().collect();
    let (mut out, mut fancy, mut i, mut class) = (String::new(), false, 0, false);
    while i < c.len() {
        let ch = c[i];
        match ch {
            '\\' => {
                i += 1;
                let e = c[i];
                match e {
                    'd' => out.push_str(if class { "0-9" } else { "[0-9]" }),
                    'D' => out.push_str("[^0-9]"),
                    'w' => out.push_str(if class { "A-Za-z0-9_" } else { "[A-Za-z0-9_]" }),
                    'W' => out.push_str("[^A-Za-z0-9_]"),
                    's' if class => out.push_str(SPACE),
                    's' => {
                        out.push('[');
                        out.push_str(SPACE);
                        out.push(']');
                    }
                    'S' => out.push_str(NON_SPACE),
                    'b' if class => out.push_str(r"\x08"),
                    'b' => out.push_str(r"(?-u:\b)"),
                    'B' => out.push_str(r"(?-u:\B)"),
                    '0' => out.push_str(r"\x00"),
                    '1'..='9' if !class => {
                        fancy = true;
                        out.push('\\');
                        out.push(e);
                    }
                    'k' => {
                        fancy = true;
                        out.push_str(r"\k");
                    }
                    'u' if c.get(i + 1) == Some(&'{') => {
                        while c[i] != '}' {
                            out.push_str(if c[i] == 'u' { r"\u" } else { "" });
                            if c[i] != 'u' {
                                out.push(c[i]);
                            }
                            i += 1;
                        }
                        out.push('}');
                    }
                    'u' => {
                        let hex: String = c[i + 1..i + 5].iter().collect();
                        out.push_str(&format!(r"\u{{{hex}}}"));
                        i += 4;
                    }
                    'n' | 'r' | 't' | 'f' | 'v' | 'x' | 'p' | 'P' => {
                        out.push('\\');
                        out.push(e);
                    }
                    _ if e.is_ascii_alphanumeric() || !e.is_ascii() => out.push(e),
                    _ => {
                        out.push('\\');
                        out.push(e);
                    }
                }
            }
            '[' if !class => {
                class = true;
                // `[^]` matches anything, `[]` nothing.
                if c.get(i + 1) == Some(&'^') && c.get(i + 2) == Some(&']') {
                    out.push_str(r"[\s\S]");
                    i += 2;
                    class = false;
                } else {
                    out.push('[');
                    if c.get(i + 1) == Some(&'^') {
                        out.push('^');
                        i += 1;
                    }
                }
            }
            ']' if class => {
                class = false;
                out.push(']');
            }
            // Rust gives these a meaning inside classes, JS does not.
            '[' | '&' | '~' if class => {
                out.push('\\');
                out.push(ch);
            }
            '.' if !class && !dot_all => out.push_str(r"[^\n\r\u{2028}\u{2029}]"),
            '(' if !class && c.get(i + 1) == Some(&'?') => {
                let look = matches!(c.get(i + 2), Some('=' | '!')) || (c.get(i + 2) == Some(&'<') && matches!(c.get(i + 3), Some('=' | '!')));
                fancy |= look;
                out.push('(');
            }
            // A literal brace is only special when it is a quantifier.
            '{' if !class && !is_quantifier(&c[i..]) => out.push_str(r"\{"),
            '{' if !class => {
                while c[i] != '}' {
                    out.push(c[i]);
                    i += 1;
                }
                out.push('}');
            }
            '}' if !class => out.push_str(r"\}"),
            _ => out.push(ch),
        }
        i += 1;
    }
    (out, fancy)
}
fn is_quantifier(c: &[char]) -> bool {
    let body: String = c[1..].iter().take_while(|&&x| x != '}').collect();
    c.len() > body.chars().count() + 1
        && !body.is_empty()
        && body.starts_with(|x: char| x.is_ascii_digit())
        && body.chars().all(|x| x.is_ascii_digit() || x == ',')
}

impl JsRegex {
    /// `new RegExp(src, flags)`
    pub fn new(src: &str, flags: &str) -> Self {
        Self::try_new(src, flags).unwrap_or_else(|e| panic!("bad regex /{src}/{flags}: {e}"))
    }
    pub fn try_new(src: &str, flags: &str) -> Result<Self, String> {
        let (body, fancy) = translate(src, flags.contains('s'));
        let mut f = String::new();
        // In multi-line mode `^` and `$` also stop at `\r` ("R").
        for (js, rs) in [('i', "i"), ('m', if fancy { "m" } else { "mR" }), ('s', "s")] {
            if flags.contains(js) {
                f.push_str(rs);
            }
        }
        let full = if f.is_empty() { body } else { format!("(?{f}){body}") };
        if fancy {
            Fancy::new(&full).map(|r| Self::Fancy(Box::new(r))).map_err(|e| e.to_string())
        } else {
            Fast::new(&full).map(Self::Fast).map_err(|e| e.to_string())
        }
    }
    /// `re.test(text)`
    pub fn test(&self, t: &str) -> bool {
        match self {
            Self::Fast(r) => r.is_match(t),
            Self::Fancy(r) => r.is_match(t).unwrap_or(false),
        }
    }
    /// `text.search(re)` as a byte offset.
    pub fn find(&self, t: &str) -> Option<(usize, usize)> {
        match self {
            Self::Fast(r) => r.find(t).map(|m| (m.start(), m.end())),
            Self::Fancy(r) => r.find(t).ok().flatten().map(|m| (m.start(), m.end())),
        }
    }
    /// `re.exec(text)`
    pub fn exec(&self, t: &str) -> Option<Match> {
        self.exec_at(t, 0)
    }
    pub fn exec_at(&self, t: &str, pos: usize) -> Option<Match> {
        if pos > t.len() {
            return None;
        }
        let groups: Vec<Option<(usize, usize)>> = match self {
            Self::Fast(r) => r.captures_at(t, pos)?.iter().map(|g| g.map(|m| (m.start(), m.end()))).collect(),
            Self::Fancy(r) => r.captures_from_pos(t, pos).ok()??.iter().map(|g| g.map(|m| (m.start(), m.end()))).collect(),
        };
        let (start, end) = groups[0]?;
        Some(Match { start, end, groups })
    }
    /// `[...text.matchAll(re)]`
    pub fn match_all(&self, t: &str) -> Vec<Match> {
        let mut out = Vec::new();
        let mut pos = 0;
        while let Some(m) = self.exec_at(t, pos) {
            pos = if m.end == m.start { next_char(t, m.end) } else { m.end };
            let done = m.end == m.start && m.end >= t.len();
            out.push(m);
            if done || pos > t.len() {
                break;
            }
        }
        out
    }
    fn splice(t: &str, ms: &[Match], mut f: impl FnMut(&Match, &mut String)) -> String {
        let mut out = String::with_capacity(t.len());
        let mut last = 0;
        for m in ms {
            out.push_str(&t[last..m.start]);
            f(m, &mut out);
            last = m.end;
        }
        out.push_str(&t[last..]);
        out
    }
    /// `text.replace(re, tpl)` with the `g` flag; `$1`, `$&` and `$$` work.
    pub fn replace_all<'t>(&self, t: &'t str, tpl: &str) -> Cow<'t, str> {
        let ms = self.match_all(t);
        if ms.is_empty() {
            return t.into();
        }
        Self::splice(t, &ms, |m, out| expand(t, m, tpl, out)).into()
    }
    /// `text.replace(re, tpl)` without the `g` flag.
    pub fn replace<'t>(&self, t: &'t str, tpl: &str) -> Cow<'t, str> {
        match self.exec(t) {
            None => t.into(),
            Some(m) => Self::splice(t, &[m], |m, out| expand(t, m, tpl, out)).into(),
        }
    }
    /// `text.replace(re, fn)` with the `g` flag.
    pub fn replace_all_fn(&self, t: &str, mut f: impl FnMut(&Match) -> String) -> String {
        let ms = self.match_all(t);
        Self::splice(t, &ms, |m, out| out.push_str(&f(m)))
    }
    pub fn replace_fn(&self, t: &str, mut f: impl FnMut(&Match) -> String) -> String {
        match self.exec(t) {
            None => t.to_string(),
            Some(m) => Self::splice(t, &[m], |m, out| out.push_str(&f(m))),
        }
    }
    /// `text.split(re)` (capture groups are not spliced in).
    pub fn split<'t>(&self, t: &'t str) -> Vec<&'t str> {
        let mut out = Vec::new();
        let mut last = 0;
        for m in self.match_all(t) {
            if m.end == m.start && (m.start == 0 || m.start >= t.len()) {
                continue;
            }
            out.push(&t[last..m.start]);
            last = m.end;
        }
        out.push(&t[last..]);
        out
    }
}
fn next_char(t: &str, i: usize) -> usize {
    t[i..].chars().next().map_or(i + 1, |c| i + c.len_utf8())
}
fn expand(t: &str, m: &Match, tpl: &str, out: &mut String) {
    let b = tpl.as_bytes();
    let mut i = 0;
    let mut from = 0;
    while i < b.len() {
        if b[i] != b'$' || i + 1 >= b.len() {
            i += 1;
            continue;
        }
        let n = b[i + 1];
        let (text, used): (Option<&str>, usize) = match n {
            b'$' => (Some("$"), 2),
            b'&' => (Some(&t[m.start..m.end]), 2),
            b'`' => (Some(&t[..m.start]), 2),
            b'\'' => (Some(&t[m.end..]), 2),
            b'0'..=b'9' => {
                let two = b.get(i + 2).filter(|d| d.is_ascii_digit()).map(|d| ((n - b'0') * 10 + (d - b'0')) as usize);
                match two.filter(|&k| k >= 1 && k < m.groups.len()) {
                    Some(k) => (Some(m.get(t, k)), 3),
                    None => {
                        let k = (n - b'0') as usize;
                        if k >= 1 && k < m.groups.len() { (Some(m.get(t, k)), 2) } else { (None, 1) }
                    }
                }
            }
            _ => (None, 1),
        };
        if let Some(s) = text {
            out.push_str(&tpl[from..i]);
            out.push_str(s);
            from = i + used;
        }
        i += used;
    }
    out.push_str(&tpl[from..]);
}

/// `jsre!(r"pattern", "gi")` → `&'static JsRegex`, compiled on first use.
#[macro_export]
macro_rules! jsre {
    ($p:expr) => {
        $crate::jsre!($p, "")
    };
    ($p:expr, $f:expr) => {{
        static R: std::sync::LazyLock<$crate::re::JsRegex> = std::sync::LazyLock::new(|| $crate::re::JsRegex::new($p, $f));
        &*R
    }};
}
