//! WebAuthn in the browser. The backend sends options with base64url
//! strings; `navigator.credentials` wants ArrayBuffers, so a small JS shim
//! converts in both directions.

use crate::t;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

use crate::problem::{Problem, excerpt};

#[wasm_bindgen(inline_js = r#"
const b64 = (s) => Uint8Array.from(atob(s.replace(/-/g, "+").replace(/_/g, "/").padEnd(Math.ceil(s.length / 4) * 4, "=")), (c) => c.charCodeAt(0)).buffer;
const enc = (buf) => btoa(String.fromCharCode(...new Uint8Array(buf))).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
export function passkeys_supported() { return !!(window.PublicKeyCredential && navigator.credentials); }
export async function passkey_create(json) {
  const opts = JSON.parse(json);
  const pk = opts.publicKey;
  pk.challenge = b64(pk.challenge);
  pk.user.id = b64(pk.user.id);
  (pk.excludeCredentials || []).forEach((c) => (c.id = b64(c.id)));
  // Ask for a discoverable credential so login works without a username;
  // authenticators that cannot store one still register.
  pk.authenticatorSelection = Object.assign({}, pk.authenticatorSelection, { residentKey: "preferred", requireResidentKey: false });
  const cred = await navigator.credentials.create({ publicKey: pk });
  return JSON.stringify({
    id: cred.id, rawId: enc(cred.rawId), type: cred.type,
    extensions: cred.getClientExtensionResults(),
    response: {
      attestationObject: enc(cred.response.attestationObject),
      clientDataJSON: enc(cred.response.clientDataJSON),
      transports: cred.response.getTransports ? cred.response.getTransports() : [],
    },
  });
}
export async function passkey_get(json) {
  const opts = JSON.parse(json);
  const pk = opts.publicKey;
  pk.challenge = b64(pk.challenge);
  (pk.allowCredentials || []).forEach((c) => (c.id = b64(c.id)));
  // Started by a button, not by autofill.
  const cred = await navigator.credentials.get({ publicKey: pk });
  return JSON.stringify({
    id: cred.id, rawId: enc(cred.rawId), type: cred.type,
    extensions: cred.getClientExtensionResults(),
    response: {
      authenticatorData: enc(cred.response.authenticatorData),
      clientDataJSON: enc(cred.response.clientDataJSON),
      signature: enc(cred.response.signature),
      userHandle: cred.response.userHandle ? enc(cred.response.userHandle) : null,
    },
  });
}
"#)]
extern "C" {
    fn passkeys_supported() -> bool;
    fn passkey_create(json: &str) -> js_sys_promise::Promise;
    fn passkey_get(json: &str) -> js_sys_promise::Promise;
}

mod js_sys_promise {
    pub use wasm_bindgen_futures::js_sys::Promise;
}

pub fn supported() -> bool {
    passkeys_supported()
}

fn cancelled() -> &'static str {
    t!("The passkey request was cancelled or has expired.")
}

fn unknown() -> &'static str {
    t!("The passkey could not be used. Please try again.")
}

fn describe(name: &str, message: &str) -> &'static str {
    match name {
        // Chromium reports this as NotAllowedError, like a cancelled prompt.
        _ if message.contains("TLS certificate") => t!("Passkeys need a valid TLS certificate."),
        "NotAllowedError" | "AbortError" => cancelled(),
        // Password manager extensions can lose the error's name on the way
        // to the page, which leaves only the message to go by.
        _ if message.contains("timed out or was not allowed") => cancelled(),
        "InvalidStateError" => t!("A passkey for this account already exists here."),
        "SecurityError" => t!("Passkeys do not work at this address."),
        "NotSupportedError" => t!("This device or browser does not support the passkey."),
        _ => unknown(),
    }
}

fn failure(error: &JsValue) -> Problem {
    leptos::logging::warn!("passkey request failed: {error:?}");
    let field = |key: &str| {
        js_sys::Reflect::get(error, &key.into())
            .ok()
            .and_then(|v| v.as_string())
            .unwrap_or_default()
    };
    problem(&field("name"), &field("message"))
}

/// Only an unknown failure needs its technical name; the others say all.
fn problem(name: &str, message: &str) -> Problem {
    let text = describe(name, message);
    Problem {
        message: text.to_owned(),
        details: (text == unknown()).then(|| excerpt(&format!("{name}: {message}"))),
    }
}

async fn run(promise: js_sys_promise::Promise) -> Result<serde_json::Value, Problem> {
    let value = JsFuture::from(promise).await.map_err(|e| failure(&e))?;
    let text = value.as_string().unwrap_or_default();
    serde_json::from_str(&text).map_err(|_| problem(t!("Passkey"), "no usable answer"))
}

/// Runs `navigator.credentials.create()` with the backend's options.
pub async fn create(options: &serde_json::Value) -> Result<serde_json::Value, Problem> {
    run(passkey_create(&options.to_string())).await
}

/// Runs `navigator.credentials.get()` with the backend's options.
pub async fn get(options: &serde_json::Value) -> Result<serde_json::Value, Problem> {
    run(passkey_get(&options.to_string())).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dismissed_browser_prompt_reads_as_cancelled() {
        assert_eq!(
            describe(
                "NotAllowedError",
                "The operation either timed out or was not allowed. See: https://www.w3.org/TR/webauthn-2/#sctn-privacy-considerations-client."
            ),
            cancelled()
        );
        assert_eq!(
            describe("AbortError", "signal is aborted without reason"),
            cancelled()
        );
    }

    #[test]
    fn a_dismissed_password_manager_prompt_reads_as_cancelled() {
        assert_eq!(
            describe("Error", "The operation either timed out or was not allowed."),
            cancelled()
        );
    }

    #[test]
    fn known_failures_name_the_cause() {
        assert_eq!(
            describe(
                "InvalidStateError",
                "The user attempted to register an authenticator"
            ),
            "A passkey for this account already exists here."
        );
        assert_eq!(
            describe(
                "SecurityError",
                "The relying party ID is not a registrable domain suffix"
            ),
            "Passkeys do not work at this address."
        );
        assert_eq!(
            describe("NotSupportedError", "No available authenticator"),
            "This device or browser does not support the passkey."
        );
    }

    #[test]
    fn a_certificate_error_does_not_read_as_cancelled() {
        assert_eq!(
            describe(
                "NotAllowedError",
                "WebAuthn is not supported on sites with TLS certificate errors."
            ),
            "Passkeys need a valid TLS certificate."
        );
    }

    #[test]
    fn unknown_failures_keep_the_technical_part_out_of_the_message() {
        let p = problem(
            "TypeError",
            "x is not a function at chrome-extension://abc/page.js:1:2",
        );
        assert_eq!(p.message, unknown());
        assert_eq!(
            p.details.unwrap(),
            "TypeError: x is not a function at chrome-extension://abc/page.js:1:2"
        );
    }

    #[test]
    fn a_dismissed_prompt_has_no_technical_part() {
        assert_eq!(problem("NotAllowedError", "").details, None);
    }
}
