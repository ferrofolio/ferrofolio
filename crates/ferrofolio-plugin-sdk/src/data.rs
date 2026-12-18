//! Data a plugin hands to the server during a sync.

use ferrofolio_core::{AccountKind, Money};
use serde::{Deserialize, Serialize};

/// An account as the external source knows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalAccount {
    /// Stable id at the source; used to map onto a ferrofolio account.
    pub external_id: String,
    pub name: String,
    pub kind: AccountKind,
    #[serde(default)]
    pub iban: Option<String>,
}

/// Everything one sync run produced for one account.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncBatch {
    #[serde(default)]
    pub balances: Vec<Balance>,
    #[serde(default)]
    pub transactions: Vec<Transaction>,
    #[serde(default)]
    pub holdings: Vec<Holding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Balance {
    /// ISO date, `YYYY-MM-DD`.
    pub date: String,
    pub amount: Money,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transaction {
    /// Stable id at the source; the server deduplicates on it.
    pub external_id: String,
    pub booking_date: String,
    #[serde(default)]
    pub value_date: Option<String>,
    pub amount: Money,
    #[serde(default)]
    pub counterparty: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holding {
    pub isin: String,
    #[serde(default)]
    pub name: Option<String>,
    /// Number of units as a decimal string, e.g. `"12.5"`.
    pub quantity: String,
    #[serde(default)]
    pub value: Option<Money>,
}
