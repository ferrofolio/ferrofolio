//! Market data against mocked Börse Frankfurt, Yahoo and ECB endpoints.

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use ferrofolio_server::config::QuotesConfig;
use ferrofolio_server::maintenance::Gate;
use ferrofolio_server::market::{Market, refresh_scheduled};
use ferrofolio_server::{Config, app, db};

mod stored;

const WORLD: &str = "IE00BK5BQT80";
const APPLE: &str = "US0378331005";
const UNKNOWN: &str = "DE000BASF111";
/// Börse Frankfurt fails for these. They are more than it takes to pause it,
/// and sort before the others.
const BROKEN: [&str; 6] = [
    "BR0000000006",
    "BR0000000014",
    "BR0000000022",
    "BR0000000030",
    "BR0000000048",
    "BR0000000055",
];

type Params = Query<HashMap<String, String>>;

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

async fn bf_price(Query(q): Params) -> impl IntoResponse {
    if q.get("isin").is_some_and(|i| BROKEN.contains(&i.as_str())) {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    if q.get("isin").map(String::as_str) == Some(WORLD) && q.get("mic").map(String::as_str) == Some("XETR") {
        let ts = chrono::Utc::now().to_rfc3339();
        Json(
            json!({"isin": WORLD, "lastPrice": 125.4, "timestampLastPrice": ts, "dayHigh": 126.0,
                    "dayLow": 124.0, "tradedInPercent": false, "currency": {"originalValue": "EUR"}}),
        )
        .into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

async fn bf_symbols() -> impl IntoResponse {
    Json(
        json!({"name": WORLD, "exchange": "XETR", "description": "Vanguard FTSE All-World", "currency_code": "EUR"}),
    )
}

async fn bf_history(Query(q): Params) -> impl IntoResponse {
    if q.get("symbol").map(String::as_str) == Some(&format!("XETR:{WORLD}")) {
        let t = now();
        let from: i64 = q["from"].parse().unwrap();
        Json(
            json!({"s": "ok", "t": [from, t - 2 * 86_400, t - 86_400], "o": [80.0, 120.0, 121.0],
                    "h": [80.0, 121.0, 122.0], "l": [80.0, 119.0, 120.0], "c": [80.0, 120.5, 121.5],
                    "v": [1000.0, 1000.0, null]}),
        )
    } else {
        Json(json!({"s": "no_data"}))
    }
}

async fn bf_search(Query(q): Params) -> impl IntoResponse {
    let all = json!([{"symbol": "XETR:DE0007164600", "description": "SAP SE", "exchange": "Xetra", "type": "Aktie"},
                     {"symbol": "XETR:DAX", "description": "DAX", "exchange": "Xetra", "type": "Index"}]);
    Json(if q.get("query").is_some_and(|s| s.contains("SAP")) {
        all
    } else {
        json!([])
    })
}

async fn yahoo_search(Query(q): Params) -> impl IntoResponse {
    let quotes = match q.get("q").map(String::as_str) {
        Some(APPLE) => {
            json!([{"symbol": "AAPL", "quoteType": "EQUITY", "longname": "Apple Inc.", "exchDisp": "NASDAQ"}])
        }
        Some("SAP") => {
            json!([{"symbol": "SAP.DE", "quoteType": "EQUITY", "longname": "SAP SE", "exchDisp": "XETRA"}])
        }
        _ => json!([]),
    };
    Json(json!({"quotes": quotes}))
}

async fn yahoo_chart(Path(symbol): Path<String>) -> impl IntoResponse {
    if symbol != "AAPL" {
        return (StatusCode::NOT_FOUND, Json(json!({"chart": {"result": null}}))).into_response();
    }
    let t = now();
    Json(json!({"chart": {"result": [{
        "meta": {"currency": "USD", "symbol": "AAPL", "regularMarketPrice": 250.0, "regularMarketTime": t},
        "timestamp": [t - 86_400, t],
        "indicators": {"quote": [{"open": [245.0, 248.0], "high": [251.0, 252.0], "low": [244.0, 247.0],
                                  "close": [248.0, 250.0], "volume": [100.0, 200.0]}]}
    }], "error": null}}))
    .into_response()
}

async fn ecb() -> impl IntoResponse {
    let day = chrono::Utc::now().date_naive();
    (
        [(header::CONTENT_TYPE, "text/xml")],
        format!(
            "<Envelope><Cube><Cube time='{day}'><Cube currency='USD' rate='1.25'/></Cube></Cube></Envelope>"
        ),
    )
}

use axum::Json;

/// Starts the mock and returns its base URL.
async fn mock() -> String {
    let app = Router::new()
        .route("/bf/data/price_information/single", get(bf_price))
        .route("/bf/tradingview/symbols", get(bf_symbols))
        .route("/bf/tradingview/history", get(bf_history))
        .route("/bf/tradingview/search", get(bf_search))
        .route("/y/v1/finance/search", get(yahoo_search))
        .route("/y/v8/finance/chart/{symbol}", get(yahoo_chart))
        .route("/ecb/eurofxref-daily.xml", get(ecb))
        .route("/ecb/eurofxref-hist-90d.xml", get(ecb));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

struct Server {
    app: Router,
    db: sqlx::SqlitePool,
    market: Market,
    quotes: QuotesConfig,
    dir: std::path::PathBuf,
    token: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Server {
    async fn new() -> Self {
        let base = mock().await;
        let dir = std::env::temp_dir().join(format!("ferrofolio-market-{}", uuid::Uuid::now_v7()));
        let vars: HashMap<String, String> = [
            ("DATA_DIR", dir.to_string_lossy().into_owned()),
            ("QUOTES_BOERSE_FRANKFURT_URL", format!("{base}/bf")),
            ("QUOTES_YAHOO_URL", format!("{base}/y")),
            ("FX_ECB_URL", format!("{base}/ecb")),
            ("QUOTES_HISTORY_DAYS", "30".into()),
        ]
        .into_iter()
        .map(|(k, v)| (format!("FERROFOLIO_{k}"), v))
        .collect();
        let config = Config::from_lookup(|k| vars.get(k).cloned()).unwrap();
        let pool = db::connect(&config).await.unwrap();
        let quotes = config.quotes.clone();
        let market = Market::new(&quotes).unwrap();
        let mut s = Server {
            app: app::router(config, pool.clone()).unwrap(),
            db: pool,
            market,
            quotes,
            dir,
            token: String::new(),
        };
        let res = s
            .call(
                Method::POST,
                "/api/v1/auth/signup",
                Some(json!({"username": "alice", "password": "correct horse battery"})),
            )
            .await;
        s.token = res.1["token"].as_str().unwrap().to_owned();
        s
    }

    async fn call(&self, method: Method, uri: &str, body: Option<Value>) -> (u16, Value) {
        let mut req = Request::builder().method(method).uri(uri);
        if !self.token.is_empty() {
            req = req.header(header::AUTHORIZATION, format!("Bearer {}", self.token));
        }
        let body = match body {
            Some(v) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let res = self.app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        let status = res.status().as_u16();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, value)
    }
}

#[tokio::test]
async fn prices_come_from_providers_with_fallback_fx_and_manual_mode() {
    let s = Server::new().await;
    let (_, p) = s
        .call(Method::POST, "/api/v1/portfolios", Some(json!({"name": "Mine"})))
        .await;
    let base = format!("/api/v1/portfolios/{}", p["id"].as_str().unwrap());
    let (_, depot) = s
        .call(
            Method::POST,
            &format!("{base}/accounts"),
            Some(json!({"name": "Depot", "kind": "brokerage"})),
        )
        .await;
    let holdings = format!("{base}/accounts/{}/holdings", depot["id"].as_str().unwrap());

    // Börse Frankfurt knows the ETF.
    let (status, world) = s
        .call(
            Method::POST,
            &holdings,
            Some(json!({"name": "All-World", "isin": WORLD, "asset_class": "etf", "quantity": "10", "cost_basis": "1000"})),
        )
        .await;
    assert_eq!(status, 201, "{world}");
    assert_eq!(world["price"]["amount"], "125.4");
    assert_eq!(world["price_source"], "boerse_frankfurt");
    assert_eq!(world["price_mode"], "auto");
    assert_eq!(world["value"]["amount"], "1254");
    assert_eq!(world["price_stale"], false);
    assert!(world["price_time"].is_string());

    // Not at Börse Frankfurt: Yahoo answers in USD, converted with the ECB rate.
    let (status, apple) = s
        .call(
            Method::POST,
            &holdings,
            Some(json!({"name": "Apple", "isin": APPLE, "asset_class": "stock", "quantity": "2"})),
        )
        .await;
    assert_eq!(status, 201, "{apple}");
    assert_eq!(apple["price_source"], "yahoo");
    assert_eq!(apple["price"]["amount"], "200");
    assert_eq!(apple["price"]["currency"], "EUR");
    assert_eq!(apple["quoted_price"]["amount"], "250");
    assert_eq!(apple["quoted_price"]["currency"], "USD");
    assert_eq!(apple["value_base"]["amount"], "400");
    assert_eq!(apple["value_base"]["currency"], "EUR");

    // A USD account: the value stays in USD, the base value is in EUR so
    // positions can be ranked across currencies.
    let (status, usd) = s
        .call(
            Method::POST,
            &format!("{base}/accounts"),
            Some(json!({"name": "US-Depot", "kind": "brokerage", "currency": "USD"})),
        )
        .await;
    assert_eq!(status, 201, "{usd}");
    let (status, gold) = s
        .call(
            Method::POST,
            &format!("{base}/accounts/{}/holdings", usd["id"].as_str().unwrap()),
            Some(
                json!({"name": "Gold", "asset_class": "commodity", "quantity": "1", "price": "1000",
                        "cost_basis": "500", "price_mode": "manual"}),
            ),
        )
        .await;
    assert_eq!(status, 201, "{gold}");
    assert_eq!(gold["value"]["amount"], "1000");
    assert_eq!(gold["value"]["currency"], "USD");
    assert_eq!(gold["value_base"]["amount"], "800");
    assert_eq!(gold["value_base"]["currency"], "EUR");
    assert_eq!(gold["cost_base"], json!({"amount": "400", "currency": "EUR"}));

    // Without a price only the cost is known, and converted just the same.
    let (status, silver) = s
        .call(
            Method::POST,
            &format!("{base}/accounts/{}/holdings", usd["id"].as_str().unwrap()),
            Some(
                json!({"name": "Silver", "asset_class": "commodity", "quantity": "1", "cost_basis": "0.02"}),
            ),
        )
        .await;
    assert_eq!(status, 201, "{silver}");
    assert!(silver["value_base"].is_null(), "{silver}");
    assert_eq!(silver["cost_base"], json!({"amount": "0.02", "currency": "EUR"}));

    // Nobody knows this one: no price, and the refresh says why.
    let (status, unknown) = s
        .call(
            Method::POST,
            &holdings,
            Some(json!({"name": "BASF", "isin": UNKNOWN, "asset_class": "stock", "quantity": "1"})),
        )
        .await;
    assert_eq!(status, 201);
    assert!(unknown["price"].is_null());
    let (status, report) = s
        .call(Method::POST, &format!("{base}/quotes/refresh"), None)
        .await;
    assert_eq!(status, 200, "{report}");
    assert_eq!(report["skipped"], 2, "{report}");
    assert_eq!(report["updated"], 0);
    assert_eq!(report["failed"][0]["isin"], UNKNOWN);
    assert_eq!(report["failed"][0]["error"], "no provider knows this instrument");

    // Manual mode ignores market data; back to auto, the quote wins again.
    let world_url = format!("{base}/holdings/{}", world["id"].as_str().unwrap());
    let (_, manual) = s
        .call(
            Method::PATCH,
            &world_url,
            Some(json!({"price_mode": "manual", "price": "130"})),
        )
        .await;
    assert_eq!(manual["price"]["amount"], "130");
    assert_eq!(manual["price_source"], "manual");
    let (_, auto) = s
        .call(Method::PATCH, &world_url, Some(json!({"price_mode": "auto"})))
        .await;
    assert_eq!(auto["price"]["amount"], "125.4");

    // The summary uses the market prices: 1254 + 400.
    let (_, summary) = s.call(Method::GET, &format!("{base}/summary"), None).await;
    assert_eq!(summary["investments"][0]["amount"], "1654");

    // Search merges providers and drops what cannot be held.
    let (status, hits) = s
        .call(Method::GET, "/api/v1/instruments/search?q=SAP", None)
        .await;
    assert_eq!(status, 200, "{hits}");
    let hits = hits.as_array().unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0]["isin"], "DE0007164600");
    assert_eq!(hits[0]["asset_class"], "stock");
    assert_eq!(hits[1]["symbol"], "SAP.DE");
    let (status, _) = s.call(Method::GET, "/api/v1/instruments/search?q=S", None).await;
    assert_eq!(status, 422);

    let (_, info) = s.call(Method::GET, "/api/v1/market-data", None).await;
    assert_eq!(info["providers"][0]["id"], "boerse_frankfurt");
    assert_eq!(info["providers"][1]["name"], "Yahoo Finance");
    assert_eq!(info["interval_minutes"], 240);
    assert_eq!(info["fx_rates"], true);
    stored::assert_uniform(&s.db, &["quotes", "quote_sync_state", "fx_rates"]).await;
}

#[tokio::test]
async fn prices_reach_back_to_the_first_trade() {
    let s = Server::new().await;
    let (_, p) = s
        .call(Method::POST, "/api/v1/portfolios", Some(json!({"name": "Mine"})))
        .await;
    let base = format!("/api/v1/portfolios/{}", p["id"].as_str().unwrap());
    let (_, depot) = s
        .call(
            Method::POST,
            &format!("{base}/accounts"),
            Some(json!({"name": "Depot", "kind": "brokerage"})),
        )
        .await;
    let (_, world) = s
        .call(
            Method::POST,
            &format!("{base}/accounts/{}/holdings", depot["id"].as_str().unwrap()),
            Some(json!({"name": "All-World", "isin": WORLD, "asset_class": "etf", "quantity": "0"})),
        )
        .await;
    let holding = format!("{base}/holdings/{}", world["id"].as_str().unwrap());
    // The same security elsewhere, without trades.
    let (_, other) = s
        .call(
            Method::POST,
            &format!("{base}/accounts"),
            Some(json!({"name": "Depot 2", "kind": "brokerage"})),
        )
        .await;
    let other = format!("{base}/accounts/{}", other["id"].as_str().unwrap());
    s.call(
        Method::POST,
        &format!("{other}/holdings"),
        Some(json!({"name": "All-World", "isin": WORLD, "asset_class": "etf", "quantity": "5"})),
    )
    .await;
    let day = |ago: i64| {
        (chrono::Utc::now().date_naive() - chrono::Duration::days(ago))
            .format("%Y-%m-%d")
            .to_string()
    };
    let first = async |of: &str| {
        let (_, h) = s.call(Method::GET, &format!("{of}/history"), None).await;
        h["points"][0]["day"].as_str().unwrap().to_owned()
    };
    let buy = async |ago: i64| {
        let (status, t) = s
            .call(
                Method::POST,
                &format!("{holding}/transactions"),
                Some(json!({"kind": "buy", "day": day(ago), "quantity": "1", "price": "80"})),
            )
            .await;
        assert_eq!(status, 201, "{t}");
    };
    let refresh = async || {
        let (_, report) = s
            .call(Method::POST, &format!("{base}/quotes/refresh"), None)
            .await;
        (report["updated"].clone(), report["skipped"].clone())
    };
    assert_eq!(first(&holding).await, day(30), "the configured days");

    buy(10).await;
    assert_eq!(refresh().await, (json!(0), json!(1)), "covered already");

    buy(800).await;
    assert_eq!(refresh().await, (json!(1), json!(0)));
    assert_eq!(first(&holding).await, day(800));
    assert_eq!(first(&other).await, day(30), "nobody knows about it before");
    assert_eq!(refresh().await, (json!(0), json!(1)), "loaded once");

    // Not further back than the ten years the setting allows.
    buy(5000).await;
    assert_eq!(refresh().await, (json!(1), json!(0)));
    assert_eq!(first(&holding).await, day(3660));
    assert_eq!(refresh().await, (json!(0), json!(1)));
}

#[tokio::test]
async fn a_portfolio_in_another_currency_gets_rates_without_foreign_accounts() {
    let s = Server::new().await;
    let (_, p) = s
        .call(
            Method::POST,
            "/api/v1/portfolios",
            Some(json!({"name": "Mine", "base_currency": "USD"})),
        )
        .await;
    let base = format!("/api/v1/portfolios/{}", p["id"].as_str().unwrap());
    let (_, cash) = s
        .call(
            Method::POST,
            &format!("{base}/accounts"),
            Some(json!({"name": "Giro", "kind": "checking", "currency": "EUR"})),
        )
        .await;
    let balances = format!("{base}/accounts/{}/balances", cash["id"].as_str().unwrap());
    s.call(Method::POST, &balances, Some(json!({"amount": "100"})))
        .await;

    s.call(Method::POST, &format!("{base}/quotes/refresh"), None)
        .await;

    let (_, history) = s.call(Method::GET, &format!("{base}/history"), None).await;
    assert_eq!(history["currency"], "USD");
    assert_eq!(history["points"][0]["value"], "125", "{history}");
}

/// Adds `isin` to a new depot, then pretends that its last `errors`
/// refreshes failed, the latest of them `hours` ago.
async fn failing(s: &Server, isin: &str, errors: i64, hours: i64) {
    let (_, p) = s
        .call(Method::POST, "/api/v1/portfolios", Some(json!({"name": "Mine"})))
        .await;
    let base = format!("/api/v1/portfolios/{}", p["id"].as_str().unwrap());
    let (_, depot) = s
        .call(
            Method::POST,
            &format!("{base}/accounts"),
            Some(json!({"name": "Depot", "kind": "brokerage"})),
        )
        .await;
    s.call(
        Method::POST,
        &format!("{base}/accounts/{}/holdings", depot["id"].as_str().unwrap()),
        Some(json!({"name": "X", "isin": isin, "asset_class": "etf", "quantity": "1"})),
    )
    .await;
    let ago = |hours| {
        (chrono::Utc::now() - chrono::Duration::hours(hours))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    };
    sqlx::query("UPDATE quote_sync_state SET errors = ?, last_attempt = ?, last_success = ?")
        .bind(errors)
        .bind(ago(hours))
        .bind(ago(hours + 100))
        .execute(&s.db)
        .await
        .unwrap();
}

async fn scheduled(s: &Server) -> (u32, usize) {
    let report = refresh_scheduled(&s.db, &s.market, &Gate::default()).await;
    (report.updated, report.failed.len())
}

#[tokio::test]
async fn the_schedule_retries_an_instrument_that_kept_failing_once_a_day() {
    let s = Server::new().await;
    failing(&s, WORLD, 10, 22).await;
    assert_eq!(scheduled(&s).await, (0, 0), "tried less than a day ago");

    failing(&s, WORLD, 10, 24).await;
    assert_eq!(scheduled(&s).await, (1, 0));
    let errors: i64 = sqlx::query_scalar("SELECT errors FROM quote_sync_state")
        .fetch_one(&s.db)
        .await
        .unwrap();
    assert_eq!(errors, 0, "back on the normal schedule");
}

#[tokio::test]
async fn an_instrument_nobody_knows_is_asked_for_once_a_day() {
    let s = Server::new().await;
    failing(&s, UNKNOWN, 10, 24).await;
    assert_eq!(scheduled(&s).await, (0, 1));
    assert_eq!(scheduled(&s).await, (0, 0), "not again the same day");
}

#[tokio::test]
async fn an_instrument_that_missed_its_turn_comes_first_the_next_day() {
    let mut s = Server::new().await;
    for isin in [WORLD].iter().chain(&BROKEN) {
        failing(&s, isin, 10, 24).await;
    }
    assert_eq!(
        scheduled(&s).await,
        (0, 7),
        "the provider is paused before its turn"
    );

    sqlx::query(
        "UPDATE quote_sync_state SET last_attempt = strftime('%Y-%m-%dT%H:%M:%fZ', last_attempt, '-1 day')",
    )
    .execute(&s.db)
    .await
    .unwrap();
    s.market = Market::new(&s.quotes).unwrap();
    assert_eq!(scheduled(&s).await, (1, 6));
}

#[tokio::test]
async fn a_restore_does_not_wait_for_the_whole_schedule() {
    let s = Server::new().await;
    failing(&s, WORLD, 0, 24).await;
    let gate = Gate::default();
    let soon = || tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let first = gate.close(soon()).await.unwrap();
    let mut schedule = std::pin::pin!(refresh_scheduled(&s.db, &s.market, &gate));
    let mut restore = std::pin::pin!(gate.close(soon()));
    // Both wait, the schedule in front.
    assert!(still_waits(schedule.as_mut()).await);
    assert!(still_waits(restore.as_mut()).await);
    drop(first);
    let closed = tokio::select! {
        _ = &mut schedule => panic!("the schedule ran to its end first"),
        closed = &mut restore => closed.unwrap(),
    };
    drop(closed);
    assert_eq!(schedule.await.updated, 1);
}

/// Polls once and says whether it is still waiting.
async fn still_waits<F: Future>(mut future: std::pin::Pin<&mut F>) -> bool {
    std::future::poll_fn(|cx| std::task::Poll::Ready(future.as_mut().poll(cx).is_pending())).await
}
