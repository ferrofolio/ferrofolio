//! Market data in the server: instruments, stored quotes, FX rates, the
//! background refresh and its API. Fetching itself lives in `ferrofolio-quotes`.

use std::collections::{BTreeMap, HashMap};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{DateTime, NaiveDate, Utc};
use ferrofolio_core::{Action, AssetClass};
use ferrofolio_quotes::fx::Ecb;
use ferrofolio_quotes::{Fetched, Kind, Lookup, Registry};
use ferrofolio_types::market::{InstrumentHit, MarketDataInfo, ProviderInfo, RefreshFailure, RefreshReport};
use rust_decimal::Decimal;
use serde::Deserialize;
use sqlx::SqlitePool;
use tracing::{info, warn};
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::config::{MAX_HISTORY_DAYS, QuotesConfig};
use crate::error::{ApiResult, AppError};
use crate::maintenance::Gate;
use crate::portfolios::authorize;

/// After this many failures in a row the schedule asks for an instrument only
/// every [`RETRY_AFTER`].
const MAX_ERRORS: i64 = 10;
/// Less than a day, so a schedule that runs once a day never skips a turn.
const RETRY_AFTER: chrono::Duration = chrono::Duration::hours(23);
/// A manual refresh skips instruments refreshed this recently.
const MIN_AGE: chrono::Duration = chrono::Duration::minutes(1);
/// The scheduled refresh skips instruments refreshed this recently.
const SCHEDULED_MIN_AGE: chrono::Duration = chrono::Duration::minutes(10);
/// How long creating a position waits for its first price.
const FIRST_PRICE_TIMEOUT: Duration = Duration::from_secs(8);

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(info))
        .routes(routes!(search))
        .routes(routes!(refresh))
}

pub struct Market {
    registry: Registry,
    ecb: Option<Ecb>,
    config: QuotesConfig,
    /// One refresh at a time; a second caller waits.
    running: tokio::sync::Mutex<()>,
}

impl Market {
    pub fn new(config: &QuotesConfig) -> anyhow::Result<Self> {
        let http = ferrofolio_quotes::http_client();
        let urls = ferrofolio_quotes::providers::Urls {
            boerse_frankfurt: config.boerse_frankfurt_url.clone(),
            yahoo: config.yahoo_url.clone(),
        };
        let providers = ferrofolio_quotes::providers::build(&config.providers, &urls, http.clone())
            .map_err(anyhow::Error::msg)?;
        Ok(Self {
            registry: Registry::new(providers),
            ecb: config.fx_rates.then(|| Ecb::new(http, &config.ecb_url)),
            config: config.clone(),
            running: tokio::sync::Mutex::new(()),
        })
    }

    pub fn enabled(&self) -> bool {
        !self.registry.is_empty()
    }
}

/// Runs the refresh on the configured interval, first shortly after start.
pub fn spawn_scheduler(state: AppState) {
    let Some(every) = state.market.config.interval else {
        info!("scheduled price refresh is off");
        return;
    };
    if !state.market.enabled() {
        return;
    }
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(20)).await;
        let mut tick = tokio::time::interval(every);
        loop {
            tick.tick().await;
            let report = refresh_scheduled(&state.db, &state.market, &state.gate).await;
            info!(
                updated = report.updated,
                skipped = report.skipped,
                failed = report.failed.len(),
                "scheduled price refresh"
            );
        }
    });
}

fn normalized_symbol(symbol: Option<&str>) -> Option<String> {
    symbol
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty())
}

/// What names an instrument in every portfolio; `None` when there is
/// nothing to look prices up by.
pub fn instrument_key(isin: Option<&str>, symbol: Option<&str>, class: AssetClass) -> Option<String> {
    match (isin, normalized_symbol(symbol)) {
        (Some(i), _) => Some(i.to_owned()),
        (None, Some(s)) if class == AssetClass::Crypto => Some(format!("CRYPTO:{s}")),
        (None, Some(s)) => Some(format!("SYMBOL:{s}")),
        (None, None) => None,
    }
}

/// Finds or creates the instrument for a position; `None` when it has
/// nothing to look prices up by.
pub async fn ensure_instrument(
    db: &SqlitePool,
    isin: Option<&str>,
    symbol: Option<&str>,
    class: AssetClass,
    name: &str,
) -> ApiResult<Option<Uuid>> {
    let Some(key) = instrument_key(isin, symbol, class) else {
        return Ok(None);
    };
    let kind = if class == AssetClass::Crypto {
        "crypto"
    } else {
        "security"
    };
    sqlx::query(
        "INSERT OR IGNORE INTO instruments (id, key, isin, symbol, kind, name) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&key)
    .bind(isin)
    .bind(normalized_symbol(symbol))
    .bind(kind)
    .bind(name)
    .execute(db)
    .await?;
    let id: String = sqlx::query_scalar("SELECT id FROM instruments WHERE key = ?")
        .bind(&key)
        .fetch_one(db)
        .await?;
    Ok(Some(crate::util::parse_uuid(&id)?))
}

struct Target {
    id: String,
    name: String,
    isin: Option<String>,
    lookup: Lookup,
    /// Set when older prices than the stored ones are needed.
    load_history_from: Option<NaiveDate>,
}

#[derive(sqlx::FromRow)]
struct TargetRow {
    id: String,
    isin: Option<String>,
    symbol: Option<String>,
    kind: String,
    name: Option<String>,
    provider_symbols: String,
    currency: Option<String>,
    last_success: Option<String>,
    history_loaded: bool,
    history_from: Option<String>,
    first_trade: Option<String>,
}

impl TargetRow {
    /// The configured days, or back to the first trade when that is longer
    /// ago; `None` when that is stored already.
    fn load_history_from(&self, history_days: u32) -> Option<NaiveDate> {
        if history_days == 0 {
            return None;
        }
        let ago = |days: u32| Utc::now().date_naive() - chrono::Duration::days(i64::from(days));
        let day = |d: &Option<String>| NaiveDate::parse_from_str(d.as_deref()?, "%Y-%m-%d").ok();
        let configured = ago(history_days);
        let needed =
            day(&self.first_trade).map_or(configured, |d| d.clamp(ago(MAX_HISTORY_DAYS), configured));
        let stored = self
            .history_loaded
            .then(|| day(&self.history_from).unwrap_or(configured));
        stored.is_none_or(|from| needed < from).then_some(needed)
    }
}

/// Instruments held in auto price mode (optionally only in one portfolio or
/// one instrument) that are due, and how many are too fresh to be.
async fn targets(
    db: &SqlitePool,
    portfolio: Option<Uuid>,
    only: Option<&str>,
    min_age: chrono::Duration,
    include_failing: bool,
    history_days: u32,
) -> ApiResult<(Vec<Target>, u32)> {
    let rows: Vec<TargetRow> = sqlx::query_as(
        "SELECT i.id, i.isin, i.symbol, i.kind,
                -- Holding names are private to their portfolio; a report for
                -- one portfolio names the instrument the way that one does.
                CASE WHEN ? IS NULL THEN i.name ELSE
                    (SELECT h3.name FROM holdings h3 JOIN accounts a3 ON a3.id = h3.account_id
                     WHERE h3.instrument_id = i.id AND a3.portfolio_id = ? ORDER BY h3.id LIMIT 1)
                END AS name,
                i.provider_symbols,
                (SELECT a.currency FROM holdings h2 JOIN accounts a ON a.id = h2.account_id
                 WHERE h2.instrument_id = i.id LIMIT 1) AS currency,
                s.last_success, COALESCE(s.history_loaded, 0) AS history_loaded, s.history_from,
                (SELECT MIN(t.day) FROM transactions t JOIN holdings h4 ON h4.id = t.holding_id
                 WHERE h4.instrument_id = i.id) AS first_trade
         FROM instruments i
         LEFT JOIN quote_sync_state s ON s.instrument_id = i.id
         WHERE EXISTS (SELECT 1 FROM holdings h JOIN accounts a ON a.id = h.account_id
                       WHERE h.instrument_id = i.id AND h.price_mode = 'auto' AND a.archived = 0
                         AND (? IS NULL OR a.portfolio_id = ?))
           AND (? IS NULL OR i.id = ?)
           AND (? OR COALESCE(s.errors, 0) < ? OR s.last_attempt < ?)
         -- Who waited longest comes first: failures early in a run can pause
         -- a provider for the rest of it.
         ORDER BY s.last_attempt, i.key",
    )
    .bind(portfolio.map(|p| p.to_string()))
    .bind(portfolio.map(|p| p.to_string()))
    .bind(portfolio.map(|p| p.to_string()))
    .bind(portfolio.map(|p| p.to_string()))
    .bind(only)
    .bind(only)
    .bind(include_failing)
    .bind(MAX_ERRORS)
    .bind(stamp(Utc::now() - RETRY_AFTER))
    .fetch_all(db)
    .await?;
    let fresh_since = stamp(Utc::now() - min_age);
    let mut fresh = 0;
    let mut due = Vec::new();
    for r in rows {
        let load_history_from = r.load_history_from(history_days);
        // A trade recorded since the last refresh can need older prices.
        let extend = r.history_loaded && load_history_from.is_some();
        if !extend && r.last_success.as_ref().is_some_and(|t| *t >= fresh_since) {
            fresh += 1;
            continue;
        }
        due.push(Target {
            name: r
                .name
                .or_else(|| r.isin.clone())
                .or_else(|| r.symbol.clone())
                .unwrap_or_default(),
            lookup: Lookup {
                isin: r.isin.clone(),
                symbol: r.symbol,
                kind: if r.kind == "crypto" {
                    Kind::Crypto
                } else {
                    Kind::Security
                },
                currency: r.currency,
                provider_symbols: serde_json::from_str::<BTreeMap<String, String>>(&r.provider_symbols)
                    .unwrap_or_default(),
            },
            isin: r.isin,
            id: r.id,
            load_history_from,
        });
    }
    Ok((due, fresh))
}

fn stamp(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Refreshes every due instrument, then FX rates.
pub async fn refresh_all(
    db: &SqlitePool,
    market: &Market,
    portfolio: Option<Uuid>,
    min_age: chrono::Duration,
    include_failing: bool,
) -> RefreshReport {
    let _guard = market.running.lock().await;
    let mut report = RefreshReport::default();
    if market.enabled() {
        match targets(
            db,
            portfolio,
            None,
            min_age,
            include_failing,
            market.config.history_days,
        )
        .await
        {
            Ok((due, fresh)) => {
                report.skipped = fresh;
                for t in due {
                    refresh_into(&mut report, db, market, t).await;
                }
            }
            Err(e) => warn!(error = %e, "cannot list instruments to refresh"),
        }
    }
    if let Err(e) = refresh_fx(db, market).await {
        warn!(error = %e, "FX rate refresh failed");
    }
    report
}

/// The same for the schedule, but it lets a restore in between two
/// instruments. The gate comes before `running`: a request inside the gate
/// may be waiting for that one.
pub async fn refresh_scheduled(db: &SqlitePool, market: &Market, gate: &Gate) -> RefreshReport {
    let due = async |only: Option<&str>| {
        let days = market.config.history_days;
        targets(db, None, only, SCHEDULED_MIN_AGE, false, days)
            .await
            .unwrap_or_else(|e| {
                warn!(error = %e, "cannot list instruments to refresh");
                Default::default()
            })
    };
    let mut report = RefreshReport::default();
    let (listed, fresh) = {
        let _inside = gate.enter().await;
        due(None).await
    };
    report.skipped = fresh;
    for t in listed {
        let _inside = gate.enter().await;
        let _guard = market.running.lock().await;
        // Refreshed or replaced by a restore since it was listed.
        let (still_due, fresh) = due(Some(&t.id)).await;
        report.skipped += fresh;
        for t in still_due {
            refresh_into(&mut report, db, market, t).await;
        }
    }
    let _inside = gate.enter().await;
    let _guard = market.running.lock().await;
    if let Err(e) = refresh_fx(db, market).await {
        warn!(error = %e, "FX rate refresh failed");
    }
    report
}

async fn refresh_into(report: &mut RefreshReport, db: &SqlitePool, market: &Market, t: Target) {
    match refresh_one(db, market, &t).await {
        Ok(()) => report.updated += 1,
        Err(error) => report.failed.push(RefreshFailure {
            name: t.name,
            isin: t.isin,
            error,
        }),
    }
}

/// First price for a new position, waiting a few seconds at most.
pub async fn refresh_instrument(db: &SqlitePool, market: &Market, instrument: Uuid) {
    if !market.enabled() {
        return;
    }
    let work = async {
        let _guard = market.running.lock().await;
        let id = instrument.to_string();
        let Ok((due, _)) = targets(db, None, Some(&id), MIN_AGE, true, market.config.history_days).await
        else {
            return;
        };
        for t in due {
            let _ = refresh_one(db, market, &t).await;
        }
        let _ = refresh_fx(db, market).await;
    };
    if tokio::time::timeout(FIRST_PRICE_TIMEOUT, work).await.is_err() {
        info!(%instrument, "first price is taking long; the next refresh will retry");
    }
}

async fn refresh_one(db: &SqlitePool, market: &Market, t: &Target) -> Result<(), String> {
    let now = stamp(Utc::now());
    let result = market.registry.latest(&t.lookup).await;
    if let Err(failure) = &result
        && !failure.paused.is_empty()
    {
        // Not a full attempt, so the instrument keeps its turn.
        return Err(failure.to_string());
    }
    sqlx::query(
        "INSERT INTO quote_sync_state (instrument_id, last_attempt) VALUES (?, ?)
         ON CONFLICT (instrument_id) DO UPDATE SET last_attempt = excluded.last_attempt",
    )
    .bind(&t.id)
    .bind(&now)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;

    match result {
        Ok(fetched) => {
            store(db, &t.id, &fetched).await.map_err(|e| e.to_string())?;
            remember_symbol(db, &t.id, &fetched)
                .await
                .map_err(|e| e.to_string())?;
            sqlx::query(
                "UPDATE quote_sync_state SET last_success = ?, errors = 0, last_error = NULL, last_source = ?
                 WHERE instrument_id = ?",
            )
            .bind(&now)
            .bind(fetched.source)
            .bind(&t.id)
            .execute(db)
            .await
            .map_err(|e| e.to_string())?;
            if let Some(from) = t.load_history_from {
                load_history(db, market, t, from, fetched.source).await;
            }
            Ok(())
        }
        Err(failure) => {
            let message = if failure.not_found() {
                "no provider knows this instrument".to_owned()
            } else {
                failure.to_string()
            };
            sqlx::query(
                "UPDATE quote_sync_state SET errors = errors + 1, last_error = ? WHERE instrument_id = ?",
            )
            .bind(&message)
            .bind(&t.id)
            .execute(db)
            .await
            .map_err(|e| e.to_string())?;
            Err(message)
        }
    }
}

async fn load_history(
    db: &SqlitePool,
    market: &Market,
    t: &Target,
    from: NaiveDate,
    preferred: &'static str,
) {
    let to = Utc::now().date_naive();
    // Ask the provider that just answered first, so history and price match.
    let mut lookup = t.lookup.clone();
    if let Ok(symbols) = current_symbols(db, &t.id).await {
        lookup.provider_symbols = symbols;
    }
    // Same registry, so circuit breakers and pacing carry over.
    match market.registry.history(&lookup, from, to, Some(preferred)).await {
        Ok(fetched) => {
            if let Err(e) = store(db, &t.id, &fetched).await {
                warn!(instrument = %t.id, error = %e, "cannot store history");
                return;
            }
            let _ = sqlx::query(
                "UPDATE quote_sync_state SET history_loaded = 1, history_from = ? WHERE instrument_id = ?",
            )
            .bind(from.format("%Y-%m-%d").to_string())
            .bind(&t.id)
            .execute(db)
            .await;
        }
        Err(e) => info!(instrument = %t.id, error = %e, "no price history"),
    }
}

async fn store(db: &SqlitePool, instrument: &str, fetched: &Fetched) -> Result<(), sqlx::Error> {
    let mut tx = db.begin().await?;
    for q in &fetched.quotes {
        let s = |d: Option<Decimal>| d.map(|d| d.to_string());
        sqlx::query(
            "INSERT INTO quotes (instrument_id, day, source, close, currency, time, open, high, low, volume, fetched_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (instrument_id, day, source) DO UPDATE SET
                close = excluded.close, currency = excluded.currency, time = excluded.time,
                open = excluded.open, high = excluded.high, low = excluded.low,
                volume = excluded.volume, fetched_at = excluded.fetched_at
             -- A history bar must not replace a newer intraday quote of that day.
             WHERE excluded.time >= quotes.time",
        )
        .bind(instrument)
        .bind(q.day.format("%Y-%m-%d").to_string())
        .bind(fetched.source)
        .bind(q.close.to_string())
        .bind(&q.currency)
        .bind(stamp(q.time))
        .bind(s(q.open))
        .bind(s(q.high))
        .bind(s(q.low))
        .bind(s(q.volume))
        .bind(stamp(Utc::now()))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

async fn current_symbols(db: &SqlitePool, instrument: &str) -> Result<BTreeMap<String, String>, sqlx::Error> {
    let raw: String = sqlx::query_scalar("SELECT provider_symbols FROM instruments WHERE id = ?")
        .bind(instrument)
        .fetch_one(db)
        .await?;
    Ok(serde_json::from_str(&raw).unwrap_or_default())
}

async fn remember_symbol(db: &SqlitePool, instrument: &str, fetched: &Fetched) -> Result<(), sqlx::Error> {
    let Some(symbol) = &fetched.symbol else {
        return Ok(());
    };
    let mut symbols = current_symbols(db, instrument).await?;
    if symbols.get(fetched.source) == Some(symbol) {
        return Ok(());
    }
    symbols.insert(fetched.source.to_owned(), symbol.clone());
    sqlx::query("UPDATE instruments SET provider_symbols = ? WHERE id = ?")
        .bind(serde_json::to_string(&symbols).unwrap_or_else(|_| "{}".into()))
        .bind(instrument)
        .execute(db)
        .await?;
    Ok(())
}

/// Loads ECB rates when any portfolio, account or quote is not in euro: 90 days the
/// first time, then the daily file.
async fn refresh_fx(db: &SqlitePool, market: &Market) -> anyhow::Result<()> {
    let Some(ecb) = &market.ecb else {
        return Ok(());
    };
    let needed: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM portfolios WHERE base_currency <> 'EUR')
              + (SELECT COUNT(*) FROM accounts WHERE currency <> 'EUR')
              + (SELECT COUNT(*) FROM quotes WHERE currency <> 'EUR')",
    )
    .fetch_one(db)
    .await?;
    if needed == 0 {
        return Ok(());
    }
    let latest: Option<String> = sqlx::query_scalar("SELECT MAX(day) FROM fx_rates")
        .fetch_one(db)
        .await?;
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();
    if latest.as_deref() == Some(today.as_str()) {
        return Ok(());
    }
    let rates = ecb.rates(latest.is_none()).await?;
    let mut tx = db.begin().await?;
    for r in rates {
        sqlx::query("INSERT OR REPLACE INTO fx_rates (day, currency, rate, source) VALUES (?, ?, ?, 'ecb')")
            .bind(r.day.format("%Y-%m-%d").to_string())
            .bind(&r.currency)
            .bind(r.rate.to_string())
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// The newest quote of an instrument.
#[derive(Debug, Clone)]
pub struct LatestQuote {
    pub day: NaiveDate,
    pub close: Decimal,
    pub currency: String,
    pub source: String,
    pub time: DateTime<Utc>,
}

/// Newest quote per instrument for the given ids.
pub async fn latest_quotes(
    db: &mut sqlx::SqliteConnection,
    ids: &[String],
) -> ApiResult<HashMap<String, LatestQuote>> {
    let mut out = HashMap::new();
    for id in ids {
        let row: Option<(String, String, String, String, String)> = sqlx::query_as(
            "SELECT day, close, currency, source, time FROM quotes WHERE instrument_id = ?
             ORDER BY day DESC, time DESC LIMIT 1",
        )
        .bind(id)
        .fetch_optional(&mut *db)
        .await?;
        if let Some((day, close, currency, source, time)) = row {
            let (Ok(day), Ok(close), Ok(time)) = (
                NaiveDate::parse_from_str(&day, "%Y-%m-%d"),
                Decimal::from_str(&close),
                DateTime::parse_from_rfc3339(&time),
            ) else {
                continue;
            };
            out.insert(
                id.clone(),
                LatestQuote {
                    day,
                    close,
                    currency,
                    source,
                    time: time.with_timezone(&Utc),
                },
            );
        }
    }
    Ok(out)
}

/// Latest ECB rate per currency (units per euro).
pub async fn latest_rates(db: &mut sqlx::SqliteConnection) -> ApiResult<HashMap<String, Decimal>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT currency, rate FROM fx_rates f
         WHERE day = (SELECT MAX(day) FROM fx_rates g WHERE g.currency = f.currency)",
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(c, r)| Decimal::from_str(&r).ok().map(|r| (c, r)))
        .collect())
}

/// How this server gets prices.
#[utoipa::path(
    get,
    path = "/api/v1/market-data",
    tag = "market data",
    responses((status = 200, description = "Providers and schedule", body = MarketDataInfo)),
    security(("session" = []))
)]
pub async fn info(State(state): State<AppState>, _user: CurrentUser) -> Json<MarketDataInfo> {
    let m = &state.market;
    Json(MarketDataInfo {
        providers: m
            .registry
            .providers()
            .iter()
            .map(|p| ProviderInfo {
                id: p.id().into(),
                name: p.name().into(),
            })
            .collect(),
        interval_minutes: m
            .config
            .interval
            .filter(|_| m.enabled())
            .map(|d| u32::try_from(d.as_secs() / 60).unwrap_or(u32::MAX)),
        fx_rates: m.ecb.is_some(),
    })
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct SearchQuery {
    /// ISIN, ticker or name.
    q: String,
}

/// Look up instruments by ISIN, ticker or name.
#[utoipa::path(
    get,
    path = "/api/v1/instruments/search",
    tag = "market data",
    params(SearchQuery),
    responses((status = 200, description = "Matches, best first", body = Vec<InstrumentHit>)),
    security(("session" = []))
)]
pub async fn search(
    State(state): State<AppState>,
    _user: CurrentUser,
    Query(query): Query<SearchQuery>,
) -> ApiResult<Json<Vec<InstrumentHit>>> {
    let q = query.q.trim();
    if q.chars().count() < 2 || q.chars().count() > 64 {
        return Err(AppError::invalid("search needs 2 to 64 characters"));
    }
    let q = if ferrofolio_quotes::looks_like_isin(&q.to_ascii_uppercase()) {
        q.to_ascii_uppercase()
    } else {
        q.to_owned()
    };
    let hits = state.market.registry.search(&q).await;
    Ok(Json(
        hits.into_iter()
            .take(15)
            .map(|h| InstrumentHit {
                name: h.name,
                isin: h.isin,
                symbol: h.symbol,
                asset_class: h.asset_class,
                exchange: h.exchange,
                source: h.source,
            })
            .collect(),
    ))
}

/// Fetch current prices for this portfolio's positions now.
#[utoipa::path(
    post,
    path = "/api/v1/portfolios/{id}/quotes/refresh",
    tag = "market data",
    params(("id" = Uuid, Path, description = "Portfolio id")),
    responses((status = 200, description = "What was refreshed", body = RefreshReport)),
    security(("session" = []))
)]
pub async fn refresh(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<RefreshReport>> {
    authorize(&state.db, id, &user, Action::EditData).await?;
    let market: Arc<Market> = state.market.clone();
    Ok(Json(
        refresh_all(&state.db, &market, Some(id), MIN_AGE, true).await,
    ))
}
