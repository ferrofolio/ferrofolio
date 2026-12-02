// SPDX-License-Identifier: AGPL-3.0-only

//! The routes that write whole position snapshots (slice P8c), ported from
//! `ferrofolio/infrastructure/controller/routes/settle_manual_investment.py`,
//! `partial_amortize_manual_investment.py`, `unsettle_manual_investment.py`,
//! `settle_pending_flow.py`, `save_commodities.py`, `update_tracked_quotes.py` and
//! `update_tracked_loans.py`.
//!
//! Each runs in one transaction of the database (`Database::write`). The market
//! data they need (fiat rates, metal prices, quotes, crypto asset details) is
//! fetched from the blocking thread of the request, which waits for it, as
//! Python awaits it inside its use case.

use std::sync::{Arc, Mutex};

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use core_app::ports::market::{
    AssetDetailsError, ExchangeRateProvider, MetalPriceProvider, PositionMarket, ProviderError,
};
use core_app::ports::{IdGenerator, LoanCalculatorPort};
use core_app::services::loan_calculator::LoanCalculator;
use core_app::services::manual_historic::{HistoricPorts, ManualHistoricWriter};
use core_app::services::position_snapshot::{ManualPositionSnapshotWriter, SnapshotPorts};
use core_app::use_cases::Refusal;
use core_app::use_cases::manual_investments::{AmortizeRequest, ManualInvestments, SettleRequest};
use core_app::use_cases::save_commodities::SaveCommodities;
use core_app::use_cases::settle_pending_flow::{SettleError, SettlePendingFlow};
use core_app::use_cases::update_tracked::{TrackedResult, UpdateTracked};
use core_domain::commodity::{CommodityRegister, CommodityType, WeightUnit};
use core_domain::datetime::{DateTime, TimeZone};
use core_domain::exchange_rate::{CommodityExchangeRate, ExchangeRates, HistoricMetalRates};
use core_domain::global_position::ProductType;
use core_domain::{Dezimal, Uuid};
use indexmap::IndexMap;
use infra_db::Database;
use infra_db::entity::EntityRepository;
use infra_db::historic::HistoricRepository;
use infra_db::last_fetches::LastFetchesRepository;
use infra_db::manual_position_data::ManualPositionDataRepository;
use infra_db::pending_flows::PendingFlowRepository;
use infra_db::position::PositionRepository;
use infra_db::real_estate::RealEstateRepository;
use infra_db::tracked_updates::TrackedUpdatesRepository;
use infra_db::transactions::TransactionRepository;
use infra_db::virtual_imports::VirtualImportRepository;
use infra_market::Market;
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::gateway::forward;
use crate::pycompat;
use crate::routes::database::{self, Access, Prepared, WriteReply};
use crate::routes::flow_writes::{Stop, member, now_of, object_body, required, uuid_of};
use crate::routes::writes::{
    RandomIds, invalid_request, json_answer, no_content, path_param, python_uuid, refused,
};

pub const SETTLE_PATH: &str = "/api/v1/data/manual/investments/settle";
pub const AMORTIZE_PATH: &str = "/api/v1/data/manual/investments/amortize";
pub const UNSETTLE_PATH: &str = "/api/v1/historic/<entry_id>/unsettle";
pub const SETTLE_PENDING_PATH: &str = "/api/v1/flows/pending/settle";
pub const COMMODITIES_PATH: &str = "/api/v1/commodities";
pub const UPDATE_QUOTES_PATH: &str = "/api/v1/data/manual/positions/update-quotes";
pub const UPDATE_LOANS_PATH: &str = "/api/v1/data/manual/positions/update-loans";

pub(crate) type Work = Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>;

/// Python's `ExchangeRateClient.TIMEOUT`.
const FIAT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// The market data of the writes, fetched from the blocking thread.
#[derive(Debug, Clone)]
pub(crate) struct BlockingMarket {
    market: Arc<Market>,
    runtime: tokio::runtime::Handle,
}

impl BlockingMarket {
    pub(crate) fn of(state: &AppState) -> Self {
        BlockingMarket {
            market: Arc::clone(&state.market),
            runtime: tokio::runtime::Handle::current(),
        }
    }
}

impl PositionMarket for BlockingMarket {
    fn fiat_matrix(&self) -> Result<ExchangeRates, ProviderError> {
        self.runtime
            .block_on(self.market.fiat.get_matrix(FIAT_TIMEOUT))
    }

    fn stored_rates(&self) -> Arc<ExchangeRates> {
        self.market.storage.get()
    }

    fn metal_price(
        &self,
        commodity: CommodityType,
    ) -> Result<Option<CommodityExchangeRate>, ProviderError> {
        self.runtime
            .block_on(self.market.metals.get_price(commodity, None))
    }

    fn instrument_info(
        &self,
        request: core_domain::instrument::InstrumentDataRequest,
    ) -> Option<core_domain::instrument::InstrumentInfo> {
        self.runtime
            .block_on(self.market.instruments.get_info(&request))
    }

    fn crypto_asset_details(
        &self,
        provider_id: &str,
        provider: core_domain::external_integration::ExternalIntegrationId,
    ) -> Result<core_domain::crypto::CryptoAssetDetails, AssetDetailsError> {
        use core_app::ports::market::CryptoAssetInfoProvider;
        let currencies = core_domain::constants::SUPPORTED_CURRENCIES
            .iter()
            .map(|currency| (*currency).to_owned())
            .collect();
        self.runtime
            .block_on(self.market.crypto_assets.get_asset_details(
                provider_id.to_owned(),
                currencies,
                provider,
            ))
    }

    fn historic_metal_rates(
        &self,
        types: &[CommodityType],
    ) -> IndexMap<CommodityType, Option<HistoricMetalRates>> {
        use core_app::ports::market::HistoricMetalPriceProvider;
        let historic = &self.market.historic_metals;
        if !historic.configured() {
            return types.iter().map(|kind| (*kind, None)).collect();
        }
        self.runtime.block_on(async {
            let mut rates = IndexMap::new();
            for kind in types {
                rates.insert(*kind, historic.get_partial_historic_rates(*kind).await);
            }
            rates
        })
    }
}

/// The repositories of one write, borrowed from its database.
pub(crate) struct Repositories<'a> {
    pub positions: PositionRepository<'a>,
    pub manual_data: ManualPositionDataRepository<'a>,
    pub imports: VirtualImportRepository<'a>,
    pub real_estate: RealEstateRepository<'a>,
    pub historic: HistoricRepository<'a>,
    pub transactions: TransactionRepository<'a>,
    pub entities: EntityRepository<'a>,
    pub calculator: LoanCalculator,
}

impl<'a> Repositories<'a> {
    pub(crate) fn new(
        database: &'a Database,
        now: &str,
        today: core_domain::dates::Date,
        ids: &'a RandomIds,
    ) -> Self {
        Repositories {
            positions: PositionRepository::writer(database, today, ids),
            manual_data: ManualPositionDataRepository::new(database),
            imports: VirtualImportRepository::new(database),
            real_estate: RealEstateRepository::new(database),
            historic: HistoricRepository::at(database, now),
            transactions: TransactionRepository::at(database, now),
            entities: EntityRepository::new(database),
            calculator: LoanCalculator::new(Arc::new(core_app::ports::FixedClock(today))),
        }
    }

    pub(crate) fn snapshots(
        &'a self,
        ids: &'a dyn IdGenerator,
        today: core_domain::dates::Date,
    ) -> ManualPositionSnapshotWriter<'a> {
        ManualPositionSnapshotWriter::new(
            SnapshotPorts {
                positions: &self.positions,
                manual_data: &self.manual_data,
                imports: &self.imports,
                shared: &self.imports,
                linked_loans: &self.real_estate,
                loan_calculator: &self.calculator as &dyn LoanCalculatorPort,
                ids,
            },
            today,
        )
    }

    pub(crate) fn historic_ports(&'a self, ids: &'a dyn IdGenerator) -> HistoricPorts<'a> {
        HistoricPorts {
            historic: &self.historic,
            transactions: &self.transactions,
            imports: &self.imports,
            ids,
        }
    }

    pub(crate) fn historic_writer(
        &'a self,
        ids: &'a dyn IdGenerator,
        now: DateTime,
    ) -> ManualHistoricWriter<'a> {
        ManualHistoricWriter::new(self.historic_ports(ids), now)
    }
}

/// Runs a write with its time and today's date, or passes it on.
pub(crate) fn at_now(
    now: &str,
    run: impl FnOnce(DateTime, core_domain::dates::Date) -> WriteReply,
) -> WriteReply {
    let Ok(parsed) = now_of(now) else {
        return WriteReply::PassOn("a time Rust cannot read".to_owned());
    };
    let Some(today) = parsed.date() else {
        return WriteReply::PassOn("a time beyond the calendar".to_owned());
    };
    run(parsed, today)
}

/// `{"code": "NOT_FOUND", "message": message}` with `404`.
fn not_found(message: &str) -> Response {
    json_answer(
        StatusCode::NOT_FOUND,
        &json!({"code": "NOT_FOUND", "message": message}),
    )
}

/// The answers of the manual investments' routes: `str(e)` of their errors.
fn investment_refused(refusal: Refusal) -> WriteReply {
    match refusal {
        // `str(EntityNotFound(entity_id))`.
        Refusal::EntityNotFound(id) => WriteReply::Answer(not_found(&id.to_string())),
        Refusal::ManualInvestmentNotFound(id) => {
            WriteReply::Answer(not_found(&format!("Manual investment not found: {id}")))
        }
        Refusal::ManualHistoricEntryNotFound(id) => {
            WriteReply::Answer(not_found(&format!("Manual historic entry not found: {id}")))
        }
        Refusal::ManualHistoricEntryNotFinal(id) => WriteReply::Answer(json_answer(
            StatusCode::CONFLICT,
            &json!({
                "code": "INVALID_STATE",
                "message": format!("Manual historic entry is not settled: {id}"),
            }),
        )),
        // Every other error is Python's `500`, which Python answers and reports.
        Refusal::PassOn(reason) => WriteReply::PassOn(reason),
        other => WriteReply::PassOn(format!("an error Python answers: {other:?}")),
    }
}

/// `_parse_datetime(value)`: `None` for a falsy value; `datetime.fromisoformat`
/// of a string, a naive time taken in the server's time zone.
fn parse_datetime(value: Option<&Value>, zone: &TimeZone) -> Result<Option<DateTime>, Stop> {
    let Some(value) = value.filter(|value| pycompat::truthy(value)) else {
        return Ok(None);
    };
    let Value::String(text) = value else {
        return Err(Stop::PassOn("a time that is not a string".to_owned()));
    };
    let parsed = DateTime::from_isoformat(text)
        .map_err(|_| Stop::PassOn("a time Python reads with its message".to_owned()))?;
    if parsed.is_aware() {
        return Ok(Some(parsed));
    }
    // `replace(tzinfo=tzlocal())` keeps the wall time; a wall time the change of
    // the clocks skips is left to Python.
    let localized = parsed
        .localize(zone)
        .map_err(|_| Stop::PassOn("a time at the ends of the calendar".to_owned()))?;
    if !localized.isoformat().starts_with(&parsed.isoformat()) {
        return Err(Stop::PassOn("a local time the clocks skip".to_owned()));
    }
    Ok(Some(localized))
}

/// `_dez(value)`: `None` for `None`, else `Dezimal(str(value))`.
fn dez(value: Option<&Value>) -> Result<Option<Dezimal>, Stop> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value @ (Value::String(_) | Value::Number(_))) => {
            Ok(Some(crate::routes::writes::amount(value)?))
        }
        Some(_) => Err(Stop::PassOn("an amount of another type".to_owned())),
    }
}

fn create_flag(body: &Map<String, Value>, key: &str) -> bool {
    body.get(key).is_some_and(pycompat::truthy)
}

/// The common head of the settle and amortize bodies.
fn investment_ids(body: &Map<String, Value>) -> Result<(Uuid, Uuid, ProductType), Stop> {
    let entity_id = uuid_of(required(body, "entity_id")?)?;
    let entry_id = uuid_of(required(body, "entry_id")?)?;
    let product_type = member(
        required(body, "product_type")?,
        "ProductType",
        ProductType::from_value,
    )?;
    let parse = |text: String| Uuid::parse_str(&text).map_err(|_| Stop::PassOn("an id".to_owned()));
    Ok((parse(entity_id)?, parse(entry_id)?, product_type))
}

fn settle_request(body: &Map<String, Value>, zone: &TimeZone) -> Result<SettleRequest, Stop> {
    let (entity_id, entry_id, product_type) = investment_ids(body)?;
    Ok(SettleRequest {
        entity_id,
        entry_id,
        product_type,
        maturity: parse_datetime(body.get("maturity"), zone)?,
        interests: dez(body.get("interests"))?,
        fees: dez(body.get("fees"))?.unwrap_or(Dezimal::ZERO),
        retentions: dez(body.get("retentions"))?.unwrap_or(Dezimal::ZERO),
        pending_capital: dez(body.get("pending_capital"))?.unwrap_or(Dezimal::ZERO),
        create_investment_tx: create_flag(body, "create_investment_tx"),
    })
}

fn amortize_request(body: &Map<String, Value>, zone: &TimeZone) -> Result<AmortizeRequest, Stop> {
    let (entity_id, entry_id, product_type) = investment_ids(body)?;
    let amount = dez(Some(required(body, "amount")?))?;
    Ok(AmortizeRequest {
        entity_id,
        entry_id,
        product_type,
        amount,
        date: parse_datetime(body.get("date"), zone)?,
        interests: dez(body.get("interests"))?.unwrap_or(Dezimal::ZERO),
        fees: dez(body.get("fees"))?.unwrap_or(Dezimal::ZERO),
        retentions: dez(body.get("retentions"))?.unwrap_or(Dezimal::ZERO),
        create_investment_tx: create_flag(body, "create_investment_tx"),
    })
}

/// Runs one of the manual investments' use cases.
fn with_investments(
    database: &Database,
    now: &str,
    run: impl FnOnce(&ManualInvestments<'_>, &DateTime) -> Result<(), Refusal>,
) -> WriteReply {
    at_now(now, |parsed, today| {
        let ids = RandomIds;
        let repositories = Repositories::new(database, now, today, &ids);
        let use_case = ManualInvestments {
            entities: &repositories.entities,
            historic: repositories.historic_ports(&ids),
            snapshots: repositories.snapshots(&ids, today),
            today,
        };
        match run(&use_case, &parsed) {
            Ok(()) => WriteReply::Commit(no_content()),
            Err(refusal) => investment_refused(refusal),
        }
    })
}

/// `POST /api/v1/data/manual/investments/settle`.
pub async fn settle_manual_investment(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Write, |state, parts, body| {
        let request = match object_body(parts, body)
            .and_then(|body| settle_request(&body, &state.time_zone))
        {
            Ok(request) => request,
            Err(stop) => return stop.prepared(),
        };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            with_investments(database, now, |use_case, now| {
                use_case.settle(&request, now)
            })
        }) as Work)
    })
    .await
}

/// `POST /api/v1/data/manual/investments/amortize`.
pub async fn amortize_manual_investment(
    State(state): State<AppState>,
    request: Request,
) -> Response {
    database::serve_body(&state, request, Access::Write, |state, parts, body| {
        let request = match object_body(parts, body)
            .and_then(|body| amortize_request(&body, &state.time_zone))
        {
            Ok(request) => request,
            Err(stop) => return stop.prepared(),
        };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            with_investments(database, now, |use_case, now| {
                use_case.amortize(&request, now)
            })
        }) as Work)
    })
    .await
}

/// `POST /api/v1/historic/<entry_id>/unsettle`.
pub async fn unsettle_manual_investment(
    State(state): State<AppState>,
    request: Request,
) -> Response {
    let Some(raw_id) = path_param(&request, 0) else {
        return forward(State(state), request).await;
    };
    database::serve_body(&state, request, Access::Write, move |_, _, _| {
        let id = match python_uuid(&raw_id) {
            Ok(id) => id,
            Err(message) => return Prepared::answer(invalid_request(&message)),
        };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            with_investments(database, now, |use_case, now| use_case.unsettle(id, now))
        }) as Work)
    })
    .await
}

/// `POST /api/v1/flows/pending/settle`.
pub async fn settle_pending_flow(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Write, |state, parts, body| {
        let ids = object_body(parts, body).and_then(|body| {
            let flow = uuid_of(required(&body, "flow_id")?)?;
            let account = uuid_of(required(&body, "account_id")?)?;
            Ok((flow, account))
        });
        let (flow_id, account_id) = match ids {
            Ok((flow, account)) => match (Uuid::parse_str(&flow), Uuid::parse_str(&account)) {
                (Ok(flow), Ok(account)) => (flow, account),
                _ => return Prepared::PassOn("an id".to_owned()),
            },
            Err(stop) => return stop.prepared(),
        };
        let market = BlockingMarket::of(state);
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            at_now(now, |parsed, today| {
                let ids = RandomIds;
                let repositories = Repositories::new(database, now, today, &ids);
                let flows = PendingFlowRepository::new(database);
                let use_case = SettlePendingFlow {
                    flows: &flows,
                    market: &market,
                    snapshots: repositories.snapshots(&ids, today),
                };
                match use_case.execute(flow_id, account_id, &parsed) {
                    Ok(()) => WriteReply::Commit(no_content()),
                    Err(SettleError::InvalidValue(message)) => {
                        WriteReply::Answer(invalid_request(&message))
                    }
                    Err(SettleError::Refused(Refusal::FlowNotFound)) => {
                        WriteReply::Answer(not_found("Flow not found"))
                    }
                    Err(SettleError::Refused(Refusal::ManualAccountNotFound(_))) => {
                        WriteReply::Answer(not_found("Account not found"))
                    }
                    Err(SettleError::Refused(Refusal::PassOn(reason))) => {
                        WriteReply::PassOn(reason)
                    }
                    Err(SettleError::Refused(other)) => {
                        WriteReply::PassOn(format!("an error Python answers: {other:?}"))
                    }
                }
            })
        }) as Work)
    })
    .await
}

/// A `CommodityRegister(**reg)` Rust reads as pydantic does: the fields of the
/// right JSON types only; anything pydantic coerces or rejects, and unknown
/// keys, are left to Python, which answers them with its messages.
fn commodity_register(value: &Value) -> Result<CommodityRegister, String> {
    let Value::Object(fields) = value else {
        return Err("a register that is not an object".to_owned());
    };
    const KEYS: [&str; 8] = [
        "name",
        "type",
        "amount",
        "unit",
        "market_value",
        "initial_investment",
        "average_buy_price",
        "currency",
    ];
    if fields.keys().any(|key| !KEYS.contains(&key.as_str())) {
        return Err("an unknown field".to_owned());
    }
    let text = |key: &str| match fields.get(key) {
        Some(Value::String(text)) => Ok(text.clone()),
        _ => Err(format!("a {key} pydantic reads")),
    };
    // `Dezimal(value)`: `Decimal(str(float))`, an int, or `Decimal(str)`.
    let amount = |key: &str| -> Result<Option<Dezimal>, String> {
        match fields.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value @ (Value::String(_) | Value::Number(_))) => {
                crate::routes::writes::amount(value)
                    .map(Some)
                    .map_err(|_| format!("a {key} Python reads"))
            }
            Some(_) => Err(format!("a {key} pydantic rejects")),
        }
    };
    let currency = match fields.get("currency") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return Err("a currency pydantic reads".to_owned()),
    };
    Ok(CommodityRegister {
        name: text("name")?,
        r#type: CommodityType::from_value(&text("type")?).ok_or("a type pydantic rejects")?,
        amount: amount("amount")?.ok_or("an amount pydantic rejects")?,
        unit: WeightUnit::from_value(&text("unit")?).ok_or("a unit pydantic rejects")?,
        market_value: amount("market_value")?,
        initial_investment: amount("initial_investment")?,
        average_buy_price: amount("average_buy_price")?,
        currency,
    })
}

/// `SaveCommoditiesImpl._lock`: one save at a time.
static COMMODITIES_LOCK: Mutex<()> = Mutex::new(());
/// The locks of the tracked updates.
static QUOTES_LOCK: Mutex<()> = Mutex::new(());
static LOANS_LOCK: Mutex<()> = Mutex::new(());

fn already_executing() -> WriteReply {
    WriteReply::Answer(json_answer(
        StatusCode::CONFLICT,
        &json!({"code": "ALREADY_EXECUTING"}),
    ))
}

/// `POST /api/v1/commodities`.
pub async fn save_commodities(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Write, |state, parts, body| {
        let body = match object_body(parts, body) {
            Ok(body) => body,
            Err(stop) => return stop.prepared(),
        };
        let registers = match body.get("registers") {
            None => Vec::new(),
            Some(Value::Array(items)) => {
                match items
                    .iter()
                    .map(commodity_register)
                    .collect::<Result<Vec<_>, _>>()
                {
                    Ok(registers) => registers,
                    Err(reason) => return Prepared::PassOn(reason),
                }
            }
            Some(_) => return Prepared::PassOn("registers that are not a list".to_owned()),
        };
        let market = BlockingMarket::of(state);
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let Ok(_guard) = COMMODITIES_LOCK.try_lock() else {
                return already_executing();
            };
            at_now(now, |parsed, today| {
                let ids = RandomIds;
                let positions = PositionRepository::writer(database, today, &ids);
                let last_fetches = LastFetchesRepository::new(database);
                let use_case = SaveCommodities {
                    positions: &positions,
                    last_fetches: &last_fetches,
                    market: &market,
                    ids: &ids,
                };
                match use_case.execute(&registers, &parsed) {
                    Ok(()) => WriteReply::Commit(no_content()),
                    Err(refusal) => refused(refusal),
                }
            })
        }) as Work)
    })
    .await
}

/// The answer of the tracked updates.
fn tracked_answer(result: &TrackedResult) -> Response {
    let entities: Vec<String> = result
        .changed_entities
        .iter()
        .map(Uuid::to_string)
        .collect();
    json_answer(
        StatusCode::OK,
        &json!({
            "hadTracked": result.had_tracked,
            "changed": !result.changed_entities.is_empty(),
            "changedEntities": entities,
            "throttled": result.throttled,
        }),
    )
}

async fn tracked(
    state: &AppState,
    request: Request,
    lock: &'static Mutex<()>,
    quotes: bool,
) -> Response {
    database::serve_body(state, request, Access::Write, move |state, _, _| {
        let market = BlockingMarket::of(state);
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let Ok(_guard) = lock.try_lock() else {
                return already_executing();
            };
            at_now(now, |parsed, today| {
                let ids = RandomIds;
                let repositories = Repositories::new(database, now, today, &ids);
                let throttle = TrackedUpdatesRepository::new(database);
                let use_case = UpdateTracked {
                    throttle: &throttle,
                    manual_data: &repositories.manual_data,
                    market: &market,
                    snapshots: repositories.snapshots(&ids, today),
                };
                let result = if quotes {
                    use_case.quotes(&parsed)
                } else {
                    use_case.loans(&parsed, today)
                };
                match result {
                    // Python records the run with `skip_last_update`; only the
                    // snapshots record a change of the data.
                    Ok(result) if result.wrote => WriteReply::Commit(tracked_answer(&result)),
                    Ok(result) if result.throttled => WriteReply::Answer(tracked_answer(&result)),
                    Ok(result) => WriteReply::CommitUnversioned(tracked_answer(&result)),
                    Err(refusal) => refused(refusal),
                }
            })
        }) as Work)
    })
    .await
}

/// `POST /api/v1/data/manual/positions/update-quotes`.
pub async fn update_tracked_quotes(State(state): State<AppState>, request: Request) -> Response {
    tracked(&state, request, &QUOTES_LOCK, true).await
}

/// `POST /api/v1/data/manual/positions/update-loans`.
pub async fn update_tracked_loans(State(state): State<AppState>, request: Request) -> Response {
    tracked(&state, request, &LOANS_LOCK, false).await
}
