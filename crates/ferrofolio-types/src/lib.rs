//! Request and response types of the ferrofolio HTTP API (`/api/v1`).
//!
//! The web UI uses this crate directly; native apps get the same shapes from
//! the generated OpenAPI document.

use serde::{Deserialize, Serialize};

#[cfg(feature = "openapi")]
use utoipa::ToSchema;

pub mod auth;
pub mod backup;
pub mod banking;
pub mod market;
pub mod password;
pub mod portfolio;
pub mod savings;
pub mod version;

pub use chrono::{DateTime, NaiveDate, Utc};
pub use ferrofolio_core::{
    AccountKind, AssetClass, Currency, InterestInterval, Money, PortfolioRole, SavingsInterval, WeightingMode,
};

/// Response of `GET /healthz`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Health {
    pub status: HealthStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Ok,
    Degraded,
}

/// Response of `GET /api/v1/system`: what this server offers, so a client
/// can show the right login options before anyone has signed in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct SystemInfo {
    pub name: String,
    pub version: String,
    pub auth: AuthMethods,
    pub signup: SignupMode,
    /// No account exists yet: the first one may be created whatever the
    /// signup mode says (it becomes the administrator).
    #[serde(default)]
    pub setup: bool,
    pub admin_dashboard: bool,
    pub encryption: EncryptionMode,
    /// Banks can be connected (Enable Banking is configured).
    #[serde(default)]
    pub bank_sync: bool,
    /// Present on a public demo server: the shared login to show on the
    /// login screen. Demo data is reset from time to time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub demo: Option<DemoInfo>,
    /// The backend's build; the web UI may be a different one.
    pub build: version::BuildInfo,
    /// The server looks for new releases on GitHub.
    #[serde(default)]
    pub update_check: bool,
    /// The newest stable release, once the server has looked it up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_release: Option<version::LatestRelease>,
}

/// Login of a public demo server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct DemoInfo {
    pub username: String,
    pub password: String,
    /// Minutes between resets of the demo data; `None` when it is kept
    /// until the server restarts.
    pub reset_minutes: Option<u64>,
    /// A static snapshot of the demo (e.g. the Cloudflare demo): nothing
    /// can be changed.
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct AuthMethods {
    pub password: bool,
    pub passkeys: bool,
    /// Present when an OIDC provider (e.g. Pocket-ID) is configured.
    pub oidc: Option<OidcInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct OidcInfo {
    /// Label for the login button, e.g. "Pocket-ID".
    pub display_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum SignupMode {
    Open,
    Invite,
    OidcOnly,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum EncryptionMode {
    Off,
    AtRest,
    UserKeys,
}

/// Error body for every non-2xx API response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct ApiError {
    pub code: String,
    pub message: String,
    /// On internal errors: the backend's log names the cause under this id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_id: Option<String>,
    /// The logged cause of an internal error, for signed-in admins only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
}

impl ApiError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            error_id: None,
            cause: None,
        }
    }
}
