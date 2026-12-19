-- Passkeys and single sign-on.

-- Random WebAuthn user handle, so authenticators never see the user id.
ALTER TABLE users ADD COLUMN webauthn_id TEXT;
CREATE UNIQUE INDEX users_webauthn_id ON users (webauthn_id) WHERE webauthn_id IS NOT NULL;

-- Base64url credential id of a passkey, for discoverable (usernameless) login.
ALTER TABLE credentials ADD COLUMN passkey_id TEXT;
CREATE UNIQUE INDEX credentials_passkey_id ON credentials (passkey_id) WHERE kind = 'passkey';
