// SPDX-License-Identifier: AGPL-3.0-only

//! `GET /api/v1/events`, ported from
//! `ferrofolio/infrastructure/controller/routes/get_money_events.py`.
//!
//! The money events between two days, both included: the dates of periodic
//! contributions and flows, the active pending flows and the maturities of real
//! estate crowdfunding, factoring and deposits. Both days are required and read
//! with `date.fromisoformat`; a missing, invalid or reversed range is answered
//! with `400` and Python's message. Everything else follows the routes of the
//! contributions, the flows and the positions, which read the same data: a stored
//! value Python reads differently or fails on is passed on.

use axum::extract::{Request, State};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use core_app::ports::ReadError;
use core_app::use_cases::get_money_events::GetMoneyEvents;
use core_domain::money_event::{MoneyEvent, MoneyEventQuery};
use infra_db::Database;
use infra_db::auto_contributions::AutoContributionsRepository;
use infra_db::entity::EntityRepository;
use infra_db::pending_flows::PendingFlowRepository;
use infra_db::periodic_flows::PeriodicFlowRepository;
use infra_db::position::PositionRepository;
use serde_json::{Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::pycompat;
use crate::routes::database::{self, Reply};
use crate::routes::pyjson::{amount, respond};

pub const PATH: &str = "/api/v1/events";

/// `GET /api/v1/events`: the money events of a range of days.
pub async fn get_money_events(State(state): State<AppState>, request: Request) -> Response {
    database::serve(&state, request, prepare).await
}

fn prepare(
    state: &AppState,
    parts: &Parts,
) -> Result<impl FnOnce(&Database) -> Reply + Send + use<>, ApiError> {
    let query = parse_query(parts.uri.query().unwrap_or_default())?;
    let clock = state.clock.clone();
    Ok(move |database: &Database| {
        let today = clock.today();
        let contributions = AutoContributionsRepository::new(database);
        let periodic_flows = PeriodicFlowRepository::new(database);
        let pending_flows = PendingFlowRepository::new(database);
        let entities = EntityRepository::new(database);
        let positions = PositionRepository::new(database, today);
        let use_case = GetMoneyEvents::new(
            &contributions,
            &periodic_flows,
            &pending_flows,
            &entities,
            &positions,
            clock.as_ref(),
        );
        match use_case.execute(&query) {
            Ok(events) => match events_json(&events) {
                Some(body) => Reply::Answer(respond(&body)),
                None => Reply::PassOn("an amount a float cannot hold".to_owned()),
            },
            Err(ReadError::Unreadable(reason)) => Reply::PassOn(reason),
            Err(ReadError::Failed(error)) => {
                tracing::error!(%error, "reading the money events failed");
                Reply::Answer(ApiError::Unexpected(error.0).into_response())
            }
        }
    })
}

fn bad_request(message: &str) -> ApiError {
    ApiError::BadRequestError(message.to_owned())
}

/// The route's reading of `request.args`: both days present and not empty, each
/// a date `date.fromisoformat` reads, the first not after the second.
pub fn parse_query(query: &str) -> Result<MoneyEventQuery, ApiError> {
    let first = |name: &str| {
        pycompat::query_values(query, name)
            .into_iter()
            .next()
            .filter(|value| !value.is_empty())
    };
    let (Some(from_date), Some(to_date)) = (first("from_date"), first("to_date")) else {
        return Err(bad_request("from_date and to_date are required"));
    };
    let invalid = |_| bad_request("Invalid date format. Use YYYY-MM-DD.");
    let from_date = pycompat::iso_date(&from_date).map_err(invalid)?;
    let to_date = pycompat::iso_date(&to_date).map_err(invalid)?;
    if from_date > to_date {
        return Err(bad_request("from_date must be before or equal to to_date"));
    }
    Ok(MoneyEventQuery { from_date, to_date })
}

/// An event as the route writes it.
fn event_json(event: &MoneyEvent) -> Option<Value> {
    let details = event.details.as_ref().map_or(Value::Null, |details| {
        json!({
            "target_type": details.target_type.as_str(),
            "target_subtype": details.target_subtype.map(|subtype| subtype.as_str()),
            "target": details.target,
            "target_name": details.target_name,
        })
    });
    Some(json!({
        "id": event.id,
        "name": event.name,
        "amount": amount(event.amount)?,
        "currency": event.currency,
        "date": event.date.to_string(),
        "type": event.r#type.as_str(),
        "frequency": event.frequency.map(|frequency| frequency.as_str()),
        "icon": event.icon,
        "details": details,
        "product_type": event.product_type.map(|product| product.as_str()),
    }))
}

/// `{"events": [...]}`; `None` where an amount is not finite as a float.
fn events_json(events: &[MoneyEvent]) -> Option<Value> {
    let events = events.iter().map(event_json).collect::<Option<Vec<_>>>()?;
    Some(json!({ "events": events }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(text: &str) -> String {
        match parse_query(text) {
            Err(ApiError::BadRequestError(message)) => message,
            other => panic!("{text}: {other:?}"),
        }
    }

    #[test]
    fn reads_the_range_like_the_python_route() {
        let range = parse_query("from_date=2026-01-01&to_date=20260131").unwrap();
        assert_eq!(range.from_date.to_string(), "2026-01-01");
        assert_eq!(range.to_date.to_string(), "2026-01-31");
        assert_eq!(
            error("from_date=2026-01-01"),
            "from_date and to_date are required"
        );
        assert_eq!(
            error("from_date=&to_date=2026-01-01"),
            "from_date and to_date are required"
        );
        assert_eq!(
            error("from_date=2026-02-30&to_date=2026-03-01"),
            "Invalid date format. Use YYYY-MM-DD."
        );
        assert_eq!(
            error("from_date=2026-03-02&to_date=2026-03-01"),
            "from_date must be before or equal to to_date"
        );
    }
}
