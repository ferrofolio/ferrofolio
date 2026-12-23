//! Public demo mode (`FERROFOLIO_DEMO=true`): a shared demo account with a
//! sample household, reset from time to time so every visitor starts from
//! the same state.
//!
//! The sample data goes through the regular HTTP API in-process, so the demo
//! always exercises the same validation and storage code as real clients.

use anyhow::{Context, bail};
use axum::body::Body;
use axum::http::{Method, Request, header};
use chrono::{Datelike, Months, NaiveDate, Utc};
use ferrofolio_types::SignupMode;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::app::{AppState, router_with};

pub const USERNAME: &str = "demo";
pub const PASSWORD: &str = "ferrofolio-demo";

/// Seeds the demo data unless the demo account exists already.
pub async fn ensure_seeded(state: &AppState) -> anyhow::Result<()> {
    let exists: Option<(String,)> = sqlx::query_as("SELECT id FROM users WHERE username = ?")
        .bind(USERNAME)
        .fetch_optional(&state.db)
        .await?;
    if exists.is_some() {
        return Ok(());
    }
    seed(state).await
}

/// Deletes all users, portfolios and invitations and seeds the demo again.
/// Market data (instruments, quotes, FX rates) is kept as a cache.
pub async fn reset(state: &AppState) -> anyhow::Result<()> {
    let mut tx = state.db.begin().await?;
    // Portfolios first: their members restrict deleting users.
    for statement in [
        "DELETE FROM portfolios",
        "DELETE FROM invitations",
        "DELETE FROM users",
    ] {
        sqlx::query(statement)
            .execute(&mut *tx)
            .await
            .with_context(|| format!("demo reset: {statement}"))?;
    }
    tx.commit().await?;
    seed(state).await
}

/// The reset a demo server runs before it starts serving. Refuses to touch a
/// database that holds accounts other than the demo one: a reset deletes
/// every account, and a demo can never create others itself, so such a
/// database is not a demo's own (e.g. an inherited `FERROFOLIO_DATABASE_URL`).
pub async fn reset_at_start(state: &AppState) -> anyhow::Result<()> {
    let (others,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users WHERE username <> ?")
        .bind(USERNAME)
        .fetch_one(&state.db)
        .await?;
    if others > 0 {
        bail!(
            "demo mode would delete {others} other account(s) in this database; \
             give the demo its own database (FERROFOLIO_DATA_DIR or FERROFOLIO_DATABASE_URL)"
        );
    }
    reset(state).await
}

/// Resets the demo data every `FERROFOLIO_DEMO_RESET`.
pub fn spawn_resets(state: AppState) {
    let Some(every) = state.config.demo_reset else {
        return;
    };
    tokio::spawn(async move {
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        loop {
            tick.tick().await;
            match reset(&state).await {
                Ok(()) => tracing::info!("demo data reset"),
                Err(e) => tracing::error!(error = %format!("{e:#}"), "demo reset failed"),
            }
        }
    });
}

/// Seeds the demo into an empty database and records the API responses the
/// web UI needs, for a static, read-only demo (`ferrofolio demo-snapshot`).
///
/// The result maps `"GET <path>"` to `{ "status", "body" }`; `"login"` holds
/// the answer to a demo login.
pub async fn snapshot(state: &AppState) -> anyhow::Result<Value> {
    ensure_seeded(state).await?;
    let mut s = Seeder {
        app: router_with(state.clone()),
        token: None,
    };
    let login = s
        .post(
            "/api/v1/auth/login",
            json!({ "username": USERNAME, "password": PASSWORD }),
        )
        .await?;
    s.token = Some(
        login["token"]
            .as_str()
            .context("login returned no token")?
            .to_owned(),
    );

    let mut responses = serde_json::Map::new();
    let mut record = async |path: String| -> anyhow::Result<Value> {
        let (status, body) = s.get(&path).await?;
        responses.insert(format!("GET {path}"), json!({ "status": status, "body": body }));
        Ok(body)
    };

    let mut system = record("/api/v1/system".into()).await?;
    system["demo"]["reset_minutes"] = Value::Null;
    system["demo"]["read_only"] = json!(true);
    for path in [
        "/api/v1/auth/me",
        "/api/v1/auth/credentials",
        "/api/v1/admin/invitations",
        "/api/v1/market-data",
    ] {
        record(path.into()).await?;
    }
    let portfolios = record("/api/v1/portfolios".into()).await?;
    for p in portfolios.as_array().into_iter().flatten() {
        let base = format!("/api/v1/portfolios/{}", p["id"].as_str().unwrap_or_default());
        for sub in [
            "",
            "/members",
            "/summary",
            "/reserves",
            "/savings-plans",
            "/history",
            "/performance",
            "/performance?range=1m",
            "/performance?range=ytd",
            "/performance?range=1y",
            "/performance?range=3y",
            "/performance?range=max",
        ] {
            record(format!("{base}{sub}")).await?;
        }
        let holdings = record(format!("{base}/holdings")).await?;
        for h in holdings.as_array().into_iter().flatten() {
            let holding = format!("{base}/holdings/{}", h["id"].as_str().unwrap_or_default());
            record(format!("{holding}/history")).await?;
            record(format!("{holding}/transactions")).await?;
        }
        let accounts = record(format!("{base}/accounts")).await?;
        for a in accounts.as_array().into_iter().flatten() {
            let account = format!("{base}/accounts/{}", a["id"].as_str().unwrap_or_default());
            record(account.clone()).await?;
            record(format!("{account}/balances")).await?;
            record(format!("{account}/history")).await?;
            record(format!("{account}/bookings")).await?;
            record(format!("{account}/interest")).await?;
            if a["kind"] == "brokerage" {
                let id = a["id"].as_str().unwrap_or_default();
                for range in ["1m", "ytd", "1y", "3y", "max"] {
                    record(format!("{base}/performance?range={range}&accounts={id}")).await?;
                }
            }
        }
    }
    responses.insert(
        "GET /api/v1/system".into(),
        json!({ "status": 200, "body": system }),
    );

    let mut login = login;
    // The real token belongs to a throwaway database; the demo Worker keeps
    // its own cookie instead.
    login["token"] = json!("demo");
    Ok(json!({
        "generated_at": Utc::now(),
        "login": login,
        "responses": responses,
    }))
}

/// In-process API client for seeding.
struct Seeder {
    app: axum::Router,
    token: Option<String>,
}

impl Seeder {
    async fn send(&self, method: Method, uri: &str, body: Value) -> anyhow::Result<Value> {
        let mut req = Request::builder()
            .method(method.clone())
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(t) = &self.token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        let res = self
            .app
            .clone()
            .oneshot(req.body(Body::from(body.to_string()))?)
            .await?;
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await?;
        if !status.is_success() {
            bail!(
                "{method} {uri} answered {status}: {}",
                String::from_utf8_lossy(&bytes)
            );
        }
        Ok(if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        })
    }

    /// GET that also returns error answers, as the web UI would see them.
    async fn get(&self, uri: &str) -> anyhow::Result<(u16, Value)> {
        let mut req = Request::get(uri);
        if let Some(t) = &self.token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        let res = self.app.clone().oneshot(req.body(Body::empty())?).await?;
        let status = res.status().as_u16();
        let bytes = axum::body::to_bytes(res.into_body(), 4 << 20).await?;
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, body))
    }

    async fn post(&self, uri: &str, body: Value) -> anyhow::Result<Value> {
        self.send(Method::POST, uri, body).await
    }

    async fn id(&self, uri: &str, body: Value) -> anyhow::Result<String> {
        let res = self.post(uri, body).await?;
        res["id"]
            .as_str()
            .map(str::to_owned)
            .with_context(|| format!("POST {uri} returned no id"))
    }
}

async fn seed(state: &AppState) -> anyhow::Result<()> {
    // Sign-up is closed in demo mode; the seeder alone may create the account.
    let mut config = (*state.config).clone();
    config.signup = SignupMode::Open;
    config.admin_users.clear();
    let seeding_state = AppState {
        config: std::sync::Arc::new(config),
        ..state.clone()
    };
    let mut s = Seeder {
        app: router_with(seeding_state),
        token: None,
    };

    let signup = s
        .post(
            "/api/v1/auth/signup",
            json!({ "username": USERNAME, "password": PASSWORD }),
        )
        .await?;
    s.token = Some(
        signup["token"]
            .as_str()
            .context("sign-up returned no token")?
            .to_owned(),
    );

    let pid = s
        .id("/api/v1/portfolios", json!({ "name": "Haushalt (Demo)" }))
        .await?;
    let base = format!("/api/v1/portfolios/{pid}");

    // Reserves: what the money is for.
    let reserves = format!("{base}/reserves");
    let notgroschen = s
        .id(
            &reserves,
            json!({ "name": "Notgroschen", "kind": "emergency",
                    "target": { "amount": "15000", "currency": "EUR" } }),
        )
        .await?;
    let urlaub = s
        .id(
            &reserves,
            json!({ "name": "Urlaub & Anschaffungen", "kind": "instant_access",
                    "target": { "amount": "5000", "currency": "EUR" } }),
        )
        .await?;
    let auto = s
        .id(
            &reserves,
            json!({ "name": "Neues Auto", "kind": "fixed_term",
                    "target": { "amount": "20000", "currency": "EUR" } }),
        )
        .await?;
    let laufend = s
        .id(
            &reserves,
            json!({ "name": "Laufende Kosten", "kind": "cashflow" }),
        )
        .await?;

    let accounts = format!("{base}/accounts");
    let today = Utc::now().date_naive();
    let giro = s
        .id(
            &accounts,
            json!({ "name": "Girokonto", "kind": "checking", "institution": "Demo Bank",
                    "iban": "DE89 3704 0044 0532 0130 00" }),
        )
        .await?;
    balances(
        &s,
        &base,
        &giro,
        today,
        &[
            "2610.40", "2955.10", "3020.75", "2730.20", "3180.90", "2890.33", "3050.12", "2840.12",
            "3120.55", "2655.80", "3410.27", "2980.64", "3245.18",
        ],
    )
    .await?;
    let tagesgeld = s
        .id(
            &accounts,
            json!({
                "name": "Tagesgeld",
                "kind": "savings",
                "institution": "Demo Direktbank",
                "interest": { "rate": "2.75", "interval": "monthly" }
            }),
        )
        .await?;
    let tagesgeld_balances = [
        "13100", "13550", "13980", "14420", "14900", "15350", "15780", "16200", "16750", "17280", "17820",
        "18240", "18615.42",
    ];
    balances(&s, &base, &tagesgeld, today, &tagesgeld_balances).await?;
    // A month of interest at 2.75 % on each month's balance, credited at
    // the end of the month, with the flat-rate tax over the allowance.
    for (i, balance) in tagesgeld_balances[..12].iter().enumerate() {
        let months_back = (11 - i) as u32;
        let Some(day) = today
            .checked_sub_months(Months::new(months_back))
            .and_then(|d| d.with_day(1))
            .and_then(|d| d.pred_opt())
        else {
            continue;
        };
        let balance: f64 = balance.parse().unwrap_or_default();
        let gross = (balance * 0.0275 / 12.0 * 100.0).round() / 100.0;
        let taxes = if i >= 8 {
            (gross * 0.26375 * 100.0).round() / 100.0
        } else {
            0.0
        };
        let mut booking = json!({
            "kind": "interest",
            "day": day,
            "amount": format!("{gross:.2}"),
        });
        if taxes > 0.0 {
            booking["taxes"] = json!(format!("{taxes:.2}"));
        }
        s.post(&format!("{base}/accounts/{tagesgeld}/bookings"), booking)
            .await?;
    }
    let festgeld = s
        .id(
            &accounts,
            json!({ "name": "Festgeld 12 Monate", "kind": "fixed_term", "institution": "Demo Direktbank" }),
        )
        .await?;
    balances(&s, &base, &festgeld, today, &["10000"; 13]).await?;
    let karte = s
        .id(
            &accounts,
            json!({ "name": "Kreditkarte", "kind": "credit_card", "institution": "Demo Bank" }),
        )
        .await?;
    balances(
        &s,
        &base,
        &karte,
        today,
        &[
            "-280.15", "-455.60", "-198.30", "-512.45", "-366.20", "-301.80", "-430.55", "-312.40",
            "-528.10", "-205.99", "-640.00", "-389.75", "-420.37",
        ],
    )
    .await?;
    let bargeld = s
        .id(&accounts, json!({ "name": "Bargeld", "kind": "cash" }))
        .await?;
    balances(&s, &base, &bargeld, today, &["150", "210", "180"]).await?;
    let depot = s
        .id(
            &accounts,
            json!({ "name": "Depot Broker", "kind": "brokerage", "institution": "Demo Broker" }),
        )
        .await?;
    let second_depot = s
        .id(
            &accounts,
            json!({ "name": "Depot Hausbank", "kind": "brokerage", "institution": "Demo Bank" }),
        )
        .await?;

    // Which reserve each account's money belongs to.
    let allocate = |account: &str, body: Value| {
        let uri = format!("{base}/accounts/{account}/allocations");
        let s = &s;
        async move { s.send(Method::PUT, &uri, body).await }
    };
    allocate(
        &tagesgeld,
        json!([
            { "reserve_id": notgroschen, "allocation": { "type": "fixed", "value": "15000" } },
            { "reserve_id": urlaub, "allocation": { "type": "remainder" } }
        ]),
    )
    .await?;
    allocate(
        &festgeld,
        json!([{ "reserve_id": auto, "allocation": { "type": "remainder" } }]),
    )
    .await?;
    allocate(
        &giro,
        json!([{ "reserve_id": laufend, "allocation": { "type": "remainder" } }]),
    )
    .await?;

    // Positions. The prices are fallbacks: with market data on, the latest
    // quotes replace them.
    // A week old, so market quotes win as soon as there are any.
    let price_date = today
        .checked_sub_days(chrono::Days::new(7))
        .unwrap_or(today)
        .to_string();
    let holding = |depot: &str, body: Value| {
        let uri = format!("{base}/accounts/{depot}/holdings");
        let mut body = body;
        body["price_as_of"] = json!(price_date);
        let s = &s;
        async move { s.id(&uri, body).await }
    };
    // Positions start empty; their transactions below build them up.
    let msci_world = json!({ "name": "iShares Core MSCI World", "isin": "IE00B4L5Y983",
        "asset_class": "etf", "quantity": "0", "price": "130" });
    let apple_share = json!({ "name": "Apple", "isin": "US0378331005", "asset_class": "stock",
        "quantity": "0", "price": "315" });
    let world = holding(&depot, msci_world.clone()).await?;
    let em = holding(
        &depot,
        json!({ "name": "iShares Core MSCI EM IMI", "isin": "IE00BKM4GZ66",
        "asset_class": "etf", "quantity": "0", "price": "44.50" }),
    )
    .await?;
    let allianz = holding(
        &depot,
        json!({ "name": "Allianz", "isin": "DE0008404005", "asset_class": "stock",
        "quantity": "0", "price": "460" }),
    )
    .await?;
    let apple = holding(&depot, apple_share.clone()).await?;
    let btc = holding(
        &depot,
        json!({ "name": "Bitcoin", "symbol": "BTC-EUR", "asset_class": "crypto",
        "quantity": "0", "price": "43000" }),
    )
    .await?;
    // Two of them are in the second depot too.
    let bank_world = holding(&second_depot, msci_world).await?;
    let bank_apple = holding(&second_depot, apple_share).await?;

    // Buys and sells use the market close of their day when there are
    // quotes, so the charts tell the truth; the prices given are fallbacks.
    let trade = |holding: &str, months_back: u32, body: Value| {
        let uri = format!("{base}/holdings/{holding}/transactions");
        let history = format!("{base}/holdings/{holding}/history");
        let day = today
            .checked_sub_months(Months::new(months_back))
            .unwrap_or(today);
        let s = &s;
        async move {
            let mut body = body;
            body["day"] = json!(day);
            if body["kind"] != "dividend"
                && let Some(price) = market_price(s, &history, day).await?
            {
                match body["amount"].as_str().and_then(|a| a.parse::<f64>().ok()) {
                    // A savings plan run: fixed amount, the units follow and
                    // the server derives the exact unit price.
                    Some(amount) => {
                        body["quantity"] = json!(format!("{:.4}", amount / price));
                        body.as_object_mut().map(|o| o.remove("price"));
                    }
                    None => body["price"] = json!(format!("{price:.2}")),
                }
            }
            s.post(&uri, body).await
        }
    };
    // A lump sum a year ago, then the monthly savings plans.
    trade(
        &world,
        12,
        json!({ "kind": "buy", "quantity": "120", "price": "105", "fees": "1" }),
    )
    .await?;
    trade(
        &em,
        10,
        json!({ "kind": "buy", "quantity": "150", "price": "34", "fees": "1" }),
    )
    .await?;
    for i in 1..12u32 {
        let price = 105.0 + 25.0 * f64::from(i) / 12.0;
        trade(
            &world,
            12 - i,
            json!({ "kind": "buy", "amount": "400",
            "quantity": format!("{:.4}", 400.0 / price), "note": "Sparplan" }),
        )
        .await?;
        if i >= 3 {
            let price = 34.0 + 10.0 * f64::from(i) / 12.0;
            trade(
                &em,
                12 - i,
                json!({ "kind": "buy", "amount": "100",
                "quantity": format!("{:.4}", 100.0 / price), "note": "Sparplan" }),
            )
            .await?;
        }
    }
    trade(
        &allianz,
        11,
        json!({ "kind": "buy", "quantity": "20", "price": "310", "fees": "4.90" }),
    )
    .await?;
    trade(
        &allianz,
        7,
        json!({ "kind": "dividend", "amount": "308", "taxes": "81.23" }),
    )
    .await?;
    trade(
        &apple,
        9,
        json!({ "kind": "buy", "quantity": "20", "price": "205", "fees": "4.90" }),
    )
    .await?;
    for m in [8, 5, 2] {
        trade(
            &apple,
            m,
            json!({ "kind": "dividend", "amount": "4.40", "taxes": "1.16" }),
        )
        .await?;
    }
    trade(
        &apple,
        2,
        json!({ "kind": "sell", "quantity": "5", "price": "290", "fees": "4.90", "taxes": "52.10" }),
    )
    .await?;
    trade(
        &btc,
        8,
        json!({ "kind": "buy", "quantity": "0.08", "price": "40000", "fees": "2" }),
    )
    .await?;
    trade(
        &btc,
        4,
        json!({ "kind": "buy", "quantity": "0.02", "price": "52000", "fees": "1" }),
    )
    .await?;
    trade(
        &btc,
        1,
        json!({ "kind": "buy", "quantity": "0.02", "price": "47000", "fees": "1" }),
    )
    .await?;

    trade(
        &bank_world,
        10,
        json!({ "kind": "buy", "quantity": "40", "price": "109", "fees": "9.90" }),
    )
    .await?;
    trade(
        &bank_apple,
        6,
        json!({ "kind": "buy", "quantity": "8", "price": "240", "fees": "9.90" }),
    )
    .await?;

    let plans = format!("{base}/savings-plans");
    s.post(
        &plans,
        json!({ "account_id": depot, "holding_id": world, "amount": "400",
                "interval": "monthly", "day_of_month": 1 }),
    )
    .await?;
    s.post(
        &plans,
        json!({ "account_id": depot, "holding_id": em, "amount": "100",
                "interval": "monthly", "day_of_month": 15 }),
    )
    .await?;
    s.post(
        &plans,
        json!({ "account_id": depot, "holding_id": btc, "amount": "50",
                "interval": "biweekly" }),
    )
    .await?;
    s.post(
        &plans,
        json!({ "account_id": second_depot, "holding_id": bank_world, "amount": "50",
                "interval": "monthly", "day_of_month": 5 }),
    )
    .await?;

    tracing::info!(username = USERNAME, "demo data seeded");
    Ok(())
}

/// The last close on or before `day` from a position's price history, if
/// it comes from market quotes.
async fn market_price(s: &Seeder, history: &str, day: NaiveDate) -> anyhow::Result<Option<f64>> {
    let (status, body) = s.get(history).await?;
    if status != 200 || body["source"] != "quotes" {
        return Ok(None);
    }
    let day = day.to_string();
    Ok(body["points"]
        .as_array()
        .into_iter()
        .flatten()
        .rfind(|p| p["day"].as_str().is_some_and(|d| d <= day.as_str()))
        .and_then(|p| p["value"].as_str()?.parse().ok()))
}

/// Records month-end balances, the last one for today.
async fn balances(
    s: &Seeder,
    base: &str,
    account: &str,
    today: NaiveDate,
    amounts: &[&str],
) -> anyhow::Result<()> {
    let uri = format!("{base}/accounts/{account}/balances");
    for (i, amount) in amounts.iter().enumerate() {
        let months_back = (amounts.len() - 1 - i) as u32;
        let as_of = today
            .checked_sub_months(Months::new(months_back))
            .unwrap_or(today);
        s.post(&uri, json!({ "amount": amount, "as_of": as_of })).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, app, db};

    async fn demo_state() -> AppState {
        let vars = [
            ("FERROFOLIO_DEMO", "true"),
            ("FERROFOLIO_DATABASE_URL", "sqlite::memory:"),
            ("FERROFOLIO_QUOTES_PROVIDERS", "off"),
            ("FERROFOLIO_FX_RATES", "off"),
        ];
        let config =
            Config::from_lookup(|k| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| (*v).to_owned()))
                .unwrap();
        let pool = db::connect(&config).await.unwrap();
        app::state(config, pool).unwrap()
    }

    async fn count(state: &AppState, table: &str) -> i64 {
        let (n,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
            .fetch_one(&state.db)
            .await
            .unwrap();
        n
    }

    #[tokio::test]
    async fn seeds_once_and_resets_to_the_same_data() {
        let state = demo_state().await;
        assert_eq!(state.config.signup, SignupMode::Closed);
        ensure_seeded(&state).await.unwrap();
        ensure_seeded(&state).await.unwrap();
        assert_eq!(count(&state, "users").await, 1);
        assert_eq!(count(&state, "accounts").await, 7);
        assert_eq!(count(&state, "holdings").await, 7);
        assert_eq!(count(&state, "savings_plans").await, 4);

        sqlx::query("DELETE FROM accounts")
            .execute(&state.db)
            .await
            .unwrap();
        reset(&state).await.unwrap();
        assert_eq!(count(&state, "users").await, 1);
        assert_eq!(count(&state, "accounts").await, 7);
        assert_eq!(count(&state, "reserves").await, 4);
    }

    #[tokio::test]
    async fn snapshot_records_what_the_web_ui_loads() {
        let state = demo_state().await;
        let snap = snapshot(&state).await.unwrap();
        let responses = snap["responses"].as_object().unwrap();
        let system = &responses["GET /api/v1/system"]["body"];
        assert_eq!(system["demo"]["read_only"], true);
        assert_eq!(system["demo"]["username"], USERNAME);
        assert_eq!(responses["GET /api/v1/auth/me"]["body"]["username"], USERNAME);
        assert_eq!(snap["login"]["user"]["username"], USERNAME);
        assert_eq!(snap["login"]["token"], "demo");
        let portfolios = responses["GET /api/v1/portfolios"]["body"].as_array().unwrap();
        assert_eq!(portfolios.len(), 1);
        let pid = portfolios[0]["id"].as_str().unwrap();
        let summary = &responses[&format!("GET /api/v1/portfolios/{pid}/summary")];
        assert_eq!(summary["status"], 200);
        let holdings = &responses[&format!("GET /api/v1/portfolios/{pid}/holdings")]["body"];
        assert_eq!(holdings.as_array().unwrap().len(), 7);
        let balances = responses.keys().filter(|k| k.ends_with("/balances")).count();
        assert_eq!(balances, 7);
        let interest = responses
            .iter()
            .filter(|(k, _)| k.ends_with("/interest"))
            .find(|(_, v)| v["body"]["terms"].is_object())
            .expect("the Tagesgeld pays interest");
        assert_eq!(interest.1["body"]["terms"]["rate"], "2.75");
        assert!(interest.1["body"]["effective_rate"].is_string(), "{}", interest.1);
        // And the charts: net worth, 7 account and 7 position histories.
        let performance = &responses[&format!("GET /api/v1/portfolios/{pid}/performance?range=max")];
        assert_eq!(performance["status"], 200);
        assert!(
            performance["body"]["total"]["ttwror"].is_string(),
            "{performance}"
        );
        let histories = responses.keys().filter(|k| k.ends_with("/history")).count();
        assert_eq!(histories, 15);
        // The depot page can show each of the two depots alone.
        let accounts = &responses[&format!("GET /api/v1/portfolios/{pid}/accounts")]["body"];
        let depots: Vec<&str> = accounts
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["kind"] == "brokerage")
            .map(|a| a["id"].as_str().unwrap())
            .collect();
        assert_eq!(depots.len(), 2);
        for depot in depots {
            for range in ["1m", "ytd", "1y", "3y", "max"] {
                let path = format!("GET /api/v1/portfolios/{pid}/performance?range={range}&accounts={depot}");
                let body = &responses[&path]["body"];
                assert_eq!(body["accounts"].as_array().unwrap().len(), 1, "{path}: {body}");
            }
        }
        let net_worth = &responses[&format!("GET /api/v1/portfolios/{pid}/history")]["body"];
        // Balances and trades over a year; quotes add days when there are any.
        let points = net_worth["points"].as_array().unwrap();
        assert!(points.len() >= 12, "{net_worth}");
        let last = points.last().unwrap();
        assert_ne!(last["value"], last["invested"], "the depot has gains");
        let apple = holdings
            .as_array()
            .unwrap()
            .iter()
            .find(|h| h["name"] == "Apple")
            .unwrap();
        assert_eq!(apple["quantity"], "15");
        let ledger = &responses[&format!(
            "GET /api/v1/portfolios/{pid}/holdings/{}/transactions",
            apple["id"].as_str().unwrap()
        )]["body"];
        assert_eq!(ledger["transactions"].as_array().unwrap().len(), 5);
    }
}
