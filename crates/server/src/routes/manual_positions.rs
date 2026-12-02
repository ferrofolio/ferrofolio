// SPDX-License-Identifier: AGPL-3.0-only

//! `POST /api/v1/data/manual/positions`, ported from
//! `ferrofolio/infrastructure/controller/routes/update_position.py` and
//! `mappers/manual_position_mapper.py`.
//!
//! The products are read in the order of the request text, each entry field by
//! field in the order Python evaluates the arguments of its dataclass, so that the
//! first error is Python's: a missing field (`400 MISSING_FIELDS`), an unknown
//! enum value (`400 INVALID_REQUEST` with Python's message). A value Python reads
//! with its own coercions or messages (`Decimal` of an unusual text, `UUID(str(x))`
//! of a number, pydantic's validation of the dataclasses, which runs once the
//! arguments are read) passes the request on.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use core_app::use_cases::Refusal;
use core_app::use_cases::update_position::UpdatePosition;
use core_domain::crypto::{CryptoAsset, CryptoCurrencyType, CryptoPositionType};
use core_domain::exception::PositionError;
use core_domain::external_integration::ExternalIntegrationId;
use core_domain::fetch_record::DataSource;
use core_domain::global_position::{
    Account, AccountType, Accounts, AssetType, Card, CardEnding, CardType, Cards, CreditDetail,
    Credits, Crowdlending, CryptoCurrencies, CryptoCurrencyPosition, CryptoCurrencyWallet,
    CryptoEntityDetails, Deposit, Deposits, EquityType, FactoringDetail, FactoringInvestments,
    FundDetail, FundInvestments, FundPortfolio, FundPortfolios, FundType, InstallmentFrequency,
    InterestType, Loan, LoanType, Loans, ManualEntryData, ProductPosition, ProductPositions,
    ProductType, RealEstateCFDetail, RealEstateCFInvestments, StockDetail, StockInvestments,
    UntypedJson, UpdatePositionRequest,
};
use core_domain::instrument_issuer::resolve_issuer;
use core_domain::{Dezimal, Uuid};
use infra_db::Database;
use infra_db::crypto_assets::CryptoAssetRepository;
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::pycompat;
use crate::routes::database::{self, Access, Prepared, WriteReply, json_value};
use crate::routes::flow_writes::Validation;
use crate::routes::position_writes::{BlockingMarket, Repositories, Work, at_now};
use crate::routes::writes::{RandomIds, invalid_request, json_answer, no_content, python_uuid};

pub const PATH: &str = "/api/v1/data/manual/positions";

/// Why reading the request stopped.
#[derive(Debug)]
enum Stop {
    /// `MissingFieldsError`: `400 MISSING_FIELDS`.
    Missing(Vec<String>),
    /// A `ValueError` or `TypeError`: `400 INVALID_REQUEST` with its message.
    Invalid(String),
    /// Python answers in a way Rust leaves to it.
    PassOn(String),
}

type Read<T> = Result<T, Stop>;

fn pass_on<T>(reason: &str) -> Read<T> {
    Err(Stop::PassOn(reason.to_owned()))
}

fn missing_fields(fields: &[&str]) -> Response {
    json_answer(
        StatusCode::BAD_REQUEST,
        &json!({"code": "MISSING_FIELDS", "missing": fields}),
    )
}

impl Stop {
    fn prepared<W>(self) -> Prepared<W> {
        match self {
            Stop::Missing(fields) => {
                let fields: Vec<&str> = fields.iter().map(String::as_str).collect();
                Prepared::answer(missing_fields(&fields))
            }
            Stop::Invalid(message) => Prepared::answer(invalid_request(&message)),
            Stop::PassOn(reason) => Prepared::PassOn(reason),
        }
    }
}

impl From<PositionError> for Stop {
    fn from(error: PositionError) -> Self {
        match error {
            PositionError::MissingFields(error) => Stop::Missing(error.missing_fields),
            PositionError::Arithmetic(_) => Stop::PassOn("a decimal signal".to_owned()),
        }
    }
}

impl From<core_domain::dezimal::ArithmeticError> for Stop {
    fn from(_: core_domain::dezimal::ArithmeticError) -> Self {
        Stop::PassOn("a decimal signal".to_owned())
    }
}

/// An entry of a product, which Python reads with `in`, `[]` and `.get`.
type Entry = Map<String, Value>;

fn entries_of(items: &[Value]) -> Read<Vec<&Entry>> {
    items
        .iter()
        .map(|item| match item {
            Value::Object(entry) => Ok(entry),
            _ => pass_on("an entry that is not an object"),
        })
        .collect()
}

/// `for req in fields: if req not in e: raise MissingFieldsError([req])`.
fn require(entry: &Entry, fields: &[&str]) -> Read<()> {
    match fields.iter().find(|field| !entry.contains_key(**field)) {
        Some(field) => Err(Stop::Missing(vec![(*field).to_owned()])),
        None => Ok(()),
    }
}

/// `e[key]` of a key `require` checked.
fn get<'e>(entry: &'e Entry, key: &str) -> &'e Value {
    entry.get(key).unwrap_or(&Value::Null)
}

/// `_uuid(value)`: `UUID(str(value))`, `None` where it fails.
fn uuid(value: Option<&Value>) -> Read<Option<Uuid>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(python_uuid(text).ok()),
        Some(_) => pass_on("an id that is not a string"),
    }
}

/// `_dez(value, round_digits)`.
fn dez(value: Option<&Value>, places: Option<u32>) -> Read<Option<Dezimal>> {
    let amount = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(value @ (Value::String(_) | Value::Number(_))) => crate::routes::writes::amount(value)
            .map_err(|_| Stop::PassOn("an amount Python reads".to_owned()))?,
        Some(_) => return pass_on("an amount of another type"),
    };
    match places {
        None => Ok(Some(amount)),
        Some(places) => Ok(Some(amount.round(places)?)),
    }
}

/// `_dez` of a value that must not be `None` for pydantic.
fn required_dez(value: &Value, places: Option<u32>) -> Read<Dezimal> {
    dez(Some(value), places)?.ok_or_else(|| Stop::PassOn("a missing amount".to_owned()))
}

/// `_date(value)`.
fn date(value: Option<&Value>) -> Read<Option<core_domain::dates::Date>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => pycompat::iso_date(text).map(Some).map_err(Stop::Invalid),
        Some(_) => pass_on("a date of another type"),
    }
}

fn required_date(value: &Value) -> Read<core_domain::dates::Date> {
    date(Some(value))?.ok_or_else(|| Stop::PassOn("a missing date".to_owned()))
}

/// `_dt(value)`: `datetime.fromisoformat` of a string, naive or aware as given.
fn datetime(value: &Value) -> Read<core_domain::datetime::DateTime> {
    match value {
        Value::String(text) => core_domain::datetime::DateTime::from_isoformat(text)
            .map_err(|_| Stop::PassOn("a time Python reads with its message".to_owned())),
        _ => pass_on("a time of another type"),
    }
}

/// `Enum(value)`.
fn member<T>(value: &Value, name: &str, parse: impl Fn(&str) -> Option<T>) -> Read<T> {
    match value {
        Value::String(text) => {
            parse(text).ok_or_else(|| Stop::Invalid(pycompat::invalid_enum(value, name)))
        }
        Value::Null | Value::Number(_) | Value::Bool(_) => {
            Err(Stop::Invalid(pycompat::invalid_enum(value, name)))
        }
        _ => pass_on("an enum value of another type"),
    }
}

/// `_map_manual_data(entry)`.
fn manual_data(value: &Value, check: &mut Validation) -> Read<ManualEntryData> {
    let Value::Object(entry) = value else {
        return pass_on("manual data that is not an object");
    };
    Ok(ManualEntryData {
        tracker_key: check.optional_text(entry.get("tracker_key"), "tracker key"),
        track: entry.get("track").is_some_and(pycompat::truthy),
        ..ManualEntryData::default()
    })
}

fn finish(check: Validation) -> Read<()> {
    check.finish().map_err(|stop| match stop {
        crate::routes::flow_writes::Stop::Invalid(message) => Stop::Invalid(message),
        crate::routes::flow_writes::Stop::PassOn(reason) => Stop::PassOn(reason),
    })
}

fn accounts(entries: &[&Entry]) -> Read<ProductPosition> {
    let mut result = Vec::new();
    for e in entries {
        require(e, &["total", "currency", "type"])?;
        let mut check = Validation::default();
        let id = uuid(e.get("id"))?;
        let total = required_dez(get(e, "total"), None)?;
        let currency = check.text(get(e, "currency"), "currency");
        let r#type = member(get(e, "type"), "AccountType", AccountType::from_value)?;
        let name = check.optional_text(e.get("name"), "name");
        let iban = check.optional_text(e.get("iban"), "iban");
        let interest = dez(e.get("interest"), Some(6))?;
        let retained = dez(e.get("retained"), None)?;
        let pending_transfers = dez(e.get("pending_transfers"), None)?;
        finish(check)?;
        result.push(Account {
            id,
            total,
            currency,
            r#type,
            name,
            iban,
            interest,
            retained,
            pending_transfers,
            source: DataSource::Manual,
        });
    }
    Ok(ProductPosition::Accounts(Accounts { entries: result }))
}

fn cards(entries: &[&Entry]) -> Read<ProductPosition> {
    let mut result = Vec::new();
    for e in entries {
        require(e, &["currency", "type", "used"])?;
        let mut check = Validation::default();
        let id = uuid(e.get("id"))?;
        let currency = check.text(get(e, "currency"), "currency");
        let r#type = member(get(e, "type"), "CardType", CardType::from_value)?;
        let used = required_dez(get(e, "used"), None)?;
        // `bool(e["active"]) if e.get("active") is not None else True`.
        let active = match e.get("active") {
            None | Some(Value::Null) => true,
            Some(value) => pycompat::truthy(value),
        };
        let limit = dez(e.get("limit"), None)?;
        let name = check.optional_text(e.get("name"), "name");
        let ending = match e.get("ending") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(CardEnding::Text(text.clone())),
            Some(Value::Number(number)) if number.is_i64() => {
                Some(CardEnding::Number(number.as_i64().unwrap_or_default()))
            }
            Some(_) => return pass_on("an ending pydantic reads"),
        };
        let related_account = uuid(e.get("related_account"))?;
        finish(check)?;
        result.push(Card {
            id,
            currency,
            r#type,
            used,
            active,
            limit,
            name,
            ending,
            related_account,
            source: DataSource::Manual,
        });
    }
    Ok(ProductPosition::Cards(Cards { entries: result }))
}

/// A `FundPortfolio` of a request.
fn portfolio(e: &Entry, check: &mut Validation, with_account: bool) -> Read<FundPortfolio> {
    Ok(FundPortfolio {
        id: uuid(e.get("id"))?,
        name: check.optional_text(e.get("name"), "name"),
        currency: check.optional_text(e.get("currency"), "currency"),
        initial_investment: dez(e.get("initial_investment"), None)?,
        market_value: dez(e.get("market_value"), None)?,
        account_id: if with_account {
            uuid(e.get("account_id"))?
        } else {
            None
        },
        account: None,
        source: DataSource::Manual,
    })
}

fn fund_portfolios(entries: &[&Entry]) -> Read<ProductPosition> {
    let mut result = Vec::new();
    for e in entries {
        let mut check = Validation::default();
        let portfolio = portfolio(e, &mut check, true)?;
        finish(check)?;
        result.push(portfolio);
    }
    Ok(ProductPosition::FundPortfolios(FundPortfolios {
        entries: result,
    }))
}

/// `resolve_issuer(None, name)` of a string name.
fn issuer_of(name: &Value) -> Read<Option<String>> {
    match name {
        Value::String(name) => Ok(resolve_issuer(None, &[name.as_str()])),
        _ => pass_on("a name of another type"),
    }
}

fn funds(entries: &[&Entry]) -> Read<ProductPosition> {
    let mut result = Vec::new();
    for e in entries {
        require(e, &["name", "isin", "shares", "currency", "manual_data"])?;
        let mut check = Validation::default();
        let portfolio = match e.get("portfolio") {
            Some(Value::Object(data)) => Some(portfolio(data, &mut check, false)?),
            _ => None,
        };
        let initial_investment = dez(e.get("initial_investment"), None)?;
        let average_buy_price = dez(e.get("average_buy_price"), None)?;
        let market_value = dez(e.get("market_value"), None)?.unwrap_or(Dezimal::ZERO);
        let id = uuid(e.get("id"))?;
        let name = check.text(get(e, "name"), "name");
        let isin = check.text(get(e, "isin"), "isin");
        let market = check.optional_text(e.get("market"), "market");
        let shares = required_dez(get(e, "shares"), None)?;
        let currency = check.text(get(e, "currency"), "currency");
        // `e["type"]` is not among the required fields: a `KeyError` is Python's.
        let Some(raw_type) = e.get("type") else {
            return pass_on("a fund without a type");
        };
        let r#type = member(raw_type, "FundType", FundType::from_value)?;
        let asset_type = match e.get("asset_type") {
            Some(value) if pycompat::truthy(value) => {
                Some(member(value, "AssetType", AssetType::from_value)?)
            }
            _ => None,
        };
        let manual_data = manual_data(get(e, "manual_data"), &mut check)?;
        let issuer = issuer_of(get(e, "name"))?;
        finish(check)?;
        result.push(
            FundDetail {
                id,
                name,
                isin,
                market,
                shares,
                initial_investment,
                average_buy_price,
                market_value,
                currency,
                r#type,
                asset_type,
                portfolio,
                info_sheet_url: None,
                manual_data: Some(manual_data),
                issuer,
                source: DataSource::Manual,
            }
            .post_init()?,
        );
    }
    Ok(ProductPosition::FundInvestments(FundInvestments {
        entries: result,
    }))
}

fn real_estate_cf(entries: &[&Entry], today: core_domain::dates::Date) -> Read<ProductPosition> {
    let mut result = Vec::new();
    for e in entries {
        require(
            e,
            &[
                "name",
                "amount",
                "pending_amount",
                "currency",
                "interest_rate",
                "start",
                "maturity",
                "type",
                "state",
            ],
        )?;
        let mut check = Validation::default();
        let id = uuid(e.get("id"))?;
        let name = check.text(get(e, "name"), "name");
        let amount = required_dez(get(e, "amount"), None)?;
        let pending_amount = required_dez(get(e, "pending_amount"), None)?;
        let currency = check.text(get(e, "currency"), "currency");
        let interest_rate = required_dez(get(e, "interest_rate"), Some(6))?;
        let start = datetime(get(e, "start"))?;
        let maturity = required_date(get(e, "maturity"))?;
        let r#type = check.text(get(e, "type"), "type");
        let business_type = match e.get("business_type") {
            None => String::new(),
            Some(value) => check.text(value, "business type"),
        };
        let state = check.text(get(e, "state"), "state");
        let extended_maturity = date(e.get("extended_maturity"))?;
        let extended_interest_rate = match e.get("extended_interest_rate") {
            Some(value) if pycompat::truthy(value) => dez(Some(value), Some(6))?,
            _ => None,
        };
        finish(check)?;
        result.push(
            RealEstateCFDetail {
                id,
                name,
                amount,
                pending_amount,
                currency,
                interest_rate,
                start,
                maturity,
                r#type,
                state,
                business_type,
                last_invest_date: None,
                profitability: None,
                extended_maturity,
                extended_interest_rate,
                manual_data: None,
                source: DataSource::Manual,
            }
            .post_init(today)?,
        );
    }
    Ok(ProductPosition::RealEstateCFInvestments(
        RealEstateCFInvestments { entries: result },
    ))
}

fn factoring(entries: &[&Entry], today: core_domain::dates::Date) -> Read<ProductPosition> {
    let mut result = Vec::new();
    for e in entries {
        require(
            e,
            &[
                "name",
                "amount",
                "currency",
                "interest_rate",
                "maturity",
                "type",
                "state",
                "start",
            ],
        )?;
        let mut check = Validation::default();
        let id = uuid(e.get("id"))?;
        let name = check.text(get(e, "name"), "name");
        let amount = required_dez(get(e, "amount"), None)?;
        let currency = check.text(get(e, "currency"), "currency");
        let interest_rate = required_dez(get(e, "interest_rate"), Some(6))?;
        let start = datetime(get(e, "start"))?;
        let maturity = required_date(get(e, "maturity"))?;
        let r#type = check.text(get(e, "type"), "type");
        let state = check.text(get(e, "state"), "state");
        let late_interest_rate = match e.get("late_interest_rate") {
            Some(value) if pycompat::truthy(value) => dez(Some(value), Some(6))?,
            _ => None,
        };
        finish(check)?;
        result.push(
            FactoringDetail {
                id,
                name,
                amount,
                currency,
                interest_rate,
                start,
                maturity,
                r#type,
                state,
                last_invest_date: None,
                profitability: None,
                late_interest_rate,
                gross_interest_rate: None,
                gross_late_interest_rate: None,
                manual_data: None,
                source: DataSource::Manual,
            }
            .post_init(today)?,
        );
    }
    Ok(ProductPosition::FactoringInvestments(
        FactoringInvestments { entries: result },
    ))
}

fn deposits(entries: &[&Entry], today: core_domain::dates::Date) -> Read<ProductPosition> {
    let mut result = Vec::new();
    for e in entries {
        require(
            e,
            &[
                "name",
                "amount",
                "currency",
                "interest_rate",
                "creation",
                "maturity",
            ],
        )?;
        let mut check = Validation::default();
        let id = uuid(e.get("id"))?;
        let name = check.text(get(e, "name"), "name");
        let amount = required_dez(get(e, "amount"), None)?;
        let currency = check.text(get(e, "currency"), "currency");
        let interest_rate = required_dez(get(e, "interest_rate"), Some(6))?;
        let creation = datetime(get(e, "creation"))?;
        let maturity = required_date(get(e, "maturity"))?;
        finish(check)?;
        result.push(
            Deposit {
                id,
                name,
                amount,
                currency,
                interest_rate,
                creation,
                maturity,
                expected_interests: Some(Dezimal::ZERO),
                source: DataSource::Manual,
            }
            .post_init(today)?,
        );
    }
    Ok(ProductPosition::Deposits(Deposits { entries: result }))
}

fn loans(entries: &[&Entry]) -> Read<ProductPosition> {
    let mut result = Vec::new();
    for e in entries {
        require(
            e,
            &[
                "type",
                "currency",
                "current_installment",
                "interest_rate",
                "loan_amount",
                "creation",
                "maturity",
                "principal_outstanding",
            ],
        )?;
        let mut check = Validation::default();
        let id = uuid(e.get("id"))?;
        let r#type = member(get(e, "type"), "LoanType", LoanType::from_value)?;
        let currency = check.text(get(e, "currency"), "currency");
        let current_installment = required_dez(get(e, "current_installment"), None)?;
        let interest_rate = required_dez(get(e, "interest_rate"), Some(6))?;
        let loan_amount = required_dez(get(e, "loan_amount"), None)?;
        let creation = required_date(get(e, "creation"))?;
        let maturity = required_date(get(e, "maturity"))?;
        let principal_outstanding = required_dez(get(e, "principal_outstanding"), None)?;
        let interest_type = match e.get("interest_type") {
            None => InterestType::Fixed,
            Some(value) => member(value, "InterestType", InterestType::from_value)?,
        };
        let installment_frequency = match e.get("installment_frequency") {
            None => InstallmentFrequency::Monthly,
            Some(value) => member(
                value,
                "InstallmentFrequency",
                InstallmentFrequency::from_value,
            )?,
        };
        let installment_interests = dez(e.get("installment_interests"), None)?;
        let fixed_interest_rate = dez(e.get("fixed_interest_rate"), Some(6))?;
        let euribor_rate = dez(e.get("euribor_rate"), Some(6))?;
        let fixed_years = match e.get("fixed_years") {
            None | Some(Value::Null) => None,
            Some(Value::Number(number)) if number.is_i64() => number.as_i64(),
            Some(_) => return pass_on("fixed years pydantic reads"),
        };
        let name = check.optional_text(e.get("name"), "name");
        let unpaid = dez(e.get("unpaid"), None)?;
        let manual = match e.get("manual_data") {
            Some(value) if pycompat::truthy(value) => Some(manual_data(value, &mut check)?),
            _ => None,
        };
        finish(check)?;
        result.push(
            Loan {
                id,
                r#type,
                currency,
                current_installment,
                interest_rate,
                loan_amount,
                creation,
                maturity,
                principal_outstanding,
                principal_paid: None,
                interest_type,
                installment_frequency,
                installment_interests,
                fixed_interest_rate,
                next_payment_date: None,
                euribor_rate,
                fixed_years,
                name,
                unpaid,
                hash: String::new(),
                manual_data: manual,
                source: DataSource::Manual,
            }
            .post_init()?,
        );
    }
    Ok(ProductPosition::Loans(Loans { entries: result }))
}

fn stocks(entries: &[&Entry]) -> Read<ProductPosition> {
    let mut result = Vec::new();
    for e in entries {
        require(
            e,
            &[
                "name",
                "ticker",
                "isin",
                "shares",
                "currency",
                "type",
                "manual_data",
            ],
        )?;
        let mut check = Validation::default();
        let initial_investment = dez(e.get("initial_investment"), None)?;
        let average_buy_price = dez(e.get("average_buy_price"), None)?;
        let market_value = dez(e.get("market_value"), None)?.unwrap_or(Dezimal::ZERO);
        let r#type = member(get(e, "type"), "EquityType", EquityType::from_value)?;
        let issuer = if r#type == EquityType::Etf {
            issuer_of(get(e, "name"))?
        } else {
            None
        };
        let id = uuid(e.get("id"))?;
        let name = check.text(get(e, "name"), "name");
        let ticker = check.text(get(e, "ticker"), "ticker");
        let isin = check.text(get(e, "isin"), "isin");
        let market = match e.get("market") {
            None => String::new(),
            Some(value) => check.text(value, "market"),
        };
        let shares = required_dez(get(e, "shares"), None)?;
        let currency = check.text(get(e, "currency"), "currency");
        let subtype = check.optional_text(e.get("subtype"), "subtype");
        let manual_data = manual_data(get(e, "manual_data"), &mut check)?;
        finish(check)?;
        result.push(
            StockDetail {
                id,
                name,
                ticker,
                isin,
                shares,
                market_value,
                currency,
                r#type,
                initial_investment,
                average_buy_price,
                market,
                subtype,
                info_sheet_url: None,
                manual_data: Some(manual_data),
                issuer,
                source: DataSource::Manual,
            }
            .post_init()?,
        );
    }
    Ok(ProductPosition::StockInvestments(StockInvestments {
        entries: result,
    }))
}

fn crypto(entries: &[&Entry]) -> Read<ProductPosition> {
    let assets: Vec<&Value> = match entries.first() {
        None => Vec::new(),
        Some(first) => match first.get("assets") {
            None => Vec::new(),
            Some(Value::Array(items)) => items.iter().collect(),
            Some(_) => return pass_on("assets that are not a list"),
        },
    };
    let mut result = Vec::new();
    for value in assets {
        let Value::Object(e) = value else {
            return pass_on("an asset that is not an object");
        };
        require(
            e,
            &[
                "symbol",
                "name",
                "amount",
                "type",
                "market_value",
                "currency",
            ],
        )?;
        let data = match e.get("crypto_asset") {
            Some(value) if pycompat::truthy(value) => value,
            _ => return Err(Stop::Missing(vec!["crypto_asset".to_owned()])),
        };
        let Value::Object(data) = data else {
            return pass_on("asset details that are not an object");
        };
        let external_ids = match data.get("external_ids") {
            Some(value) if pycompat::truthy(value) => value,
            _ => {
                return Err(Stop::Missing(vec![
                    "crypto_asset.external_ids with at least one non-null entry".to_owned(),
                ]));
            }
        };
        let Value::Object(external_ids) = external_ids else {
            return pass_on("external ids that are not an object");
        };
        if external_ids.values().all(Value::is_null) {
            return Err(Stop::Missing(vec![
                "crypto_asset.external_ids with at least one non-null entry".to_owned(),
            ]));
        }
        // The first id picks the provider, in the order of the text, which
        // serde_json does not keep; and every id must be a string for pydantic.
        if external_ids.len() > 1 {
            return pass_on("several external ids");
        }
        let mut ids = indexmap::IndexMap::new();
        for (key, value) in external_ids {
            let Value::String(id) = value else {
                return pass_on("an external id pydantic reads");
            };
            ids.insert(key.clone(), id.clone());
        }
        let mut check = Validation::default();
        let asset_name = match data.get("name") {
            None => String::new(),
            Some(value) => check.text(value, "asset name"),
        };
        let asset_symbol = check.optional_text(data.get("symbol"), "asset symbol");
        let icon_urls = match data.get("icon_urls") {
            None | Some(Value::Null) => None,
            Some(Value::Array(items)) => Some(
                items
                    .iter()
                    .map(|item| match item {
                        Value::String(url) => Ok(url.clone()),
                        _ => Err(Stop::PassOn("an icon pydantic reads".to_owned())),
                    })
                    .collect::<Read<Vec<String>>>()?,
            ),
            Some(_) => return pass_on("icons pydantic reads"),
        };
        finish(std::mem::take(&mut check))?;
        let crypto_asset = CryptoAsset {
            name: asset_name,
            symbol: asset_symbol,
            icon_urls,
            external_ids: ids,
            id: None,
        };
        let initial_investment = dez(e.get("initial_investment"), None)?;
        let average_buy_price = dez(e.get("average_buy_price"), None)?;
        let investment_currency = check.optional_text(e.get("investment_currency"), "currency");
        let id = uuid(e.get("id"))?;
        let symbol = check.text(get(e, "symbol"), "symbol");
        let amount = required_dez(get(e, "amount"), None)?;
        let r#type = member(
            get(e, "type"),
            "CryptoCurrencyType",
            CryptoCurrencyType::from_value,
        )?;
        let name = check.optional_text(e.get("name"), "name");
        let market_value = dez(e.get("market_value"), None)?;
        let currency = check.optional_text(e.get("currency"), "currency");
        let contract_address = check.optional_text(e.get("contract_address"), "address");
        finish(check)?;
        result.push(
            CryptoCurrencyPosition {
                id,
                symbol,
                amount,
                r#type,
                name,
                crypto_asset: Some(crypto_asset),
                market_value,
                currency,
                contract_address,
                initial_investment,
                average_buy_price,
                investment_currency,
                chain: None,
                protocol: None,
                position_type: CryptoPositionType::Holding,
                icon_url: None,
                source: DataSource::Manual,
            }
            .post_init()?,
        );
    }
    Ok(ProductPosition::CryptoCurrencies(CryptoCurrencies {
        entries: vec![CryptoCurrencyWallet {
            assets: result,
            ..CryptoCurrencyWallet::default()
        }],
    }))
}

fn crowdlending(entries: &[&Entry]) -> Read<ProductPosition> {
    let Some(e) = entries.first() else {
        return Err(Stop::Missing(vec!["crowdlending entry".to_owned()]));
    };
    let id = uuid(e.get("id"))?;
    let total = dez(e.get("total"), None)?;
    let weighted_interest_rate = dez(e.get("weighted_interest_rate"), None)?;
    let Some(Value::String(currency)) = e.get("currency") else {
        return pass_on("a currency pydantic reads");
    };
    let distribution = match e.get("distribution") {
        None | Some(Value::Null) => None,
        Some(Value::Object(fields)) if fields.is_empty() => Some(UntypedJson("{}".to_owned())),
        Some(_) => return pass_on("a crowdlending distribution"),
    };
    // `id: UUID` is required by pydantic.
    let Some(id) = id else {
        return pass_on("a crowdlending summary without an id");
    };
    Ok(ProductPosition::Crowdlending(Crowdlending {
        id,
        total,
        weighted_interest_rate,
        currency: currency.clone(),
        distribution,
        entries: Some(Vec::new()),
    }))
}

fn credits(entries: &[&Entry]) -> Read<ProductPosition> {
    let mut result = Vec::new();
    for e in entries {
        require(
            e,
            &["currency", "credit_limit", "drawn_amount", "interest_rate"],
        )?;
        let mut check = Validation::default();
        let id = uuid(e.get("id"))?;
        let currency = check.text(get(e, "currency"), "currency");
        let credit_limit = required_dez(get(e, "credit_limit"), None)?;
        let drawn_amount = required_dez(get(e, "drawn_amount"), None)?;
        let interest_rate = required_dez(get(e, "interest_rate"), Some(6))?;
        let name = check.optional_text(e.get("name"), "name");
        let pledged_amount = dez(e.get("pledged_amount"), None)?;
        let creation = match e.get("creation") {
            Some(value) if pycompat::truthy(value) => date(Some(value))?,
            _ => None,
        };
        finish(check)?;
        result.push(CreditDetail {
            id,
            currency,
            credit_limit,
            drawn_amount,
            interest_rate,
            name,
            pledged_amount,
            creation,
            source: DataSource::Manual,
        });
    }
    Ok(ProductPosition::Credits(Credits { entries: result }))
}

/// `map_manual_products(raw_products)`, the products in the order of the text.
fn products(
    raw: &Map<String, Value>,
    order: &[String],
    today: core_domain::dates::Date,
) -> Read<ProductPositions> {
    let mut products = ProductPositions::new();
    for key in order {
        let Some(product_type) = ProductType::from_value(key) else {
            continue;
        };
        let Some(value) = raw.get(key) else {
            continue;
        };
        let items: Vec<Value> = match value {
            Value::Null => continue,
            Value::Object(fields) => match fields.get("entries") {
                Some(Value::Array(items)) => items.clone(),
                _ => vec![value.clone()],
            },
            Value::Array(items) => items.clone(),
            _ => {
                return Err(Stop::Invalid(format!(
                    "Unsupported payload shape for product '{key}'"
                )));
            }
        };
        let entries = entries_of(&items)?;
        let product = match product_type {
            ProductType::Account => accounts(&entries)?,
            ProductType::Card => cards(&entries)?,
            ProductType::FundPortfolio => fund_portfolios(&entries)?,
            ProductType::Fund => funds(&entries)?,
            ProductType::RealEstateCf => real_estate_cf(&entries, today)?,
            ProductType::Factoring => factoring(&entries, today)?,
            ProductType::Deposit => deposits(&entries, today)?,
            ProductType::Loan => loans(&entries)?,
            ProductType::StockEtf => stocks(&entries)?,
            ProductType::Crowdlending => crowdlending(&entries)?,
            ProductType::Crypto => crypto(&entries)?,
            ProductType::Credit => credits(&entries)?,
            ProductType::Commodity | ProductType::Bond | ProductType::Derivative => continue,
        };
        products.insert(product_type, product);
    }
    Ok(products)
}

/// The whole request, as the route reads it.
fn request(
    body: &[u8],
    object: &Map<String, Value>,
    today: core_domain::dates::Date,
) -> Read<UpdatePositionRequest> {
    let products = match object.get("products") {
        None => ProductPositions::new(),
        Some(value) if !pycompat::truthy(value) => ProductPositions::new(),
        Some(Value::Object(raw)) => {
            let order = core_domain::json_order::object_keys(body, &["products"])
                .ok_or_else(|| Stop::PassOn("products whose order Rust cannot read".to_owned()))?;
            self::products(raw, &order, today)?
        }
        Some(_) => return pass_on("products that are not an object"),
    };
    let entity_id = match object.get("entity_id") {
        Some(value) if pycompat::truthy(value) => match value {
            Value::String(text) => Some(python_uuid(text).map_err(Stop::Invalid)?),
            _ => return pass_on("an entity id that is not a string"),
        },
        _ => None,
    };
    let raw_name = object.get("new_entity_name");
    if entity_id.is_none() && !raw_name.is_some_and(pycompat::truthy) {
        return Err(Stop::Missing(vec![
            "entity_id".to_owned(),
            "new_entity_name".to_owned(),
        ]));
    }
    let new_entity_name = match raw_name {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) => Some(name.clone()),
        Some(_) => return pass_on("a name pydantic reads"),
    };
    let new_entity_icon_url = match object.get("new_entity_icon_url") {
        None | Some(Value::Null) => None,
        Some(Value::String(url)) => Some(url.clone()),
        Some(_) => return pass_on("an icon pydantic reads"),
    };
    let net_crypto_entity_details = match object.get("net_crypto_entity_details") {
        Some(value) if pycompat::truthy(value) => {
            let Value::Object(details) = value else {
                return pass_on("crypto details that are not an object");
            };
            match (details.get("provider"), details.get("provider_asset_id")) {
                (Some(Value::String(provider)), Some(Value::String(asset_id))) => {
                    let Some(provider) = ExternalIntegrationId::from_value(provider) else {
                        return pass_on("a provider pydantic rejects");
                    };
                    Some(CryptoEntityDetails {
                        provider_asset_id: asset_id.clone(),
                        provider,
                    })
                }
                _ => return pass_on("crypto details Python reads otherwise"),
            }
        }
        _ => None,
    };
    let create_investment_txs = object
        .get("create_investment_txs")
        .is_none_or(pycompat::truthy);
    Ok(UpdatePositionRequest {
        products,
        entity_id,
        new_entity_name,
        new_entity_icon_url,
        net_crypto_entity_details,
        create_investment_txs,
    })
}

/// The answers of the route's handlers.
fn update_refused(refusal: Refusal) -> WriteReply {
    let answer = |status, body: Value| WriteReply::Answer(json_answer(status, &body));
    match refusal {
        Refusal::EntityNameAlreadyExists(name) => answer(
            StatusCode::CONFLICT,
            json!({"code": "CONFLICT", "message": format!("Entity name already exists: {name}")}),
        ),
        Refusal::EntityNotFound(_) => answer(
            StatusCode::NOT_FOUND,
            json!({"code": "NOT_FOUND", "message": "Entity not found"}),
        ),
        Refusal::RelatedAccountNotFound(id) => answer(
            StatusCode::BAD_REQUEST,
            json!({"code": "INVALID_REQUEST", "message": format!("Related account not found: {id}")}),
        ),
        Refusal::RelatedFundPortfolioNotFound(id) => answer(
            StatusCode::BAD_REQUEST,
            json!({"code": "INVALID_REQUEST", "message": format!("Related fund portfolio not found: {id}")}),
        ),
        Refusal::PassOn(reason) => WriteReply::PassOn(reason),
        // Python's `500`, which it answers and reports.
        other => WriteReply::PassOn(format!("an error Python answers: {other:?}")),
    }
}

/// `POST /api/v1/data/manual/positions`.
pub async fn update_position(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Write, |state, parts, body| {
        let object = match json_value(&parts.headers, body) {
            Ok(Some(Value::Object(object))) => object,
            // `request.get_json()` of no JSON or another type.
            Ok(_) => {
                return Prepared::answer(json_answer(
                    StatusCode::BAD_REQUEST,
                    &json!({"code": "INVALID_REQUEST", "message": "Expected a JSON object"}),
                ));
            }
            Err(reason) => return Prepared::PassOn(reason),
        };
        let today = state.clock.today();
        let request = match self::request(body, &object, today) {
            Ok(request) => request,
            Err(stop) => return stop.prepared(),
        };
        let market = BlockingMarket::of(state);
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            at_now(now, |parsed, today| {
                let ids = RandomIds;
                let repositories = Repositories::new(database, now, today, &ids);
                let crypto_assets = CryptoAssetRepository::new(database);
                let use_case = UpdatePosition {
                    entities: &repositories.entities,
                    crypto_assets: &crypto_assets,
                    market: &market,
                    snapshots: repositories.snapshots(&ids, today),
                    historic: repositories.historic_writer(&ids, parsed),
                };
                match use_case.execute(request, &parsed) {
                    Ok(_) => WriteReply::Commit(no_content()),
                    Err(refusal) => update_refused(refusal),
                }
            })
        }) as Work)
    })
    .await
}
