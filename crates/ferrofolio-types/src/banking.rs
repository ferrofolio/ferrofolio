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

/// What a sync read.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct SyncReport {
    pub accounts: u32,
    pub balances: u32,
    /// New bookings; ones read before are skipped.
    pub bookings: u32,
}
