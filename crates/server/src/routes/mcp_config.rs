// SPDX-License-Identifier: AGPL-3.0-only

//! `GET /api/v1/mcp/config`, `PUT /api/v1/mcp/config` and
//! `POST /api/v1/mcp/config/token`, ported from
//! `ferrofolio/infrastructure/controller/routes/get_mcp_config.py`,
//! `update_mcp_config.py` and `regenerate_mcp_token.py`.
//!
//! The writes store the row Python's MCP server reads on every request, so the
//! endpoint, which stays in Python, sees a change once it has committed. Python
//! writes the row without recording a change of the data (`skip_last_update`),
//! and so does Rust. A new token comes from the operating system's CSPRNG.
//!
//! The stored configuration of the MCP server, joined with the catalog of its
//! tools. Python returns the token, which the user copies into an MCP client, so
//! Rust returns it too; it never logs it. The catalog is what the Python MCP
//! server registers when it starts (`McpToolCatalog.metadata()`): each tool with
//! its category, or none for an essential tool, and whether it only reads. The
//! parity fixtures record it, so a tool added in Python makes them differ until
//! [`TOOLS`] has it as well.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use core_app::ports::ReadError;
use core_app::use_cases::Refusal;
use core_app::use_cases::get_mcp_config::GetMcpConfig;
use core_app::use_cases::write_mcp_config::{
    RegenerateMcpToken, UpdateMcpConfig, UpdateMcpConfigRequest,
};
use core_domain::mcp::{McpCategoryAccess, McpConfig, McpToolCategory};
use indexmap::IndexMap;
use infra_db::Database;
use infra_db::mcp_config::McpConfigRepository;
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::routes::database::{self, Access, Prepared, Reply, WriteReply, json_value};
use crate::routes::pyjson::respond;
use crate::routes::writes::{RandomTokens, invalid_request, json_answer, refused};

pub const PATH: &str = "/api/v1/mcp/config";
pub const TOKEN_PATH: &str = "/api/v1/mcp/config/token";

use McpToolCategory::{
    ActivityLabels, Budget, Calculators, Connections, Crypto, MarketData, Positions, RealEstate,
    Transactions,
};

/// The MCP tools: name, category (`None` for an essential tool) and whether the
/// tool only reads.
const TOOLS: &[(&str, Option<McpToolCategory>, bool)] = &[
    ("get_context", None, true),
    ("list_entities", None, true),
    ("get_gains_timeline", Some(Positions), true),
    ("get_historic_positions", Some(Positions), true),
    ("get_net_worth", Some(Positions), true),
    ("get_net_worth_timeline", Some(Positions), true),
    ("get_positions", Some(Positions), true),
    ("list_pending_flows", Some(Positions), true),
    ("amortize_manual_investment", Some(Positions), false),
    ("delete_manual_historic_entry", Some(Positions), false),
    ("delete_manual_position", Some(Positions), false),
    ("delete_pending_flow", Some(Positions), false),
    ("save_commodities", Some(Positions), false),
    ("save_manual_position", Some(Positions), false),
    ("save_pending_flow", Some(Positions), false),
    ("settle_manual_investment", Some(Positions), false),
    ("settle_pending_flow", Some(Positions), false),
    ("unsettle_manual_investment", Some(Positions), false),
    ("search_transactions", Some(Transactions), true),
    ("add_transactions", Some(Transactions), false),
    ("delete_manual_transaction", Some(Transactions), false),
    ("update_manual_transaction", Some(Transactions), false),
    ("get_cashflow", Some(ActivityLabels), true),
    ("get_recurring_movements", Some(ActivityLabels), true),
    ("list_labeling_rules", Some(ActivityLabels), true),
    ("list_labels", Some(ActivityLabels), true),
    ("preview_labeling_rule", Some(ActivityLabels), true),
    ("delete_label", Some(ActivityLabels), false),
    ("delete_labeling_rule", Some(ActivityLabels), false),
    ("ignore_recurring_movement", Some(ActivityLabels), false),
    ("relabel_transactions", Some(ActivityLabels), false),
    ("restore_recurring_movement", Some(ActivityLabels), false),
    ("save_label", Some(ActivityLabels), false),
    ("save_labeling_rule", Some(ActivityLabels), false),
    ("set_transaction_labels", Some(ActivityLabels), false),
    ("get_contributions", Some(Budget), true),
    ("get_money_events", Some(Budget), true),
    ("list_periodic_flows", Some(Budget), true),
    ("delete_contribution", Some(Budget), false),
    ("delete_periodic_flow", Some(Budget), false),
    ("save_contribution", Some(Budget), false),
    ("save_periodic_flow", Some(Budget), false),
    ("derive_crypto_addresses", Some(Crypto), true),
    ("get_crypto_asset_details", Some(Crypto), true),
    ("get_crypto_wallet_addresses", Some(Crypto), true),
    ("search_crypto_assets", Some(Crypto), true),
    ("add_crypto_wallet", Some(Crypto), false),
    ("delete_crypto_wallet", Some(Crypto), false),
    ("refresh_crypto_data", Some(Crypto), false),
    ("rename_crypto_wallet", Some(Crypto), false),
    ("list_real_estate", Some(RealEstate), true),
    ("delete_real_estate", Some(RealEstate), false),
    ("save_real_estate", Some(RealEstate), false),
    ("get_euribor_rates", Some(MarketData), true),
    ("get_exchange_rates", Some(MarketData), true),
    ("get_instrument_details", Some(MarketData), true),
    ("search_instruments", Some(MarketData), true),
    ("calculate_loan", Some(Calculators), true),
    ("calculate_savings", Some(Calculators), true),
    ("forecast_net_worth", Some(Calculators), true),
    ("list_integrations", Some(Connections), true),
    ("connect_integration", Some(Connections), false),
    ("disconnect_integration", Some(Connections), false),
    ("fetch_entity_data", Some(Connections), false),
];

/// `GET /api/v1/mcp/config`: the configuration and the catalog of tools.
pub async fn get_mcp_config(State(state): State<AppState>, request: Request) -> Response {
    database::serve(&state, request, prepare).await
}

fn prepare(
    _state: &AppState,
    _parts: &Parts,
) -> Result<impl FnOnce(&Database) -> Reply + Send + use<>, ApiError> {
    Ok(move |database: &Database| {
        let repository = McpConfigRepository::new(database);
        match GetMcpConfig::new(&repository).execute() {
            Ok(config) => Reply::Answer(respond(&config_json(&config))),
            Err(ReadError::Unreadable(reason)) => Reply::PassOn(reason),
            Err(ReadError::Failed(error)) => {
                tracing::error!(%error, "reading the MCP configuration failed");
                Reply::Answer(ApiError::Unexpected(error.0).into_response())
            }
        }
    })
}

/// The sorted names of the tools that match.
fn tool_names(keep: impl Fn(Option<McpToolCategory>, bool) -> bool) -> Vec<&'static str> {
    let mut names: Vec<&'static str> = TOOLS
        .iter()
        .filter(|(_, category, read_only)| keep(*category, *read_only))
        .map(|(name, _, _)| *name)
        .collect();
    names.sort_unstable();
    names
}

/// `McpToolCatalog.metadata()`.
fn catalog_json() -> Map<String, Value> {
    let categories: Vec<Value> = McpToolCategory::ALL
        .iter()
        .map(|category| {
            let read = tool_names(|tool, read_only| tool == Some(*category) && read_only);
            let write = tool_names(|tool, read_only| tool == Some(*category) && !read_only);
            json!({
                "id": category.as_str(),
                "read_count": read.len(),
                "write_count": write.len(),
                "read_tools": read,
                "write_tools": write,
            })
        })
        .collect();
    let essential = tool_names(|tool, _| tool.is_none());
    let mut metadata = Map::new();
    metadata.insert("tool_categories".to_owned(), Value::Array(categories));
    metadata.insert("essential_count".to_owned(), json!(essential.len()));
    metadata.insert("essential_tools".to_owned(), json!(essential));
    metadata
}

/// `asdict(config)`.
fn stored_json(config: &McpConfig) -> Map<String, Value> {
    let access: Map<String, Value> = config
        .category_access
        .iter()
        .map(|(category, access)| {
            (
                category.as_str().to_owned(),
                json!({
                    "read_enabled": access.read_enabled,
                    "write_enabled": access.write_enabled,
                }),
            )
        })
        .collect();
    let mut body = Map::new();
    body.insert("enabled".to_owned(), json!(config.enabled));
    body.insert("read_only".to_owned(), json!(config.read_only));
    body.insert("token".to_owned(), json!(config.token));
    body.insert("category_access".to_owned(), Value::Object(access));
    body
}

/// `{**asdict(config), **catalog.metadata()}`.
fn config_json(config: &McpConfig) -> Value {
    let mut body = stored_json(config);
    body.extend(catalog_json());
    Value::Object(body)
}

/// The keys of the body's `category_access` in the order of the text, as
/// Python's `json` module keeps them; serde_json's map sorts them.
fn category_order(body: &[u8]) -> Option<Vec<String>> {
    core_domain::json_order::object_keys(body, &["category_access"])
}

/// Why the body of an update is refused.
enum Rejected {
    /// `400 INVALID_REQUEST` with the route's message.
    Invalid(&'static str),
    /// A body Python reads in a way Rust leaves to it.
    PassOn(&'static str),
}

/// `UpdateMcpConfigRequest(category_access=...)` as pydantic validates it: a
/// dict of category values, each a dict whose `read_enabled` and `write_enabled`
/// are strictly booleans (missing ones `True`, other keys ignored), where writing
/// needs reading; anything else is a `ValidationError`.
fn category_access(
    value: Option<&Value>,
    order: Option<Vec<String>>,
) -> Result<Option<IndexMap<McpToolCategory, McpCategoryAccess>>, Rejected> {
    const INVALID: Rejected = Rejected::Invalid("Invalid tool category preferences.");
    let entries = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Object(entries)) => entries,
        Some(_) => return Err(INVALID),
    };
    let order = order.ok_or(Rejected::PassOn("the keys of the categories"))?;
    if order.len() != entries.len() {
        return Err(Rejected::PassOn("the keys of the categories"));
    }
    let mut access = IndexMap::new();
    for key in order {
        let entry = entries
            .get(&key)
            .ok_or(Rejected::PassOn("the keys of the categories"))?;
        let category = McpToolCategory::from_value(&key).ok_or(INVALID)?;
        let Value::Object(fields) = entry else {
            return Err(INVALID);
        };
        let flag = |name: &str| match fields.get(name) {
            None => Ok(true),
            Some(Value::Bool(flag)) => Ok(*flag),
            Some(_) => Err(INVALID),
        };
        let entry = McpCategoryAccess {
            read_enabled: flag("read_enabled")?,
            write_enabled: flag("write_enabled")?,
        };
        if entry.write_enabled && !entry.read_enabled {
            return Err(INVALID);
        }
        access.insert(category, entry);
    }
    Ok(Some(access))
}

/// The body of `PUT /api/v1/mcp/config` as the route reads it.
fn update_request(parts: &Parts, body: &[u8]) -> Result<UpdateMcpConfigRequest, Rejected> {
    // `get_json(silent=True)`: no JSON content type gives `None`; text serde_json
    // does not read may still be JSON to Python (`NaN`).
    let value = json_value(&parts.headers, body)
        .map_err(|_| Rejected::PassOn("a body serde_json does not read"))?;
    let Some(Value::Object(fields)) = value else {
        return Err(Rejected::Invalid("Invalid request body."));
    };
    let (Some(Value::Bool(enabled)), Some(Value::Bool(read_only))) =
        (fields.get("enabled"), fields.get("read_only"))
    else {
        return Err(Rejected::Invalid("enabled and read_only must be booleans."));
    };
    Ok(UpdateMcpConfigRequest {
        enabled: *enabled,
        read_only: *read_only,
        category_access: category_access(fields.get("category_access"), category_order(body))?,
    })
}

/// `jsonify(asdict(config)), 200` after the write.
fn written(result: Result<McpConfig, Refusal>) -> WriteReply {
    match result {
        Ok(config) => WriteReply::CommitUnversioned(json_answer(
            StatusCode::OK,
            &Value::Object(stored_json(&config)),
        )),
        Err(refusal) => refused(refusal),
    }
}

type Work = Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>;

/// `PUT /api/v1/mcp/config`: switches the server on or off, sets whether it may
/// write and the access of each category, and creates a token when it is enabled
/// without one.
pub async fn update_mcp_config(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Write, |_, parts, body| {
        let request = match update_request(parts, body) {
            Ok(request) => request,
            Err(Rejected::Invalid(message)) => return Prepared::answer(invalid_request(message)),
            Err(Rejected::PassOn(reason)) => return Prepared::PassOn(reason.to_owned()),
        };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let configs = McpConfigRepository::at(database, now);
            written(
                UpdateMcpConfig {
                    configs: &configs,
                    tokens: &RandomTokens,
                }
                .execute(request),
            )
        }) as Work)
    })
    .await
}

/// `POST /api/v1/mcp/config/token`: a new token for the stored configuration.
pub async fn regenerate_mcp_token(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Write, |_, _, _| {
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let configs = McpConfigRepository::at(database, now);
            written(
                RegenerateMcpToken {
                    configs: &configs,
                    tokens: &RandomTokens,
                }
                .execute(),
            )
        }) as Work)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_category_order_of_the_text() {
        let body =
            br#"{"category_access": {"crypto": {}, "budget": {"x": [1]}, "crypto": {}}, "enabled": true}"#;
        assert_eq!(
            category_order(body),
            Some(vec!["crypto".to_owned(), "budget".to_owned()])
        );
        assert_eq!(
            category_order(br#"{"category_access": {"a": 1}, "category_access": 5}"#),
            None
        );
        assert_eq!(category_order(b"[1]"), None);
    }

    #[test]
    fn validates_the_categories_like_pydantic() {
        let read = |text: &str| {
            let value: Value = serde_json::from_str(text).unwrap();
            let order = category_order(format!(r#"{{"category_access": {text}}}"#).as_bytes());
            category_access(Some(&value), order)
        };
        let access = read(r#"{"crypto": {"write_enabled": false, "x": 1}, "budget": {}}"#)
            .ok()
            .flatten()
            .unwrap();
        assert_eq!(
            access.keys().copied().collect::<Vec<_>>(),
            [McpToolCategory::Crypto, McpToolCategory::Budget]
        );
        assert!(!access[&McpToolCategory::Crypto].write_enabled);
        for invalid in [
            "[]",
            r#"{"POSITIONS": {}}"#,
            r#"{"positions": []}"#,
            r#"{"positions": null}"#,
            r#"{"positions": {"read_enabled": 1}}"#,
            r#"{"positions": {"read_enabled": false}}"#,
        ] {
            assert!(
                matches!(read(invalid), Err(Rejected::Invalid(_))),
                "{invalid}"
            );
        }
    }
}
