// SPDX-License-Identifier: AGPL-3.0-only

//! The position repository, the reading half of
//! `ferrofolio/infrastructure/repository/position/position_repository.py`.
//!
//! The queries are Python's, word for word, so that SQLite returns the rows in the
//! same order; none of them sorts. Each row is mapped as Python maps it, and
//! anything Python's constructors would read differently or fail on is left to
//! Python (see `columns`).

use std::collections::HashMap;

use core_app::ports::{PositionPort, ReadError};
use core_domain::crypto::CryptoAsset;
use core_domain::crypto_chain::normalize_crypto_chain;
use core_domain::dates::Date;
use core_domain::entity::Entity;
use core_domain::fetch_record::DataSource;
use core_domain::global_position::{
    Account, Accounts, Card, CardEnding, Cards, Commodities, Commodity, CreditDetail, Credits,
    Crowdlending, CryptoCurrencies, CryptoCurrencyPosition, CryptoCurrencyWallet, Deposit,
    Deposits, DerivativeDetail, DerivativePositions, FactoringDetail, FactoringInvestments,
    FundDetail, FundInvestments, FundPortfolio, FundPortfolios, GlobalPosition, Loan, Loans,
    ManualEntryData, PositionQueryRequest, PositionsByEntity, ProductPosition, ProductPositions,
    ProductType, RealEstateCFDetail, RealEstateCFInvestments, StockDetail, StockInvestments,
    UntypedJson,
};
use core_domain::position_aggregation::{add_positions, aggregate_positions};
use core_domain::{Dezimal, Uuid};
use indexmap::IndexMap;
use rusqlite::types::{Value, ValueRef};
use serde_json::Value as Json;

use crate::Database;
use crate::columns::{Columns, sqlite, unreadable};
use crate::crypto_wallets::CryptoWalletRepository;
use crate::entity::map_entity_columns;

/// `PositionQueries.REAL_GROUPED_BY_ENTITY_BASE`.
const REAL_GROUPED_BY_ENTITY_BASE: &str = "
        WITH latest_positions AS (
            SELECT entity_id, COALESCE(entity_account_id, '') as ea_key, MAX(date) as latest_date
            FROM global_positions
            WHERE source = 'REAL'
            GROUP BY entity_id, ea_key
        )
        SELECT gp.*,
               e.id         AS entity_id,
               e.name       AS entity_name,
               e.natural_id AS entity_natural_id,
               e.type       as entity_type,
               e.origin     as entity_origin,
               e.icon_url   as icon_url
        FROM global_positions gp
            JOIN latest_positions lp ON gp.entity_id = lp.entity_id
                AND COALESCE(gp.entity_account_id, '') = lp.ea_key
                AND gp.date = lp.latest_date
            JOIN entities e ON gp.entity_id = e.id
            LEFT JOIN entity_accounts ea ON gp.entity_account_id = ea.id
        WHERE gp.source = 'REAL'
            AND (gp.entity_account_id IS NULL OR ea.deleted_at IS NULL)
    ";

/// `PositionQueries.NON_REAL_GROUPED_BY_ENTITY_BASE`.
const NON_REAL_GROUPED_BY_ENTITY_BASE: &str = "
        WITH latest_import_details AS (
            SELECT vdi.import_id
            FROM virtual_data_imports vdi
                JOIN (
                    SELECT source, MAX(date) AS max_date
                    FROM virtual_data_imports
                    GROUP BY source
                ) mx ON mx.source = vdi.source AND mx.max_date = vdi.date
            GROUP BY vdi.source
        ),
        last_imported_position_ids AS (
            SELECT vdi.global_position_id
            FROM virtual_data_imports vdi
                JOIN latest_import_details lid ON vdi.import_id = lid.import_id
            WHERE vdi.global_position_id IS NOT NULL
        )
        SELECT gp.*,
               e.name       AS entity_name,
               e.id         AS entity_id,
               e.natural_id AS entity_natural_id,
               e.type       AS entity_type,
               e.origin     AS entity_origin,
               e.icon_url   AS icon_url
        FROM global_positions gp
            JOIN last_imported_position_ids lp ON gp.id = lp.global_position_id
            JOIN entities e ON gp.entity_id = e.id
    ";

const GET_ACCOUNTS: &str = "
        SELECT *
        FROM account_positions
        WHERE global_position_id IN ({placeholders})
    ";

const GET_CARDS: &str = "SELECT * FROM card_positions WHERE global_position_id IN ({placeholders})";

const GET_LOANS: &str = "SELECT lp.*, mpd.track_ticker, mpd.tracker_key, mpd.track_loan \
     FROM loan_positions lp \
     LEFT JOIN manual_position_data mpd ON mpd.entry_id = lp.id \
     WHERE lp.global_position_id IN ({placeholders})";

const GET_STOCKS: &str = "SELECT s.*, mpd.track_ticker, mpd.tracker_key, mpd.track_loan FROM stock_positions s LEFT JOIN manual_position_data mpd ON mpd.entry_id = s.id WHERE s.global_position_id IN ({placeholders})";

const GET_FUND_PORTFOLIOS: &str = "
        SELECT fp.*, ap.id AS account_id, ap.total, ap.name as account_name, ap.iban,
               ap.currency AS account_currency, ap.type AS account_type
        FROM fund_portfolios fp
            LEFT JOIN account_positions ap ON fp.account_id = ap.id
        WHERE fp.global_position_id IN ({placeholders})
    ";

const GET_FUNDS: &str = "
        SELECT f.*,
               mpd.track_ticker,
               mpd.tracker_key,
               mpd.track_loan,
               p.id                 AS portfolio_id,
               p.name               AS portfolio_name,
               p.currency           AS portfolio_currency,
               p.initial_investment AS portfolio_investment,
               p.market_value       AS portfolio_value
        FROM fund_positions f
            LEFT JOIN fund_portfolios p ON p.id = f.portfolio_id
            LEFT JOIN manual_position_data mpd ON mpd.entry_id = f.id
        WHERE f.global_position_id IN ({placeholders})
    ";

const GET_FACTORING: &str =
    "SELECT * FROM factoring_positions WHERE global_position_id IN ({placeholders})";

const GET_REAL_ESTATE_CF: &str =
    "SELECT * FROM real_estate_cf_positions WHERE global_position_id IN ({placeholders})";

const GET_DEPOSITS: &str =
    "SELECT * FROM deposit_positions WHERE global_position_id IN ({placeholders})";

const GET_CROWDLENDING: &str =
    "SELECT * FROM crowdlending_positions WHERE global_position_id IN ({placeholders})";

const GET_CRYPTO: &str = "
        SELECT p.id        AS position_id,
               p.global_position_id AS global_position_id,
               p.wallet_id AS wallet_id,
               p.crypto_asset_id AS crypto_asset_id,
               p.symbol    AS symbol,
               p.name      AS position_name,
               p.amount    AS amount,
               p.type      AS type,
               p.market_value AS market_value,
               p.currency  AS currency,
               p.contract_address AS contract_address,
               p.chain     AS chain,
               p.protocol  AS protocol,
               p.position_type AS position_type,
               p.icon_url  AS icon_url,
               a.id        AS asset_id,
               a.name      AS asset_name,
               a.symbol    AS asset_symbol,
               a.icon_urls AS asset_icon_urls,
               a.external_ids AS asset_external_ids,
               i.initial_investment AS initial_investment,
               i.average_buy_price  AS average_buy_price,
               i.currency  AS investment_currency
        FROM crypto_currency_positions p
            LEFT JOIN crypto_currency_initial_investments i ON p.id = i.crypto_currency_position
            LEFT JOIN crypto_assets a ON p.crypto_asset_id = a.id
        WHERE p.global_position_id IN ({placeholders})
    ";

const GET_COMMODITIES: &str =
    "SELECT * FROM commodity_positions WHERE global_position_id IN ({placeholders})";

const GET_DERIVATIVES: &str =
    "SELECT * FROM derivative_positions WHERE global_position_id IN ({placeholders})";

const GET_CREDITS: &str =
    "SELECT * FROM credit_positions WHERE global_position_id IN ({placeholders})";

/// `PositionSQLRepository`, for one request on the database a login opened.
///
/// Python's constructors of factoring and real estate crowdfunding positions take
/// today's date from the clock for their profitability; here it is given.
#[derive(Debug)]
pub struct PositionRepository<'a> {
    pub(crate) database: &'a Database,
    pub(crate) today: Date,
    /// The ids of the rows a save adds beside the products' own (the initial
    /// investments of crypto positions); a repository without them only reads.
    pub(crate) ids: Option<&'a dyn core_app::ports::IdGenerator>,
}

impl<'a> PositionRepository<'a> {
    pub fn new(database: &'a Database, today: Date) -> Self {
        PositionRepository {
            database,
            today,
            ids: None,
        }
    }

    /// A repository that also writes positions, with `uuid4()` from `ids`.
    pub fn writer(
        database: &'a Database,
        today: Date,
        ids: &'a dyn core_app::ports::IdGenerator,
    ) -> Self {
        PositionRepository {
            database,
            today,
            ids: Some(ids),
        }
    }
}

/// A global position with the entity it is grouped under.
pub(crate) struct Loaded {
    pub(crate) entity: Entity,
    pub(crate) position: GlobalPosition,
}

/// What a loader needs of the positions: `str(p.id)` of each, in order, and the
/// source and entity by that text.
struct Ids {
    texts: Vec<String>,
    source: HashMap<String, DataSource>,
    entity: HashMap<String, Entity>,
}

impl Ids {
    fn of(positions: &[Loaded]) -> Self {
        let mut ids = Ids {
            texts: Vec::new(),
            source: HashMap::new(),
            entity: HashMap::new(),
        };
        for loaded in positions {
            let text = loaded.position.id.to_string();
            ids.source.insert(text.clone(), loaded.position.source);
            ids.entity.insert(text.clone(), loaded.entity.clone());
            ids.texts.push(text);
        }
        ids
    }

    /// `source_map[gp_id]`.
    fn source(&self, gp_id: &str) -> Result<DataSource, ReadError> {
        self.source
            .get(gp_id)
            .copied()
            .ok_or_else(|| unreadable("global position id"))
    }
}

/// `_map_manual_entry_data`.
fn manual_entry_data(columns: Columns<'_, '_>) -> Result<Option<ManualEntryData>, ReadError> {
    if columns.is_null("track_ticker")? && columns.is_null("track_loan")? {
        return Ok(None);
    }
    Ok(Some(ManualEntryData {
        tracker_key: columns.string("tracker_key")?,
        track: columns.truthy("track_loan")?,
        tracking_ref_outstanding: None,
        tracking_ref_date: None,
    }))
}

/// `int(row[name]) if row[name] else None` for the integer SQLite keeps in an
/// `INTEGER` column; any other stored type is left to Python.
fn truthy_integer(columns: Columns<'_, '_>, name: &str) -> Result<Option<i64>, ReadError> {
    match columns.value(name)? {
        ValueRef::Null | ValueRef::Integer(0) => Ok(None),
        ValueRef::Integer(value) => Ok(Some(value)),
        _ => Err(unreadable(name)),
    }
}

/// A `str | int` field read from a text column: the text.
fn card_ending(columns: Columns<'_, '_>) -> Result<Option<CardEnding>, ReadError> {
    Ok(columns
        .text("ending")?
        .map(|text| CardEnding::Text(text.to_owned())))
}

/// A number of untyped JSON as Python's `json` module reads it: an integer stays
/// exact, a number with a fraction or an exponent becomes a float. A float Python
/// would write as `Infinity`, and an integer too long for `int()`, go to Python.
fn python_number(number: &serde_json::Number) -> Option<Json> {
    let text = number.to_string();
    if text.contains(['.', 'e', 'E']) {
        let float: f64 = text.parse().ok()?;
        serde_json::Number::from_f64(float).map(Json::Number)
    } else if text.trim_start_matches('-').len() > 4300 {
        None
    } else {
        Some(Json::Number(number.clone()))
    }
}

/// Untyped JSON as `json.loads` gives it and `jsonify` writes it back.
pub(crate) fn python_json(value: Json) -> Option<Json> {
    Some(match value {
        Json::Number(number) => python_number(&number)?,
        Json::Array(items) => Json::Array(
            items
                .into_iter()
                .map(python_json)
                .collect::<Option<Vec<_>>>()?,
        ),
        Json::Object(fields) => Json::Object(
            fields
                .into_iter()
                .map(|(key, value)| python_json(value).map(|value| (key, value)))
                .collect::<Option<serde_json::Map<_, _>>>()?,
        ),
        other => other,
    })
}

/// `json.loads(text) or default`, which pydantic validates as a list of strings
/// (`icon_urls`) or a dict of strings (`external_ids`). Python falls back to the
/// default when the text is not JSON; Rust leaves texts serde_json cannot read,
/// and values pydantic rejects, to Python.
fn crypto_asset_json(columns: Columns<'_, '_>, name: &str) -> Result<Json, ReadError> {
    let Some(text) = columns.truthy_text(name)? else {
        return Ok(Json::Null);
    };
    serde_json::from_str::<Json>(text).map_err(|_| unreadable(name))
}

fn is_falsy(value: &Json) -> bool {
    match value {
        Json::Null => true,
        Json::Bool(flag) => !flag,
        Json::Number(number) => Dezimal::from_python_str(&number.to_string())
            .map(Dezimal::is_zero)
            .unwrap_or(false),
        Json::String(text) => text.is_empty(),
        Json::Array(items) => items.is_empty(),
        Json::Object(fields) => fields.is_empty(),
    }
}

fn icon_urls(columns: Columns<'_, '_>) -> Result<Vec<String>, ReadError> {
    let value = crypto_asset_json(columns, "asset_icon_urls")?;
    if is_falsy(&value) {
        return Ok(Vec::new());
    }
    let Json::Array(items) = value else {
        return Err(unreadable("asset_icon_urls"));
    };
    items
        .into_iter()
        .map(|item| match item {
            Json::String(url) => Ok(url),
            _ => Err(unreadable("asset_icon_urls")),
        })
        .collect()
}

fn external_ids(columns: Columns<'_, '_>) -> Result<IndexMap<String, String>, ReadError> {
    let value = crypto_asset_json(columns, "asset_external_ids")?;
    if is_falsy(&value) {
        return Ok(IndexMap::new());
    }
    let Json::Object(fields) = value else {
        return Err(unreadable("asset_external_ids"));
    };
    fields
        .into_iter()
        .map(|(key, value)| match value {
            Json::String(id) => Ok((key, id)),
            _ => Err(unreadable("asset_external_ids")),
        })
        .collect()
}

/// `json.loads(distribution) if distribution else None`, which pydantic requires
/// to be a `dict` or `None`.
fn distribution(columns: Columns<'_, '_>) -> Result<Option<UntypedJson>, ReadError> {
    let Some(text) = columns.truthy_text("distribution")? else {
        return Ok(None);
    };
    match serde_json::from_str::<Json>(text) {
        Ok(Json::Null) => Ok(None),
        Ok(value @ Json::Object(_)) => python_json(value)
            .map(|value| Some(UntypedJson(value.to_string())))
            .ok_or_else(|| unreadable("distribution")),
        _ => Err(unreadable("distribution")),
    }
}

impl PositionRepository<'_> {
    /// Runs a loader's query for the positions and maps each row with `map`, which
    /// gets the row's `global_position_id`.
    fn load<T>(
        &self,
        sql: &str,
        ids: &Ids,
        mut map: impl FnMut(Columns<'_, '_>, &str) -> Result<T, ReadError>,
    ) -> Result<Vec<(String, T)>, ReadError> {
        let placeholders = vec!["?"; ids.texts.len()].join(",");
        let sql = sql.replace("{placeholders}", &placeholders);
        let mut statement = self.database.connection.prepare(&sql).map_err(sqlite)?;
        let values: Vec<Value> = ids.texts.iter().map(|id| Value::Text(id.clone())).collect();
        let mut rows = statement
            .query(rusqlite::params_from_iter(values.iter()))
            .map_err(sqlite)?;
        let mut mapped = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            let gp_id = columns.required_string("global_position_id")?;
            let item = map(columns, &gp_id)?;
            mapped.push((gp_id, item));
        }
        Ok(mapped)
    }

    /// `grouped.setdefault(gp_id, []).append(...)` and `{UUID(k): Container(v)}`.
    fn grouped<T>(
        &self,
        sql: &str,
        ids: &Ids,
        map: impl FnMut(Columns<'_, '_>, &str) -> Result<T, ReadError>,
        container: impl Fn(Vec<T>) -> ProductPosition,
    ) -> Result<HashMap<Uuid, ProductPosition>, ReadError> {
        let mut grouped: IndexMap<String, Vec<T>> = IndexMap::new();
        for (gp_id, item) in self.load(sql, ids, map)? {
            grouped.entry(gp_id).or_default().push(item);
        }
        let mut result = HashMap::new();
        for (gp_id, items) in grouped {
            let id = crate::columns::parse_uuid(&gp_id, "global position id")?;
            result.insert(id, container(items));
        }
        Ok(result)
    }

    fn accounts(&self, ids: &Ids) -> Result<HashMap<Uuid, ProductPosition>, ReadError> {
        self.grouped(
            GET_ACCOUNTS,
            ids,
            |columns, gp_id| {
                Ok(Account {
                    id: Some(columns.uuid("id")?),
                    total: columns.amount("total")?,
                    currency: columns.required_string("currency")?,
                    r#type: columns.enumeration("type")?,
                    name: columns.string("name")?,
                    iban: columns.string("iban")?,
                    interest: columns.truthy_amount("interest")?,
                    retained: columns.truthy_amount("retained")?,
                    pending_transfers: columns.truthy_amount("pending_transfers")?,
                    source: ids.source(gp_id)?,
                })
            },
            |entries| ProductPosition::Accounts(Accounts { entries }),
        )
    }

    fn cards(&self, ids: &Ids) -> Result<HashMap<Uuid, ProductPosition>, ReadError> {
        self.grouped(
            GET_CARDS,
            ids,
            |columns, gp_id| {
                Ok(Card {
                    id: Some(columns.uuid("id")?),
                    name: columns.string("name")?,
                    currency: columns.required_string("currency")?,
                    ending: card_ending(columns)?,
                    r#type: columns.enumeration("type")?,
                    limit: columns.truthy_amount("card_limit")?,
                    used: columns.amount("used")?,
                    active: columns.truthy("active")?,
                    related_account: columns.canonical_uuid("related_account")?,
                    source: ids.source(gp_id)?,
                })
            },
            |entries| ProductPosition::Cards(Cards { entries }),
        )
    }

    fn loans(&self, ids: &Ids) -> Result<HashMap<Uuid, ProductPosition>, ReadError> {
        self.grouped(
            GET_LOANS,
            ids,
            |columns, gp_id| {
                Loan {
                    id: Some(columns.uuid("id")?),
                    r#type: columns.enumeration("type")?,
                    currency: columns.required_string("currency")?,
                    name: columns.string("name")?,
                    current_installment: columns.amount("current_installment")?,
                    interest_rate: columns.amount("interest_rate")?,
                    interest_type: columns.enumeration("interest_type")?,
                    installment_frequency: columns.enumeration("installment_frequency")?,
                    installment_interests: columns.truthy_amount("installment_interests")?,
                    fixed_interest_rate: columns.truthy_amount("fixed_interest_rate")?,
                    loan_amount: columns.amount("loan_amount")?,
                    next_payment_date: columns.truthy_date_of_datetime("next_payment_date")?,
                    principal_outstanding: columns.amount("principal_outstanding")?,
                    euribor_rate: columns.truthy_amount("euribor_rate")?,
                    fixed_years: truthy_integer(columns, "fixed_years")?,
                    creation: columns.date_of_datetime("creation")?,
                    maturity: columns.date_of_datetime("maturity")?,
                    unpaid: columns.truthy_amount("unpaid")?,
                    hash: columns.truthy_text("hash")?.unwrap_or_default().to_owned(),
                    manual_data: manual_entry_data(columns)?,
                    source: ids.source(gp_id)?,
                    principal_paid: None,
                }
                .post_init()
                .map_err(|_| unreadable("principal paid"))
            },
            |entries| ProductPosition::Loans(Loans { entries }),
        )
    }

    fn stocks(&self, ids: &Ids) -> Result<HashMap<Uuid, ProductPosition>, ReadError> {
        self.grouped(
            GET_STOCKS,
            ids,
            |columns, gp_id| {
                StockDetail {
                    id: Some(columns.uuid("id")?),
                    name: columns.required_string("name")?,
                    ticker: columns.required_string("ticker")?,
                    isin: columns.required_string("isin")?,
                    market: columns.required_string("market")?,
                    shares: columns.amount("shares")?,
                    initial_investment: Some(columns.amount("initial_investment")?),
                    average_buy_price: Some(columns.amount("average_buy_price")?),
                    market_value: columns.amount("market_value")?,
                    currency: columns.required_string("currency")?,
                    r#type: columns.enumeration("type")?,
                    subtype: columns.string("subtype")?,
                    info_sheet_url: columns.string("info_sheet_url")?,
                    issuer: columns.string("issuer")?,
                    source: ids.source(gp_id)?,
                    manual_data: manual_entry_data(columns)?,
                }
                .post_init()
                .map_err(|_| unreadable("stock investment"))
            },
            |entries| ProductPosition::StockInvestments(StockInvestments { entries }),
        )
    }

    fn fund_portfolios(&self, ids: &Ids) -> Result<HashMap<Uuid, ProductPosition>, ReadError> {
        self.grouped(
            GET_FUND_PORTFOLIOS,
            ids,
            |columns, gp_id| {
                let source = ids.source(gp_id)?;
                let account = match columns.truthy_text("account_type")? {
                    None => None,
                    Some(_) => Some(Account {
                        id: Some(columns.uuid("account_id")?),
                        total: columns.amount("total")?,
                        currency: columns.required_string("account_currency")?,
                        r#type: columns.enumeration("account_type")?,
                        name: columns.string("account_name")?,
                        iban: columns.string("iban")?,
                        interest: None,
                        retained: None,
                        pending_transfers: None,
                        source,
                    }),
                };
                Ok(FundPortfolio {
                    id: Some(columns.uuid("id")?),
                    name: columns.string("name")?,
                    currency: columns.string("currency")?,
                    initial_investment: columns.truthy_amount("initial_investment")?,
                    market_value: columns.truthy_amount("market_value")?,
                    account_id: columns.truthy_uuid("account_id")?,
                    account,
                    source,
                })
            },
            |entries| ProductPosition::FundPortfolios(FundPortfolios { entries }),
        )
    }

    fn funds(&self, ids: &Ids) -> Result<HashMap<Uuid, ProductPosition>, ReadError> {
        self.grouped(
            GET_FUNDS,
            ids,
            |columns, gp_id| {
                let source = ids.source(gp_id)?;
                let portfolio = match columns.truthy_text("portfolio_id")? {
                    None => None,
                    Some(_) => Some(FundPortfolio {
                        id: Some(columns.uuid("portfolio_id")?),
                        name: columns.string("portfolio_name")?,
                        currency: columns
                            .truthy_text("portfolio_currency")?
                            .map(str::to_owned),
                        initial_investment: columns.truthy_amount("portfolio_investment")?,
                        market_value: columns.truthy_amount("portfolio_value")?,
                        account_id: None,
                        account: None,
                        source,
                    }),
                };
                FundDetail {
                    id: Some(columns.uuid("id")?),
                    name: columns.required_string("name")?,
                    isin: columns.required_string("isin")?,
                    market: columns.truthy_text("market")?.map(str::to_owned),
                    shares: columns.amount("shares")?,
                    initial_investment: Some(columns.amount("initial_investment")?),
                    average_buy_price: Some(columns.amount("average_buy_price")?),
                    market_value: columns.amount("market_value")?,
                    r#type: columns.enumeration("type")?,
                    asset_type: columns.truthy_enumeration("asset_type")?,
                    currency: columns.required_string("currency")?,
                    portfolio,
                    source,
                    info_sheet_url: columns.string("info_sheet_url")?,
                    issuer: columns.string("issuer")?,
                    manual_data: manual_entry_data(columns)?,
                }
                .post_init()
                .map_err(|_| unreadable("fund investment"))
            },
            |entries| ProductPosition::FundInvestments(FundInvestments { entries }),
        )
    }

    fn factoring(&self, ids: &Ids) -> Result<HashMap<Uuid, ProductPosition>, ReadError> {
        self.grouped(
            GET_FACTORING,
            ids,
            |columns, gp_id| {
                FactoringDetail {
                    id: Some(columns.uuid("id")?),
                    name: columns.required_string("name")?,
                    amount: columns.amount("amount")?,
                    currency: columns.required_string("currency")?,
                    interest_rate: columns.amount("interest_rate")?,
                    gross_interest_rate: Some(columns.amount("gross_interest_rate")?),
                    late_interest_rate: columns.truthy_amount("late_interest_rate")?,
                    gross_late_interest_rate: columns.truthy_amount("gross_late_interest_rate")?,
                    last_invest_date: Some(columns.datetime("last_invest_date")?),
                    start: columns.datetime("start")?,
                    maturity: columns.date_of_datetime("maturity")?,
                    r#type: columns.required_string("type")?,
                    state: columns.required_string("state")?,
                    source: ids.source(gp_id)?,
                    profitability: None,
                    manual_data: None,
                }
                .post_init(self.today)
                .map_err(|_| unreadable("factoring profitability"))
            },
            |entries| ProductPosition::FactoringInvestments(FactoringInvestments { entries }),
        )
    }

    fn real_estate_cf(&self, ids: &Ids) -> Result<HashMap<Uuid, ProductPosition>, ReadError> {
        self.grouped(
            GET_REAL_ESTATE_CF,
            ids,
            |columns, gp_id| {
                RealEstateCFDetail {
                    id: Some(columns.uuid("id")?),
                    name: columns.required_string("name")?,
                    amount: columns.amount("amount")?,
                    pending_amount: columns.amount("pending_amount")?,
                    currency: columns.required_string("currency")?,
                    interest_rate: columns.amount("interest_rate")?,
                    last_invest_date: Some(columns.datetime("last_invest_date")?),
                    start: columns.datetime("start")?,
                    maturity: columns.date_of_datetime("maturity")?,
                    r#type: columns.required_string("type")?,
                    business_type: columns.required_string("business_type")?,
                    state: columns.required_string("state")?,
                    extended_maturity: columns.truthy_date_of_datetime("extended_maturity")?,
                    extended_interest_rate: columns.truthy_amount("extended_interest_rate")?,
                    source: ids.source(gp_id)?,
                    profitability: None,
                    manual_data: None,
                }
                .post_init(self.today)
                .map_err(|_| unreadable("real estate profitability"))
            },
            |entries| ProductPosition::RealEstateCFInvestments(RealEstateCFInvestments { entries }),
        )
    }

    fn deposits(&self, ids: &Ids) -> Result<HashMap<Uuid, ProductPosition>, ReadError> {
        self.grouped(
            GET_DEPOSITS,
            ids,
            |columns, gp_id| {
                Deposit {
                    id: Some(columns.uuid("id")?),
                    name: columns.required_string("name")?,
                    amount: columns.amount("amount")?,
                    currency: columns.required_string("currency")?,
                    expected_interests: Some(columns.amount("expected_interests")?),
                    interest_rate: columns.amount("interest_rate")?,
                    creation: columns.datetime("creation")?,
                    maturity: columns.date_of_datetime("maturity")?,
                    source: ids.source(gp_id)?,
                }
                .post_init(self.today)
                .map_err(|_| unreadable("deposit interests"))
            },
            |entries| ProductPosition::Deposits(Deposits { entries }),
        )
    }

    /// One crowdlending summary per position: a later row replaces an earlier one.
    fn crowdlending(&self, ids: &Ids) -> Result<HashMap<Uuid, ProductPosition>, ReadError> {
        let rows = self.load(GET_CROWDLENDING, ids, |columns, _| {
            Ok(Crowdlending {
                id: columns.uuid("id")?,
                total: Some(columns.amount("total")?),
                weighted_interest_rate: Some(columns.amount("weighted_interest_rate")?),
                currency: columns.required_string("currency")?,
                distribution: distribution(columns)?,
                entries: Some(Vec::new()),
            })
        })?;
        let mut result = HashMap::new();
        for (gp_id, crowdlending) in rows {
            let id = crate::columns::parse_uuid(&gp_id, "global position id")?;
            result.insert(id, ProductPosition::Crowdlending(crowdlending));
        }
        Ok(result)
    }

    fn crypto(&self, ids: &Ids) -> Result<HashMap<Uuid, ProductPosition>, ReadError> {
        let rows = self.load(GET_CRYPTO, ids, |columns, gp_id| {
            let wallet_id = columns.truthy_uuid("wallet_id")?;
            let crypto_asset = match columns.truthy_text("crypto_asset_id")? {
                None => None,
                Some(_) => {
                    let icon_urls = icon_urls(columns)?;
                    let external_ids = external_ids(columns)?;
                    Some(CryptoAsset {
                        id: Some(columns.uuid("asset_id")?),
                        name: columns.required_string("asset_name")?,
                        symbol: columns.string("asset_symbol")?,
                        icon_urls: Some(icon_urls),
                        external_ids,
                    })
                }
            };
            let position = CryptoCurrencyPosition {
                id: Some(columns.uuid("position_id")?),
                symbol: columns.required_string("symbol")?,
                name: columns.string("position_name")?,
                amount: columns.amount("amount")?,
                r#type: columns.enumeration("type")?,
                market_value: columns.optional_amount("market_value")?,
                currency: columns.string("currency")?,
                contract_address: columns.string("contract_address")?,
                chain: normalize_crypto_chain(columns.text("chain")?),
                protocol: columns.string("protocol")?,
                position_type: columns.enumeration("position_type")?,
                icon_url: columns.string("icon_url")?,
                crypto_asset,
                initial_investment: columns.truthy_amount("initial_investment")?,
                average_buy_price: columns.truthy_amount("average_buy_price")?,
                investment_currency: columns
                    .truthy_text("investment_currency")?
                    .map(str::to_owned),
                source: ids.source(gp_id)?,
            }
            .post_init()
            .map_err(|_| unreadable("crypto investment"))?;
            Ok((wallet_id, position))
        })?;
        if rows.is_empty() {
            return Ok(HashMap::new());
        }
        // `per_gp[gp_id][wallet_id]`, in the order of first appearance.
        let mut per_gp: IndexMap<String, IndexMap<Option<Uuid>, Vec<CryptoCurrencyPosition>>> =
            IndexMap::new();
        for (gp_id, (wallet_id, position)) in rows {
            per_gp
                .entry(gp_id)
                .or_default()
                .entry(wallet_id)
                .or_default()
                .push(position);
        }
        // The wallets of the entities with a position in a wallet.
        let mut entity_ids: Vec<String> = Vec::new();
        for (gp_id, wallets) in &per_gp {
            if wallets.keys().any(Option::is_some) {
                let entity = ids
                    .entity
                    .get(gp_id)
                    .ok_or_else(|| unreadable("global position id"))?;
                let id = entity.id.map(|id| id.to_string()).unwrap_or_default();
                if !entity_ids.contains(&id) {
                    entity_ids.push(id);
                }
            }
        }
        let wallets = if entity_ids.is_empty() {
            Vec::new()
        } else {
            CryptoWalletRepository::new(self.database).get_by_entity_ids(&entity_ids)?
        };
        let wallets_by_id: HashMap<Uuid, _> = wallets
            .into_iter()
            .map(|wallet| (wallet.id, wallet))
            .collect();
        let mut result = HashMap::new();
        for (gp_id, wallet_positions) in per_gp {
            let mut entries = Vec::new();
            for (wallet_id, assets) in wallet_positions {
                let wallet = match wallet_id.and_then(|id| wallets_by_id.get(&id)) {
                    Some(wallet) => CryptoCurrencyWallet {
                        id: Some(wallet.id),
                        addresses: wallet.addresses.clone(),
                        name: Some(wallet.name.clone()),
                        assets,
                        address_source: Some(wallet.address_source),
                        hd_wallet: wallet.hd_wallet.clone(),
                    },
                    None => CryptoCurrencyWallet {
                        assets,
                        ..CryptoCurrencyWallet::default()
                    },
                };
                entries.push(wallet);
            }
            let id = crate::columns::parse_uuid(&gp_id, "global position id")?;
            result.insert(
                id,
                ProductPosition::CryptoCurrencies(CryptoCurrencies { entries }),
            );
        }
        Ok(result)
    }

    fn commodities(&self, ids: &Ids) -> Result<HashMap<Uuid, ProductPosition>, ReadError> {
        self.grouped(
            GET_COMMODITIES,
            ids,
            |columns, _| {
                Ok(Commodity {
                    id: columns.uuid("id")?,
                    name: columns.required_string("name")?,
                    r#type: columns.enumeration("type")?,
                    amount: columns.amount("amount")?,
                    unit: columns.enumeration("unit")?,
                    market_value: Some(columns.amount("market_value")?),
                    currency: columns.string("currency")?,
                    initial_investment: columns.truthy_amount("initial_investment")?,
                    average_buy_price: columns.truthy_amount("average_buy_price")?,
                })
            },
            |entries| ProductPosition::Commodities(Commodities { entries }),
        )
    }

    fn derivatives(&self, ids: &Ids) -> Result<HashMap<Uuid, ProductPosition>, ReadError> {
        self.grouped(
            GET_DERIVATIVES,
            ids,
            |columns, gp_id| {
                Ok(DerivativeDetail {
                    id: Some(columns.uuid("id")?),
                    symbol: columns.required_string("symbol")?,
                    underlying_asset: columns.enumeration("underlying_asset")?,
                    contract_type: columns.enumeration("contract_type")?,
                    direction: columns.enumeration("direction")?,
                    size: columns.amount("size")?,
                    entry_price: columns.amount("entry_price")?,
                    currency: columns.required_string("currency")?,
                    mark_price: columns.truthy_amount("mark_price")?,
                    market_value: columns.truthy_amount("market_value")?,
                    unrealized_pnl: columns.truthy_amount("unrealized_pnl")?,
                    leverage: columns.truthy_amount("leverage")?,
                    margin: columns.truthy_amount("margin")?,
                    margin_type: columns.truthy_enumeration("margin_type")?,
                    liquidation_price: columns.truthy_amount("liquidation_price")?,
                    isin: columns.string("isin")?,
                    strike_price: columns.truthy_amount("strike_price")?,
                    knock_out_price: columns.truthy_amount("knock_out_price")?,
                    ratio: columns.truthy_amount("ratio")?,
                    issuer: columns.string("issuer")?,
                    underlying_symbol: columns.string("underlying_symbol")?,
                    underlying_isin: columns.string("underlying_isin")?,
                    expiry: columns.truthy_iso_date("expiry")?,
                    name: columns.string("name")?,
                    initial_investment: columns.truthy_amount("initial_investment")?,
                    source: ids.source(gp_id)?,
                })
            },
            |entries| ProductPosition::DerivativePositions(DerivativePositions { entries }),
        )
    }

    fn credits(&self, ids: &Ids) -> Result<HashMap<Uuid, ProductPosition>, ReadError> {
        self.grouped(
            GET_CREDITS,
            ids,
            |columns, gp_id| {
                Ok(CreditDetail {
                    id: Some(columns.uuid("id")?),
                    currency: columns.required_string("currency")?,
                    credit_limit: columns.amount("credit_limit")?,
                    drawn_amount: columns.amount("drawn_amount")?,
                    interest_rate: columns.amount("interest_rate")?,
                    name: columns.string("name")?,
                    pledged_amount: columns.truthy_amount("pledged_amount")?,
                    creation: columns.truthy_date_of_datetime("creation")?,
                    source: ids.source(gp_id)?,
                })
            },
            |entries| ProductPosition::Credits(Credits { entries }),
        )
    }

    /// `_batch_load_all_products`: every product of every position, the product
    /// types in Python's order.
    pub(crate) fn load_products(
        &self,
        positions: &mut [Loaded],
        products: Option<&[ProductType]>,
    ) -> Result<(), ReadError> {
        if positions.is_empty() {
            return Ok(());
        }
        type Loader<'r> =
            fn(&PositionRepository<'r>, &Ids) -> Result<HashMap<Uuid, ProductPosition>, ReadError>;
        let loaders: [(ProductType, Loader<'_>); 14] = [
            (ProductType::Account, Self::accounts),
            (ProductType::Card, Self::cards),
            (ProductType::Loan, Self::loans),
            (ProductType::StockEtf, Self::stocks),
            (ProductType::Fund, Self::funds),
            (ProductType::FundPortfolio, Self::fund_portfolios),
            (ProductType::Factoring, Self::factoring),
            (ProductType::RealEstateCf, Self::real_estate_cf),
            (ProductType::Deposit, Self::deposits),
            (ProductType::Crowdlending, Self::crowdlending),
            (ProductType::Crypto, Self::crypto),
            (ProductType::Commodity, Self::commodities),
            (ProductType::Derivative, Self::derivatives),
            (ProductType::Credit, Self::credits),
        ];
        let ids = Ids::of(positions);
        for (product_type, loader) in loaders {
            // `if products and product_type not in products`.
            if products
                .is_some_and(|products| !products.is_empty() && !products.contains(&product_type))
            {
                continue;
            }
            let results = loader(self, &ids)?;
            for loaded in positions.iter_mut() {
                if let Some(product) = results.get(&loaded.position.id) {
                    loaded
                        .position
                        .products
                        .insert(product_type, product.clone());
                }
            }
        }
        Ok(())
    }

    /// `_map_position_rows`: the positions of the rows, grouped by entity, with
    /// their products.
    fn map_position_rows(
        &self,
        sql: &str,
        values: &[Value],
        products: Option<&[ProductType]>,
    ) -> Result<PositionsByEntity, ReadError> {
        let mut statement = self.database.connection.prepare(sql).map_err(sqlite)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(values.iter()))
            .map_err(sqlite)?;
        let mut entities: HashMap<Uuid, Entity> = HashMap::new();
        let mut positions = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let columns = Columns::new(row);
            let entity_id = columns.uuid("entity_id")?;
            let entity = match entities.get(&entity_id) {
                Some(entity) => entity.clone(),
                None => {
                    let entity = map_entity_columns(columns, entity_id)?;
                    entities.insert(entity_id, entity.clone());
                    entity
                }
            };
            let position = GlobalPosition {
                id: columns.uuid("id")?,
                entity: entity.clone(),
                date: Some(columns.datetime("date")?),
                products: ProductPositions::new(),
                source: columns.enumeration("source")?,
                entity_account_id: columns.truthy_uuid("entity_account_id")?,
            };
            positions.push(Loaded { entity, position });
        }
        self.load_products(&mut positions, products)?;
        let mut result = PositionsByEntity::new();
        for loaded in positions {
            result
                .entry(loaded.entity)
                .or_default()
                .push(loaded.position);
        }
        Ok(result)
    }

    /// `_get_real_grouped_by_entity`.
    fn real_grouped_by_entity(
        &self,
        query: &PositionQueryRequest,
    ) -> Result<PositionsByEntity, ReadError> {
        let mut conditions = Vec::new();
        let mut values = Vec::new();
        if let Some(entities) = query
            .entities
            .as_ref()
            .filter(|entities| !entities.is_empty())
        {
            conditions.push(format!(
                "gp.entity_id IN ({})",
                vec!["?"; entities.len()].join(", ")
            ));
            values.extend(entities.iter().map(|id| Value::Text(id.to_string())));
        }
        if let Some(excluded) = query
            .excluded_entities
            .as_ref()
            .filter(|excluded| !excluded.is_empty())
        {
            conditions.push(format!(
                "gp.entity_id NOT IN ({})",
                vec!["?"; excluded.len()].join(", ")
            ));
            values.extend(excluded.iter().map(|id| Value::Text(id.to_string())));
        }
        let mut sql = REAL_GROUPED_BY_ENTITY_BASE.to_owned();
        if !conditions.is_empty() {
            sql.push_str(" AND ");
            sql.push_str(&conditions.join(" AND "));
        }
        self.map_position_rows(&sql, &values, query.products.as_deref())
    }

    /// `_get_non_real_grouped_by_entity`: the positions of the last import, whatever
    /// the excluded entities.
    fn non_real_grouped_by_entity(
        &self,
        query: &PositionQueryRequest,
    ) -> Result<PositionsByEntity, ReadError> {
        let mut sql = NON_REAL_GROUPED_BY_ENTITY_BASE.to_owned();
        let mut values = Vec::new();
        if let Some(entities) = query
            .entities
            .as_ref()
            .filter(|entities| !entities.is_empty())
        {
            sql.push_str(" WHERE ");
            sql.push_str(&format!(
                "gp.entity_id IN ({})",
                vec!["?"; entities.len()].join(", ")
            ));
            values.extend(entities.iter().map(|id| Value::Text(id.to_string())));
        }
        self.map_position_rows(&sql, &values, query.products.as_deref())
    }
}

/// `PositionQueries.GET_LOANS_BY_HASHES`, word for word.
const GET_LOANS_BY_HASHES: &str = "WITH latest_per_entity AS (  SELECT entity_id, COALESCE(entity_account_id, '') as ea_key, MAX(date) as latest_date  FROM global_positions GROUP BY entity_id, ea_key) SELECT lp.*, gp.entity_id, gp.source FROM loan_positions lp JOIN global_positions gp ON lp.global_position_id = gp.id JOIN latest_per_entity lpe ON gp.entity_id = lpe.entity_id   AND COALESCE(gp.entity_account_id, '') = lpe.ea_key   AND gp.date = lpe.latest_date WHERE lp.hash IN ({placeholders})";

/// `_row_to_loan(row)` of a row of `GET_LOANS_BY_HASHES`.
fn row_to_loan(columns: Columns<'_, '_>) -> Result<Loan, ReadError> {
    Loan {
        id: Some(columns.uuid("id")?),
        r#type: columns.enumeration("type")?,
        currency: columns.required_string("currency")?,
        name: columns.string("name")?,
        current_installment: columns.amount("current_installment")?,
        interest_rate: columns.amount("interest_rate")?,
        interest_type: columns.enumeration("interest_type")?,
        installment_frequency: columns.enumeration("installment_frequency")?,
        installment_interests: columns.truthy_amount("installment_interests")?,
        fixed_interest_rate: columns.truthy_amount("fixed_interest_rate")?,
        loan_amount: columns.amount("loan_amount")?,
        next_payment_date: columns.truthy_date_of_datetime("next_payment_date")?,
        principal_outstanding: columns.amount("principal_outstanding")?,
        euribor_rate: columns.truthy_amount("euribor_rate")?,
        fixed_years: truthy_integer(columns, "fixed_years")?,
        creation: columns.date_of_datetime("creation")?,
        maturity: columns.date_of_datetime("maturity")?,
        unpaid: columns.truthy_amount("unpaid")?,
        hash: columns.truthy_text("hash")?.unwrap_or_default().to_owned(),
        manual_data: None,
        source: columns.enumeration("source")?,
        principal_paid: None,
    }
    .post_init()
    .map_err(|_| unreadable("principal paid"))
}

impl PositionPort for PositionRepository<'_> {
    fn get_loans_by_hash(&self, hashes: &[String]) -> Result<IndexMap<String, Loan>, ReadError> {
        let mut loans = IndexMap::new();
        if hashes.is_empty() {
            return Ok(loans);
        }
        let marks = vec!["?"; hashes.len()].join(",");
        let sql = GET_LOANS_BY_HASHES.replace("{placeholders}", &marks);
        let mut statement = self.database.connection.prepare(&sql).map_err(sqlite)?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(hashes.iter()))
            .map_err(sqlite)?;
        while let Some(row) = rows.next().map_err(sqlite)? {
            let loan = row_to_loan(Columns::new(row))?;
            loans.insert(loan.hash.clone(), loan);
        }
        Ok(loans)
    }

    fn get_last_by_entity_broken_down(
        &self,
        query: &PositionQueryRequest,
    ) -> Result<PositionsByEntity, ReadError> {
        let real = if query.real.is_none_or(|real| real) {
            self.real_grouped_by_entity(query)?
        } else {
            PositionsByEntity::new()
        };
        let manual = if query.real.is_none_or(|real| !real) {
            self.non_real_grouped_by_entity(query)?
        } else {
            PositionsByEntity::new()
        };
        let mut result = PositionsByEntity::new();
        for (entity, positions) in real.into_iter().chain(manual) {
            result.entry(entity).or_default().extend(positions);
        }
        Ok(result)
    }

    fn get_last_grouped_by_entity(
        &self,
        query: &PositionQueryRequest,
    ) -> Result<IndexMap<Entity, GlobalPosition>, ReadError> {
        let real = if query.real.is_none_or(|real| real) {
            self.real_grouped_by_entity(query)?
        } else {
            PositionsByEntity::new()
        };
        let mut manual = if query.real.is_none_or(|real| !real) {
            self.non_real_grouped_by_entity(query)?
        } else {
            PositionsByEntity::new()
        };
        let aggregate = |positions: Vec<GlobalPosition>| {
            aggregate_positions(positions)
                .map_err(|error| ReadError::Unreadable(format!("positions Python adds: {error}")))
        };
        let mut result = IndexMap::new();
        for (entity, positions) in real {
            let Some(mut aggregated) = aggregate(positions)? else {
                continue;
            };
            if let Some(manual_positions) = manual.shift_remove(&entity)
                && let Some(manual_sum) = aggregate(manual_positions)?
            {
                aggregated = add_positions(aggregated, manual_sum).map_err(|error| {
                    ReadError::Unreadable(format!("positions Python adds: {error}"))
                })?;
            }
            result.insert(entity, aggregated);
        }
        for (entity, positions) in manual {
            if let Some(aggregated) = aggregate(positions)? {
                result.insert(entity, aggregated);
            }
        }
        Ok(result)
    }
}
