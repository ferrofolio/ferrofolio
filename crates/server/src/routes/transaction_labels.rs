// SPDX-License-Identifier: AGPL-3.0-only

//! `PUT /api/v1/transactions/<tx_id>/labels`, ported from
//! `ferrofolio/infrastructure/controller/routes/update_transaction_labels.py`:
//! sets the manual labels of an account transaction and labels it, and the other
//! side of a transfer it leaves, again by the rules (`TransactionLabeler`).

use axum::extract::{Request, State};
use axum::response::Response;
use core_app::services::transaction_labeler::TransactionLabeler;
use core_app::use_cases::update_transaction_labels::{
    UpdateTransactionLabels, UpdateTransactionLabelsRequest,
};
use core_domain::Uuid;
use infra_db::Database;
use infra_db::labeling::LabelRepository;
use infra_db::labeling_rules::LabelingRuleRepository;
use infra_db::transaction_labels::TransactionLabelRepository;
use infra_db::transactions::TransactionRepository;
use serde_json::Value;

use crate::app::AppState;
use crate::gateway::forward;
use crate::pycompat;
use crate::routes::database::{self, Access, Prepared, WriteReply, json_value};
use crate::routes::writes::{
    Unsupported, invalid_request, no_content, path_param, python_uuid, refused,
};

pub const PATH: &str = "/api/v1/transactions/<tx_id>/labels";

/// The request of the body, or Python's message.
fn map_request(
    raw_id: &str,
    body: Option<&Value>,
) -> Result<Result<UpdateTransactionLabelsRequest, String>, Unsupported> {
    let Some(Value::Object(body)) = body else {
        let name = body.map_or("NoneType", pycompat::type_name);
        return Ok(Err(format!("'{name}' object has no attribute 'get'")));
    };
    let labels = match body.get("labels") {
        Some(labels) if pycompat::truthy(labels) => match labels {
            Value::Array(labels) => labels.as_slice(),
            _ => return Ok(Err("labels must be a list of label IDs".to_owned())),
        },
        _ => &[],
    };
    let tx_id = match python_uuid(raw_id) {
        Ok(id) => id,
        Err(message) => return Ok(Err(message)),
    };
    let mut label_ids: Vec<Uuid> = Vec::new();
    for label in labels {
        let Value::String(text) = label else {
            return Err(Unsupported::new("str() of an id that is not a string"));
        };
        match python_uuid(text) {
            Ok(id) => label_ids.push(id),
            Err(message) => return Ok(Err(message)),
        }
    }
    let flag = |name: &str, default: bool| body.get(name).map_or(default, pycompat::truthy);
    Ok(Ok(UpdateTransactionLabelsRequest {
        tx_id,
        label_ids,
        locked: flag("locked", true),
        unlink: flag("unlink", false),
        unpair: flag("unpair", false),
    }))
}

type Work = Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>;

/// `PUT /api/v1/transactions/<tx_id>/labels`.
pub async fn update_transaction_labels(
    State(state): State<AppState>,
    request: Request,
) -> Response {
    let Some(raw_id) = path_param(&request, 0) else {
        return forward(State(state), request).await;
    };
    database::serve_body(&state, request, Access::Write, move |state, parts, body| {
        let body = match json_value(&parts.headers, body) {
            Ok(body) => body,
            Err(reason) => return Prepared::PassOn(reason),
        };
        let update = match map_request(&raw_id, body.as_ref()) {
            Ok(Ok(update)) => update,
            Ok(Err(message)) => return Prepared::answer(invalid_request(&message)),
            Err(Unsupported(reason)) => return Prepared::PassOn(reason),
        };
        let time_zone = state.time_zone.clone();
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let rules = LabelingRuleRepository::at(database, now);
            let labels = LabelRepository::at(database, now);
            let tx_labels = TransactionLabelRepository::at(database, now);
            let transactions = TransactionRepository::new(database);
            let labeler = TransactionLabeler::new(&transactions, &tx_labels, &rules, &time_zone);
            match UpdateTransactionLabels::new(&transactions, &tx_labels, &labels, labeler)
                .execute(&update)
            {
                Ok(()) => WriteReply::Commit(no_content()),
                Err(refusal) => refused(refusal),
            }
        }) as Work)
    })
    .await
}
