// SPDX-License-Identifier: AGPL-3.0-only

//! `GET /api/v1/real-estate`, ported from
//! `ferrofolio/infrastructure/controller/routes/list_real_estate.py`.
//!
//! Every property with its flows, each flow with its next date from today, and
//! the figures of a linked loan taken from the latest position of its entity. A
//! property stored in a form Python's writer does not produce goes to Python.

use axum::extract::{Request, State};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use core_app::ports::ReadError;
use core_app::use_cases::list_real_estate::ListRealEstate;
use core_domain::real_estate::{RealEstate, RealEstateFlow, RealEstateFlowPayload};
use infra_db::Database;
use infra_db::position::PositionRepository;
use infra_db::real_estate::RealEstateRepository;
use serde_json::{Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::routes::database::{self, Reply};
use crate::routes::pyjson::{amount, date, optional_amount, respond};

pub const PATH: &str = "/api/v1/real-estate";

/// `GET /api/v1/real-estate`: every property.
pub async fn get_real_estate(State(state): State<AppState>, request: Request) -> Response {
    database::serve(&state, request, prepare).await
}

fn prepare(
    state: &AppState,
    _parts: &Parts,
) -> Result<impl FnOnce(&Database) -> Reply + Send + use<>, ApiError> {
    let clock = state.clock.clone();
    Ok(move |database: &Database| {
        let repository = RealEstateRepository::new(database);
        let positions = PositionRepository::new(database, clock.today());
        match ListRealEstate::new(&repository, &positions, clock.as_ref()).execute() {
            Ok(entries) => match entries
                .iter()
                .map(real_estate_json)
                .collect::<Option<Vec<_>>>()
            {
                Some(body) => Reply::Answer(respond(&Value::Array(body))),
                None => Reply::PassOn("an amount a float cannot hold".to_owned()),
            },
            Err(ReadError::Unreadable(reason)) => Reply::PassOn(reason),
            Err(ReadError::Failed(error)) => {
                tracing::error!(%error, "reading the real estate failed");
                Reply::Answer(ApiError::Unexpected(error.0).into_response())
            }
        }
    })
}

/// `_serialize_flow_payload(payload)`.
fn payload_json(payload: &RealEstateFlowPayload) -> Option<Value> {
    Some(match payload {
        RealEstateFlowPayload::Loan(loan) => json!({
            "type": loan.r#type.as_str(),
            "loan_amount": optional_amount(loan.loan_amount)?,
            "interest_rate": amount(loan.interest_rate)?,
            "euribor_rate": optional_amount(loan.euribor_rate)?,
            "interest_type": loan.interest_type.as_str(),
            "fixed_years": loan.fixed_years,
            "fixed_interest_rate": optional_amount(loan.fixed_interest_rate)?,
            "principal_outstanding": amount(loan.principal_outstanding)?,
            "monthly_interests": optional_amount(loan.monthly_interests)?,
        }),
        RealEstateFlowPayload::Cost { tax_deductible }
        | RealEstateFlowPayload::Supply { tax_deductible } => {
            json!({ "tax_deductible": tax_deductible })
        }
        RealEstateFlowPayload::Rent => json!({}),
    })
}

fn flow_json(flow: &RealEstateFlow) -> Option<Value> {
    let periodic = match &flow.periodic_flow {
        None => Value::Null,
        Some(periodic) => json!({
            "id": periodic.id,
            "name": periodic.name,
            "amount": amount(periodic.amount)?,
            "currency": periodic.currency,
            "flow_type": periodic.flow_type.value(),
            "frequency": periodic.frequency.as_str(),
            "category": periodic.category,
            "enabled": periodic.enabled,
            "since": date(Some(periodic.since)),
            "until": date(periodic.until),
            "icon": periodic.icon,
            "next_date": date(periodic.next_date),
            "max_amount": optional_amount(periodic.max_amount)?,
        }),
    };
    Some(json!({
        "periodic_flow_id": flow.periodic_flow_id,
        "flow_subtype": flow.flow_subtype.as_str(),
        "description": flow.description,
        "linked_loan_hash": flow.linked_loan_hash,
        "payload": payload_json(&flow.payload)?,
        "periodic_flow": periodic,
    }))
}

/// `_serialize_real_estate(real_estate)`.
fn real_estate_json(entry: &RealEstate) -> Option<Value> {
    let expenses = entry
        .purchase_info
        .expenses
        .iter()
        .map(|expense| {
            Some(json!({
                "concept": expense.concept,
                "amount": amount(expense.amount)?,
                "description": expense.description,
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    let valuations = entry
        .valuation_info
        .valuations
        .iter()
        .map(|valuation| {
            Some(json!({
                "date": valuation.date.to_string(),
                "amount": amount(valuation.amount)?,
                "notes": valuation.notes,
                "market_value": valuation.market_value,
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    let rental_data = match &entry.rental_data {
        None => Value::Null,
        Some(rental) => json!({
            "marginal_tax_rate": optional_amount(rental.marginal_tax_rate)?,
            "vacancy_rate": optional_amount(rental.vacancy_rate)?,
            "amortizations": rental
                .amortizations
                .iter()
                .map(|amortization| {
                    Some(json!({
                        "concept": amortization.concept,
                        "base_amount": amount(amortization.base_amount)?,
                        "amount": amount(amortization.amount)?,
                        "percentage": amount(amortization.percentage)?,
                    }))
                })
                .collect::<Option<Vec<_>>>()?,
        }),
    };
    let basic = &entry.basic_info;
    Some(json!({
        "id": entry.id,
        "basic_info": {
            "name": basic.name,
            "photo_url": basic.photo_url,
            "is_residence": basic.is_residence,
            "is_rented": basic.is_rented,
            "bathrooms": basic.bathrooms,
            "bedrooms": basic.bedrooms,
        },
        "location": {
            "address": entry.location.address,
            "cadastral_reference": entry.location.cadastral_reference,
        },
        "purchase_info": {
            "date": entry.purchase_info.date.to_string(),
            "price": amount(entry.purchase_info.price)?,
            "expenses": expenses,
        },
        "valuation_info": {
            "estimated_market_value": amount(entry.valuation_info.estimated_market_value)?,
            "annual_appreciation": optional_amount(entry.valuation_info.annual_appreciation)?,
            "valuations": valuations,
        },
        "flows": entry.flows.iter().map(flow_json).collect::<Option<Vec<_>>>()?,
        "currency": entry.currency,
        "created_at": entry.created_at,
        "updated_at": entry.updated_at,
        "rental_data": rental_data,
    }))
}
