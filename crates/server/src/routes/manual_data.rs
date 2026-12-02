// SPDX-License-Identifier: AGPL-3.0-only

//! The writes of manual transactions and of the manual history:
//! `DELETE /api/v1/data/manual/transactions/<tx_id>` and
//! `DELETE /api/v1/historic/<entry_id>`, ported from
//! `ferrofolio/infrastructure/controller/routes/delete_manual_transaction.py` and
//! `delete_manual_historic_entry.py`.
//!
//! Both record the entity's manual transactions in the manual import of the day
//! (`core_app::services::manual_imports`), as Python does.

use axum::extract::{Request, State};
use axum::response::Response;
use core_app::use_cases::write_manual_data::{
    DeleteManualHistoricEntry, DeleteManualTransaction, ManualTransactionPorts,
};
use core_domain::historic::HistoricTxDeletion;
use infra_db::Database;
use infra_db::historic::HistoricRepository;
use infra_db::transactions::TransactionRepository;
use infra_db::virtual_imports::VirtualImportRepository;
use serde_json::Value;

use crate::app::AppState;
use crate::gateway::forward;
use crate::pycompat;
use crate::routes::database::{self, Access, Prepared, WriteReply};
use crate::routes::flow_writes::now_of;
use crate::routes::writes::{
    RandomIds, invalid_request, no_content, path_param, python_uuid, refused,
};

pub const TRANSACTION_PATH: &str = "/api/v1/data/manual/transactions/<tx_id>";
pub const HISTORIC_ENTRY_PATH: &str = "/api/v1/historic/<entry_id>";

type Work = Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>;

/// Runs a use case of manual transactions with its ports at `now`.
fn with_ports(
    database: &Database,
    now: &str,
    run: impl FnOnce(
        ManualTransactionPorts<'_>,
        &core_domain::datetime::DateTime,
    ) -> Result<(), core_app::use_cases::Refusal>,
) -> WriteReply {
    let now = match now_of(now) {
        Ok(now) => now,
        Err(reason) => return WriteReply::PassOn(reason),
    };
    let transactions = TransactionRepository::new(database);
    let imports = VirtualImportRepository::new(database);
    let ports = ManualTransactionPorts {
        transactions: &transactions,
        imports: &imports,
        ids: &RandomIds,
    };
    match run(ports, &now) {
        Ok(()) => WriteReply::Commit(no_content()),
        Err(refusal) => refused(refusal),
    }
}

/// `DELETE /api/v1/data/manual/transactions/<tx_id>`.
pub async fn delete_manual_transaction(
    State(state): State<AppState>,
    request: Request,
) -> Response {
    let Some(raw_id) = path_param(&request, 0) else {
        return forward(State(state), request).await;
    };
    database::serve_body(&state, request, Access::Write, move |_, _, _| {
        let Ok(id) = python_uuid(&raw_id) else {
            return Prepared::answer(invalid_request("Invalid transaction ID"));
        };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            with_ports(database, now, |ports, now| {
                DeleteManualTransaction::new(ports).execute(id, now)
            })
        }) as Work)
    })
    .await
}

/// `DELETE /api/v1/historic/<entry_id>`.
pub async fn delete_manual_historic_entry(
    State(state): State<AppState>,
    request: Request,
) -> Response {
    let Some(raw_id) = path_param(&request, 0) else {
        return forward(State(state), request).await;
    };
    database::serve_body(&state, request, Access::Write, move |_, parts, _| {
        let query = parts.uri.query().unwrap_or_default();
        let raw_mode = pycompat::query_values(query, "tx_deletion")
            .into_iter()
            .next()
            .unwrap_or_else(|| "NONE".to_owned());
        let id = match python_uuid(&raw_id) {
            Ok(id) => id,
            Err(message) => return Prepared::answer(invalid_request(&message)),
        };
        let Some(mode) = HistoricTxDeletion::from_value(&raw_mode) else {
            return Prepared::answer(invalid_request(&pycompat::invalid_enum(
                &Value::String(raw_mode),
                "HistoricTxDeletion",
            )));
        };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let historic = HistoricRepository::new(database);
            with_ports(database, now, |ports, now| {
                DeleteManualHistoricEntry::new(&historic, ports).execute(id, mode, now)
            })
        }) as Work)
    })
    .await
}
