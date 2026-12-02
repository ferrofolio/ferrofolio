// SPDX-License-Identifier: AGPL-3.0-only

//! `GET /api/v1/historic`, ported from
//! `ferrofolio/infrastructure/controller/routes/historic.py`.
//!
//! One page of the history of finished investments, each entry with its related
//! transactions. The query is read as the Python route reads it, in its order: the
//! entities with `uuid.UUID` and the product types, each answering `400` with
//! Python's message, `page` and `limit` with `int()`, whose failure Python answers
//! with `500` and Rust passes on, then the sort field and order, again `400`.

use axum::extract::{Request, State};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use core_app::ports::ReadError;
use core_app::use_cases::get_historic::GetHistoric;
use core_domain::global_position::ProductType;
use core_domain::historic::{
    BaseHistoricEntry, HistoricEntry, HistoricQueryRequest, HistoricSortBy, SortOrder,
};
use core_domain::{Uuid, pyuuid};
use infra_db::Database;
use infra_db::entity::EntityRepository;
use infra_db::historic::HistoricRepository;
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::pycompat::{self, PyInt};
use crate::routes::database::{self, Reply};
use crate::routes::pyjson::{amount, date, datetime, entity, optional_amount, respond, uuid};
use crate::routes::transactions::investment_json;

pub const PATH: &str = "/api/v1/historic";

/// `GET /api/v1/historic`: one page of the history.
pub async fn get_historic(State(state): State<AppState>, request: Request) -> Response {
    database::serve(&state, request, prepare).await
}

fn prepare(
    _state: &AppState,
    parts: &Parts,
) -> Result<impl FnOnce(&Database) -> Reply + Send + use<>, ApiError> {
    let parsed = parse_query(parts.uri.query().unwrap_or_default())?;
    Ok(move |database: &Database| {
        let query = match parsed {
            Parsed::Query(query) => query,
            Parsed::PassOn(reason) => return Reply::PassOn(reason.to_owned()),
        };
        let historic = HistoricRepository::new(database);
        let entities = EntityRepository::new(database);
        match GetHistoric::new(&historic, &entities).execute(&query) {
            Ok(result) => match historic_json(&result) {
                Some(body) => Reply::Answer(respond(&body)),
                None => Reply::PassOn("an amount a float cannot hold".to_owned()),
            },
            Err(ReadError::Unreadable(reason)) => Reply::PassOn(reason),
            Err(ReadError::Failed(error)) => {
                tracing::error!(%error, "reading the history failed");
                Reply::Answer(ApiError::Unexpected(error.0).into_response())
            }
        }
    })
}

/// What the route makes of the query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    Query(HistoricQueryRequest),
    /// Python fails with `500` before it reads the database; it answers.
    PassOn(&'static str),
}

fn invalid(message: String) -> ApiError {
    ApiError::InvalidRequest(message)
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

/// The route's reading of `request.args`, in its order.
pub fn parse_query(query: &str) -> Result<Parsed, ApiError> {
    let mut entities = Vec::new();
    for text in pycompat::query_values(query, "entity") {
        let id = pyuuid::parse(&text)
            .ok()
            .and_then(|canonical| Uuid::parse_str(&canonical).ok())
            .ok_or_else(|| invalid(format!("Invalid entity UUID: {text}")))?;
        entities.push(id);
    }
    let mut product_types = Vec::new();
    for text in pycompat::query_values(query, "product_type") {
        let product = ProductType::from_value(&text)
            .ok_or_else(|| invalid(format!("Invalid product_type: {text}")))?;
        product_types.push(product);
    }
    let (page, limit) = match (int_arg(query, "page", 1), int_arg(query, "limit", 20)) {
        (Ok(page), Ok(limit)) => (page, limit),
        (Err(reason), _) | (_, Err(reason)) => return Ok(Parsed::PassOn(reason)),
    };
    let sort_by = match first(query, "sort_by").filter(|text| !text.is_empty()) {
        None => HistoricSortBy::Maturity,
        Some(text) => HistoricSortBy::from_value(&text)
            .ok_or_else(|| invalid(format!("Invalid sort_by: {text}")))?,
    };
    let sort_order = match first(query, "sort_order").filter(|text| !text.is_empty()) {
        None => SortOrder::Desc,
        Some(text) => SortOrder::from_value(&text)
            .ok_or_else(|| invalid(format!("Invalid sort_order: {text}")))?,
    };
    Ok(Parsed::Query(HistoricQueryRequest {
        entities: (!entities.is_empty()).then_some(entities),
        excluded_entities: None,
        product_types: (!product_types.is_empty()).then_some(product_types),
        page,
        limit,
        sort_by,
        sort_order,
    }))
}

/// The fields of `BaseHistoricEntry` with those of the subclass, as `asdict`
/// writes them.
fn with_base(base: &BaseHistoricEntry, fields: Value) -> Option<Value> {
    let related = base
        .related_txs
        .iter()
        .map(investment_json)
        .collect::<Option<Vec<_>>>()?;
    let mut object = Map::new();
    object.insert("id".to_owned(), uuid(Some(base.id)));
    object.insert("name".to_owned(), json!(base.name));
    object.insert("invested".to_owned(), amount(base.invested)?);
    object.insert("repaid".to_owned(), optional_amount(base.repaid)?);
    object.insert("returned".to_owned(), optional_amount(base.returned)?);
    object.insert("currency".to_owned(), json!(base.currency));
    object.insert(
        "last_invest_date".to_owned(),
        datetime(Some(&base.last_invest_date)),
    );
    object.insert(
        "last_tx_date".to_owned(),
        datetime(Some(&base.last_tx_date)),
    );
    object.insert(
        "effective_maturity".to_owned(),
        datetime(base.effective_maturity.as_ref()),
    );
    object.insert("net_return".to_owned(), optional_amount(base.net_return)?);
    object.insert("fees".to_owned(), optional_amount(base.fees)?);
    object.insert("retentions".to_owned(), optional_amount(base.retentions)?);
    object.insert("interests".to_owned(), optional_amount(base.interests)?);
    object.insert("state".to_owned(), json!(base.state));
    object.insert("entity".to_owned(), entity(&base.entity));
    object.insert("product_type".to_owned(), json!(base.product_type.as_str()));
    object.insert("related_txs".to_owned(), Value::Array(related));
    object.insert("entity_account_id".to_owned(), uuid(base.entity_account_id));
    object.insert("source".to_owned(), json!(base.source.as_str()));
    object.insert("manual_key".to_owned(), json!(base.manual_key));
    if let Value::Object(fields) = fields {
        object.extend(fields);
    }
    Some(Value::Object(object))
}

fn entry_json(entry: &HistoricEntry) -> Option<Value> {
    match entry {
        HistoricEntry::Factoring(entry) => with_base(
            &entry.base,
            json!({
                "interest_rate": amount(entry.interest_rate)?,
                "gross_interest_rate": amount(entry.gross_interest_rate)?,
                "maturity": date(Some(entry.maturity)),
                "type": entry.r#type,
            }),
        ),
        HistoricEntry::RealEstateCf(entry) => with_base(
            &entry.base,
            json!({
                "interest_rate": amount(entry.interest_rate)?,
                "maturity": date(Some(entry.maturity)),
                "extended_maturity": date(entry.extended_maturity),
                "type": entry.r#type,
                "business_type": entry.business_type,
            }),
        ),
    }
}

/// `{"entries": [...]}`; `None` where an amount is not finite as a float.
fn historic_json(entries: &[HistoricEntry]) -> Option<Value> {
    let entries = entries.iter().map(entry_json).collect::<Option<Vec<_>>>()?;
    Some(json!({ "entries": entries }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(text: &str) -> String {
        match parse_query(text) {
            Err(ApiError::InvalidRequest(message)) => message,
            other => panic!("{text}: {other:?}"),
        }
    }

    #[test]
    fn reads_the_query_like_the_python_route() {
        let Ok(Parsed::Query(query)) = parse_query("sort_by=&sort_order=asc&limit=3") else {
            panic!("not read");
        };
        assert_eq!(query.sort_by, HistoricSortBy::Maturity);
        assert_eq!(query.sort_order, SortOrder::Asc);
        assert_eq!((query.page, query.limit), (1, 3));
        assert_eq!(message("entity=x&product_type=y"), "Invalid entity UUID: x");
        assert_eq!(message("product_type=y&page=x"), "Invalid product_type: y");
        assert_eq!(message("sort_by=name"), "Invalid sort_by: name");
        assert_eq!(message("sort_order=ASC"), "Invalid sort_order: ASC");
        // `int()` fails before the sort is read.
        assert!(matches!(
            parse_query("page=x&sort_by=name"),
            Ok(Parsed::PassOn(_))
        ));
    }
}
