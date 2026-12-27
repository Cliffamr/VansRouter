//! JavaScript value semantics on top of `serde_json::Value`.
//!
//! The JS engine works on plain objects, so the port keeps the same dynamic
//! shape. Everything here exists so ported code produces the same bytes as the
//! original: property order, `JSON.stringify` number formatting, truthiness,
//! UTF-16 lengths, lone surrogates, `Date` parsing.

pub use serde_json::{json, Map, Number, Value};
use std::io;
use std::collections::HashMap;
use std::sync::{LazyLock, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub type Obj = Map<String, Value>;
pub static NULL: Value = Value::Null;

/// Lone UTF-16 surrogates cannot live in a Rust `String`. They are parked in a
/// private-use block and turned back into `\udXXX` escapes on output, which is
/// what `JSON.stringify` prints for them.
const SURR_BASE: u32 = 0x10_F000;
fn park_surrogate(cu: u16) -> char {
    char::from_u32(SURR_BASE + (cu as u32 - 0xD800)).unwrap()
}
fn parked(c: char) -> Option<u16> {
    let c = c as u32;
    (SURR_BASE..SURR_BASE + 0x800).contains(&c).then(|| (c - SURR_BASE + 0xD800) as u16)
}

// ── property access ─────────────────────────────────────────────────────────

pub trait J {
    /// `obj?.key`, with `undefined` read as `Null`.
    fn g(&self, k: &str) -> &Value;
    /// `obj?.[i]`
    fn at(&self, i: usize) -> &Value;
    /// `Some` when the key exists (value may be `Null`), i.e. `!== undefined`.
    fn opt(&self, k: &str) -> Option<&Value>;
    fn has(&self, k: &str) -> bool {
        self.opt(k).is_some()
    }
    /// `!!value`
    fn t(&self) -> bool;
    /// String contents, `""` for anything that is not a string.
    fn s(&self) -> &str;
    /// Array items, empty for anything that is not an array.
    fn arr(&self) -> &[Value];
    /// `typeof value === "number"`
    fn num(&self) -> Option<f64>;
    /// `value && typeof value === "object"` (arrays included).
    fn objlike(&self) -> bool;
    fn typeof_(&self) -> &'static str;
    /// Non-empty string or `None`.
    fn nes(&self) -> Option<&str> {
        let s = self.s();
        (!s.is_empty()).then_some(s)
    }
}

impl J for Value {
    fn g(&self, k: &str) -> &Value {
        match self {
            Value::Object(m) => m.get(k).unwrap_or(&NULL),
            _ => &NULL,
        }
    }
    fn at(&self, i: usize) -> &Value {
        match self {
            Value::Array(a) => a.get(i).unwrap_or(&NULL),
            _ => &NULL,
        }
    }
    fn opt(&self, k: &str) -> Option<&Value> {
        match self {
            Value::Object(m) => m.get(k),
            _ => None,
        }
    }
    fn t(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
            Value::String(s) => !s.is_empty(),
            _ => true,
        }
    }
    fn s(&self) -> &str {
        match self {
            Value::String(s) => s,
            _ => "",
        }
    }
    fn arr(&self) -> &[Value] {
        match self {
            Value::Array(a) => a,
            _ => &[],
        }
    }
    fn num(&self) -> Option<f64> {
        match self {
            Value::Number(n) => n.as_f64(),
            _ => None,
        }
    }
    fn objlike(&self) -> bool {
        matches!(self, Value::Object(_) | Value::Array(_))
    }
    fn typeof_(&self) -> &'static str {
        match self {
            Value::Null | Value::Object(_) | Value::Array(_) => "object",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::String(_) => "string",
        }
    }
}

impl J for Option<&Value> {
    fn g(&self, k: &str) -> &Value {
        match self {
            Some(Value::Object(m)) => m.get(k).unwrap_or(&NULL),
            _ => &NULL,
        }
    }
    fn at(&self, i: usize) -> &Value {
        match self {
            Some(Value::Array(a)) => a.get(i).unwrap_or(&NULL),
            _ => &NULL,
        }
    }
    fn opt(&self, k: &str) -> Option<&Value> {
        match self {
            Some(Value::Object(m)) => m.get(k),
            _ => None,
        }
    }
    fn t(&self) -> bool {
        self.is_some_and(|v| v.t())
    }
    fn s(&self) -> &str {
        match self {
            Some(Value::String(s)) => s,
            _ => "",
        }
    }
    fn arr(&self) -> &[Value] {
        match self {
            Some(Value::Array(a)) => a,
            _ => &[],
        }
    }
    fn num(&self) -> Option<f64> {
        self.and_then(|v| v.num())
    }
    fn objlike(&self) -> bool {
        self.is_some_and(|v| v.objlike())
    }
    fn typeof_(&self) -> &'static str {
        self.map_or("undefined", |v| v.typeof_())
    }
}

pub trait JMut {
    /// `obj.key = value` (no-op when the receiver is not an object).
    fn set(&mut self, k: &str, v: impl Into<Value>);
    /// `obj.key = value`, where `None` means `undefined`: the key disappears
    /// from the JSON output.
    fn set_opt(&mut self, k: &str, v: Option<Value>);
    /// `delete obj.key`, keeping the order of the other keys.
    fn del(&mut self, k: &str) -> Option<Value>;
    fn gm(&mut self, k: &str) -> Option<&mut Value>;
    fn arr_mut(&mut self) -> Option<&mut Vec<Value>>;
    fn push(&mut self, v: impl Into<Value>);
    /// Take the value out, leaving `Null`.
    fn take_key(&mut self, k: &str) -> Value;
}

impl JMut for Value {
    fn set(&mut self, k: &str, v: impl Into<Value>) {
        if let Value::Object(m) = self {
            m.insert(k.to_string(), v.into());
        }
    }
    fn set_opt(&mut self, k: &str, v: Option<Value>) {
        match v {
            Some(v) => self.set(k, v),
            None => {
                self.del(k);
            }
        }
    }
    fn del(&mut self, k: &str) -> Option<Value> {
        match self {
            Value::Object(m) => m.shift_remove(k),
            _ => None,
        }
    }
    fn gm(&mut self, k: &str) -> Option<&mut Value> {
        match self {
            Value::Object(m) => m.get_mut(k),
            _ => None,
        }
    }
    fn arr_mut(&mut self) -> Option<&mut Vec<Value>> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }
    fn push(&mut self, v: impl Into<Value>) {
        if let Value::Array(a) = self {
            a.push(v.into());
        }
    }
    fn take_key(&mut self, k: &str) -> Value {
        self.gm(k).map(Value::take).unwrap_or(Value::Null)
    }
}

/// `{}`
/// `undefined` as the value of a field: the field is there and overwrites one of
/// an object below, but is not written down. Only [`defined`] takes it out again.
pub fn undefined() -> Value {
    UNDEFINED.into()
}
const UNDEFINED: &str = "\u{0}undefined\u{0}";
pub fn is_undefined(v: &Value) -> bool {
    v == UNDEFINED
}
/// What `JSON.stringify` keeps of an object and the objects in it.
pub fn defined(v: &Value) -> Value {
    match v.as_object() {
        Some(all) => Value::Object(all.iter().filter(|(_, v)| !is_undefined(v)).map(|(k, v)| (k.clone(), defined(v))).collect()),
        None => v.clone(),
    }
}
pub fn empty() -> Value {
    Value::Object(Obj::new())
}

/// `{ ...base, ...over }`
pub fn spread(base: &Value, over: &Value) -> Value {
    let mut out = match base {
        Value::Object(m) => m.clone(),
        _ => Obj::new(),
    };
    if let Value::Object(m) = over {
        for (k, v) in m {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

/// `a || b` on values.
pub fn or<'a>(a: &'a Value, b: &'a Value) -> &'a Value {
    if a.t() {
        a
    } else {
        b
    }
}
/// `a ?? b`: only `null`/`undefined` fall through.
pub fn nullish<'a>(a: &'a Value, b: &'a Value) -> &'a Value {
    if a.is_null() {
        b
    } else {
        a
    }
}
/// Key exists and is neither `null` nor missing (`!= null`).
pub fn present(v: Option<&Value>) -> bool {
    v.is_some_and(|v| !v.is_null())
}

// ── numbers ─────────────────────────────────────────────────────────────────

const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

/// Build a JSON number the way JS would hold it (integral floats become ints).
pub fn n(f: f64) -> Value {
    if f.is_finite() {
        if f.fract() == 0.0 && f.abs() <= MAX_SAFE {
            Value::from(f as i64)
        } else {
            Value::from(f)
        }
    } else {
        Value::Null // JSON.stringify(NaN | Infinity) === "null"
    }
}

/// `String(number)`
pub fn num_to_string(f: f64) -> String {
    ryu_js::Buffer::new().format(f).to_string()
}

/// `Number(value)`; `undefined` must be handled by the caller (it is `NaN`).
pub fn to_number(v: &Value) -> f64 {
    match v {
        Value::Null => 0.0,
        Value::Bool(b) => *b as u8 as f64,
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => str_to_number(s),
        Value::Array(a) => match a.len() {
            0 => 0.0,
            1 => match &a[0] {
                Value::Object(_) => f64::NAN,
                x => str_to_number(&to_string(x)),
            },
            _ => f64::NAN,
        },
        Value::Object(_) => f64::NAN,
    }
}
/// `Number(obj?.key)` where a missing key is `undefined` → `NaN`.
pub fn opt_to_number(v: Option<&Value>) -> f64 {
    v.map_or(f64::NAN, to_number)
}
pub fn str_to_number(s: &str) -> f64 {
    let t = trim(s);
    if t.is_empty() {
        return 0.0;
    }
    for (p, radix) in [("0x", 16), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(r) = t.strip_prefix(p) {
            return u64::from_str_radix(r, radix).map_or(f64::NAN, |v| v as f64);
        }
    }
    match t {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    if t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'+' | b'-' | b'.' | b'e' | b'E')) {
        t.parse().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}
/// `parseInt(s, 10)`
pub fn parse_int(s: &str) -> Option<f64> {
    let t = trim_start(s);
    let (neg, t) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let end = t.bytes().take_while(u8::is_ascii_digit).count();
    if end == 0 {
        return None;
    }
    let v: f64 = t[..end].parse().ok()?;
    Some(if neg { -v } else { v })
}
/// `parseFloat(s)`
pub fn parse_float(s: &str) -> Option<f64> {
    let t = trim_start(s);
    let b = t.as_bytes();
    let mut i = 0;
    if matches!(b.first(), Some(b'+' | b'-')) {
        i += 1;
    }
    if t[i..].starts_with("Infinity") {
        return Some(if b[0] == b'-' { f64::NEG_INFINITY } else { f64::INFINITY });
    }
    let ds = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut digits = i - ds;
    if i < b.len() && b[i] == b'.' {
        let fs = i + 1;
        let mut j = fs;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        digits += j - fs;
        if digits > 0 {
            i = j;
        }
    }
    if digits == 0 {
        return None;
    }
    if i < b.len() && matches!(b[i], b'e' | b'E') {
        let mut j = i + 1;
        if j < b.len() && matches!(b[j], b'+' | b'-') {
            j += 1;
        }
        let es = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > es {
            i = j;
        }
    }
    t[..i].parse().ok()
}
/// `Math.max(a, b)`: `NaN` wins.
pub fn max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.max(b) }
}
/// `Math.min(a, b)`
pub fn min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.min(b) }
}
/// `Math.round`: halves go towards +∞.
pub fn round(f: f64) -> f64 {
    (f + 0.5).floor()
}
/// `x.toFixed(d)`
pub fn to_fixed(f: f64, d: usize) -> String {
    if !f.is_finite() || f.abs() >= 1e21 {
        return num_to_string(f);
    }
    // Rust rounds the exact binary value half-to-even, JS picks the larger n on
    // an exact tie. A tie needs at most d + 1 fractional bits, and then the
    // scaled product below is exact.
    let scale = 10f64.powi(d as i32);
    let scaled = f.abs() * scale;
    if scaled < 4e15 && (f * 2f64.powi(d as i32 + 1)).fract() == 0.0 && scaled.fract() == 0.5 {
        let up = (scaled.floor() + 1.0) / scale;
        return format!("{}{:.*}", if f < 0.0 { "-" } else { "" }, d, up);
    }
    if f == 0.0 {
        return format!("{:.d$}", 0.0);
    }
    format!("{f:.d$}")
}

// ── strings ─────────────────────────────────────────────────────────────────

/// `String(value)`; `undefined` must be handled by the caller.
pub fn to_string(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => num_to_string(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .map(|x| if x.is_null() { String::new() } else { to_string(x) })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}
/// `` `${obj?.key}` `` including the literal `undefined`.
pub fn opt_to_string(v: Option<&Value>) -> String {
    v.map_or_else(|| "undefined".into(), to_string)
}

pub fn is_js_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
        | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}
/// `str.trim()`
pub fn trim(s: &str) -> &str {
    s.trim_matches(is_js_space)
}
pub fn trim_start(s: &str) -> &str {
    s.trim_start_matches(is_js_space)
}
pub fn trim_end(s: &str) -> &str {
    s.trim_end_matches(is_js_space)
}

fn u16_len(c: char) -> usize {
    if parked(c).is_some() {
        1
    } else {
        c.len_utf16()
    }
}
/// `str.length` (UTF-16 code units).
pub fn len(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.chars().map(u16_len).sum()
    }
}
/// Default `sort()` order of strings: by UTF-16 code unit.
pub fn cmp(a: &str, b: &str) -> std::cmp::Ordering {
    if a.is_ascii() || b.is_ascii() { a.cmp(b) } else { a.encode_utf16().cmp(b.encode_utf16()) }
}
/// `str.slice(start, end)` with non-negative or negative indexes.
pub fn slice(s: &str, start: isize, end: Option<isize>) -> String {
    let l = len(s) as isize;
    let norm = |i: isize| if i < 0 { (l + i).max(0) } else { i.min(l) };
    let (a, b) = (norm(start), end.map_or(l, norm));
    if a >= b {
        return String::new();
    }
    if s.is_ascii() {
        return s[a as usize..b as usize].to_string();
    }
    let (a, b) = (a as usize, b as usize);
    let mut out = String::new();
    let mut pos = 0;
    for c in s.chars() {
        let w = u16_len(c);
        if pos >= b {
            break;
        }
        if pos >= a && pos + w <= b {
            out.push(c);
        } else if w == 2 && (pos + 1 == a || pos + 1 == b) && pos + w > a {
            // the cut falls inside a surrogate pair
            let mut u = [0u16; 2];
            c.encode_utf16(&mut u);
            out.push(park_surrogate(if pos + 1 == a { u[1] } else { u[0] }));
        }
        pos += w;
    }
    out
}
/// `str.slice(0, n)` borrowed when nothing is cut.
pub fn head(s: &str, n: usize) -> std::borrow::Cow<'_, str> {
    if s.len() <= n || len(s) <= n {
        s.into()
    } else {
        slice(s, 0, Some(n as isize)).into()
    }
}
/// Raw text output: `TextEncoder` turns lone surrogates into U+FFFD.
pub fn to_utf8(s: &str) -> std::borrow::Cow<'_, str> {
    if s.chars().any(|c| parked(c).is_some()) {
        s.chars().map(|c| if parked(c).is_some() { '\u{fffd}' } else { c }).collect::<String>().into()
    } else {
        s.into()
    }
}

// ── JSON ────────────────────────────────────────────────────────────────────

struct JsFormatter;
impl serde_json::ser::Formatter for JsFormatter {
    fn write_f64<W: ?Sized + io::Write>(&mut self, w: &mut W, v: f64) -> io::Result<()> {
        w.write_all(ryu_js::Buffer::new().format(v).as_bytes())
    }
    fn write_string_fragment<W: ?Sized + io::Write>(&mut self, w: &mut W, frag: &str) -> io::Result<()> {
        write_fragment(w, frag)
    }
}
fn write_fragment<W: ?Sized + io::Write>(w: &mut W, frag: &str) -> io::Result<()> {
    // Parked surrogates start with 0xF4; anything else is copied verbatim.
    if !frag.as_bytes().contains(&0xF4) {
        return w.write_all(frag.as_bytes());
    }
    let mut buf = [0u8; 4];
    for c in frag.chars() {
        match parked(c) {
            Some(cu) => write!(w, "\\u{cu:04x}")?,
            None => w.write_all(c.encode_utf8(&mut buf).as_bytes())?,
        }
    }
    Ok(())
}
struct PrettyJs<'a>(serde_json::ser::PrettyFormatter<'a>);
macro_rules! delegate { ($($f:ident($($a:ident: $t:ty),*);)*) => { $(
    fn $f<W: ?Sized + io::Write>(&mut self, w: &mut W, $($a: $t),*) -> io::Result<()> { self.0.$f(w, $($a),*) }
)* } }
impl serde_json::ser::Formatter for PrettyJs<'_> {
    fn write_f64<W: ?Sized + io::Write>(&mut self, w: &mut W, v: f64) -> io::Result<()> {
        w.write_all(ryu_js::Buffer::new().format(v).as_bytes())
    }
    fn write_string_fragment<W: ?Sized + io::Write>(&mut self, w: &mut W, frag: &str) -> io::Result<()> {
        write_fragment(w, frag)
    }
    delegate! {
        begin_array(); end_array(); begin_array_value(first: bool); end_array_value();
        begin_object(); end_object(); begin_object_key(first: bool); begin_object_value(); end_object_value();
    }
}

/// `JSON.stringify(value)`
pub fn stringify(v: &Value) -> String {
    let mut out = Vec::with_capacity(256);
    let mut ser = serde_json::Serializer::with_formatter(&mut out, JsFormatter);
    serde::Serialize::serialize(v, &mut ser).expect("in-memory JSON");
    String::from_utf8(out).expect("JSON is UTF-8")
}
/// `JSON.stringify(value, null, 2)`
pub fn stringify_pretty(v: &Value) -> String {
    let mut out = Vec::with_capacity(256);
    let mut ser = serde_json::Serializer::with_formatter(&mut out, PrettyJs(serde_json::ser::PrettyFormatter::new()));
    serde::Serialize::serialize(v, &mut ser).expect("in-memory JSON");
    String::from_utf8(out).expect("JSON is UTF-8")
}
/// `JSON.stringify("text")`
pub fn quote(s: &str) -> String {
    stringify(&Value::String(s.to_string()))
}

/// `JSON.parse(text)`
pub fn parse(text: &str) -> Result<Value, serde_json::Error> {
    let mut v = match serde_json::from_str::<Value>(text) {
        Ok(v) => v,
        Err(e) if has_surrogate_escape(text) => match serde_json::from_str::<Value>(&park_lone_surrogates(text)) {
            Ok(v) => v,
            Err(_) => return Err(e),
        },
        Err(e) if e.to_string().starts_with("number out of range") => serde_json::from_str::<Value>(&drop_infinities(text))?,
        Err(e) => return Err(e),
    };
    normalize(&mut v);
    Ok(v)
}
/// `1e400` parses to `Infinity` in JS and prints as `null`.
fn drop_infinities(t: &str) -> String {
    jsre!(r#""(?:[^"\\]|\\.)*"|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?"#, "s").replace_all_fn(t, |m| {
        let tok = m.get(t, 0);
        if !tok.starts_with('"') && tok.parse::<f64>().is_ok_and(|f| f.is_infinite()) { "null".into() } else { tok.into() }
    })
}
pub fn parse_ok(text: &str) -> Option<Value> {
    parse(text).ok()
}
pub fn parse_bytes(b: &[u8]) -> Result<Value, serde_json::Error> {
    match std::str::from_utf8(b) {
        Ok(s) => parse(s.strip_prefix('\u{feff}').unwrap_or(s)),
        // TextDecoder replaces invalid sequences instead of failing.
        Err(_) => parse(&String::from_utf8_lossy(b)),
    }
}

fn has_surrogate_escape(t: &str) -> bool {
    t.as_bytes().windows(4).any(|w| w[0] == b'\\' && w[1] == b'u' && (w[2] | 32) == b'd' && matches!(w[3] | 32, b'8' | b'9' | b'a'..=b'f'))
}
fn park_lone_surrogates(t: &str) -> String {
    let b = t.as_bytes();
    let esc = |i: usize| -> Option<u16> {
        (b.get(i) == Some(&b'\\') && b.get(i + 1) == Some(&b'u')).then_some(())?;
        u16::from_str_radix(std::str::from_utf8(b.get(i + 2..i + 6)?).ok()?, 16).ok()
    };
    let mut out = String::with_capacity(t.len());
    let mut i = 0;
    let mut from = 0;
    while i < b.len() {
        if b[i] != b'\\' {
            i += 1;
            continue;
        }
        match esc(i) {
            Some(hi @ 0xD800..=0xDBFF) => {
                if matches!(esc(i + 6), Some(0xDC00..=0xDFFF)) {
                    i += 12;
                    continue;
                }
                out.push_str(&t[from..i]);
                out.push(park_surrogate(hi));
                i += 6;
                from = i;
            }
            Some(lo @ 0xDC00..=0xDFFF) => {
                out.push_str(&t[from..i]);
                out.push(park_surrogate(lo));
                i += 6;
                from = i;
            }
            Some(_) => i += 6,
            None => i += 2, // \" \\ \n ...
        }
    }
    out.push_str(&t[from.min(t.len())..]);
    out
}

fn array_index(k: &str) -> Option<u32> {
    let b = k.as_bytes();
    if b.is_empty() || b.len() > 10 || !b.iter().all(u8::is_ascii_digit) || (b.len() > 1 && b[0] == b'0') {
        return None;
    }
    k.parse::<u32>().ok().filter(|&i| i != u32::MAX)
}

/// Bring a freshly parsed value into the shape JS would hold: doubles only
/// (`1.0` prints as `1`, integers above 2^53 lose precision) and integer-like
/// keys first in ascending order.
pub fn normalize(v: &mut Value) {
    match v {
        Value::Number(num) => {
            if let Some(i) = num.as_i64() {
                if (i as f64).abs() > MAX_SAFE {
                    *v = Value::from(i as f64);
                }
            } else if let Some(f) = num.as_f64() {
                if f == 0.0 && f.is_sign_negative() {
                    return;
                }
                *v = n(f);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(normalize),
        Value::Object(m) => {
            m.values_mut().for_each(normalize);
            if m.keys().any(|k| array_index(k).is_some()) {
                let old = std::mem::take(m);
                let (mut idx, rest): (Vec<_>, Vec<_>) = old.into_iter().partition(|(k, _)| array_index(k).is_some());
                idx.sort_by_key(|(k, _)| array_index(k));
                m.extend(idx);
                m.extend(rest);
            }
        }
        _ => {}
    }
}

// ── time, ids ───────────────────────────────────────────────────────────────

/// `Date.now()`
pub fn now_ms() -> i64 {
    if fixed::on() {
        return fixed::NOW_MS + fixed::SHIFT.load(std::sync::atomic::Ordering::Relaxed);
    }
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
/// `Math.floor(Date.now() / 1000)`
pub fn now_s() -> i64 {
    now_ms().div_euclid(1000)
}
/// `new Date(ms).toISOString()`
pub fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|d| d.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .unwrap_or_default()
}
pub fn iso_now() -> String {
    iso(now_ms())
}
/// `Date.parse(text)`; `None` is `NaN`.
pub fn date_parse(text: &str) -> Option<i64> {
    use chrono::{DateTime, NaiveDate, NaiveDateTime};
    let t = trim(text);
    if t.is_empty() {
        return None;
    }
    if let Ok(d) = DateTime::parse_from_rfc3339(t) {
        return Some(d.timestamp_millis());
    }
    for f in ["%Y-%m-%dT%H:%M%:z", "%Y-%m-%dT%H:%M:%S%.f%z", "%Y-%m-%d %H:%M:%S%.f%:z", "%Y-%m-%d %H:%M:%S%.f%z"] {
        if let Ok(d) = DateTime::parse_from_str(&t.replace('Z', "+00:00"), f) {
            return Some(d.timestamp_millis());
        }
    }
    let local = |d: NaiveDateTime| Some(from_local(d));
    for f in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%d %H:%M"] {
        if let Ok(d) = NaiveDateTime::parse_from_str(t, f) {
            return local(d);
        }
    }
    // Date-only ISO forms are UTC, everything else is local.
    if let Ok(d) = NaiveDate::parse_from_str(t, "%Y-%m-%d") {
        return Some(d.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis());
    }
    if t.len() == 7 {
        if let Ok(d) = NaiveDate::parse_from_str(&format!("{t}-01"), "%Y-%m-%d") {
            return Some(d.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis());
        }
    }
    let rfc = t.replace("GMT", "+0000").replace("UTC", "+0000");
    if let Ok(d) = DateTime::parse_from_rfc2822(&rfc) {
        return Some(d.timestamp_millis());
    }
    for f in ["%a %b %d %Y %H:%M:%S %z", "%b %d, %Y %H:%M:%S %z", "%d %b %Y %H:%M:%S %z", "%a, %d %b %Y %H:%M:%S %z"] {
        if let Ok(d) = DateTime::parse_from_str(&rfc, f) {
            return Some(d.timestamp_millis());
        }
    }
    for f in ["%b %d, %Y %H:%M:%S", "%a %b %d %Y %H:%M:%S", "%m/%d/%Y %H:%M:%S", "%d %b %Y %H:%M:%S"] {
        if let Ok(d) = NaiveDateTime::parse_from_str(t, f) {
            return local(d);
        }
    }
    for f in ["%b %d, %Y", "%m/%d/%Y", "%d %b %Y", "%B %d, %Y"] {
        if let Ok(d) = NaiveDate::parse_from_str(t, f) {
            return local(d.and_hms_opt(0, 0, 0)?);
        }
    }
    None
}
/// `new Date(value).getTime()` for a JSON value (`null` is epoch 0).
pub fn date_value(v: &Value) -> Option<i64> {
    match v {
        Value::Null => Some(0),
        Value::Bool(b) => Some(*b as i64),
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite() && f.abs() <= 8.64e15).map(|f| f.trunc() as i64),
        Value::String(s) => date_parse(s),
        _ => None,
    }
}
/// The process time zone: `TZ` by name (from the built-in database, as Node does, so it
/// also works on images without tzdata), else the system setting.
fn zone() -> Option<chrono_tz::Tz> {
    static ZONE: LazyLock<Option<chrono_tz::Tz>> =
        LazyLock::new(|| env("TZ").and_then(|t| t.trim_start_matches(':').parse().ok()));
    *ZONE
}
/// `new Date(ms)` in local time.
pub fn local(ms: i64) -> chrono::DateTime<chrono::FixedOffset> {
    let t = chrono::DateTime::from_timestamp_millis(ms).unwrap_or_default();
    match zone() {
        Some(z) => t.with_timezone(&z).fixed_offset(),
        None => t.with_timezone(&chrono::Local).fixed_offset(),
    }
}
/// Timestamp of a local wall-clock time. Inside a skipped hour JS counts with the offset
/// from before the change.
pub fn from_local(t: chrono::NaiveDateTime) -> i64 {
    let utc = t.and_utc().timestamp_millis();
    let offset = |ms: i64| local(ms).offset().local_minus_utc() as i64 * 1000;
    let before = offset(utc - offset(utc) - 86_400_000);
    [utc - before, utc - offset(utc - before)].into_iter().find(|ms| utc - offset(*ms) == *ms).unwrap_or(utc - before)
}
/// Local midnight that starts the day (`setHours(0, 0, 0, 0)`).
pub fn local_midnight(day: chrono::NaiveDate) -> i64 {
    from_local(day.and_hms_opt(0, 0, 0).unwrap_or_default())
}
/// `toLocaleTimeString("en-US", { hour12: false, ... })`
pub fn local_hms() -> String {
    local(now_ms()).format("%H:%M:%S").to_string()
}
pub fn uuid() -> String {
    if fixed::on() {
        return fixed::uuid();
    }
    uuid::Uuid::new_v4().to_string()
}
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    if fixed::on() {
        return b;
    }
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut b);
    b
}
/// `crypto.randomBytes(n).toString("hex")`
pub fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    if fixed::on() {
        return hex::encode(b);
    }
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut b);
    hex::encode(b)
}
/// `Math.random()`
pub fn random() -> f64 {
    if fixed::on() {
        return 0.5;
    }
    rand::random::<f64>()
}
/// `Math.random().toString(36).slice(2, 2 + n)`
pub fn random_base36(n: usize) -> String {
    const D: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if fixed::on() {
        return "i".into(); // (0.5).toString(36) === "0.i"
    }
    (0..n).map(|_| D[rand::random::<usize>() % 36] as char).collect()
}
/// `integer.toString(36)`
pub fn base36(mut v: u64) -> String {
    let mut out = vec![];
    loop {
        out.push(b"0123456789abcdefghijklmnopqrstuvwxyz"[(v % 36) as usize]);
        v /= 36;
        if v == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).unwrap()
}
/// Settings of `.env` files. Only Node reads those; it tells the gateway.
static ENV_FILES: OnceLock<HashMap<String, String>> = OnceLock::new();
pub fn set_env_files(found: HashMap<String, String>) {
    let _ = ENV_FILES.set(found);
}
/// Those that are not in the environment of this process.
pub fn env_files() -> impl Iterator<Item = (&'static str, &'static str)> {
    let all = ENV_FILES.get().into_iter().flatten();
    all.filter(|(name, _)| std::env::var_os(name).is_none()).map(|(name, value)| (name.as_str(), value.as_str()))
}
/// `process.env.NAME`
pub fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().or_else(|| ENV_FILES.get()?.get(name).cloned())
}

pub fn sha256_hex(data: impl AsRef<[u8]>) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(data.as_ref()))
}
pub fn sha1_hex(data: impl AsRef<[u8]>) -> String {
    use sha1::Digest;
    hex::encode(sha1::Sha1::digest(data.as_ref()))
}
pub fn md5_hex(data: impl AsRef<[u8]>) -> String {
    use md5::Digest;
    hex::encode(md5::Md5::digest(data.as_ref()))
}
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    use hmac::Mac;
    let mut m = hmac::Hmac::<sha2::Sha256>::new_from_slice(key).expect("any key length");
    m.update(data);
    m.finalize().into_bytes().into()
}

/// `Buffer.from(text, "base64")`: accepts url-safe input, missing padding and
/// stray characters.
pub fn b64_decode(s: &str) -> Vec<u8> {
    use base64::Engine;
    let clean: String = s
        .chars()
        .take_while(|&c| c != '=')
        .filter_map(|c| match c {
            '-' => Some('+'),
            '_' => Some('/'),
            c if c.is_ascii_alphanumeric() || c == '+' || c == '/' => Some(c),
            _ => None,
        })
        .collect();
    let clean = if clean.len() % 4 == 1 { &clean[..clean.len() - 1] } else { &clean[..] };
    let cfg = base64::engine::GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent);
    base64::engine::GeneralPurpose::new(&base64::alphabet::STANDARD, cfg).decode(clean).unwrap_or_default()
}
pub fn b64(data: impl AsRef<[u8]>) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(data)
}
pub fn b64url(data: impl AsRef<[u8]>) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
}

/// The reverse, for exactly what [`b64url`] writes.
pub fn b64url_decode(s: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s).ok()
}

pub fn hex_encode(data: impl AsRef<[u8]>) -> String {
    hex::encode(data)
}
/// Bytes written as pairs of hexadecimal digits.
pub fn hex_decode(s: &str) -> Option<Vec<u8>> {
    hex::decode(s).ok()
}
/// Turns `%41` into the byte it stands for; anything else stays.
pub fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let digit = |i: usize| b.get(i).and_then(|c| char::from(*c).to_digit(16)).map(|d| d as u8);
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        let code = if b[i] == b'%' { digit(i + 1).zip(digit(i + 2)) } else { None };
        out.push(code.map_or(b[i], |(high, low)| high * 16 + low));
        i += if code.is_some() { 3 } else { 1 };
    }
    out
}
/// `encodeURIComponent`
pub fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in to_utf8(s).bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

// ── builders ────────────────────────────────────────────────────────────────

/// Values that may be `undefined`: such properties never reach the JSON.
pub trait IntoOpt {
    fn into_opt(self) -> Option<Value>;
}
impl<T: Into<Value>> IntoOpt for T {
    fn into_opt(self) -> Option<Value> {
        Some(self.into())
    }
}
/// `undefined`-able value taken from another object.
pub struct U<'a>(pub Option<&'a Value>);
impl IntoOpt for U<'_> {
    fn into_opt(self) -> Option<Value> {
        self.0.cloned()
    }
}
/// `undefined`-able owned value.
pub struct M(pub Option<Value>);
impl IntoOpt for M {
    fn into_opt(self) -> Option<Value> {
        self.0
    }
}

/// `{ key: value, ... }`; `U(..)`/`M(..)` values that are `None` are skipped.
#[macro_export]
macro_rules! obj {
    () => { $crate::js::Value::Object($crate::js::Obj::new()) };
    ($($k:literal : $v:expr),+ $(,)?) => {{
        let mut o = $crate::js::Obj::new();
        $( if let Some(v) = $crate::js::IntoOpt::into_opt($v) { o.insert($k.to_string(), v); } )+
        $crate::js::Value::Object(o)
    }};
}

/// `const { a, b, ...rest } = obj`
pub fn omit(v: &Value, keys: &[&str]) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.iter().filter(|(k, _)| !keys.contains(&k.as_str())).map(|(k, x)| (k.clone(), x.clone())).collect()),
        _ => Value::Object(Obj::new()),
    }
}
/// Mutable items of `obj.key`, empty when it is not an array.
pub fn items_mut<'a>(v: &'a mut Value, k: &str) -> &'a mut [Value] {
    match v.gm(k) {
        Some(Value::Array(a)) => a,
        _ => &mut [],
    }
}
pub fn is_obj(v: &Value) -> bool {
    v.is_object()
}
/// `arr.join(sep)`
pub fn join(items: &[Value], sep: &str) -> String {
    items.iter().map(|x| if x.is_null() { String::new() } else { to_string(x) }).collect::<Vec<_>>().join(sep)
}
/// `str.toLowerCase()` for identifiers.
pub fn lower(s: &str) -> String {
    s.to_lowercase()
}
/// `value.length` of a string or array.
pub fn length(v: &Value) -> usize {
    match v {
        Value::String(s) => len(s),
        Value::Array(a) => a.len(),
        _ => 0,
    }
}
/// Set a nested object, creating it when the slot is not an object.
pub fn ensure_obj<'a>(v: &'a mut Value, k: &str) -> &'a mut Value {
    if !v.g(k).objlike() {
        v.set(k, Value::Object(Obj::new()));
    }
    v.gm(k).expect("receiver is an object")
}

/// JS `Map`/`Set` kept inside a `Value` as `{"$map": [[key, value], ...]}` and
/// `{"$set": [...]}`. They hold a handful of entries, so lookups scan.
pub mod map {
    use super::*;
    pub fn new() -> Value {
        json!({ "$map": [] })
    }
    pub fn is(v: &Value) -> bool {
        v.has("$map")
    }
    pub fn entries(m: &Value) -> &[Value] {
        m.g("$map").arr()
    }
    pub fn size(m: &Value) -> usize {
        entries(m).len()
    }
    pub fn get<'a>(m: &'a Value, k: &Value) -> Option<&'a Value> {
        entries(m).iter().find(|e| e.at(0) == k).map(|e| e.at(1))
    }
    pub fn gets<'a>(m: &'a Value, k: &str) -> Option<&'a Value> {
        entries(m).iter().find(|e| e.at(0).as_str() == Some(k)).map(|e| e.at(1))
    }
    pub fn get_mut<'a>(m: &'a mut Value, k: &Value) -> Option<&'a mut Value> {
        items_mut(m, "$map").iter_mut().find(|e| e.at(0) == k).and_then(|e| e.get_mut(1))
    }
    pub fn has(m: &Value, k: &Value) -> bool {
        get(m, k).is_some()
    }
    pub fn set(m: &mut Value, k: impl Into<Value>, v: impl Into<Value>) {
        let (k, v) = (k.into(), v.into());
        if let Some(slot) = get_mut(m, &k) {
            *slot = v;
        } else if let Some(a) = m.gm("$map").and_then(JMut::arr_mut) {
            a.push(Value::Array(vec![k, v]));
        }
    }
    pub fn delete(m: &mut Value, k: &Value) {
        if let Some(a) = m.gm("$map").and_then(JMut::arr_mut) {
            a.retain(|e| e.at(0) != k);
        }
    }
    pub fn new_set() -> Value {
        json!({ "$set": [] })
    }
    pub fn set_has(s: &Value, k: &Value) -> bool {
        s.g("$set").arr().contains(k)
    }
    pub fn set_add(s: &mut Value, k: impl Into<Value>) {
        let k = k.into();
        if !set_has(s, &k) {
            if let Some(a) = s.gm("$set").and_then(JMut::arr_mut) {
                a.push(k);
            }
        }
    }
    pub fn set_size(s: &Value) -> usize {
        s.g("$set").arr().len()
    }
}

// ── test clock ──────────────────────────────────────────────────────────────

/// Fixed clock and randomness for the parity tests (see parity/golden.mjs).
pub mod fixed {
    use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
    static ON: AtomicBool = AtomicBool::new(false);
    /// Milliseconds the fixed clock was moved forward.
    pub static SHIFT: AtomicI64 = AtomicI64::new(0);
    pub const NOW_MS: i64 = 1_700_000_000_123;
    pub const UUID: &str = "11111111-2222-4333-8444-555555555555";
    static COUNT: AtomicI64 = AtomicI64::new(-1);
    /// Hand out numbered ids instead of one fixed id, continuing after `n`.
    pub fn number_uuids(n: i64) {
        COUNT.store(n, Ordering::Relaxed);
    }
    pub(super) fn uuid() -> String {
        if COUNT.load(Ordering::Relaxed) < 0 {
            return UUID.into();
        }
        format!("00000000-0000-4000-8000-{:012}", COUNT.fetch_add(1, Ordering::Relaxed) + 1)
    }
    pub fn enable() {
        ON.store(true, Ordering::Relaxed);
    }
    pub fn on() -> bool {
        ON.load(Ordering::Relaxed)
    }
}
