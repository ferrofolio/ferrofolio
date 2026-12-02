// SPDX-License-Identifier: AGPL-3.0-only

//! `GET /api/v1/networth-timeline` and `GET /api/v1/gains-timeline`, ported from
//! `ferrofolio/infrastructure/controller/routes/networth_timeline.py` and
//! `gains_timeline.py`.
//!
//! Both read the database and convert with the server's stored exchange rates
//! (`infra_market::Market`), as Python converts with its stored rates:
//!
//! - The net worth timeline computes and stores its points on the request path
//!   unless the request asks for `no_calculation` (since slice P8c in Rust too),
//!   then reads the stored points and the real estate.
//! - The gains timeline revalues commodities with historic metal prices, which
//!   Rust fetches from the source `METAL_RATES_URL` names as Python does, and
//!   prices replayed stocks and funds with the instrument providers' prices and
//!   splits, which it caches in the database as Python does (since slice P8b).
//!
//! Parameters are read in the route's order with its messages; values Python
//! upper-cases beyond ASCII, and a product type the domain rejects with a
//! pydantic message, are passed on.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::request::Parts;
use axum::response::Response;
use core_app::ports::InstrumentPriceHistoryPort;
use core_app::ports::ReadError;
use core_app::ports::market::HistoricMetalPriceProvider;
use core_app::ports::market::{HistoryAnswer, ProviderUnavailable};
use core_app::use_cases::get_gains_timeline::{
    GetGainsTimeline, HistoricRates, InstrumentHistory, MarketData,
};
use core_app::use_cases::get_networth_timeline::{ComputeNetworthTimeline, GetNetworthTimeline};
use core_domain::commodity::CommodityType;
use core_domain::dates::Date;
use core_domain::gains_timeline::{
    FixedIncomeAccrual, GAINS_PRODUCT_TYPES, GainsAssetFilter, GainsCalculationMode, GainsMetrics,
    GainsTimeline, GainsTimelineQuery,
};
use core_domain::global_position::{EquityType, ProductType};
use core_domain::instrument::{InstrumentDataRequest, InstrumentSplit};
use core_domain::networth_timeline::{NetworthTimeline, NetworthTimelineQuery};
use core_domain::{Uuid, pyuuid};
use infra_db::Database;
use infra_db::entity::EntityRepository;
use infra_db::gains_timeline::GainsTimelineRepository;
use infra_db::instrument_history::InstrumentHistoryRepository;
use infra_db::networth_timeline::NetworthTimelineRepository;
use infra_db::real_estate::RealEstateRepository;
use infra_market::instrument::InstrumentProviderAdapter;
use infra_market::metal::HistoricMetalPriceClient;
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::pycompat::{self, repr_str};
use crate::routes::database::{self, Access, Prepared, Reply, WriteReply};
use crate::routes::pyjson::{amount, optional_amount, respond};
use crate::routes::writes::RandomIds;

pub const NETWORTH_PATH: &str = "/api/v1/networth-timeline";
pub const GAINS_PATH: &str = "/api/v1/gains-timeline";

const INVALID_DATE: &str = "Invalid date format. Use YYYY-MM-DD.";
const REVERSED_RANGE: &str = "from_date must be before or equal to to_date";

/// A request Rust reads, or one it leaves to Python before reading the database.
#[derive(Debug)]
enum Parsed<T> {
    Query(T),
    PassOn(&'static str),
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::InvalidRequest(message.into())
}

fn first(query: &str, name: &str) -> Option<String> {
    pycompat::query_values(query, name).into_iter().next()
}

/// `from_date` and `to_date`: `date.fromisoformat` of each truthy value, then
/// the order of the two.
fn date_range(query: &str) -> Result<(Option<Date>, Option<Date>), ApiError> {
    let date = |name: &str| -> Result<Option<Date>, ApiError> {
        match first(query, name).filter(|text| !text.is_empty()) {
            None => Ok(None),
            Some(text) => pycompat::iso_date(&text)
                .map(Some)
                .map_err(|_| invalid(INVALID_DATE)),
        }
    };
    let from_date = date("from_date")?;
    let to_date = date("to_date")?;
    if let (Some(from), Some(to)) = (from_date, to_date)
        && from > to
    {
        return Err(invalid(REVERSED_RANGE));
    }
    Ok((from_date, to_date))
}

/// The net worth route's reading of `request.args`.
fn parse_networth(query: &str) -> Result<Parsed<NetworthTimelineQuery>, ApiError> {
    let base_currency = first(query, "base_currency").unwrap_or_default();
    // `.lower() in ("true", "1", "yes")`: no letter beyond ASCII lowers to one
    // of these.
    let no_calculation = first(query, "no_calculation")
        .is_some_and(|value| matches!(value.to_ascii_lowercase().as_str(), "true" | "1" | "yes"));
    if base_currency.is_empty() {
        return Err(invalid("base_currency is required."));
    }
    let (from_date, to_date) = date_range(query)?;
    Ok(Parsed::Query(NetworthTimelineQuery {
        base_currency,
        from_date,
        to_date,
        no_calculation,
    }))
}

/// `Enum(value.upper())` of the route: `None` for a value beyond ASCII, which
/// Python upper-cases with its own Unicode tables.
fn upper_ascii(value: &str) -> Option<String> {
    value.is_ascii().then(|| value.to_ascii_uppercase())
}

/// The gains route's reading of `request.args`.
fn parse_gains(query: &str) -> Result<Parsed<GainsTimelineQuery>, ApiError> {
    let base_currency = first(query, "base_currency").unwrap_or_default();
    let raw_product_types = pycompat::query_values(query, "product_type");
    let raw_assets = pycompat::query_values(query, "asset");
    let mut portfolio_names: Vec<String> = pycompat::query_values(query, "portfolio")
        .into_iter()
        .filter(|name| !name.is_empty())
        .collect();
    portfolio_names.sort();
    portfolio_names.dedup();
    let raw_equity_types = pycompat::query_values(query, "equity_type");
    let raw_wallet_ids = pycompat::query_values(query, "wallet_id");
    if base_currency.is_empty() {
        return Err(invalid("base_currency is required."));
    }
    if raw_product_types.is_empty() && raw_assets.is_empty() {
        return Err(invalid("At least one product_type or asset is required."));
    }
    let product_type = |raw: &str| {
        ProductType::from_value(raw)
            .ok_or_else(|| invalid(format!("{} is not a valid ProductType", repr_str(raw))))
    };
    // `None` for a whole product type, the asset keys otherwise, in the order of
    // the dict Python builds.
    let mut filters: Vec<(ProductType, Option<Vec<String>>)> = Vec::new();
    for raw in &raw_product_types {
        let product = product_type(raw)?;
        match filters.iter_mut().find(|(known, _)| *known == product) {
            Some(entry) => entry.1 = None,
            None => filters.push((product, None)),
        }
    }
    for raw in &raw_assets {
        let (product_raw, asset_key) = raw.split_once(':').unwrap_or((raw, ""));
        if !raw.contains(':') || product_raw.is_empty() || asset_key.is_empty() {
            return Err(invalid("Invalid asset. Use PRODUCT_TYPE:ASSET_KEY."));
        }
        let product = product_type(product_raw)?;
        let index = match filters.iter().position(|(known, _)| *known == product) {
            Some(index) => index,
            None => {
                filters.push((product, None));
                filters.len() - 1
            }
        };
        if let Some((_, keys)) = filters.get_mut(index) {
            let keys = keys.get_or_insert_with(Vec::new);
            if !keys.iter().any(|key| key == asset_key) {
                keys.push(asset_key.to_owned());
            }
        }
    }
    let has = |wanted: ProductType| filters.iter().any(|(known, _)| *known == wanted);
    if !portfolio_names.is_empty() && !has(ProductType::Fund) {
        return Err(invalid(
            "portfolio requires FUND as a product_type or asset.",
        ));
    }
    let mut equity_types = Vec::new();
    for raw in &raw_equity_types {
        let Some(value) = upper_ascii(raw) else {
            return Ok(Parsed::PassOn("an equity type beyond ASCII"));
        };
        equity_types.push(
            EquityType::from_value(&value).ok_or_else(|| {
                invalid(format!("{} is not a valid EquityType", repr_str(&value)))
            })?,
        );
    }
    if !equity_types.is_empty() && !has(ProductType::StockEtf) {
        return Err(invalid(
            "equity_type requires STOCK_ETF as a product_type or asset.",
        ));
    }
    let mut wallet_ids: Vec<Uuid> = Vec::new();
    for raw in &raw_wallet_ids {
        let canonical = pyuuid::parse(raw).map_err(invalid)?;
        let id = Uuid::parse_str(&canonical).map_err(|error| invalid(error.to_string()))?;
        if !wallet_ids.contains(&id) {
            wallet_ids.push(id);
        }
    }
    wallet_ids.sort_by_key(Uuid::to_string);
    if !wallet_ids.is_empty() && !has(ProductType::Crypto) {
        return Err(invalid(
            "wallet_id requires CRYPTO as a product_type or asset.",
        ));
    }
    let mut assets = Vec::with_capacity(filters.len());
    for (product_type, keys) in filters {
        // pydantic wraps the error of `__post_init__` in its own message.
        if !GAINS_PRODUCT_TYPES.contains(&product_type) {
            return Ok(Parsed::PassOn("a product type without gains"));
        }
        let mut asset_keys = keys.unwrap_or_default();
        asset_keys.sort();
        assets.push(GainsAssetFilter {
            product_type,
            asset_keys,
            portfolio_names: if product_type == ProductType::Fund {
                portfolio_names.clone()
            } else {
                Vec::new()
            },
            equity_types: if product_type == ProductType::StockEtf {
                equity_types.clone()
            } else {
                Vec::new()
            },
            wallet_ids: if product_type == ProductType::Crypto {
                wallet_ids.clone()
            } else {
                Vec::new()
            },
        });
    }
    let mut entities = Vec::new();
    for raw in pycompat::query_values(query, "entity") {
        let id = pyuuid::parse(&raw)
            .ok()
            .and_then(|canonical| Uuid::parse_str(&canonical).ok())
            .ok_or_else(|| invalid(format!("Invalid entity UUID: {raw}")))?;
        entities.push(id);
    }
    let (from_date, to_date) = date_range(query)?;
    let accrual = first(query, "accrue_fixed_income").unwrap_or_else(|| "NONE".to_owned());
    let Some(accrual) = upper_ascii(&accrual) else {
        return Ok(Parsed::PassOn("an accrual beyond ASCII"));
    };
    let accrue_fixed_income = FixedIncomeAccrual::from_value(&accrual)
        .ok_or_else(|| invalid("Invalid accrue_fixed_income. Use NONE, NET, or GROSS."))?;
    let mode = first(query, "calculation_mode").unwrap_or_else(|| "HYBRID".to_owned());
    let Some(mode) = upper_ascii(&mode) else {
        return Ok(Parsed::PassOn("a calculation mode beyond ASCII"));
    };
    let calculation_mode = GainsCalculationMode::from_value(&mode)
        .ok_or_else(|| invalid("Invalid calculation_mode. Use HYBRID or SNAPSHOTS."))?;
    Ok(Parsed::Query(GainsTimelineQuery {
        assets,
        base_currency,
        entities: (!entities.is_empty()).then_some(entities),
        from_date,
        to_date,
        accrue_fixed_income,
        calculation_mode,
    }))
}

/// The market data of the gains timeline: the historic metal prices of the
/// source `METAL_RATES_URL` names, fetched as Python fetches them (none without
/// one), the instrument providers' daily prices and splits, and their cache in
/// the database the request reads.
#[derive(Debug)]
struct ServerMarketData<'a> {
    historic: Arc<HistoricMetalPriceClient>,
    storage: InstrumentHistoryRepository<'a>,
    runtime: tokio::runtime::Handle,
}

/// The adapter's calls, made from the blocking thread of the calculation, which
/// waits for them.
#[derive(Debug)]
struct BlockingInstruments {
    adapter: Arc<InstrumentProviderAdapter>,
    runtime: tokio::runtime::Handle,
}

impl InstrumentHistory for BlockingInstruments {
    fn get_history(
        &self,
        request: &InstrumentDataRequest,
        from_date: Date,
        to_date: Date,
        preferred_symbol: Option<&str>,
        preferred_source: Option<&str>,
    ) -> Result<Result<HistoryAnswer, ProviderUnavailable>, ReadError> {
        Ok(self.runtime.block_on(self.adapter.history(
            request,
            from_date,
            to_date,
            preferred_symbol,
            preferred_source,
        )))
    }

    fn get_splits(
        &self,
        request: &InstrumentDataRequest,
        from_date: Date,
        to_date: Date,
        preferred_symbol: Option<&str>,
        preferred_source: Option<&str>,
    ) -> Result<Option<Vec<InstrumentSplit>>, ReadError> {
        Ok(self.runtime.block_on(self.adapter.splits(
            request,
            from_date,
            to_date,
            preferred_symbol,
            preferred_source,
        )))
    }
}

#[derive(Debug)]
struct GainsMarket<'a> {
    data: ServerMarketData<'a>,
    instruments: BlockingInstruments,
}

impl MarketData for GainsMarket<'_> {
    fn historic_metal_rates(&self, types: &[CommodityType]) -> Result<HistoricRates, ReadError> {
        let historic = &self.data.historic;
        if !historic.configured() {
            return Ok(types.iter().map(|commodity| (*commodity, None)).collect());
        }
        // Runs on the blocking pool, which may wait for the runtime. Python asks
        // for every type at once (`asyncio.gather`).
        Ok(self.data.runtime.block_on(async {
            let mut fetches = Vec::new();
            for commodity in types {
                let client = Arc::clone(historic);
                let commodity = *commodity;
                fetches.push((
                    commodity,
                    tokio::spawn(async move { client.get_partial_historic_rates(commodity).await }),
                ));
            }
            let mut rates = HistoricRates::new();
            for (commodity, fetch) in fetches {
                rates.insert(commodity, fetch.await.ok().flatten());
            }
            rates
        }))
    }

    fn instrument_history(&self) -> Option<&dyn InstrumentHistory> {
        Some(&self.instruments)
    }

    fn instrument_storage(&self) -> Option<&dyn InstrumentPriceHistoryPort> {
        Some(&self.data.storage)
    }
}

/// `GET /api/v1/networth-timeline`: a request without `no_calculation` first
/// computes and stores the points that are new or stale, in a transaction that
/// leaves the data version as it is (`tx(skip_last_update=True)`).
pub async fn get_networth_timeline(State(state): State<AppState>, request: Request) -> Response {
    let query = request.uri().query().unwrap_or_default().to_owned();
    let computes = matches!(
        parse_networth(&query),
        Ok(Parsed::Query(NetworthTimelineQuery {
            no_calculation: false,
            ..
        }))
    );
    if !computes {
        return database::serve(&state, request, prepare_networth).await;
    }
    database::serve_body(&state, request, Access::Write, move |state, _, _| {
        let Ok(Parsed::Query(parsed)) = parse_networth(&query) else {
            return Prepared::PassOn("a query Rust reads otherwise".to_owned());
        };
        let clock = state.clock.clone();
        let rates = state.market.storage.get();
        let market = crate::routes::position_writes::BlockingMarket::of(state);
        Prepared::Work(Box::new(move |database: &Database, _now: &str| {
            let points = NetworthTimelineRepository::new(database);
            let real_estate = RealEstateRepository::new(database);
            let entities = EntityRepository::new(database);
            let compute = ComputeNetworthTimeline {
                store: &points,
                entities: &entities,
                real_estate: &real_estate,
                market: &market,
                rates: &rates,
                clock: clock.as_ref(),
            };
            let wrote = match compute.execute(&parsed.base_currency) {
                Ok(wrote) => wrote,
                Err(ReadError::Unreadable(reason)) => return WriteReply::PassOn(reason),
                Err(ReadError::Failed(error)) => {
                    return WriteReply::PassOn(format!("a failed write: {error}"));
                }
            };
            let use_case =
                GetNetworthTimeline::new(&points, &real_estate, Some(&rates), clock.as_ref());
            match reply(use_case.read(&parsed), networth_json) {
                Reply::Answer(response) if wrote => WriteReply::CommitUnversioned(response),
                Reply::Answer(response) => WriteReply::Answer(response),
                Reply::PassOn(reason) => WriteReply::PassOn(reason),
            }
        })
            as Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>)
    })
    .await
}

/// `GET /api/v1/gains-timeline`.
pub async fn get_gains_timeline(State(state): State<AppState>, request: Request) -> Response {
    database::serve(&state, request, prepare_gains).await
}

/// The reply to a use case's result: every error is left to Python, which reads
/// the same data and computes what Rust cannot.
fn reply<T>(result: Result<T, ReadError>, body: impl FnOnce(&T) -> Option<Value>) -> Reply {
    match result {
        Ok(value) => match body(&value) {
            Some(body) => Reply::Answer(respond(&body)),
            None => Reply::PassOn("an amount a float cannot hold".to_owned()),
        },
        Err(ReadError::Unreadable(reason)) => Reply::PassOn(reason),
        Err(ReadError::Failed(error)) => {
            tracing::warn!(%error, "reading a timeline failed");
            Reply::PassOn("a read that failed".to_owned())
        }
    }
}

fn prepare_networth(
    state: &AppState,
    parts: &Parts,
) -> Result<impl FnOnce(&Database) -> Reply + Send + use<>, ApiError> {
    let parsed = parse_networth(parts.uri.query().unwrap_or_default())?;
    let clock = state.clock.clone();
    let rates = state.market.storage.get();
    Ok(move |database: &Database| {
        let query = match parsed {
            Parsed::Query(query) => query,
            Parsed::PassOn(reason) => return Reply::PassOn(reason.to_owned()),
        };
        let points = NetworthTimelineRepository::new(database);
        let real_estate = RealEstateRepository::new(database);
        let use_case =
            GetNetworthTimeline::new(&points, &real_estate, Some(&rates), clock.as_ref());
        reply(use_case.read(&query), networth_json)
    })
}

fn prepare_gains(
    state: &AppState,
    parts: &Parts,
) -> Result<impl FnOnce(&Database) -> Reply + Send + use<>, ApiError> {
    let parsed = parse_gains(parts.uri.query().unwrap_or_default())?;
    let clock = state.clock.clone();
    let time_zone = state.time_zone.clone();
    let historic = Arc::clone(&state.market.historic_metals);
    let instruments = Arc::clone(&state.market.instruments);
    let runtime = tokio::runtime::Handle::current();
    let rates = state.market.storage.get();
    Ok(move |database: &Database| {
        let query = match parsed {
            Parsed::Query(query) => query,
            Parsed::PassOn(reason) => return Reply::PassOn(reason.to_owned()),
        };
        let ids = RandomIds;
        let market = GainsMarket {
            data: ServerMarketData {
                historic,
                storage: InstrumentHistoryRepository::new(database, &ids),
                runtime: runtime.clone(),
            },
            instruments: BlockingInstruments {
                adapter: instruments,
                runtime,
            },
        };
        let port = GainsTimelineRepository::new(database, &time_zone);
        let entities = EntityRepository::new(database);
        let use_case =
            GetGainsTimeline::new(&port, &entities, &market, Some(&rates), clock.as_ref());
        reply(use_case.execute(&query), gains_json)
    })
}

/// `jsonify` of the net worth timeline.
fn networth_json(timeline: &NetworthTimeline) -> Option<Value> {
    let points = timeline
        .points
        .iter()
        .map(|point| {
            let breakdown = point
                .breakdown
                .iter()
                .map(|(key, value)| Some((key.clone(), amount(*value)?)))
                .collect::<Option<Map<String, Value>>>()?;
            Some(json!({
                "date": point.date.to_string(),
                "total": amount(point.total)?,
                "breakdown": breakdown,
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(json!({ "currency": timeline.currency, "points": points }))
}

/// `_serialize_metrics`.
fn metrics_json(metrics: &GainsMetrics) -> Option<Map<String, Value>> {
    let mut map = Map::new();
    map.insert("value".to_owned(), amount(metrics.value)?);
    map.insert("cost_basis".to_owned(), amount(metrics.cost_basis)?);
    map.insert(
        "net_contributions".to_owned(),
        amount(metrics.net_contributions)?,
    );
    map.insert("gain".to_owned(), optional_amount(metrics.gain)?);
    map.insert(
        "period_return".to_owned(),
        optional_amount(metrics.period_return)?,
    );
    map.insert("index".to_owned(), optional_amount(metrics.index)?);
    Some(map)
}

/// A rate Python carries as `Dezimal(str(float))`, written as that float.
fn rate(value: Option<f64>) -> Option<Value> {
    match value {
        None => Some(Value::Null),
        Some(value) => value.is_finite().then(|| json!(value)),
    }
}

/// `jsonify` of the gains timeline.
fn gains_json(timeline: &GainsTimeline) -> Option<Value> {
    let points = timeline
        .points
        .iter()
        .map(|point| {
            let mut entry = metrics_json(&point.metrics)?;
            let breakdown = point
                .breakdown
                .iter()
                .map(|(key, metrics)| Some((key.clone(), Value::Object(metrics_json(metrics)?))))
                .collect::<Option<Map<String, Value>>>()?;
            entry.insert("date".to_owned(), Value::String(point.date.to_string()));
            entry.insert("breakdown".to_owned(), Value::Object(breakdown));
            entry.insert("estimated".to_owned(), Value::Bool(point.estimated));
            Some(Value::Object(entry))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(json!({
        "currency": timeline.currency,
        "method": timeline.method.as_str(),
        "basis": timeline.basis.as_str(),
        "quality": timeline.quality.as_str(),
        "basis_status": timeline.basis_status.as_str(),
        "xirr": rate(timeline.xirr)?,
        "annualized_xirr": rate(timeline.annualized_xirr)?,
        "opening_value": optional_amount(timeline.opening_value)?,
        "warnings": timeline.warnings.iter().map(|warning| warning.as_str()).collect::<Vec<_>>(),
        "not_applicable_reasons": timeline
            .not_applicable_reasons
            .iter()
            .map(|reason| reason.as_str())
            .collect::<Vec<_>>(),
        "points": points,
    }))
}

/// A 400 of the route, for the tests.
#[cfg(test)]
fn message<T: std::fmt::Debug>(result: Result<T, ApiError>) -> String {
    match result {
        Err(ApiError::InvalidRequest(message)) => message,
        other => panic!("{other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_networth_query_like_the_python_route() {
        assert_eq!(message(parse_networth("")), "base_currency is required.");
        assert_eq!(
            message(parse_networth("base_currency=EUR&from_date=2026-13-01")),
            INVALID_DATE
        );
        assert!(matches!(
            parse_networth("base_currency=EUR"),
            Ok(Parsed::Query(NetworthTimelineQuery {
                no_calculation: false,
                ..
            }))
        ));
        let Ok(Parsed::Query(query)) =
            parse_networth("base_currency=EUR&no_calculation=YES&to_date=20260101")
        else {
            panic!("not read");
        };
        assert_eq!(
            query.to_date.map(|day| day.to_string()).as_deref(),
            Some("2026-01-01")
        );
    }

    #[test]
    fn reads_the_gains_query_like_the_python_route() {
        assert_eq!(
            message(parse_gains("base_currency=EUR")),
            "At least one product_type or asset is required."
        );
        assert_eq!(
            message(parse_gains("base_currency=EUR&product_type=STOCK")),
            "'STOCK' is not a valid ProductType"
        );
        assert_eq!(
            message(parse_gains("base_currency=EUR&asset=FUND")),
            "Invalid asset. Use PRODUCT_TYPE:ASSET_KEY."
        );
        assert!(matches!(
            parse_gains("base_currency=EUR&product_type=ACCOUNT"),
            Ok(Parsed::PassOn(_))
        ));
        let Ok(Parsed::Query(query)) = parse_gains(
            "base_currency=EUR&product_type=STOCK_ETF&asset=STOCK_ETF:B&asset=STOCK_ETF:A&equity_type=etf",
        ) else {
            panic!("not read");
        };
        let [filter] = query.assets.as_slice() else {
            panic!("one filter");
        };
        assert_eq!(filter.asset_keys, ["A", "B"]);
        assert_eq!(filter.equity_types, [EquityType::Etf]);
    }
}
