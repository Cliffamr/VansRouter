//! Amazon Bedrock: port of `executors/bedrock.js`, `shared/awsCredentials.js`,
//! `utils/awsSigv4.js` and `utils/awsEventStream.js`.
//!
//! Requests are signed with the keys of the account, or of the AWS profile it
//! names (`aws`).

use crate::aws::{self, Keys};
use crate::executor::{decode, Ready, Request};
use crate::http::{Failed, Headers};
use crate::kinds::wire;
use crate::log;
use bytes::{Bytes, BytesMut};
use std::sync::Arc;
use vr_core::js::{self, J, JMut, Value};
use vr_core::{jsre, obj, tables};

const SERVICE: &str = "bedrock";
/// Event that ends an answer of Claude.
const LAST: &str = "message_stop";
/// The largest frame, and the largest headers in one.
const MAX_FRAME: usize = 24 * 1024 * 1024;
const MAX_HEADERS: usize = 128 * 1024;

pub fn serves(provider: &str) -> bool {
    matches!(provider, "bedrock" | "bedrock-xai")
}
/// Claude's models speak their own format there, the others that of OpenAI.
fn is_claude(provider: &str) -> bool {
    tables::provider(provider).g("format") == "claude"
}

// ── request ─────────────────────────────────────────────────────────────────

/// `resolveRegion(credentials)`: a part of the host name, so nothing else may
/// be in it.
fn region(account: &Value) -> Result<String, Failed> {
    let env = |name: &str| js::env(name).map_or(Value::Null, Value::from);
    let raw = [
        (account.g("providerSpecificData").g("region").clone(), "providerSpecificData.region"),
        (env("AWS_REGION"), "the AWS_REGION environment variable"),
        (env("AWS_DEFAULT_REGION"), "the AWS_DEFAULT_REGION environment variable"),
    ];
    let usual = ("us-east-1".into(), "the built-in default");
    let (raw, source) = raw.into_iter().find(|(v, _)| v.t()).unwrap_or(usual);
    let region = js::trim(raw.s());
    if jsre!(r"^[a-z0-9][a-z0-9-]{0,30}$").test(region) {
        return Ok(region.to_owned());
    }
    Err(Failed::new(format!(
        "Invalid AWS region {} from {source}. A region looks like \"us-east-1\": lowercase letters, digits and hyphens only. \
         It is used to build the Bedrock hostname, so anything else is rejected rather than sent to an unintended host.",
        js::stringify(&raw)
    )))
}

/// `readStaticCredentials(credentials)`
fn keys(account: &Value) -> Result<Keys, Failed> {
    let psd = account.g("providerSpecificData");
    let keys = Keys { id: psd.g("accessKeyId").s().into(), secret: account.g("apiKey").s().into(), session: psd.g("sessionToken").s().into() };
    if keys.id.is_empty() || keys.secret.is_empty() {
        return Err(Failed::new(
            "Bedrock static credentials are incomplete. Set the AWS secret access key as the provider API key and \
             providerSpecificData.accessKeyId to the AWS access key id, or set providerSpecificData.profile to use a \
             local AWS profile instead.",
        ));
    }
    if keys.id.starts_with("ASIA") && keys.session.is_empty() {
        return Err(Failed::new(
            "This looks like a temporary AWS access key (ASIA…) but no sessionToken was provided. Add \
             providerSpecificData.sessionToken, or use providerSpecificData.profile so credentials are resolved and \
             refreshed automatically.",
        ));
    }
    Ok(keys)
}

/// `escapeUri(value)`
fn escape(text: &str) -> String {
    let rest = |c: char| "!'()*".contains(c);
    let text = js::encode_uri_component(text);
    text.chars().map(|c| if rest(c) { format!("%{:02X}", c as u32) } else { c.to_string() }).collect()
}

/// `signAwsRequest({ … })`: the headers of a request, with their signature
/// (Signature Version 4). Without a body it is a GET.
pub fn sign(url: &str, headers: Headers, body: &[u8], keys: &Keys, region: &str, service: &str, now: i64) -> Result<Headers, Failed> {
    let url = url::Url::parse(url).map_err(|_| Failed::new("Invalid URL"))?;
    let time = js::iso(now).replace(['-', ':'], "");
    let time = format!("{}Z", &time[..15]);
    let day = &time[..8];
    let mut headers = headers;
    headers.push(("x-amz-date".into(), time.clone()));
    if !keys.session.is_empty() {
        headers.push(("x-amz-security-token".into(), keys.session.clone()));
    }

    let host = ("host".to_owned(), url.host_str().unwrap_or_default().to_owned());
    let mut signed: Vec<(String, String)> = headers.iter().chain([&host]).map(|(k, v)| (k.to_lowercase(), jsre!(r"\s+", "g").replace_all(js::trim(v), " ").into_owned())).collect();
    signed.sort();
    let names = signed.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(";");
    let lines: String = signed.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let path = url.path().split('/').map(escape).collect::<Vec<_>>().join("/");
    let method = if body.is_empty() { "GET" } else { "POST" };
    let request = format!("{method}\n{path}\n\n{lines}\n{names}\n{}", js::sha256_hex(body));

    let scope = [day, region, service, "aws4_request"];
    let key = scope.iter().fold(format!("AWS4{}", keys.secret).into_bytes(), |key, part| js::hmac_sha256(&key, part.as_bytes()).to_vec());
    let scope = scope.join("/");
    let text = format!("AWS4-HMAC-SHA256\n{time}\n{scope}\n{}", js::sha256_hex(request));
    let signature = js::hex_encode(js::hmac_sha256(&key, text.as_bytes()));
    headers.push(("Authorization".into(), format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={signature}", keys.id)));
    Ok(headers)
}

/// `buildUrl(model, stream, 0, credentials)`
fn url(provider: &str, model: &str, stream: bool, region: &str) -> Result<String, Failed> {
    let (ours, hint) = if is_claude(provider) {
        (jsre!(r"(^|[./])anthropic\."), "an Anthropic model, e.g. \"us.anthropic.claude-sonnet-4-5-20250929-v1:0\"")
    } else {
        (jsre!(r"(^|[./])xai\."), "an xAI model, e.g. \"us.xai.grok-4.6\"")
    };
    if !ours.test(model) {
        return Err(Failed::new(format!(
            "Bedrock model {} is not supported by the {provider} provider, which expects {hint}. Model families on Bedrock \
             use different request and response shapes, so each gets its own provider entry rather than failing mid-stream \
             after the call is billed.",
            js::quote(model)
        )));
    }
    let action = if stream { "invoke-with-response-stream" } else { "invoke" };
    Ok(format!("https://bedrock-runtime.{region}.amazonaws.com/model/{}/{action}", escape(model)))
}

async fn keys_of(account: &Value) -> Result<Keys, Failed> {
    let profile = account.g("providerSpecificData").g("profile");
    if profile.t() { aws::keys(profile).await } else { keys(account) }
}
/// A question that shows whether Amazon knows the keys: address and headers.
pub async fn probe(account: &Value) -> Result<(String, Headers), Failed> {
    let region = region(account)?;
    let keys = keys_of(account).await?;
    let url = format!("https://bedrock.{region}.amazonaws.com/foundation-models");
    let headers = sign(&url, vec![("Accept".into(), "application/json".into())], b"", &keys, &region, SERVICE, js::now_ms())?;
    Ok((url, headers))
}
pub async fn ready(r: &Request<'_>) -> Result<Ready, Failed> {
    let region = region(r.credentials)?;
    let keys = keys_of(r.credentials).await?;
    let url = url(r.provider, r.model, r.stream, &region)?;
    // Model and way of answering are in the address.
    let mut body = r.body.clone();
    body.del("model");
    body.del("stream");
    if is_claude(r.provider) {
        body.set("anthropic_version", "bedrock-2023-05-31");
    }
    let text = wire::text(&body);
    let accept = if r.stream { "application/vnd.amazon.eventstream" } else { "application/json" };
    let headers = vec![("Content-Type".into(), "application/json".into()), ("Accept".into(), accept.into())];
    let headers = sign(&url, headers, &text, &keys, &region, SERVICE, js::now_ms())?;
    Ok(Ready { body: Arc::new(body), seen: Arc::new(r.body.clone()), url, headers, text })
}

// ── answer ──────────────────────────────────────────────────────────────────

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(b[at..at + 4].try_into().expect("four bytes"))
}
fn take<'a>(from: &mut &'a [u8], n: usize) -> Result<&'a [u8], String> {
    let (now, rest) = from.split_at_checked(n).ok_or("AWS EventStream header exceeds its declared bounds")?;
    *from = rest;
    Ok(now)
}
/// `parseEventFrame(data)`: the headers and the JSON of a frame whose first
/// twelve bytes were checked.
fn parse(frame: &[u8]) -> Result<(Value, Value), String> {
    let (data, sum) = frame.split_at(frame.len() - 4);
    if crc32fast::hash(data) != word(sum, 0) {
        return Err("AWS EventStream message CRC mismatch".into());
    }
    let (mut left, payload) = data[12..].split_at(word(data, 4) as usize);
    let (mut headers, mut names) = (js::empty(), Vec::new());
    while !left.is_empty() {
        let length = take(&mut left, 1)?[0] as usize;
        let (name, kind) = take(&mut left, length + 1)?.split_at(length);
        let name = decode(name);
        if names.contains(&name) {
            return Err(format!("AWS EventStream contains duplicate header: {name}"));
        }
        let value = match kind[0] {
            0 => Some(true.into()),
            1 => Some(false.into()),
            2 => Some(i8::from_be_bytes([take(&mut left, 1)?[0]]).into()),
            3 => Some(i16::from_be_bytes(take(&mut left, 2)?.try_into().expect("two bytes")).into()),
            4 => Some((word(take(&mut left, 4)?, 0) as i32).into()),
            5 | 8 => take(&mut left, 8).map(|_| None)?,
            9 => take(&mut left, 16).map(|_| None)?,
            kind @ (6 | 7) => {
                let size = take(&mut left, 2)?;
                let bytes = take(&mut left, usize::from(u16::from_be_bytes([size[0], size[1]])))?;
                Some(if kind == 7 { decode(bytes).into() } else { bytes.iter().enumerate().map(|(i, b)| (i.to_string(), Value::from(*b))).collect() })
            }
            kind => return Err(format!("AWS EventStream header {name} has unknown type {kind}")),
        };
        headers.set_opt(&name, value);
        names.push(name);
    }
    let text = decode(payload);
    if js::trim(&text).is_empty() {
        return Ok((headers, Value::Null));
    }
    let payload = js::parse(&text).map_err(|_| format!("AWS EventStream payload is not valid JSON ({})", vr_core::json_error::message(&text)))?;
    Ok((headers, payload))
}

/// Type and text of what went wrong. Amazon chooses both itself at times.
type Wrong = (Value, Value);
fn wrong(text: impl Into<String>) -> Wrong {
    ("api_error".into(), text.into().into())
}

/// Turns the binary frames of an answer into server-sent events:
/// `eventStreamToSse(upstream)`.
pub struct Frames {
    claude: bool,
    unread: BytesMut,
    /// Whether the event came that ends an answer.
    complete: bool,
    over: bool,
}
impl Frames {
    pub fn new(provider: &str) -> Self {
        Frames { claude: is_claude(provider), unread: BytesMut::new(), complete: false, over: false }
    }
    /// Whether there will be no more events.
    pub fn is_over(&self) -> bool {
        self.over
    }
    /// The events in what the provider sent next; `None` is the end.
    pub fn next(&mut self, came: Result<Option<Bytes>, Failed>) -> Vec<Bytes> {
        let mut out = Vec::new();
        let more = match came {
            Ok(Some(bytes)) => {
                self.unread.extend_from_slice(&bytes);
                self.read(&mut out).map(|()| true)
            }
            Ok(None) => self.end().map(|()| false),
            Err(e) => Err(wrong(format!("Bedrock stream read failed: {}", e.message))),
        };
        self.over = more != Ok(true);
        match more {
            Ok(false) if !self.claude => out.push(Bytes::from_static(b"data: [DONE]\n\n")),
            Ok(_) => {}
            Err((kind, message)) => {
                log::error("BEDROCK", format!("{}: {}", js::to_string(&kind), js::to_string(&message)));
                let error = obj! { "type": kind.clone(), "message": message };
                out.push(if self.claude {
                    event(Some("error"), &obj! { "type": "error", "error": error })
                } else {
                    event(None, &obj! { "error": js::spread(&error, &obj! { "code": kind }) })
                });
            }
        }
        out
    }
    fn end(&self) -> Result<(), Wrong> {
        if !self.unread.is_empty() {
            return Err(wrong("Bedrock stream ended mid-frame"));
        }
        if self.complete {
            return Ok(());
        }
        let missing = if self.claude { LAST } else { "any choice reported a finish_reason" };
        Err(wrong(format!("Bedrock stream ended before {missing}")))
    }
    fn read(&mut self, out: &mut Vec<Bytes>) -> Result<(), Wrong> {
        while self.unread.len() >= 12 {
            if crc32fast::hash(&self.unread[..8]) != word(&self.unread, 8) {
                return Err(wrong("Bedrock EventStream prelude CRC mismatch"));
            }
            let (total, headers) = (word(&self.unread, 0) as usize, word(&self.unread, 4) as usize);
            if !(16..=MAX_FRAME).contains(&total) || headers > MAX_HEADERS.min(total - 16) {
                return Err(wrong("Bedrock EventStream frame bounds are invalid"));
            }
            if self.unread.len() < total {
                break;
            }
            let (headers, payload) = parse(&self.unread.split_to(total)).map_err(wrong)?;
            if let Some(kind) = headers.g(":message-type").nes().filter(|k| matches!(*k, "exception" | "error")) {
                let first = |all: &[&Value], or: String| all.iter().find(|v| v.t()).map_or(or.into(), |v| (*v).clone());
                return Err((
                    first(&[headers.g(":exception-type"), headers.g(":error-code")], "api_error".into()),
                    first(&[payload.g("message"), payload.g("Message"), headers.g(":error-message")], format!("Bedrock returned an EventStream {kind}")),
                ));
            }
            if headers.g(":event-type") != "chunk" {
                let kind = headers.opt(":event-type").map_or("undefined".into(), js::stringify);
                log::warn("BEDROCK", format!("skipped unrecognised EventStream event type {kind}"));
                continue;
            }
            let encoded = payload.g("bytes");
            if !encoded.t() {
                return Err(wrong("Bedrock chunk frame carried no payload bytes"));
            }
            let text = decode(&js::b64_decode(encoded.s()));
            let Ok(data) = js::parse(&text) else {
                return Err(wrong(format!("Bedrock chunk was not valid JSON ({})", vr_core::json_error::message(&text))));
            };
            if self.claude {
                let kind = data.g("type");
                if !kind.t() {
                    return Err(wrong("Bedrock chunk decoded to an event with no type"));
                }
                out.push(event(Some(&js::to_string(kind)), &data));
                self.complete |= kind == LAST;
            } else {
                let Some(choices) = data.g("choices").as_array() else {
                    return Err(wrong("Bedrock chunk decoded without a `choices` array"));
                };
                out.push(event(None, &data));
                self.complete |= choices.iter().any(|c| c.g("finish_reason").t());
            }
        }
        Ok(())
    }
}
fn event(name: Option<&str>, data: &Value) -> Bytes {
    let name = name.map_or(String::new(), |n| format!("event: {n}\n"));
    Bytes::from(js::to_utf8(&format!("{name}data: {}\n\n", js::stringify(data))).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The examples of `tests/unit/aws-sigv4.test.js`, checked there against
    /// another implementation.
    #[test]
    fn signatures() {
        let keys = Keys { id: "AKIDEXAMPLE".into(), secret: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(), session: String::new() };
        let now = js::date_parse("2015-08-30T12:36:00Z").unwrap();
        let signature = |url: &str, headers: &[(&str, &str)], body: &str, service: &str| {
            let headers = headers.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
            let signed = sign(url, headers, body.as_bytes(), &keys, "us-east-1", service, now).unwrap();
            assert_eq!(crate::http::get(&signed, "x-amz-date"), Some("20150830T123600Z"));
            crate::http::get(&signed, "authorization").unwrap().to_owned()
        };
        let body = "Action=ListUsers&Version=2010-05-08";
        let headers = [("Content-Type", "application/x-www-form-urlencoded; charset=utf-8"), ("Content-Length", "35")];
        assert_eq!(
            signature("https://iam.amazonaws.com/", &headers, body, "iam"),
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/iam/aws4_request, \
             SignedHeaders=content-length;content-type;host;x-amz-date, \
             Signature=afcae41d2eaf39c1b479fff3b5ae64d6806f975e7b6efb60038301a42c8dcb14"
        );
        let url = url("bedrock", "us.anthropic.claude-sonnet-4-20250514-v1:0", true, "us-east-1").unwrap();
        assert_eq!(
            signature(&url, &[("Content-Type", "application/json")], r#"{"anthropic_version":"bedrock-2023-05-31","messages":[]}"#, SERVICE),
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/bedrock/aws4_request, \
             SignedHeaders=content-type;host;x-amz-date, \
             Signature=53d28679a943780f541a376e6ae08bb2b10379169a756a881a166d63132c94ab"
        );
    }
}
