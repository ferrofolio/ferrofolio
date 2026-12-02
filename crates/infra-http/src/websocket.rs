// SPDX-License-Identifier: AGPL-3.0-only

//! The first text message of a WebSocket (RFC 6455), as justETF's live quotes
//! arrive: the opening handshake over the shared client's connection (an HTTP/1.1
//! upgrade, `wss` over TLS), the server's accept key checked, then frames read
//! until a text message is complete. No extension is offered, so frames arrive
//! uncompressed; the connection is dropped after the message.

use bytes::Bytes;
use http::header::{CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, UPGRADE, USER_AGENT};
use http::{HeaderName, HeaderValue, Method};
use http_body_util::Full;
use hyper_util::rt::TokioIo;
use tokio::io::AsyncReadExt;

use crate::{Client, Error};

/// The GUID RFC 6455 appends to the key.
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// The bound on a message.
const MAX_MESSAGE: usize = 1024 * 1024;

/// Standard Base64 with padding.
pub fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let symbol = |index: u32| {
        ALPHABET
            .get(usize::try_from(index & 63).unwrap_or(0))
            .map_or('=', |byte| char::from(*byte))
    };
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let value = chunk
            .iter()
            .enumerate()
            .fold(0_u32, |value, (index, byte)| {
                value | (u32::from(*byte) << (16 - 8 * u32::try_from(index).unwrap_or(0)))
            });
        out.push(symbol(value >> 18));
        out.push(symbol(value >> 12));
        out.push(if chunk.len() > 1 {
            symbol(value >> 6)
        } else {
            '='
        });
        out.push(if chunk.len() > 2 { symbol(value) } else { '=' });
    }
    out
}

/// SHA-1 (FIPS 180-4), only for the accept key of the handshake.
pub fn sha1(message: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let mut padded = message.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    let bits = u64::try_from(message.len()).unwrap_or(0).wrapping_mul(8);
    padded.extend_from_slice(&bits.to_be_bytes());
    for block in padded.as_chunks::<64>().0 {
        let mut words = [0_u32; 80];
        for (word, bytes) in words.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for index in 16..80 {
            let value = [3, 8, 14, 16]
                .iter()
                .map(|back| words.get(index - back).copied().unwrap_or(0))
                .fold(0, |acc, word| acc ^ word);
            if let Some(word) = words.get_mut(index) {
                *word = value.rotate_left(1);
            }
        }
        let [mut a, mut b, mut c, mut d, mut e] = state;
        for (index, word) in words.iter().enumerate() {
            let (f, k) = match index {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6_u32),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = next;
        }
        for (value, add) in state.iter_mut().zip([a, b, c, d, e]) {
            *value = value.wrapping_add(add);
        }
    }
    let mut digest = [0_u8; 20];
    for (bytes, value) in digest.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        *bytes = value.to_be_bytes();
    }
    digest
}

/// The `Sec-WebSocket-Accept` a server answers to a key.
pub fn accept_key(key: &str) -> String {
    base64(&sha1(format!("{key}{GUID}").as_bytes()))
}

impl Client {
    /// Opens a WebSocket at `url` (`ws://` or `wss://`) with the headers and
    /// returns its first text message, `None` when the server closes it first.
    /// The client's deadline covers everything; the caller may bound it further.
    pub async fn first_websocket_text(
        &self,
        url: &str,
        headers: &[(HeaderName, HeaderValue)],
    ) -> Result<Option<String>, Error> {
        let http_url = if let Some(rest) = url.strip_prefix("wss://") {
            format!("https://{rest}")
        } else if let Some(rest) = url.strip_prefix("ws://") {
            format!("http://{rest}")
        } else {
            return Err(Error::InvalidUrl(url.to_owned()));
        };
        let uri = crate::url::parse(&http_url)?;
        let shown = crate::display_url(&uri);
        let failed = |reason: String| Error::Request {
            url: shown.clone(),
            reason,
        };
        let mut nonce = [0_u8; 16];
        getrandom::fill(&mut nonce).map_err(|error| failed(error.to_string()))?;
        let key = base64(&nonce);
        let (client, user_agent) = self.raw();
        let mut builder = http::Request::builder()
            .method(Method::GET)
            .uri(uri.clone())
            .header(CONNECTION, "Upgrade")
            .header(UPGRADE, "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header(SEC_WEBSOCKET_KEY, key.as_str());
        if !headers.iter().any(|(name, _)| name == USER_AGENT) {
            builder = builder.header(USER_AGENT, user_agent.clone());
        }
        for (name, value) in headers {
            builder = builder.header(name, value);
        }
        let request = builder
            .body(Full::new(Bytes::new()))
            .map_err(|error| failed(error.to_string()))?;
        let work = async {
            let response = client
                .request(request)
                .await
                .map_err(|error| failed(crate::error_chain(&error)))?;
            if response.status() != http::StatusCode::SWITCHING_PROTOCOLS {
                return Err(Error::Status {
                    url: shown.clone(),
                    status: response.status().as_u16(),
                });
            }
            let accepted = response
                .headers()
                .get(SEC_WEBSOCKET_ACCEPT)
                .and_then(|value| value.to_str().ok());
            if accepted != Some(accept_key(&key).as_str()) {
                return Err(failed(
                    "the server did not accept the WebSocket key".to_owned(),
                ));
            }
            let upgraded = hyper::upgrade::on(response)
                .await
                .map_err(|error| failed(error.to_string()))?;
            read_text(TokioIo::new(upgraded))
                .await
                .map_err(|error| failed(error.to_string()))
        };
        match tokio::time::timeout(self.inner.config.timeout, work).await {
            Ok(result) => result,
            Err(_) => Err(Error::Timeout { url: shown }),
        }
    }
}

/// Reads frames until a text message is complete; control frames are skipped
/// and a close ends the read without a message.
async fn read_text<R: tokio::io::AsyncRead + Unpin>(
    mut stream: R,
) -> std::io::Result<Option<String>> {
    let invalid =
        |reason: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, reason.to_owned());
    let mut message: Vec<u8> = Vec::new();
    let mut in_text = false;
    loop {
        let mut head = [0_u8; 2];
        stream.read_exact(&mut head).await?;
        let [first, second] = head;
        let fin = first & 0x80 != 0;
        let opcode = first & 0x0F;
        let masked = second & 0x80 != 0;
        let length = match second & 0x7F {
            126 => u64::from(stream.read_u16().await?),
            127 => stream.read_u64().await?,
            short => u64::from(short),
        };
        let length = usize::try_from(length).map_err(|_| invalid("frame too large"))?;
        if length > MAX_MESSAGE || message.len() + length > MAX_MESSAGE {
            return Err(invalid("message too large"));
        }
        let mut mask = [0_u8; 4];
        if masked {
            stream.read_exact(&mut mask).await?;
        }
        let mut payload = vec![0_u8; length];
        stream.read_exact(&mut payload).await?;
        if masked {
            for (byte, key) in payload.iter_mut().zip(mask.iter().cycle()) {
                *byte ^= key;
            }
        }
        match opcode {
            0x8 => return Ok(None),
            0x9 | 0xA => continue,
            0x1 => {
                message = payload;
                in_text = true;
            }
            0x0 if in_text => message.extend_from_slice(&payload),
            // Binary or unexpected continuation frames are not quotes.
            _ => {
                in_text = false;
                message.clear();
                continue;
            }
        }
        if fin && in_text {
            return String::from_utf8(message)
                .map(Some)
                .map_err(|_| invalid("a text message that is not UTF-8"));
        }
    }
}

/// A server's unmasked text frame, for the fake upstream.
pub fn text_frame(text: &str) -> Vec<u8> {
    let payload = text.as_bytes();
    let mut frame = vec![0x81_u8];
    match payload.len() {
        length @ 0..=125 => frame.push(u8::try_from(length).unwrap_or(0)),
        length @ 126..=65535 => {
            frame.push(126);
            frame.extend_from_slice(&u16::try_from(length).unwrap_or(0).to_be_bytes());
        }
        length => {
            frame.push(127);
            frame.extend_from_slice(&u64::try_from(length).unwrap_or(0).to_be_bytes());
        }
    }
    frame.extend_from_slice(payload);
    frame
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn computes_the_rfc_accept_key() {
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[tokio::test]
    async fn reads_fragmented_text_after_a_ping() {
        let mut bytes = vec![0x89, 0x00];
        bytes.extend_from_slice(&[0x01, 0x03]);
        bytes.extend_from_slice(b"{\"a");
        bytes.extend_from_slice(&[0x80, 0x03]);
        bytes.extend_from_slice(b"\":1");
        assert_eq!(
            read_text(bytes.as_slice()).await.unwrap().as_deref(),
            Some("{\"a\":1")
        );
        assert_eq!(
            read_text(text_frame("x").as_slice())
                .await
                .unwrap()
                .as_deref(),
            Some("x")
        );
        assert_eq!(read_text([0x88_u8, 0x00].as_slice()).await.unwrap(), None);
    }
}
