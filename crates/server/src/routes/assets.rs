// SPDX-License-Identifier: AGPL-3.0-only

//! The instrument and crypto asset searches, ported from
//! `ferrofolio/infrastructure/controller/routes/instruments.py`,
//! `instrument_details.py`, `search_crypto_assets.py` and
//! `get_crypto_asset_details.py`.
//!
//! They ask the market data providers (`infra_market::instrument`,
//! `infra_market::crypto`) as Python does, with its fallbacks and caches. Like the
//! other market routes they answer only where Python would answer from unlocked
//! data for the request; the details of a crypto asset also read the database
//! for the entities of its platforms, and pass the request on where Rust has no
//! database for it.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::HeaderMap;
use axum::http::header::ORIGIN;
use axum::response::{IntoResponse, Response};
use core_app::ports::market::AssetDetailsError;
use core_app::use_cases::get_instruments::GetInstruments;
use core_app::use_cases::search_crypto_assets::CryptoAssets;
use core_domain::crypto::{
    AvailableCryptoAsset, AvailableCryptoAssetsRequest, CryptoAssetDetails, CryptoAssetPlatform,
};
use core_domain::external_integration::ExternalIntegrationId;
use core_domain::instrument::{
    InstrumentDataRequest, InstrumentInfo, InstrumentOverview, InstrumentType,
};
use infra_db::entity::EntityRepository;
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::gateway::forward;
use crate::proxy::BackendError;
use crate::pycompat;
use crate::routes::apply_cors;
use crate::routes::database::python_authorizes;
use crate::routes::pyjson::{amount, optional_amount, respond, uuid};
use crate::routes::writes::path_param;

pub const INSTRUMENTS_PATH: &str = "/api/v1/assets/instruments";
pub const INSTRUMENT_DETAILS_PATH: &str = "/api/v1/assets/instruments/details";
pub const CRYPTO_PATH: &str = "/api/v1/assets/crypto";
pub const CRYPTO_DETAILS_PATH: &str = "/api/v1/assets/crypto/<asset_id>";

/// `request.args.get(name)`: the first value.
fn arg(query: &str, name: &str) -> Option<String> {
    pycompat::query_values(query, name).into_iter().next()
}

/// `request.args.get(name) or None`.
fn truthy_arg(query: &str, name: &str) -> Option<String> {
    arg(query, name).filter(|value| !value.is_empty())
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::BadRequestMessage(message.into())
}

/// The instrument routes' reading of `request.args`.
fn instrument_request(query: &str) -> Result<InstrumentDataRequest, ApiError> {
    let name = truthy_arg(query, "name");
    let isin = truthy_arg(query, "isin");
    let ticker = truthy_arg(query, "ticker");
    if name.is_none() && isin.is_none() && ticker.is_none() {
        return Err(bad(
            "At least one of name, isin, or ticker must be provided",
        ));
    }
    let Some(raw_type) = truthy_arg(query, "type") else {
        return Err(bad("Instrument type must be provided"));
    };
    let r#type = InstrumentType::from_value(&raw_type)
        .ok_or_else(|| bad(format!("Invalid instrument type: {raw_type}")))?;
    Ok(InstrumentDataRequest {
        r#type,
        isin,
        name,
        ticker,
        currency: None,
    })
}

fn optional_text(value: &Option<String>) -> Value {
    value.clone().map_or(Value::Null, Value::String)
}

/// `jsonify` of an `InstrumentOverview`.
fn overview_json(overview: &InstrumentOverview) -> Option<Value> {
    Some(json!({
        "currency": optional_text(&overview.currency),
        "isin": optional_text(&overview.isin),
        "market": optional_text(&overview.market),
        "name": optional_text(&overview.name),
        "price": optional_amount(overview.price)?,
        "symbol": optional_text(&overview.symbol),
        "type": overview.r#type.map_or(Value::Null, |r#type| json!(r#type.as_str())),
    }))
}

/// `jsonify` of an `InstrumentInfo`.
fn info_json(info: &InstrumentInfo) -> Option<Value> {
    Some(json!({
        "currency": info.currency,
        "issuer": optional_text(&info.issuer),
        "name": info.name,
        "price": amount(info.price)?,
        "symbol": optional_text(&info.symbol),
        "type": info.r#type.as_str(),
    }))
}

fn platform_json(platform: &CryptoAssetPlatform) -> Value {
    json!({
        "contract_address": optional_text(&platform.contract_address),
        "icon_url": optional_text(&platform.icon_url),
        "name": platform.name,
        "provider_id": platform.provider_id,
        "related_entity_id": uuid(platform.related_entity_id),
    })
}

fn asset_json(asset: &AvailableCryptoAsset) -> Value {
    json!({
        "name": asset.name,
        "platforms": asset.platforms.iter().map(platform_json).collect::<Vec<_>>(),
        "provider": asset.provider.as_str(),
        "provider_id": asset.provider_id,
        "symbol": asset.symbol,
    })
}

fn details_json(details: &CryptoAssetDetails) -> Option<Value> {
    let price = details
        .price
        .iter()
        .map(|(currency, price)| Some((currency.clone(), amount(*price)?)))
        .collect::<Option<Map<String, Value>>>()?;
    Some(json!({
        "icon_url": optional_text(&details.icon_url),
        "name": details.name,
        "platforms": details.platforms.iter().map(platform_json).collect::<Vec<_>>(),
        "price": price,
        "provider": details.provider.as_str(),
        "provider_id": details.provider_id,
        "symbol": details.symbol,
        "type": details.r#type.as_str(),
    }))
}

/// Answers with the CORS headers quart-cors adds.
fn with_cors(has_origin: bool) -> impl Fn(Response) -> Response {
    move |mut response: Response| {
        apply_cors(response.headers_mut(), has_origin);
        response
    }
}

/// Whether Python would let the request reach its route on unlocked data: else
/// the request goes to Python (`Err(None)`), or the check failed.
async fn authorized(state: &AppState, headers: &HeaderMap) -> Result<(), Option<BackendError>> {
    match python_authorizes(state, headers).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(None),
        Err(error) => Err(Some(error)),
    }
}

/// `GET /api/v1/assets/instruments`.
pub async fn search_instruments(State(state): State<AppState>, request: Request) -> Response {
    let answer = with_cors(request.headers().contains_key(ORIGIN));
    match authorized(&state, request.headers()).await {
        Ok(()) => {}
        Err(None) => return forward(State(state.clone()), request).await,
        Err(Some(error)) => return answer(error.into_response()),
    }
    let parsed = match instrument_request(request.uri().query().unwrap_or_default()) {
        Ok(parsed) => parsed,
        Err(error) => return answer(error.into_response()),
    };
    let provider = Arc::clone(&state.market.instruments) as _;
    let entries = GetInstruments::new(provider).lookup(parsed).await;
    match entries
        .iter()
        .map(overview_json)
        .collect::<Option<Vec<_>>>()
    {
        Some(entries) => answer(respond(&json!({ "entries": entries }))),
        // Python writes `Infinity` or `NaN`, which is not JSON.
        None => forward(State(state.clone()), request).await,
    }
}

/// `GET /api/v1/assets/instruments/details`.
pub async fn instrument_details(State(state): State<AppState>, request: Request) -> Response {
    let answer = with_cors(request.headers().contains_key(ORIGIN));
    match authorized(&state, request.headers()).await {
        Ok(()) => {}
        Err(None) => return forward(State(state.clone()), request).await,
        Err(Some(error)) => return answer(error.into_response()),
    }
    let parsed = match instrument_request(request.uri().query().unwrap_or_default()) {
        Ok(parsed) => parsed,
        Err(error) => return answer(error.into_response()),
    };
    let provider = Arc::clone(&state.market.instruments) as _;
    match GetInstruments::new(provider).info(parsed).await {
        None => answer(
            (
                axum::http::StatusCode::NOT_FOUND,
                axum::Json(json!({"message": "Instrument not found"})),
            )
                .into_response(),
        ),
        Some(info) => match info_json(&info) {
            Some(body) => answer(respond(&body)),
            None => forward(State(state.clone()), request).await,
        },
    }
}

/// What the search reads of `request.args`, or why Python answers or must
/// answer it.
enum Search {
    Request(AvailableCryptoAssetsRequest),
    Invalid(ApiError),
    PassOn,
}

/// `int(raw)` of a page or limit: `None` where Python's unbounded integer does
/// not fit 64 bits, which Rust leaves to Python.
fn page_number(raw: &str) -> Result<Option<i64>, ()> {
    match pycompat::int(&Value::String(raw.to_owned())) {
        Ok(number) => Ok(Some(number)),
        Err(_) => {
            let digits = raw.trim().trim_start_matches(['+', '-']).replace('_', "");
            if digits.len() > 18 && digits.chars().all(|c| c.is_numeric()) {
                Ok(None)
            } else {
                Err(())
            }
        }
    }
}

/// The search route's reading of `request.args`.
fn crypto_search(query: &str) -> Search {
    let symbol = truthy_arg(query, "symbol");
    let name = truthy_arg(query, "name");
    if symbol.is_none() && name.is_none() {
        return Search::Invalid(bad("Either symbol or name must be provided"));
    }
    if symbol.is_some() && name.is_some() {
        return Search::Invalid(bad("Only one of symbol or name can be provided, not both"));
    }
    let raw_page = arg(query, "page").unwrap_or_else(|| "1".to_owned());
    let raw_limit = arg(query, "limit").unwrap_or_else(|| "50".to_owned());
    let page = match page_number(&raw_page) {
        Ok(Some(page)) if page < 1 => return Search::Invalid(bad("Page must be at least 1")),
        Ok(Some(page)) => page,
        Ok(None) => return Search::PassOn,
        Err(()) => return Search::Invalid(bad("Page must be a valid integer")),
    };
    let limit = match page_number(&raw_limit) {
        Ok(Some(limit)) if !(1..=100).contains(&limit) => {
            return Search::Invalid(bad("Limit must be between 1 and 100"));
        }
        Ok(Some(limit)) => limit,
        Ok(None) => return Search::Invalid(bad("Limit must be between 1 and 100")),
        Err(()) => return Search::Invalid(bad("Limit must be a valid integer")),
    };
    Search::Request(AvailableCryptoAssetsRequest {
        symbol,
        name,
        page,
        limit,
    })
}

/// `GET /api/v1/assets/crypto`.
pub async fn search_crypto_assets(State(state): State<AppState>, request: Request) -> Response {
    let answer = with_cors(request.headers().contains_key(ORIGIN));
    match authorized(&state, request.headers()).await {
        Ok(()) => {}
        Err(None) => return forward(State(state.clone()), request).await,
        Err(Some(error)) => return answer(error.into_response()),
    }
    let search = match crypto_search(request.uri().query().unwrap_or_default()) {
        Search::Request(search) => search,
        Search::Invalid(error) => return answer(error.into_response()),
        Search::PassOn => return forward(State(state.clone()), request).await,
    };
    let provider = Arc::clone(&state.market.crypto_assets) as _;
    let result = CryptoAssets::new(provider).search(&search).await;
    answer(respond(&json!({
        "assets": result.assets.iter().map(asset_json).collect::<Vec<_>>(),
        "limit": result.limit,
        "page": result.page,
        "provider": result.provider.as_str(),
        "total": result.total,
    })))
}

fn details_error(error: AssetDetailsError) -> Response {
    use axum::http::StatusCode;
    let (status, body) = match error {
        AssetDetailsError::TooManyRequests => (
            StatusCode::TOO_MANY_REQUESTS,
            json!({"code": "TOO_MANY_REQUESTS"}),
        ),
        AssetDetailsError::InvalidCredentials => (
            StatusCode::BAD_REQUEST,
            json!({"code": "INVALID_CREDENTIALS", "message": ""}),
        ),
        // Python registers no handler for `ValueError`: its message is answered
        // as an unexpected error.
        AssetDetailsError::InvalidValue(message) | AssetDetailsError::Unexpected(message) => {
            return ApiError::Unexpected(message).into_response();
        }
    };
    (status, axum::Json(body)).into_response()
}

/// `GET /api/v1/assets/crypto/<asset_id>`.
pub async fn crypto_asset_details(State(state): State<AppState>, request: Request) -> Response {
    let answer = with_cors(request.headers().contains_key(ORIGIN));
    match authorized(&state, request.headers()).await {
        Ok(()) => {}
        Err(None) => return forward(State(state.clone()), request).await,
        Err(Some(error)) => return answer(error.into_response()),
    }
    let query = request.uri().query().unwrap_or_default().to_owned();
    let Some(raw_provider) = truthy_arg(&query, "provider") else {
        return answer(bad("Provider query parameter is required").into_response());
    };
    let Some(provider) = ExternalIntegrationId::from_value(&raw_provider) else {
        return answer(bad(format!("Invalid provider: {raw_provider}")).into_response());
    };
    let Some(asset_id) = path_param(&request, 0) else {
        return forward(State(state.clone()), request).await;
    };
    let asset_id = pycompat::strip(&asset_id).to_owned();
    if asset_id.is_empty() {
        return answer(bad("Asset ID is required").into_response());
    }
    // The entities of the platforms come from the database Rust reads for the
    // request; without it the request goes to Python before anything is asked.
    if !state.sessions.may_read(request.headers()) {
        return forward(State(state.clone()), request).await;
    }
    let assets = CryptoAssets::new(Arc::clone(&state.market.crypto_assets) as _);
    let (mut details, native) = match assets.details(&asset_id, provider).await {
        Ok(found) => found,
        Err(error) => return answer(details_error(error)),
    };
    if native.iter().any(|is_native| !is_native) {
        let sessions = state.sessions.clone();
        let headers = request.headers().clone();
        let read = tokio::task::spawn_blocking(move || {
            sessions.with_database_of(&headers, |database| {
                let entities = EntityRepository::new(database);
                CryptoAssets::relate_stored_entities(&mut details, &native, provider, &entities)
                    .map(|()| details)
            })
        })
        .await;
        details = match read {
            Ok(Ok(Ok(details))) => details,
            Ok(Ok(Err(error))) => {
                tracing::info!(%error, "passing a crypto asset request on");
                return forward(State(state.clone()), request).await;
            }
            Ok(Err(error)) => {
                tracing::info!(%error, "passing a crypto asset request on");
                return forward(State(state.clone()), request).await;
            }
            Err(error) => {
                tracing::warn!(%error, "reading the entities did not complete");
                return forward(State(state.clone()), request).await;
            }
        };
    }
    match details_json(&details) {
        Some(body) => answer(respond(&body)),
        None => forward(State(state.clone()), request).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_instrument_query_like_python() {
        let message = |query: &str| match instrument_request(query) {
            Err(ApiError::BadRequestMessage(message)) => message,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            message("type=ETF"),
            "At least one of name, isin, or ticker must be provided"
        );
        assert_eq!(message("name=x"), "Instrument type must be provided");
        assert_eq!(message("name=x&type=etf"), "Invalid instrument type: etf");
        let Ok(request) = instrument_request("isin=&ticker=EUNL&type=ETF") else {
            panic!("not read");
        };
        assert_eq!(request.ticker.as_deref(), Some("EUNL"));
        assert_eq!(request.isin, None);
    }

    #[test]
    fn reads_the_crypto_search_like_python() {
        let message = |query: &str| match crypto_search(query) {
            Search::Invalid(ApiError::BadRequestMessage(message)) => message,
            _ => panic!("{query}"),
        };
        assert_eq!(message("page=2"), "Either symbol or name must be provided");
        assert_eq!(
            message("symbol=b&name=b"),
            "Only one of symbol or name can be provided, not both"
        );
        assert_eq!(message("symbol=b&page=0"), "Page must be at least 1");
        assert_eq!(message("symbol=b&page=x"), "Page must be a valid integer");
        assert_eq!(
            message("symbol=b&limit=101"),
            "Limit must be between 1 and 100"
        );
        assert_eq!(
            message("symbol=b&limit=1.5"),
            "Limit must be a valid integer"
        );
        assert!(matches!(
            crypto_search("symbol=b&page=%20+3%20"),
            Search::Request(_)
        ));
        assert!(matches!(
            crypto_search("symbol=b&page=99999999999999999999"),
            Search::PassOn
        ));
    }
}
