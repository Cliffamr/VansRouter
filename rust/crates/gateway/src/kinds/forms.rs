//! `multipart/form-data`, read and written the way undici does.

use bytes::Bytes;
use vr_core::js::{self, J, JMut, Value};
use vr_core::jsre;

/// A file out of a form.
#[derive(Clone)]
pub struct Upload {
    pub name: String,
    pub mime: String,
    pub bytes: Bytes,
}

/// The texts of a form by name, and its `file`. `None` for forms that are
/// broken or unusual; Node knows what to make of those.
pub fn parse(content_type: &str, body: &Bytes) -> Option<(Value, Option<Upload>)> {
    let m = jsre!(r#"^multipart\/form-data\s*;\s*boundary=(?:"([^"\\]+)"|([^\s";,]+))\s*$"#, "i").exec(content_type)?;
    let quoted = m.get(content_type, 1);
    let mark = format!("--{}", if quoted.is_empty() { m.get(content_type, 2) } else { quoted });
    let mut rest = body.slice(body.starts_with(mark.as_bytes()).then_some(mark.len())?..);
    let (mut texts, mut file) = (js::empty(), None);
    while !rest.starts_with(b"--") {
        let head = find(&rest, b"\r\n\r\n")?;
        let (name, filename, mime) = head_of(std::str::from_utf8(rest[..head].strip_prefix(b"\r\n")?).ok()?)?;
        rest = rest.slice(head + 4..);
        let end = find(&rest, &mark.as_bytes()[2..])?;
        let content = rest.slice(..end.checked_sub(4)?);
        if &rest[content.len()..end] != b"\r\n--" {
            return None;
        }
        rest = rest.slice(end + mark.len() - 2..);
        match filename {
            Some(filename) if name == "file" && !texts.has("file") => {
                file.get_or_insert(Upload { name: filename, mime, bytes: content });
            }
            Some(_) => return None,
            None => {
                let text = std::str::from_utf8(&content).ok().filter(|t| !t.starts_with('\u{feff}'))?;
                if !texts.has(&name) {
                    texts.set(&name, text);
                }
            }
        }
    }
    if !matches!(&rest[..], b"--" | b"--\r\n") {
        return None;
    }
    // Only a file has sound in it.
    (!texts.g("file").t() || file.is_some()).then_some((texts, file))
}
/// Name, file name and type out of the headers of a part.
fn head_of(head: &str) -> Option<(String, Option<String>, String)> {
    let plain = |s: &str| jsre!("%0D", "gi").replace_all(&jsre!("%0A", "gi").replace_all(s, "\n"), "\r").replace("%22", "\"");
    let (mut name, mut filename, mut mime) = (None, None, "text/plain".to_owned());
    for line in head.split("\r\n") {
        if let Some(m) = jsre!(r#"^content-disposition: form-data; name="([^"\n\r]*)"(; filename="([^"\n\r]*)")?$"#, "i").exec(line) {
            name = Some(plain(m.get(line, 1)));
            filename = (!m.get(line, 2).is_empty()).then(|| plain(m.get(line, 3)));
        } else if let Some(m) = jsre!(r"^content-type:[ \t]*([ -~]*)$", "i").exec(line) {
            mime = m.get(line, 1).trim_end().to_ascii_lowercase();
        } else {
            return None;
        }
    }
    Some((name?, filename, mime))
}
fn find(all: &[u8], what: &[u8]) -> Option<usize> {
    let first = *what.first()?;
    let mut from = 0;
    loop {
        from += all[from..].iter().position(|b| *b == first)?;
        if all[from..].starts_with(what) {
            return Some(from);
        }
        from += 1;
    }
}

pub enum Part<'a> {
    Text(String),
    File(&'a Upload),
}
/// Content type and body of a form.
pub fn multipart(fields: &[(&str, Part<'_>)]) -> (String, Bytes) {
    let lines = |s: &str| jsre!(r"\r?\n|\r", "g").replace_all(s, "\r\n").into_owned();
    let quoted = |s: &str| s.replace('\n', "%0A").replace('\r', "%0D").replace('"', "%22");
    let mark = format!("----formdata-vansrouter-{}", js::random_hex(12));
    let mut out = Vec::new();
    for (name, value) in fields {
        let head = format!("--{mark}\r\nContent-Disposition: form-data; name=\"{}\"", quoted(&lines(name)));
        match value {
            Part::Text(text) => out.extend_from_slice(js::to_utf8(&format!("{head}\r\n\r\n{}", lines(text))).as_bytes()),
            Part::File(file) => {
                let filename = if file.name.is_empty() { "audio.wav" } else { &file.name };
                let mime = if file.mime.is_empty() { "application/octet-stream" } else { &file.mime };
                out.extend_from_slice(format!("{head}; filename=\"{}\"\r\nContent-Type: {mime}\r\n\r\n", quoted(filename)).as_bytes());
                out.extend_from_slice(&file.bytes);
            }
        }
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{mark}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={mark}"), out.into())
}
