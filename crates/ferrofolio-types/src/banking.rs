//! Bank connections (Enable Banking).

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[cfg(feature = "openapi")]
use utoipa::ToSchema;

/// A bank that can be connected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Bank {
    pub name: String,
    pub country: String,
    pub logo: Option<String>,
    /// Longest consent the bank grants, in days.
    pub max_consent_days: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ConnectionStatus {
    /// The user has not come back from the bank yet.
    Pending,
    Active,
    /// The consent ran out or was revoked; connect the bank again.
    Expired,
    Error,
}

/// An account fed by a bank connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct ConnectedAccount {
    pub account_id: Uuid,
    pub name: String,
    pub iban: Option<String>,
    /// Bookings are read up to this day.
    pub synced_until: Option<NaiveDate>,
    /// Everything the bank has was read. Banks only allow that shortly
    /// after the login; renewing the consent tries it again.
    pub history_complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct BankConnection {
    pub id: Uuid,
    /// `enable_banking`.
    pub provider: String,
    pub bank_name: String,
    pub bank_country: String,
    pub status: ConnectionStatus,
    /// When the consent ends; banks usually grant 90 to 180 days.
    pub valid_until: Option<DateTime<Utc>>,
    pub last_sync_at: Option<DateTime<Utc>>,
    /// No background reads before this, after the bank's rate limit.
    pub paused_until: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub accounts: Vec<ConnectedAccount>,
}

/// Start connecting a bank: the answer holds the bank's login page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct StartConnection {
    pub bank_name: String,
    /// ISO 3166 code, e.g. `DE`.
    pub country: String,
    /// Where the browser goes afterwards: a path, or a URL on an allowed
    /// web UI origin. `bank=connected` or `bank_error=…` is added to it.
    #[serde(default)]
    pub return_to: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct StartedConnection {
    pub connection_id: Uuid,
    /// Send the user's browser here.
    pub url: String,
}

/// What disconnecting banks left behind.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Disconnected {
    /// Consents that could not be ended, so they may stay valid at the
    /// bank. Now only whoever connected the bank can revoke them there.
    pub open_consents: Vec<OpenConsent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct OpenConsent {
    pub bank_name: String,
    pub valid_until: Option<DateTime<Utc>>,
}

/// What a sync read.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct SyncReport {
    pub accounts: u32,
    pub balances: u32,
    /// New bookings; ones read before are skipped.
    pub bookings: u32,
}

/// The current user's Enable Banking application, without its key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct EnableBankingApp {
    pub app_id: String,
    /// The application's name at Enable Banking.
    pub name: Option<String>,
    /// `PRODUCTION` or `SANDBOX`.
    pub environment: Option<String>,
    /// `false` while the application waits for its accounts to be linked
    /// in the Enable Banking control panel.
    pub active: Option<bool>,
    /// Whether the application declares this server's return address.
    pub redirect_registered: bool,
    pub checked_at: DateTime<Utc>,
}

/// What the current user needs to connect banks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct EnableBankingSetup {
    /// The return address to declare on the Enable Banking application.
    pub redirect_url: String,
    /// `None` until the user saves an application.
    pub app: Option<EnableBankingApp>,
}

/// Saves the current user's application after Enable Banking accepts it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct SaveEnableBankingApp {
    pub app_id: String,
    /// The `.pem` content. Leave it out to keep the saved key, for example
    /// to check the application again.
    #[serde(default)]
    pub private_key: Option<String>,
}

impl std::fmt::Debug for SaveEnableBankingApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SaveEnableBankingApp")
            .field("app_id", &self.app_id)
            .field("private_key", &self.private_key.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}
