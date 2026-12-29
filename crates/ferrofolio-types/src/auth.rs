//! Sign-up, login, sessions and invitations.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[cfg(feature = "openapi")]
use utoipa::ToSchema;

/// A signed-in user as the API shows them to themselves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct User {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    /// Admin by database flag, `FERROFOLIO_ADMIN_USERS` or OIDC admin group.
    pub is_admin: bool,
}

/// Another user, as shown when sharing a portfolio.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct UserRef {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct SignupRequest {
    pub username: String,
    /// At least 14 characters and hard to guess, judged by the first 32.
    pub password: String,
    /// Defaults to the username.
    #[serde(default)]
    pub display_name: Option<String>,
    /// Invitation token; needed when sign-up is `invite`.
    #[serde(default)]
    pub invitation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

/// Response of sign-up and login. Browsers also get the token as an
/// HttpOnly cookie; apps send it as `Authorization: Bearer <token>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Session {
    pub token: String,
    pub expires_at: DateTime<Utc>,
    pub user: User,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct ChangePasswordRequest {
    pub current_password: String,
    /// At least 14 characters and hard to guess, judged by the first 32.
    pub new_password: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct CreateInvitationRequest {
    /// Days until the invitation expires; default 7, at most 90.
    #[serde(default)]
    pub expires_in_days: Option<u32>,
    /// Whether the new user becomes an admin.
    #[serde(default)]
    pub admin: bool,
    #[serde(default)]
    pub note: Option<String>,
}

/// An invitation. `token` is only present right after creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Invitation {
    pub id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub admin: bool,
    pub note: Option<String>,
    pub expires_at: DateTime<Utc>,
    pub used_by: Option<UserRef>,
}

/// Start creating a new account that signs in with a passkey only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct PasskeySignupRequest {
    pub username: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub invitation: Option<String>,
}

/// Start adding a passkey to the signed-in account.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct PasskeyRegisterRequest {
    /// Needed if the account has a password.
    #[serde(default)]
    pub current_password: Option<String>,
    /// Needed if it has none: the answer to `register/confirm`.
    #[serde(default)]
    pub confirmation: Option<PasskeyResponse>,
}

/// Start linking a single sign-on identity to the signed-in account. The
/// proof is the same as for [`PasskeyRegisterRequest`].
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct OidcLinkRequest {
    /// Where to go afterwards: a path, or a URL on an allowed web UI origin.
    #[serde(default)]
    pub return_to: Option<String>,
    #[serde(default)]
    pub current_password: Option<String>,
    #[serde(default)]
    pub confirmation: Option<PasskeyResponse>,
}

/// The provider's page to send the browser to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct OidcLink {
    pub url: String,
}

/// Start a passkey login. Without a username the browser offers every
/// passkey it has for this site (discoverable login).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct PasskeyLoginRequest {
    #[serde(default)]
    pub username: Option<String>,
}

/// A WebAuthn challenge. Pass `options` to `navigator.credentials.create()`
/// or `.get()` (after decoding the base64url fields), then send the result
/// back with `challenge_id` within five minutes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct PasskeyChallenge {
    pub challenge_id: Uuid,
    #[cfg_attr(feature = "openapi", schema(value_type = Object))]
    pub options: serde_json::Value,
}

/// The browser's answer to a [`PasskeyChallenge`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct PasskeyResponse {
    pub challenge_id: Uuid,
    #[cfg_attr(feature = "openapi", schema(value_type = Object))]
    pub credential: serde_json::Value,
    /// Name for a new passkey, e.g. "iPhone".
    #[serde(default)]
    pub label: Option<String>,
}

/// A way the signed-in user can log in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Credential {
    pub id: Uuid,
    pub kind: CredentialKind,
    pub label: Option<String>,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum CredentialKind {
    Password,
    Passkey,
    Oidc,
}
