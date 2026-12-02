// SPDX-License-Identifier: AGPL-3.0-only

//! The RS256 JWT Enable Banking authenticates an application with, as PyJWT's
//! `jwt.encode(payload, private_key, algorithm="RS256", headers=headers)` writes
//! it: the header with sorted keys, the claims in their order, both as compact
//! JSON, signed with RSASSA-PKCS1-v1_5 and SHA-256 by `ring`, which reads the
//! private key as PKCS #8 (`BEGIN PRIVATE KEY`) or PKCS #1 (`BEGIN RSA PRIVATE
//! KEY`), the two forms of an unencrypted RSA key in PEM. The key is never
//! logged; an error names no part of it.

use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};

use crate::base64;

/// `JWT_ISSUER`, `JWT_AUDIENCE` and `JWT_TTL_SECONDS` of the client.
pub const ISSUER: &str = "enablebanking.com";
pub const AUDIENCE: &str = "api.enablebanking.com";
pub const TTL_SECONDS: i64 = 3600;

/// The key could not be read or used; PyJWT fails in the same cases with its
/// own exceptions, which the client answers with `INVALID_PRIVATE_KEY`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidKey;

/// The DER of the first PEM block of the text whose label names a private key,
/// as OpenSSL's reader skips text before it. An encrypted key, which PyJWT
/// cannot read without a password, is refused.
fn pem_private_key(text: &str) -> Result<(bool, Vec<u8>), InvalidKey> {
    for (label, pkcs8) in [("PRIVATE KEY", true), ("RSA PRIVATE KEY", false)] {
        let begin = format!("-----BEGIN {label}-----");
        let end = format!("-----END {label}-----");
        let Some(start) = text.find(&begin) else {
            continue;
        };
        let body = text.get(start + begin.len()..).ok_or(InvalidKey)?;
        let stop = body.find(&end).ok_or(InvalidKey)?;
        let body = body.get(..stop).ok_or(InvalidKey)?;
        if body.contains(':') {
            // `Proc-Type: 4,ENCRYPTED` and its siblings.
            return Err(InvalidKey);
        }
        return base64::pem_decode(body)
            .map(|der| (pkcs8, der))
            .ok_or(InvalidKey);
    }
    Err(InvalidKey)
}

/// `json.dumps(text)`, as PyJWT writes the strings of its JSON.
fn json_str(text: &str) -> String {
    let mut out = String::from("\"");
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(character),
            _ => {
                let mut units = [0u16; 2];
                for unit in character.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
    out
}

/// `_build_jwt()` at `now`, seconds since 1970: the header names the application
/// as `kid`.
pub fn build(application_id: &str, private_key: &str, now: i64) -> Result<String, InvalidKey> {
    let (pkcs8, der) = pem_private_key(private_key)?;
    let key = if pkcs8 {
        RsaKeyPair::from_pkcs8(&der)
    } else {
        RsaKeyPair::from_der(&der)
    }
    .map_err(|_| InvalidKey)?;
    let header = format!(
        "{{\"alg\":\"RS256\",\"kid\":{},\"typ\":\"JWT\"}}",
        json_str(application_id)
    );
    let claims = format!(
        "{{\"iss\":\"{ISSUER}\",\"aud\":\"{AUDIENCE}\",\"iat\":{now},\"exp\":{}}}",
        now.saturating_add(TTL_SECONDS)
    );
    let signing_input = format!(
        "{}.{}",
        base64::urlsafe_encode(header.as_bytes()),
        base64::urlsafe_encode(claims.as_bytes())
    );
    let mut signature = vec![0u8; key.public().modulus_len()];
    key.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        signing_input.as_bytes(),
        &mut signature,
    )
    .map_err(|_| InvalidKey)?;
    Ok(format!(
        "{signing_input}.{}",
        base64::urlsafe_encode(&signature)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_what_is_not_a_private_key() {
        assert_eq!(build("app", "not a key", 0), Err(InvalidKey));
        assert_eq!(
            build(
                "app",
                "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----",
                0
            ),
            Err(InvalidKey)
        );
        assert_eq!(
            build(
                "app",
                "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\n\nAAAA\n-----END RSA PRIVATE KEY-----",
                0
            ),
            Err(InvalidKey)
        );
        assert_eq!(json_str("a\"é"), "\"a\\\"\\u00e9\"");
    }
}
