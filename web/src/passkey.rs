//! WebAuthn in the browser. The backend sends options with base64url
//! strings; `navigator.credentials` wants ArrayBuffers, so a small JS shim
//! converts in both directions.

use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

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

async fn run(promise: js_sys_promise::Promise) -> Result<serde_json::Value, String> {
    let value = JsFuture::from(promise).await.map_err(|e| {
        let text = e.as_string().unwrap_or_else(|| format!("{e:?}"));
        if text.contains("NotAllowedError") {
            "Abgebrochen oder nicht erlaubt.".to_owned()
        } else {
            format!("Passkey fehlgeschlagen: {text}")
        }
    })?;
    let text = value.as_string().ok_or("Passkey lieferte keine Antwort")?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

/// Runs `navigator.credentials.create()` with the backend's options.
pub async fn create(options: &serde_json::Value) -> Result<serde_json::Value, String> {
    run(passkey_create(&options.to_string())).await
}

/// Runs `navigator.credentials.get()` with the backend's options.
pub async fn get(options: &serde_json::Value) -> Result<serde_json::Value, String> {
    run(passkey_get(&options.to_string())).await
}
