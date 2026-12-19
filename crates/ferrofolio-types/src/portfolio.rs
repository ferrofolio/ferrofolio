//! Portfolios, sharing, accounts, balances and reserves.

use chrono::NaiveDate;
use ferrofolio_core::{AccountKind, Allocation, Currency, Money, PortfolioRole, ReserveKind};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[cfg(feature = "openapi")]
use utoipa::ToSchema;

use crate::auth::UserRef;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Portfolio {
    pub id: Uuid,
    pub name: String,
    pub base_currency: Currency,
    pub owner: UserRef,
    /// The caller's role on this portfolio.
    pub role: PortfolioRole,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct CreatePortfolio {
    pub name: String,
    /// Defaults to EUR.
    #[serde(default)]
    pub base_currency: Option<Currency>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct UpdatePortfolio {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub base_currency: Option<Currency>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Member {
    pub user: UserRef,
    pub role: PortfolioRole,
}

/// Role for a shared member. The owner role moves only by transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ShareRole {
    Editor,
    Viewer,
}

impl From<ShareRole> for PortfolioRole {
    fn from(role: ShareRole) -> Self {
        match role {
            ShareRole::Editor => PortfolioRole::Editor,
            ShareRole::Viewer => PortfolioRole::Viewer,
        }
    }
}

/// Share a portfolio with a user, by username, or change their role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct ShareRequest {
    pub username: String,
    pub role: ShareRole,
}

/// Hand the portfolio to another member; the old owner becomes an editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct TransferOwnership {
    pub user_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Account {
    pub id: Uuid,
    pub name: String,
    pub kind: AccountKind,
    pub currency: Currency,
    pub institution: Option<String>,
    pub iban: Option<String>,
    pub archived: bool,
    /// Most recent balance snapshot, if any.
    pub balance: Option<Balance>,
    /// How the balance is split across reserves. Empty means the default
    /// reserve for the account kind, if the portfolio has one.
    pub allocations: Vec<AccountAllocation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct CreateAccount {
    pub name: String,
    pub kind: AccountKind,
    /// Defaults to the portfolio's base currency.
    #[serde(default)]
    pub currency: Option<Currency>,
    #[serde(default)]
    pub institution: Option<String>,
    #[serde(default)]
    pub iban: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct UpdateAccount {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub kind: Option<AccountKind>,
    #[serde(default)]
    pub institution: Option<String>,
    #[serde(default)]
    pub iban: Option<String>,
    #[serde(default)]
    pub archived: Option<bool>,
}

/// A balance snapshot: the account's balance at the end of a day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Balance {
    pub id: Uuid,
    pub as_of: NaiveDate,
    pub amount: Money,
    /// `manual`, `enable_banking` or a plugin id.
    pub source: String,
}

/// Record a manual balance. A second snapshot for the same day replaces
/// the first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct RecordBalance {
    #[serde(with = "rust_decimal::serde::str")]
    #[cfg_attr(feature = "openapi", schema(value_type = String, example = "2500.00"))]
    pub amount: rust_decimal::Decimal,
    /// Defaults to today (UTC).
    #[serde(default)]
    pub as_of: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct AccountAllocation {
    pub reserve_id: Uuid,
    pub allocation: Allocation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Reserve {
    pub id: Uuid,
    pub name: String,
    pub kind: ReserveKind,
    /// Savings goal in the portfolio's base currency.
    pub target: Option<Money>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct CreateReserve {
    pub name: String,
    pub kind: ReserveKind,
    #[serde(default)]
    pub target: Option<Money>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct UpdateReserve {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub kind: Option<ReserveKind>,
    /// `null` removes the target; leaving it out keeps it.
    #[serde(default, with = "double_option", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<Money>))]
    pub target: Option<Option<Money>>,
}

/// Totals of a portfolio. Amounts are grouped by currency; there is no
/// currency conversion yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Summary {
    /// Net worth: the latest balance of every account that is not archived.
    pub net_worth: Vec<Money>,
    /// The part of the net worth held in cash accounts.
    pub cash: Vec<Money>,
    pub reserves: Vec<ReserveSummary>,
    /// Cash that is in no reserve.
    pub unallocated_cash: Vec<Money>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct ReserveSummary {
    pub reserve: Reserve,
    pub total: Vec<Money>,
    pub accounts: Vec<ReserveShare>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct ReserveShare {
    pub account_id: Uuid,
    pub amount: Money,
}

/// Tells a missing field (`None`) apart from an explicit `null`
/// (`Some(None)`).
mod double_option {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<T: Serialize, S: Serializer>(v: &Option<Option<T>>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            None => s.serialize_none(),
            Some(inner) => inner.serialize(s),
        }
    }

    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(d).map(Some)
    }
}
