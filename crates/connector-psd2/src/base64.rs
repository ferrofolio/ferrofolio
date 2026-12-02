// SPDX-License-Identifier: AGPL-3.0-only

//! Base64 as Python's `base64` module writes and reads it, for the signed state of
//! the callback (URL-safe, without padding) and the body of a PEM key.

const STANDARD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL_SAFE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn encode_with(bytes: &[u8], alphabet: &[u8; 64], pad: bool) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk.first().copied().unwrap_or(0);
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let triple = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        let symbols = chunk.len() + 1;
        for index in 0..4 {
            if index < symbols {
                let six = (triple >> (18 - 6 * index)) & 0x3f;
                if let Some(symbol) = alphabet.get(six as usize) {
                    out.push(char::from(*symbol));
                }
            } else if pad {
                out.push('=');
            }
        }
    }
    out
}

/// `base64.urlsafe_b64encode(raw).decode().rstrip("=")`.
pub fn urlsafe_encode(bytes: &[u8]) -> String {
    encode_with(bytes, URL_SAFE, false)
}

fn value_of(symbol: u8, alphabet: &[u8; 64]) -> Option<u32> {
    alphabet
        .iter()
        .position(|candidate| *candidate == symbol)
        .and_then(|position| u32::try_from(position).ok())
}

/// Decodes Base64 in `alphabet`, padding optional; `None` for any other symbol
/// or a length no encoding has.
fn decode_with(text: &str, alphabet: &[u8; 64]) -> Option<Vec<u8>> {
    let symbols: Vec<u8> = text.bytes().filter(|byte| *byte != b'=').collect();
    if symbols.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(symbols.len() * 3 / 4);
    for chunk in symbols.chunks(4) {
        let mut accumulator = 0u32;
        for (index, symbol) in chunk.iter().enumerate() {
            accumulator |= value_of(*symbol, alphabet)? << (18 - 6 * index);
        }
        let bytes = accumulator.to_be_bytes();
        let count = chunk.len() - 1;
        out.extend(bytes.get(1..1 + count)?);
    }
    Some(out)
}

/// `base64.urlsafe_b64decode(text + padding)` of a text this server encoded.
pub fn urlsafe_decode(text: &str) -> Option<Vec<u8>> {
    decode_with(text, URL_SAFE)
}

/// The body of a PEM block: standard Base64 with any whitespace.
pub fn pem_decode(text: &str) -> Option<Vec<u8>> {
    let compact: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    decode_with(&compact, STANDARD)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_like_python() {
        assert_eq!(urlsafe_encode(b""), "");
        assert_eq!(urlsafe_encode(b"f"), "Zg");
        assert_eq!(urlsafe_encode(b"fo"), "Zm8");
        assert_eq!(urlsafe_encode(b"foo"), "Zm9v");
        assert_eq!(urlsafe_encode(&[0xfb, 0xff]), "-_8");
        for sample in [&b""[..], b"f", b"fo", b"foo", b"foob", &[0xfb, 0xff, 0x00]] {
            assert_eq!(urlsafe_decode(&urlsafe_encode(sample)).unwrap(), sample);
        }
        assert_eq!(pem_decode("Zm9v\nYmFy\n").unwrap(), b"foobar");
        assert_eq!(pem_decode("Zm8=").unwrap(), b"fo");
        assert!(urlsafe_decode("Z").is_none());
        assert!(urlsafe_decode("Z+").is_none());
    }
}
