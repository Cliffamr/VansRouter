//! Signed tokens: the ones the dashboard gives out (`dashboardSession.js`), and
//! those of an OpenID provider, which are checked the way `jose` does it.

use vr_core::js::{self, J, Value};
use vr_core::json_error;

/// The secret behind the dashboard's own tokens (`loadJwtSecret`). Without one in
/// the environment there is a file, which Node writes as well.
pub fn secret(data_dir: &std::path::Path) -> Vec<u8> {
    if let Some(own) = js::env("JWT_SECRET").filter(|s| !s.is_empty()) {
        return own.into_bytes();
    }
    let file = data_dir.join("jwt-secret");
    let read = || std::fs::read_to_string(&file).ok().map(|s| js::trim(&s).to_owned()).filter(|s| !s.is_empty());
    read().or_else(|| {
        crate::files::create_private(&file, &js::random_hex(32)).ok()?;
        read()
    })
    .unwrap_or_default()
    .into_bytes()
}

/// A token that is good for `seconds`; `None` without a secret.
pub fn make(mut claims: Value, seconds: i64, secret: &[u8]) -> Option<String> {
    use vr_core::js::JMut;
    let now = js::now_s();
    claims.set("iat", now);
    claims.set("exp", now + seconds);
    let signed = format!("{}.{}", js::b64url(r#"{"alg":"HS256"}"#), js::b64url(js::to_utf8(&js::stringify(&claims)).as_bytes()));
    (!secret.is_empty()).then(|| format!("{signed}.{}", js::b64url(js::hmac_sha256(secret, signed.as_bytes()))))
}

fn object(part: &str) -> Option<Value> {
    js::b64url_decode(part).and_then(|b| js::parse_bytes(&b).ok()).filter(Value::is_object)
}
/// What one of our own tokens says, if it is good.
pub fn read(token: &str, secret: &[u8], now: f64) -> Option<Value> {
    let (signed, signature) = token.rsplit_once('.')?;
    let (header, claims) = signed.split_once('.')?;
    let own = js::hmac_sha256(secret, signed.as_bytes());
    if secret.is_empty() || !same(&js::b64url_decode(signature)?, &own) {
        return None;
    }
    let (header, claims) = (object(header)?, object(claims)?);
    let is_fine = header.g("alg") == "HS256" && !header.has("crit") && claims.g("exp").num().is_some() && in_time(&claims, now).is_ok();
    is_fine.then_some(claims)
}
/// Whether somebody who knows the secret made it, whatever it says.
pub fn is_ours(token: &str, secret: &[u8]) -> bool {
    use ring::hmac::{verify, Key, HMAC_SHA256, HMAC_SHA384, HMAC_SHA512};
    let Some((signature, signed)) = token.rsplit_once('.').and_then(|(signed, s)| Some((js::b64url_decode(s)?, signed))) else { return false };
    !secret.is_empty() && [HMAC_SHA256, HMAC_SHA384, HMAC_SHA512].iter().any(|kind| verify(&Key::new(*kind, secret), signed.as_bytes(), &signature).is_ok())
}
/// Whether its time is over, so that nobody takes it any more.
pub fn has_ended(token: &str, now: f64) -> bool {
    let claims = token.split('.').nth(1).and_then(object);
    claims.is_some_and(|c| c.g("exp").num().is_some_and(|t| t <= now))
}
/// Compares every byte, so the time taken says nothing.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}
fn in_time(claims: &Value, now: f64) -> Result<(), String> {
    for key in ["iat", "nbf", "exp"] {
        if claims.has(key) && claims.g(key).num().is_none() {
            return Err(format!("\"{key}\" claim must be a number"));
        }
        let at = claims.g(key).num();
        if (key == "nbf" && at.is_some_and(|t| t > now)) || (key == "exp" && at.is_some_and(|t| t <= now)) {
            return Err(format!("\"{key}\" claim timestamp check failed"));
        }
    }
    Ok(())
}

// ── tokens of an OpenID provider ────────────────────────────────────────────

/// How a signature is made, and what a key for it looks like.
fn method(alg: &str) -> Option<(&'static str, Option<&'static str>, &'static dyn ring::signature::VerificationAlgorithm)> {
    use ring::signature::*;
    Some(match alg {
        "RS256" => ("RSA", None, &RSA_PKCS1_2048_8192_SHA256),
        "RS384" => ("RSA", None, &RSA_PKCS1_2048_8192_SHA384),
        "RS512" => ("RSA", None, &RSA_PKCS1_2048_8192_SHA512),
        "PS256" => ("RSA", None, &RSA_PSS_2048_8192_SHA256),
        "PS384" => ("RSA", None, &RSA_PSS_2048_8192_SHA384),
        "PS512" => ("RSA", None, &RSA_PSS_2048_8192_SHA512),
        "ES256" => ("EC", Some("P-256"), &ECDSA_P256_SHA256_FIXED),
        "ES384" => ("EC", Some("P-384"), &ECDSA_P384_SHA384_FIXED),
        "EdDSA" | "Ed25519" => ("OKP", Some("Ed25519"), &ED25519),
        _ => return None,
    })
}
/// The key of a set that a token was signed with (`LocalJWKSet.getKey`).
fn key_for<'a>(set: &'a Value, header: &Value, kty: &str, curve: Option<&str>) -> Result<&'a Value, String> {
    if !set.g("keys").is_array() || !set.g("keys").arr().iter().all(Value::is_object) {
        return Err("JSON Web Key Set malformed".into());
    }
    let same = |k: &Value, name: &str, want: &Value| !k.g(name).is_string() || k.g(name) == want;
    let mut fits = set.g("keys").arr().iter().filter(|k| {
        k.g("kty") == kty
            && (!header.g("kid").is_string() || k.g("kid") == header.g("kid"))
            && same(k, "alg", header.g("alg"))
            && same(k, "use", &"sig".into())
            && (!k.g("key_ops").is_array() || k.g("key_ops").arr().iter().any(|o| o == "verify"))
            && curve.is_none_or(|c| k.g("crv") == c)
    });
    let first = fits.next().ok_or("no applicable key found in the JSON Web Key Set")?;
    if fits.next().is_some() { Err("multiple matching keys found in the JSON Web Key Set".into()) } else { Ok(first) }
}
fn is_signed(alg: &'static dyn ring::signature::VerificationAlgorithm, key: &Value, text: &[u8], signature: &[u8]) -> Option<bool> {
    let part = |name: &str| js::b64url_decode(key.g(name).s()).filter(|b| !b.is_empty());
    if key.g("kty") == "RSA" {
        // A number in DER: no zeros in front, but one where it would seem negative.
        let number = |mut b: Vec<u8>| {
            b.drain(..b.iter().take_while(|x| **x == 0).count());
            if b.first().is_some_and(|x| *x > 127) {
                b.insert(0, 0);
            }
            tagged(2, b)
        };
        let der = tagged(0x30, [number(part("n")?), number(part("e")?)].concat());
        return Some(ring::signature::UnparsedPublicKey::new(alg, der).verify(text, signature).is_ok());
    }
    let mut point = part("x")?;
    if key.g("kty") == "EC" {
        point = [vec![4], point, part("y")?].concat();
    }
    Some(ring::signature::UnparsedPublicKey::new(alg, point).verify(text, signature).is_ok())
}
fn tagged(tag: u8, content: Vec<u8>) -> Vec<u8> {
    let size = content.len().to_be_bytes();
    let size: Vec<u8> = size.into_iter().skip_while(|b| *b == 0).collect();
    let length = if content.len() < 128 { vec![content.len() as u8] } else { [vec![0x80 | size.len() as u8], size].concat() };
    [vec![tag], length, content].concat()
}
/// A token whose signature nobody has looked at yet.
pub struct Token<'a> {
    head: Value,
    signed: &'a str,
    claims: &'a str,
    signature: &'a str,
}
impl<'a> Token<'a> {
    pub fn of(token: &'a str) -> Result<Token<'a>, String> {
        let parts: Vec<&str> = token.split('.').collect();
        let [header, claims, signature] = parts[..] else { return Err("Invalid Compact JWS".into()) };
        let head = object(header).ok_or("JWS Protected Header is invalid")?;
        if head.has("crit") {
            let names = head.g("crit").arr();
            if names.is_empty() || !names.iter().all(|n| n.nes().is_some()) {
                return Err("\"crit\" (Critical) Header Parameter MUST be an array of non-empty strings when present".into());
            }
            return Err(format!("Extension Header Parameter \"{}\" is not recognized", names[0].s()));
        }
        head.g("alg").nes().ok_or("JWS \"alg\" (Algorithm) Header Parameter missing or invalid")?;
        Ok(Token { head, signed: &token[..header.len() + 1 + claims.len()], claims, signature })
    }
    /// `jwtVerify(token, keys, { issuer, audience })`; the error is its text.
    pub fn verify(&self, set: &Value, issuer: &Value, audience: &str, now: f64) -> Result<Value, String> {
        let (kty, curve, check) = method(self.head.g("alg").s()).ok_or("Unsupported \"alg\" value for a JSON Web Key Set")?;
        let key = key_for(set, &self.head, kty, curve)?;
        let signature = js::b64url_decode(self.signature).ok_or("Failed to base64url decode the signature")?;
        if !is_signed(check, key, self.signed.as_bytes(), &signature).ok_or("Invalid keyData")? {
            return Err("signature verification failed".into());
        }
        let claims = object(self.claims).ok_or("JWT Claims Set must be a top-level JSON object")?;
        for name in ["iss", "aud"] {
            if !claims.has(name) {
                return Err(format!("missing required \"{name}\" claim"));
            }
        }
        if issuer.t() && claims.g("iss") != issuer {
            return Err("unexpected \"iss\" claim value".into());
        }
        if claims.g("aud") != audience && !claims.g("aud").arr().iter().any(|a| a == audience) {
            return Err("unexpected \"aud\" claim value".into());
        }
        in_time(&claims, now)?;
        Ok(claims)
    }
}

/// `response.json()` of a text that should be one.
pub fn json(text: &str) -> Result<Value, String> {
    js::parse(text).map_err(|_| json_error::message(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vr_core::obj;

    #[test]
    fn what_is_made_can_be_read() {
        let now = js::now_s() as f64;
        let token = make(obj! { "authenticated": true, "oidcName": "Ünal 😀" }, 60, b"rahasia").unwrap();
        assert_eq!(read(&token, b"rahasia", now).unwrap().g("oidcName"), "Ünal 😀");
        assert!(read(&token, b"lain", now).is_none());
        assert!(read(&token, b"rahasia", now + 61.0).is_none());
        assert!(make(obj! {}, 60, b"").is_none());
        assert!(is_ours(&token, b"rahasia") && !is_ours(&token, b"lain") && !is_ours("a.b.", b"rahasia") && !is_ours("", b""));
    }
    #[test]
    fn keys_are_written_the_way_ring_reads_them() {
        assert_eq!(tagged(2, vec![1, 0, 1]), [2, 3, 1, 0, 1]);
        assert_eq!(tagged(2, vec![7; 200])[..3], [2, 0x81, 200]);
        assert_eq!(tagged(2, vec![7; 257])[..4], [2, 0x82, 1, 1]);
    }
}
