// SPDX-License-Identifier: AGPL-3.0-only

//! Transactions, the part of `ferrofolio/domain/transactions.py` the ported routes
//! read: the enums, the transactions of every product type as the repository maps
//! them, their labels, and the query of `GET /api/v1/transactions`.

use std::fmt;

use crate::Dezimal;
use crate::Uuid;
use crate::dates::Date;
use crate::datetime::DateTime;
use crate::entity::Entity;
use crate::fetch_record::DataSource;
use crate::global_position::{EquityType, FundType, ProductType};
use crate::str_enum::str_enum;

str_enum! {
    /// `TxType`.
    pub enum TxType {
        Buy = "BUY",
        Sell = "SELL",
        Dividend = "DIVIDEND",
        RightIssue = "RIGHT_ISSUE",
        RightSell = "RIGHT_SELL",
        Subscription = "SUBSCRIPTION",
        Split = "SPLIT",
        SwapFrom = "SWAP_FROM",
        SwapTo = "SWAP_TO",
        TransferIn = "TRANSFER_IN",
        TransferOut = "TRANSFER_OUT",
        SwitchFrom = "SWITCH_FROM",
        SwitchTo = "SWITCH_TO",
        Investment = "INVESTMENT",
        Repayment = "REPAYMENT",
        Interest = "INTEREST",
        Fee = "FEE",
        Inflow = "INFLOW",
        Outflow = "OUTFLOW",
    }
}

/// `NET_OUTGOING_TX_TYPES`: the types whose fees and retentions add to what was
/// paid.
pub const NET_OUTGOING_TX_TYPES: [TxType; 9] = [
    TxType::Buy,
    TxType::Investment,
    TxType::Subscription,
    TxType::Fee,
    TxType::RightIssue,
    TxType::TransferOut,
    TxType::SwitchFrom,
    TxType::SwapFrom,
    TxType::Outflow,
];

/// `compute_net_amount(tx)` of a transaction with its fees and retentions
/// (`None` counts as zero).
pub fn compute_net_amount(
    r#type: TxType,
    amount: Dezimal,
    fees: Option<Dezimal>,
    retentions: Option<Dezimal>,
) -> Result<Dezimal, crate::dezimal::ArithmeticError> {
    let fees = fees.unwrap_or(Dezimal::ZERO);
    let retentions = retentions.unwrap_or(Dezimal::ZERO);
    if NET_OUTGOING_TX_TYPES.contains(&r#type) {
        (amount + fees + retentions).value()
    } else {
        (amount - fees - retentions).value()
    }
}

str_enum! {
    /// `LabelOrigin`: who attached a label to a transaction.
    pub enum LabelOrigin {
        Manual = "MANUAL",
        Rule = "RULE",
        External = "EXTERNAL",
    }
}

str_enum! {
    /// `TransactionSortBy`.
    #[derive(Default)]
    pub enum TransactionSortBy {
        #[default]
        Date = "date",
        Amount = "amount",
    }
}

str_enum! {
    /// `TransactionSortOrder`.
    #[derive(Default)]
    pub enum TransactionSortOrder {
        Asc = "asc",
        #[default]
        Desc = "desc",
    }
}

/// `TxLabel`: a label attached to an account transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxLabel {
    pub label_id: Uuid,
    pub origin: LabelOrigin,
    pub rule_id: Option<Uuid>,
    pub provider: Option<String>,
    pub confidence: Option<Dezimal>,
}

/// `TransferPair`: the account transaction on the other side of a transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferPair {
    pub tx_id: Uuid,
    pub entity_id: Option<Uuid>,
    pub rule_id: Option<Uuid>,
}

/// The fields of `BaseTx`, which every transaction has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseTx {
    pub id: Option<Uuid>,
    pub r#ref: String,
    pub name: String,
    pub amount: Dezimal,
    pub currency: String,
    pub r#type: TxType,
    pub date: DateTime,
    pub entity: Entity,
    pub source: DataSource,
    pub product_type: ProductType,
    pub entity_account_id: Option<Uuid>,
}

/// `AccountTx`: a movement on an account.
///
/// Its `Debug` output leaves out the IBAN, which must not reach a log.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountTx {
    pub base: BaseTx,
    pub fees: Dezimal,
    pub retentions: Dezimal,
    pub interest_rate: Option<Dezimal>,
    pub avg_balance: Option<Dezimal>,
    pub net_amount: Option<Dezimal>,
    pub counterparty: Option<String>,
    pub iban: Option<String>,
    /// The ref of the investment transaction (same entity) this movement is the
    /// cash leg of.
    pub linked_tx: Option<String>,
    pub labels: Option<Vec<TxLabel>>,
    pub labels_locked: bool,
    pub transfer_pair: Option<TransferPair>,
}

impl fmt::Debug for AccountTx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountTx")
            .field("base", &self.base)
            .field("fees", &self.fees)
            .field("retentions", &self.retentions)
            .field("interest_rate", &self.interest_rate)
            .field("avg_balance", &self.avg_balance)
            .field("net_amount", &self.net_amount)
            .field("counterparty", &self.counterparty)
            .field("iban", &self.iban.as_ref().map(|_| "<redacted>"))
            .field("linked_tx", &self.linked_tx)
            .field("labels", &self.labels)
            .field("labels_locked", &self.labels_locked)
            .field("transfer_pair", &self.transfer_pair)
            .finish()
    }
}

/// `StockTx`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StockTx {
    pub base: BaseTx,
    pub shares: Option<Dezimal>,
    pub price: Dezimal,
    pub fees: Dezimal,
    pub net_amount: Option<Dezimal>,
    pub isin: Option<String>,
    pub ticker: Option<String>,
    pub market: Option<String>,
    pub retentions: Option<Dezimal>,
    pub order_date: Option<DateTime>,
    pub linked_tx: Option<String>,
    pub equity_type: Option<EquityType>,
    pub split_ratio: Option<Dezimal>,
}

/// `CryptoCurrencyTx`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CryptoCurrencyTx {
    pub base: BaseTx,
    pub currency_amount: Dezimal,
    pub symbol: String,
    pub price: Dezimal,
    pub fees: Dezimal,
    pub contract_address: Option<String>,
    pub net_amount: Option<Dezimal>,
    pub retentions: Option<Dezimal>,
    pub order_date: Option<DateTime>,
}

/// `FundTx`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FundTx {
    pub base: BaseTx,
    pub shares: Option<Dezimal>,
    pub price: Dezimal,
    pub fees: Dezimal,
    pub net_amount: Option<Dezimal>,
    pub isin: Option<String>,
    pub market: Option<String>,
    pub retentions: Option<Dezimal>,
    pub order_date: Option<DateTime>,
    pub fund_type: Option<FundType>,
    pub split_ratio: Option<Dezimal>,
}

/// `FundPortfolioTx`.
///
/// Its `Debug` output leaves out the IBAN, which must not reach a log.
#[derive(Clone, PartialEq, Eq)]
pub struct FundPortfolioTx {
    pub base: BaseTx,
    pub portfolio_name: String,
    pub iban: Option<String>,
    pub fees: Dezimal,
}

impl fmt::Debug for FundPortfolioTx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FundPortfolioTx")
            .field("base", &self.base)
            .field("portfolio_name", &self.portfolio_name)
            .field("iban", &self.iban.as_ref().map(|_| "<redacted>"))
            .field("fees", &self.fees)
            .finish()
    }
}

/// `FactoringTx`, `RealEstateCFTx` and `DepositTx`, which have the same fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LendingTx {
    pub base: BaseTx,
    pub fees: Dezimal,
    pub retentions: Dezimal,
    pub net_amount: Option<Dezimal>,
}

/// A transaction of an investment product: a subclass of `BaseInvestmentTx`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvestmentTx {
    Stock(StockTx),
    Crypto(CryptoCurrencyTx),
    Fund(FundTx),
    FundPortfolio(FundPortfolioTx),
    /// `FactoringTx`.
    Factoring(LendingTx),
    /// `RealEstateCFTx`.
    RealEstateCf(LendingTx),
    /// `DepositTx`.
    Deposit(LendingTx),
}

impl InvestmentTx {
    /// The fields every transaction has.
    pub fn base(&self) -> &BaseTx {
        match self {
            InvestmentTx::Stock(tx) => &tx.base,
            InvestmentTx::Crypto(tx) => &tx.base,
            InvestmentTx::Fund(tx) => &tx.base,
            InvestmentTx::FundPortfolio(tx) => &tx.base,
            InvestmentTx::Factoring(tx)
            | InvestmentTx::RealEstateCf(tx)
            | InvestmentTx::Deposit(tx) => &tx.base,
        }
    }
}

/// A transaction of either kind, as `get_by_filters` returns them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tx {
    Account(AccountTx),
    Investment(InvestmentTx),
}

/// `AccountTxSelection`: which account transactions `get_account_txs` reads. The
/// days are both included; the defaults are Python's (`Default`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountTxSelection {
    pub ids: Option<Vec<Uuid>>,
    pub from_date: Option<Date>,
    pub to_date: Option<Date>,
    pub entities: Option<Vec<Uuid>>,
    pub types: Option<Vec<TxType>>,
    pub with_labels: Option<Vec<Uuid>>,
    pub without_labels: Option<Vec<Uuid>>,
    pub unlabeled_only: bool,
    pub include_locked: bool,
    pub include_linked: bool,
    pub exclude_external_unmatched: bool,
}

impl Default for AccountTxSelection {
    fn default() -> Self {
        AccountTxSelection {
            ids: None,
            from_date: None,
            to_date: None,
            entities: None,
            types: None,
            with_labels: None,
            without_labels: None,
            unlabeled_only: false,
            include_locked: true,
            include_linked: true,
            exclude_external_unmatched: false,
        }
    }
}

/// `ACCOUNT_MOVEMENT_TYPES`.
pub const ACCOUNT_MOVEMENT_TYPES: [TxType; 2] = [TxType::Inflow, TxType::Outflow];

/// `MAX_IBAN_LENGTH`.
pub const MAX_IBAN_LENGTH: usize = 34;

/// `normalize_iban(value)` of a string: the text without whitespace, in upper
/// case, or `None` when nothing is left.
pub fn normalize_iban(value: &str) -> Option<String> {
    let normalized = crate::text::remove_whitespace(value).to_uppercase();
    (!normalized.is_empty()).then_some(normalized)
}

/// `is_valid_iban_format(value)`: ASCII letters and digits, at most
/// `MAX_IBAN_LENGTH` of them. An empty text is not alphanumeric in Python.
pub fn is_valid_iban_format(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_IBAN_LENGTH
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// `TransactionQueryRequest`, as the route builds it, with every id and member
/// read. The dates are the text `datetime.isoformat()` writes of the dates pydantic
/// read, which the repository compares with the stored dates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionQueryRequest {
    pub page: i64,
    pub limit: i64,
    pub entities: Option<Vec<Uuid>>,
    pub excluded_entities: Option<Vec<Uuid>>,
    pub product_types: Option<Vec<ProductType>>,
    pub from_date: Option<String>,
    pub to_date: Option<String>,
    pub types: Option<Vec<TxType>>,
    pub historic_entry_id: Option<Uuid>,
    pub labels: Option<Vec<Uuid>>,
    pub excluded_labels: Option<Vec<Uuid>>,
    pub unlabeled: bool,
    pub search: Option<String>,
    pub sort_by: TransactionSortBy,
    pub sort_order: TransactionSortOrder,
}

impl Default for TransactionQueryRequest {
    fn default() -> Self {
        TransactionQueryRequest {
            page: 1,
            limit: 10,
            entities: None,
            excluded_entities: None,
            product_types: None,
            from_date: None,
            to_date: None,
            types: None,
            historic_entry_id: None,
            labels: None,
            excluded_labels: None,
            unlabeled: false,
            search: None,
            sort_by: TransactionSortBy::default(),
            sort_order: TransactionSortOrder::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{EntityOrigin, EntityType};

    fn base(amount: Dezimal, r#type: TxType, date: &str) -> BaseTx {
        BaseTx {
            id: None,
            r#ref: "ref".to_owned(),
            name: "Transfer".to_owned(),
            amount,
            currency: "EUR".to_owned(),
            r#type,
            date: DateTime::from_isoformat(date).unwrap(),
            entity: Entity {
                id: None,
                name: "Bank".to_owned(),
                natural_id: None,
                r#type: EntityType::FinancialInstitution,
                origin: EntityOrigin::Manual,
                icon_url: None,
            },
            source: DataSource::default(),
            product_type: ProductType::Account,
            entity_account_id: None,
        }
    }

    fn account(iban: &str) -> AccountTx {
        AccountTx {
            base: base(
                Dezimal::from_python_str("100").unwrap(),
                TxType::Inflow,
                "2026-11-18T12:00:00",
            ),
            fees: Dezimal::ZERO,
            retentions: Dezimal::ZERO,
            interest_rate: None,
            avg_balance: None,
            net_amount: None,
            counterparty: None,
            iban: Some(iban.to_owned()),
            linked_tx: None,
            labels: None,
            labels_locked: false,
            transfer_pair: None,
        }
    }

    #[test]
    fn account_debug_output_hides_the_iban() {
        let printed = format!("{:?}", account("ES9121000418450200051332"));
        assert!(!printed.contains("ES91"));
        assert!(printed.contains("<redacted>"));
    }

    #[test]
    fn fund_portfolio_debug_output_hides_the_iban() {
        let tx = FundPortfolioTx {
            base: base(
                Dezimal::from_python_str("100").unwrap(),
                TxType::Inflow,
                "2026-11-18T12:00:00",
            ),
            portfolio_name: "Portfolio".to_owned(),
            iban: Some("ES9121000418450200051332".to_owned()),
            fees: Dezimal::ZERO,
        };
        let printed = format!("{tx:?}");
        assert!(!printed.contains("ES91"));
        assert!(printed.contains("<redacted>"));
    }

    #[test]
    fn reads_exactly_the_values_of_its_members() {
        for member in TxType::ALL {
            assert_eq!(TxType::from_value(member.as_str()), Some(*member));
        }
        assert_eq!(TxType::from_value("inflow"), None);
        assert_eq!(TxType::from_value(" INFLOW"), None);
        assert_eq!(TxType::from_value(""), None);
    }

    #[test]
    fn the_query_has_python_defaults() {
        let query = TransactionQueryRequest::default();
        assert_eq!((query.page, query.limit), (1, 10));
        assert_eq!(query.sort_by, TransactionSortBy::Date);
        assert_eq!(query.sort_order, TransactionSortOrder::Desc);
    }
}
