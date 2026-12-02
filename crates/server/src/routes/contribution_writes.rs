// SPDX-License-Identifier: AGPL-3.0-only

//! `POST /api/v1/data/manual/contributions`, ported from
//! `ferrofolio/infrastructure/controller/routes/update_contributions.py`: replaces
//! every manual contribution and records them in the manual import of the day.

use axum::extract::{Request, State};
use axum::response::Response;
use core_app::use_cases::write_contributions::UpdateContributions;
use core_domain::Uuid;
use core_domain::auto_contributions::{
    ContributionFrequency, ContributionTargetSubtype, ContributionTargetType,
    ManualPeriodicContribution,
};
use core_domain::dates::Date;
use infra_db::Database;
use infra_db::auto_contributions::AutoContributionsRepository;
use infra_db::entity::EntityRepository;
use infra_db::virtual_imports::VirtualImportRepository;
use serde_json::{Map, Value};

use crate::app::AppState;
use crate::pycompat;
use crate::routes::database::{self, Access, Prepared, WriteReply};
use crate::routes::flow_writes::{
    Stop, Validation, amount, member, now_of, object_body, required, uuid_of,
};
use crate::routes::writes::{RandomIds, no_content, refused};

pub const PATH: &str = "/api/v1/data/manual/contributions";

type Work = Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>;

/// `since`/`until`: `date.fromisoformat` of a string, or `ValueError(message)`.
fn day(value: &Value, message: &str) -> Result<Date, Stop> {
    match value {
        Value::String(text) => pycompat::iso_date(text).map_err(Stop::Invalid),
        _ => Err(Stop::Invalid(message.to_owned())),
    }
}

/// One entry of the body, read in the route's order.
fn contribution(item: &Value) -> Result<ManualPeriodicContribution, Stop> {
    let Value::Object(item) = item else {
        return Err(Stop::PassOn("an entry that is not an object".to_owned()));
    };
    let entity_id = Uuid::parse_str(&uuid_of(required(item, "entity_id")?)?)
        .map_err(|_| Stop::PassOn("an entity id".to_owned()))?;
    let name = required(item, "name")?;
    let target = required(item, "target")?;
    let target_type = member(
        required(item, "target_type")?,
        "ContributionTargetType",
        ContributionTargetType::from_value,
    )?;
    let amount = amount(required(item, "amount")?)?;
    let currency = required(item, "currency")?;
    let frequency = member(
        required(item, "frequency")?,
        "ContributionFrequency",
        ContributionFrequency::from_value,
    )?;
    let since = day(required(item, "since")?, "Invalid 'since' value")?;
    let until = match item.get("until") {
        None | Some(Value::Null) => None,
        Some(value) => Some(day(value, "Invalid 'until' value")?),
    };
    let target_name = item.get("target_name");
    let target_subtype = match item.get("target_subtype") {
        Some(value) if pycompat::truthy(value) => Some(member(
            value,
            "ContributionTargetSubtype",
            ContributionTargetSubtype::from_value,
        )?),
        _ => None,
    };
    let mut validation = Validation::default();
    let contribution = ManualPeriodicContribution {
        entity_id,
        name: validation.text(name, "name"),
        target: validation.text(target, "target"),
        target_name: validation.optional_text(target_name, "target name"),
        target_type,
        target_subtype,
        amount,
        currency: validation.text(currency, "currency"),
        since,
        until,
        frequency,
    };
    validation.finish()?;
    Ok(contribution)
}

/// `body.get("entries")`, each entry read as the route reads it.
fn contributions(body: &Map<String, Value>) -> Result<Vec<ManualPeriodicContribution>, Stop> {
    match body.get("entries") {
        None | Some(Value::Null) => Err(Stop::Invalid(
            "'NoneType' object is not iterable".to_owned(),
        )),
        Some(Value::Array(items)) => items.iter().map(contribution).collect(),
        Some(_) => Err(Stop::PassOn("entries that are not a list".to_owned())),
    }
}

/// `POST /api/v1/data/manual/contributions`.
pub async fn update_contributions(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Write, |_, parts, body| {
        let entries = match object_body(parts, body).and_then(|body| contributions(&body)) {
            Ok(entries) => entries,
            Err(stop) => return stop.prepared(),
        };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let stamp = now;
            let now = match now_of(now) {
                Ok(now) => now,
                Err(reason) => return WriteReply::PassOn(reason),
            };
            let entities = EntityRepository::new(database);
            let contributions = AutoContributionsRepository::at(database, stamp);
            let imports = VirtualImportRepository::new(database);
            let use_case = UpdateContributions {
                entities: &entities,
                contributions: &contributions,
                imports: &imports,
                ids: &RandomIds,
            };
            match use_case.execute(entries, &now) {
                Ok(()) => WriteReply::Commit(no_content()),
                Err(refusal) => refused(refusal),
            }
        }) as Work)
    })
    .await
}
