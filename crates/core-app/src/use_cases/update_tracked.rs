// SPDX-License-Identifier: AGPL-3.0-only

//! Ports of `ferrofolio/application/use_cases/update_tracked_quotes.py` and
//! `update_tracked_loans.py`: the manual positions that track a quote (stocks,
//! ETFs, mutual funds), a crypto price or a loan schedule are revalued and saved
//! as new snapshots, at most once every eight (quotes) or eighteen hours (loans).
//!
//! Python refreshes each position in a transaction of its own and logs and skips
//! a position that fails; here a position whose refresh fails before it writes is
//! skipped the same way, and a failing write passes the whole request on.

use std::collections::{BTreeSet, HashMap};

use core_domain::Uuid;
use core_domain::commodity::to_troy_ounces;
use core_domain::crypto::crypto_rate_key;
use core_domain::datetime::DateTime;
use core_domain::dezimal::Dezimal;
use core_domain::entity::Feature;
use core_domain::exception::CalculationError;
use core_domain::exchange_rate::ExchangeRates;
use core_domain::fetch_record::DataSource;
use core_domain::global_position::{
    EquityType, FundType, GlobalPosition, InterestType, ManualEntryData, ManualPositionData,
    PositionQueryRequest, ProductPosition, ProductType,
};
use core_domain::instrument::{InstrumentDataRequest, InstrumentType};
use core_domain::loan_calculator::LoanCalculationParams;
use core_domain::native_entities::COMMODITIES;

use crate::ports::TrackedUpdatesStore;
use crate::ports::market::PositionMarket;
use crate::services::manual_imports::new_id;
use crate::services::position_snapshot::ManualPositionSnapshotWriter;
use crate::use_cases::Refusal;

const QUOTES_KEY: &str = "TRACKED_QUOTES";
const LOANS_KEY: &str = "TRACKED_LOANS";
const HOUR_MICROS: i128 = 3_600_000_000;

/// `UpdateTrackedResult`, with whether a snapshot was written.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrackedResult {
    pub had_tracked: bool,
    /// The changed entities in the order of Python's `list(set)`.
    pub changed_entities: Vec<Uuid>,
    pub throttled: bool,
    /// Whether positions were written, which records a change of the data; the
    /// throttle alone does not (`tx(skip_last_update=True)`).
    pub wrote: bool,
}

/// The ports of both use cases.
#[derive(Debug, Clone, Copy)]
pub struct UpdateTracked<'a> {
    pub throttle: &'a dyn TrackedUpdatesStore,
    pub manual_data: &'a dyn crate::ports::ManualPositionDataStore,
    pub market: &'a dyn PositionMarket,
    pub snapshots: ManualPositionSnapshotWriter<'a>,
}

/// A position's refresh failed as Python's would, which it logs and skips.
struct Skip;

impl From<core_domain::dezimal::ArithmeticError> for Skip {
    fn from(_: core_domain::dezimal::ArithmeticError) -> Self {
        Skip
    }
}

/// `round(value, places)`.
fn round(value: core_domain::dezimal::Checked, places: u32) -> Result<Dezimal, Skip> {
    Ok(value.value()?.round(places)?)
}

impl UpdateTracked<'_> {
    /// The throttle: `None` when the update ran within `hours`, else it is
    /// recorded at `now`.
    fn throttled(&self, key: &str, hours: i128, now: &DateTime) -> Result<bool, Refusal> {
        if let Some(last) = self.throttle.get_last_executed(key)? {
            // `now - last_executed`: Python cannot subtract a naive time.
            if !last.is_aware() {
                return Err(Refusal::PassOn(
                    "a naive time of the last update".to_owned(),
                ));
            }
            let elapsed = match (now.timestamp_micros(), last.timestamp_micros()) {
                (Some(now), Some(last)) => now - last,
                _ => return Err(Refusal::PassOn("a time beyond the calendar".to_owned())),
            };
            if elapsed < hours * HOUR_MICROS {
                return Ok(true);
            }
        }
        let ids = self.snapshots.ports().ids;
        self.throttle.update_last_executed(key, now, new_id(ids)?)?;
        Ok(false)
    }

    /// Writes the refreshed position as a new manual snapshot.
    fn write_snapshot(
        &self,
        mut position: GlobalPosition,
        compute_loan_refs: bool,
        now: &DateTime,
    ) -> Result<Uuid, Refusal> {
        let ids = self.snapshots.ports().ids;
        position.id = new_id(ids)?;
        position.date = Some(*now);
        position.source = DataSource::Manual;
        let entity = position.entity.clone();
        let entity_id = entity
            .id
            .ok_or_else(|| Refusal::PassOn("an entity without an id".to_owned()))?;
        self.snapshots.write(&entity, position, compute_loan_refs)?;
        Ok(entity_id)
    }

    /// `UpdateTrackedQuotesImpl.execute`.
    pub fn quotes(&self, now: &DateTime) -> Result<TrackedResult, Refusal> {
        if self.throttled(QUOTES_KEY, 8, now)? {
            return Ok(TrackedResult {
                throttled: true,
                ..TrackedResult::default()
            });
        }
        let ports = self.snapshots.ports();
        let trackable = self.manual_data.get_trackable()?;
        // `grouped`: the positions in the order of their first entry.
        let mut grouped: indexmap::IndexMap<Uuid, Vec<ManualPositionData>> =
            indexmap::IndexMap::new();
        for data in trackable {
            grouped
                .entry(data.global_position_id)
                .or_default()
                .push(data);
        }
        // `_get_manual_crypto_position_ids`.
        let records = ports.imports.get_last_manual_import_records()?;
        let candidates: BTreeSet<Uuid> = records
            .iter()
            .filter(|record| record.feature == Some(Feature::Position))
            .filter_map(|record| record.global_position_id)
            .collect();
        let candidates: Vec<Uuid> = candidates.into_iter().collect();
        let crypto_ids = ports
            .positions
            .get_manual_crypto_position_ids(&candidates)?;
        // `_get_commodities_position`.
        let commodities = ports
            .positions
            .get_last_grouped_by_entity(&PositionQueryRequest {
                entities: Some(vec![COMMODITIES.id]),
                products: Some(vec![ProductType::Commodity]),
                real: Some(true),
                ..PositionQueryRequest::default()
            })?
            .into_values()
            .next();
        let has_commodities = matches!(
            commodities.as_ref().and_then(|position| position.products.get(&ProductType::Commodity)),
            Some(ProductPosition::Commodities(container)) if !container.entries.is_empty()
        );
        if grouped.is_empty() && crypto_ids.is_empty() && !has_commodities {
            return Ok(TrackedResult::default());
        }
        let fiat = if grouped.is_empty() {
            None
        } else {
            Some(self.market.fiat_matrix().map_err(|error| {
                Refusal::PassOn(format!("exchange rates Python fetches itself ({error})"))
            })?)
        };
        let stored =
            (!crypto_ids.is_empty() || has_commodities).then(|| self.market.stored_rates());

        // `set(grouped.keys()) | crypto_position_ids`, in CPython's set order.
        let mut union: Vec<Uuid> =
            core_domain::cashflow::python_set_order(&grouped.keys().copied().collect::<Vec<_>>());
        union.extend(crypto_ids.iter().copied());
        let refresh_ids = core_domain::cashflow::python_set_order(&union);

        let mut changed: Vec<Uuid> = Vec::new();
        let mut wrote = false;
        for gp_id in refresh_ids {
            let entries = grouped.get(&gp_id).cloned().unwrap_or_default();
            let is_crypto = crypto_ids.contains(&gp_id);
            let Some(mut position) = ports.positions.get_by_id(gp_id)? else {
                continue;
            };
            let mut count = 0;
            if !entries.is_empty() {
                match self.apply_quotes(&mut position, &entries, fiat.as_ref()) {
                    Ok(changed_entries) => count += changed_entries,
                    Err(Skip) => continue,
                }
            }
            if is_crypto && let Some(rates) = stored.as_deref() {
                match apply_crypto(&mut position, rates) {
                    Ok(changed_entries) => count += changed_entries,
                    Err(Skip) => continue,
                }
            }
            if count == 0 {
                continue;
            }
            changed.push(self.write_snapshot(position, true, now)?);
            wrote = true;
        }

        if has_commodities
            && let (Some(position), Some(rates)) = (commodities, stored.as_deref())
            && let Ok(Some(entity_id)) = self.refresh_commodities(position, rates, now)
        {
            changed.push(entity_id);
            wrote = true;
        }
        Ok(TrackedResult {
            had_tracked: true,
            changed_entities: core_domain::cashflow::python_set_order(&changed),
            throttled: false,
            wrote,
        })
    }

    /// `_apply_quote_updates`: the changed entries.
    fn apply_quotes(
        &self,
        position: &mut GlobalPosition,
        entries: &[ManualPositionData],
        fiat: Option<&ExchangeRates>,
    ) -> Result<usize, Skip> {
        let trackers: HashMap<Uuid, Option<String>> = entries
            .iter()
            .map(|data| (data.entry_id, data.data.tracker_key.clone()))
            .collect();
        let mut changed = 0;
        if let Some(ProductPosition::StockInvestments(stocks)) =
            position.products.get_mut(&ProductType::StockEtf)
        {
            for stock in &mut stocks.entries {
                let tracker = stock.id.and_then(|id| trackers.get(&id).cloned().flatten());
                let kind = if stock.r#type == EquityType::Stock {
                    InstrumentType::Stock
                } else {
                    InstrumentType::Etf
                };
                if let Some(value) =
                    self.market_value(tracker, kind, stock.shares, &stock.currency, fiat)?
                    && value != stock.market_value
                {
                    stock.market_value = value;
                    changed += 1;
                }
            }
        }
        if let Some(ProductPosition::FundInvestments(funds)) =
            position.products.get_mut(&ProductType::Fund)
        {
            for fund in &mut funds.entries {
                if fund.r#type != FundType::MutualFund {
                    continue;
                }
                let tracker = fund.id.and_then(|id| trackers.get(&id).cloned().flatten());
                if let Some(value) = self.market_value(
                    tracker,
                    InstrumentType::MutualFund,
                    fund.shares,
                    &fund.currency,
                    fiat,
                )? && value != fund.market_value
                {
                    fund.market_value = value;
                    changed += 1;
                }
            }
        }
        Ok(changed)
    }

    /// `_compute_market_value`.
    fn market_value(
        &self,
        tracker: Option<String>,
        kind: InstrumentType,
        shares: Dezimal,
        currency: &str,
        fiat: Option<&ExchangeRates>,
    ) -> Result<Option<Dezimal>, Skip> {
        let Some(tracker) = tracker.filter(|key| !key.is_empty()) else {
            return Ok(None);
        };
        let Some(info) = self.market.instrument_info(InstrumentDataRequest {
            r#type: kind,
            isin: None,
            name: None,
            ticker: Some(tracker),
            currency: None,
        }) else {
            return Ok(None);
        };
        // `_convert_price_currency`.
        let price = if info.currency.is_empty() || info.currency == currency {
            info.price
        } else {
            match fiat
                .and_then(|matrix| matrix.get(currency))
                .and_then(|rates| rates.get(&info.currency))
            {
                Some(rate) => (info.price / *rate).value()?,
                // Logged as a missing rate.
                None => return Ok(None),
            }
        };
        Ok(Some(round(shares * price, 4)?))
    }

    /// `_refresh_commodities`: the entity of a changed commodity position.
    fn refresh_commodities(
        &self,
        mut position: GlobalPosition,
        rates: &ExchangeRates,
        now: &DateTime,
    ) -> Result<Option<Uuid>, Refusal> {
        let ports = self.snapshots.ports();
        let Some(ProductPosition::Commodities(container)) =
            position.products.get_mut(&ProductType::Commodity)
        else {
            return Ok(None);
        };
        let mut changed = 0;
        for commodity in &mut container.entries {
            let currency = commodity
                .currency
                .clone()
                .unwrap_or_else(|| "EUR".to_owned());
            let Some(rate) = rates
                .get(&currency)
                .filter(|rates| !rates.is_empty())
                .and_then(|rates| rates.get(commodity.r#type.symbol()))
                .filter(|rate| !rate.is_zero())
            else {
                continue;
            };
            let value = (Dezimal::ONE / *rate)
                .value()
                .and_then(|price| {
                    let ounces = to_troy_ounces(commodity.amount, commodity.unit)?;
                    (ounces * price).value()?.round(2)
                })
                .map_err(|_| Refusal::PassOn("a commodity value Python fails on".to_owned()))?;
            if commodity.market_value != Some(value) {
                commodity.market_value = Some(value);
                changed += 1;
            }
        }
        if changed == 0 {
            return Ok(None);
        }
        for commodity in &mut container.entries {
            commodity.id = new_id(ports.ids)?;
        }
        position.id = new_id(ports.ids)?;
        position.date = Some(*now);
        position.source = DataSource::Real;
        let today = now
            .date()
            .ok_or_else(|| Refusal::PassOn("a time beyond the calendar".to_owned()))?;
        ports
            .positions
            .delete_position_for_date(COMMODITIES.id, today, DataSource::Real)?;
        ports.positions.save(&position)?;
        Ok(Some(COMMODITIES.id))
    }

    /// `UpdateTrackedLoansImpl.execute`.
    pub fn loans(
        &self,
        now: &DateTime,
        today: core_domain::dates::Date,
    ) -> Result<TrackedResult, Refusal> {
        if self.throttled(LOANS_KEY, 18, now)? {
            return Ok(TrackedResult {
                throttled: true,
                ..TrackedResult::default()
            });
        }
        let entries = self.manual_data.get_trackable_loans()?;
        if entries.is_empty() {
            return Ok(TrackedResult::default());
        }
        let mut grouped: indexmap::IndexMap<Uuid, Vec<ManualPositionData>> =
            indexmap::IndexMap::new();
        for data in entries {
            grouped
                .entry(data.global_position_id)
                .or_default()
                .push(data);
        }
        let mut changed = Vec::new();
        let mut wrote = false;
        for (gp_id, entries) in grouped {
            let Some(mut position) = self.snapshots.ports().positions.get_by_id(gp_id)? else {
                continue;
            };
            let count = match self.refresh_loans(&mut position, &entries, today) {
                Ok(count) => count,
                Err(Skip) => continue,
            };
            if count == 0 {
                continue;
            }
            changed.push(self.write_snapshot(position, false, now)?);
            wrote = true;
        }
        Ok(TrackedResult {
            had_tracked: true,
            changed_entities: core_domain::cashflow::python_set_order(&changed),
            throttled: false,
            wrote,
        })
    }

    /// The loans of a position recalculated: the changed ones.
    fn refresh_loans(
        &self,
        position: &mut GlobalPosition,
        entries: &[ManualPositionData],
        today: core_domain::dates::Date,
    ) -> Result<usize, Skip> {
        let calculator = self.snapshots.ports().loan_calculator;
        let Some(ProductPosition::Loans(loans)) = position.products.get_mut(&ProductType::Loan)
        else {
            return Ok(0);
        };
        if loans.entries.is_empty() {
            return Ok(0);
        }
        let data_by_entry: HashMap<Uuid, ManualEntryData> = entries
            .iter()
            .map(|data| (data.entry_id, data.data.clone()))
            .collect();
        let mut changed = 0;
        for loan in &mut loans.entries {
            let Some(data) = loan.id.and_then(|id| data_by_entry.get(&id)) else {
                continue;
            };
            let previous = loan
                .manual_data
                .as_ref()
                .map(|manual| (manual.tracking_ref_outstanding, manual.tracking_ref_date));
            // `_apply_tracking_ref`.
            if let Some(manual) = loan.manual_data.as_mut() {
                if loan.interest_type != InterestType::Fixed {
                    manual.tracking_ref_outstanding = None;
                    manual.tracking_ref_date = None;
                } else if let (Some(outstanding), Some(date)) =
                    (data.tracking_ref_outstanding, data.tracking_ref_date)
                {
                    manual.tracking_ref_outstanding = Some(outstanding);
                    manual.tracking_ref_date = Some(date);
                } else if loan.maturity > today {
                    manual.tracking_ref_outstanding = Some(loan.principal_outstanding);
                    manual.tracking_ref_date = Some(
                        calculator
                            .next_installment_date(
                                loan.creation,
                                loan.maturity,
                                loan.installment_frequency,
                                today,
                            )
                            .map_err(|_| Skip)?,
                    );
                }
            }
            // `_recalculate_loan`.
            let is_fixed = loan.interest_type == InterestType::Fixed;
            let from_reference = is_fixed
                && data.tracking_ref_outstanding.is_some()
                && data.tracking_ref_date.is_some();
            if loan.maturity <= today && !from_reference {
                continue;
            }
            let params = LoanCalculationParams {
                loan_amount: is_fixed.then_some(loan.loan_amount),
                interest_rate: loan.interest_rate,
                interest_type: loan.interest_type,
                euribor_rate: loan.euribor_rate,
                fixed_years: loan.fixed_years,
                start: Some(loan.creation),
                end: Some(loan.maturity),
                principal_outstanding: Some(loan.principal_outstanding),
                fixed_interest_rate: loan.fixed_interest_rate,
                installment_frequency: loan.installment_frequency,
                tracking_ref_outstanding: if is_fixed {
                    data.tracking_ref_outstanding
                } else {
                    None
                },
                tracking_ref_date: if is_fixed {
                    data.tracking_ref_date
                } else {
                    None
                },
            };
            let result = match calculator.calculate(&params) {
                Ok(result) => result,
                // A `CalculationInputError` skips the loan, which keeps its
                // reference.
                Err(CalculationError::Input(_)) => {
                    if let (Some(manual), Some((outstanding, date))) =
                        (loan.manual_data.as_mut(), previous)
                    {
                        manual.tracking_ref_outstanding = outstanding;
                        manual.tracking_ref_date = date;
                    }
                    continue;
                }
                Err(_) => return Err(Skip),
            };
            let installment = result
                .current_installment_payment
                .unwrap_or(loan.current_installment);
            let interests = result.current_installment_interests;
            let outstanding = result
                .principal_outstanding
                .unwrap_or(loan.principal_outstanding);
            let next_date = result.installment_date;
            if installment == loan.current_installment
                && outstanding == loan.principal_outstanding
                && interests.is_none_or(|interests| Some(interests) == loan.installment_interests)
                && next_date.is_none_or(|date| Some(date) == loan.next_payment_date)
            {
                continue;
            }
            loan.current_installment = installment;
            loan.installment_interests = interests;
            loan.principal_outstanding = outstanding;
            if next_date.is_some() {
                loan.next_payment_date = next_date;
            }
            changed += 1;
        }
        Ok(changed)
    }
}

/// `_apply_crypto_updates`: the assets outside a wallet, revalued with the
/// stored rates.
fn apply_crypto(position: &mut GlobalPosition, rates: &ExchangeRates) -> Result<usize, Skip> {
    let Some(ProductPosition::CryptoCurrencies(crypto)) =
        position.products.get_mut(&ProductType::Crypto)
    else {
        return Ok(0);
    };
    let mut changed = 0;
    for wallet in &mut crypto.entries {
        if wallet.id.is_some() {
            continue;
        }
        for asset in &mut wallet.assets {
            if asset.source != DataSource::Manual {
                continue;
            }
            let Some(currency) = asset
                .currency
                .as_deref()
                .filter(|currency| !currency.is_empty())
            else {
                continue;
            };
            let Some(currency_rates) = rates.get(currency).filter(|rates| !rates.is_empty()) else {
                continue;
            };
            let Some(key) = crypto_rate_key(
                asset.r#type,
                Some(&asset.symbol),
                asset.contract_address.as_deref(),
            ) else {
                continue;
            };
            let Some(rate) = currency_rates.get(&key).filter(|rate| !rate.is_zero()) else {
                continue;
            };
            let price = (Dezimal::ONE / *rate).value()?;
            let value = round(asset.amount * price, 2)?;
            if asset.market_value != Some(value) {
                asset.market_value = Some(value);
                changed += 1;
            }
        }
    }
    Ok(changed)
}
