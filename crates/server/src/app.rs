// SPDX-License-Identifier: AGPL-3.0-only

//! The HTTP application: ported routes plus forwarding of everything else.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::Request;
use axum::http::{Method, Uri};
use axum::response::Response;
use axum::routing::{MethodFilter, MethodRouter, any};
use core_app::ports::Clock;
use core_app::services::loan_calculator::LoanCalculator;
use core_app::use_cases::calculate_loan::CalculateLoan;
use core_app::use_cases::calculate_savings::CalculateSavings;
use core_domain::datetime::DateTime;
use core_domain::external_integration::ExternalIntegrationId;
use infra_db::settings::base_config::BaseConfig;
use infra_market::{Market, MarketSources};
use jiff::ZonedDateTime;
use jiff::tz::TimeZone;
use tokio::sync::Semaphore;
use tower::ServiceExt;

use crate::gateway::{forward, percent_decode};
use crate::proxy::Backend;
use crate::routes::{
    self, ai_providers, assets, calculations, cashflow, contribution_writes, contributions,
    crypto_wallets, entities, flow_writes, forecast, historic, ignored_recurring, integrations,
    labeling_rules, labels, manual_data, manual_positions, market, mcp_config, money_events,
    open_banking, pending_flows, periodic_flows, position_writes, positions, real_estate,
    real_estate_writes, settings, telemetry, template_writes, templates, timelines,
    transaction_labels, transactions,
};
use crate::sessions::Sessions;
use crate::user_data::DataDir;

/// A route served by Rust: its method and path, and how its handler is mounted.
#[derive(Debug, Clone)]
pub struct PortedRoute {
    pub method: Method,
    /// The path as Python's rule writes it: `<name>` is one path segment, which
    /// the handler reads from `PathParams`.
    pub path: &'static str,
    mount: fn(MethodRouter<AppState>, MethodFilter) -> MethodRouter<AppState>,
}

/// The values of the `<name>` segments of a ported route's path, decoded as
/// Python decodes them, in order. A handler of a route with segments serves only
/// a request that carries them, which `route` adds; any other goes to Python.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathParams(pub Vec<String>);

/// Routes served by Rust. Every other request is forwarded to the Python backend.
///
/// Each entry removes one route from the forwarding table (docs/rust-backend.md);
/// `ported_routes.json` lists the same routes for the Python test that
/// checks the backend still declares them. The Python implementation stays as the
/// reference for the parity tests until the cutover.
pub const PORTED_ROUTES: &[PortedRoute] = &[
    PortedRoute {
        method: Method::POST,
        path: calculations::LOAN_PATH,
        mount: |methods, filter| methods.on(filter, routes::calculate_loan),
    },
    PortedRoute {
        method: Method::POST,
        path: calculations::SAVINGS_PATH,
        mount: |methods, filter| methods.on(filter, routes::calculate_savings),
    },
    PortedRoute {
        method: Method::GET,
        path: settings::PATH,
        // Axum would answer `HEAD` with the `GET` handler; like every other
        // method on a ported path, it goes to Python.
        mount: |methods, filter| methods.on(filter, settings::get_settings),
    },
    PortedRoute {
        method: Method::POST,
        path: settings::PATH,
        mount: |methods, filter| methods.on(filter, settings::update_settings),
    },
    PortedRoute {
        method: Method::GET,
        path: labels::PATH,
        // As for the settings, `HEAD` goes to the backend.
        mount: |methods, filter| methods.on(filter, labels::get_labels),
    },
    PortedRoute {
        method: Method::POST,
        path: labels::PATH,
        mount: |methods, filter| methods.on(filter, labels::create_label),
    },
    PortedRoute {
        method: Method::PUT,
        path: labels::LABEL_PATH,
        mount: |methods, filter| methods.on(filter, labels::update_label),
    },
    PortedRoute {
        method: Method::DELETE,
        path: labels::LABEL_PATH,
        mount: |methods, filter| methods.on(filter, labels::delete_label),
    },
    PortedRoute {
        method: Method::GET,
        path: labeling_rules::PATH,
        // As for the settings, `HEAD` goes to the backend.
        mount: |methods, filter| methods.on(filter, labeling_rules::get_labeling_rules),
    },
    PortedRoute {
        method: Method::POST,
        path: labeling_rules::PATH,
        mount: |methods, filter| methods.on(filter, labeling_rules::create_labeling_rule),
    },
    PortedRoute {
        method: Method::POST,
        path: labeling_rules::PREVIEW_PATH,
        mount: |methods, filter| methods.on(filter, labeling_rules::preview_labeling_rule),
    },
    PortedRoute {
        method: Method::PUT,
        path: labeling_rules::RULE_PATH,
        mount: |methods, filter| methods.on(filter, labeling_rules::update_labeling_rule),
    },
    PortedRoute {
        method: Method::DELETE,
        path: labeling_rules::RULE_PATH,
        mount: |methods, filter| methods.on(filter, labeling_rules::delete_labeling_rule),
    },
    PortedRoute {
        method: Method::POST,
        path: labeling_rules::RELABEL_PATH,
        mount: |methods, filter| methods.on(filter, labeling_rules::relabel_transactions),
    },
    PortedRoute {
        method: Method::GET,
        path: periodic_flows::PATH,
        // `POST` and `PUT` on the same path, and `HEAD`, go to the backend.
        mount: |methods, filter| methods.on(filter, periodic_flows::get_periodic_flows),
    },
    PortedRoute {
        method: Method::GET,
        path: contributions::PATH,
        // `POST` and `PUT` on the same path, and `HEAD`, go to the backend.
        mount: |methods, filter| methods.on(filter, contributions::get_contributions),
    },
    PortedRoute {
        method: Method::GET,
        path: pending_flows::PATH,
        // `POST` and `PUT` on the same path, and `HEAD`, go to the backend, as do
        // `/settle` and the paths of single flows.
        mount: |methods, filter| methods.on(filter, pending_flows::get_pending_flows),
    },
    PortedRoute {
        method: Method::GET,
        path: positions::PATH,
        // `HEAD` goes to the backend, as do the other paths under `/positions`.
        mount: |methods, filter| methods.on(filter, positions::get_positions),
    },
    PortedRoute {
        method: Method::GET,
        path: entities::PATH,
        // `HEAD` goes to the backend, as do the logins and external entities
        // under `/entities`.
        mount: |methods, filter| methods.on(filter, entities::get_entities),
    },
    PortedRoute {
        method: Method::GET,
        path: integrations::PATH,
        // `HEAD` goes to the backend, as do the paths of single integrations.
        mount: |methods, filter| methods.on(filter, integrations::get_integrations),
    },
    PortedRoute {
        method: Method::GET,
        path: transactions::PATH,
        // `HEAD` goes to the backend, as do the paths of single transactions and
        // their labels under `/transactions`.
        mount: |methods, filter| methods.on(filter, transactions::get_transactions),
    },
    PortedRoute {
        method: Method::PUT,
        path: transaction_labels::PATH,
        mount: |methods, filter| methods.on(filter, transaction_labels::update_transaction_labels),
    },
    PortedRoute {
        method: Method::GET,
        path: historic::PATH,
        // `HEAD` goes to the backend, as do the paths of single entries under
        // `/historic`.
        mount: |methods, filter| methods.on(filter, historic::get_historic),
    },
    PortedRoute {
        method: Method::GET,
        path: money_events::PATH,
        // `HEAD` goes to the backend.
        mount: |methods, filter| methods.on(filter, money_events::get_money_events),
    },
    PortedRoute {
        method: Method::GET,
        path: cashflow::PATH,
        // `HEAD` goes to the backend.
        mount: |methods, filter| methods.on(filter, cashflow::get_cashflow),
    },
    PortedRoute {
        method: Method::GET,
        path: cashflow::RECURRING_PATH,
        // `HEAD` goes to the backend, as do the ignored movements under it.
        mount: |methods, filter| methods.on(filter, cashflow::get_recurring),
    },
    PortedRoute {
        method: Method::POST,
        path: ignored_recurring::PATH,
        mount: |methods, filter| methods.on(filter, ignored_recurring::ignore_recurring_movement),
    },
    PortedRoute {
        method: Method::DELETE,
        path: ignored_recurring::ENTRY_PATH,
        mount: |methods, filter| methods.on(filter, ignored_recurring::restore_recurring_movement),
    },
    PortedRoute {
        method: Method::GET,
        path: real_estate::PATH,
        // `POST`, `PUT` and `HEAD` go to the backend, as do the paths of single properties.
        mount: |methods, filter| methods.on(filter, real_estate::get_real_estate),
    },
    PortedRoute {
        method: Method::GET,
        path: templates::PATH,
        // `HEAD` goes to the backend.
        mount: |methods, filter| methods.on(filter, templates::get_templates),
    },
    PortedRoute {
        method: Method::GET,
        path: templates::FIELDS_PATH,
        // `HEAD` goes to the backend.
        mount: |methods, filter| methods.on(filter, templates::get_template_fields),
    },
    PortedRoute {
        method: Method::GET,
        path: mcp_config::PATH,
        // `HEAD` goes to the backend.
        mount: |methods, filter| methods.on(filter, mcp_config::get_mcp_config),
    },
    PortedRoute {
        method: Method::GET,
        path: telemetry::PATH,
        // `POST` and `HEAD` go to the backend.
        mount: |methods, filter| methods.on(filter, telemetry::get_telemetry_consent),
    },
    PortedRoute {
        method: Method::GET,
        path: ai_providers::PATH,
        // `HEAD` goes to the backend, as do the models and servers of each provider.
        mount: |methods, filter| methods.on(filter, ai_providers::get_ai_providers),
    },
    PortedRoute {
        method: Method::GET,
        path: timelines::NETWORTH_PATH,
        // As for the settings, `HEAD` goes to the backend.
        mount: |methods, filter| methods.on(filter, timelines::get_networth_timeline),
    },
    PortedRoute {
        method: Method::GET,
        path: timelines::GAINS_PATH,
        // As for the settings, `HEAD` goes to the backend.
        mount: |methods, filter| methods.on(filter, timelines::get_gains_timeline),
    },
    PortedRoute {
        method: Method::POST,
        path: flow_writes::PERIODIC_PATH,
        mount: |methods, filter| methods.on(filter, flow_writes::save_periodic_flow),
    },
    PortedRoute {
        method: Method::PUT,
        path: flow_writes::PERIODIC_PATH,
        mount: |methods, filter| methods.on(filter, flow_writes::update_periodic_flow),
    },
    PortedRoute {
        method: Method::DELETE,
        path: flow_writes::PERIODIC_FLOW_PATH,
        mount: |methods, filter| methods.on(filter, flow_writes::delete_periodic_flow),
    },
    PortedRoute {
        method: Method::POST,
        path: flow_writes::PENDING_PATH,
        mount: |methods, filter| methods.on(filter, flow_writes::save_pending_flow),
    },
    PortedRoute {
        method: Method::PUT,
        path: flow_writes::PENDING_PATH,
        mount: |methods, filter| methods.on(filter, flow_writes::update_pending_flow),
    },
    PortedRoute {
        method: Method::DELETE,
        path: flow_writes::PENDING_FLOW_PATH,
        mount: |methods, filter| methods.on(filter, flow_writes::delete_pending_flow),
    },
    PortedRoute {
        method: Method::PUT,
        path: crypto_wallets::PATH,
        mount: |methods, filter| methods.on(filter, crypto_wallets::update_crypto_wallet),
    },
    PortedRoute {
        method: Method::DELETE,
        path: crypto_wallets::WALLET_PATH,
        mount: |methods, filter| methods.on(filter, crypto_wallets::delete_crypto_wallet),
    },
    PortedRoute {
        method: Method::DELETE,
        path: manual_data::TRANSACTION_PATH,
        mount: |methods, filter| methods.on(filter, manual_data::delete_manual_transaction),
    },
    PortedRoute {
        method: Method::DELETE,
        path: manual_data::HISTORIC_ENTRY_PATH,
        mount: |methods, filter| methods.on(filter, manual_data::delete_manual_historic_entry),
    },
    PortedRoute {
        method: Method::POST,
        path: contribution_writes::PATH,
        mount: |methods, filter| methods.on(filter, contribution_writes::update_contributions),
    },
    PortedRoute {
        method: Method::DELETE,
        path: real_estate_writes::REAL_ESTATE_PATH,
        mount: |methods, filter| methods.on(filter, real_estate_writes::delete_real_estate),
    },
    PortedRoute {
        method: Method::POST,
        path: forecast::PATH,
        mount: |methods, filter| methods.on(filter, forecast::forecast),
    },
    PortedRoute {
        method: Method::POST,
        path: template_writes::PATH,
        mount: |methods, filter| methods.on(filter, template_writes::create_template),
    },
    PortedRoute {
        method: Method::PUT,
        path: template_writes::PATH,
        mount: |methods, filter| methods.on(filter, template_writes::update_template),
    },
    PortedRoute {
        method: Method::DELETE,
        path: template_writes::TEMPLATE_PATH,
        mount: |methods, filter| methods.on(filter, template_writes::delete_template),
    },
    PortedRoute {
        method: Method::PUT,
        path: mcp_config::PATH,
        mount: |methods, filter| methods.on(filter, mcp_config::update_mcp_config),
    },
    PortedRoute {
        method: Method::POST,
        path: mcp_config::TOKEN_PATH,
        mount: |methods, filter| methods.on(filter, mcp_config::regenerate_mcp_token),
    },
    PortedRoute {
        method: Method::GET,
        path: market::EXCHANGE_RATES_PATH,
        // As for the settings, `HEAD` goes to the backend.
        mount: |methods, filter| methods.on(filter, market::get_exchange_rates),
    },
    PortedRoute {
        method: Method::GET,
        path: market::EURIBOR_PATH,
        // As for the settings, `HEAD` goes to the backend.
        mount: |methods, filter| methods.on(filter, market::get_euribor_rates),
    },
    PortedRoute {
        method: Method::GET,
        path: assets::INSTRUMENTS_PATH,
        mount: |methods, filter| methods.on(filter, assets::search_instruments),
    },
    PortedRoute {
        method: Method::GET,
        path: assets::INSTRUMENT_DETAILS_PATH,
        mount: |methods, filter| methods.on(filter, assets::instrument_details),
    },
    PortedRoute {
        method: Method::GET,
        path: assets::CRYPTO_PATH,
        mount: |methods, filter| methods.on(filter, assets::search_crypto_assets),
    },
    PortedRoute {
        method: Method::GET,
        path: assets::CRYPTO_DETAILS_PATH,
        mount: |methods, filter| methods.on(filter, assets::crypto_asset_details),
    },
    PortedRoute {
        method: Method::POST,
        path: manual_positions::PATH,
        mount: |methods, filter| methods.on(filter, manual_positions::update_position),
    },
    PortedRoute {
        method: Method::POST,
        path: position_writes::SETTLE_PATH,
        mount: |methods, filter| methods.on(filter, position_writes::settle_manual_investment),
    },
    PortedRoute {
        method: Method::POST,
        path: position_writes::AMORTIZE_PATH,
        mount: |methods, filter| methods.on(filter, position_writes::amortize_manual_investment),
    },
    PortedRoute {
        method: Method::POST,
        path: position_writes::UNSETTLE_PATH,
        mount: |methods, filter| methods.on(filter, position_writes::unsettle_manual_investment),
    },
    PortedRoute {
        method: Method::POST,
        path: position_writes::SETTLE_PENDING_PATH,
        mount: |methods, filter| methods.on(filter, position_writes::settle_pending_flow),
    },
    PortedRoute {
        method: Method::POST,
        path: position_writes::COMMODITIES_PATH,
        mount: |methods, filter| methods.on(filter, position_writes::save_commodities),
    },
    PortedRoute {
        method: Method::POST,
        path: position_writes::UPDATE_QUOTES_PATH,
        mount: |methods, filter| methods.on(filter, position_writes::update_tracked_quotes),
    },
    PortedRoute {
        method: Method::POST,
        path: position_writes::UPDATE_LOANS_PATH,
        mount: |methods, filter| methods.on(filter, position_writes::update_tracked_loans),
    },
    PortedRoute {
        method: Method::GET,
        path: open_banking::CANDIDATES_PATH,
        mount: |methods, filter| methods.on(filter, open_banking::get_available_external_entities),
    },
    PortedRoute {
        method: Method::POST,
        path: open_banking::EXTERNAL_PATH,
        mount: |methods, filter| methods.on(filter, open_banking::connect_external_entity),
    },
    PortedRoute {
        method: Method::POST,
        path: open_banking::COMPLETE_PATH,
        mount: |methods, filter| methods.on(filter, open_banking::complete_external_entity_connection),
    },
    PortedRoute {
        method: Method::POST,
        path: open_banking::CALLBACK_PATH,
        mount: |methods, filter| methods.on(filter, open_banking::relay_external_entity_callback),
    },
    PortedRoute {
        method: Method::DELETE,
        path: open_banking::EXTERNAL_ENTITY_PATH,
        mount: |methods, filter| methods.on(filter, open_banking::delete_external_entity),
    },
    PortedRoute {
        method: Method::GET,
        path: open_banking::FETCH_PATH,
        mount: |methods, filter| methods.on(filter, open_banking::fetch_external_financial_data),
    },
    PortedRoute {
        method: Method::POST,
        path: open_banking::INTEGRATION_PATH,
        mount: |methods, filter| methods.on(filter, open_banking::connect_external_integration),
    },
    PortedRoute {
        method: Method::DELETE,
        path: open_banking::INTEGRATION_PATH,
        mount: |methods, filter| methods.on(filter, open_banking::disconnect_external_integration),
    },
];

/// Shared state of all handlers.
#[derive(Debug, Clone)]
pub struct AppState {
    pub backend: Backend,
    pub sessions: Sessions,
    /// The data directory, where a login finds the user's database. Without it,
    /// logins unlock no database for Rust.
    pub data_dir: Option<DataDir>,
    /// Today, for the routes that need the date, as Python's `date.today()`.
    pub clock: Arc<dyn Clock>,
    pub calculate_loan: CalculateLoan,
    pub calculate_savings: CalculateSavings,
    /// The default settings, with the time the server started as the last change
    /// of settings that have none stored, as Python takes the time it started.
    pub settings_base: Arc<BaseConfig>,
    /// The server's local time zone, in which Python reads times stored without an
    /// offset.
    pub time_zone: TimeZone,
    /// The integrations the Python backend has a client for, which depend on
    /// whether it runs in a container (`routes::integrations::connectable`).
    pub connectable_integrations: Arc<[ExternalIntegrationId]>,
    /// The market data: the exchange rates with their refresh and storage, the
    /// Euribor and the historic metal prices (`infra_market::Market`), fetched
    /// with the shared outbound HTTP client.
    pub market: Arc<Market>,
    /// Admission of the blocking work of ported routes, calculations and reads of
    /// the database: one permit per core, so that a burst of requests queues
    /// instead of filling the blocking thread pool.
    pub calculations: Arc<Semaphore>,
    /// How long a request waits for a calculation permit
    /// (`routes::CALCULATION_WAIT`).
    pub calculation_wait: Duration,
    /// The request bodies ported routes hold in memory at once, one permit per KiB
    /// (`routes::BODY_BUDGET_KIB`).
    pub body_budget: Arc<Semaphore>,
    /// Requests that replace the database at once, running or waiting for the
    /// one that runs (`routes::REPLACEMENT_SLOTS`), so that they cannot hold the
    /// body budget that logins and calculations need.
    pub replacements: Arc<Semaphore>,
    /// PSD2 connectors (Enable Banking / GoCardless).
    pub psd2: Arc<connector_psd2::Psd2>,
    /// Public base URL override for callback/redirect URLs.
    pub public_url: Option<String>,
    /// Public port used by provider redirects.
    pub public_port: u16,
    /// Key for signing/verifying callback state.
    pub auth_state_key: connector_psd2::StateKey,
    /// Per-process locks for connect/fetch use cases.
    pub open_banking_locks: Arc<core_app::use_cases::open_banking::UseCaseLocks>,
}

impl AppState {
    pub fn new(backend: Backend, clock: Arc<dyn Clock>, sessions: Sessions) -> Self {
        let cores = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
        let time_zone = TimeZone::system();
        let http = infra_http::Client::new(infra_http::ClientConfig::default());
        // Without a data directory the rates stay in memory; `run` replaces it
        // with the market data of the data directory.
        let market = Arc::new(Market::new(
            &http,
            &MarketSources::from_env(),
            None,
            time_zone.clone(),
        ));
        let started = DateTime::from_zoned(&ZonedDateTime::now().with_time_zone(time_zone.clone()))
            .map(|started| started.isoformat())
            .unwrap_or_default();
        let psd2 = Arc::new(connector_psd2::Psd2::new(
            &http,
            &connector_psd2::Psd2Sources::production(),
        ));
        let public_port = std::env::var("FERROFOLIO_PUBLIC_PORT")
            .ok()
            .and_then(|v| v.parse::<u16>().ok())
            .unwrap_or(0);
        let public_url = std::env::var("FERROFOLIO_PUBLIC_URL").ok().filter(|v| !v.is_empty());
        let auth_state_key = connector_psd2::StateKey::from_hex(
            &std::env::var(connector_psd2::auth_state::KEY_VARIABLE).unwrap_or_default(),
        )
        .or_else(connector_psd2::StateKey::random)
        .unwrap_or_else(|| connector_psd2::StateKey::new([0u8; 32]));
        AppState {
            backend,
            sessions,
            data_dir: None,
            calculate_loan: CalculateLoan::new(Arc::new(LoanCalculator::new(clock.clone()))),
            clock,
            calculate_savings: CalculateSavings,
            settings_base: Arc::new(BaseConfig::new(started)),
            time_zone,
            connectable_integrations: integrations::connectable_from_environment().into(),
            market,
            calculations: Arc::new(Semaphore::new(cores)),
            calculation_wait: routes::CALCULATION_WAIT,
            body_budget: Arc::new(Semaphore::new(routes::BODY_BUDGET_KIB as usize)),
            replacements: Arc::new(Semaphore::new(routes::REPLACEMENT_SLOTS)),
            psd2,
            public_url,
            public_port,
            auth_state_key,
            open_banking_locks: Arc::new(core_app::use_cases::open_banking::UseCaseLocks::default()),
        }
    }
}

/// Builds the router. Other methods on a ported path go to the backend, which
/// answers CORS preflight requests and `405 Method Not Allowed` as before, with its
/// own `Allow` header; so does `HEAD` on a path whose `GET` is ported, which axum
/// would otherwise answer with the `GET` handler, and every path that is not ported.
pub fn router(state: AppState) -> Router {
    // One method router per path: the ported methods of the path, every other
    // method forwarded.
    let mut paths: Vec<(&'static str, MethodRouter<AppState>, bool)> = Vec::new();
    for route in PORTED_ROUTES {
        // Only standard methods are ported; a test checks every entry.
        let Ok(filter) = MethodFilter::try_from(route.method.clone()) else {
            continue;
        };
        let is_get = route.method == Method::GET;
        match paths.iter_mut().find(|(path, _, _)| *path == route.path) {
            Some((_, methods, has_get)) => {
                *methods = (route.mount)(std::mem::take(methods), filter);
                *has_get |= is_get;
            }
            None => paths.push((route.path, (route.mount)(any(forward), filter), is_get)),
        }
    }
    let ported: Router = paths
        .into_iter()
        .fold(Router::new(), |router, (path, methods, has_get)| {
            let methods = if has_get {
                methods.on(MethodFilter::HEAD, forward)
            } else {
                methods
            };
            router.route(&axum_path(path), methods)
        })
        .fallback(forward)
        .with_state(state);
    Router::new().fallback(move |request: Request| route(ported.clone(), request))
}

/// A Python rule as an axum path: `<name>` becomes `{name}`.
fn axum_path(path: &str) -> String {
    path.split('/')
        .map(
            |segment| match segment.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
                Some(name) => format!("{{{name}}}"),
                None => segment.to_owned(),
            },
        )
        .collect::<Vec<_>>()
        .join("/")
}

/// The values of the `<name>` segments if `path` matches the rule: as many
/// segments, the others equal, each value not empty, as Werkzeug's default
/// converter matches them.
fn match_rule(rule: &str, path: &str) -> Option<Vec<String>> {
    let rule_segments: Vec<&str> = rule.split('/').collect();
    let segments: Vec<&str> = path.split('/').collect();
    if rule_segments.len() != segments.len() {
        return None;
    }
    let mut params = Vec::new();
    for (expected, segment) in rule_segments.iter().zip(&segments) {
        if expected.starts_with('<') && expected.ends_with('>') {
            if segment.is_empty() {
                return None;
            }
            params.push((*segment).to_owned());
        } else if expected != segment {
            return None;
        }
    }
    Some(params)
}

/// Every byte but the unreserved characters of a URI as a `%XX` escape.
fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

/// Routes a request. The backend decodes percent-escapes in the path, collapses
/// leading slashes and ignores the case of the method before it routes, so every
/// spelling that would reach the Python handler of a ported route, such as
/// `/api/v1/calculation/%6Coan`, `//api/v1/calculation/loan` or a lowercase `post`,
/// is served by Rust under the route's own method and path, with its limits, and
/// with the decoded values of its `<name>` segments (`PathParams`).
/// Everything else keeps the method and path the client sent, and so does a
/// request a ported route passes on after all (`OriginalRequest`).
async fn route(ported: Router, mut request: Request) -> Response {
    if let Some((method, uri, params)) = canonical_ported(&request) {
        let original = OriginalRequest {
            method: std::mem::replace(request.method_mut(), method),
            uri: std::mem::replace(request.uri_mut(), uri),
        };
        request.extensions_mut().insert(original);
        request.extensions_mut().insert(PathParams(params));
    }
    match ported.oneshot(request).await {
        Ok(response) => response,
        Err(never) => match never {},
    }
}

/// The method and URI a client sent, kept when Rust serves the request under the
/// spelling of a ported route. A request Rust passes on goes to Python with them,
/// unchanged (`gateway::forward`).
#[derive(Debug, Clone)]
pub struct OriginalRequest {
    pub method: Method,
    pub uri: Uri,
}

/// The ported route's method, the request's URI with the route's path and the
/// values of its segments, if the backend would route the request to a ported
/// route.
fn canonical_ported(request: &Request) -> Option<(Method, Uri, Vec<String>)> {
    let decoded = percent_decode(request.uri().path());
    let path = format!("/{}", decoded.trim_start_matches('/'));
    let (route, params) = PORTED_ROUTES.iter().find_map(|route| {
        if !route
            .method
            .as_str()
            .eq_ignore_ascii_case(request.method().as_str())
        {
            return None;
        }
        match_rule(route.path, &path).map(|params| (route, params))
    })?;
    // The segments' values are escaped again, so that any value makes a URI.
    let mut values = params.iter();
    let canonical: String = route
        .path
        .split('/')
        .map(|segment| {
            if segment.starts_with('<') {
                values
                    .next()
                    .map(|value| percent_encode(value))
                    .unwrap_or_default()
            } else {
                segment.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("/");
    let uri = match request.uri().query() {
        Some(query) => format!("{canonical}?{query}"),
        None => canonical,
    };
    Some((route.method.clone(), uri.parse().ok()?, params))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_rules_like_werkzeug() {
        let rule = "/api/v1/labels/<label_id>";
        assert_eq!(
            match_rule(rule, "/api/v1/labels/a b"),
            Some(vec!["a b".to_owned()])
        );
        assert_eq!(match_rule(rule, "/api/v1/labels/"), None);
        assert_eq!(match_rule(rule, "/api/v1/labels/a/b"), None);
        assert_eq!(match_rule(rule, "/api/v1/labels"), None);
        assert_eq!(
            match_rule("/api/v1/labels", "/api/v1/labels"),
            Some(Vec::new())
        );
        assert_eq!(axum_path(rule), "/api/v1/labels/{label_id}");
        assert_eq!(percent_encode("a b/ü"), "a%20b%2F%C3%BC");
    }

    #[test]
    fn every_ported_route_has_a_standard_method() {
        for route in PORTED_ROUTES {
            assert!(
                MethodFilter::try_from(route.method.clone()).is_ok(),
                "{}",
                route.path
            );
        }
    }
}
