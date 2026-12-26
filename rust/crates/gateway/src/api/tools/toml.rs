//! TOML as `confbox` reads and writes it: numbers are those of JS, tables are
//! laid out its way, and blank lines around the document stay.

use super::Stop;
use toml::Value as Toml;
use vr_core::js::{self, J, Value};
use vr_core::jsre;

/// What a file holds, and the space before and after it.
#[derive(Default)]
pub struct Document {
    pub table: Value,
    space: (String, String),
}
impl Document {
    pub fn empty() -> Self {
        Document { table: js::empty(), ..Default::default() }
    }
}

/// `parseTOML(text)`. Node says what is wrong with a file, and takes care of
/// what JSON has no word for: dates, endless and very large numbers.
pub fn parse(text: &str) -> Result<Document, Stop> {
    let table = text.parse::<toml::Table>().map_err(|_| Stop::Node)?;
    if text.starts_with('\u{feff}') {
        return Err(Stop::Node);
    }
    let mut table = value(Toml::Table(table)).ok_or(Stop::Node)?;
    js::normalize(&mut table);
    let space = |at: &vr_core::re::JsRegex| at.exec(text).map_or(String::new(), |m| m.get(text, 1).to_owned());
    Ok(Document { table, space: (space(jsre!(r"^(\s+)")), space(jsre!(r"(\s+)$"))) })
}
fn value(v: Toml) -> Option<Value> {
    Some(match v {
        Toml::String(s) => s.into(),
        Toml::Boolean(b) => b.into(),
        Toml::Integer(i) if i.unsigned_abs() < 1 << 53 => i.into(),
        Toml::Float(f) if f.is_finite() => js::n(f),
        Toml::Integer(_) | Toml::Float(_) | Toml::Datetime(_) => return None,
        Toml::Array(all) => Value::Array(all.into_iter().map(value).collect::<Option<_>>()?),
        Toml::Table(all) => Value::Object(all.into_iter().map(|(k, v)| Some((k, value(v)?))).collect::<Option<_>>()?),
    })
}

/// `stringifyTOML(document)`
pub fn stringify(document: &Document) -> Result<String, Stop> {
    let mut text = tables("", &document.table, "").ok_or(Stop::Node)?;
    if !text.ends_with('\n') {
        text.push('\n');
    }
    Ok(format!("{}{text}{}", document.space.0, document.space.1))
}
fn quoted(s: &str) -> String {
    js::quote(s).replace('\u{7f}', "\\u007f")
}
fn key(k: &str) -> String {
    let is_bare = !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if is_bare { k.to_owned() } else { quoted(k) }
}
/// `None`: TOML cannot say this.
fn inline(v: &Value) -> Option<String> {
    Some(match v {
        Value::Null => return None,
        Value::String(s) => quoted(s),
        Value::Array(all) if all.is_empty() => "[]".into(),
        Value::Array(all) => format!("[ {} ]", all.iter().map(inline).collect::<Option<Vec<_>>>()?.join(", ")),
        Value::Object(all) if all.is_empty() => "{}".into(),
        Value::Object(all) => {
            let fields = all.iter().map(|(k, v)| Some(format!("{} = {}", key(k), inline(v)?)));
            format!("{{ {} }}", fields.collect::<Option<Vec<_>>>()?.join(", "))
        }
        other => js::to_string(other),
    })
}
/// A table, its own fields first. Without a `title` it goes on under what is
/// there already.
fn tables(title: &str, table: &Value, path: &str) -> Option<String> {
    let (mut own, mut below) = (String::new(), String::new());
    for (k, v) in table.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null()) {
        let k = key(k);
        let is_list = !v.arr().is_empty() && v.arr().iter().all(Value::is_object);
        if !is_list && !v.is_object() {
            own += &format!("{k} = {}\n", inline(v)?);
            continue;
        }
        let path = if path.is_empty() { k } else { format!("{path}.{k}") };
        if !below.is_empty() {
            below.push('\n');
        }
        if v.is_object() {
            below += &tables(&path, v, &path)?;
        }
        for (i, item) in v.arr().iter().enumerate() {
            below += if i > 0 { "\n" } else { "" };
            below += &format!("[[{path}]]\n{}", tables("", item, &path)?);
        }
    }
    if !title.is_empty() && !own.is_empty() {
        own = format!("[{title}]\n{own}");
    } else if !title.is_empty() && below.is_empty() {
        own = format!("[{title}]");
    }
    Some(if own.is_empty() || below.is_empty() { own + &below } else { format!("{own}\n{below}") })
}
