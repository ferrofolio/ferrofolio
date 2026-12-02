// SPDX-License-Identifier: AGPL-3.0-only

//! `DELETE /api/v1/real-estate/<real_estate_id>`, ported from
//! `ferrofolio/infrastructure/controller/routes/delete_real_estate.py`: deletes a
//! property, on request its periodic flows, and its photo from the uploaded files.
//!
//! Creating and changing a property take a multipart form with an optional photo,
//! which Python compresses with Pillow; those stay with Python.

use axum::extract::{Request, State};
use axum::response::Response;
use core_app::use_cases::write_real_estate::DeleteRealEstate;
use infra_db::Database;
use infra_db::periodic_flows::PeriodicFlowRepository;
use infra_db::real_estate::RealEstateRepository;
use serde_json::Value;

use crate::app::AppState;
use crate::file_storage::LocalFileStorage;
use crate::gateway::forward;
use crate::pycompat;
use crate::routes::database::{self, Access, Prepared, WriteReply, json_value};
use crate::routes::writes::{invalid_request, no_content, path_param, python_uuid, refused};

pub const REAL_ESTATE_PATH: &str = "/api/v1/real-estate/<real_estate_id>";

type Work = Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>;

/// `DELETE /api/v1/real-estate/<real_estate_id>`.
pub async fn delete_real_estate(State(state): State<AppState>, request: Request) -> Response {
    let Some(raw_id) = path_param(&request, 0) else {
        return forward(State(state), request).await;
    };
    let Some(data_dir) = state.data_dir.as_ref().map(|dir| dir.path().to_owned()) else {
        return forward(State(state), request).await;
    };
    database::serve_body(&state, request, Access::Write, move |_, parts, body| {
        let Ok(id) = python_uuid(&raw_id) else {
            return Prepared::answer(invalid_request("Invalid real estate ID"));
        };
        // `await request.get_json() or {}`, and pydantic's `bool` of the flag.
        let remove_related_flows = match json_value(&parts.headers, body) {
            Ok(None) => false,
            Ok(Some(value)) if !pycompat::truthy(&value) => false,
            Ok(Some(Value::Object(body))) => match body.get("remove_related_flows") {
                None => false,
                Some(Value::Bool(flag)) => *flag,
                Some(_) => {
                    return Prepared::PassOn("a flag pydantic validates".to_owned());
                }
            },
            Ok(Some(_)) => return Prepared::PassOn("a body that is not an object".to_owned()),
            Err(reason) => return Prepared::PassOn(reason),
        };
        Prepared::Work(Box::new(move |database: &Database, _now: &str| {
            let real_estate = RealEstateRepository::new(database);
            let flows = PeriodicFlowRepository::new(database);
            let files = LocalFileStorage::new(&data_dir);
            let use_case = DeleteRealEstate {
                real_estate: &real_estate,
                flows: &flows,
                files: &files,
            };
            match use_case.execute(id, remove_related_flows) {
                Ok(()) => WriteReply::Commit(no_content()),
                Err(refusal) => refused(refusal),
            }
        }) as Work)
    })
    .await
}
