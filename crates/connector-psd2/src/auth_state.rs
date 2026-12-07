// SPDX-License-Identifier: AGPL-3.0-only

//! The signed state of the bank's callback, the port of
//! `ferrofolio/infrastructure/client/financial/enablebanking/auth_state.py`.
//!
//! The state carries the external entity and the URL the browser is sent back to,
//! signed with HMAC-SHA256 under a key of the process, so that the callback only
//! redirects to URLs this server issued. Rust and Python share the key: the
//! server creates it and hands it to Python (`FERROFOLIO_AUTH_STATE_KEY`), so a
//! callback that either serves verifies a state either issued.

use ring::hmac;

use crate::base64;
use crate::urls;

/// `EXTERNAL_COMPLETE_DEEPLINK`.
pub const EXTERNAL_COMPLETE_DEEPLINK: &str = "ferrofolio://external/complete";
/// The variable Python reads the key from, as 64 hex digits.
pub const KEY_VARIABLE: &str = "FERROFOLIO_AUTH_STATE_KEY";
const SEPARATOR: char = '~';
const SIGNATURE_BYTES: usize = 16;

/// The signing key. Its `Debug` output does not show it.
#[derive(Clone)]
pub struct StateKey {
    bytes: [u8; 32],
}

impl std::fmt::Debug for StateKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StateKey(<redacted>)")
    }
}

impl StateKey {
    pub fn new(bytes: [u8; 32]) -> Self {
        StateKey { bytes }
    }

    /// A key from the operating system's CSPRNG, `secrets.token_bytes(32)`.
    pub fn random() -> Option<Self> {
        let rng = ring::rand::SystemRandom::new();
        let bytes: [u8; 32] = ring::rand::generate(&rng).ok()?.expose();
        Some(StateKey { bytes })
    }

    /// The key as the hex digits Python reads from `KEY_VARIABLE`.
    pub fn to_hex(&self) -> String {
        self.bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// The key of 64 hex digits.
    pub fn from_hex(text: &str) -> Option<Self> {
        if text.len() != 64 {
            return None;
        }
        let mut bytes = [0u8; 32];
        for (index, byte) in bytes.iter_mut().enumerate() {
            let pair = text.get(index * 2..index * 2 + 2)?;
            *byte = u8::from_str_radix(pair, 16).ok()?;
        }
        Some(StateKey { bytes })
    }

    /// `_sign(payload)`: the first 16 bytes of the HMAC, URL-safe Base64.
    fn sign(&self, payload: &str) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.bytes);
        let tag = hmac::sign(&key, payload.as_bytes());
        base64::urlsafe_encode(tag.as_ref().get(..SIGNATURE_BYTES).unwrap_or_default())
    }

    /// `build_auth_state(external_entity_id, completion_url)`.
    pub fn build(&self, external_entity_id: &str, completion_url: Option<&str>) -> String {
        let encoded = completion_url
            .filter(|url| !url.is_empty())
            .map(|url| base64::urlsafe_encode(url.as_bytes()))
            .unwrap_or_default();
        let payload = format!("{external_entity_id}{SEPARATOR}{encoded}");
        let signature = self.sign(&payload);
        format!("{payload}{SEPARATOR}{signature}")
    }

    /// `parse_auth_state(state)`: the external entity and the completion URL.
    pub fn parse(&self, state: Option<&str>) -> Result<(String, Option<String>), InvalidState> {
        let state = state
            .filter(|state| !state.is_empty())
            .ok_or(InvalidState::Rejected("Missing state"))?;
        let parts: Vec<&str> = state.split(SEPARATOR).collect();
        let [external_entity_id, encoded, signature] = parts.as_slice() else {
            return Err(InvalidState::Rejected("Malformed state"));
        };
        let payload = format!("{external_entity_id}{SEPARATOR}{encoded}");
        // `hmac.compare_digest` of two ASCII texts.
        let expected = self.sign(&payload);
        if external_entity_id.is_empty()
            || !signature.is_ascii()
            || !constant_time_eq(signature.as_bytes(), expected.as_bytes())
        {
            return Err(InvalidState::Rejected("Invalid state signature"));
        }
        if encoded.is_empty() {
            return Ok(((*external_entity_id).to_owned(), None));
        }
        let url = base64::urlsafe_decode(encoded)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .ok_or(InvalidState::Rejected("Malformed completion URL"))?;
        match urls::is_allowed_completion_url(&url, EXTERNAL_COMPLETE_DEEPLINK) {
            Ok(true) => Ok(((*external_entity_id).to_owned(), Some(url))),
            Ok(false) => Err(InvalidState::Rejected("Completion URL not allowed")),
            Err(()) => Err(InvalidState::NeedsPython),
        }
    }
}

/// Why a state is not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidState {
    /// `InvalidAuthState` with its message: the callback answers `400`.
    Rejected(&'static str),
    /// `urlsplit` would decide with a check Rust leaves to Python.
    NeedsPython,
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_state_round_trips_and_rejects_tampering() {
        let key = StateKey::new([7; 32]);
        let state = key.build("abc", Some("http://host/done"));
        assert_eq!(
            key.parse(Some(&state)).unwrap(),
            ("abc".to_owned(), Some("http://host/done".to_owned()))
        );
        let other = StateKey::new([8; 32]);
        assert_eq!(
            other.parse(Some(&state)),
            Err(InvalidState::Rejected("Invalid state signature"))
        );
        assert_eq!(key.parse(Some("")), Err(InvalidState::Rejected("Missing state")));
        assert_eq!(key.parse(Some("a~b")), Err(InvalidState::Rejected("Malformed state")));
        assert_eq!(StateKey::from_hex(&key.to_hex()).unwrap().bytes, key.bytes);
        assert!(!format!("{key:?}").contains('7'));
    }

    #[test]
    fn a_state_with_a_known_key_matches_python() {
        // tests/unit/infrastructure/client/financial/enablebanking/test_auth_state.py
        // builds the same states with the same key.
        let key = StateKey::new([7; 32]);
        assert_eq!(key.build("abc", None), "abc~~1HKn3fAyjD1_V003YDza2A");
        assert_eq!(
            key.build("abc", Some("http://host/done")),
            "abc~aHR0cDovL2hvc3QvZG9uZQ~Woaxh1CfpmYE0bpSMwQkFg"
        );
    }
}
