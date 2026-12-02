// SPDX-License-Identifier: AGPL-3.0-only

//! `GET /api/v1/transactions`, ported from
//! `ferrofolio/infrastructure/controller/routes/transactions.py`.
//!
//! One page of the transactions of every product type, newest first, with the
//! labels and transfer pair of each account transaction. The query is read as the
//! Python route reads it, in its order: `page` and `limit` with `int()`, the
//! historic entry and the labels with `uuid.UUID`, each answering `400` with
//! Python's message, then the rest through pydantic's validation of
//! `TransactionQueryRequest`. Whatever Python answers with `500` before it reads
//! the database (an `int()` or pydantic rejects) is passed on, as is a stored value
//! Python reads differently or fails on.
//!
//! The route sets no sort: Python ignores `sort_by` and `sort_order` here and
//! always sorts by date, newest first, then by id.

use axum::extract::{Request, State};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use core_app::ports::ReadError;
use core_app::use_cases::get_transactions::GetTransactions;
use core_domain::global_position::ProductType;
use core_domain::pyuuid;
use core_domain::transactions::{
    AccountTx, BaseTx, InvestmentTx, LendingTx, TransactionQueryRequest, TransferPair, Tx, TxLabel,
    TxType,
};
use core_domain::{StrEnum, Uuid};
use infra_db::Database;
use infra_db::entity::EntityRepository;
use infra_db::transactions::TransactionRepository;
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::pycompat::{self, PyInt};
use crate::routes::database::{self, Reply};
use crate::routes::pyjson::{amount, datetime, entity, optional_amount, respond, uuid};

pub const PATH: &str = "/api/v1/transactions";

/// The longest search Python keeps, in characters.
const SEARCH_LIMIT: usize = 100;

/// `GET /api/v1/transactions`: one page of the transactions.
pub async fn get_transactions(State(state): State<AppState>, request: Request) -> Response {
    database::serve(&state, request, prepare).await
}

fn prepare(
    _state: &AppState,
    parts: &Parts,
) -> Result<impl FnOnce(&Database) -> Reply + Send + use<>, ApiError> {
    let parsed = parse_query(parts.uri.query().unwrap_or_default())?;
    Ok(move |database: &Database| {
        let query = match parsed {
            Parsed::Query(query) => *query,
            Parsed::PassOn(reason) => return Reply::PassOn(reason.to_owned()),
        };
        let transactions = TransactionRepository::new(database);
        let entities = EntityRepository::new(database);
        match GetTransactions::new(&transactions, &entities).execute(&query) {
            Ok(result) => match transactions_json(&result) {
                Some(body) => Reply::Answer(respond(&body)),
                None => Reply::PassOn("an amount a float cannot hold".to_owned()),
            },
            Err(ReadError::Unreadable(reason)) => Reply::PassOn(reason),
            Err(ReadError::Failed(error)) => {
                tracing::error!(%error, "reading the transactions failed");
                Reply::Answer(ApiError::Unexpected(error.0).into_response())
            }
        }
    })
}

/// What the route makes of the query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    Query(Box<TransactionQueryRequest>),
    /// Python fails with `500` before it reads the database; it answers.
    PassOn(&'static str),
}

/// `request.args.get(name)`: the first value.
fn first(query: &str, name: &str) -> Option<String> {
    pycompat::query_values(query, name).into_iter().next()
}

/// `int(request.args.get(name, default))`.
fn int_arg(query: &str, name: &str, default: i64) -> Result<i64, &'static str> {
    match first(query, name).map(|value| pycompat::py_int(&value)) {
        None => Ok(default),
        Some(PyInt::Value(value)) => Ok(value),
        Some(PyInt::Invalid) => Err("a page or limit int() rejects"),
        Some(PyInt::OutOfRange) => Err("a page or limit outside the range of i64"),
    }
}

/// `UUID(text)`.
fn python_uuid(text: &str) -> Option<Uuid> {
    pyuuid::parse(text)
        .ok()
        .and_then(|canonical| Uuid::parse_str(&canonical).ok())
}

/// Each value read by pydantic as a member of `E`, `None` where it rejects one.
fn members<E: StrEnum>(values: &[String]) -> Option<Vec<E>> {
    values.iter().map(|value| E::from_value(value)).collect()
}

/// `list(values) or None`.
fn non_empty<T>(items: Vec<T>) -> Option<Vec<T>> {
    (!items.is_empty()).then_some(items)
}

/// The route's reading of `request.args`, in its order.
pub fn parse_query(query: &str) -> Result<Parsed, ApiError> {
    let (page, limit) = match (int_arg(query, "page", 1), int_arg(query, "limit", 10)) {
        (Ok(page), Ok(limit)) => (page, limit),
        (Err(reason), _) | (_, Err(reason)) => return Ok(Parsed::PassOn(reason)),
    };
    let entities = pycompat::query_values(query, "entity");
    let product_types = pycompat::query_values(query, "product_type");
    let from_date = first(query, "from_date");
    let to_date = first(query, "to_date").map(|to_date| {
        // `if to_date and len(to_date) == 10`: a date becomes its last microsecond.
        if to_date.chars().count() == 10 {
            format!("{to_date}T23:59:59.999999")
        } else {
            to_date
        }
    });
    let types = pycompat::query_values(query, "type");
    // An empty id skips `UUID(...)` and reaches pydantic, which rejects it.
    let historic_entry_id = match first(query, "historic_entry_id") {
        None => None,
        Some(text) if text.is_empty() => {
            return Ok(Parsed::PassOn("an empty historic entry id"));
        }
        Some(text) => Some(python_uuid(&text).ok_or_else(|| {
            ApiError::BadRequestError("Invalid historic_entry_id format".to_owned())
        })?),
    };
    let label_ids = |name: &str| {
        pycompat::query_values(query, name)
            .iter()
            .map(|text| python_uuid(text))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| ApiError::BadRequestError("Invalid label format".to_owned()))
    };
    let labels = label_ids("label")?;
    let excluded_labels = label_ids("exclude_label")?;
    let unlabeled = first(query, "unlabeled").is_some_and(|value| value.to_lowercase() == "true");
    // `(request.args.get("search") or "").strip()[:100] or None`.
    let search: String = pycompat::strip(&first(query, "search").unwrap_or_default())
        .chars()
        .take(SEARCH_LIMIT)
        .collect();

    // `TransactionQueryRequest(...)`: pydantic reads the rest, and fails with `500`
    // on a value it rejects.
    let Some(entities) = entities
        .iter()
        .map(|value| pyuuid::parse_pydantic(value))
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(Parsed::PassOn("an entity id pydantic rejects"));
    };
    let Some(product_types) = members::<ProductType>(&product_types) else {
        return Ok(Parsed::PassOn("a product type pydantic rejects"));
    };
    let Some(types) = members::<TxType>(&types) else {
        return Ok(Parsed::PassOn("a transaction type pydantic rejects"));
    };
    let read_date = |text: Option<String>| match text {
        None => Ok(None),
        Some(text) => pycompat::pydantic_datetime(&text)
            .map(Some)
            .ok_or("a date Rust does not read as pydantic does"),
    };
    let (from_date, to_date) = match (read_date(from_date), read_date(to_date)) {
        (Ok(from_date), Ok(to_date)) => (from_date, to_date),
        (Err(reason), _) | (_, Err(reason)) => return Ok(Parsed::PassOn(reason)),
    };
    Ok(Parsed::Query(Box::new(TransactionQueryRequest {
        page,
        limit,
        entities: non_empty(entities),
        excluded_entities: None,
        product_types: non_empty(product_types),
        from_date,
        to_date,
        types: non_empty(types),
        historic_entry_id,
        labels: non_empty(labels),
        excluded_labels: non_empty(excluded_labels),
        unlabeled,
        search: (!search.is_empty()).then_some(search),
        ..TransactionQueryRequest::default()
    })))
}

/// The fields of `BaseTx` with those of the subclass, as `asdict` writes them.
fn with_base(base: &BaseTx, fields: Value) -> Option<Value> {
    let mut object = Map::new();
    object.insert("id".to_owned(), uuid(base.id));
    object.insert("ref".to_owned(), json!(base.r#ref));
    object.insert("name".to_owned(), json!(base.name));
    object.insert("amount".to_owned(), amount(base.amount)?);
    object.insert("currency".to_owned(), json!(base.currency));
    object.insert("type".to_owned(), json!(base.r#type.as_str()));
    object.insert("date".to_owned(), datetime(Some(&base.date)));
    object.insert("entity".to_owned(), entity(&base.entity));
    object.insert("source".to_owned(), json!(base.source.as_str()));
    object.insert("product_type".to_owned(), json!(base.product_type.as_str()));
    object.insert("entity_account_id".to_owned(), uuid(base.entity_account_id));
    if let Value::Object(fields) = fields {
        object.extend(fields);
    }
    Some(Value::Object(object))
}

fn enum_or_null<E: StrEnum>(value: Option<E>) -> Value {
    value.map_or(Value::Null, |member| json!(member.as_str()))
}

fn label_json(label: &TxLabel) -> Option<Value> {
    Some(json!({
        "label_id": uuid(Some(label.label_id)),
        "origin": label.origin.as_str(),
        "rule_id": uuid(label.rule_id),
        "provider": label.provider,
        "confidence": optional_amount(label.confidence)?,
    }))
}

fn transfer_pair_json(pair: Option<&TransferPair>) -> Value {
    pair.map_or(Value::Null, |pair| {
        json!({
            "tx_id": uuid(Some(pair.tx_id)),
            "entity_id": uuid(pair.entity_id),
            "rule_id": uuid(pair.rule_id),
        })
    })
}

pub(crate) fn account_json(tx: &AccountTx) -> Option<Value> {
    let labels = match &tx.labels {
        None => Value::Null,
        Some(labels) => Value::Array(labels.iter().map(label_json).collect::<Option<_>>()?),
    };
    with_base(
        &tx.base,
        json!({
            "fees": amount(tx.fees)?,
            "retentions": amount(tx.retentions)?,
            "interest_rate": optional_amount(tx.interest_rate)?,
            "avg_balance": optional_amount(tx.avg_balance)?,
            "net_amount": optional_amount(tx.net_amount)?,
            "counterparty": tx.counterparty,
            "iban": tx.iban,
            "linked_tx": tx.linked_tx,
            "labels": labels,
            "labels_locked": tx.labels_locked,
            "transfer_pair": transfer_pair_json(tx.transfer_pair.as_ref()),
        }),
    )
}

fn lending_json(tx: &LendingTx) -> Option<Value> {
    with_base(
        &tx.base,
        json!({
            "fees": amount(tx.fees)?,
            "retentions": amount(tx.retentions)?,
            "net_amount": optional_amount(tx.net_amount)?,
        }),
    )
}

/// An investment transaction as `asdict` writes its class.
pub(crate) fn investment_json(tx: &InvestmentTx) -> Option<Value> {
    match tx {
        InvestmentTx::Stock(tx) => with_base(
            &tx.base,
            json!({
                "shares": optional_amount(tx.shares)?,
                "price": amount(tx.price)?,
                "fees": amount(tx.fees)?,
                "net_amount": optional_amount(tx.net_amount)?,
                "isin": tx.isin,
                "ticker": tx.ticker,
                "market": tx.market,
                "retentions": optional_amount(tx.retentions)?,
                "order_date": datetime(tx.order_date.as_ref()),
                "linked_tx": tx.linked_tx,
                "equity_type": enum_or_null(tx.equity_type),
                "split_ratio": optional_amount(tx.split_ratio)?,
            }),
        ),
        InvestmentTx::Crypto(tx) => with_base(
            &tx.base,
            json!({
                "currency_amount": amount(tx.currency_amount)?,
                "symbol": tx.symbol,
                "price": amount(tx.price)?,
                "fees": amount(tx.fees)?,
                "contract_address": tx.contract_address,
                "net_amount": optional_amount(tx.net_amount)?,
                "retentions": optional_amount(tx.retentions)?,
                "order_date": datetime(tx.order_date.as_ref()),
            }),
        ),
        InvestmentTx::Fund(tx) => with_base(
            &tx.base,
            json!({
                "shares": optional_amount(tx.shares)?,
                "price": amount(tx.price)?,
                "fees": amount(tx.fees)?,
                "net_amount": optional_amount(tx.net_amount)?,
                "isin": tx.isin,
                "market": tx.market,
                "retentions": optional_amount(tx.retentions)?,
                "order_date": datetime(tx.order_date.as_ref()),
                "fund_type": enum_or_null(tx.fund_type),
                "split_ratio": optional_amount(tx.split_ratio)?,
            }),
        ),
        InvestmentTx::FundPortfolio(tx) => with_base(
            &tx.base,
            json!({
                "portfolio_name": tx.portfolio_name,
                "iban": tx.iban,
                "fees": amount(tx.fees)?,
            }),
        ),
        InvestmentTx::Factoring(tx)
        | InvestmentTx::RealEstateCf(tx)
        | InvestmentTx::Deposit(tx) => lending_json(tx),
    }
}

/// `{"transactions": [...]}`; `None` where an amount is not finite as a float.
fn transactions_json(txs: &[Tx]) -> Option<Value> {
    let entries = txs
        .iter()
        .map(|tx| match tx {
            Tx::Account(tx) => account_json(tx),
            Tx::Investment(tx) => investment_json(tx),
        })
        .collect::<Option<Vec<_>>>()?;
    Some(json!({ "transactions": entries }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(text: &str) -> TransactionQueryRequest {
        match parse_query(text) {
            Ok(Parsed::Query(query)) => *query,
            other => panic!("{text}: {other:?}"),
        }
    }

    fn passed_on(text: &str) -> bool {
        matches!(parse_query(text), Ok(Parsed::PassOn(_)))
    }

    fn error(text: &str) -> String {
        match parse_query(text) {
            Err(ApiError::BadRequestError(message)) => message,
            other => panic!("{text}: {other:?}"),
        }
    }

    #[test]
    fn reads_the_query_like_the_python_route() {
        let id = "550e8400-e29b-41d4-a716-446655440000";
        let read = query(&format!(
            "page=2&limit=+5&entity={}&to_date=2026-01-31&search=++%C3%A9t%C3%A9++&unlabeled=TRUE&sort_by=amount",
            id.to_uppercase()
        ));
        assert_eq!((read.page, read.limit), (2, 5));
        assert_eq!(read.entities, Some(vec![Uuid::parse_str(id).unwrap()]));
        assert_eq!(read.to_date.as_deref(), Some("2026-01-31T23:59:59.999999"));
        assert_eq!(read.search.as_deref(), Some("été"));
        assert!(read.unlabeled);
        assert_eq!(read.sort_by, Default::default());
        assert_eq!(query("search=+++").search, None);
        assert_eq!(
            query(&format!("search={}", "x".repeat(150)))
                .search
                .map(|search| search.len()),
            Some(SEARCH_LIMIT)
        );
    }

    #[test]
    fn answers_and_passes_on_in_python_order() {
        assert_eq!(
            error("historic_entry_id=x"),
            "Invalid historic_entry_id format"
        );
        assert_eq!(error("label=x"), "Invalid label format");
        assert_eq!(error("exclude_label=x&entity=x"), "Invalid label format");
        // `int()` fails before the labels are read.
        assert!(passed_on("page=x&label=x"));
        assert!(passed_on("limit=99999999999999999999"));
        assert!(passed_on("historic_entry_id="));
        assert!(passed_on("entity=+550e8400-e29b-41d4-a716-446655440000"));
        assert!(passed_on("product_type=stock_etf"));
        assert!(passed_on("type=buy"));
        assert!(passed_on("from_date="));
        assert!(passed_on("to_date=1700000000"));
    }
}
