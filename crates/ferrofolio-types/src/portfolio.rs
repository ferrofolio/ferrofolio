//! Portfolios, sharing, accounts, balances and savings goals.

use chrono::{DateTime, NaiveDate, Utc};
use ferrofolio_core::{
    AccountKind, AssetClass, Currency, InterestInterval, Money, PortfolioRole, SavingsInterval, WeightingMode,
};
use rust_decimal::Decimal;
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
    /// What the account is worth: for a securities account with positions
    /// the sum of their values, otherwise the latest balance.
    pub value: Option<Money>,
    /// How savings goals of the same priority share this account's money.
    pub goal_weighting: GoalWeighting,
    /// Interest the account pays, if any.
    #[serde(default)]
    pub interest: Option<InterestTerms>,
}

/// The interest an account pays on its balance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct InterestTerms {
    /// Percent a year, e.g. `2.75`.
    #[serde(with = "rust_decimal::serde::str")]
    #[cfg_attr(feature = "openapi", schema(value_type = String, example = "2.75"))]
    pub rate: Decimal,
    /// How often the interest is credited (at the end of each calendar
    /// period).
    pub interval: InterestInterval,
    /// Book the interest automatically at the end of each period, computed
    /// from the recorded balances, and raise the balance by it. Periods that
    /// ended before this was switched on are not booked.
    #[serde(default)]
    pub auto_book: bool,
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
    #[serde(default)]
    pub interest: Option<InterestTerms>,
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
    /// `null` removes the interest; leaving it out keeps it.
    #[serde(default, with = "double_option", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<InterestTerms>))]
    pub interest: Option<Option<InterestTerms>>,
}

/// A balance snapshot: the account's balance at the end of a day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Balance {
    pub id: Uuid,
    pub as_of: NaiveDate,
    pub amount: Money,
    /// `manual`, `booking`, `csv`, `enable_banking`, `calculated` (worked out
    /// from the bank's bookings) or a plugin id.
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

/// How savings goals of the same priority share an account's money.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct GoalWeighting {
    pub mode: WeightingMode,
    /// Weights for `custom`; they are kept while the mode is `by_target`. A
    /// linked goal without one counts with the average of the others.
    #[serde(default)]
    pub weights: Vec<GoalWeight>,
}

impl GoalWeighting {
    pub fn weight(&self, goal_id: Uuid) -> Option<u8> {
        self.weights
            .iter()
            .find(|w| w.goal_id == goal_id)
            .map(|w| w.weight)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct GoalWeight {
    pub goal_id: Uuid,
    /// 0 to 100, relative to the other goals of the same priority.
    pub weight: u8,
}

/// Something the user saves for (Sparziel). It draws on the money of one or
/// more accounts; nothing is booked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct SavingsGoal {
    pub id: Uuid,
    pub name: String,
    /// 1 to 5; 1 is filled first, across all accounts.
    pub priority: u8,
    /// Zero for a goal that has no target yet; it gets no money until it
    /// has one.
    pub target: Money,
    /// Accounts the goal draws on; the first is used first.
    pub account_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct CreateSavingsGoal {
    /// Chosen by the client, so that sending a goal again does not create a
    /// second one: the answer is then the goal that exists.
    #[serde(default)]
    pub id: Option<Uuid>,
    pub name: String,
    pub priority: u8,
    pub target: Money,
    #[serde(default)]
    pub account_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct UpdateSavingsGoal {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub priority: Option<u8>,
    #[serde(default)]
    pub target: Option<Money>,
    /// Replaces the linked accounts and their order.
    #[serde(default)]
    pub account_ids: Option<Vec<Uuid>>,
}

/// A position in a securities account (Depot): a stock, ETF, fund, ...
/// Amounts are in the account's currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Holding {
    pub id: Uuid,
    pub account_id: Uuid,
    /// What prices are looked up by: the ISIN, or `CRYPTO:<symbol>` or
    /// `SYMBOL:<symbol>` without one; none when neither is known. Equal
    /// wherever a security was entered with the same identifier, but only an
    /// ISIN is sure to stand for one security: exchanges can share a symbol.
    #[serde(default)]
    pub instrument: Option<String>,
    pub name: String,
    pub isin: Option<String>,
    pub symbol: Option<String>,
    pub asset_class: AssetClass,
    #[serde(with = "rust_decimal::serde::str")]
    #[cfg_attr(feature = "openapi", schema(value_type = String, example = "12.5"))]
    pub quantity: Decimal,
    /// Total purchase cost of the position (Einstandswert).
    pub cost_basis: Option<Money>,
    /// Latest price per unit, in the account's currency.
    pub price: Option<Money>,
    pub price_as_of: Option<NaiveDate>,
    /// `auto`: prices come from market data when there are any.
    pub price_mode: PriceMode,
    /// `manual` or the market data provider the price came from, e.g. `boerse_frankfurt`.
    pub price_source: Option<String>,
    /// When the venue set the price (market data only).
    pub price_time: Option<DateTime<Utc>>,
    /// The price as quoted, when it was converted from another currency.
    pub quoted_price: Option<Money>,
    /// The price is older than five days.
    pub price_stale: bool,
    /// quantity × price.
    pub value: Option<Money>,
    /// `value` in the portfolio's base currency, converted with the latest
    /// ECB rates. Lets clients rank positions across currencies; missing
    /// when the position is unpriced or a rate is unknown.
    pub value_base: Option<Money>,
    /// `cost_basis` in the portfolio's base currency at the same rates, for
    /// clients that count unpriced positions at cost.
    pub cost_base: Option<Money>,
    /// value − cost basis.
    pub gain: Option<Money>,
    /// `manual` or the plugin that keeps it in sync.
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct CreateHolding {
    pub name: String,
    #[serde(default)]
    pub isin: Option<String>,
    #[serde(default)]
    pub symbol: Option<String>,
    pub asset_class: AssetClass,
    #[serde(with = "rust_decimal::serde::str")]
    #[cfg_attr(feature = "openapi", schema(value_type = String))]
    pub quantity: Decimal,
    /// Total purchase cost.
    #[serde(default, with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>))]
    pub cost_basis: Option<Decimal>,
    /// Price per unit.
    #[serde(default, with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>))]
    pub price: Option<Decimal>,
    /// Defaults to today when a price is given.
    #[serde(default)]
    pub price_as_of: Option<NaiveDate>,
    /// Defaults to `auto`.
    #[serde(default)]
    pub price_mode: Option<PriceMode>,
}

/// Where a position's price comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum PriceMode {
    /// Market data when available, else the manual price.
    #[default]
    Auto,
    /// Only the manual price.
    Manual,
}

/// Change a position. Fields that are left out stay as they are.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct UpdateHolding {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub asset_class: Option<AssetClass>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>))]
    pub quantity: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>))]
    pub cost_basis: Option<Decimal>,
    /// A new price; its date defaults to today.
    #[serde(default, with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>))]
    pub price: Option<Decimal>,
    #[serde(default)]
    pub price_as_of: Option<NaiveDate>,
    #[serde(default)]
    pub price_mode: Option<PriceMode>,
}

/// A recurring purchase (Sparplan) in a securities account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct SavingsPlan {
    pub id: Uuid,
    pub account_id: Uuid,
    /// The position it buys, if it is known.
    pub holding_id: Option<Uuid>,
    pub name: String,
    pub isin: Option<String>,
    pub amount: Money,
    pub interval: SavingsInterval,
    /// Day of the month it runs (1 to 28); for weekly plans ignored.
    pub day_of_month: u8,
    pub active: bool,
    /// Average amount per month.
    pub monthly: Money,
    pub next_execution: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct CreateSavingsPlan {
    pub account_id: Uuid,
    #[serde(default)]
    pub holding_id: Option<Uuid>,
    /// Defaults to the position's name.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub isin: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    #[cfg_attr(feature = "openapi", schema(value_type = String, example = "250"))]
    pub amount: Decimal,
    pub interval: SavingsInterval,
    /// Defaults to 1.
    #[serde(default)]
    pub day_of_month: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct UpdateSavingsPlan {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>))]
    pub amount: Option<Decimal>,
    #[serde(default)]
    pub interval: Option<SavingsInterval>,
    #[serde(default)]
    pub day_of_month: Option<u8>,
    #[serde(default)]
    pub active: Option<bool>,
}

/// One slice of the asset allocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct AllocationSlice {
    pub group: AllocationGroup,
    pub value: Money,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum AllocationGroup {
    Etf,
    Stock,
    Fund,
    Bond,
    Crypto,
    Commodity,
    OtherSecurities,
    /// Securities accounts without positions, valued by their balance.
    Depot,
    Cash,
    /// Credit cards and other accounts.
    Other,
}

impl From<AssetClass> for AllocationGroup {
    fn from(c: AssetClass) -> Self {
        match c {
            AssetClass::Etf => Self::Etf,
            AssetClass::Stock => Self::Stock,
            AssetClass::Fund => Self::Fund,
            AssetClass::Bond => Self::Bond,
            AssetClass::Crypto => Self::Crypto,
            AssetClass::Commodity => Self::Commodity,
            AssetClass::Other => Self::OtherSecurities,
        }
    }
}

/// Totals of a portfolio. Amounts are grouped by currency; there is no
/// currency conversion yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Summary {
    /// The accounts the figures below are worked out from.
    pub accounts: Vec<Account>,
    /// Net worth: the value of every account that is not archived.
    pub net_worth: Vec<Money>,
    /// Value of the securities accounts.
    pub investments: Vec<Money>,
    /// Purchase cost of the positions that have one.
    pub invested: Vec<Money>,
    /// Unrealised gain of the positions with cost and price.
    pub gain: Vec<Money>,
    /// Net worth by asset class, largest first.
    pub allocation: Vec<AllocationSlice>,
    /// Active savings plans, averaged per month.
    pub savings_per_month: Vec<Money>,
    /// The part of the net worth held in cash accounts.
    pub cash: Vec<Money>,
    pub savings_goals: Vec<SavingsGoalSummary>,
    /// Cash that no savings goal uses. An overdrawn account counts as zero.
    pub unallocated_cash: Vec<Money>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct SavingsGoalSummary {
    pub goal: SavingsGoal,
    /// What the linked accounts hold for the goal, at most its target.
    pub saved: Money,
    /// What is missing to reach the target.
    pub missing: Money,
    /// Where the money is, in the goal's order of accounts. Accounts that
    /// hold nothing for it are left out.
    pub accounts: Vec<SavingsGoalShare>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct SavingsGoalShare {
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

/// Where the points of a [`History`] come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum HistorySource {
    /// Daily market quotes of the instrument.
    Quotes,
    /// The manual price only; there are no quotes.
    Manual,
    /// Recorded account balances.
    Balances,
    /// The positions of a securities account, valued with their quotes and
    /// the quantities held on each day.
    Positions,
    /// All accounts of a portfolio together.
    NetWorth,
}

/// One day of a value series.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct HistoryPoint {
    pub day: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    #[cfg_attr(feature = "openapi", schema(value_type = String, example = "131.42"))]
    pub value: Decimal,
    /// Purchase cost of what was held that day, where known (securities
    /// accounts); value above it is a gain.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>, example = "120.00"))]
    pub invested: Option<Decimal>,
    /// Net worth only: the purchase cost of the positions alone, the base
    /// of the return in percent.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>, example = "40000.00"))]
    pub cost: Option<Decimal>,
}

/// A daily series, oldest first: the price per unit of a position, or the
/// value of an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct History {
    pub currency: Currency,
    pub source: HistorySource,
    pub points: Vec<HistoryPoint>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum TransactionKind {
    Buy,
    Sell,
    Dividend,
}

/// A buy, sell or dividend of a position. Amounts are in the account's
/// currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Transaction {
    pub id: Uuid,
    pub holding_id: Uuid,
    pub kind: TransactionKind,
    pub day: NaiveDate,
    /// Units bought or sold; none for dividends.
    #[serde(with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>, example = "10"))]
    pub quantity: Option<Decimal>,
    /// Price per unit.
    pub price: Option<Money>,
    /// Gross total: quantity × price, or the dividend before taxes.
    pub amount: Money,
    pub fees: Option<Money>,
    pub taxes: Option<Money>,
    pub note: Option<String>,
    /// `manual`, `opening` (taken over from the position) or a plugin.
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct CreateTransaction {
    pub kind: TransactionKind,
    /// Defaults to today.
    #[serde(default)]
    pub day: Option<NaiveDate>,
    /// Required for buy and sell.
    #[serde(default, with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>, example = "10"))]
    pub quantity: Option<Decimal>,
    /// Per unit; for buy and sell either this or `amount`.
    #[serde(default, with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>, example = "131.40"))]
    pub price: Option<Decimal>,
    /// Gross total; required for dividends.
    #[serde(default, with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>, example = "1314.00"))]
    pub amount: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>, example = "1.00"))]
    pub fees: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>, example = "0"))]
    pub taxes: Option<Decimal>,
    #[serde(default)]
    pub note: Option<String>,
}

/// The transactions of a position with what follows from them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct TransactionLedger {
    /// The position itself, read from the same database snapshot as the
    /// transactions, so its quantity and unrealized gain match them even
    /// while someone else books a sale.
    pub holding: Holding,
    /// Newest first.
    pub transactions: Vec<Transaction>,
    /// Gains of sells over their average cost, after fees and taxes.
    pub realized_gain: Money,
    /// Dividends after taxes.
    pub dividends: Money,
    pub fees: Money,
    pub taxes: Money,
}

/// What a booking on a cash account is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum BookingKind {
    /// Interest credited (Zinsgutschrift).
    Interest,
    Deposit,
    Withdrawal,
    Fee,
}

impl BookingKind {
    /// Whether the booking adds money to the account.
    pub fn is_credit(self) -> bool {
        matches!(self, Self::Interest | Self::Deposit)
    }
}

/// A booking on an account: interest, a deposit, a withdrawal or a fee.
/// Amounts are positive, in the account's currency; the kind says which
/// way the money went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct Booking {
    pub id: Uuid,
    pub account_id: Uuid,
    pub kind: BookingKind,
    pub day: NaiveDate,
    /// Gross amount; for interest before taxes.
    pub amount: Money,
    /// Taxes withheld from interest.
    pub taxes: Option<Money>,
    pub note: Option<String>,
    /// Who paid or was paid, for bookings from a bank.
    #[serde(default)]
    pub counterparty: Option<String>,
    /// `manual`, `calculated` (booked automatically from the interest
    /// terms), `enable_banking` or a plugin.
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct CreateBooking {
    pub kind: BookingKind,
    /// Defaults to today.
    #[serde(default)]
    pub day: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    #[cfg_attr(feature = "openapi", schema(value_type = String, example = "42.17"))]
    pub amount: Decimal,
    /// Interest only.
    #[serde(default, with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>, example = "11.12"))]
    pub taxes: Option<Decimal>,
    #[serde(default)]
    pub note: Option<String>,
    /// Also change the balance by the booking (net of taxes): the balance
    /// on its day becomes the one before plus or minus the booking. Only
    /// when no balance was recorded after that day.
    #[serde(default)]
    pub update_balance: bool,
}

/// One interest period with the interest the balances earned in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct InterestPeriod {
    pub start: NaiveDate,
    /// The day the interest is credited.
    pub end: NaiveDate,
    /// Interest at the current rate on the recorded balances.
    pub estimate: Money,
    /// Interest booked with a day in this period (or up to a week after,
    /// when banks credit at the start of the next one).
    pub booked: Option<Money>,
}

/// Interest and yield of an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct InterestSummary {
    pub terms: Option<InterestTerms>,
    /// The running period: interest earned so far and what it will likely
    /// be at its end, assuming the latest balance stays.
    pub current: Option<InterestPeriod>,
    /// Interest so far in the running period.
    pub accrued: Option<Money>,
    /// The period that ended last, to book what it earned.
    pub previous: Option<InterestPeriod>,
    /// A year of interest on the latest balance at the current rate.
    pub yearly_estimate: Option<Money>,
    /// Gross interest booked over the last twelve months.
    pub received_12m: Money,
    /// Gross interest booked in all.
    pub received: Money,
    /// Taxes withheld from interest in all.
    pub taxes: Money,
    /// Interest booked over the last twelve months in percent a year of
    /// the average balance (since the first balance, if that is newer).
    #[serde(default, with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>, example = "2.71"))]
    pub effective_rate: Option<Decimal>,
}

/// Period of a performance figure, ending today.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub enum PerformanceRange {
    #[serde(rename = "1m")]
    OneMonth,
    #[serde(rename = "3m")]
    ThreeMonths,
    #[serde(rename = "6m")]
    SixMonths,
    #[serde(rename = "ytd")]
    YearToDate,
    #[serde(rename = "1y")]
    OneYear,
    #[serde(rename = "3y")]
    ThreeYears,
    #[serde(rename = "5y")]
    FiveYears,
    /// Since the first value.
    #[default]
    #[serde(rename = "max")]
    Max,
}

/// Return over a period. Percentages have two decimals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct PerformanceMetrics {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub start_value: Money,
    pub end_value: Money,
    /// Paid in (buys incl. fees) minus taken out (sales and dividends after
    /// fees and taxes) within the period.
    pub net_inflow: Money,
    /// end value − start value − net inflow: price gains, dividends and
    /// realized gains together.
    pub gain: Money,
    /// True time-weighted rate of return in percent for the whole period:
    /// independent of when and how much was paid in.
    #[serde(with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>, example = "12.34"))]
    pub ttwror: Option<Decimal>,
    /// TTWROR per year; only for periods of a year or more.
    #[serde(with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>, example = "7.10"))]
    pub ttwror_annualized: Option<Decimal>,
    /// Internal rate of return in percent per year (money-weighted): the
    /// yield of the money as it was actually paid in.
    #[serde(with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>, example = "6.85"))]
    pub xirr: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct AccountPerformance {
    pub account_id: Uuid,
    pub metrics: PerformanceMetrics,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct HoldingPerformance {
    pub holding_id: Uuid,
    pub account_id: Uuid,
    pub metrics: PerformanceMetrics,
}

/// Performance of the securities of a portfolio: all together (in the base
/// currency), per securities account and per position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct PortfolioPerformance {
    pub range: PerformanceRange,
    pub total: Option<PerformanceMetrics>,
    pub accounts: Vec<AccountPerformance>,
    pub holdings: Vec<HoldingPerformance>,
}

/// What a CSV file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ImportTarget {
    /// Buys, sells and dividends of a securities account (broker export).
    Transactions,
    /// Account statement of a cash account (bank export).
    Bookings,
}

/// What separates the decimals in a CSV file. The other sign groups
/// thousands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum DecimalMark {
    /// `1.234,56`
    Comma,
    /// `1,234.56`
    Point,
}

/// How a CSV file writes dates with slashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum DateOrder {
    /// `31/12/2026`
    DayFirst,
    /// `12/31/2026`
    MonthFirst,
}

/// Which column holds what, by header. Detected from the headers when
/// left out; set one to correct the detection, or to an empty string for
/// "no such column".
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct ColumnMapping {
    #[serde(default)]
    pub date: Option<String>,
    /// Kind of the row: buy, sell, dividend, interest, fee, ...
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub isin: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub quantity: Option<String>,
    #[serde(default)]
    pub price: Option<String>,
    #[serde(default)]
    pub amount: Option<String>,
    #[serde(default)]
    pub fees: Option<String>,
    #[serde(default)]
    pub taxes: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub counterparty: Option<String>,
    /// Balance after the row (bank statements).
    #[serde(default)]
    pub balance: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct ImportRequest {
    pub target: ImportTarget,
    /// The file, base64. UTF-8 or Windows-1252, separated by `;`, `,` or
    /// tabs.
    pub content: String,
    /// Only check and show what would be imported.
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub mapping: Option<ColumnMapping>,
    /// How to read `1.234` and `1,234`. Detected from the file when left out.
    #[serde(default)]
    pub decimal_mark: Option<DecimalMark>,
    /// How to read `03/05/2026`. Detected from the file when left out.
    #[serde(default)]
    pub date_order: Option<DateOrder>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ImportStatus {
    /// Imported, or would be on a dry run.
    New,
    /// Imported before; skipped.
    Duplicate,
    /// Not a row this import handles (e.g. a deposit in a broker export).
    Skipped,
    Error,
}

/// One row of the file and what became of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct ImportRow {
    /// Line in the file, from 1.
    pub line: u32,
    pub status: ImportStatus,
    pub message: Option<String>,
    pub day: Option<NaiveDate>,
    /// `buy`, `sell`, `dividend`, `interest`, `deposit`, `withdrawal`, `fee`.
    pub kind: Option<String>,
    /// Position (transactions) or counterparty (bookings).
    pub label: Option<String>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>))]
    pub quantity: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>))]
    pub amount: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct ImportReport {
    pub dry_run: bool,
    /// The file's headers.
    pub columns: Vec<String>,
    /// The mapping used.
    pub mapping: ColumnMapping,
    /// The decimal mark used.
    pub decimal_mark: DecimalMark,
    /// The order of day and month used.
    pub date_order: DateOrder,
    /// Some numbers can be read in two ways, and neither the file nor the
    /// request says which one is right.
    #[serde(default)]
    pub unclear_numbers: bool,
    /// The same for dates.
    #[serde(default)]
    pub unclear_dates: bool,
    /// Dry run only: new rows that were imported before with their numbers or
    /// dates read in another way. Importing them again counts them twice.
    #[serde(default)]
    pub imported_otherwise: u32,
    pub rows: Vec<ImportRow>,
    pub imported: u32,
    pub duplicates: u32,
    pub skipped: u32,
    pub errors: u32,
    /// Positions that were (or would be) created.
    pub new_positions: Vec<String>,
    /// Balance snapshots recorded from a balance column.
    pub balances: u32,
    /// Positions kept by hand (units without transactions) that the import
    /// books into: their units stay as the opening balance and the
    /// imported trades come on top.
    #[serde(default)]
    pub kept_by_hand: Vec<String>,
    /// Dry run only: why no row can be read with this mapping, e.g. because no
    /// date column was found.
    #[serde(default)]
    pub problem: Option<String>,
}
