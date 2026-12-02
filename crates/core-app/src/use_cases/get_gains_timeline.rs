// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/get_gains_timeline.py`.
//!
//! The timeline replays snapshots, transactions and settlements day by day. The
//! port follows Python statement by statement: dictionaries are `IndexMap`s so
//! that sums run in Python's order, `id(flow)` is the index of a flow in an arena
//! that also holds the flows the calculation derives, and a flow Python mutates
//! is mutated in the arena. Where Python is quadratic for no reason of its own
//! (the price of a day, the prior value of an asset), the port looks the value up
//! directly and gets the same result.
//!
//! Python reads market data from the network and from caches it writes: exchange
//! rates, historic metal prices, instrument prices and splits. The use case asks
//! [`MarketData`] and the exchange rate table exactly where Python would: the
//! instrument history provider ([`InstrumentHistory`]) and the cache of prices,
//! splits and resolved symbols in the database ([`InstrumentPriceHistoryPort`])
//! are called with the same arguments in the same order as in Python
//! (`_load_replay_history`, `_load_splits`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use core_domain::commodity::{COMMODITY_HISTORIC_CUTOFF, CommodityType, to_troy_ounces};
use core_domain::dates::{Date, add_days, days_between};
use core_domain::dezimal::{ArithmeticError, Checked};
use core_domain::exchange_rate::HistoricMetalRates;
use core_domain::gains_timeline::{
    AssetSnapshot, AssetValuation, FixedIncomeAccrual, GainsAssetFilter, GainsBasis,
    GainsBasisStatus, GainsCalculationMode, GainsFlow, GainsFlowProvenance, GainsMethod,
    GainsMetrics, GainsNotApplicableReason, GainsQuality, GainsSettlement, GainsSplit,
    GainsTimeline, GainsTimelinePoint, GainsTimelineQuery, GainsWarning,
};
use core_domain::global_position::{EquityType, ProductType};
use core_domain::instrument::{
    InstrumentDataRequest, InstrumentPricePoint, InstrumentSplit, InstrumentType, looks_like_isin,
};
use core_domain::transactions::TxType;
use core_domain::{Dezimal, Uuid};
use indexmap::{IndexMap, IndexSet};

use crate::ports::market::{HistoryAnswer, ProviderUnavailable};
use crate::ports::{
    Clock, EntityPort, ExchangeRateTable, GainsTimelinePort, InstrumentPriceHistoryPort, ReadError,
};
use crate::services::xirr::{annualized_xirr, xirr};

/// The splits of each instrument: `_splits_by_key`.
pub type SplitsByKey = IndexMap<(ProductType, String), IndexMap<Date, Dezimal>>;
/// The daily prices of each instrument: `_PriceHistory`.
pub type PriceHistory = IndexMap<(ProductType, String), BTreeMap<Date, Dezimal>>;
/// The historic metal prices of each commodity type, `None` where unavailable.
pub type HistoricRates = IndexMap<CommodityType, Option<HistoricMetalRates>>;

/// `InstrumentHistoryProvider` as the calculation, which runs on a blocking
/// thread, calls it.
pub trait InstrumentHistory: std::fmt::Debug {
    /// `get_history(request, from_date, to_date, preferred_symbol,
    /// preferred_source)`; the inner error is `InstrumentProviderUnavailable`.
    fn get_history(
        &self,
        request: &InstrumentDataRequest,
        from_date: Date,
        to_date: Date,
        preferred_symbol: Option<&str>,
        preferred_source: Option<&str>,
    ) -> Result<Result<HistoryAnswer, ProviderUnavailable>, ReadError>;

    /// Whether the provider has `get_splits` (`getattr(provider, "get_splits")`).
    fn has_splits(&self) -> bool {
        true
    }

    /// `get_splits(...)`: `None` where the provider failed.
    fn get_splits(
        &self,
        request: &InstrumentDataRequest,
        from_date: Date,
        to_date: Date,
        preferred_symbol: Option<&str>,
        preferred_source: Option<&str>,
    ) -> Result<Option<Vec<InstrumentSplit>>, ReadError>;
}

/// The market data Python fetches from the network or reads from caches it
/// fills. Each method is called exactly where Python would consult its source.
pub trait MarketData: std::fmt::Debug {
    /// `get_partial_historic_rates` of each commodity type, in this order.
    fn historic_metal_rates(&self, types: &[CommodityType]) -> Result<HistoricRates, ReadError>;

    /// `instrument_history_provider`, if the use case has one.
    fn instrument_history(&self) -> Option<&dyn InstrumentHistory>;

    /// `instrument_price_history`, if the use case has one.
    fn instrument_storage(&self) -> Option<&dyn InstrumentPriceHistoryPort>;
}

/// `_TAIL_SETTLE_DAYS`.
const TAIL_SETTLE_DAYS: i64 = 7;

const FIXED_INCOME_TYPES: [ProductType; 3] = [
    ProductType::Deposit,
    ProductType::Factoring,
    ProductType::RealEstateCf,
];
const INFLOW_TYPES: [TxType; 7] = [
    TxType::Buy,
    TxType::RightIssue,
    TxType::Subscription,
    TxType::TransferIn,
    TxType::SwitchTo,
    TxType::SwapTo,
    TxType::Investment,
];
const OUTFLOW_TYPES: [TxType; 8] = [
    TxType::Sell,
    TxType::RightSell,
    TxType::TransferOut,
    TxType::SwitchFrom,
    TxType::SwapFrom,
    TxType::Repayment,
    TxType::Interest,
    TxType::Dividend,
];
const REPLAY_PRODUCT_TYPES: [ProductType; 3] = [
    ProductType::StockEtf,
    ProductType::Fund,
    ProductType::Crypto,
];
const TRANSFER_OUT_TYPES: [TxType; 3] = [TxType::TransferOut, TxType::SwitchFrom, TxType::SwapFrom];
const TRANSFER_IN_TYPES: [TxType; 3] = [TxType::TransferIn, TxType::SwitchTo, TxType::SwapTo];
const CUSTODY_TRANSFER_TYPES: [TxType; 2] = [TxType::TransferIn, TxType::TransferOut];
/// `_INFLOW_SETTLE_DAYS`.
const INFLOW_SETTLE_DAYS: i64 = 7;
/// `_LATE_SETTLE_DAYS`.
const LATE_SETTLE_DAYS: i64 = 14;

/// `_QUANTITY_MATCH_TOLERANCE`, 0.02.
fn quantity_tolerance() -> Dezimal {
    Dezimal::from_scaled(2, 2)
}

fn is_inflow(tx: Option<TxType>) -> bool {
    tx.is_some_and(|tx| INFLOW_TYPES.contains(&tx))
}

fn is_outflow(tx: Option<TxType>) -> bool {
    tx.is_some_and(|tx| OUTFLOW_TYPES.contains(&tx))
}

/// `_POSITION_CHANGING_TYPES`.
fn is_position_changing(tx: Option<TxType>) -> bool {
    is_inflow(tx)
        || tx.is_some_and(|tx| {
            matches!(
                tx,
                TxType::Sell
                    | TxType::RightSell
                    | TxType::TransferOut
                    | TxType::SwitchFrom
                    | TxType::SwapFrom
            )
        })
}

fn is_fixed_income(product_type: ProductType) -> bool {
    FIXED_INCOME_TYPES.contains(&product_type)
}

fn is_buy_or_sell(tx: Option<TxType>) -> bool {
    matches!(tx, Some(TxType::Buy | TxType::Sell))
}

/// Why a calculation stops: Python would need data Rust does not have, or
/// Python itself fails.
#[derive(Debug)]
enum Halt {
    Read(ReadError),
    Arithmetic(ArithmeticError),
    /// An exception Python raises, such as a date beyond the calendar.
    Python(&'static str),
}

impl From<ReadError> for Halt {
    fn from(error: ReadError) -> Self {
        Halt::Read(error)
    }
}

impl From<ArithmeticError> for Halt {
    fn from(error: ArithmeticError) -> Self {
        Halt::Arithmetic(error)
    }
}

impl From<Halt> for ReadError {
    fn from(halt: Halt) -> Self {
        match halt {
            Halt::Read(error) => error,
            Halt::Arithmetic(error) => ReadError::Unreadable(format!("a decimal signal ({error})")),
            Halt::Python(reason) => ReadError::Unreadable(reason.to_owned()),
        }
    }
}

type R<T> = Result<T, Halt>;

fn v(value: Checked) -> R<Dezimal> {
    Ok(value.value()?)
}

/// `-value`.
fn neg(value: Dezimal) -> R<Dezimal> {
    v(-value)
}

fn shift(day: Date, days: i64) -> R<Date> {
    add_days(day, days).ok_or(Halt::Python("a date beyond the calendar"))
}

/// `date.min`.
fn date_min() -> Date {
    Date::constant(1, 1, 1)
}

/// `day - timedelta(days=min(n, (day - date.min).days))`.
fn back_within_calendar(day: Date, days: i64) -> R<Date> {
    shift(day, -days.min(days_between(day, date_min())))
}

/// `_AssetIdentity`. The texts are shared, so that the identities the
/// calculation copies from map to map every day cost a reference count each.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Identity {
    holder: Rc<str>,
    product_type: ProductType,
    asset_key: Rc<str>,
    currency: Rc<str>,
    portfolio: Rc<str>,
    equity: Rc<str>,
    wallet: Rc<str>,
}

/// `_identity_key(identity)`: the identity without portfolio and equity type.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    holder: Rc<str>,
    product_type: ProductType,
    asset_key: Rc<str>,
    currency: Rc<str>,
    wallet: Rc<str>,
}

impl Identity {
    fn key(&self) -> Key {
        Key {
            holder: self.holder.clone(),
            product_type: self.product_type,
            asset_key: self.asset_key.clone(),
            currency: self.currency.clone(),
            wallet: self.wallet.clone(),
        }
    }

    /// `_valuation_identity`.
    fn of_valuation(holder: &str, valuation: &AssetValuation) -> Self {
        Identity {
            holder: holder.into(),
            product_type: valuation.product_type,
            asset_key: valuation.asset_key.as_str().into(),
            currency: valuation.currency.as_str().into(),
            portfolio: valuation
                .portfolio_name
                .as_deref()
                .unwrap_or_default()
                .into(),
            equity: valuation.equity_type.map_or("", EquityType::as_str).into(),
            wallet: valuation
                .wallet_id
                .map(|id| id.to_string())
                .unwrap_or_default()
                .into(),
        }
    }

    /// `_flow_identity`.
    fn of_flow(flow: &GainsFlow) -> Self {
        Identity {
            holder: flow.holder.as_str().into(),
            product_type: flow.product_type,
            asset_key: flow.asset_key.as_str().into(),
            currency: flow.currency.as_str().into(),
            portfolio: flow.portfolio_name.as_deref().unwrap_or_default().into(),
            equity: flow.equity_type.map_or("", EquityType::as_str).into(),
            wallet: flow
                .wallet_id
                .map(|id| id.to_string())
                .unwrap_or_default()
                .into(),
        }
    }
}

/// `_ReplayPosition`.
#[derive(Debug, Clone)]
struct ReplayPosition {
    quantity: Option<Dezimal>,
    book_value: Dezimal,
    /// (settlement day, book value, redeemed value)
    in_flight: Vec<(Date, Dezimal, Dezimal)>,
}

impl Default for ReplayPosition {
    fn default() -> Self {
        ReplayPosition {
            quantity: Some(Dezimal::ZERO),
            book_value: Dezimal::ZERO,
            in_flight: Vec::new(),
        }
    }
}

impl ReplayPosition {
    fn in_flight_at(&self, day: Date) -> R<(Dezimal, Dezimal)> {
        let mut book = Dezimal::ZERO;
        let mut value = Dezimal::ZERO;
        for (settles_on, leg_book, leg_value) in &self.in_flight {
            if day < *settles_on {
                book = v(book + *leg_book)?;
                value = v(value + *leg_value)?;
            }
        }
        Ok((book, value))
    }
}

/// `_TransferTransition`.
#[derive(Debug, Clone)]
struct TransferTransition {
    source: Identity,
    target: Identity,
    target_required_quantity: Dezimal,
    resolved: bool,
}

type Valuations = IndexMap<Identity, Rc<AssetValuation>>;
type Values = IndexMap<Identity, Dezimal>;

/// A borrowed `(product type, asset key)`, to look up the splits and prices of
/// an instrument without building the owned key: it hashes as the owned tuple.
#[derive(Hash)]
struct Instrument<'a>(ProductType, &'a str);

impl indexmap::Equivalent<(ProductType, String)> for Instrument<'_> {
    fn equivalent(&self, key: &(ProductType, String)) -> bool {
        self.0 == key.0 && self.1 == key.1
    }
}
/// Per replayed identity: first and last replayed day, end of its tail.
type ReplayWindows = IndexMap<Identity, (Date, Date, Date)>;
/// Per identity: the days of its trades, the running quantity and the running
/// count of trades without a quantity.
type TradeTotals = HashMap<Key, (Vec<Date>, Vec<Dezimal>, Vec<usize>)>;
type FlowId = usize;

/// `_matches`.
fn matches(
    product_type: ProductType,
    asset_key: &str,
    filters: &[GainsAssetFilter],
    portfolio_name: Option<&str>,
    equity_type: Option<EquityType>,
    wallet_id: Option<Uuid>,
    related_portfolios: &[String],
) -> bool {
    let mut portfolios: Vec<&str> = Vec::new();
    if let Some(name) = portfolio_name.filter(|name| !name.is_empty()) {
        portfolios.push(name);
    }
    portfolios.extend(related_portfolios.iter().map(String::as_str));
    filters.iter().any(|filter| {
        product_type == filter.product_type
            && (filter.asset_keys.is_empty()
                || filter.asset_keys.iter().any(|key| key == asset_key)
                || (product_type == ProductType::Commodity
                    && filter
                        .asset_keys
                        .iter()
                        .any(|key| asset_key.starts_with(&format!("{key}:")))))
            && (filter.portfolio_names.is_empty()
                || portfolios
                    .iter()
                    .any(|name| filter.portfolio_names.iter().any(|wanted| wanted == name)))
            && (filter.equity_types.is_empty()
                || equity_type.is_some_and(|equity| filter.equity_types.contains(&equity)))
            && (filter.wallet_ids.is_empty()
                || wallet_id.is_some_and(|wallet| filter.wallet_ids.contains(&wallet)))
    })
}

fn valuation_matches(valuation: &AssetValuation, filters: &[GainsAssetFilter]) -> bool {
    matches(
        valuation.product_type,
        &valuation.asset_key,
        filters,
        valuation.portfolio_name.as_deref(),
        valuation.equity_type,
        valuation.wallet_id,
        &[],
    )
}

fn flow_matches(flow: &GainsFlow, filters: &[GainsAssetFilter]) -> bool {
    matches(
        flow.product_type,
        &flow.asset_key,
        filters,
        flow.portfolio_name.as_deref(),
        flow.equity_type,
        flow.wallet_id,
        &flow.related_portfolios,
    )
}

/// `_is_historically_revaluable`.
fn is_historically_revaluable(valuation: &AssetValuation) -> bool {
    valuation.product_type == ProductType::Commodity
        && valuation.commodity_type.is_some()
        && valuation.weight.is_some()
        && valuation.weight_unit.is_some()
}

/// `_price_at`: the price of the day or of the closest earlier one.
fn price_at(prices: &BTreeMap<Date, Dezimal>, day: Date) -> Option<Dezimal> {
    prices.range(..=day).next_back().map(|(_, price)| *price)
}

/// `_transaction_cash`.
fn transaction_cash(flow: &GainsFlow, accrual: FixedIncomeAccrual) -> R<Dezimal> {
    let tx = flow.transaction_type;
    if tx == Some(TxType::Split) {
        return neg(v(flow.amount - flow.fees - flow.retentions)?);
    }
    if is_inflow(tx) {
        return v(flow.amount + flow.fees + flow.retentions);
    }
    if is_outflow(tx) {
        if tx == Some(TxType::Interest)
            && is_fixed_income(flow.product_type)
            && accrual == FixedIncomeAccrual::Gross
        {
            return neg(v(flow.amount - flow.fees)?);
        }
        return neg(v(flow.amount - flow.fees - flow.retentions)?);
    }
    Ok(Dezimal::ZERO)
}

/// `_fee_cost`.
fn fee_cost(flow: &GainsFlow) -> R<Dezimal> {
    if flow.transaction_type == Some(TxType::Fee) {
        return v(flow.amount + flow.fees + flow.retentions);
    }
    Ok(Dezimal::ZERO)
}

/// `_signed_flow_quantity`.
fn signed_flow_quantity(flow: &GainsFlow) -> Option<Dezimal> {
    let quantity = flow.quantity?;
    if is_inflow(flow.transaction_type) {
        Some(quantity)
    } else {
        (-quantity).value().ok()
    }
}

/// `_requires_market_position_observation`.
fn requires_market_position_observation(flow: &GainsFlow) -> bool {
    !is_fixed_income(flow.product_type)
        && is_position_changing(flow.transaction_type)
        && flow.quantity.is_some()
}

/// `_market_position_change_is_observed`.
fn market_position_change_is_observed(
    previous: Option<&AssetValuation>,
    current: Option<&AssetValuation>,
) -> bool {
    match (previous, current) {
        (Some(previous), Some(current)) => match (previous.quantity, current.quantity) {
            (Some(previous), Some(current)) => previous != current,
            _ => true,
        },
        _ => true,
    }
}

/// `_period_return`.
fn period_return(value: Dezimal, flow: Dezimal, previous_value: Dezimal) -> R<Dezimal> {
    let denominator = v(previous_value + flow.max(Dezimal::ZERO))?;
    if denominator <= 0 {
        return Ok(Dezimal::ZERO);
    }
    v((value - flow.min(Dezimal::ZERO)) / denominator - Dezimal::ONE)
}

/// `_unit_value`.
fn unit_value(
    quantity: Dezimal,
    value: Dezimal,
    previous_quantity: Dezimal,
    previous_value: Dezimal,
) -> R<Option<Dezimal>> {
    if quantity != 0 {
        return Ok(Some(v(value / quantity)?));
    }
    if previous_quantity != 0 {
        return Ok(Some(v(previous_value / previous_quantity)?));
    }
    Ok(None)
}

/// `_sum_by_type`: summed per holder first, then across holders.
fn sum_by_type(values: &Values) -> R<IndexMap<ProductType, Dezimal>> {
    let mut by_holder: IndexMap<&str, IndexMap<ProductType, Dezimal>> = IndexMap::new();
    for (identity, value) in values {
        let slot = by_holder
            .entry(&*identity.holder)
            .or_default()
            .entry(identity.product_type)
            .or_insert(Dezimal::ZERO);
        *slot = v(*slot + *value)?;
    }
    let mut result: IndexMap<ProductType, Dezimal> = IndexMap::new();
    for values_by_type in by_holder.values() {
        for (product_type, value) in values_by_type {
            let slot = result.entry(*product_type).or_insert(Dezimal::ZERO);
            *slot = v(*slot + *value)?;
        }
    }
    Ok(result)
}

fn sum<'a>(values: impl IntoIterator<Item = &'a Dezimal>) -> R<Dezimal> {
    let mut total = Dezimal::ZERO;
    for value in values {
        total = v(total + *value)?;
    }
    Ok(total)
}

fn add_to<K: std::hash::Hash + Eq>(
    map: &mut IndexMap<K, Dezimal>,
    key: K,
    amount: Dezimal,
) -> R<()> {
    let slot = map.entry(key).or_insert(Dezimal::ZERO);
    *slot = v(*slot + amount)?;
    Ok(())
}

/// `_flatten`.
fn flatten(current: &IndexMap<String, Valuations>) -> Valuations {
    current
        .values()
        .flat_map(|assets| assets.iter().map(|(id, val)| (id.clone(), val.clone())))
        .collect()
}

/// `_retain_fixed_income_terms`.
fn retain_fixed_income_terms(
    previous: Option<&Rc<AssetValuation>>,
    current: &AssetValuation,
) -> AssetValuation {
    let Some(previous) = previous else {
        return current.clone();
    };
    if !is_fixed_income(current.product_type) || previous.product_type != current.product_type {
        return current.clone();
    }
    let unset = |rate: Option<Dezimal>| rate.is_none_or(|rate| rate == 0);
    let mut interest_rate = current.interest_rate;
    let mut extended_interest_rate = current.extended_interest_rate;
    if unset(interest_rate) && !unset(previous.interest_rate) {
        interest_rate = previous.interest_rate;
    }
    if unset(extended_interest_rate) && !unset(previous.extended_interest_rate) {
        extended_interest_rate = previous.extended_interest_rate;
    }
    let mut retained = current.clone();
    retained.interest_rate = interest_rate;
    retained.extended_interest_rate = extended_interest_rate;
    retained
}

/// `_contractual_accrued_interest`.
fn contractual_accrued_interest(valuation: &AssetValuation, day: Date) -> R<Dezimal> {
    let (Some(start), Some(rate)) = (valuation.start_date, valuation.interest_rate) else {
        return Ok(Dezimal::ZERO);
    };
    if day <= start {
        return Ok(Dezimal::ZERO);
    }
    let principal = valuation.market_value;
    let maturity = valuation.maturity;
    let first_end = maturity.map_or(day, |maturity| day.min(maturity));
    let year = Dezimal::from(365);
    let mut interest = v(principal * rate * Dezimal::from(days_between(first_end, start)) / year)?;
    let Some(maturity) = maturity.filter(|maturity| day > *maturity) else {
        return Ok(interest);
    };
    let extension_end = valuation.extended_maturity.unwrap_or(maturity);
    if extension_end > maturity {
        let extended_end = day.min(extension_end);
        let extended_rate = valuation.extended_interest_rate.unwrap_or(rate);
        interest = v(interest
            + principal * extended_rate * Dezimal::from(days_between(extended_end, maturity))
                / year)?;
    }
    if let Some(late) = valuation.late_interest_rate
        && day > extension_end
    {
        interest =
            v(interest
                + principal * late * Dezimal::from(days_between(day, extension_end)) / year)?;
    }
    Ok(interest)
}

/// `_accrued_interest`.
fn accrued_interest(
    valuation: &AssetValuation,
    day: Date,
    known: Option<&IndexMap<Date, Dezimal>>,
    recognized: Option<&HashSet<Date>>,
) -> R<Dezimal> {
    let Some(start) = valuation.start_date else {
        return Ok(Dezimal::ZERO);
    };
    if day <= start {
        return Ok(Dezimal::ZERO);
    }
    let mut payment_days: Vec<Date> = known
        .map(|known| {
            known
                .keys()
                .copied()
                .filter(|payment| *payment > start)
                .collect()
        })
        .unwrap_or_default();
    payment_days.sort();
    if let Some(known) = known.filter(|_| !payment_days.is_empty()) {
        let paid_last = payment_days.iter().copied().rfind(|payment| {
            *payment <= day && recognized.is_some_and(|days| days.contains(payment))
        });
        let period_start = paid_last.unwrap_or(start);
        if let Some(next) = payment_days
            .iter()
            .copied()
            .find(|payment| *payment > period_start)
        {
            let amount = known.get(&next).copied().unwrap_or(Dezimal::ZERO);
            if next <= day {
                return Ok(amount);
            }
            return v(amount * Dezimal::from(days_between(day, period_start))
                / Dezimal::from(days_between(next, period_start)));
        }
        return v(contractual_accrued_interest(valuation, day)?
            - contractual_accrued_interest(valuation, period_start)?);
    }
    contractual_accrued_interest(valuation, day)
}

/// `_has_unobserved_inflow`.
fn has_unobserved_inflow(
    flows: &[GainsFlow],
    unreconciled: &IndexMap<Identity, Vec<FlowId>>,
    pending_fixed_income: &IndexMap<Identity, Vec<FlowId>>,
    since: Option<Date>,
) -> bool {
    unreconciled
        .values()
        .chain(pending_fixed_income.values())
        .flatten()
        .filter_map(|id| flows.get(*id))
        .any(|flow| {
            is_inflow(flow.transaction_type) && since.is_none_or(|since| flow.moment.date >= since)
        })
}

/// `_hybrid_quality`.
fn hybrid_quality(provenance: &HashSet<GainsFlowProvenance>) -> (GainsQuality, Vec<GainsWarning>) {
    if provenance.contains(&GainsFlowProvenance::Unknown) {
        return (
            GainsQuality::Degraded,
            vec![GainsWarning::UnreconciledFlows],
        );
    }
    let mut warnings = Vec::new();
    if provenance.contains(&GainsFlowProvenance::ReplayedPositions) {
        warnings.push(GainsWarning::ReplayedPositions);
    }
    if provenance.contains(&GainsFlowProvenance::QuantityResidual)
        || provenance.contains(&GainsFlowProvenance::NetContributionFallback)
    {
        warnings.push(GainsWarning::InferredFlows);
    }
    if warnings.is_empty() {
        (GainsQuality::Complete, warnings)
    } else {
        (GainsQuality::Estimated, warnings)
    }
}

/// `_empty`.
fn empty(query: &GainsTimelineQuery) -> GainsTimeline {
    let mut timeline = GainsTimeline::new(query.base_currency.clone());
    if query.calculation_mode == GainsCalculationMode::Snapshots {
        timeline.method = GainsMethod::SnapshotBookBasis;
        timeline.basis = GainsBasis::BookBasis;
    }
    timeline
}

/// `_copy_metrics`.
fn copy_metrics(metrics: &GainsMetrics, base: Option<Dezimal>) -> R<GainsMetrics> {
    let index = match metrics.index {
        None => None,
        Some(index) => Some(match base.filter(|base| *base != 0) {
            Some(base) => v(index * Dezimal::from(100) / base)?,
            None => Dezimal::from(100),
        }),
    };
    Ok(GainsMetrics { index, ..*metrics })
}

/// `_slice`: the points of the range, each index rebased to the first point.
fn slice(timeline: GainsTimeline, query: &GainsTimelineQuery, yesterday: Date) -> R<GainsTimeline> {
    let upper = query.to_date.map_or(yesterday, |to| to.min(yesterday));
    let GainsTimeline { points, .. } = &timeline;
    let points: Vec<&GainsTimelinePoint> = points
        .iter()
        .filter(|point| {
            point.date <= upper && query.from_date.is_none_or(|from| point.date >= from)
        })
        .collect();
    let Some(first) = points.first() else {
        return Ok(GainsTimeline {
            points: Vec::new(),
            ..timeline
        });
    };
    let total_base = first.metrics.index;
    let mut bucket_bases: IndexMap<String, Option<Dezimal>> = first
        .breakdown
        .iter()
        .map(|(product_type, metrics)| (product_type.clone(), metrics.index))
        .collect();
    let mut sliced = Vec::with_capacity(points.len());
    for point in &points {
        let mut breakdown = IndexMap::new();
        for (product_type, metrics) in &point.breakdown {
            let base = *bucket_bases
                .entry(product_type.clone())
                .or_insert(metrics.index);
            breakdown.insert(product_type.clone(), copy_metrics(metrics, base)?);
        }
        sliced.push(GainsTimelinePoint {
            date: point.date,
            metrics: copy_metrics(&point.metrics, total_base)?,
            breakdown,
            estimated: point.estimated,
        });
    }
    Ok(GainsTimeline {
        points: sliced,
        ..timeline
    })
}

/// The calculation's mutable context: the flows by id, the splits and the
/// exchange rates.
struct Engine<'a> {
    flows: Vec<GainsFlow>,
    splits: SplitsByKey,
    rates: Option<&'a ExchangeRateTable>,
    accrual: FixedIncomeAccrual,
    target: String,
}

impl Engine<'_> {
    fn flow(&self, id: FlowId) -> R<&GainsFlow> {
        self.flows
            .get(id)
            .ok_or(Halt::Python("an unknown transaction"))
    }

    /// `_convert`: `None` where Python has no rate; stops where Rust has none.
    fn convert(&self, value: Dezimal, source: &str) -> R<Option<Dezimal>> {
        if source.is_empty() || source == self.target {
            return Ok(Some(value));
        }
        let Some(rates) = self.rates else {
            return Err(Halt::Read(ReadError::Unreadable(
                "an amount that needs an exchange rate".to_owned(),
            )));
        };
        let Some(rate) = rates
            .get(&self.target)
            .and_then(|quotes| quotes.get(source))
        else {
            return Ok(None);
        };
        if *rate == 0 {
            return Ok(None);
        }
        Ok(Some(v(value / *rate)?))
    }

    /// `_split_factor`.
    fn split_factor(&self, product_type: ProductType, asset_key: &str, after: Date) -> R<Dezimal> {
        let Some(splits) = self.splits.get(&Instrument(product_type, asset_key)) else {
            return Ok(Dezimal::ONE);
        };
        let mut ratio = Dezimal::ONE;
        for (split_day, split_ratio) in splits {
            if after < *split_day {
                ratio = v(ratio * *split_ratio)?;
            }
        }
        Ok(ratio)
    }

    /// `_adjusted_quantity`.
    fn adjusted_quantity(&self, flow: &GainsFlow, quantity: Option<Dezimal>) -> R<Option<Dezimal>> {
        let Some(quantity) = quantity else {
            return Ok(None);
        };
        Ok(Some(v(quantity
            * self.split_factor(
                flow.product_type,
                &flow.asset_key,
                flow.moment.date,
            )?)?))
    }

    /// `_split_adjusted_quantity`.
    fn split_adjusted_quantity(&self, flow: &GainsFlow) -> R<Option<Dezimal>> {
        self.adjusted_quantity(flow, flow.quantity)
    }

    /// `_net_quantity_is_zero`.
    fn net_quantity_is_zero(&self, ids: &[FlowId]) -> R<bool> {
        let mut quantity = Dezimal::ZERO;
        let mut has_quantified = false;
        for id in ids {
            let flow = self.flow(*id)?;
            if flow.transaction_type == Some(TxType::Split) && flow.amount > 0 {
                let Some(price) = flow.price.filter(|price| *price > 0) else {
                    return Ok(false);
                };
                let Some(cash_quantity) =
                    self.adjusted_quantity(flow, Some(v(flow.amount / price)?))?
                else {
                    return Ok(false);
                };
                quantity = v(quantity - cash_quantity)?;
                continue;
            }
            if !is_position_changing(flow.transaction_type) {
                continue;
            }
            let Some(adjusted) = self.split_adjusted_quantity(flow)? else {
                return Ok(false);
            };
            has_quantified = true;
            quantity = if is_inflow(flow.transaction_type) {
                v(quantity + adjusted)?
            } else {
                v(quantity - adjusted)?
            };
        }
        Ok(has_quantified && quantity <= 0)
    }

    /// `_replay_windows`: per identity the first and last replayed day and the
    /// end of its tail, and the days the replay adds to the grid.
    fn replay_windows(
        &self,
        flow_ids: &[FlowId],
        snapshots: &[&AssetSnapshot],
        filters: &[GainsAssetFilter],
        yesterday: Date,
        range_from: Option<Date>,
        collect_days: bool,
    ) -> R<(ReplayWindows, HashSet<Date>)> {
        let mut latest_pre_range: HashMap<Key, Date> = HashMap::new();
        let mut covering_day: HashMap<Key, Date> = HashMap::new();
        let mut covering_identity: HashMap<Key, Identity> = HashMap::new();
        for snapshot in snapshots {
            let snapshot_day = snapshot.moment.date;
            for valuation in &snapshot.valuations {
                if !valuation_matches(valuation, filters) {
                    continue;
                }
                let identity = Identity::of_valuation(&snapshot.holder, valuation);
                let key = identity.key();
                if range_from.is_some_and(|from| snapshot_day < from) {
                    if latest_pre_range
                        .get(&key)
                        .is_none_or(|latest| snapshot_day > *latest)
                    {
                        latest_pre_range.insert(key, snapshot_day);
                    }
                } else if covering_day
                    .get(&key)
                    .is_none_or(|covering| snapshot_day < *covering)
                {
                    covering_day.insert(key.clone(), snapshot_day);
                    covering_identity.insert(key, identity);
                }
            }
        }

        let mut bounds: IndexMap<Key, (Date, Date)> = IndexMap::new();
        let mut flow_days: HashMap<Key, IndexSet<Date>> = HashMap::new();
        let mut identities: HashMap<Key, Identity> = HashMap::new();
        let mut flows_by_key: HashMap<Key, Vec<FlowId>> = HashMap::new();
        for id in flow_ids {
            let flow = self.flow(*id)?;
            flows_by_key
                .entry(Identity::of_flow(flow).key())
                .or_default()
                .push(*id);
            if !REPLAY_PRODUCT_TYPES.contains(&flow.product_type)
                || !is_position_changing(flow.transaction_type)
                || !flow_matches(flow, filters)
            {
                continue;
            }
            let identity = Identity::of_flow(flow);
            let key = identity.key();
            let day = flow.moment.date;
            let entry = bounds.entry(key.clone()).or_insert((day, day));
            entry.0 = entry.0.min(day);
            entry.1 = entry.1.max(day);
            flow_days.entry(key.clone()).or_default().insert(day);
            match identities.get(&key) {
                Some(existing)
                    if !(existing.portfolio.is_empty() && !identity.portfolio.is_empty()) => {}
                _ => {
                    identities.insert(key, identity);
                }
            }
        }
        for id in flow_ids {
            let flow = self.flow(*id)?;
            if flow.transaction_type != Some(TxType::Split)
                || flow.amount <= 0
                || !REPLAY_PRODUCT_TYPES.contains(&flow.product_type)
                || !flow_matches(flow, filters)
            {
                continue;
            }
            let key = Identity::of_flow(flow).key();
            let day = flow.moment.date;
            let Some(entry) = bounds.get_mut(&key) else {
                continue;
            };
            if day < entry.0 {
                continue;
            }
            entry.1 = entry.1.max(day);
            flow_days.entry(key).or_default().insert(day);
        }

        let mut windows = ReplayWindows::new();
        let mut days: HashSet<Date> = HashSet::new();
        for (key, _) in &bounds {
            let replay_from = latest_pre_range.get(key).copied();
            let eligible: Vec<Date> = flow_days
                .get(key)
                .map(|days| {
                    days.iter()
                        .copied()
                        .filter(|day| replay_from.is_none_or(|from| *day > from))
                        .collect()
                })
                .unwrap_or_default();
            let (Some(first), Some(last)) = (
                eligible.iter().min().copied(),
                eligible.iter().max().copied(),
            ) else {
                continue;
            };
            let covering = covering_day.get(key).copied();
            if covering.is_some_and(|covering| covering <= first) {
                continue;
            }
            let end = match covering {
                Some(covering) => last.min(shift(covering, -1)?),
                None => last,
            };
            if first > end {
                continue;
            }
            if let Some(from) = range_from
                && last < from
                && self
                    .net_quantity_is_zero(flows_by_key.get(key).map_or(&[][..], Vec::as_slice))?
            {
                continue;
            }
            let Some(identity) = covering_identity
                .get(key)
                .or_else(|| identities.get(key))
                .cloned()
            else {
                continue;
            };
            let tail_end = match covering {
                Some(covering) => shift(covering, -1)?,
                None => yesterday,
            };
            windows.insert(identity, (first, end, tail_end));
            if collect_days {
                days.extend(
                    eligible
                        .iter()
                        .copied()
                        .filter(|day| first <= *day && *day <= end),
                );
                let mut day = first;
                while day <= tail_end {
                    days.insert(day);
                    day = shift(day, 1)?;
                }
            }
        }
        Ok((windows, days))
    }

    /// `_replay_transfer_pairs`: each transfer in with its source leg.
    fn replay_transfer_pairs(&self, flow_ids: &[FlowId]) -> R<IndexMap<FlowId, FlowId>> {
        let outgoing: Vec<FlowId> = flow_ids
            .iter()
            .copied()
            .filter(|id| {
                self.flows.get(*id).is_some_and(|flow| {
                    flow.transaction_type
                        .is_some_and(|tx| TRANSFER_OUT_TYPES.contains(&tx))
                })
            })
            .collect();
        let mut used: HashSet<FlowId> = HashSet::new();
        let mut pairs = IndexMap::new();
        let two_percent = Dezimal::from_scaled(2, 2);
        for incoming_id in flow_ids {
            let incoming = self.flow(*incoming_id)?;
            let Some(tx) = incoming
                .transaction_type
                .filter(|tx| TRANSFER_IN_TYPES.contains(tx))
            else {
                continue;
            };
            let max_days = if matches!(tx, TxType::SwitchTo | TxType::SwapTo) {
                1
            } else {
                7
            };
            let mut best: Option<(FlowId, i64)> = None;
            for outgoing_id in &outgoing {
                if used.contains(outgoing_id) {
                    continue;
                }
                let candidate = self.flow(*outgoing_id)?;
                if candidate.holder != incoming.holder
                    || candidate.product_type != incoming.product_type
                    || candidate.currency != incoming.currency
                    || candidate.wallet_id != incoming.wallet_id
                    || candidate.asset_key == incoming.asset_key
                {
                    continue;
                }
                let gap = days_between(incoming.moment.date, candidate.moment.date).abs();
                if gap > max_days {
                    continue;
                }
                let delta = v(candidate.amount - incoming.amount)?.abs();
                let reference = candidate
                    .amount
                    .abs()
                    .max(incoming.amount.abs())
                    .max(Dezimal::ONE);
                if v(delta / reference)? > two_percent {
                    continue;
                }
                if best.is_none_or(|(_, best_gap)| gap < best_gap) {
                    best = Some((*outgoing_id, gap));
                }
            }
            if let Some((best, _)) = best {
                used.insert(best);
                pairs.insert(*incoming_id, best);
            }
        }
        Ok(pairs)
    }

    /// `_inherit_transfer_portfolios`.
    fn inherit_transfer_portfolios(&mut self) {
        if !self.flows.iter().any(|flow| {
            flow.portfolio_name
                .as_deref()
                .is_some_and(|name| !name.is_empty())
        }) {
            return;
        }
        type PortfolioKey = (String, ProductType, String, String, Option<Uuid>);
        let key_of = |flow: &GainsFlow| -> PortfolioKey {
            (
                flow.holder.clone(),
                flow.product_type,
                flow.asset_key.clone(),
                flow.currency.clone(),
                flow.wallet_id,
            )
        };
        let mut related: HashMap<PortfolioKey, IndexSet<String>> = HashMap::new();
        let remember = |related: &mut HashMap<PortfolioKey, IndexSet<String>>, flow: &GainsFlow| {
            let entry = related.entry(key_of(flow)).or_default();
            if let Some(name) = flow
                .portfolio_name
                .as_deref()
                .filter(|name| !name.is_empty())
            {
                entry.insert(name.to_owned());
            }
            entry.extend(flow.related_portfolios.iter().cloned());
        };
        // `attach(flow, portfolios)`: Python iterates the set when it picks the
        // only portfolio, so one portfolio needs no order.
        let attach = |related: &mut HashMap<PortfolioKey, IndexSet<String>>,
                      flow: &mut GainsFlow,
                      portfolios: &IndexSet<String>|
         -> bool {
            if portfolios.is_empty() {
                return false;
            }
            let mut changed = false;
            let existing: HashSet<&String> = flow.related_portfolios.iter().collect();
            let extra: Vec<String> = portfolios
                .iter()
                .filter(|name| {
                    !existing.contains(name) && flow.portfolio_name.as_ref() != Some(*name)
                })
                .cloned()
                .collect();
            if !extra.is_empty() {
                let mut merged: Vec<String> = flow.related_portfolios.clone();
                merged.extend(extra);
                merged.sort();
                merged.dedup();
                flow.related_portfolios = merged;
                changed = true;
            }
            if flow.portfolio_name.as_deref().is_none_or(str::is_empty) && portfolios.len() == 1 {
                flow.portfolio_name = portfolios.first().cloned();
                changed = true;
            }
            remember(related, flow);
            changed
        };
        for flow in &self.flows {
            remember(&mut related, flow);
        }
        for index in 0..self.flows.len() {
            let Some(outgoing) = self.flows.get(index) else {
                continue;
            };
            if !outgoing
                .transaction_type
                .is_some_and(|tx| TRANSFER_OUT_TYPES.contains(&tx))
            {
                continue;
            }
            let mut destinations: IndexSet<String> = IndexSet::new();
            if let Some(name) = outgoing
                .portfolio_name
                .as_deref()
                .filter(|name| !name.is_empty())
            {
                destinations.insert(name.to_owned());
            }
            destinations.extend(outgoing.related_portfolios.iter().cloned());
            for incoming in &self.flows {
                let Some(tx) = incoming
                    .transaction_type
                    .filter(|tx| TRANSFER_IN_TYPES.contains(tx))
                else {
                    continue;
                };
                let Some(name) = incoming
                    .portfolio_name
                    .as_deref()
                    .filter(|name| !name.is_empty())
                else {
                    continue;
                };
                let max_days = if tx == TxType::SwitchTo { 1 } else { 7 };
                if incoming.holder == outgoing.holder
                    && incoming.product_type == outgoing.product_type
                    && incoming.currency == outgoing.currency
                    && incoming.wallet_id == outgoing.wallet_id
                    && incoming.asset_key != outgoing.asset_key
                    && days_between(incoming.moment.date, outgoing.moment.date).abs() <= max_days
                {
                    destinations.insert(name.to_owned());
                }
            }
            if let Some(outgoing) = self.flows.get_mut(index) {
                attach(&mut related, outgoing, &destinations);
            }
        }
        let mut changed = true;
        while changed {
            changed = false;
            for index in 0..self.flows.len() {
                let Some(flow) = self.flows.get(index) else {
                    continue;
                };
                let inherited = related.get(&key_of(flow)).cloned().unwrap_or_default();
                if !inherited.is_empty()
                    && let Some(flow) = self.flows.get_mut(index)
                    && attach(&mut related, flow, &inherited)
                {
                    changed = true;
                }
            }
        }
    }

    /// `_apply_asset_continuations`: books merged across an ISIN change.
    fn apply_asset_continuations(&mut self) -> R<()> {
        type GroupKey = (String, ProductType, String, Option<Uuid>, String);
        let mut groups: IndexMap<GroupKey, IndexMap<String, Vec<FlowId>>> = IndexMap::new();
        for (id, flow) in self.flows.iter().enumerate() {
            let Some(name) = normalized_asset_name(flow.name.as_deref()) else {
                continue;
            };
            if flow.asset_key.is_empty() {
                continue;
            }
            groups
                .entry((
                    flow.holder.clone(),
                    flow.product_type,
                    flow.currency.clone(),
                    flow.wallet_id,
                    name,
                ))
                .or_default()
                .entry(flow.asset_key.clone())
                .or_default()
                .push(id);
        }
        for by_asset in groups.into_values() {
            if by_asset.len() < 2 {
                continue;
            }
            let mut ordered: Vec<(String, Vec<FlowId>, i128)> = Vec::new();
            for (asset_key, ids) in by_asset {
                let first = ids
                    .iter()
                    .filter_map(|id| self.flows.get(*id))
                    .map(|flow| flow.moment.instant)
                    .min()
                    .unwrap_or_default();
                ordered.push((asset_key, ids, first));
            }
            ordered.sort_by_key(|(_, _, first)| *first);
            let mut carried: Vec<FlowId> = Vec::new();
            for index in 0..ordered.len().saturating_sub(1) {
                let (Some((_, old_ids, _)), Some((new_key, new_ids, _))) =
                    (ordered.get(index), ordered.get(index + 1))
                else {
                    continue;
                };
                let mut old_flows = std::mem::take(&mut carried);
                old_flows.extend(old_ids.iter().copied());
                let last_old = old_flows
                    .iter()
                    .filter_map(|id| self.flows.get(*id))
                    .map(|flow| flow.moment.instant)
                    .max();
                let first_new = new_ids
                    .iter()
                    .filter_map(|id| self.flows.get(*id))
                    .map(|flow| flow.moment.instant)
                    .min();
                if last_old >= first_new {
                    continue;
                }
                let (Some(old_in), Some(old_out)) = self.position_quantity_totals(&old_flows)?
                else {
                    continue;
                };
                let (Some(new_in), new_out) = self.position_quantity_totals(new_ids)? else {
                    continue;
                };
                if old_in <= 0 || old_out != 0 || new_in != 0 || new_out.is_none_or(|out| out <= 0)
                {
                    continue;
                }
                let Some(new_out) = new_out else {
                    continue;
                };
                let ratio = v(new_out / old_in)?;
                let new_key = new_key.clone();
                for id in &old_flows {
                    if let Some(flow) = self.flows.get_mut(*id) {
                        flow.asset_key = new_key.clone();
                        if ratio != 1
                            && let Some(quantity) = flow.quantity
                        {
                            flow.quantity = Some(v(quantity * ratio)?);
                        }
                    }
                }
                carried = old_flows;
            }
        }
        Ok(())
    }

    /// `_position_quantity_totals`.
    fn position_quantity_totals(&self, ids: &[FlowId]) -> R<(Option<Dezimal>, Option<Dezimal>)> {
        let mut inflow = Dezimal::ZERO;
        let mut outflow = Dezimal::ZERO;
        for id in ids {
            let flow = self.flow(*id)?;
            if !is_position_changing(flow.transaction_type) {
                continue;
            }
            let Some(quantity) = flow.quantity else {
                return Ok((None, None));
            };
            if is_inflow(flow.transaction_type) {
                inflow = v(inflow + quantity)?;
            } else {
                outflow = v(outflow + quantity)?;
            }
        }
        Ok((Some(inflow), Some(outflow)))
    }

    /// `_value_unmatched_transfers`: prices custody transfers without a
    /// counterpart leg; returns the legs in and out that have no price.
    fn value_unmatched_transfers(
        &mut self,
        history: &PriceHistory,
    ) -> R<(HashSet<FlowId>, HashSet<FlowId>)> {
        let all: Vec<FlowId> = (0..self.flows.len()).collect();
        let pairs = self.replay_transfer_pairs(&all)?;
        let matched: HashSet<FlowId> = pairs.keys().chain(pairs.values()).copied().collect();
        let mut unvalued_in = HashSet::new();
        let mut unvalued_out = HashSet::new();
        for id in all {
            let flow = self.flow(id)?;
            if !flow
                .transaction_type
                .is_some_and(|tx| CUSTODY_TRANSFER_TYPES.contains(&tx))
                || !REPLAY_PRODUCT_TYPES.contains(&flow.product_type)
                || matched.contains(&id)
                || flow.amount != 0
            {
                continue;
            }
            let quantity = self.split_adjusted_quantity(flow)?;
            let mut price = None;
            if let Some(quantity) = quantity.filter(|quantity| *quantity > 0)
                && matches!(flow.product_type, ProductType::StockEtf | ProductType::Fund)
            {
                price = history
                    .get(&Instrument(flow.product_type, &flow.asset_key))
                    .filter(|prices| !prices.is_empty())
                    .and_then(|prices| price_at(prices, flow.moment.date))
                    .map(|price| (quantity, price));
            }
            let Some((quantity, price)) = price else {
                if flow.transaction_type == Some(TxType::TransferOut) {
                    unvalued_out.insert(id);
                } else {
                    unvalued_in.insert(id);
                }
                continue;
            };
            let amount = v(quantity * price)?;
            if let Some(flow) = self.flows.get_mut(id) {
                flow.amount = amount;
            }
        }
        Ok((unvalued_in, unvalued_out))
    }

    /// `_update_replay_position`: the book value removed, so paired transfers
    /// can carry it over.
    fn update_replay_position(
        &self,
        positions: &mut IndexMap<Identity, ReplayPosition>,
        id: FlowId,
        identity: &Identity,
        orphan_sells: Option<&mut HashSet<FlowId>>,
        inflow_book: Option<Dezimal>,
    ) -> R<Option<Dezimal>> {
        let flow = self.flow(id)?;
        if !is_position_changing(flow.transaction_type) {
            return Ok(None);
        }
        let quantity = self.split_adjusted_quantity(flow)?;
        let position = positions.entry(identity.clone()).or_default();
        if is_inflow(flow.transaction_type) {
            let book = match inflow_book {
                Some(book) => book,
                None => transaction_cash(flow, FixedIncomeAccrual::None)?,
            };
            position.book_value = v(position.book_value + book)?;
            position.quantity = match (position.quantity, quantity) {
                (Some(held), Some(quantity)) => Some(v(held + quantity)?),
                _ => None,
            };
            return Ok(None);
        }
        let removed = position.book_value;
        match (position.quantity, quantity) {
            (Some(held), Some(quantity)) if held > 0 => {
                let ratio = v(quantity / held)?.min(Dezimal::ONE);
                position.book_value = v(position.book_value - position.book_value * ratio)?;
                let left = v(held - quantity)?;
                position.quantity = Some(left);
                if left <= 0 {
                    position.quantity = Some(Dezimal::ZERO);
                    position.book_value = Dezimal::ZERO;
                }
            }
            _ => {
                if let Some(orphans) = orphan_sells
                    && is_outflow(flow.transaction_type)
                    && quantity.is_some()
                {
                    orphans.insert(id);
                }
                position.quantity = Some(Dezimal::ZERO);
                position.book_value = Dezimal::ZERO;
            }
        }
        Ok(Some(v(removed - position.book_value)?))
    }

    /// `_apply_split_cash_in_lieu`.
    fn apply_split_cash_in_lieu(
        &self,
        positions: &mut IndexMap<Identity, ReplayPosition>,
        id: FlowId,
        identity: &Identity,
    ) -> R<()> {
        let flow = self.flow(id)?;
        let Some(price) = flow.price.filter(|price| *price > 0 && flow.amount > 0) else {
            return Ok(());
        };
        let Some(position) = positions.get_mut(identity) else {
            return Ok(());
        };
        let Some(held) = position.quantity.filter(|held| *held > 0) else {
            return Ok(());
        };
        let Some(cash_quantity) = self
            .adjusted_quantity(flow, Some(v(flow.amount / price)?))?
            .filter(|quantity| *quantity > 0)
        else {
            return Ok(());
        };
        let removed = cash_quantity.min(held);
        let removed_ratio = v(removed / held)?;
        let left = v(held - removed)?;
        position.quantity = Some(left);
        position.book_value = v(position.book_value * (Dezimal::ONE - removed_ratio))?;
        if left <= 0 {
            position.quantity = Some(Dezimal::ZERO);
            position.book_value = Dezimal::ZERO;
        }
        Ok(())
    }

    /// `_carry_replay_transfer_book`.
    #[allow(clippy::too_many_arguments)]
    fn carry_replay_transfer_book(
        &self,
        positions: &mut IndexMap<Identity, ReplayPosition>,
        replay_by_key: &HashMap<Key, Identity>,
        transfer_pairs: &IndexMap<FlowId, FlowId>,
        incoming_by_outgoing: &HashMap<FlowId, FlowId>,
        carried_books: &mut HashMap<FlowId, Dezimal>,
        id: FlowId,
        identity: &Identity,
        orphan_sells: Option<&mut HashSet<FlowId>>,
    ) -> R<Option<Dezimal>> {
        let mut inflow_book = None;
        if let Some(outgoing_id) = transfer_pairs.get(&id) {
            inflow_book = carried_books.remove(outgoing_id);
            if inflow_book.is_none() {
                let outgoing = self.flow(*outgoing_id)?;
                let source = replay_by_key
                    .get(&Identity::of_flow(outgoing).key())
                    .and_then(|source| positions.get(source));
                if let Some(source) = source.filter(|source| source.book_value > 0) {
                    let quantity = self.split_adjusted_quantity(outgoing)?;
                    inflow_book = Some(match (source.quantity, quantity) {
                        (Some(held), Some(quantity)) if held > 0 => {
                            let ratio = v(quantity / held)?.min(Dezimal::ONE);
                            v(source.book_value * ratio)?
                        }
                        _ => source.book_value,
                    });
                }
            }
        }
        let removed =
            self.update_replay_position(positions, id, identity, orphan_sells, inflow_book)?;
        if let Some(removed) = removed.filter(|removed| *removed > 0) {
            carried_books.insert(id, removed);
            if let Some(incoming_id) = incoming_by_outgoing.get(&id) {
                let flow = self.flow(id)?;
                let incoming_day = self.flow(*incoming_id)?.moment.date;
                if incoming_day > flow.moment.date
                    && let Some(source) = positions.get_mut(identity)
                {
                    let proceeds = if flow.amount > 0 {
                        flow.amount
                    } else {
                        removed
                    };
                    source.in_flight.push((incoming_day, removed, proceeds));
                }
            }
        }
        Ok(removed)
    }

    /// `_replay_valuation`.
    fn replay_valuation(
        &self,
        identity: &Identity,
        position: &ReplayPosition,
        day: Date,
        history: &PriceHistory,
    ) -> R<AssetValuation> {
        let mut market_value = position.book_value;
        if !history.is_empty()
            && matches!(
                identity.product_type,
                ProductType::StockEtf | ProductType::Fund
            )
            && let Some(quantity) = position.quantity.filter(|quantity| *quantity > 0)
            && let Some(prices) = history
                .get(&Instrument(identity.product_type, &identity.asset_key))
                .filter(|prices| !prices.is_empty())
            && let Some(price) = price_at(prices, day)
        {
            market_value = v(quantity * price)?;
        }
        let mut cost_basis = position.book_value;
        let (in_flight_book, in_flight_value) = position.in_flight_at(day)?;
        market_value = v(market_value + in_flight_value)?;
        cost_basis = v(cost_basis + in_flight_book)?;
        let mut valuation = AssetValuation::new(
            identity.product_type,
            identity.asset_key.to_string(),
            identity.currency.to_string(),
            market_value,
        );
        valuation.quantity = position.quantity;
        valuation.cost_basis = Some(cost_basis);
        valuation.portfolio_name =
            (!identity.portfolio.is_empty()).then(|| identity.portfolio.to_string());
        valuation.equity_type = EquityType::from_value(&identity.equity);
        valuation.wallet_id = if identity.wallet.is_empty() {
            None
        } else {
            Some(
                Uuid::parse_str(&identity.wallet)
                    .map_err(|_| Halt::Python("a wallet id that is not a UUID"))?,
            )
        };
        Ok(valuation)
    }

    /// `_has_replay_price`.
    fn has_replay_price(
        identity: &Identity,
        position: &ReplayPosition,
        day: Date,
        history: &PriceHistory,
    ) -> bool {
        if !matches!(
            identity.product_type,
            ProductType::StockEtf | ProductType::Fund
        ) || history.is_empty()
            || position.quantity.is_none_or(|quantity| quantity <= 0)
        {
            return false;
        }
        history
            .get(&Instrument(identity.product_type, &identity.asset_key))
            .is_some_and(|prices| !prices.is_empty() && price_at(prices, day).is_some())
    }

    /// `_overlay_replay_on_snapshot`.
    fn overlay_replay_on_snapshot(
        &self,
        snapshot: &AssetValuation,
        position: &ReplayPosition,
        day: Date,
        history: &PriceHistory,
        snapshot_day: Date,
    ) -> R<Option<AssetValuation>> {
        let replay_quantity = position.quantity;
        if replay_quantity.is_none_or(|quantity| quantity == 0) && position.book_value <= 0 {
            return Ok(None);
        }
        let mut quantity = snapshot.quantity;
        let mut price_quantity = None;
        match (quantity, replay_quantity) {
            (Some(held), Some(replayed)) => {
                let combined = v(held
                    * self.split_factor(
                        snapshot.product_type,
                        &snapshot.asset_key,
                        snapshot_day,
                    )?
                    + replayed)?;
                price_quantity = Some(combined);
                let adjusted = v(combined
                    / self.split_factor(snapshot.product_type, &snapshot.asset_key, day)?)?;
                quantity = Some(adjusted);
                if adjusted < 0 {
                    quantity = Some(Dezimal::ZERO);
                    price_quantity = Some(Dezimal::ZERO);
                }
            }
            (None, _) => {
                price_quantity = replay_quantity;
                if let Some(replayed) = replay_quantity {
                    quantity = Some(v(replayed
                        / self.split_factor(
                            snapshot.product_type,
                            &snapshot.asset_key,
                            day,
                        )?)?);
                }
            }
            (Some(_), None) => {}
        }
        let mut cost_basis = snapshot.cost_basis;
        if position.book_value != 0 {
            cost_basis = Some(match cost_basis {
                None => position.book_value,
                Some(cost) => v(cost + position.book_value)?,
            });
        }
        let mut market_value = v(snapshot.market_value + position.book_value)?;
        if let Some(held) = quantity.filter(|quantity| *quantity > 0)
            && !history.is_empty()
            && matches!(
                snapshot.product_type,
                ProductType::StockEtf | ProductType::Fund
            )
            && let Some(prices) = history
                .get(&Instrument(snapshot.product_type, &snapshot.asset_key))
                .filter(|prices| !prices.is_empty())
            && let Some(price) = price_at(prices, day)
        {
            // `price_quantity or quantity`: a `Dezimal` has no `__bool__`, so a
            // zero is taken as well.
            let priced = price_quantity.unwrap_or(held);
            market_value = v(priced * price)?;
        }
        let mut overlaid = snapshot.clone();
        overlaid.quantity = quantity;
        overlaid.cost_basis = cost_basis;
        overlaid.market_value = market_value;
        Ok(Some(overlaid))
    }

    /// `_commodity_value`.
    fn commodity_value(
        &self,
        valuation: &AssetValuation,
        day: Date,
        historic: &HistoricRates,
    ) -> R<Option<Dezimal>> {
        if is_historically_revaluable(valuation)
            && let (Some(commodity), Some(weight), Some(unit)) = (
                valuation.commodity_type,
                valuation.weight,
                valuation.weight_unit,
            )
            && let Some(Some(metal)) = historic.get(&commodity)
            && day < COMMODITY_HISTORIC_CUTOFF
        {
            let ounces = to_troy_ounces(weight, unit)?;
            let native = valuation.currency.as_str();
            if !native.is_empty()
                && native != self.target
                && let Some(price) = metal.price_at(day, native)
                && let Some(converted) = self.convert(v(ounces * price)?, native)?
            {
                return Ok(Some(converted));
            }
            if let Some(price) = metal.price_at(day, &self.target) {
                return Ok(Some(v(ounces * price)?));
            }
        }
        self.convert(valuation.market_value, &valuation.currency)
    }

    /// `_valuation_value`.
    fn valuation_value(
        &self,
        identity: &Identity,
        valuation: &AssetValuation,
        day: Date,
        known_interest: &IndexMap<Identity, IndexMap<Date, Dezimal>>,
        recognized_interest: &HashMap<Identity, HashSet<Date>>,
        historic: &HistoricRates,
    ) -> R<Option<Dezimal>> {
        let Some(value) = self.commodity_value(valuation, day, historic)? else {
            return Ok(None);
        };
        if self.accrual == FixedIncomeAccrual::None
            || !is_fixed_income(valuation.product_type)
            || valuation.interest_rate.is_none()
            || valuation.start_date.is_none()
        {
            return Ok(Some(value));
        }
        let interest = accrued_interest(
            valuation,
            day,
            known_interest.get(identity),
            recognized_interest.get(identity),
        )?;
        Ok(match self.convert(interest, &valuation.currency)? {
            Some(interest) => Some(v(value + interest)?),
            None => None,
        })
    }

    /// `_known_fixed_income_interest_payments`.
    fn known_fixed_income_interest_payments(
        &self,
        flow_ids: &[FlowId],
    ) -> R<IndexMap<Identity, IndexMap<Date, Dezimal>>> {
        let mut interests: IndexMap<Identity, IndexMap<Date, Dezimal>> = IndexMap::new();
        if self.accrual == FixedIncomeAccrual::None {
            return Ok(interests);
        }
        for id in flow_ids {
            let flow = self.flow(*id)?;
            if !is_fixed_income(flow.product_type)
                || flow.transaction_type != Some(TxType::Interest)
            {
                continue;
            }
            let mut amount = v(flow.amount - flow.fees)?;
            if self.accrual == FixedIncomeAccrual::Net {
                amount = match flow.net_amount {
                    Some(net) => net,
                    None => v(amount - flow.retentions)?,
                };
            }
            add_to(
                interests.entry(Identity::of_flow(flow)).or_default(),
                flow.moment.date,
                amount,
            )?;
        }
        Ok(interests)
    }

    /// `_orphan_income_flow_ids`: income booked before its position was seen.
    fn orphan_income_flow_ids(
        &self,
        flow_ids: &[FlowId],
        snapshots: &[&AssetSnapshot],
    ) -> R<HashSet<FlowId>> {
        let mut established: HashMap<Key, Date> = HashMap::new();
        let mut record = |key: Key, day: Date| {
            let slot = established.entry(key).or_insert(day);
            if day < *slot {
                *slot = day;
            }
        };
        for snapshot in snapshots {
            for valuation in &snapshot.valuations {
                record(
                    Identity::of_valuation(&snapshot.holder, valuation).key(),
                    snapshot.moment.date,
                );
            }
        }
        for id in flow_ids {
            let flow = self.flow(*id)?;
            if is_inflow(flow.transaction_type) {
                record(Identity::of_flow(flow).key(), flow.moment.date);
            }
        }
        let mut orphans = HashSet::new();
        for id in flow_ids {
            let flow = self.flow(*id)?;
            if flow.transaction_type != Some(TxType::Dividend) || is_fixed_income(flow.product_type)
            {
                continue;
            }
            let first = established.get(&Identity::of_flow(flow).key());
            if first.is_none_or(|first| flow.moment.date < *first) {
                orphans.insert(*id);
            }
        }
        Ok(orphans)
    }

    /// `_detect_fund_transfers`: funds that vanished and reappeared under another
    /// key in a holder's snapshots, with the cost basis carried over.
    fn detect_fund_transfers(
        &self,
        snapshots: &[&AssetSnapshot],
        flow_ids: &[FlowId],
    ) -> R<(IndexMap<Key, Dezimal>, HashSet<Key>)> {
        let mut fund_flow_keys: HashSet<(String, String)> = HashSet::new();
        for id in flow_ids {
            let flow = self.flow(*id)?;
            if flow.product_type == ProductType::Fund {
                fund_flow_keys.insert((flow.holder.clone(), flow.asset_key.clone()));
            }
        }
        let mut by_holder: IndexMap<&str, Vec<&AssetSnapshot>> = IndexMap::new();
        for snapshot in snapshots {
            by_holder
                .entry(snapshot.holder.as_str())
                .or_default()
                .push(snapshot);
        }
        let mut carried: IndexMap<Key, Dezimal> = IndexMap::new();
        let mut sources: HashSet<Key> = HashSet::new();
        for (_, mut holder_snapshots) in by_holder {
            holder_snapshots.sort_by_key(|snapshot| snapshot.moment);
            let mut previous: Option<IndexMap<&str, &AssetValuation>> = None;
            for snapshot in holder_snapshots {
                let mut funds: IndexMap<&str, &AssetValuation> = IndexMap::new();
                for valuation in &snapshot.valuations {
                    if valuation.product_type == ProductType::Fund {
                        funds.insert(valuation.asset_key.as_str(), valuation);
                    }
                }
                if let Some(before) = previous.as_ref().filter(|before| !before.is_empty()) {
                    for (asset_key, valuation) in &funds {
                        if before.contains_key(asset_key)
                            || fund_flow_keys
                                .contains(&(snapshot.holder.clone(), (*asset_key).to_owned()))
                        {
                            continue;
                        }
                        let target_key = Identity::of_valuation(&snapshot.holder, valuation).key();
                        if carried.contains_key(&target_key) {
                            continue;
                        }
                        if let Some((source_key, source_cost)) =
                            match_vanished_fund(before, &funds, valuation, &snapshot.holder)?
                        {
                            let effective =
                                carried.get(&source_key).copied().unwrap_or(source_cost);
                            carried.insert(target_key, effective);
                            sources.insert(source_key);
                        }
                    }
                }
                previous = Some(funds);
            }
        }
        Ok((carried, sources))
    }

    /// `_record_flow`.
    #[allow(clippy::too_many_arguments)]
    fn record_flow(
        &self,
        id: FlowId,
        identity: &Identity,
        period_flows: &mut Values,
        contributions: &mut Values,
        unreconciled: &mut IndexMap<Identity, Vec<FlowId>>,
        provenance: &mut HashSet<GainsFlowProvenance>,
        orphan_sells: Option<&HashSet<FlowId>>,
        excluded: Option<&HashSet<FlowId>>,
    ) -> R<()> {
        let flow = self.flow(id)?;
        let is_orphan_sell = orphan_sells.is_some_and(|ids| ids.contains(&id))
            || excluded.is_some_and(|ids| ids.contains(&id));
        let cash = transaction_cash(flow, self.accrual)?;
        if cash != 0 && !is_orphan_sell {
            match self.convert(cash, &flow.currency)? {
                Some(converted) => {
                    add_to(period_flows, identity.clone(), converted)?;
                    add_to(contributions, identity.clone(), converted)?;
                    provenance.insert(GainsFlowProvenance::Activity);
                }
                None => {
                    provenance.insert(GainsFlowProvenance::Unknown);
                }
            }
        }
        let fee = fee_cost(flow)?;
        if fee != 0
            && !is_orphan_sell
            && let Some(converted) = self.convert(fee, &flow.currency)?
        {
            add_to(contributions, identity.clone(), converted)?;
        }
        unreconciled.entry(identity.clone()).or_default().push(id);
        Ok(())
    }

    /// `_defer_market_flow`.
    fn defer_market_flow(
        &self,
        pending: &mut IndexMap<Identity, Vec<FlowId>>,
        anchors: &mut IndexMap<Identity, Option<Dezimal>>,
        identity: &Identity,
        id: FlowId,
        previous_assets: &Valuations,
        snapshot_day: Date,
    ) -> R<()> {
        if !pending.contains_key(identity) {
            let quantity = match previous_assets.get(identity) {
                Some(previous) => previous.quantity,
                None => Some(Dezimal::ZERO),
            };
            let anchor = match quantity {
                Some(quantity) => Some(v(quantity
                    * self.split_factor(
                        identity.product_type,
                        &identity.asset_key,
                        snapshot_day,
                    )?)?),
                None => None,
            };
            anchors.insert(identity.clone(), anchor);
        }
        pending.entry(identity.clone()).or_default().push(id);
        Ok(())
    }

    /// The signed, split-adjusted quantity of each flow.
    fn signed_quantities(&self, ids: &[FlowId]) -> R<Vec<Option<Dezimal>>> {
        ids.iter()
            .map(|id| {
                let flow = self.flow(*id)?;
                self.adjusted_quantity(flow, signed_flow_quantity(flow))
            })
            .collect()
    }

    /// `_releasable_market_flows`.
    fn releasable_market_flows(
        &self,
        ids: &[FlowId],
        anchor: Option<Dezimal>,
        current: Option<&AssetValuation>,
        day: Date,
        allow_stale: bool,
    ) -> R<Vec<FlowId>> {
        let (Some(anchor), Some(current)) = (anchor, current) else {
            return Ok(ids.to_vec());
        };
        let Some(current_quantity) = current.quantity else {
            return Ok(ids.to_vec());
        };
        let remaining = v(current_quantity
            * self.split_factor(current.product_type, &current.asset_key, day)?
            - anchor)?;
        let signed = self.signed_quantities(ids)?;
        if signed.iter().all(Option::is_some) {
            let total = sum(signed.iter().flatten())?;
            if v(total - remaining)?.abs()
                <= v(quantity_tolerance() * (total.abs() + Dezimal::ONE))?
            {
                return Ok(ids.to_vec());
            }
        }
        let (mut selected, unexplained) =
            self.match_market_flows(ids, &signed, remaining, day, allow_stale, None)?;
        let round_trip = if allow_stale {
            self.settled_round_trip_indices(ids, &signed, day)?
        } else {
            HashSet::new()
        };
        if !round_trip.is_empty()
            && !round_trip.is_subset(&selected)
            && unexplained.abs() > v(quantity_tolerance() * (remaining.abs() + Dezimal::ONE))?
        {
            selected = self
                .match_market_flows(ids, &signed, remaining, day, allow_stale, Some(&round_trip))?
                .0;
        }
        Ok(ids
            .iter()
            .enumerate()
            .filter(|(index, _)| selected.contains(index))
            .map(|(_, id)| *id)
            .collect())
    }

    /// `_match_market_flows`.
    fn match_market_flows(
        &self,
        ids: &[FlowId],
        signed: &[Option<Dezimal>],
        mut remaining: Dezimal,
        day: Date,
        allow_stale: bool,
        preselected: Option<&HashSet<usize>>,
    ) -> R<(HashSet<usize>, Dezimal)> {
        let stale_before = shift(day, -INFLOW_SETTLE_DAYS)?;
        let mut selected: HashSet<usize> = preselected.cloned().unwrap_or_default();
        let quantity_at = |index: usize| signed.get(index).copied().flatten();
        // Python iterates the preselected set; the sum is the same in any order
        // unless it rounds.
        let mut preselected_order: Vec<usize> = selected.iter().copied().collect();
        preselected_order.sort_unstable();
        for index in preselected_order {
            remaining = v(remaining - quantity_at(index).unwrap_or(Dezimal::ZERO))?;
        }
        for (index, id) in ids.iter().enumerate() {
            if selected.contains(&index) {
                continue;
            }
            let flow = self.flow(*id)?;
            if quantity_at(index).is_none()
                || (allow_stale
                    && flow.moment.date <= stale_before
                    && !is_buy_or_sell(flow.transaction_type))
            {
                selected.insert(index);
                remaining = v(remaining - quantity_at(index).unwrap_or(Dezimal::ZERO))?;
            }
        }
        let mut order: Vec<usize> = (0..ids.len())
            .filter(|index| !selected.contains(index))
            .collect();
        // `sorted(..., key=abs, reverse=True)` keeps equal keys in order.
        order.sort_by(|a, b| {
            let a = quantity_at(*a).map(Dezimal::abs);
            let b = quantity_at(*b).map(Dezimal::abs);
            b.cmp(&a)
        });
        for index in order {
            let Some(quantity) = quantity_at(index) else {
                continue;
            };
            let flow = self.flow(ids.get(index).copied().unwrap_or_default())?;
            let tolerance = v(quantity_tolerance() * quantity.abs())?;
            if is_buy_or_sell(flow.transaction_type) {
                let own_cash = transaction_cash(flow, FixedIncomeAccrual::None)?;
                let mut twin = false;
                for (other_index, other_id) in ids.iter().enumerate() {
                    if other_index == index || selected.contains(&other_index) {
                        continue;
                    }
                    let other = self.flow(*other_id)?;
                    if other.transaction_type != flow.transaction_type {
                        continue;
                    }
                    let Some(other_quantity) = quantity_at(other_index) else {
                        continue;
                    };
                    if v(other_quantity - quantity)?.abs() <= tolerance
                        && transaction_cash(other, FixedIncomeAccrual::None)? != own_cash
                        && v(remaining.abs() + tolerance)?
                            < v(quantity.abs() + other_quantity.abs())?
                    {
                        twin = true;
                        break;
                    }
                }
                if twin {
                    continue;
                }
            }
            if quantity >= 0 {
                if quantity > v(remaining + tolerance)? {
                    continue;
                }
            } else if quantity < v(remaining - tolerance)? {
                continue;
            }
            remaining = v(remaining - quantity)?;
            selected.insert(index);
        }
        Ok((selected, remaining))
    }

    /// `_settled_round_trip_indices`.
    fn settled_round_trip_indices(
        &self,
        ids: &[FlowId],
        signed: &[Option<Dezimal>],
        day: Date,
    ) -> R<HashSet<usize>> {
        let settled_before = shift(day, -INFLOW_SETTLE_DAYS)?;
        let mut legs: Vec<(usize, Dezimal)> = Vec::new();
        for (index, id) in ids.iter().enumerate() {
            let flow = self.flow(*id)?;
            if let Some(quantity) = signed.get(index).copied().flatten()
                && is_buy_or_sell(flow.transaction_type)
                && quantity != 0
                && flow.moment.date <= settled_before
            {
                legs.push((index, quantity));
            }
        }
        let bought = sum(legs.iter().map(|(_, q)| q).filter(|q| **q > 0))?;
        let sold = neg(sum(legs.iter().map(|(_, q)| q).filter(|q| **q < 0))?)?;
        if bought <= 0
            || sold <= 0
            || v(bought - sold)?.abs() > v(quantity_tolerance() * bought.min(sold))?
        {
            return Ok(HashSet::new());
        }
        Ok(legs.into_iter().map(|(index, _)| index).collect())
    }

    /// `_settled_round_trip`.
    fn settled_round_trip(&self, ids: &[FlowId], day: Date) -> R<Vec<FlowId>> {
        let signed = self.signed_quantities(ids)?;
        let legs = self.settled_round_trip_indices(ids, &signed, day)?;
        Ok(ids
            .iter()
            .enumerate()
            .filter(|(index, _)| legs.contains(index))
            .map(|(_, id)| *id)
            .collect())
    }

    /// `_position_moves_while_legs_settle`.
    fn position_moves_while_legs_settle(
        upcoming: &IndexMap<Date, Vec<&AssetSnapshot>>,
        identity: &Identity,
        current: Option<&AssetValuation>,
        day: Date,
        newest_leg_day: Date,
    ) -> R<bool> {
        let settles_by = shift(newest_leg_day, LATE_SETTLE_DAYS)?;
        let mut next = shift(day, 1)?;
        while next <= settles_by {
            let latest = upcoming
                .get(&next)
                .into_iter()
                .flatten()
                .filter(|snapshot| *snapshot.holder == *identity.holder)
                .fold(None::<&&AssetSnapshot>, |latest, snapshot| match latest {
                    Some(found) if found.moment >= snapshot.moment => Some(found),
                    _ => Some(snapshot),
                });
            if let Some(latest) = latest {
                let valuation = latest.valuations.iter().find(|valuation| {
                    Identity::of_valuation(&latest.holder, valuation) == *identity
                });
                if market_position_change_is_observed(current, valuation) {
                    return Ok(true);
                }
            }
            next = shift(next, 1)?;
        }
        Ok(false)
    }

    /// `_proportional_flow`: a share of a flow, added to the arena.
    fn proportional_flow(&mut self, id: FlowId, fraction: Dezimal) -> R<FlowId> {
        let flow = self.flow(id)?.clone();
        let scaled = GainsFlow {
            amount: v(flow.amount * fraction)?,
            quantity: match flow.quantity {
                Some(quantity) => Some(v(quantity * fraction)?),
                None => None,
            },
            net_amount: match flow.net_amount {
                Some(net) => Some(v(net * fraction)?),
                None => None,
            },
            fees: v(flow.fees * fraction)?,
            retentions: v(flow.retentions * fraction)?,
            ..flow
        };
        self.flows.push(scaled);
        Ok(self.flows.len() - 1)
    }

    /// `_pending_residual_match`.
    #[allow(clippy::too_many_arguments)]
    fn pending_residual_match(
        &self,
        pending: &[FlowId],
        inferred: Dezimal,
        unit: Option<Dezimal>,
        day: Date,
        previous: &AssetValuation,
        current: &AssetValuation,
        previous_day: Option<Date>,
    ) -> R<Option<(FlowId, Dezimal)>> {
        let Some(unit) = unit.filter(|unit| *unit > 0) else {
            return Ok(None);
        };
        let residual = v(inferred / unit)?;
        let mut exact = Vec::new();
        let mut partial = Vec::new();
        let two_cents = Dezimal::from_scaled(2, 2);
        for id in pending {
            let flow = self.flow(*id)?;
            if !is_buy_or_sell(flow.transaction_type) {
                continue;
            }
            let Some(quantity) = self
                .adjusted_quantity(flow, signed_flow_quantity(flow))?
                .filter(|quantity| *quantity != 0)
            else {
                continue;
            };
            let quantity =
                v(quantity / self.split_factor(flow.product_type, &flow.asset_key, day)?)?;
            if v(quantity * residual)? <= 0 {
                continue;
            }
            let fraction = v(residual / quantity)?.abs();
            if v(fraction - Dezimal::ONE)?.abs() <= quantity_tolerance() {
                exact.push((*id, Dezimal::ONE));
            } else if fraction < 1 {
                let (Some(previous_cost), Some(current_cost)) =
                    (previous.cost_basis, current.cost_basis)
                else {
                    continue;
                };
                let (cost_change, expected_cost) =
                    if flow.transaction_type == Some(TxType::Buy) {
                        let cash = transaction_cash(flow, FixedIncomeAccrual::None)?;
                        (v(current_cost - previous_cost)?, Some(v(cash * fraction)?))
                    } else {
                        let mut previous_quantity = previous.quantity;
                        if let (Some(held), Some(previous_day)) = (previous_quantity, previous_day)
                        {
                            let held = v(held
                                * self.split_factor(
                                    flow.product_type,
                                    &flow.asset_key,
                                    previous_day,
                                )?)?;
                            previous_quantity = Some(v(held
                                / self.split_factor(flow.product_type, &flow.asset_key, day)?)?);
                        }
                        let expected = match previous_quantity.filter(|held| *held > 0) {
                            Some(held) => Some(v(previous_cost * residual.abs() / held)?),
                            None => None,
                        };
                        (v(previous_cost - current_cost)?, expected)
                    };
                if let Some(expected) = expected_cost
                    && v(cost_change - expected)?.abs() <= two_cents
                {
                    partial.push((*id, fraction));
                }
            }
        }
        if exact.len() == 1 {
            return Ok(exact.pop());
        }
        if exact.is_empty() && partial.len() == 1 {
            return Ok(partial.pop());
        }
        Ok(None)
    }

    /// `_opening_flow`.
    fn opening_flow(
        &self,
        valuation: &AssetValuation,
        value: Dezimal,
        flows: &[FlowId],
    ) -> R<(Option<Dezimal>, Option<GainsFlowProvenance>)> {
        let mut quantity = Dezimal::ZERO;
        let mut has_unquantified = false;
        let mut has_trade = false;
        for id in flows {
            let flow = self.flow(*id)?;
            if !is_position_changing(flow.transaction_type) {
                continue;
            }
            has_trade = true;
            let Some(traded) = flow.quantity else {
                has_unquantified = true;
                continue;
            };
            quantity = if is_inflow(flow.transaction_type) {
                v(quantity + traded)?
            } else {
                v(quantity - traded)?
            };
        }
        if let Some(held) = valuation.quantity
            && has_trade
        {
            if has_unquantified {
                return Ok((None, None));
            }
            let residual = v(held - quantity)?;
            if residual == 0 {
                return Ok((None, None));
            }
            let Some(unit) = unit_value(held, value, Dezimal::ZERO, Dezimal::ZERO)? else {
                return Ok((None, None));
            };
            return Ok((
                Some(v(residual * unit)?),
                Some(GainsFlowProvenance::QuantityResidual),
            ));
        }
        if has_trade {
            return Ok((None, None));
        }
        if let Some(cost) = valuation.cost_basis {
            return Ok(match self.convert(cost, &valuation.currency)? {
                None => (None, Some(GainsFlowProvenance::Unknown)),
                Some(converted) => (Some(converted), Some(GainsFlowProvenance::OpeningBasis)),
            });
        }
        Ok((
            Some(value),
            Some(GainsFlowProvenance::NetContributionFallback),
        ))
    }

    /// `_inferred_flow`: the flow a change between two snapshots implies.
    #[allow(clippy::too_many_arguments)]
    fn inferred_flow(
        &self,
        identity: &Identity,
        previous: Option<&AssetValuation>,
        current: Option<&AssetValuation>,
        current_value: Dezimal,
        previous_value: Dezimal,
        flows: &[FlowId],
        has_settlement: bool,
        previous_day: Option<Date>,
        current_day: Date,
    ) -> R<(Option<Dezimal>, Option<GainsFlowProvenance>)> {
        if previous.is_none() && current.is_none() {
            return Ok((None, None));
        }
        let mut has_transaction_cash = false;
        for id in flows {
            if transaction_cash(self.flow(*id)?, FixedIncomeAccrual::None)? != 0 {
                has_transaction_cash = true;
                break;
            }
        }
        let Some(current) = current else {
            if has_transaction_cash || has_settlement {
                return Ok((None, None));
            }
            return Ok((
                Some(neg(previous_value)?),
                Some(GainsFlowProvenance::Unknown),
            ));
        };
        let Some(previous) = previous else {
            return self.opening_flow(current, current_value, flows);
        };

        if let (Some(previous_quantity), Some(current_quantity)) =
            (previous.quantity, current.quantity)
        {
            let mut expected = previous_quantity;
            let mut has_unquantified = false;
            let mut split_ratios: IndexMap<Date, Dezimal> = self
                .splits
                .get(&Instrument(identity.product_type, &identity.asset_key))
                .map(|splits| {
                    splits
                        .iter()
                        .filter(|(day, _)| {
                            previous_day.is_some_and(|previous| previous < **day)
                                && **day <= current_day
                        })
                        .map(|(day, ratio)| (*day, *ratio))
                        .collect()
                })
                .unwrap_or_default();
            let mut split_flows: IndexMap<Date, Vec<FlowId>> = IndexMap::new();
            let mut quantity_flows: IndexMap<Date, Vec<FlowId>> = IndexMap::new();
            for id in flows {
                let flow = self.flow(*id)?;
                let day = flow.moment.date;
                if previous_day.is_some_and(|previous| day < previous)
                    && flow.transaction_type == Some(TxType::Split)
                {
                    continue;
                }
                if day > current_day {
                    continue;
                }
                if flow.transaction_type == Some(TxType::Split) {
                    match flow.split_ratio {
                        None => {
                            if !split_ratios.contains_key(&day) {
                                has_unquantified = true;
                            }
                        }
                        Some(ratio) => {
                            split_ratios.entry(day).or_insert(ratio);
                        }
                    }
                    split_flows.entry(day).or_default().push(*id);
                } else if is_position_changing(flow.transaction_type) {
                    quantity_flows.entry(day).or_default().push(*id);
                }
            }
            let mut event_days: Vec<Date> = split_ratios
                .keys()
                .chain(split_flows.keys())
                .chain(quantity_flows.keys())
                .copied()
                .collect();
            event_days.sort();
            event_days.dedup();
            for event_day in event_days {
                if let Some(ratio) = split_ratios.get(&event_day) {
                    expected = v(expected * *ratio)?;
                }
                for id in split_flows.get(&event_day).into_iter().flatten() {
                    let flow = self.flow(*id)?;
                    if flow.amount <= 0 {
                        continue;
                    }
                    match flow.price.filter(|price| *price > 0) {
                        None => has_unquantified = true,
                        Some(price) => expected = v(expected - flow.amount / price)?,
                    }
                }
                for id in quantity_flows.get(&event_day).into_iter().flatten() {
                    let flow = self.flow(*id)?;
                    let Some(mut quantity) = flow.quantity else {
                        has_unquantified = true;
                        continue;
                    };
                    if let Some(previous_day) =
                        previous_day.filter(|previous| event_day < *previous)
                    {
                        quantity = v(quantity
                            * self.split_factor(
                                identity.product_type,
                                &identity.asset_key,
                                event_day,
                            )?)?;
                        quantity = v(quantity
                            / self.split_factor(
                                identity.product_type,
                                &identity.asset_key,
                                previous_day,
                            )?)?;
                    }
                    expected = if is_inflow(flow.transaction_type) {
                        v(expected + quantity)?
                    } else {
                        v(expected - quantity)?
                    };
                }
            }
            if has_unquantified {
                return Ok((None, None));
            }
            let residual = v(current_quantity - expected)?;
            if residual == 0 {
                return Ok((None, None));
            }
            let Some(unit) = unit_value(
                current_quantity,
                current_value,
                previous_quantity,
                previous_value,
            )?
            else {
                return Ok((None, None));
            };
            let inferred = v(residual * unit)?;
            // a restated share count must not withdraw more than the position held
            if inferred >= 0 || neg(inferred)? <= previous_value {
                return Ok((Some(inferred), Some(GainsFlowProvenance::QuantityResidual)));
            }
        }

        if has_transaction_cash {
            return Ok((None, None));
        }
        if let (Some(previous_cost), Some(current_cost)) = (previous.cost_basis, current.cost_basis)
        {
            let previous_cost = self.convert(previous_cost, &previous.currency)?;
            let current_cost = self.convert(current_cost, &current.currency)?;
            if let (Some(previous_cost), Some(current_cost)) = (previous_cost, current_cost) {
                return Ok((
                    Some(v(current_cost - previous_cost)?),
                    Some(GainsFlowProvenance::NetContributionFallback),
                ));
            }
        }
        Ok((None, None))
    }

    /// `_is_full_transfer_exit`.
    fn is_full_transfer_exit(
        flow: &GainsFlow,
        previous: Option<&AssetValuation>,
        transferred: &mut IndexMap<Identity, (Dezimal, Dezimal)>,
        identity: &Identity,
    ) -> R<bool> {
        let (Some(quantity), Some(previous_quantity)) = (
            flow.quantity,
            previous.and_then(|previous| previous.quantity),
        ) else {
            return Ok(false);
        };
        if !flow
            .transaction_type
            .is_some_and(|tx| TRANSFER_OUT_TYPES.contains(&tx))
        {
            return Ok(false);
        }
        let (mut baseline, mut accumulated) = transferred
            .get(identity)
            .copied()
            .unwrap_or((previous_quantity, Dezimal::ZERO));
        if baseline != previous_quantity {
            baseline = previous_quantity;
            accumulated = Dezimal::ZERO;
        }
        accumulated = v(accumulated + quantity)?;
        transferred.insert(identity.clone(), (baseline, accumulated));
        Ok(accumulated >= previous_quantity)
    }

    /// `_record_ready_fixed_income_flows`.
    #[allow(clippy::too_many_arguments)]
    fn record_ready_fixed_income_flows(
        &self,
        pending: &mut IndexMap<Identity, Vec<FlowId>>,
        current_assets: &Valuations,
        period_flows: &mut Values,
        contributions: &mut Values,
        unreconciled: &mut IndexMap<Identity, Vec<FlowId>>,
        previous_assets: &Valuations,
        observed: &HashSet<Identity>,
        provenance: &mut HashSet<GainsFlowProvenance>,
    ) -> R<Vec<FlowId>> {
        let mut recorded = Vec::new();
        let identities: Vec<Identity> = pending.keys().cloned().collect();
        let one_cent = Dezimal::CENT;
        for identity in identities {
            let Some(flows) = pending.get(&identity).cloned() else {
                continue;
            };
            let asset = current_assets.get(&identity);
            let mut has_repayment = false;
            for id in &flows {
                if self.flow(*id)?.transaction_type == Some(TxType::Repayment) {
                    has_repayment = true;
                }
            }
            let ready: Vec<FlowId> = match (asset, has_repayment) {
                (Some(_), false) => flows.clone(),
                (None, true) => {
                    if observed.contains(&identity) {
                        let mut ready = Vec::new();
                        for id in &flows {
                            if self.flow(*id)?.transaction_type != Some(TxType::Investment) {
                                ready.push(*id);
                            }
                        }
                        ready
                    } else {
                        flows.clone()
                    }
                }
                (Some(asset), true) => {
                    let mut repayment_total = Dezimal::ZERO;
                    for id in &flows {
                        let flow = self.flow(*id)?;
                        if flow.transaction_type == Some(TxType::Repayment) {
                            repayment_total = v(repayment_total + flow.amount)?;
                        }
                    }
                    let reduction = match previous_assets.get(&identity) {
                        Some(previous) => v(previous.market_value - asset.market_value)?,
                        None => Dezimal::ZERO,
                    };
                    if v(reduction + one_cent)? >= repayment_total {
                        flows.clone()
                    } else {
                        continue;
                    }
                }
                (None, false) => continue,
            };
            for id in &ready {
                self.record_flow(
                    *id,
                    &identity,
                    period_flows,
                    contributions,
                    unreconciled,
                    provenance,
                    None,
                    None,
                )?;
                recorded.push(*id);
            }
            let remaining: Vec<FlowId> = flows
                .iter()
                .copied()
                .filter(|id| !ready.contains(id))
                .collect();
            if remaining.is_empty() {
                pending.shift_remove(&identity);
            } else {
                pending.insert(identity, remaining);
            }
        }
        Ok(recorded)
    }

    /// `_record_observed_market_flows`.
    #[allow(clippy::too_many_arguments)]
    fn record_observed_market_flows(
        &self,
        pending: &mut IndexMap<Identity, Vec<FlowId>>,
        anchors: &mut IndexMap<Identity, Option<Dezimal>>,
        day: Date,
        identities: &IndexSet<Identity>,
        previous_assets: &Valuations,
        current_assets: &Valuations,
        period_flows: &mut Values,
        contributions: &mut Values,
        unreconciled: &mut IndexMap<Identity, Vec<FlowId>>,
        provenance: &mut HashSet<GainsFlowProvenance>,
        replay_keys: &HashSet<Key>,
        excluded: &HashSet<FlowId>,
        upcoming: &IndexMap<Date, Vec<&AssetSnapshot>>,
    ) -> R<()> {
        for identity in identities {
            if replay_keys.contains(&identity.key()) {
                continue;
            }
            let Some(flows) = pending
                .get(identity)
                .filter(|flows| !flows.is_empty())
                .cloned()
            else {
                continue;
            };
            let previous = previous_assets.get(identity).map(Rc::as_ref);
            let current = current_assets.get(identity).map(Rc::as_ref);
            let released = if market_position_change_is_observed(previous, current) {
                self.releasable_market_flows(
                    &flows,
                    anchors.get(identity).copied().flatten(),
                    current,
                    day,
                    true,
                )?
            } else {
                let released = self.settled_round_trip(&flows, day)?;
                let newest = released
                    .iter()
                    .filter_map(|id| self.flows.get(*id))
                    .map(|flow| flow.moment.date)
                    .max();
                match newest {
                    Some(newest)
                        if Self::position_moves_while_legs_settle(
                            upcoming, identity, current, day, newest,
                        )? =>
                    {
                        Vec::new()
                    }
                    _ => released,
                }
            };
            if released.is_empty() {
                continue;
            }
            for id in &released {
                self.record_flow(
                    *id,
                    identity,
                    period_flows,
                    contributions,
                    unreconciled,
                    provenance,
                    None,
                    Some(excluded),
                )?;
            }
            let left: Vec<FlowId> = flows
                .iter()
                .copied()
                .filter(|id| !released.contains(id))
                .collect();
            if left.is_empty() {
                pending.shift_remove(identity);
                anchors.shift_remove(identity);
                continue;
            }
            pending.insert(identity.clone(), left);
            if let Some(Some(anchor)) = anchors.get(identity).copied() {
                let mut moved = Dezimal::ZERO;
                for id in &released {
                    let flow = self.flow(*id)?;
                    moved = v(moved
                        + self
                            .adjusted_quantity(flow, signed_flow_quantity(flow))?
                            .unwrap_or(Dezimal::ZERO))?;
                }
                anchors.insert(identity.clone(), Some(v(anchor + moved)?));
            }
        }
        Ok(())
    }

    /// `_commodity_days`.
    fn commodity_days(
        snapshots: &[&AssetSnapshot],
        filters: &[GainsAssetFilter],
        historic: &HistoricRates,
        yesterday: Date,
    ) -> R<HashSet<Date>> {
        let mut first_days: IndexMap<CommodityType, Date> = IndexMap::new();
        for snapshot in snapshots {
            let day = snapshot.moment.date;
            if day >= COMMODITY_HISTORIC_CUTOFF {
                continue;
            }
            for valuation in &snapshot.valuations {
                let Some(commodity) = valuation.commodity_type else {
                    continue;
                };
                if !is_historically_revaluable(valuation)
                    || !valuation_matches(valuation, filters)
                    || !matches!(historic.get(&commodity), Some(Some(_)))
                {
                    continue;
                }
                let slot = first_days.entry(commodity).or_insert(day);
                if day < *slot {
                    *slot = day;
                }
            }
        }
        let upper = yesterday.min(shift(COMMODITY_HISTORIC_CUTOFF, -1)?);
        let mut days = HashSet::new();
        for (commodity, first) in first_days {
            if let Some(Some(rates)) = historic.get(&commodity) {
                days.extend(
                    rates
                        .days
                        .iter()
                        .copied()
                        .filter(|day| first <= *day && *day <= upper),
                );
            }
        }
        Ok(days)
    }

    /// `_fixed_income_days`.
    fn fixed_income_days(
        snapshots: &[&AssetSnapshot],
        filters: &[GainsAssetFilter],
        upper: Date,
    ) -> R<HashSet<Date>> {
        let mut by_holder: IndexMap<&str, Vec<&AssetSnapshot>> = IndexMap::new();
        for snapshot in snapshots {
            by_holder
                .entry(snapshot.holder.as_str())
                .or_default()
                .push(snapshot);
        }
        let mut days = HashSet::new();
        for (_, mut holder_snapshots) in by_holder {
            holder_snapshots.sort_by_key(|snapshot| snapshot.moment);
            for (index, snapshot) in holder_snapshots.iter().enumerate() {
                if !snapshot.valuations.iter().any(|valuation| {
                    is_fixed_income(valuation.product_type) && valuation_matches(valuation, filters)
                }) {
                    continue;
                }
                let mut start = snapshot.moment.date;
                let next = match holder_snapshots.get(index + 1) {
                    Some(next) => next.moment.date,
                    None => shift(upper, 1)?,
                };
                let mut end = upper.min(shift(next, -1)?);
                if let Some(deleted) = snapshot.holder_deleted_at {
                    end = end.min(shift(deleted, -1)?);
                }
                while start <= end {
                    days.insert(start);
                    start = shift(start, 1)?;
                }
            }
        }
        Ok(days)
    }
}

/// `_normalized_asset_name`: upper case with runs of whitespace as one space.
fn normalized_asset_name(name: Option<&str>) -> Option<String> {
    let name = name.filter(|name| !name.is_empty())?;
    let upper = python_upper(name);
    let joined = upper
        .split(core_domain::text::is_space)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (!joined.is_empty()).then_some(joined)
}

/// `str.upper()`. Names beyond ASCII take Rust's case mapping, which differs
/// from Python's only for letters Unicode 18 added.
pub fn python_upper(text: &str) -> String {
    text.to_uppercase()
}

/// `_match_vanished_fund`.
fn match_vanished_fund(
    previous: &IndexMap<&str, &AssetValuation>,
    current: &IndexMap<&str, &AssetValuation>,
    new_valuation: &AssetValuation,
    holder: &str,
) -> R<Option<(Key, Dezimal)>> {
    let new_value = new_valuation.market_value;
    if new_value <= 0 {
        return Ok(None);
    }
    let five_percent = Dezimal::from_scaled(5, 2);
    let mut best: Option<(Key, Dezimal, Dezimal)> = None;
    for (asset_key, old) in previous {
        if current.contains_key(asset_key) {
            continue;
        }
        let Some(old_cost) = old.cost_basis else {
            continue;
        };
        if old.market_value <= 0 {
            continue;
        }
        let diff = v(v(old.market_value - new_value)?.abs() / new_value)?;
        if diff > five_percent {
            continue;
        }
        if best
            .as_ref()
            .is_none_or(|(_, _, best_diff)| diff < *best_diff)
        {
            best = Some((Identity::of_valuation(holder, old).key(), old_cost, diff));
        }
    }
    Ok(best.map(|(key, cost, _)| (key, cost)))
}

/// The inputs of one calculation, as the ports return them.
#[derive(Debug, Clone, Default)]
pub struct GainsInputs {
    pub snapshots: Vec<AssetSnapshot>,
    pub flows: Vec<GainsFlow>,
    pub settlements: Vec<GainsSettlement>,
    pub split_ratios: Vec<GainsSplit>,
}

/// The calculation of `execute` once the entities are known, for the use case
/// and for the tests that replay Python's unit tests. `today` is the server's
/// local date.
pub fn calculate(
    query: &GainsTimelineQuery,
    inputs: GainsInputs,
    market: &dyn MarketData,
    rates: Option<&ExchangeRateTable>,
    today: Date,
) -> Result<GainsTimeline, ReadError> {
    Ok(calculate_inner(query, inputs, market, rates, today)?)
}

fn calculate_inner(
    query: &GainsTimelineQuery,
    inputs: GainsInputs,
    market: &dyn MarketData,
    rates: Option<&ExchangeRateTable>,
    today: Date,
) -> R<GainsTimeline> {
    let yesterday = shift(today, -1)?;
    let GainsInputs {
        snapshots,
        flows,
        settlements,
        split_ratios,
    } = inputs;
    let mut engine = Engine {
        flows,
        splits: SplitsByKey::new(),
        rates,
        accrual: query.accrue_fixed_income,
        target: query.base_currency.clone(),
    };
    let timeline = if query.calculation_mode == GainsCalculationMode::Snapshots {
        let historic = resolve_historic_rates(&snapshots, query, yesterday, market)?;
        calculate_snapshots(&engine, query, &snapshots, &historic, yesterday)?
    } else {
        let historic = resolve_historic_rates(&snapshots, query, yesterday, market)?;
        engine.inherit_transfer_portfolios();
        engine.apply_asset_continuations()?;
        let history = load_replay_history(
            &mut engine,
            query,
            &snapshots,
            yesterday,
            &split_ratios,
            market,
            today,
        )?;
        let (unvalued_in, unvalued_out) = engine.value_unmatched_transfers(&history)?;
        calculate_hybrid(
            &mut engine,
            query,
            &snapshots,
            &settlements,
            &historic,
            yesterday,
            &history,
            &unvalued_in,
            &unvalued_out,
        )?
    };
    slice(timeline, query, yesterday)
}

/// `_resolve_historic_rates`.
fn resolve_historic_rates(
    snapshots: &[AssetSnapshot],
    query: &GainsTimelineQuery,
    yesterday: Date,
    market: &dyn MarketData,
) -> R<HistoricRates> {
    let upper = query.to_date.map_or(yesterday, |to| to.min(yesterday));
    let mut types: Vec<CommodityType> = Vec::new();
    for snapshot in snapshots {
        let day = snapshot.moment.date;
        if day > upper || day >= COMMODITY_HISTORIC_CUTOFF {
            continue;
        }
        for valuation in &snapshot.valuations {
            if let Some(commodity) = valuation.commodity_type
                && is_historically_revaluable(valuation)
                && valuation_matches(valuation, &query.assets)
                && !types.contains(&commodity)
            {
                types.push(commodity);
            }
        }
    }
    if types.is_empty() {
        return Ok(HistoricRates::new());
    }
    types.sort_by_key(|commodity| commodity.as_str());
    Ok(market.historic_metal_rates(&types)?)
}

/// `_load_replay_history`: the splits stored with transactions, and the prices
/// and provider splits where Python would ask its providers.
fn load_replay_history(
    engine: &mut Engine<'_>,
    query: &GainsTimelineQuery,
    snapshots: &[AssetSnapshot],
    yesterday: Date,
    explicit: &[GainsSplit],
    market: &dyn MarketData,
    today: Date,
) -> R<PriceHistory> {
    engine.splits = SplitsByKey::new();
    let matches_split = |product_type: ProductType, asset_key: &str| {
        query.assets.iter().any(|filter| {
            filter.product_type == product_type
                && (filter.asset_keys.is_empty()
                    || filter.asset_keys.iter().any(|key| key == asset_key))
        })
    };
    let add = |engine: &mut Engine<'_>,
               product_type: ProductType,
               asset_key: &str,
               day: Date,
               ratio: Dezimal|
     -> R<()> {
        if ratio <= 0 {
            return Ok(());
        }
        let ratios = engine
            .splits
            .entry((product_type, asset_key.to_owned()))
            .or_default();
        if let Some(existing) = ratios.get(&day)
            && *existing != ratio
        {
            return Err(Halt::Python("conflicting manual split ratios"));
        }
        ratios.insert(day, ratio);
        Ok(())
    };
    for split in explicit {
        if matches_split(split.product_type, &split.asset_key) {
            add(
                engine,
                split.product_type,
                &split.asset_key,
                split.day,
                split.ratio,
            )?;
        }
    }
    let split_flows: Vec<(ProductType, String, Date, Dezimal)> = engine
        .flows
        .iter()
        .filter(|flow| flow.transaction_type == Some(TxType::Split))
        .filter_map(|flow| {
            flow.split_ratio.map(|ratio| {
                (
                    flow.product_type,
                    flow.asset_key.clone(),
                    flow.moment.date,
                    ratio,
                )
            })
        })
        .filter(|(product_type, asset_key, _, _)| matches_split(*product_type, asset_key))
        .collect();
    for (product_type, asset_key, day, ratio) in split_flows {
        add(engine, product_type, &asset_key, day, ratio)?;
    }

    let provider = market.instrument_history();
    let storage = market.instrument_storage();
    if provider.is_none() && storage.is_none() {
        return Ok(PriceHistory::new());
    }
    let upper = query.to_date.map_or(yesterday, |to| to.min(yesterday));
    let all_flows: Vec<FlowId> = (0..engine.flows.len()).collect();
    let snapshot_refs: Vec<&AssetSnapshot> = snapshots.iter().collect();
    let (potential, _) = engine.replay_windows(
        &all_flows,
        &snapshot_refs,
        &query.assets,
        yesterday,
        None,
        false,
    )?;
    let totals = trade_totals(engine)?;
    let mut snapshot_requests: IndexMap<String, InstrumentDataRequest> = IndexMap::new();
    let mut snapshot_windows: IndexMap<String, (Date, Date)> = IndexMap::new();
    let widen =
        |windows: &mut IndexMap<String, (Date, Date)>, key: &str, first: Date, last: Date| {
            let window = match windows.get(key) {
                Some((start, end)) => ((*start).min(first), (*end).max(last)),
                None => (first, last),
            };
            windows.insert(key.to_owned(), window);
        };
    // `stock_flows`: the last flow of each identity.
    let mut stock_flows: HashMap<Key, FlowId> = HashMap::new();
    for (id, flow) in engine.flows.iter().enumerate() {
        if flow.product_type == ProductType::StockEtf {
            stock_flows.insert(Identity::of_flow(flow).key(), id);
        }
    }
    for (identity, (first_day, last_day, _)) in &potential {
        if identity.product_type != ProductType::StockEtf {
            continue;
        }
        let flow = stock_flows
            .get(&identity.key())
            .and_then(|id| engine.flows.get(*id));
        let instrument_type = if flow.is_some_and(|flow| flow.equity_type == Some(EquityType::Etf))
        {
            InstrumentType::Etf
        } else {
            InstrumentType::Stock
        };
        let asset_key = identity.asset_key.to_string();
        snapshot_requests
            .entry(asset_key.clone())
            .or_insert_with(|| {
                history_request(
                    &asset_key,
                    instrument_type,
                    flow.and_then(|flow| flow.name.clone()),
                    Some(identity.currency.to_string()),
                )
            });
        widen(&mut snapshot_windows, &asset_key, *first_day, *last_day);
    }
    let mut ordered: Vec<&AssetSnapshot> = snapshots.iter().collect();
    ordered.sort_by_key(|snapshot| snapshot.moment);
    let mut last_seen: HashMap<Key, (Date, Dezimal)> = HashMap::new();
    let empty = (Vec::new(), vec![Dezimal::ZERO], vec![0usize]);
    for snapshot in ordered {
        let day = snapshot.moment.date;
        if day > upper {
            continue;
        }
        for valuation in &snapshot.valuations {
            let Some(quantity) = valuation.quantity else {
                continue;
            };
            if valuation.product_type != ProductType::StockEtf
                || !valuation_matches(valuation, &query.assets)
            {
                continue;
            }
            let key = Identity::of_valuation(&snapshot.holder, valuation).key();
            let previous = last_seen.insert(key.clone(), (day, quantity));
            let Some((previous_day, previous_quantity)) = previous else {
                continue;
            };
            let split_between = engine
                .splits
                .get(&Instrument(valuation.product_type, &valuation.asset_key))
                .is_some_and(|splits| {
                    splits
                        .keys()
                        .any(|split| previous_day < *split && *split <= day)
                });
            if split_between {
                continue;
            }
            let (days, quantities, unquantified) = totals.get(&key).unwrap_or(&empty);
            let first = days.partition_point(|event| *event < previous_day);
            let last = days.partition_point(|event| *event <= day);
            let traded = v(quantities.get(last).copied().unwrap_or(Dezimal::ZERO)
                - quantities.get(first).copied().unwrap_or(Dezimal::ZERO))?;
            if unquantified.get(last) == unquantified.get(first)
                && v(quantity - previous_quantity)? == traded
            {
                continue;
            }
            let instrument_type = if valuation.equity_type == Some(EquityType::Etf) {
                InstrumentType::Etf
            } else {
                InstrumentType::Stock
            };
            snapshot_requests
                .entry(valuation.asset_key.clone())
                .or_insert_with(|| {
                    history_request(
                        &valuation.asset_key,
                        instrument_type,
                        None,
                        Some(valuation.currency.clone()),
                    )
                });
            widen(
                &mut snapshot_windows,
                &valuation.asset_key,
                previous_day,
                day,
            );
        }
    }
    if !snapshot_requests.is_empty() {
        let found = load_splits(
            provider,
            storage,
            &snapshot_requests,
            &snapshot_windows,
            today,
        )?;
        for (asset_key, splits) in found {
            let explicit = engine
                .splits
                .entry((ProductType::StockEtf, asset_key))
                .or_default();
            for (day, ratio) in splits {
                explicit.entry(day).or_insert(ratio);
            }
        }
    }
    let Some(provider) = provider else {
        return Ok(PriceHistory::new());
    };
    let (replay_windows, _) = engine.replay_windows(
        &all_flows,
        &snapshot_refs,
        &query.assets,
        yesterday,
        query.from_date,
        true,
    )?;
    if replay_windows.is_empty() {
        return Ok(PriceHistory::new());
    }

    type InstrumentKey = (ProductType, String);
    let mut requests: IndexMap<InstrumentKey, InstrumentDataRequest> = IndexMap::new();
    let mut windows_by_key: IndexMap<InstrumentKey, (Date, Date)> = IndexMap::new();
    let mut split_windows_by_key: IndexMap<InstrumentKey, (Date, Date)> = IndexMap::new();
    let mut names_by_key: HashMap<InstrumentKey, String> = HashMap::new();
    let mut currencies_by_key: HashMap<InstrumentKey, String> = HashMap::new();
    let mut etf_keys: HashSet<InstrumentKey> = HashSet::new();
    let mut flows_by_identity: HashMap<Key, Vec<FlowId>> = HashMap::new();
    for snapshot in snapshots {
        for valuation in &snapshot.valuations {
            if valuation.equity_type == Some(EquityType::Etf) {
                etf_keys.insert((valuation.product_type, valuation.asset_key.clone()));
            }
        }
    }
    for (id, flow) in engine.flows.iter().enumerate() {
        let key = (flow.product_type, flow.asset_key.clone());
        if let Some(name) = flow.name.as_ref().filter(|name| !name.is_empty()) {
            names_by_key
                .entry(key.clone())
                .or_insert_with(|| name.clone());
        }
        if !flow.currency.is_empty() {
            currencies_by_key
                .entry(key.clone())
                .or_insert_with(|| flow.currency.clone());
        }
        if flow.equity_type == Some(EquityType::Etf) {
            etf_keys.insert(key);
        }
        flows_by_identity
            .entry(Identity::of_flow(flow).key())
            .or_default()
            .push(id);
    }
    for (identity, (first_day, last_day, tail_end)) in &replay_windows {
        let key = (identity.product_type, identity.asset_key.to_string());
        let instrument_type = match identity.product_type {
            ProductType::Fund => InstrumentType::MutualFund,
            ProductType::StockEtf if etf_keys.contains(&key) => InstrumentType::Etf,
            ProductType::StockEtf => InstrumentType::Stock,
            _ => continue,
        };
        if !requests.contains_key(&key) {
            requests.insert(
                key.clone(),
                history_request(
                    &key.1,
                    instrument_type,
                    names_by_key.get(&key).cloned(),
                    currencies_by_key.get(&key).cloned(),
                ),
            );
        }
        // A position still held after its last flow stays priced for the rest
        // of the replay instead of freezing at that day.
        let identity_flows = flows_by_identity
            .get(&identity.key())
            .map(Vec::as_slice)
            .unwrap_or_default();
        let priced_until = if engine.net_quantity_is_zero(identity_flows)? {
            *last_day
        } else {
            (*last_day).max((*tail_end).min(upper))
        };
        let window = match windows_by_key.get(&key) {
            None => (*first_day, priced_until),
            Some((start, end)) => ((*start).min(*first_day), (*end).max(priced_until)),
        };
        windows_by_key.insert(key.clone(), window);
        let split_window = match split_windows_by_key.get(&key) {
            Some((start, end)) => ((*start).min(*first_day), (*end).max(*last_day)),
            None => (*first_day, *last_day),
        };
        split_windows_by_key.insert(key, split_window);
    }
    if requests.is_empty() {
        return Ok(PriceHistory::new());
    }

    let settled_before = shift(yesterday, -TAIL_SETTLE_DAYS)?;
    let mut history_points: IndexMap<InstrumentKey, Vec<InstrumentPricePoint>> = IndexMap::new();
    for (key, request) in &requests {
        let (product_type, asset_key) = key;
        let storage_key = format!("{}:{asset_key}", product_type.as_str());
        let Some((window_start, window_end)) = windows_by_key.get(key).copied() else {
            continue;
        };
        let (stored, covered, no_result) = match storage {
            None => (Vec::new(), None, false),
            Some(storage) => (
                storage.get_history(&storage_key, window_start, window_end)?,
                storage.get_covered_range(&storage_key)?,
                storage.is_no_result(&storage_key)?,
            ),
        };
        if no_result && stored.is_empty() {
            continue;
        }
        let mut preferred: Option<(String, String)> = match storage {
            Some(storage) => storage.get_resolved_symbol(&storage_key)?,
            None => None,
        };
        let mut gaps: Vec<(Date, Date)> = Vec::new();
        match covered {
            None => gaps.push((window_start, window_end)),
            Some((covered_start, covered_end)) => {
                if covered_start > window_start {
                    gaps.push((window_start, shift(covered_start, -1)?));
                }
                if covered_end < window_end {
                    gaps.push((shift(covered_end, 1)?, window_end));
                }
            }
        }
        let mut merged = stored.clone();
        let mut provider_failed = false;
        for (gap_start, gap_end) in gaps {
            if gap_start > gap_end || !has_weekday(gap_start, gap_end)? {
                continue;
            }
            let known_empty = match storage {
                Some(storage) => storage.get_empty_gap_days(&storage_key, gap_start, gap_end)?,
                None => std::collections::BTreeSet::new(),
            };
            let mut fetch_start = gap_start;
            while known_empty.contains(&fetch_start) && fetch_start <= gap_end {
                fetch_start = shift(fetch_start, 1)?;
            }
            let mut fetch_end = gap_end;
            while known_empty.contains(&fetch_end) && fetch_end >= fetch_start {
                fetch_end = shift(fetch_end, -1)?;
            }
            if fetch_start > fetch_end {
                continue;
            }
            let unknown_days = |from: Date, to: Date| -> R<Vec<Date>> {
                Ok(days_from_to(from, to)?
                    .into_iter()
                    .filter(|day| !known_empty.contains(day))
                    .collect())
            };
            if !has_weekday(fetch_start, fetch_end)? {
                if let Some(storage) = storage {
                    storage.mark_empty_gap_days(
                        &storage_key,
                        &unknown_days(fetch_start, fetch_end)?,
                    )?;
                }
                continue;
            }
            let answer = provider.get_history(
                request,
                fetch_start,
                shift(fetch_end, 1)?,
                preferred.as_ref().map(|(symbol, _)| symbol.as_str()),
                preferred.as_ref().map(|(_, source)| source.as_str()),
            )?;
            let answer = match answer {
                Ok(answer) => answer,
                Err(ProviderUnavailable(_)) => {
                    // A throttled provider says nothing about the instrument.
                    provider_failed = true;
                    continue;
                }
            };
            if answer.points.is_empty() {
                if let Some(storage) = storage {
                    storage.mark_empty_gap_days(
                        &storage_key,
                        &unknown_days(fetch_start, fetch_end)?,
                    )?;
                }
                continue;
            }
            if let Some(storage) = storage {
                let source = answer
                    .source
                    .clone()
                    .unwrap_or_else(|| "unknown".to_owned());
                storage.upsert(&storage_key, &answer.points, &source)?;
                if let Some(symbol) = answer.symbol.clone().filter(|symbol| !symbol.is_empty()) {
                    storage.save_resolved_symbol(&storage_key, &symbol, &source)?;
                    preferred = Some((symbol, answer.source.clone().unwrap_or_default()));
                }
                let last_point = answer
                    .points
                    .iter()
                    .map(|point| point.date)
                    .max()
                    .unwrap_or(fetch_end);
                if last_point < fetch_end && fetch_end <= settled_before {
                    storage.mark_empty_gap_days(
                        &storage_key,
                        &unknown_days(shift(last_point, 1)?, fetch_end)?,
                    )?;
                }
            }
            merged.extend(answer.points);
        }
        if !merged.is_empty() {
            let mut by_day: IndexMap<Date, InstrumentPricePoint> = IndexMap::new();
            for point in merged {
                by_day.insert(point.date, point);
            }
            let mut points: Vec<InstrumentPricePoint> = by_day.into_values().collect();
            points.sort_by_key(|point| point.date);
            history_points.insert(key.clone(), points);
        } else if stored.is_empty()
            && !provider_failed
            && let Some(storage) = storage
        {
            storage.mark_no_result(&storage_key)?;
        }
    }
    if !history_points.is_empty() {
        let mut remaining_requests: IndexMap<String, InstrumentDataRequest> = IndexMap::new();
        for ((product_type, asset_key), request) in &requests {
            if *product_type == ProductType::StockEtf && !snapshot_requests.contains_key(asset_key)
            {
                remaining_requests.insert(asset_key.clone(), request.clone());
            }
        }
        let mut remaining_windows: IndexMap<String, (Date, Date)> = IndexMap::new();
        for ((product_type, asset_key), window) in &split_windows_by_key {
            if *product_type == ProductType::StockEtf && remaining_requests.contains_key(asset_key)
            {
                remaining_windows.insert(asset_key.clone(), *window);
            }
        }
        let found = load_splits(
            Some(provider),
            storage,
            &remaining_requests,
            &remaining_windows,
            today,
        )?;
        for (asset_key, splits) in found {
            let explicit = engine
                .splits
                .entry((ProductType::StockEtf, asset_key))
                .or_default();
            for (day, ratio) in splits {
                explicit.entry(day).or_insert(ratio);
            }
        }
    }
    Ok(history_points
        .into_iter()
        .map(|(key, points)| {
            let prices: BTreeMap<Date, Dezimal> = points
                .into_iter()
                .map(|point| (point.date, point.price))
                .collect();
            (key, prices)
        })
        .collect())
}

/// Per identity of a stock: the days of its trades, the running quantity and
/// the running count of trades without a quantity.
fn trade_totals(engine: &Engine<'_>) -> R<TradeTotals> {
    let mut events: HashMap<Key, Vec<(Date, Option<Dezimal>)>> = HashMap::new();
    for flow in &engine.flows {
        if flow.product_type == ProductType::StockEtf && is_position_changing(flow.transaction_type)
        {
            events
                .entry(Identity::of_flow(flow).key())
                .or_default()
                .push((flow.moment.date, signed_flow_quantity(flow)));
        }
    }
    let mut totals = TradeTotals::new();
    for (key, mut list) in events {
        list.sort_by_key(|(day, _)| *day);
        let mut days = Vec::new();
        let mut quantities = vec![Dezimal::ZERO];
        let mut unquantified = vec![0usize];
        for (day, quantity) in list {
            days.push(day);
            let last = quantities.last().copied().unwrap_or(Dezimal::ZERO);
            quantities.push(v(last + quantity.unwrap_or(Dezimal::ZERO))?);
            let count = unquantified.last().copied().unwrap_or(0);
            unquantified.push(count + usize::from(quantity.is_none()));
        }
        totals.insert(key, (days, quantities, unquantified));
    }
    Ok(totals)
}

/// `_history_request`: by ISIN where the key looks like one, else by ticker.
fn history_request(
    asset_key: &str,
    instrument_type: InstrumentType,
    name: Option<String>,
    currency: Option<String>,
) -> InstrumentDataRequest {
    let mut request = InstrumentDataRequest::new(instrument_type);
    if looks_like_isin(asset_key) {
        request.isin = Some(asset_key.to_owned());
    } else {
        request.ticker = Some(asset_key.to_owned());
    }
    request.name = name;
    request.currency = currency;
    request
}

/// `_has_weekday`.
fn has_weekday(from: Date, to: Date) -> R<bool> {
    if days_between(to, from) + 1 > 7 {
        return Ok(true);
    }
    let mut day = from;
    while day <= to {
        if day.weekday().to_monday_zero_offset() < 5 {
            return Ok(true);
        }
        day = shift(day, 1)?;
    }
    Ok(false)
}

/// `_days_between`: every day from `from` to `to`.
fn days_from_to(from: Date, to: Date) -> R<Vec<Date>> {
    let mut days = Vec::new();
    let mut day = from;
    while day <= to {
        days.push(day);
        day = shift(day, 1)?;
    }
    Ok(days)
}

/// `_load_splits`: the splits of each stock request, from the storage while a
/// check within the week covers the window, else from the provider, which are
/// then stored and the window marked as checked up to yesterday.
fn load_splits(
    provider: Option<&dyn InstrumentHistory>,
    storage: Option<&dyn InstrumentPriceHistoryPort>,
    requests: &IndexMap<String, InstrumentDataRequest>,
    windows: &IndexMap<String, (Date, Date)>,
    today: Date,
) -> R<IndexMap<String, IndexMap<Date, Dezimal>>> {
    let provider = provider.filter(|provider| provider.has_splits());
    let checked_until = shift(today, -1)?;
    let mut result: IndexMap<String, IndexMap<Date, Dezimal>> = IndexMap::new();
    let ratios = |splits: Vec<InstrumentSplit>| -> IndexMap<Date, Dezimal> {
        splits
            .into_iter()
            .map(|split| (split.date, split.ratio))
            .collect()
    };
    for (key, request) in requests {
        if request.r#type == InstrumentType::MutualFund {
            continue;
        }
        let Some((window_start, window_end)) = windows.get(key).copied() else {
            continue;
        };
        let Some(provider) = provider else {
            if let Some(storage) = storage {
                let cached = storage.get_splits(key)?;
                if !cached.is_empty() {
                    result.insert(key.clone(), ratios(cached));
                }
            }
            continue;
        };
        if let Some(storage) = storage
            && storage.is_splits_checked(
                key,
                Some(window_start),
                Some(window_end.min(checked_until)),
            )?
        {
            let cached = storage.get_splits(key)?;
            if !cached.is_empty() {
                result.insert(key.clone(), ratios(cached));
            }
            continue;
        }
        let preferred = match storage {
            Some(storage) => {
                storage.get_resolved_symbol(&format!("{}:{key}", ProductType::StockEtf.as_str()))?
            }
            None => None,
        };
        let splits = provider.get_splits(
            request,
            window_start,
            today,
            preferred.as_ref().map(|(symbol, _)| symbol.as_str()),
            preferred.as_ref().map(|(_, source)| source.as_str()),
        )?;
        let Some(splits) = splits else {
            if let Some(storage) = storage {
                let cached = storage.get_splits(key)?;
                if !cached.is_empty() {
                    result.insert(key.clone(), ratios(cached));
                }
            }
            continue;
        };
        if let Some(storage) = storage {
            if !splits.is_empty() {
                storage.save_splits(key, &splits)?;
            }
            storage.mark_splits_checked(key, Some(window_start), Some(checked_until))?;
        }
        if !splits.is_empty() {
            result.insert(key.clone(), ratios(splits));
        }
    }
    Ok(result)
}

/// `_calculate_snapshots`: values and book costs of the snapshots alone.
fn calculate_snapshots(
    engine: &Engine<'_>,
    query: &GainsTimelineQuery,
    snapshots: &[AssetSnapshot],
    historic: &HistoricRates,
    yesterday: Date,
) -> R<GainsTimeline> {
    let snapshots: Vec<&AssetSnapshot> = snapshots
        .iter()
        .filter(|snapshot| snapshot.moment.date <= yesterday)
        .collect();
    if snapshots.is_empty() {
        return Ok(empty(query));
    }
    let mut by_day: IndexMap<Date, Vec<&AssetSnapshot>> = IndexMap::new();
    for snapshot in &snapshots {
        by_day
            .entry(snapshot.moment.date)
            .or_default()
            .push(snapshot);
    }
    let mut days: HashSet<Date> = by_day.keys().copied().collect();
    days.extend(Engine::commodity_days(
        &snapshots,
        &query.assets,
        historic,
        yesterday,
    )?);
    let (Some(first), Some(last)) = (days.iter().min().copied(), days.iter().max().copied()) else {
        return Ok(empty(query));
    };

    let no_interest = IndexMap::new();
    let no_recognized = HashMap::new();
    let mut current: IndexMap<String, Valuations> = IndexMap::new();
    let mut deleted_at: IndexMap<String, Date> = IndexMap::new();
    let mut points = Vec::new();
    let mut last_known_basis = false;
    let mut last_missing_basis = false;
    let mut last_has_value = false;
    let mut day = first;
    while day <= last {
        if let Some(day_snapshots) = by_day.get(&day) {
            let mut ordered = day_snapshots.clone();
            ordered.sort_by_key(|snapshot| snapshot.moment);
            for snapshot in ordered {
                let mut holder_assets = Valuations::new();
                for valuation in &snapshot.valuations {
                    if valuation_matches(valuation, &query.assets) {
                        holder_assets.insert(
                            Identity::of_valuation(&snapshot.holder, valuation),
                            Rc::new(valuation.clone()),
                        );
                    }
                }
                current.insert(snapshot.holder.clone(), holder_assets);
                if let Some(deleted) = snapshot.holder_deleted_at {
                    deleted_at.insert(snapshot.holder.clone(), deleted);
                }
            }
        }
        for (holder, deleted) in &deleted_at {
            if day >= *deleted
                && let Some(assets) = current.get_mut(holder)
                && !assets.is_empty()
            {
                assets.clear();
            }
        }
        let assets = flatten(&current);
        let mut values = Values::new();
        for (identity, valuation) in &assets {
            if let Some(value) = engine.valuation_value(
                identity,
                valuation,
                day,
                &no_interest,
                &no_recognized,
                historic,
            )? {
                values.insert(identity.clone(), value);
            }
        }
        let mut costs = Values::new();
        let mut covered_values = Values::new();
        let mut covered_costs = Values::new();
        let mut known_basis = false;
        let mut missing_basis = false;
        for (identity, value) in &values {
            let Some(valuation) = assets.get(identity) else {
                continue;
            };
            let cost = match valuation.cost_basis {
                Some(cost) => engine.convert(cost, &valuation.currency)?,
                None => None,
            };
            let Some(cost) = cost else {
                missing_basis = true;
                continue;
            };
            known_basis = true;
            costs.insert(identity.clone(), cost);
            covered_values.insert(identity.clone(), *value);
            covered_costs.insert(identity.clone(), cost);
        }
        last_known_basis = known_basis;
        last_missing_basis = missing_basis;
        last_has_value = !values.is_empty();

        let bucket_values = sum_by_type(&values)?;
        let bucket_costs = sum_by_type(&costs)?;
        let bucket_covered_values = sum_by_type(&covered_values)?;
        let bucket_covered_costs = sum_by_type(&covered_costs)?;
        let mut product_types: Vec<ProductType> = bucket_values
            .keys()
            .chain(bucket_costs.keys())
            .copied()
            .collect();
        product_types.sort_by_key(|product_type| product_type.as_str());
        product_types.dedup();
        let mut breakdown = IndexMap::new();
        for product_type in product_types {
            breakdown.insert(
                product_type.as_str().to_owned(),
                snapshot_metrics(
                    bucket_values
                        .get(&product_type)
                        .copied()
                        .unwrap_or(Dezimal::ZERO),
                    bucket_costs
                        .get(&product_type)
                        .copied()
                        .unwrap_or(Dezimal::ZERO),
                    bucket_covered_values.get(&product_type).copied(),
                    bucket_covered_costs.get(&product_type).copied(),
                )?,
            );
        }
        let total_value = sum(bucket_values.values())?;
        let total_cost = sum(bucket_costs.values())?;
        let (covered_value, covered_cost) = if known_basis {
            (
                Some(sum(bucket_covered_values.values())?),
                Some(sum(bucket_covered_costs.values())?),
            )
        } else {
            (None, None)
        };
        points.push(GainsTimelinePoint {
            date: day,
            metrics: snapshot_metrics(total_value, total_cost, covered_value, covered_cost)?,
            breakdown,
            estimated: false,
        });
        day = shift(day, 1)?;
    }

    let basis_status = if !last_has_value {
        GainsBasisStatus::NotApplicable
    } else if !last_known_basis {
        GainsBasisStatus::Unknown
    } else if last_missing_basis {
        GainsBasisStatus::PartialUnknown
    } else {
        GainsBasisStatus::Complete
    };
    let mut warnings = Vec::new();
    let mut reasons = Vec::new();
    match basis_status {
        GainsBasisStatus::PartialUnknown => warnings.push(GainsWarning::PartialCostBasis),
        GainsBasisStatus::Unknown => reasons.push(GainsNotApplicableReason::NoCostBasis),
        _ => {}
    }
    Ok(GainsTimeline {
        points,
        method: GainsMethod::SnapshotBookBasis,
        basis: GainsBasis::BookBasis,
        quality: if basis_status == GainsBasisStatus::Complete {
            GainsQuality::Complete
        } else {
            GainsQuality::Degraded
        },
        basis_status,
        warnings,
        not_applicable_reasons: reasons,
        ..GainsTimeline::new(query.base_currency.clone())
    })
}

/// `_snapshot_metrics`.
fn snapshot_metrics(
    value: Dezimal,
    cost_basis: Dezimal,
    covered_value: Option<Dezimal>,
    covered_cost: Option<Dezimal>,
) -> R<GainsMetrics> {
    let gain = match (covered_value, covered_cost) {
        (Some(value), Some(cost)) => Some(v(value - cost)?),
        _ => None,
    };
    Ok(GainsMetrics {
        value,
        cost_basis,
        net_contributions: cost_basis,
        gain,
        period_return: None,
        index: None,
    })
}

/// The state `_calculate` carries from day to day.
#[derive(Default)]
struct DayState {
    current: IndexMap<String, Valuations>,
    last_snapshot_days: HashMap<Identity, Date>,
    deleted_at: IndexMap<String, Date>,
    replay_positions: IndexMap<Identity, ReplayPosition>,
    replay_ended: HashSet<Identity>,
    orphan_sells: HashSet<FlowId>,
    carried_books: HashMap<FlowId, Dezimal>,
    pending_market: IndexMap<Identity, Vec<FlowId>>,
    pending_anchors: IndexMap<Identity, Option<Dezimal>>,
    contributions: Values,
    unreconciled: IndexMap<Identity, Vec<FlowId>>,
    pending_period: Values,
    pending_fixed_income: IndexMap<Identity, Vec<FlowId>>,
    observed_fixed_income: HashSet<Identity>,
    recognized_interest: HashMap<Identity, HashSet<Date>>,
    transfer_exit_sources: IndexSet<Identity>,
    transfer_out_quantities: IndexMap<Identity, (Dezimal, Dezimal)>,
    transfer_transitions: Vec<TransferTransition>,
    suppressed_sources: HashSet<Identity>,
    internal_transfer_targets: HashSet<Key>,
    provenance: HashSet<GainsFlowProvenance>,
}

/// `_calculate`: the hybrid timeline of values, contributions and returns.
#[allow(clippy::too_many_arguments)]
fn calculate_hybrid(
    engine: &mut Engine<'_>,
    query: &GainsTimelineQuery,
    all_snapshots: &[AssetSnapshot],
    all_settlements: &[GainsSettlement],
    historic: &HistoricRates,
    yesterday: Date,
    history: &PriceHistory,
    unvalued_in: &HashSet<FlowId>,
    unvalued_out: &HashSet<FlowId>,
) -> R<GainsTimeline> {
    let filters = &query.assets;
    let upper = query.to_date.map_or(yesterday, |to| to.min(yesterday));
    let range_from = query.from_date;

    let snapshots: Vec<&AssetSnapshot> = all_snapshots
        .iter()
        .filter(|snapshot| snapshot.moment.date <= upper)
        .collect();
    let mut settlements: Vec<&GainsSettlement> = all_settlements
        .iter()
        .filter(|settlement| {
            settlement.moment.date <= upper
                && matches(
                    settlement.product_type,
                    &settlement.asset_key,
                    filters,
                    None,
                    None,
                    None,
                    &[],
                )
        })
        .collect();
    settlements.sort_by_key(|settlement| settlement.moment);
    let mut flows: Vec<FlowId> = engine
        .flows
        .iter()
        .enumerate()
        .filter(|(_, flow)| flow.moment.date <= upper && flow_matches(flow, filters))
        .map(|(id, _)| id)
        .collect();
    flows.sort_by_key(|id| {
        engine.flows.get(*id).map(|flow| {
            (
                flow.moment.date,
                flow.transaction_type != Some(TxType::Split),
                flow.moment,
            )
        })
    });

    let mut seed_snapshots: IndexMap<String, &AssetSnapshot> = IndexMap::new();
    let mut snapshots_by_day: IndexMap<Date, Vec<&AssetSnapshot>> = IndexMap::new();
    for snapshot in &snapshots {
        let day = snapshot.moment.date;
        if range_from.is_some_and(|from| day < from) {
            match seed_snapshots.get(&snapshot.holder) {
                Some(existing) if existing.moment > snapshot.moment => {}
                _ => {
                    seed_snapshots.insert(snapshot.holder.clone(), snapshot);
                }
            }
        } else {
            snapshots_by_day.entry(day).or_default().push(snapshot);
        }
    }

    let mut days: HashSet<Date> = snapshots_by_day.keys().copied().collect();
    days.extend(Engine::commodity_days(
        &snapshots, filters, historic, yesterday,
    )?);
    if query.accrue_fixed_income != FixedIncomeAccrual::None {
        days.extend(Engine::fixed_income_days(&snapshots, filters, yesterday)?);
    }
    days.extend(settlements.iter().map(|settlement| settlement.moment.date));
    let (replay_windows, replay_days) =
        engine.replay_windows(&flows, &snapshots, filters, yesterday, range_from, true)?;
    days.extend(replay_days);
    if let Some(from) = range_from {
        days.retain(|day| *day >= from);
        if !days.is_empty() || !seed_snapshots.is_empty() || !replay_windows.is_empty() {
            days.insert(from);
        }
    }
    let (Some(grid_start), Some(grid_end)) =
        (days.iter().min().copied(), days.iter().max().copied())
    else {
        return Ok(GainsTimeline::new(query.base_currency.clone()));
    };

    let transfer_pairs = engine.replay_transfer_pairs(&flows)?;
    let incoming_by_outgoing: HashMap<FlowId, FlowId> = flows
        .iter()
        .filter_map(|id| transfer_pairs.get(id).map(|outgoing| (*outgoing, *id)))
        .collect();
    let internal_transfers: HashSet<FlowId> = transfer_pairs
        .iter()
        .flat_map(|(incoming, outgoing)| [*incoming, *outgoing])
        .collect();
    let (fund_transfer_costs, fund_transfer_sources) =
        engine.detect_fund_transfers(&snapshots, &flows)?;
    let mut state = DayState::default();
    if !internal_transfers.is_empty() {
        state.provenance.insert(GainsFlowProvenance::TransferPair);
    }
    if !replay_windows.is_empty() {
        state
            .provenance
            .insert(GainsFlowProvenance::ReplayedPositions);
    }
    let known_interest = engine.known_fixed_income_interest_payments(&flows)?;
    let mut orphan_income = engine.orphan_income_flow_ids(&flows, &snapshots)?;
    orphan_income.extend(unvalued_in.iter().copied());
    let replay_by_key: HashMap<Key, Identity> = replay_windows
        .keys()
        .map(|identity| (identity.key(), identity.clone()))
        .collect();
    let mut flow_index = 0usize;
    let mut settlement_index = 0usize;
    let mut opening_values = Values::new();
    let mut opening_costs: HashMap<Key, Dezimal> = HashMap::new();
    let mut seeded_opening_keys: HashSet<Key> = HashSet::new();

    if let Some(from) = range_from {
        for (holder, snapshot) in &seed_snapshots {
            let mut holder_assets = Valuations::new();
            for valuation in &snapshot.valuations {
                if !valuation_matches(valuation, filters) {
                    continue;
                }
                let identity = Identity::of_valuation(holder, valuation);
                state
                    .last_snapshot_days
                    .insert(identity.clone(), snapshot.moment.date);
                holder_assets.insert(identity, Rc::new(valuation.clone()));
            }
            state.current.insert(holder.clone(), holder_assets);
            if let Some(deleted) = snapshot.holder_deleted_at {
                state.deleted_at.insert(holder.clone(), deleted);
            }
        }
        let mut snapshot_history: HashMap<Identity, Vec<(Date, &AssetValuation)>> = HashMap::new();
        for snapshot in &snapshots {
            let day = snapshot.moment.date;
            if day >= from {
                continue;
            }
            for valuation in &snapshot.valuations {
                snapshot_history
                    .entry(Identity::of_valuation(&snapshot.holder, valuation))
                    .or_default()
                    .push((day, valuation));
            }
        }
        for id in &flows {
            let flow = engine.flow(*id)?;
            let day = flow.moment.date;
            if day >= from
                || days_between(from, day) > INFLOW_SETTLE_DAYS
                || !is_buy_or_sell(flow.transaction_type)
                || flow.quantity.is_none()
                || internal_transfers.contains(id)
            {
                continue;
            }
            let identity = Identity::of_flow(flow);
            if replay_by_key.contains_key(&identity.key()) {
                continue;
            }
            let Some(seed) = seed_snapshots.get(&flow.holder) else {
                continue;
            };
            if seed.moment.date < day
                || !state
                    .current
                    .get(&flow.holder)
                    .is_some_and(|assets| assets.contains_key(&identity))
            {
                continue;
            }
            // `max(earlier, key=day)` keeps the first of equal days.
            let mut latest: Option<(Date, &AssetValuation)> = None;
            for (seen, valuation) in snapshot_history.get(&identity).into_iter().flatten() {
                if *seen < day && latest.is_none_or(|(latest, _)| *seen > latest) {
                    latest = Some((*seen, *valuation));
                }
            }
            let Some((previous_day, previous)) = latest else {
                continue;
            };
            let single: Valuations =
                IndexMap::from([(identity.clone(), Rc::new(previous.clone()))]);
            engine.defer_market_flow(
                &mut state.pending_market,
                &mut state.pending_anchors,
                &identity,
                *id,
                &single,
                previous_day,
            )?;
        }
        let pending_identities: Vec<Identity> = state.pending_market.keys().cloned().collect();
        for identity in pending_identities {
            let Some(seed_day) = seed_snapshots
                .get(&*identity.holder)
                .map(|seed| seed.moment.date)
            else {
                continue;
            };
            let Some(current_valuation) = state
                .current
                .get(&*identity.holder)
                .and_then(|assets| assets.get(&identity))
                .cloned()
            else {
                continue;
            };
            let anchor = state.pending_anchors.get(&identity).copied().flatten();
            let Some(anchor) = anchor else {
                continue;
            };
            let Some(quantity) = current_valuation.quantity else {
                continue;
            };
            if v(quantity
                * engine.split_factor(identity.product_type, &identity.asset_key, seed_day)?)?
                == anchor
            {
                continue;
            }
            let pending = state
                .pending_market
                .get(&identity)
                .cloned()
                .unwrap_or_default();
            let released = engine.releasable_market_flows(
                &pending,
                Some(anchor),
                Some(&current_valuation),
                seed_day,
                false,
            )?;
            let left: Vec<FlowId> = pending
                .iter()
                .copied()
                .filter(|id| !released.contains(id))
                .collect();
            if left.is_empty() {
                state.pending_market.shift_remove(&identity);
                state.pending_anchors.shift_remove(&identity);
            } else {
                state.pending_market.insert(identity.clone(), left);
                let mut moved = Dezimal::ZERO;
                for id in &released {
                    let flow = engine.flow(*id)?;
                    moved = v(moved
                        + engine
                            .adjusted_quantity(flow, signed_flow_quantity(flow))?
                            .unwrap_or(Dezimal::ZERO))?;
                }
                state
                    .pending_anchors
                    .insert(identity.clone(), Some(v(anchor + moved)?));
            }
        }
        while let Some(id) = flows.get(flow_index).copied() {
            let flow = engine.flow(id)?;
            if flow.moment.date >= from {
                break;
            }
            let identity = Identity::of_flow(flow);
            if let Some(replay_identity) = replay_by_key.get(&identity.key())
                && replay_windows
                    .get(replay_identity)
                    .is_some_and(|window| window.0 <= flow.moment.date)
                && !unvalued_in.contains(&id)
            {
                if flow.transaction_type == Some(TxType::Split) {
                    engine.apply_split_cash_in_lieu(
                        &mut state.replay_positions,
                        id,
                        replay_identity,
                    )?;
                } else {
                    engine.carry_replay_transfer_book(
                        &mut state.replay_positions,
                        &replay_by_key,
                        &transfer_pairs,
                        &incoming_by_outgoing,
                        &mut state.carried_books,
                        id,
                        replay_identity,
                        None,
                    )?;
                }
            }
            flow_index += 1;
        }
        while settlements
            .get(settlement_index)
            .is_some_and(|settlement| settlement.moment.date < from)
        {
            settlement_index += 1;
        }
        let mut opening_assets = flatten(&state.current);
        let opening_keys: HashSet<Key> = opening_assets.keys().map(Identity::key).collect();
        for (identity, valuation) in &opening_assets {
            if let Some(cost) = valuation.cost_basis
                && let Some(converted) = engine.convert(cost, &valuation.currency)?
            {
                opening_costs.insert(identity.key(), converted);
            }
        }
        for (identity, position) in &state.replay_positions {
            if position.book_value > 0 && !opening_keys.contains(&identity.key()) {
                opening_assets.insert(
                    identity.clone(),
                    Rc::new(engine.replay_valuation(identity, position, from, history)?),
                );
            }
        }
        seeded_opening_keys.extend(opening_keys);
        let empty_recognized = HashMap::new();
        for (identity, valuation) in &opening_assets {
            if let Some(value) = engine.valuation_value(
                identity,
                valuation,
                from,
                &known_interest,
                &empty_recognized,
                historic,
            )? {
                opening_values.insert(identity.clone(), value);
            }
        }
    }

    let mut previous_assets = Valuations::new();
    let mut previous_asset_values: Values = opening_values.clone();
    let mut previous_values: IndexMap<ProductType, Dezimal> = IndexMap::new();
    let mut indices: IndexMap<ProductType, Dezimal> = IndexMap::new();
    let opening_by_type = sum_by_type(&opening_values)?;
    let opening_total = sum(opening_by_type.values())?;
    let mut previous_total = Dezimal::ZERO;
    let mut total_index = Dezimal::from(100);
    if let Some(from) = range_from {
        for (product_type, value) in &opening_by_type {
            previous_values.insert(*product_type, *value);
        }
        previous_total = opening_total;
        previous_assets = flatten(&state.current);
        let previous_keys: HashSet<Key> = previous_assets.keys().map(Identity::key).collect();
        for (identity, position) in &state.replay_positions {
            if position.book_value > 0 && !previous_keys.contains(&identity.key()) {
                previous_assets.insert(
                    identity.clone(),
                    Rc::new(engine.replay_valuation(identity, position, from, history)?),
                );
            }
        }
        for identity in previous_assets.keys() {
            state
                .last_snapshot_days
                .entry(identity.clone())
                .or_insert(from);
        }
    }
    let mut daily_net_flows: Vec<(Date, Dezimal)> = Vec::new();
    let mut points: Vec<GainsTimelinePoint> = Vec::new();

    let mut day = grid_start;
    while day <= grid_end {
        let mut changed_holders: IndexSet<String> = IndexSet::new();
        let mut replay_handover: HashSet<Identity> = HashSet::new();
        let mut replay_touched_today = false;
        let mut observed_today: HashMap<Identity, Date> = HashMap::new();
        if let Some(day_snapshots) = snapshots_by_day.get(&day) {
            let mut ordered = day_snapshots.clone();
            ordered.sort_by_key(|snapshot| snapshot.moment);
            for snapshot in ordered {
                let mut holder_assets = Valuations::new();
                let previous_holder_assets = state
                    .current
                    .get(&snapshot.holder)
                    .cloned()
                    .unwrap_or_default();
                for valuation in &snapshot.valuations {
                    if !valuation_matches(valuation, filters) {
                        continue;
                    }
                    let identity = Identity::of_valuation(&snapshot.holder, valuation);
                    observed_today.insert(identity.clone(), snapshot.moment.date);
                    if let Some(replay_identity) = replay_by_key.get(&identity.key())
                        && !state.replay_ended.contains(replay_identity)
                    {
                        state.replay_ended.insert(replay_identity.clone());
                        replay_handover.insert(identity.clone());
                        state.unreconciled.shift_remove(replay_identity);
                    }
                    let mut retained =
                        retain_fixed_income_terms(previous_holder_assets.get(&identity), valuation);
                    if !previous_holder_assets.contains_key(&identity)
                        && let Some(carried) = fund_transfer_costs.get(&identity.key())
                    {
                        retained.cost_basis = Some(*carried);
                    }
                    holder_assets.insert(identity, Rc::new(retained));
                }
                state.current.insert(snapshot.holder.clone(), holder_assets);
                if let Some(deleted) = snapshot.holder_deleted_at {
                    state.deleted_at.insert(snapshot.holder.clone(), deleted);
                }
                changed_holders.insert(snapshot.holder.clone());
            }
        }
        for (holder, deleted) in &state.deleted_at {
            if day >= *deleted
                && let Some(assets) = state.current.get_mut(holder)
                && !assets.is_empty()
            {
                assets.clear();
                changed_holders.insert(holder.clone());
            }
        }

        let mut period_flows = Values::new();
        while let Some(id) = flows.get(flow_index).copied() {
            let flow = engine.flow(id)?.clone();
            if flow.moment.date > day {
                break;
            }
            let identity = Identity::of_flow(&flow);
            let replay_identity = replay_by_key.get(&identity.key()).cloned();
            let replay_active = replay_identity.as_ref().is_some_and(|replay| {
                !state.replay_ended.contains(replay)
                    && replay_windows.get(replay).is_some_and(|window| {
                        window.0 <= flow.moment.date && flow.moment.date <= window.1
                    })
            });
            if replay_active && let Some(replay_identity) = &replay_identity {
                if flow.transaction_type == Some(TxType::Split) {
                    engine.apply_split_cash_in_lieu(
                        &mut state.replay_positions,
                        id,
                        replay_identity,
                    )?;
                } else if !unvalued_in.contains(&id) {
                    let removed = engine.carry_replay_transfer_book(
                        &mut state.replay_positions,
                        &replay_by_key,
                        &transfer_pairs,
                        &incoming_by_outgoing,
                        &mut state.carried_books,
                        id,
                        replay_identity,
                        Some(&mut state.orphan_sells),
                    )?;
                    if unvalued_out.contains(&id)
                        && let Some(removed) = removed.filter(|removed| *removed > 0)
                        && let Some(stored) = engine.flows.get_mut(id)
                    {
                        // no price to mark the move, so it leaves at book
                        stored.amount = removed;
                    }
                }
                replay_touched_today = true;
            }
            let flow = engine.flow(id)?.clone();
            if is_fixed_income(flow.product_type) {
                state
                    .pending_fixed_income
                    .entry(identity.clone())
                    .or_default()
                    .push(id);
            } else if internal_transfers.contains(&id) {
                if !replay_active && flow.quantity.is_some() {
                    // the amount nets against its pair, but the quantity still
                    // has to reconcile the position once the snapshot catches up
                    let snapshot_day = state
                        .last_snapshot_days
                        .get(&identity)
                        .copied()
                        .unwrap_or(day);
                    engine.defer_market_flow(
                        &mut state.pending_market,
                        &mut state.pending_anchors,
                        &identity,
                        id,
                        &previous_assets,
                        snapshot_day,
                    )?;
                }
            } else if !replay_active && requires_market_position_observation(&flow) {
                let snapshot_day = state
                    .last_snapshot_days
                    .get(&identity)
                    .copied()
                    .unwrap_or(day);
                engine.defer_market_flow(
                    &mut state.pending_market,
                    &mut state.pending_anchors,
                    &identity,
                    id,
                    &previous_assets,
                    snapshot_day,
                )?;
            } else {
                engine.record_flow(
                    id,
                    &identity,
                    &mut period_flows,
                    &mut state.contributions,
                    &mut state.unreconciled,
                    &mut state.provenance,
                    Some(&state.orphan_sells),
                    Some(&orphan_income),
                )?;
            }
            if is_inflow(flow.transaction_type) {
                state.transfer_exit_sources.shift_remove(&identity);
                state.suppressed_sources.remove(&identity);
                state.transfer_out_quantities.shift_remove(&identity);
            }
            if flow
                .transaction_type
                .is_some_and(|tx| TRANSFER_OUT_TYPES.contains(&tx))
            {
                if Engine::is_full_transfer_exit(
                    &flow,
                    previous_assets.get(&identity).map(Rc::as_ref),
                    &mut state.transfer_out_quantities,
                    &identity,
                )? {
                    state.transfer_exit_sources.insert(identity.clone());
                }
            } else if flow
                .transaction_type
                .is_some_and(|tx| TRANSFER_IN_TYPES.contains(&tx))
                && let Some(outgoing) = transfer_pairs.get(&id)
                && let Some(quantity) = flow.quantity
            {
                let target_quantity = previous_assets
                    .get(&identity)
                    .and_then(|previous| previous.quantity)
                    .unwrap_or(Dezimal::ZERO);
                state.transfer_transitions.push(TransferTransition {
                    source: Identity::of_flow(engine.flow(*outgoing)?),
                    target: identity.clone(),
                    target_required_quantity: v(target_quantity + quantity)?,
                    resolved: false,
                });
                state.internal_transfer_targets.insert(identity.key());
            }
            flow_index += 1;
        }

        let mut settlement_identities: IndexSet<Identity> = IndexSet::new();
        while let Some(settlement) = settlements.get(settlement_index).copied() {
            if settlement.moment.date > day {
                break;
            }
            let identity = Identity {
                holder: settlement.holder.as_str().into(),
                product_type: settlement.product_type,
                asset_key: settlement.asset_key.as_str().into(),
                currency: settlement.currency.as_str().into(),
                portfolio: "".into(),
                equity: "".into(),
                wallet: "".into(),
            };
            match engine.convert(neg(settlement.net_proceeds)?, &settlement.currency)? {
                Some(converted) => {
                    add_to(&mut period_flows, identity.clone(), converted)?;
                    add_to(&mut state.contributions, identity.clone(), converted)?;
                    state.provenance.insert(GainsFlowProvenance::Settlement);
                }
                None => {
                    state.provenance.insert(GainsFlowProvenance::Unknown);
                }
            }
            if let Some(assets) = state.current.get_mut(&settlement.holder) {
                assets.shift_remove(&identity);
            }
            settlement_identities.insert(identity);
            settlement_index += 1;
        }

        let mut current_assets = flatten(&state.current);
        if !settlement_identities.is_empty() {
            let settled_keys: HashSet<Key> =
                settlement_identities.iter().map(Identity::key).collect();
            let mut settled_replay = Vec::new();
            for (identity, position) in &state.replay_positions {
                if !state.replay_ended.contains(identity) && settled_keys.contains(&identity.key())
                {
                    state.replay_ended.insert(identity.clone());
                    if position.book_value > 0
                        && let Some(value) =
                            engine.convert(position.book_value, &identity.currency)?
                    {
                        add_to(&mut period_flows, identity.clone(), neg(value)?)?;
                        add_to(&mut state.contributions, identity.clone(), neg(value)?)?;
                        state.provenance.insert(GainsFlowProvenance::Settlement);
                    }
                    settled_replay.push(identity.clone());
                }
            }
            for identity in settled_replay {
                state.replay_positions.shift_remove(&identity);
            }
        }
        let current_keys: HashSet<Key> = current_assets.keys().map(Identity::key).collect();
        let mut by_key: HashMap<Key, Vec<Identity>> = HashMap::new();
        for identity in current_assets.keys() {
            by_key
                .entry(identity.key())
                .or_default()
                .push(identity.clone());
        }
        let mut day_estimated = false;
        for (identity, position) in &state.replay_positions {
            if state.replay_ended.contains(identity) {
                continue;
            }
            let window = replay_windows.get(identity);
            let (_, in_flight_value) = position.in_flight_at(day)?;
            if position.book_value <= 0
                && in_flight_value <= 0
                && window.is_none_or(|window| day > window.2)
            {
                continue;
            }
            // `_snapshot_identity_for_replay`
            let snapshot_identity = if current_assets.contains_key(identity) {
                Some(identity.clone())
            } else {
                match by_key.get(&identity.key()) {
                    Some(found) if found.len() == 1 => found.first().cloned(),
                    _ => None,
                }
            };
            if let Some(snapshot_identity) = snapshot_identity {
                let snapshot_day = observed_today
                    .get(&snapshot_identity)
                    .or_else(|| state.last_snapshot_days.get(&snapshot_identity))
                    .copied()
                    .unwrap_or(day);
                if let Some(snapshot) = current_assets.get(&snapshot_identity).cloned()
                    && let Some(overlaid) = engine.overlay_replay_on_snapshot(
                        &snapshot,
                        position,
                        day,
                        history,
                        snapshot_day,
                    )?
                {
                    current_assets.insert(snapshot_identity, Rc::new(overlaid));
                }
                continue;
            }
            if current_keys.contains(&identity.key()) {
                continue;
            }
            if position.book_value > 0
                && position.quantity.is_none_or(|quantity| quantity > 0)
                && !Engine::has_replay_price(identity, position, day, history)
            {
                day_estimated = true;
            }
            current_assets.insert(
                identity.clone(),
                Rc::new(engine.replay_valuation(identity, position, day, history)?),
            );
            by_key
                .entry(identity.key())
                .or_default()
                .push(identity.clone());
        }
        let pending_transfer_targets: HashSet<Identity> = state
            .transfer_transitions
            .iter()
            .filter(|transition| !transition.resolved)
            .map(|transition| transition.target.clone())
            .collect();
        // `_resolve_transfer_transitions`
        let mut newly_suppressed: IndexSet<Identity> = IndexSet::new();
        let mut resolved_targets: HashSet<Identity> = HashSet::new();
        for transition in &mut state.transfer_transitions {
            if transition.resolved {
                continue;
            }
            if let Some(target) = current_assets.get(&transition.target)
                && let Some(quantity) = target.quantity
                && quantity >= transition.target_required_quantity
            {
                transition.resolved = true;
                if state.transfer_exit_sources.contains(&transition.source) {
                    newly_suppressed.insert(transition.source.clone());
                }
                resolved_targets.insert(transition.target.clone());
            }
        }
        for identity in &newly_suppressed {
            state.suppressed_sources.insert(identity.clone());
            // the stale source is gone for good, so its legs can never be
            // observed and must not hold the series back
            state.pending_market.shift_remove(identity);
            state.pending_anchors.shift_remove(identity);
        }
        current_assets.retain(|identity, _| !state.suppressed_sources.contains(identity));
        for (identity, valuation) in &current_assets {
            if is_fixed_income(valuation.product_type) {
                state.observed_fixed_income.insert(identity.clone());
            }
        }
        let recorded_fixed_income = engine.record_ready_fixed_income_flows(
            &mut state.pending_fixed_income,
            &current_assets,
            &mut period_flows,
            &mut state.contributions,
            &mut state.unreconciled,
            &previous_assets,
            &state.observed_fixed_income,
            &mut state.provenance,
        )?;
        for id in recorded_fixed_income {
            let flow = engine.flow(id)?;
            if flow.transaction_type == Some(TxType::Interest) {
                state
                    .recognized_interest
                    .entry(Identity::of_flow(flow))
                    .or_default()
                    .insert(flow.moment.date);
            }
        }
        let mut current_values = Values::new();
        for (identity, valuation) in &current_assets {
            if let Some(value) = engine.valuation_value(
                identity,
                valuation,
                day,
                &known_interest,
                &state.recognized_interest,
                historic,
            )? {
                current_values.insert(identity.clone(), value);
            }
        }
        let mut current_costs = Values::new();
        for (identity, valuation) in &current_assets {
            if let Some(cost) = valuation.cost_basis
                && let Some(converted) = engine.convert(cost, &valuation.currency)?
            {
                current_costs.insert(identity.clone(), converted);
            }
        }

        let mut changed: IndexSet<Identity> = settlement_identities.clone();
        for holder in &changed_holders {
            changed.extend(
                previous_assets
                    .keys()
                    .filter(|identity| *identity.holder == **holder)
                    .cloned(),
            );
            changed.extend(
                current_assets
                    .keys()
                    .filter(|identity| *identity.holder == **holder)
                    .cloned(),
            );
        }
        let mut reconciliation: HashSet<Identity> =
            state.transfer_exit_sources.iter().cloned().collect();
        reconciliation.extend(pending_transfer_targets.iter().cloned());
        reconciliation.extend(resolved_targets.iter().cloned());
        reconciliation.extend(newly_suppressed.iter().cloned());
        let mut observed: IndexSet<Identity> = changed.clone();
        observed.extend(reconciliation.iter().cloned());
        changed.retain(|identity| !reconciliation.contains(identity));
        let replay_keys: HashSet<Key> = replay_handover.iter().map(Identity::key).collect();
        engine.record_observed_market_flows(
            &mut state.pending_market,
            &mut state.pending_anchors,
            day,
            &observed,
            &previous_assets,
            &current_assets,
            &mut period_flows,
            &mut state.contributions,
            &mut state.unreconciled,
            &mut state.provenance,
            &replay_keys,
            &internal_transfers,
            &snapshots_by_day,
        )?;
        // only trades still settling can explain a snapshot that did not move
        let settled_before = shift(day, -INFLOW_SETTLE_DAYS)?;
        let mut in_flight: HashSet<&Identity> = HashSet::new();
        for (identity, pending) in &state.pending_market {
            let mut settling = false;
            for id in pending {
                if engine.flow(*id)?.moment.date > settled_before {
                    settling = true;
                    break;
                }
            }
            if settling {
                in_flight.insert(identity);
            }
        }
        let unobserved: HashSet<&Identity> = changed
            .iter()
            .filter(|identity| {
                in_flight.contains(identity)
                    && !market_position_change_is_observed(
                        previous_assets.get(*identity).map(Rc::as_ref),
                        current_assets.get(*identity).map(Rc::as_ref),
                    )
            })
            .collect();
        let only_unobserved_changes = !in_flight.is_empty()
            && !changed_holders.is_empty()
            && changed.iter().all(|identity| unobserved.contains(identity));
        for identity in &reconciliation {
            state.unreconciled.shift_remove(identity);
        }

        // `prior_keyed`: the previous value of each asset, or of the last earlier
        // asset with the same key where the current asset is new under it.
        let mut previous_by_key: HashMap<Key, Dezimal> = HashMap::new();
        for (identity, value) in &previous_asset_values {
            previous_by_key.insert(identity.key(), *value);
        }
        let prior_value = |identity: &Identity| -> Dezimal {
            if current_values.contains_key(identity)
                && let Some(value) = previous_by_key.get(&identity.key())
            {
                return *value;
            }
            previous_asset_values
                .get(identity)
                .copied()
                .unwrap_or(Dezimal::ZERO)
        };
        for identity in &changed {
            if replay_handover.contains(identity) {
                let replay_identity = replay_by_key.get(&identity.key()).cloned();
                let replay_book = replay_identity
                    .as_ref()
                    .and_then(|replay| state.replay_positions.get(replay))
                    .map(|position| position.book_value);
                let current_valuation = current_assets.get(identity);
                let identity_key = identity.key();
                if let (Some(replay_book), Some(replay_identity), Some(current_valuation)) =
                    (replay_book, replay_identity.as_ref(), current_valuation)
                    && replay_book > 0
                    && let Some(cost) = current_valuation.cost_basis
                    && !state.internal_transfer_targets.contains(&identity_key)
                {
                    let stored_cost = engine.convert(cost, &current_valuation.currency)?;
                    // the replayed book is native, the stored cost is converted
                    let replay_book = engine.convert(replay_book, &replay_identity.currency)?;
                    let mut recorded = *state
                        .contributions
                        .entry(identity.clone())
                        .or_insert(Dezimal::ZERO);
                    if replay_identity != identity {
                        let other = *state
                            .contributions
                            .entry(replay_identity.clone())
                            .or_insert(Dezimal::ZERO);
                        recorded = v(recorded + other)?;
                    }
                    let (target, reference) = if seeded_opening_keys.contains(&identity_key) {
                        // the seeded cost is already priced into the opening value,
                        // so only the cost added inside the range is a contribution
                        let target = match (stored_cost, opening_costs.get(&identity_key)) {
                            (Some(stored), Some(opening)) => Some(v(stored - *opening)?),
                            _ => None,
                        };
                        (target, Some(recorded))
                    } else {
                        (stored_cost, replay_book)
                    };
                    if let (Some(target), Some(reference)) = (target, reference)
                        && target != reference
                    {
                        let correction = v(target - reference)?;
                        add_to(&mut period_flows, identity.clone(), correction)?;
                        add_to(&mut state.contributions, identity.clone(), correction)?;
                        state
                            .provenance
                            .insert(GainsFlowProvenance::NetContributionFallback);
                    }
                }
                state.unreconciled.shift_remove(identity);
                continue;
            }
            let identity_key = identity.key();
            if fund_transfer_sources.contains(&identity_key)
                || fund_transfer_costs.contains_key(&identity_key)
            {
                state.unreconciled.shift_remove(identity);
                continue;
            }
            if let Some(replay_identity) = replay_by_key.get(&identity_key)
                && !state.replay_ended.contains(replay_identity)
                && state.replay_positions.contains_key(replay_identity)
            {
                // replay already applied these flows to the book, so a
                // snapshot elsewhere in the holder must not re-infer them
                state.unreconciled.shift_remove(identity);
                continue;
            }
            let previous = previous_assets.get(identity).cloned();
            let current_valuation = current_assets.get(identity).cloned();
            let current_value = current_values
                .get(identity)
                .copied()
                .unwrap_or(Dezimal::ZERO);
            let prior = prior_value(identity);
            let unreconciled = state
                .unreconciled
                .get(identity)
                .cloned()
                .unwrap_or_default();
            let previous_day = state.last_snapshot_days.get(identity).copied();
            let has_settlement = settlement_identities.contains(identity);
            let (mut inferred, mut inferred_provenance) = engine.inferred_flow(
                identity,
                previous.as_deref(),
                current_valuation.as_deref(),
                current_value,
                prior,
                &unreconciled,
                has_settlement,
                previous_day,
                day,
            )?;
            if let (Some(inferred_value), Some(previous), Some(current_valuation)) =
                (inferred, previous.as_ref(), current_valuation.as_ref())
                && inferred_provenance == Some(GainsFlowProvenance::QuantityResidual)
                && let Some(pending) = state
                    .pending_market
                    .get(identity)
                    .filter(|pending| !pending.is_empty())
                    .cloned()
                && let (Some(previous_quantity), Some(current_quantity)) =
                    (previous.quantity, current_valuation.quantity)
            {
                let unit = unit_value(current_quantity, current_value, previous_quantity, prior)?;
                let found = engine.pending_residual_match(
                    &pending,
                    inferred_value,
                    unit,
                    day,
                    previous,
                    current_valuation,
                    previous_day,
                )?;
                if let Some((original, fraction)) = found {
                    let matched = engine.proportional_flow(original, fraction)?;
                    engine.record_flow(
                        matched,
                        identity,
                        &mut period_flows,
                        &mut state.contributions,
                        &mut state.unreconciled,
                        &mut state.provenance,
                        None,
                        None,
                    )?;
                    let mut left = pending.clone();
                    if fraction < 1 {
                        let remainder =
                            engine.proportional_flow(original, v(Dezimal::ONE - fraction)?)?;
                        for id in &mut left {
                            if *id == original {
                                *id = remainder;
                            }
                        }
                    } else {
                        left.retain(|id| *id != original);
                    }
                    if left.is_empty() {
                        state.pending_market.shift_remove(identity);
                        state.pending_anchors.shift_remove(identity);
                    } else {
                        state.pending_market.insert(identity.clone(), left);
                        let anchor = state.pending_anchors.get(identity).copied().flatten();
                        let matched_flow = engine.flow(matched)?;
                        let quantity = engine
                            .adjusted_quantity(matched_flow, signed_flow_quantity(matched_flow))?;
                        if let (Some(anchor), Some(quantity)) = (anchor, quantity) {
                            state
                                .pending_anchors
                                .insert(identity.clone(), Some(v(anchor + quantity)?));
                        }
                    }
                    state
                        .provenance
                        .insert(GainsFlowProvenance::QuantityResidual);
                    let unreconciled = state
                        .unreconciled
                        .get(identity)
                        .cloned()
                        .unwrap_or_default();
                    (inferred, inferred_provenance) = engine.inferred_flow(
                        identity,
                        Some(previous),
                        Some(current_valuation),
                        current_value,
                        prior,
                        &unreconciled,
                        has_settlement,
                        previous_day,
                        day,
                    )?;
                }
            }
            if let Some(inferred) = inferred {
                add_to(&mut period_flows, identity.clone(), inferred)?;
                add_to(&mut state.contributions, identity.clone(), inferred)?;
                if let Some(provenance) = inferred_provenance {
                    state.provenance.insert(provenance);
                }
            }
            state.unreconciled.shift_remove(identity);
        }

        for (identity, value) in &period_flows {
            add_to(&mut state.pending_period, identity.clone(), *value)?;
        }
        let day_flow = sum(period_flows.values())?;
        if day_flow != 0 {
            daily_net_flows.push((day, day_flow));
        }
        let replay_window_open = replay_windows.iter().any(|(identity, window)| {
            window.0 <= day && day <= window.2 && !state.replay_ended.contains(identity)
        });
        let unobserved_inflow = has_unobserved_inflow(
            &engine.flows,
            &state.unreconciled,
            &state.pending_fixed_income,
            None,
        );
        let inflight_inflow = has_unobserved_inflow(
            &engine.flows,
            &state.unreconciled,
            &state.pending_fixed_income,
            Some(settled_before),
        );
        let should_emit = !only_unobserved_changes
            && (!current_values.is_empty()
                || !settlement_identities.is_empty()
                || replay_touched_today
                || replay_window_open
                // hold the series flat while nothing is invested, unless money is
                // in flight to a position we haven't seen in a snapshot yet
                || (!points.is_empty() && !inflight_inflow)
                || (!previous_asset_values.is_empty() && !changed.is_empty() && !unobserved_inflow));
        state.last_snapshot_days.extend(observed_today);
        if !should_emit {
            previous_assets = current_assets;
            previous_asset_values = current_values;
            day = shift(day, 1)?;
            continue;
        }

        let bucket_values = sum_by_type(&current_values)?;
        let bucket_costs = sum_by_type(&current_costs)?;
        let bucket_flows = sum_by_type(&state.pending_period)?;
        let bucket_contributions = sum_by_type(&state.contributions)?;
        let mut product_types: Vec<ProductType> = bucket_values
            .keys()
            .chain(bucket_costs.keys())
            .chain(bucket_flows.keys())
            .chain(bucket_contributions.keys())
            .chain(previous_values.keys())
            .copied()
            .collect();
        product_types.sort_by_key(|product_type| product_type.as_str());
        product_types.dedup();
        let mut breakdown = IndexMap::new();
        for product_type in product_types {
            let value = bucket_values
                .get(&product_type)
                .copied()
                .unwrap_or(Dezimal::ZERO);
            let previous = *previous_values.entry(product_type).or_insert(Dezimal::ZERO);
            let period_flow = bucket_flows
                .get(&product_type)
                .copied()
                .unwrap_or(Dezimal::ZERO);
            let period = period_return(value, period_flow, previous)?;
            let index = indices.entry(product_type).or_insert(Dezimal::from(100));
            *index = v(*index * (Dezimal::ONE + period))?;
            let index = *index;
            let net_flows = bucket_contributions
                .get(&product_type)
                .copied()
                .unwrap_or(Dezimal::ZERO);
            let gain = if range_from.is_some() {
                v(value
                    - opening_by_type
                        .get(&product_type)
                        .copied()
                        .unwrap_or(Dezimal::ZERO)
                    - net_flows)?
            } else {
                v(value - net_flows)?
            };
            breakdown.insert(
                product_type.as_str().to_owned(),
                GainsMetrics {
                    value,
                    cost_basis: bucket_costs
                        .get(&product_type)
                        .copied()
                        .unwrap_or(Dezimal::ZERO),
                    net_contributions: net_flows,
                    gain: Some(gain),
                    period_return: Some(period),
                    index: Some(index),
                },
            );
            previous_values.insert(product_type, value);
        }
        let total_value = sum(bucket_values.values())?;
        let total_cost = sum(bucket_costs.values())?;
        let total_flow = sum(bucket_flows.values())?;
        let total_contributions = sum(bucket_contributions.values())?;
        let total_return = period_return(total_value, total_flow, previous_total)?;
        total_index = v(total_index * (Dezimal::ONE + total_return))?;
        let total_gain = if range_from.is_some() {
            v(total_value - opening_total - total_contributions)?
        } else {
            v(total_value - total_contributions)?
        };
        points.push(GainsTimelinePoint {
            date: day,
            metrics: GainsMetrics {
                value: total_value,
                cost_basis: total_cost,
                net_contributions: total_contributions,
                gain: Some(total_gain),
                period_return: Some(total_return),
                index: Some(total_index),
            },
            breakdown,
            estimated: day_estimated,
        });
        previous_total = total_value;
        previous_assets = current_assets;
        previous_asset_values = current_values;
        state.pending_period.clear();
        day = shift(day, 1)?;
    }

    let stale_before = back_within_calendar(upper, INFLOW_SETTLE_DAYS)?;
    let mut stale = false;
    for id in state.pending_market.values().flatten() {
        let flow = engine.flow(*id)?;
        if is_buy_or_sell(flow.transaction_type) && flow.moment.date <= stale_before {
            stale = true;
        }
    }
    for id in flows.iter().skip(flow_index) {
        let flow = engine.flow(*id)?;
        if is_buy_or_sell(flow.transaction_type)
            && requires_market_position_observation(flow)
            && !internal_transfers.contains(id)
            && flow.moment.date <= stale_before
        {
            stale = true;
        }
    }
    if stale {
        state.provenance.insert(GainsFlowProvenance::Unknown);
    }
    let (quality, mut warnings) = hybrid_quality(&state.provenance);
    if !state.orphan_sells.is_empty() {
        warnings.push(GainsWarning::OrphanSells);
    }
    let mut xirr_value = None;
    let mut annualized = None;
    let mut reasons = Vec::new();
    if points.len() >= 2 {
        if state.provenance.contains(&GainsFlowProvenance::Unknown) {
            reasons.push(GainsNotApplicableReason::IrrUnvaluedFlows);
        } else {
            if let (Some(first), Some(last)) = (points.first(), points.last()) {
                xirr_value = xirr(
                    (first.date, first.metrics.value),
                    &daily_net_flows,
                    (last.date, last.metrics.value),
                )
                .map_err(|error| Halt::Python(error.reason()))?;
                annualized = annualized_xirr(xirr_value, days_between(last.date, first.date))
                    .map_err(|error| Halt::Python(error.reason()))?;
            }
        }
    }
    Ok(GainsTimeline {
        points,
        quality,
        xirr: xirr_value,
        annualized_xirr: annualized,
        opening_value: range_from.map(|_| opening_total),
        warnings,
        not_applicable_reasons: reasons,
        ..GainsTimeline::new(query.base_currency.clone())
    })
}

/// `GetGainsTimeline`.
#[derive(Debug, Clone, Copy)]
pub struct GetGainsTimeline<'a> {
    port: &'a dyn GainsTimelinePort,
    entities: &'a dyn EntityPort,
    market: &'a dyn MarketData,
    rates: Option<&'a ExchangeRateTable>,
    clock: &'a dyn Clock,
}

impl<'a> GetGainsTimeline<'a> {
    pub fn new(
        port: &'a dyn GainsTimelinePort,
        entities: &'a dyn EntityPort,
        market: &'a dyn MarketData,
        rates: Option<&'a ExchangeRateTable>,
        clock: &'a dyn Clock,
    ) -> Self {
        GetGainsTimeline {
            port,
            entities,
            market,
            rates,
            clock,
        }
    }

    /// `execute`. Python keeps computed timelines in memory for an hour, valid
    /// while the data version stays the same; Rust computes each request anew.
    pub fn execute(&self, query: &GainsTimelineQuery) -> Result<GainsTimeline, ReadError> {
        let entity_ids = self.resolve_entity_ids(query)?;
        if entity_ids.is_empty() {
            return Ok(empty(query));
        }
        let today = self.clock.today();
        let inputs = if query.calculation_mode == GainsCalculationMode::Snapshots {
            GainsInputs {
                snapshots: self
                    .port
                    .get_asset_snapshots(&query.assets, &entity_ids, None)?,
                ..GainsInputs::default()
            }
        } else {
            let snapshot_from = match query.from_date {
                Some(from) => Some(back_within_calendar(from, INFLOW_SETTLE_DAYS)?),
                None => None,
            };
            GainsInputs {
                snapshots: self.port.get_asset_snapshots(
                    &query.assets,
                    &entity_ids,
                    snapshot_from,
                )?,
                flows: self.port.get_flows(&query.assets, &entity_ids)?,
                settlements: self.port.get_settlements(&query.assets, &entity_ids)?,
                split_ratios: self.port.get_split_ratios(&query.assets)?,
            }
        };
        calculate(query, inputs, self.market, self.rates, today)
    }

    /// `_resolve_entity_ids`: the requested or all entities, without the disabled
    /// ones, as sorted `str(UUID)`.
    fn resolve_entity_ids(&self, query: &GainsTimelineQuery) -> Result<Vec<String>, ReadError> {
        let disabled: HashSet<String> = self
            .entities
            .get_disabled_entities()?
            .into_iter()
            .map(|id| id.to_string())
            .collect();
        let ids: Vec<String> = match &query.entities {
            Some(entities) => entities.iter().map(Uuid::to_string).collect(),
            None => self
                .entities
                .get_all()?
                .into_iter()
                .filter_map(|entity| entity.id.map(|id| id.to_string()))
                .collect(),
        };
        let mut ids: Vec<String> = ids
            .into_iter()
            .filter(|id| !disabled.contains(id))
            .collect();
        ids.sort();
        ids.dedup();
        Ok(ids)
    }
}
