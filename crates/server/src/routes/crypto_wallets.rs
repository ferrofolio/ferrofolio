// SPDX-License-Identifier: AGPL-3.0-only

//! `PUT /api/v1/crypto-wallet` and `DELETE /api/v1/crypto-wallet/<wallet_connection_id>`,
//! ported from `ferrofolio/infrastructure/controller/routes/update_crypto_wallet.py`
//! and `delete_crypto_wallet.py`.
//!
//! Connecting a wallet fetches its balances from the network and stays with
//! Python, and so does deleting a wallet that a stored position names, after which
//! Python saves the entity's positions again without it.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use core_app::use_cases::write_crypto_wallets::{DeleteCryptoWallet, RenameCryptoWallet};
use infra_db::Database;
use infra_db::crypto_wallets::CryptoWalletRepository;
use serde_json::{Value, json};

use crate::app::AppState;
use crate::gateway::forward;
use crate::pycompat;
use crate::routes::database::{self, Access, Prepared, WriteReply, json_value};
use crate::routes::writes::{json_answer, no_content, path_param, python_uuid, refused};

pub const PATH: &str = "/api/v1/crypto-wallet";
pub const WALLET_PATH: &str = "/api/v1/crypto-wallet/<wallet_connection_id>";

type Work = Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>;

/// `{"message": message}, 400`.
fn bad_request(message: &str) -> Response {
    json_answer(StatusCode::BAD_REQUEST, &json!({ "message": message }))
}

/// `PUT /api/v1/crypto-wallet`: renames a wallet.
pub async fn update_crypto_wallet(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Write, |_, parts, body| {
        // `body.get(...)` of anything but an object fails with Python's message.
        let body = match json_value(&parts.headers, body) {
            Ok(Some(Value::Object(body))) => body,
            Ok(_) => return Prepared::PassOn("a body that is not a JSON object".to_owned()),
            Err(reason) => return Prepared::PassOn(reason),
        };
        let id = body.get("id");
        let name = body.get("name");
        if body.is_empty()
            || !id.is_some_and(pycompat::truthy)
            || !name.is_some_and(pycompat::truthy)
        {
            return Prepared::answer(bad_request("id and name are required"));
        }
        let Some(Value::String(id)) = id else {
            return Prepared::PassOn("an id that is not a string".to_owned());
        };
        let Ok(id) = python_uuid(id) else {
            return Prepared::answer(bad_request("Invalid wallet/entity ids format"));
        };
        // Python binds the name as it is; only a string is stored as text.
        let Some(Value::String(name)) = name.cloned() else {
            return Prepared::PassOn("a name that is not a string".to_owned());
        };
        Prepared::Work(Box::new(move |database: &Database, _now: &str| {
            let wallets = CryptoWalletRepository::new(database);
            match RenameCryptoWallet::new(&wallets).execute(id, &name) {
                Ok(()) => WriteReply::Commit(no_content()),
                Err(refusal) => refused(refusal),
            }
        }) as Work)
    })
    .await
}

/// `DELETE /api/v1/crypto-wallet/<wallet_connection_id>`.
pub async fn delete_crypto_wallet(State(state): State<AppState>, request: Request) -> Response {
    let Some(raw_id) = path_param(&request, 0) else {
        return forward(State(state), request).await;
    };
    database::serve_body(&state, request, Access::Write, move |_, _, _| {
        let Ok(id) = python_uuid(&raw_id) else {
            return Prepared::answer(bad_request("Invalid wallet ID format"));
        };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            crate::routes::position_writes::at_now(now, |parsed, today| {
                let ids = crate::routes::writes::RandomIds;
                let wallets = CryptoWalletRepository::new(database);
                let positions =
                    infra_db::position::PositionRepository::writer(database, today, &ids);
                match DeleteCryptoWallet::with_positions(&wallets, &positions, &ids)
                    .execute(id, &parsed)
                {
                    Ok(()) => WriteReply::Commit(no_content()),
                    Err(refusal) => refused(refusal),
                }
            })
        }) as Work)
    })
    .await
}
