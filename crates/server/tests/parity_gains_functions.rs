// SPDX-License-Identifier: AGPL-3.0-only

//! Parity of the gains timeline's calculation with Python's, on every timeline
//! Python's unit tests compute: `tests/parity/generate_timeline_fixtures.py`
//! records the inputs the use case received (snapshots, transactions,
//! settlements, splits, rates, metal and instrument prices, the day) and the
//! timeline it answered, and the Rust calculation must answer the same. The
//! recorded market data includes rates and prices the server does not have yet;
//! the calculation is the same once it has them.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::time::Instant;

use common::database::fixture;
use core_app::ports::market::{HistoryAnswer, ProviderUnavailable};
use core_app::ports::{ExchangeRateTable, InstrumentPriceHistoryPort, ReadError};
use core_app::use_cases::get_gains_timeline::{
    GainsInputs, HistoricRates, InstrumentHistory, MarketData, calculate,
};
use core_domain::commodity::{CommodityType, WeightUnit};
use core_domain::dates::Date;
use core_domain::datetime::DateTime;
use core_domain::exchange_rate::HistoricMetalRates;
use core_domain::gains_timeline::{
    AssetSnapshot, AssetValuation, FixedIncomeAccrual, GainsAssetFilter, GainsCalculationMode,
    GainsFlow, GainsMetrics, GainsSettlement, GainsSplit, GainsTimeline, GainsTimelineQuery,
    Moment,
};
use core_domain::global_position::EquityType;
use core_domain::instrument::{InstrumentDataRequest, InstrumentPricePoint, InstrumentSplit};
use core_domain::transactions::TxType;
use core_domain::{Dezimal, StrEnum, Uuid};
use serde_json::Value;

fn text(value: &Value) -> Option<&str> {
    value.as_str()
}

fn decimal(value: &Value) -> Option<Dezimal> {
    text(value).map(|text| Dezimal::from_python_str(text).unwrap())
}

fn day(value: &Value) -> Option<Date> {
    text(value).map(|text| text.parse().unwrap())
}

fn enumeration<E: StrEnum>(value: &Value) -> Option<E> {
    text(value).map(|text| E::from_value(text).unwrap())
}

fn string(value: &Value) -> Option<String> {
    text(value).map(str::to_owned)
}

fn uuid(value: &Value) -> Option<Uuid> {
    text(value).map(|text| Uuid::parse_str(text).unwrap())
}

/// A `datetime` of the unit tests: naive ones compare by wall time.
fn moment(value: &Value) -> Moment {
    let text = text(value).unwrap();
    let parsed = DateTime::from_isoformat(text).unwrap();
    let instant = match parsed.offset() {
        Some(_) => parsed.timestamp_micros().unwrap(),
        None => DateTime::from_isoformat(&format!("{text}+00:00"))
            .unwrap()
            .timestamp_micros()
            .unwrap(),
    };
    Moment {
        instant,
        date: parsed.date().unwrap(),
    }
}

fn valuation(value: &Value) -> AssetValuation {
    let mut valuation = AssetValuation::new(
        enumeration(&value["product_type"]).unwrap(),
        string(&value["asset_key"]).unwrap(),
        string(&value["currency"]).unwrap(),
        decimal(&value["market_value"]).unwrap(),
    );
    valuation.portfolio_name = string(&value["portfolio_name"]);
    valuation.equity_type = enumeration::<EquityType>(&value["equity_type"]);
    valuation.quantity = decimal(&value["quantity"]);
    valuation.cost_basis = decimal(&value["cost_basis"]);
    valuation.interest_rate = decimal(&value["interest_rate"]);
    valuation.start_date = day(&value["start_date"]);
    valuation.maturity = day(&value["maturity"]);
    valuation.extended_maturity = day(&value["extended_maturity"]);
    valuation.extended_interest_rate = decimal(&value["extended_interest_rate"]);
    valuation.late_interest_rate = decimal(&value["late_interest_rate"]);
    valuation.commodity_type = enumeration::<CommodityType>(&value["commodity_type"]);
    valuation.weight = decimal(&value["weight"]);
    valuation.weight_unit = enumeration::<WeightUnit>(&value["weight_unit"]);
    valuation.wallet_id = uuid(&value["wallet_id"]);
    valuation
}

fn snapshot(value: &Value) -> AssetSnapshot {
    AssetSnapshot {
        holder: string(&value["holder"]).unwrap(),
        moment: moment(&value["moment"]),
        valuations: value["valuations"]
            .as_array()
            .unwrap()
            .iter()
            .map(valuation)
            .collect(),
        holder_deleted_at: day(&value["holder_deleted_at"]),
    }
}

fn flow(value: &Value) -> GainsFlow {
    GainsFlow {
        holder: string(&value["holder"]).unwrap(),
        product_type: enumeration(&value["product_type"]).unwrap(),
        asset_key: string(&value["asset_key"]).unwrap(),
        moment: moment(&value["moment"]),
        amount: decimal(&value["amount"]).unwrap(),
        currency: string(&value["currency"]).unwrap(),
        portfolio_name: string(&value["portfolio_name"]),
        equity_type: enumeration::<EquityType>(&value["equity_type"]),
        quantity: decimal(&value["quantity"]),
        price: decimal(&value["price"]),
        split_ratio: decimal(&value["split_ratio"]),
        net_amount: decimal(&value["net_amount"]),
        fees: decimal(&value["fees"]).unwrap(),
        retentions: decimal(&value["retentions"]).unwrap(),
        transaction_type: enumeration::<TxType>(&value["transaction_type"]),
        wallet_id: uuid(&value["wallet_id"]),
        name: string(&value["name"]),
        related_portfolios: value["related_portfolios"]
            .as_array()
            .unwrap()
            .iter()
            .map(|name| string(name).unwrap())
            .collect(),
    }
}

fn settlement(value: &Value) -> GainsSettlement {
    GainsSettlement {
        holder: string(&value["holder"]).unwrap(),
        product_type: enumeration(&value["product_type"]).unwrap(),
        asset_key: string(&value["asset_key"]).unwrap(),
        moment: moment(&value["moment"]),
        net_proceeds: decimal(&value["net_proceeds"]).unwrap(),
        currency: string(&value["currency"]).unwrap(),
    }
}

fn split(value: &Value) -> GainsSplit {
    GainsSplit {
        product_type: enumeration(&value["product_type"]).unwrap(),
        asset_key: string(&value["asset_key"]).unwrap(),
        day: day(&value["day"]).unwrap(),
        ratio: decimal(&value["ratio"]).unwrap(),
    }
}

fn query(value: &Value) -> GainsTimelineQuery {
    let assets = value["assets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|asset| GainsAssetFilter {
            product_type: enumeration(&asset["product_type"]).unwrap(),
            asset_keys: asset["asset_keys"]
                .as_array()
                .unwrap()
                .iter()
                .map(|key| string(key).unwrap())
                .collect(),
            portfolio_names: asset["portfolio_names"]
                .as_array()
                .unwrap()
                .iter()
                .map(|name| string(name).unwrap())
                .collect(),
            equity_types: asset["equity_types"]
                .as_array()
                .unwrap()
                .iter()
                .map(|equity| enumeration(equity).unwrap())
                .collect(),
            wallet_ids: asset["wallet_ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|wallet| uuid(wallet).unwrap())
                .collect(),
        })
        .collect();
    GainsTimelineQuery {
        assets,
        base_currency: string(&value["base_currency"]).unwrap(),
        entities: None,
        from_date: day(&value["from_date"]),
        to_date: day(&value["to_date"]),
        accrue_fixed_income: enumeration::<FixedIncomeAccrual>(&value["accrue_fixed_income"])
            .unwrap(),
        calculation_mode: enumeration::<GainsCalculationMode>(&value["calculation_mode"]).unwrap(),
    }
}

fn rates(value: &Value) -> ExchangeRateTable {
    value
        .as_object()
        .unwrap()
        .iter()
        .map(|(target, quotes)| {
            (
                target.clone(),
                quotes
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(source, rate)| (source.clone(), decimal(rate).unwrap()))
                    .collect(),
            )
        })
        .collect()
}

/// The calls the use case made in Python to the instrument history provider and
/// the price cache, replayed in order: each call of Rust must be the next one
/// Python made, with the same arguments, and gets Python's answer.
#[derive(Debug)]
struct InstrumentCalls {
    provider: bool,
    storage: bool,
    has_get_splits: bool,
    calls: Vec<Value>,
    next: RefCell<usize>,
    mismatch: RefCell<Option<String>>,
}

/// JSON equality where two strings that are decimals compare by value, since
/// Python keeps the text of a price (`100.0`) that Rust normalises.
fn same(expected: &Value, actual: &Value) -> bool {
    match (expected, actual) {
        (Value::String(a), Value::String(b)) => {
            a == b
                || matches!(
                    (Dezimal::from_python_str(a), Dezimal::from_python_str(b)),
                    (Ok(x), Ok(y)) if x == y
                )
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(k, x)| b.get(k).is_some_and(|y| same(x, y)))
        }
        _ => expected == actual,
    }
}

fn request_json(request: &InstrumentDataRequest) -> Value {
    serde_json::json!({
        "type": request.r#type.as_str(),
        "isin": request.isin,
        "name": request.name,
        "ticker": request.ticker,
        "currency": request.currency,
    })
}

fn points_json(points: &[InstrumentPricePoint]) -> Value {
    Value::Array(
        points
            .iter()
            .map(|point| {
                serde_json::json!([
                    point.date.to_string(),
                    point.price.to_string(),
                    point.currency
                ])
            })
            .collect(),
    )
}

fn splits_json(splits: &[InstrumentSplit]) -> Value {
    Value::Array(
        splits
            .iter()
            .map(|split| serde_json::json!([split.date.to_string(), split.ratio.to_string()]))
            .collect(),
    )
}

fn points_of(value: &Value) -> Vec<InstrumentPricePoint> {
    value
        .as_array()
        .map(|points| {
            points
                .iter()
                .map(|point| InstrumentPricePoint {
                    date: day(&point[0]).unwrap(),
                    price: decimal(&point[1]).unwrap(),
                    currency: string(&point[2]).unwrap(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A mock of the tests is a true value without members.
fn splits_of(value: &Value) -> Vec<InstrumentSplit> {
    value
        .as_array()
        .map(|splits| {
            splits
                .iter()
                .map(|split| InstrumentSplit {
                    date: day(&split[0]).unwrap(),
                    ratio: decimal(&split[1]).unwrap(),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn optional_day(value: Option<Date>) -> Value {
    value.map_or(Value::Null, |day| Value::String(day.to_string()))
}

impl InstrumentCalls {
    fn new(case: &Value) -> Self {
        let recorded = &case["instruments"];
        InstrumentCalls {
            provider: recorded["provider"] == Value::Bool(true),
            storage: recorded["storage"] == Value::Bool(true),
            has_get_splits: recorded["has_get_splits"] == Value::Bool(true),
            calls: recorded["calls"].as_array().cloned().unwrap_or_default(),
            next: RefCell::new(0),
            mismatch: RefCell::new(None),
        }
    }

    /// The answer Python got to the same call, or a halt where Rust calls
    /// differently.
    fn answer(&self, port: &str, method: &str, args: Value) -> Result<Value, ReadError> {
        let index = *self.next.borrow();
        let expected = self.calls.get(index);
        let matches = expected.is_some_and(|call| {
            call["port"] == port && call["method"] == method && same(&call["args"], &args)
        });
        if !matches {
            let message = format!(
                "call {index}: Python {}, Rust {port}.{method}({args})",
                expected.map_or("made no more calls".to_owned(), |call| format!(
                    "{}.{}({})",
                    call["port"].as_str().unwrap_or_default(),
                    call["method"].as_str().unwrap_or_default(),
                    call["args"]
                ))
            );
            self.mismatch.borrow_mut().get_or_insert(message.clone());
            return Err(ReadError::Unreadable(message));
        }
        *self.next.borrow_mut() += 1;
        Ok(expected
            .map(|call| call["result"].clone())
            .unwrap_or_default())
    }

    /// Where Rust's calls differ from Python's, or Python made more.
    fn difference(&self) -> Option<String> {
        if let Some(mismatch) = self.mismatch.borrow().clone() {
            return Some(mismatch);
        }
        let made = *self.next.borrow();
        (made != self.calls.len()).then(|| {
            format!(
                "Rust made {made} instrument calls, Python {}; the next: {}",
                self.calls.len(),
                self.calls[made]
            )
        })
    }
}

impl InstrumentHistory for InstrumentCalls {
    fn get_history(
        &self,
        request: &InstrumentDataRequest,
        from_date: Date,
        to_date: Date,
        preferred_symbol: Option<&str>,
        preferred_source: Option<&str>,
    ) -> Result<Result<HistoryAnswer, ProviderUnavailable>, ReadError> {
        let result = self.answer(
            "provider",
            "get_history",
            serde_json::json!([
                request_json(request),
                from_date.to_string(),
                to_date.to_string(),
                preferred_symbol,
                preferred_source
            ]),
        )?;
        if result.get("unavailable").is_some() {
            return Ok(Err(ProviderUnavailable("recorded".to_owned())));
        }
        Ok(Ok(HistoryAnswer {
            points: points_of(&result[0]),
            symbol: result[1].as_str().map(str::to_owned),
            source: result[2].as_str().map(str::to_owned),
        }))
    }

    fn has_splits(&self) -> bool {
        self.has_get_splits
    }

    fn get_splits(
        &self,
        request: &InstrumentDataRequest,
        from_date: Date,
        to_date: Date,
        preferred_symbol: Option<&str>,
        preferred_source: Option<&str>,
    ) -> Result<Option<Vec<InstrumentSplit>>, ReadError> {
        let result = self.answer(
            "provider",
            "get_splits",
            serde_json::json!([
                request_json(request),
                from_date.to_string(),
                to_date.to_string(),
                preferred_symbol,
                preferred_source
            ]),
        )?;
        Ok((!result.is_null()).then(|| splits_of(&result)))
    }
}

impl InstrumentPriceHistoryPort for InstrumentCalls {
    fn get_history(
        &self,
        key: &str,
        from: Date,
        to: Date,
    ) -> Result<Vec<InstrumentPricePoint>, ReadError> {
        let result = self.answer(
            "storage",
            "get_history",
            serde_json::json!([key, from.to_string(), to.to_string()]),
        )?;
        Ok(points_of(&result))
    }

    fn upsert(
        &self,
        key: &str,
        points: &[InstrumentPricePoint],
        source: &str,
    ) -> Result<(), ReadError> {
        self.answer(
            "storage",
            "upsert",
            serde_json::json!([key, points_json(points), source]),
        )
        .map(|_| ())
    }

    fn get_covered_range(&self, key: &str) -> Result<Option<(Date, Date)>, ReadError> {
        let result = self.answer("storage", "get_covered_range", serde_json::json!([key]))?;
        Ok(result
            .as_array()
            .map(|range| (day(&range[0]).unwrap(), day(&range[1]).unwrap())))
    }

    fn get_resolved_symbol(&self, key: &str) -> Result<Option<(String, String)>, ReadError> {
        let result = self.answer("storage", "get_resolved_symbol", serde_json::json!([key]))?;
        Ok(result
            .as_array()
            .map(|pair| (string(&pair[0]).unwrap(), string(&pair[1]).unwrap())))
    }

    fn save_resolved_symbol(&self, key: &str, symbol: &str, source: &str) -> Result<(), ReadError> {
        self.answer(
            "storage",
            "save_resolved_symbol",
            serde_json::json!([key, symbol, source]),
        )
        .map(|_| ())
    }

    fn get_splits(&self, key: &str) -> Result<Vec<InstrumentSplit>, ReadError> {
        let result = self.answer("storage", "get_splits", serde_json::json!([key]))?;
        Ok(splits_of(&result))
    }

    fn save_splits(&self, key: &str, splits: &[InstrumentSplit]) -> Result<(), ReadError> {
        self.answer(
            "storage",
            "save_splits",
            serde_json::json!([key, splits_json(splits)]),
        )
        .map(|_| ())
    }

    fn is_splits_checked(
        &self,
        key: &str,
        from: Option<Date>,
        to: Option<Date>,
    ) -> Result<bool, ReadError> {
        let result = self.answer(
            "storage",
            "is_splits_checked",
            serde_json::json!([key, optional_day(from), optional_day(to)]),
        )?;
        Ok(result == Value::Bool(true))
    }

    fn mark_splits_checked(
        &self,
        key: &str,
        from: Option<Date>,
        to: Option<Date>,
    ) -> Result<(), ReadError> {
        self.answer(
            "storage",
            "mark_splits_checked",
            serde_json::json!([key, optional_day(from), optional_day(to)]),
        )
        .map(|_| ())
    }

    fn get_empty_gap_days(
        &self,
        key: &str,
        from: Date,
        to: Date,
    ) -> Result<BTreeSet<Date>, ReadError> {
        let result = self.answer(
            "storage",
            "get_empty_gap_days",
            serde_json::json!([key, from.to_string(), to.to_string()]),
        )?;
        Ok(result
            .as_array()
            .map(|days| days.iter().map(|d| day(d).unwrap()).collect())
            .unwrap_or_default())
    }

    fn mark_empty_gap_days(&self, key: &str, days: &[Date]) -> Result<(), ReadError> {
        let days: Vec<String> = days.iter().map(ToString::to_string).collect();
        self.answer(
            "storage",
            "mark_empty_gap_days",
            serde_json::json!([key, days]),
        )
        .map(|_| ())
    }

    fn is_no_result(&self, key: &str) -> Result<bool, ReadError> {
        let result = self.answer("storage", "is_no_result", serde_json::json!([key]))?;
        Ok(result == Value::Bool(true))
    }

    fn mark_no_result(&self, key: &str) -> Result<(), ReadError> {
        self.answer("storage", "mark_no_result", serde_json::json!([key]))
            .map(|_| ())
    }
}

/// The market data the use case was given in Python.
#[derive(Debug)]
struct Recorded {
    historic: Option<HistoricRates>,
    instruments: InstrumentCalls,
}

impl Recorded {
    fn new(case: &Value) -> Self {
        let historic = case["historic"].as_array().map(|entries| {
            entries
                .iter()
                .map(|entry| {
                    let commodity: CommodityType = enumeration(&entry[0]).unwrap();
                    let rates = entry[1].as_object().map(|rates| HistoricMetalRates {
                        unit: enumeration(&rates["unit"]).unwrap(),
                        days: rates["days"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|d| day(d).unwrap())
                            .collect(),
                        prices: rates["prices"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|series| {
                                (
                                    string(&series[0]).unwrap(),
                                    series[1]
                                        .as_array()
                                        .unwrap()
                                        .iter()
                                        .map(|price| decimal(price).unwrap())
                                        .collect(),
                                )
                            })
                            .collect(),
                    });
                    (commodity, rates)
                })
                .collect()
        });
        Recorded {
            historic,
            instruments: InstrumentCalls::new(case),
        }
    }
}

impl MarketData for Recorded {
    fn historic_metal_rates(&self, types: &[CommodityType]) -> Result<HistoricRates, ReadError> {
        let historic = self
            .historic
            .as_ref()
            .ok_or_else(|| ReadError::Unreadable("Python asked for no metal prices".to_owned()))?;
        let asked: Vec<CommodityType> = historic.keys().copied().collect();
        if asked != types {
            return Err(ReadError::Unreadable(format!(
                "Python asked for the metals {asked:?}, Rust for {types:?}"
            )));
        }
        Ok(historic.clone())
    }

    fn instrument_history(&self) -> Option<&dyn InstrumentHistory> {
        self.instruments
            .provider
            .then_some(&self.instruments as &dyn InstrumentHistory)
    }

    fn instrument_storage(&self) -> Option<&dyn InstrumentPriceHistoryPort> {
        self.instruments
            .storage
            .then_some(&self.instruments as &dyn InstrumentPriceHistoryPort)
    }
}

/// Where a figure differs, or `None`.
fn compare_decimal(what: &str, expected: &Value, actual: Option<Dezimal>) -> Option<String> {
    let expected = decimal(expected);
    (expected != actual).then(|| format!("{what}: Python {expected:?}, Rust {actual:?}"))
}

fn compare_metrics(what: &str, expected: &Value, actual: &GainsMetrics) -> Option<String> {
    let names = [
        "value",
        "cost_basis",
        "net_contributions",
        "gain",
        "period_return",
        "index",
    ];
    let values = [
        Some(actual.value),
        Some(actual.cost_basis),
        Some(actual.net_contributions),
        actual.gain,
        actual.period_return,
        actual.index,
    ];
    names
        .iter()
        .zip(values)
        .enumerate()
        .find_map(|(index, (name, value))| {
            compare_decimal(&format!("{what}.{name}"), &expected[index], value)
        })
}

fn compare_rate(what: &str, expected: &Value, actual: Option<f64>) -> Option<String> {
    let expected = text(expected).map(|text| text.parse::<f64>().unwrap());
    (expected != actual).then(|| format!("{what}: Python {expected:?}, Rust {actual:?}"))
}

fn compare(expected: &Value, actual: &GainsTimeline) -> Option<String> {
    let scalars = [
        ("currency", Value::from(actual.currency.clone())),
        ("method", Value::from(actual.method.as_str())),
        ("basis", Value::from(actual.basis.as_str())),
        ("quality", Value::from(actual.quality.as_str())),
        ("basis_status", Value::from(actual.basis_status.as_str())),
        (
            "warnings",
            Value::from(
                actual
                    .warnings
                    .iter()
                    .map(|w| w.as_str())
                    .collect::<Vec<_>>(),
            ),
        ),
        (
            "not_applicable_reasons",
            Value::from(
                actual
                    .not_applicable_reasons
                    .iter()
                    .map(|reason| reason.as_str())
                    .collect::<Vec<_>>(),
            ),
        ),
    ];
    for (name, value) in scalars {
        if expected[name] != value {
            return Some(format!("{name}: Python {}, Rust {value}", expected[name]));
        }
    }
    if let Some(difference) = compare_decimal(
        "opening_value",
        &expected["opening_value"],
        actual.opening_value,
    )
    .or_else(|| compare_rate("xirr", &expected["xirr"], actual.xirr))
    .or_else(|| {
        compare_rate(
            "annualized_xirr",
            &expected["annualized_xirr"],
            actual.annualized_xirr,
        )
    }) {
        return Some(difference);
    }
    let mut points = actual.points.iter();
    for run in expected["points"].as_array().unwrap() {
        let mut date = day(&run[0]).unwrap();
        for _ in 0..run[1].as_u64().unwrap() {
            let Some(point) = points.next() else {
                return Some(format!("Rust has no point on {date}"));
            };
            if point.date != date {
                return Some(format!("point on {date}: Rust's is on {}", point.date));
            }
            if let Some(difference) = compare_metrics(&format!("{date}"), &run[2], &point.metrics) {
                return Some(difference);
            }
            let breakdown = run[3].as_array().unwrap();
            let keys: Vec<&str> = breakdown
                .iter()
                .map(|entry| entry[0].as_str().unwrap())
                .collect();
            let actual_keys: Vec<&str> = point.breakdown.keys().map(String::as_str).collect();
            if keys != actual_keys {
                return Some(format!(
                    "{date} breakdown: Python {keys:?}, Rust {actual_keys:?}"
                ));
            }
            for entry in breakdown {
                let key = entry[0].as_str().unwrap();
                if let Some(difference) =
                    compare_metrics(&format!("{date} {key}"), &entry[1], &point.breakdown[key])
                {
                    return Some(difference);
                }
            }
            if Value::Bool(point.estimated) != run[4] {
                return Some(format!(
                    "{date} estimated: Python {}, Rust {}",
                    run[4], point.estimated
                ));
            }
            date = date.tomorrow().unwrap();
        }
    }
    if let Some(extra) = points.next() {
        return Some(format!("Rust has an extra point on {}", extra.date));
    }
    None
}

#[test]
fn the_calculation_answers_every_timeline_of_the_python_tests() {
    let fixtures = fixture("../gains_timeline_functions.json");
    let cases = fixtures["cases"].as_array().unwrap();
    assert!(cases.len() >= 200, "the fixtures look truncated");
    let mut failures = Vec::new();
    let started = Instant::now();
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let inputs = GainsInputs {
            snapshots: case["snapshots"]
                .as_array()
                .unwrap()
                .iter()
                .map(snapshot)
                .collect(),
            flows: case["flows"].as_array().unwrap().iter().map(flow).collect(),
            settlements: case["settlements"]
                .as_array()
                .unwrap()
                .iter()
                .map(settlement)
                .collect(),
            split_ratios: case["split_ratios"]
                .as_array()
                .unwrap()
                .iter()
                .map(split)
                .collect(),
        };
        let rates = rates(&case["rates"]);
        let market = Recorded::new(case);
        let today = day(&case["today"]).unwrap();
        let result = calculate(&query(&case["query"]), inputs, &market, Some(&rates), today);
        let difference = match (&result, case.get("error")) {
            (Err(_), Some(_)) => None,
            (Ok(_), Some(error)) => Some(format!("Python raised {error}, Rust answered")),
            (Err(error), None) => Some(format!("Rust failed: {error}")),
            (Ok(timeline), None) => compare(&case["result"], timeline),
        };
        // Where an error was expected, the calls up to it are what count.
        let difference = difference.or_else(|| {
            if case.get("error").is_some() {
                market.instruments.mismatch.borrow().clone()
            } else {
                market.instruments.difference()
            }
        });
        if let Some(difference) = difference {
            failures.push(format!("{name}: {difference}"));
        }
    }
    eprintln!("{} timelines in {:?}", cases.len(), started.elapsed());
    assert!(
        failures.is_empty(),
        "{} of {} timelines differ from Python:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}
