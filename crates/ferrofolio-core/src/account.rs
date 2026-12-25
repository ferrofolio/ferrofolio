use serde::{Deserialize, Serialize};

/// What kind of account an account is. Drives what its balance counts as and
/// which fields the UI asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum AccountKind {
    /// Current account (Girokonto).
    Checking,
    /// Instant-access savings (Tagesgeld).
    Savings,
    /// Fixed-term deposit (Festgeld).
    FixedTerm,
    /// Securities account (Depot).
    Brokerage,
    CreditCard,
    /// Physical cash.
    Cash,
    Other,
}

impl AccountKind {
    /// Whether the balance of this account counts as cash.
    pub fn is_cash(self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Savings | Self::FixedTerm | Self::Cash
        )
    }

    /// Whether savings goals can draw on this account. The balance of a
    /// credit card is money already spent.
    pub fn can_save(self) -> bool {
        self != Self::CreditCard
    }
}
