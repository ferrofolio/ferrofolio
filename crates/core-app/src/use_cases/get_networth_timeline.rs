// SPDX-License-Identifier: AGPL-3.0-only

//! Port of the reading half of
//! `ferrofolio/application/use_cases/get_networth_timeline.py`.
//!
//! Python computes the net worth of each day from the position snapshots and
//! stores it in `networth_timeline_points`, on the request path unless the
//! request asks for `no_calculation`. That computation writes, so it stays in
//! Python; this use case answers what Python answers with `no_calculation`: the
//! stored points merged with the real estate equity, which is computed on the fly
//! from the properties and the outstanding of their linked mortgages.
//!
//! Python keeps the real estate series in memory for up to an hour, keyed by the
//! properties but not by the mortgage snapshots, so after a fetch updates a linked
//! loan it can answer with the previous outstanding for up to that hour. Rust
//! computes the series on every request.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use core_domain::Dezimal;
use core_domain::Uuid;
use core_domain::commodity::COMMODITY_HISTORIC_CUTOFF;
use core_domain::dates::{Date, add_days};
use core_domain::networth_timeline::{
    HoldingValuation, NetworthTimeline, NetworthTimelinePoint, NetworthTimelineQuery,
    NetworthTimelineState, PositionSnapshot, REAL_ESTATE_BUCKET, REAL_ESTATE_RESIDENCE_BUCKET,
    signature,
};
use core_domain::real_estate::{RealEstate, RealEstateFlowPayload, RealEstateFlowSubtype};
use indexmap::IndexMap;

use crate::ports::{Clock, ExchangeRateTable, NetworthTimelinePort, ReadError, RealEstatePort};

/// The equity of the properties by bucket on the days it changes.
type Series = Vec<(Date, IndexMap<String, Dezimal>)>;

fn decimal(value: core_domain::dezimal::Checked) -> Result<Dezimal, ReadError> {
    value
        .value()
        .map_err(|error| ReadError::Unreadable(format!("a decimal signal ({error})")))
}

/// `_convert`: currencies compare after `str.upper()`, which Rust applies only to
/// ASCII; another spelling, or an amount that needs a rate Rust does not have,
/// stops the read.
fn convert(
    value: Dezimal,
    source: &str,
    target: &str,
    rates: Option<&ExchangeRateTable>,
) -> Result<Option<Dezimal>, ReadError> {
    if source.is_empty() {
        return Ok(Some(value));
    }
    if !source.is_ascii() || !target.is_ascii() {
        return Err(ReadError::Unreadable("a currency beyond ASCII".to_owned()));
    }
    if source.eq_ignore_ascii_case(target) {
        return Ok(Some(value));
    }
    let Some(rates) = rates else {
        return Err(ReadError::Unreadable(
            "an amount that needs an exchange rate".to_owned(),
        ));
    };
    let quotes = rates
        .get(target)
        .filter(|quotes| !quotes.is_empty())
        .or_else(|| rates.get(&target.to_ascii_uppercase()));
    let rate = quotes.and_then(|quotes| {
        quotes
            .get(source)
            .or_else(|| quotes.get(&source.to_ascii_uppercase()))
    });
    match rate {
        None => Ok(None),
        Some(rate) if *rate == 0 => Ok(None),
        Some(rate) => Ok(Some(decimal(value / *rate)?)),
    }
}

/// A linked mortgage of a property: its outstanding by day, from when it counts,
/// and the outstanding stored with the flow for when no snapshot has one.
struct Mortgage {
    snaps: Vec<(Date, Dezimal)>,
    anchor: Date,
    fallback: Option<Dezimal>,
}

impl Mortgage {
    /// `_outstanding_at`.
    fn outstanding_at(&self, day: Date) -> Dezimal {
        if day < self.anchor {
            return Dezimal::ZERO;
        }
        let Some((first_day, first_value)) = self.snaps.first() else {
            return self.fallback.unwrap_or(Dezimal::ZERO);
        };
        if day < *first_day {
            return *first_value;
        }
        let index = self.snaps.partition_point(|(snap, _)| *snap <= day);
        self.snaps
            .get(index.saturating_sub(1))
            .map_or(*first_value, |(_, value)| *value)
    }
}

/// `_PropertyModel`.
struct PropertyModel {
    value_breakpoints: Vec<(Date, Dezimal)>,
    mortgages: Vec<Mortgage>,
    is_residence: bool,
}

/// `_value_at`: the value of the last breakpoint on or before the day.
fn value_at(breakpoints: &[(Date, Dezimal)], day: Date) -> Dezimal {
    let index = breakpoints.partition_point(|(break_day, _)| *break_day <= day);
    index
        .checked_sub(1)
        .and_then(|index| breakpoints.get(index))
        .map_or(Dezimal::ZERO, |(_, value)| *value)
}

/// The linked loans of the properties: `_collect_mortgage_refs`.
fn mortgage_refs(properties: &[RealEstate]) -> BTreeSet<String> {
    properties
        .iter()
        .flat_map(|property| property.flows.iter())
        .filter(|flow| flow.flow_subtype == RealEstateFlowSubtype::Loan)
        .filter_map(|flow| flow.linked_loan_hash.clone())
        .filter(|hash| !hash.is_empty())
        .collect()
}

/// `GetNetworthTimeline`, the reading half.
#[derive(Debug, Clone, Copy)]
pub struct GetNetworthTimeline<'a> {
    port: &'a dyn NetworthTimelinePort,
    real_estate: &'a dyn RealEstatePort,
    rates: Option<&'a ExchangeRateTable>,
    clock: &'a dyn Clock,
}

impl<'a> GetNetworthTimeline<'a> {
    pub fn new(
        port: &'a dyn NetworthTimelinePort,
        real_estate: &'a dyn RealEstatePort,
        rates: Option<&'a ExchangeRateTable>,
        clock: &'a dyn Clock,
    ) -> Self {
        GetNetworthTimeline {
            port,
            real_estate,
            rates,
            clock,
        }
    }

    /// `execute` for a query with `no_calculation`: the stored points up to
    /// yesterday merged with the real estate equity.
    pub fn read(&self, query: &NetworthTimelineQuery) -> Result<NetworthTimeline, ReadError> {
        let target = query.base_currency.as_str();
        let properties = self.real_estate.get_all()?;
        let refs = mortgage_refs(&properties);
        let yesterday = add_days(self.clock.today(), -1)
            .ok_or_else(|| ReadError::Unreadable("a date beyond the calendar".to_owned()))?;
        let memo = self.port.get_points(None, query.to_date)?;
        let series = self.real_estate_series(&properties, &refs, target)?;
        let points = merge(memo, series, query.from_date, query.to_date, yesterday)?;
        Ok(NetworthTimeline {
            currency: query.base_currency.clone(),
            points,
        })
    }

    /// `_compute_real_estate_series`: the equity of the properties on each day
    /// one of their values or mortgages changes.
    fn real_estate_series(
        &self,
        properties: &[RealEstate],
        refs: &BTreeSet<String>,
        target: &str,
    ) -> Result<Series, ReadError> {
        if properties.is_empty() {
            return Ok(Vec::new());
        }
        let refs: Vec<String> = refs.iter().cloned().collect();
        let valuations = if refs.is_empty() {
            Vec::new()
        } else {
            self.port.get_mortgage_valuations(&refs)?
        };
        let mut outstanding_by_ref: HashMap<String, Vec<(Date, Dezimal)>> = HashMap::new();
        let mut origination_by_ref: HashMap<String, Date> = HashMap::new();
        for valuation in valuations {
            let converted = convert(
                valuation.outstanding,
                &valuation.currency,
                target,
                self.rates,
            )?
            .unwrap_or(Dezimal::ZERO);
            outstanding_by_ref
                .entry(valuation.loan_ref.clone())
                .or_default()
                .push((valuation.day, converted));
            if let Some(origination) = valuation.origination {
                origination_by_ref
                    .entry(valuation.loan_ref)
                    .or_insert(origination);
            }
        }

        let mut models = Vec::new();
        let mut breakpoint_days: BTreeSet<Date> = BTreeSet::new();
        for property in properties {
            let purchase_date = property.purchase_info.date;
            let value_breakpoints = self.value_breakpoints(property, target)?;
            breakpoint_days.extend(value_breakpoints.iter().map(|(day, _)| *day));
            breakpoint_days.insert(purchase_date);
            let mut mortgages = Vec::new();
            for flow in &property.flows {
                if flow.flow_subtype != RealEstateFlowSubtype::Loan {
                    continue;
                }
                let loan_ref = flow
                    .linked_loan_hash
                    .as_deref()
                    .filter(|hash| !hash.is_empty());
                // `_collapse_daily`: the last outstanding of each day.
                let snaps: Vec<(Date, Dezimal)> = loan_ref
                    .and_then(|loan_ref| outstanding_by_ref.get(loan_ref))
                    .map(|rows| {
                        rows.iter()
                            .copied()
                            .collect::<BTreeMap<Date, Dezimal>>()
                            .into_iter()
                            .collect()
                    })
                    .unwrap_or_default();
                let mut anchor = purchase_date;
                if let Some(origination) =
                    loan_ref.and_then(|loan_ref| origination_by_ref.get(loan_ref))
                    && *origination > anchor
                {
                    anchor = *origination;
                }
                let fallback = match &flow.payload {
                    RealEstateFlowPayload::Loan(loan) => convert(
                        loan.principal_outstanding,
                        &property.currency,
                        target,
                        self.rates,
                    )?,
                    _ => None,
                };
                breakpoint_days.extend(snaps.iter().map(|(day, _)| *day));
                breakpoint_days.insert(anchor);
                mortgages.push(Mortgage {
                    snaps,
                    anchor,
                    fallback,
                });
            }
            models.push(PropertyModel {
                value_breakpoints,
                mortgages,
                is_residence: property.basic_info.is_residence,
            });
        }

        let mut series = Vec::with_capacity(breakpoint_days.len());
        for day in breakpoint_days {
            let mut buckets: IndexMap<String, Dezimal> = IndexMap::from([
                (REAL_ESTATE_BUCKET.to_owned(), Dezimal::ZERO),
                (REAL_ESTATE_RESIDENCE_BUCKET.to_owned(), Dezimal::ZERO),
            ]);
            for model in &models {
                let value = value_at(&model.value_breakpoints, day);
                let mut outstanding = Dezimal::ZERO;
                for mortgage in &model.mortgages {
                    outstanding = decimal(outstanding + mortgage.outstanding_at(day))?;
                }
                let bucket = if model.is_residence {
                    REAL_ESTATE_RESIDENCE_BUCKET
                } else {
                    REAL_ESTATE_BUCKET
                };
                let slot = buckets.entry(bucket.to_owned()).or_insert(Dezimal::ZERO);
                *slot = decimal(*slot + (value - outstanding))?;
            }
            series.push((day, buckets));
        }
        Ok(series)
    }

    /// `_build_value_breakpoints`.
    fn value_breakpoints(
        &self,
        property: &RealEstate,
        target: &str,
    ) -> Result<Vec<(Date, Dezimal)>, ReadError> {
        let purchase_date = property.purchase_info.date;
        let currency = property.currency.as_str();
        let mut market: Vec<_> = property
            .valuation_info
            .valuations
            .iter()
            .filter(|valuation| valuation.market_value)
            .collect();
        if !market.is_empty() {
            // valued day by day from the marked valuations: the purchase price
            // anchors the purchase date, each valuation overrides from its date
            let purchase = convert(property.purchase_info.price, currency, target, self.rates)?;
            let mut by_day = BTreeMap::from([(purchase_date, purchase.unwrap_or(Dezimal::ZERO))]);
            market.sort_by_key(|valuation| valuation.date);
            for valuation in market {
                if let Some(converted) = convert(valuation.amount, currency, target, self.rates)? {
                    by_day.insert(valuation.date, converted);
                }
            }
            return Ok(by_day.into_iter().collect());
        }
        let mut value = convert(
            property.valuation_info.estimated_market_value,
            currency,
            target,
            self.rates,
        )?;
        if value.is_none() {
            value = convert(property.purchase_info.price, currency, target, self.rates)?;
        }
        Ok(vec![(purchase_date, value.unwrap_or(Dezimal::ZERO))])
    }
}

/// `_merge`: the stored points and the real estate series, each carried forward,
/// on the days either has up to yesterday or `to_date`, from `from_date`.
fn merge(
    memo: Vec<NetworthTimelinePoint>,
    series: Series,
    from_date: Option<Date>,
    to_date: Option<Date>,
    yesterday: Date,
) -> Result<Vec<NetworthTimelinePoint>, ReadError> {
    let upper = to_date.map_or(yesterday, |to| to.min(yesterday));
    let memo: Vec<NetworthTimelinePoint> = memo
        .into_iter()
        .filter(|point| point.date <= upper)
        .collect();
    let series: Series = series
        .into_iter()
        .filter(|(day, _)| *day <= upper)
        .collect();
    let days: BTreeSet<Date> = memo
        .iter()
        .map(|point| point.date)
        .chain(series.iter().map(|(day, _)| *day))
        .filter(|day| from_date.is_none_or(|from| *day >= from))
        .collect();
    let mut points = Vec::with_capacity(days.len());
    let mut memo_index = 0;
    let mut series_index = 0;
    let mut current_memo: Option<&NetworthTimelinePoint> = None;
    let mut current_series: Option<&IndexMap<String, Dezimal>> = None;
    for day in days {
        while let Some(point) = memo.get(memo_index).filter(|point| point.date <= day) {
            current_memo = Some(point);
            memo_index += 1;
        }
        while let Some((_, buckets)) = series.get(series_index).filter(|(at, _)| *at <= day) {
            current_series = Some(buckets);
            series_index += 1;
        }
        let mut breakdown = current_memo
            .map(|point| point.breakdown.clone())
            .unwrap_or_default();
        let memo_total = current_memo.map_or(Dezimal::ZERO, |point| point.total);
        let mut series_total = Dezimal::ZERO;
        for (bucket, amount) in current_series.into_iter().flatten() {
            breakdown.insert(bucket.clone(), *amount);
            series_total = decimal(series_total + *amount)?;
        }
        points.push(NetworthTimelinePoint {
            date: day,
            total: decimal(memo_total + series_total)?,
            breakdown,
        });
    }
    Ok(points)
}

/// The historic metal prices by metal, `None` where the source has none.
type Historic = IndexMap<
    core_domain::commodity::CommodityType,
    Option<core_domain::exchange_rate::HistoricMetalRates>,
>;

fn is_revaluable(holding: &HoldingValuation, historic: &Historic) -> bool {
    holding.product_type == core_domain::global_position::ProductType::Commodity
        && holding.weight.is_some()
        && holding.weight_unit.is_some()
        && holding
            .commodity_type
            .is_some_and(|kind| historic.get(&kind).is_some_and(Option::is_some))
}

/// The day of a snapshot, `moment.date()`.
fn day_of(snapshot: &PositionSnapshot) -> Result<Date, ReadError> {
    snapshot
        .moment
        .date()
        .ok_or_else(|| ReadError::Unreadable("a time beyond the calendar".to_owned()))
}

/// The computing half of `GetNetworthTimelineImpl`: `_compute_and_persist`,
/// which a request without `no_calculation` runs before it reads.
#[derive(Debug, Clone, Copy)]
pub struct ComputeNetworthTimeline<'a> {
    pub store: &'a dyn crate::ports::NetworthTimelineStore,
    pub entities: &'a dyn crate::ports::EntityPort,
    pub real_estate: &'a dyn RealEstatePort,
    pub market: &'a dyn crate::ports::market::PositionMarket,
    pub rates: &'a ExchangeRateTable,
    pub clock: &'a dyn Clock,
}

impl ComputeNetworthTimeline<'_> {
    /// Computes and stores the points that are new or stale; whether it wrote.
    pub fn execute(&self, target: &str) -> Result<bool, ReadError> {
        let mut excluded: Vec<String> = self
            .entities
            .get_disabled_entities()?
            .iter()
            .map(Uuid::to_string)
            .collect();
        excluded.sort();
        let properties = self.real_estate.get_all()?;
        let refs: Vec<String> = mortgage_refs(&properties).into_iter().collect();
        let yesterday = add_days(self.clock.today(), -1)
            .ok_or_else(|| ReadError::Unreadable("a date beyond the calendar".to_owned()))?;

        let mut snapshots = Vec::new();
        for snapshot in self.store.get_position_snapshots(&excluded)? {
            if day_of(&snapshot)? <= yesterday {
                snapshots.push(snapshot);
            }
        }
        let state = self.store.get_state()?;
        let base_signature = signature(target, &excluded, &refs, &snapshots);
        let (historic, historic_part) =
            self.resolve_historic_rates(&snapshots, &state, &base_signature, yesterday)?;
        let full_signature = if historic_part.is_empty() {
            base_signature
        } else {
            format!("{base_signature}|{historic_part}")
        };
        let wipe = state.inputs_signature.as_deref() != Some(full_signature.as_str());
        let last_computed = if wipe { None } else { state.last_computed_date };
        if snapshots.is_empty() {
            if wipe {
                self.store.persist(
                    &[],
                    target,
                    &NetworthTimelineState {
                        inputs_signature: Some(full_signature),
                        last_computed_date: None,
                    },
                    true,
                )?;
                return Ok(true);
            }
            return Ok(false);
        }
        let commodity_days = self.commodity_days(&snapshots, &historic, yesterday)?;
        let mut max_day = yesterday;
        let mut first = true;
        for snapshot in &snapshots {
            let day = day_of(snapshot)?;
            max_day = if first { day } else { max_day.max(day) };
            first = false;
        }
        if let Some(last) = commodity_days.iter().next_back() {
            max_day = max_day.max(*last);
        }
        if !wipe && last_computed.is_some_and(|last| last >= max_day) {
            return Ok(false);
        }
        let points = self.carry_forward(
            &snapshots,
            &refs,
            target,
            yesterday,
            &historic,
            &commodity_days,
        )?;
        let points: Vec<NetworthTimelinePoint> = points
            .into_iter()
            .filter(|point| wipe || last_computed.is_none_or(|last| point.date > last))
            .collect();
        self.store.persist(
            &points,
            target,
            &NetworthTimelineState {
                inputs_signature: Some(full_signature),
                last_computed_date: Some(max_day),
            },
            wipe,
        )?;
        Ok(true)
    }

    /// `_resolve_historic_rates`.
    fn resolve_historic_rates(
        &self,
        snapshots: &[PositionSnapshot],
        state: &NetworthTimelineState,
        base_signature: &str,
        yesterday: Date,
    ) -> Result<(Historic, String), ReadError> {
        let mut types = BTreeSet::new();
        for snapshot in snapshots {
            if day_of(snapshot)? >= COMMODITY_HISTORIC_CUTOFF {
                continue;
            }
            for holding in &snapshot.holdings {
                if holding.product_type == core_domain::global_position::ProductType::Commodity
                    && holding.weight.is_some()
                    && holding.weight_unit.is_some()
                    && let Some(kind) = holding.commodity_type
                {
                    types.insert(kind.as_str());
                }
            }
        }
        let types: Vec<core_domain::commodity::CommodityType> = types
            .into_iter()
            .filter_map(core_domain::commodity::CommodityType::from_value)
            .collect();
        if types.is_empty() {
            return Ok((Historic::new(), String::new()));
        }
        let complete = types
            .iter()
            .map(|kind| format!("{}:present", kind.as_str()))
            .collect::<Vec<_>>()
            .join(",");
        let cutoff_eve = add_days(COMMODITY_HISTORIC_CUTOFF, -1)
            .ok_or_else(|| ReadError::Unreadable("a date beyond the calendar".to_owned()))?;
        let upper = yesterday.min(cutoff_eve);
        if state.inputs_signature.as_deref()
            == Some(format!("{base_signature}|{complete}").as_str())
            && state.last_computed_date.is_some_and(|last| last >= upper)
        {
            return Ok((Historic::new(), complete));
        }
        let historic = self.market.historic_metal_rates(&types);
        let part = types
            .iter()
            .map(|kind| {
                let present = historic
                    .get(kind)
                    .and_then(Option::as_ref)
                    .is_some_and(|rates| !rates.days.is_empty());
                format!(
                    "{}:{}",
                    kind.as_str(),
                    if present { "present" } else { "missing" }
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        Ok((historic, part))
    }

    /// `_commodity_days`.
    fn commodity_days(
        &self,
        snapshots: &[PositionSnapshot],
        historic: &Historic,
        yesterday: Date,
    ) -> Result<BTreeSet<Date>, ReadError> {
        let mut first: Option<Date> = None;
        let mut types = Vec::new();
        for snapshot in snapshots {
            let revaluable: Vec<&HoldingValuation> = snapshot
                .holdings
                .iter()
                .filter(|holding| is_revaluable(holding, historic))
                .collect();
            if revaluable.is_empty() {
                continue;
            }
            let day = day_of(snapshot)?;
            if first.is_none_or(|first| day < first) {
                first = Some(day);
            }
            types.extend(
                revaluable
                    .iter()
                    .filter_map(|holding| holding.commodity_type),
            );
        }
        let Some(first) = first else {
            return Ok(BTreeSet::new());
        };
        let cutoff_eve = add_days(COMMODITY_HISTORIC_CUTOFF, -1)
            .ok_or_else(|| ReadError::Unreadable("a date beyond the calendar".to_owned()))?;
        let upper = yesterday.min(cutoff_eve);
        let mut days = BTreeSet::new();
        for kind in types {
            if let Some(Some(rates)) = historic.get(&kind) {
                days.extend(
                    rates
                        .days
                        .iter()
                        .filter(|day| first <= **day && **day <= upper),
                );
            }
        }
        Ok(days)
    }

    fn convert(
        &self,
        value: Dezimal,
        source: Option<&str>,
        target: &str,
    ) -> Result<Option<Dezimal>, ReadError> {
        convert(
            value,
            source.filter(|s| !s.is_empty()).unwrap_or(target),
            target,
            Some(self.rates),
        )
    }

    /// `_snapshot_breakdown`.
    fn breakdown(
        &self,
        snapshot: &PositionSnapshot,
        refs: &[String],
        target: &str,
        historic: &Historic,
    ) -> Result<IndexMap<String, Dezimal>, ReadError> {
        use core_domain::global_position::ProductType;
        let mut breakdown: IndexMap<String, Dezimal> = IndexMap::new();
        for holding in &snapshot.holdings {
            if holding.product_type == ProductType::Loan
                && holding
                    .loan_ref
                    .as_ref()
                    .is_some_and(|loan_ref| !loan_ref.is_empty() && refs.contains(loan_ref))
            {
                continue;
            }
            if is_revaluable(holding, historic) {
                continue;
            }
            let Some(mut converted) =
                self.convert(holding.amount, holding.currency.as_deref(), target)?
            else {
                continue;
            };
            if matches!(
                holding.product_type,
                ProductType::Card | ProductType::Loan | ProductType::Credit
            ) {
                converted = decimal(-converted)?;
            }
            let slot = breakdown
                .entry(holding.product_type.as_str().to_owned())
                .or_insert(Dezimal::ZERO);
            *slot = decimal(*slot + converted)?;
        }
        Ok(breakdown)
    }

    /// `_commodity_value_at`.
    fn commodity_value_at(
        &self,
        holding: &HoldingValuation,
        day: Date,
        historic: &Historic,
        target: &str,
    ) -> Result<Option<Dezimal>, ReadError> {
        let metal = holding
            .commodity_type
            .and_then(|kind| historic.get(&kind))
            .and_then(Option::as_ref);
        if let (Some(rates), Some(weight), Some(unit)) =
            (metal, holding.weight, holding.weight_unit)
            && day < COMMODITY_HISTORIC_CUTOFF
        {
            let ounces = core_domain::commodity::to_troy_ounces(weight, unit)
                .map_err(|error| ReadError::Unreadable(format!("a decimal signal ({error})")))?;
            if let Some(native) = holding.currency.as_deref().filter(|c| !c.is_empty())
                && native != target
                && let Some(price) = rates.price_at(day, native)
                && let Some(converted) =
                    self.convert(decimal(ounces * price)?, Some(native), target)?
            {
                return Ok(Some(converted));
            }
            if let Some(price) = rates.price_at(day, target) {
                return Ok(Some(decimal(ounces * price)?));
            }
        }
        self.convert(holding.amount, holding.currency.as_deref(), target)
    }

    /// `_carry_forward`.
    fn carry_forward(
        &self,
        snapshots: &[PositionSnapshot],
        refs: &[String],
        target: &str,
        yesterday: Date,
        historic: &Historic,
        commodity_days: &BTreeSet<Date>,
    ) -> Result<Vec<NetworthTimelinePoint>, ReadError> {
        let mut breakdowns = Vec::with_capacity(snapshots.len());
        for snapshot in snapshots {
            breakdowns.push(self.breakdown(snapshot, refs, target, historic)?);
        }
        let mut by_day: BTreeMap<Date, Vec<usize>> = BTreeMap::new();
        for (index, snapshot) in snapshots.iter().enumerate() {
            by_day.entry(day_of(snapshot)?).or_default().push(index);
        }
        let Some(first_day) = by_day.keys().next().copied() else {
            return Ok(Vec::new());
        };
        let mut days: BTreeSet<Date> = by_day.keys().copied().collect();
        for snapshot in snapshots {
            if let Some(deleted) = snapshot.holder_deleted_at
                && first_day < deleted
                && deleted <= yesterday
            {
                days.insert(deleted);
            }
        }
        days.extend(commodity_days.iter().copied());

        let mut current: IndexMap<&str, usize> = IndexMap::new();
        let mut points = Vec::with_capacity(days.len());
        for day in days {
            let mut today_snapshots = by_day.get(&day).cloned().unwrap_or_default();
            // `sorted(..., key=moment)`, stable; times Python cannot compare go to it.
            let mut failed = false;
            today_snapshots.sort_by(|left, right| {
                let (Some(left), Some(right)) = (snapshots.get(*left), snapshots.get(*right))
                else {
                    return std::cmp::Ordering::Equal;
                };
                left.moment.python_cmp(&right.moment).unwrap_or_else(|| {
                    failed = true;
                    std::cmp::Ordering::Equal
                })
            });
            if failed {
                return Err(ReadError::Unreadable(
                    "times Python cannot compare".to_owned(),
                ));
            }
            for index in today_snapshots {
                if let Some(snapshot) = snapshots.get(index) {
                    current.insert(snapshot.holder.as_str(), index);
                }
            }
            let mut breakdown: IndexMap<String, Dezimal> = IndexMap::new();
            for index in current.values() {
                let (Some(snapshot), Some(own)) = (snapshots.get(*index), breakdowns.get(*index))
                else {
                    continue;
                };
                if snapshot
                    .holder_deleted_at
                    .is_some_and(|deleted| day >= deleted)
                {
                    continue;
                }
                for (key, value) in own {
                    let slot = breakdown.entry(key.clone()).or_insert(Dezimal::ZERO);
                    *slot = decimal(*slot + *value)?;
                }
                for holding in snapshot
                    .holdings
                    .iter()
                    .filter(|h| is_revaluable(h, historic))
                {
                    let Some(value) = self.commodity_value_at(holding, day, historic, target)?
                    else {
                        continue;
                    };
                    let slot = breakdown
                        .entry(holding.product_type.as_str().to_owned())
                        .or_insert(Dezimal::ZERO);
                    *slot = decimal(*slot + value)?;
                }
            }
            let mut total = Dezimal::ZERO;
            for value in breakdown.values() {
                total = decimal(total + *value)?;
            }
            points.push(NetworthTimelinePoint {
                date: day,
                total,
                breakdown,
            });
        }
        Ok(points)
    }
}
