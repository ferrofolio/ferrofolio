//! CSV export of an account or a whole portfolio.
//!
//! Movements (trades, dividends, bookings and recorded balances) come out
//! in the same columns the CSV import reads, so an export can be imported
//! into another installation. Positions give a snapshot of what is held.
//!
//! `locale=en` (default) writes `,`, decimal point and ISO dates.
//! `locale=de` writes what German Excel opens directly: `;`, decimal comma,
//! `dd.mm.yyyy`, UTF-8 with BOM.

use std::collections::{BTreeMap, HashMap};

use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use chrono::{NaiveDate, Utc};
use ferrofolio_core::{AccountKind, Action, AssetClass};
use rust_decimal::Decimal;
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::portfolios::authorize;
use crate::transactions::unit_price;
use crate::util::MAX_FIGURE;

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(export_portfolio))
        .routes(routes!(export_account))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Locale {
    /// `;`, decimal comma, `dd.mm.yyyy`, German headers.
    De,
    /// `,`, decimal point, ISO dates, English headers.
    #[default]
    En,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum View {
    /// Trades, dividends, bookings and recorded balances.
    #[default]
    Movements,
    /// What each account holds today.
    Positions,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AccountExport {
    #[serde(default)]
    pub locale: Locale,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PortfolioExport {
    #[serde(default)]
    pub locale: Locale,
    #[serde(default)]
    pub view: View,
}

struct Format(Locale);

impl Format {
    fn de(&self) -> bool {
        self.0 == Locale::De
    }

    fn t<'a>(&self, de: &'a str, en: &'a str) -> &'a str {
        if self.de() { de } else { en }
    }

    fn day(&self, d: NaiveDate) -> String {
        d.format(if self.de() { "%d.%m.%Y" } else { "%Y-%m-%d" })
            .to_string()
    }

    fn num(&self, d: Decimal) -> String {
        let s = d.normalize().to_string();
        if self.de() { s.replace('.', ",") } else { s }
    }

    fn account_kind(&self, k: AccountKind) -> &'static str {
        match (k, self.de()) {
            (AccountKind::Checking, true) => "Girokonto",
            (AccountKind::Checking, false) => "Checking",
            (AccountKind::Savings, true) => "Tagesgeld",
            (AccountKind::Savings, false) => "Savings",
            (AccountKind::FixedTerm, true) => "Festgeld",
            (AccountKind::FixedTerm, false) => "Fixed term",
            (AccountKind::Brokerage, true) => "Depot",
            (AccountKind::Brokerage, false) => "Brokerage",
            (AccountKind::CreditCard, true) => "Kreditkarte",
            (AccountKind::CreditCard, false) => "Credit card",
            (AccountKind::Cash, true) => "Bargeld",
            (AccountKind::Cash, false) => "Cash",
            (AccountKind::Other, true) => "Sonstiges",
            (AccountKind::Other, false) => "Other",
        }
    }

    fn asset_class(&self, c: AssetClass) -> &'static str {
        match (c, self.de()) {
            (AssetClass::Etf, _) => "ETF",
            (AssetClass::Stock, true) => "Aktie",
            (AssetClass::Stock, false) => "Stock",
            (AssetClass::Fund, true) => "Fonds",
            (AssetClass::Fund, false) => "Fund",
            (AssetClass::Bond, true) => "Anleihe",
            (AssetClass::Bond, false) => "Bond",
            (AssetClass::Crypto, true) => "Krypto",
            (AssetClass::Crypto, false) => "Crypto",
            (AssetClass::Commodity, true) => "Rohstoff",
            (AssetClass::Commodity, false) => "Commodity",
            (AssetClass::Other, true) => "Sonstiges",
            (AssetClass::Other, false) => "Other",
        }
    }

    /// Kinds of trades and bookings as stored in the database.
    fn kind(&self, k: &str) -> String {
        let (de, en) = match k {
            "buy" => ("Kauf", "Buy"),
            "sell" => ("Verkauf", "Sell"),
            "dividend" => ("Dividende", "Dividend"),
            "interest" => ("Zinsen", "Interest"),
            "deposit" => ("Einzahlung", "Deposit"),
            "withdrawal" => ("Auszahlung", "Withdrawal"),
            "fee" => ("Gebühr", "Fee"),
            "balance" => ("Kontostand", "Balance"),
            other => (other, other),
        };
        self.t(de, en).to_owned()
    }

    fn csv(&self, headers: &[&str], rows: Vec<Vec<String>>, keep: &[usize]) -> ApiResult<Vec<u8>> {
        // Leave out columns nobody filled, except those always wanted.
        let used: Vec<usize> = (0..headers.len())
            .filter(|&i| keep.contains(&i) || rows.iter().any(|r| !r[i].is_empty()))
            .collect();
        let mut out = Vec::new();
        if self.de() {
            out.extend_from_slice("\u{feff}".as_bytes());
        }
        let mut w = csv::WriterBuilder::new()
            .delimiter(if self.de() { b';' } else { b',' })
            .from_writer(out);
        let fail = |e: csv::Error| AppError::Internal(anyhow::anyhow!("csv: {e}"));
        w.write_record(used.iter().map(|&i| headers[i])).map_err(fail)?;
        for r in &rows {
            w.write_record(used.iter().map(|&i| guard(&r[i]).into_owned()))
                .map_err(fail)?;
        }
        w.into_inner()
            .map_err(|e| AppError::Internal(anyhow::anyhow!("csv: {e}")))
    }
}

/// Text that a spreadsheet would run as a formula (`=…`, `+…`, `@…`, from
/// bank statements or names) gets a leading `'`; the import drops it again.
/// Signed numbers stay as they are.
fn guard(cell: &str) -> std::borrow::Cow<'_, str> {
    let number =
        |rest: &str| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit() || c == '.' || c == ',');
    match cell.chars().next() {
        Some('-' | '+') if number(&cell[1..]) => cell.into(),
        Some('=' | '+' | '-' | '@' | '\t' | '\r') => format!("'{cell}").into(),
        _ => cell.into(),
    }
}

fn dec(s: &str) -> Decimal {
    s.parse().unwrap_or_default()
}

fn day(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

/// `Haushalt & Depot` → `haushalt-depot`.
fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        match c {
            'ä' => out.push_str("ae"),
            'ö' => out.push_str("oe"),
            'ü' => out.push_str("ue"),
            'ß' => out.push_str("ss"),
            c if c.is_ascii_alphanumeric() => out.push(c),
            _ if !out.ends_with('-') && !out.is_empty() => out.push('-'),
            _ => {}
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() {
        "export".into()
    } else {
        out.chars().take(60).collect()
    }
}

fn download(name: &str, body: Vec<u8>) -> Response {
    let file = format!("ferrofolio-{}-{}.csv", slug(name), Utc::now().date_naive());
    (
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{file}\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        body,
    )
        .into_response()
}

struct AccountInfo {
    id: String,
    name: String,
    kind: AccountKind,
    currency: String,
}

async fn accounts(state: &AppState, portfolio: Uuid, only: Option<Uuid>) -> ApiResult<Vec<AccountInfo>> {
    let rows: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT id, name, kind, currency FROM accounts
         WHERE portfolio_id = ?1 AND (?2 IS NULL OR id = ?2)
         ORDER BY archived, name COLLATE NOCASE",
    )
    .bind(portfolio.to_string())
    .bind(only.map(|u| u.to_string()))
    .fetch_all(&state.db)
    .await?;
    rows.into_iter()
        .map(|(id, name, kind, currency)| {
            Ok(AccountInfo {
                id,
                name,
                kind: crate::util::from_db(&kind)?,
                currency,
            })
        })
        .collect()
}

/// One movement, in the columns of [`MOVEMENT_HEADERS`] after the account.
struct Movement {
    day: NaiveDate,
    kind: String,
    isin: Option<String>,
    name: Option<String>,
    quantity: Option<Decimal>,
    price: Option<Decimal>,
    /// Signed for bookings (credits positive), as stored for trades.
    amount: Option<Decimal>,
    fees: Option<Decimal>,
    taxes: Option<Decimal>,
    counterparty: Option<String>,
    note: Option<String>,
    balance: Option<Decimal>,
}

type TradeRow = (
    String,
    String,
    String,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
);
type BookingRow = (
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// Movements per account id, oldest first; a day's recorded balance sits
/// on that day's last movement, or on a row of its own.
async fn movements(
    state: &AppState,
    portfolio: Uuid,
    only: Option<Uuid>,
) -> ApiResult<HashMap<String, Vec<Movement>>> {
    let p = portfolio.to_string();
    let a = only.map(|u| u.to_string());
    let trades: Vec<TradeRow> = sqlx::query_as(
        "SELECT h.account_id, t.day, t.kind, h.isin, h.name, t.quantity, t.price, t.amount, t.fees, t.taxes,
                -- Part of the id an import gives the row, so it must stay the same.
                COALESCE(t.note, CASE t.source WHEN 'opening' THEN 'Anfangsbestand' END)
         FROM transactions t JOIN holdings h ON h.id = t.holding_id JOIN accounts a ON a.id = h.account_id
         WHERE a.portfolio_id = ?1 AND (?2 IS NULL OR a.id = ?2)
         ORDER BY t.day, t.created_at, t.id",
    )
    .bind(&p)
    .bind(&a)
    .fetch_all(&state.db)
    .await?;
    let bookings: Vec<BookingRow> = sqlx::query_as(
        "SELECT b.account_id, b.day, b.kind, b.amount, b.taxes, b.note, b.counterparty
         FROM bookings b JOIN accounts a ON a.id = b.account_id
         WHERE a.portfolio_id = ?1 AND (?2 IS NULL OR a.id = ?2)
         ORDER BY b.day, b.created_at, b.id",
    )
    .bind(&p)
    .bind(&a)
    .fetch_all(&state.db)
    .await?;
    let balances: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT b.account_id, b.as_of, b.amount
         FROM balances b JOIN accounts a ON a.id = b.account_id
         WHERE a.portfolio_id = ?1 AND (?2 IS NULL OR a.id = ?2)",
    )
    .bind(&p)
    .bind(&a)
    .fetch_all(&state.db)
    .await?;

    // Per account and day, trades first, then bookings (each in order).
    let mut by_day: HashMap<String, BTreeMap<NaiveDate, Vec<Movement>>> = HashMap::new();
    for (account, d, kind, isin, name, quantity, price, amount, fees, taxes, note) in trades {
        let Some(d) = day(&d) else { continue };
        let quantity = quantity.as_deref().map(dec);
        let amount = dec(&amount);
        // The import takes quantity × price, and prices stored by older
        // versions are rounded too far for that.
        let price = price.as_deref().map(dec).map(|price| {
            let gives_amount = |q: &Decimal| {
                q.checked_mul(price)
                    .is_some_and(|gross| gross.round_dp(2) == amount.round_dp(2))
            };
            quantity
                .filter(|q| !gives_amount(q))
                .and_then(|q| unit_price(amount, q))
                .filter(|corrected| *corrected <= MAX_FIGURE)
                .unwrap_or(price)
        });
        by_day
            .entry(account)
            .or_default()
            .entry(d)
            .or_default()
            .push(Movement {
                day: d,
                kind,
                isin,
                name: Some(name),
                quantity,
                price,
                amount: Some(amount),
                fees: fees.as_deref().map(dec),
                taxes: taxes.as_deref().map(dec),
                counterparty: None,
                note,
                balance: None,
            });
    }
    for (account, d, kind, amount, taxes, note, counterparty) in bookings {
        let Some(d) = day(&d) else { continue };
        let credit = matches!(kind.as_str(), "interest" | "deposit");
        let amount = dec(&amount);
        by_day
            .entry(account)
            .or_default()
            .entry(d)
            .or_default()
            .push(Movement {
                day: d,
                kind,
                isin: None,
                name: None,
                quantity: None,
                price: None,
                amount: Some(if credit { amount } else { -amount }),
                fees: None,
                taxes: taxes.as_deref().map(dec),
                counterparty,
                note,
                balance: None,
            });
    }
    for (account, d, amount) in balances {
        let Some(d) = day(&d) else { continue };
        let list = by_day.entry(account).or_default().entry(d).or_default();
        match list.last_mut() {
            Some(m) => m.balance = Some(dec(&amount)),
            None => list.push(Movement {
                day: d,
                kind: "balance".into(),
                isin: None,
                name: None,
                quantity: None,
                price: None,
                amount: None,
                fees: None,
                taxes: None,
                counterparty: None,
                note: None,
                balance: Some(dec(&amount)),
            }),
        }
    }
    Ok(by_day
        .into_iter()
        .map(|(account, days)| (account, days.into_values().flatten().collect()))
        .collect())
}

fn movement_headers(f: &Format) -> Vec<&'static str> {
    if f.de() {
        vec![
            "Konto",
            "Kontoart",
            "Datum",
            "Typ",
            "ISIN",
            "Name",
            "Stück",
            "Kurs",
            "Betrag",
            "Gebühren",
            "Steuern",
            "Gegenpartei",
            "Notiz",
            "Saldo",
            "Währung",
        ]
    } else {
        vec![
            "Account",
            "Account type",
            "Date",
            "Type",
            "ISIN",
            "Name",
            "Quantity",
            "Price",
            "Amount",
            "Fees",
            "Taxes",
            "Counterparty",
            "Note",
            "Balance",
            "Currency",
        ]
    }
}

fn movement_rows(
    f: &Format,
    accounts: &[AccountInfo],
    mut moves: HashMap<String, Vec<Movement>>,
) -> Vec<Vec<String>> {
    let num = |v: Option<Decimal>| v.map(|v| f.num(v)).unwrap_or_default();
    let mut rows = Vec::new();
    for a in accounts {
        for m in moves.remove(&a.id).unwrap_or_default() {
            rows.push(vec![
                a.name.clone(),
                f.account_kind(a.kind).to_owned(),
                f.day(m.day),
                f.kind(&m.kind),
                m.isin.unwrap_or_default(),
                m.name.unwrap_or_default(),
                num(m.quantity),
                num(m.price),
                num(m.amount),
                num(m.fees),
                num(m.taxes),
                m.counterparty.unwrap_or_default(),
                m.note.unwrap_or_default(),
                num(m.balance),
                a.currency.clone(),
            ]);
        }
    }
    rows
}

/// Export the movements of one account as CSV, in the columns the import
/// reads.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}/accounts/{account_id}/export",
    tag = "accounts",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("account_id" = Uuid, Path, description = "Account id"),
        AccountExport
    ),
    responses((status = 200, description = "CSV file", content_type = "text/csv", body = String)),
    security(("session" = []))
)]
pub async fn export_account(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, account_id)): Path<(Uuid, Uuid)>,
    Query(q): Query<AccountExport>,
) -> ApiResult<Response> {
    authorize(&state.db, id, &user, Action::Read).await?;
    let list = accounts(&state, id, Some(account_id)).await?;
    let name = list.first().ok_or(AppError::NotFound("account"))?.name.clone();
    let f = Format(q.locale);
    let rows = movement_rows(&f, &list, movements(&state, id, Some(account_id)).await?);
    // One account: no account columns.
    let headers = movement_headers(&f);
    let rows: Vec<Vec<String>> = rows.into_iter().map(|r| r[2..].to_vec()).collect();
    let body = f.csv(&headers[2..], rows, &[0, 1, 6, 12])?;
    Ok(download(&name, body))
}

/// Export a portfolio as CSV: the movements of all accounts, or the
/// positions and balances held today.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}/export",
    tag = "portfolios",
    params(("id" = Uuid, Path, description = "Portfolio id"), PortfolioExport),
    responses((status = 200, description = "CSV file", content_type = "text/csv", body = String)),
    security(("session" = []))
)]
pub async fn export_portfolio(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Query(q): Query<PortfolioExport>,
) -> ApiResult<Response> {
    authorize(&state.db, id, &user, Action::Read).await?;
    let (name,): (String,) = sqlx::query_as("SELECT name FROM portfolios WHERE id = ?")
        .bind(id.to_string())
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::NotFound("portfolio"))?;
    let f = Format(q.locale);
    let list = accounts(&state, id, None).await?;
    let body = match q.view {
        View::Movements => {
            let rows = movement_rows(&f, &list, movements(&state, id, None).await?);
            f.csv(&movement_headers(&f), rows, &[0, 1, 2, 3, 8, 14])?
        }
        View::Positions => positions(&state, &f, id, &list).await?,
    };
    let suffix = match q.view {
        View::Movements => f.t("bewegungen", "movements"),
        View::Positions => f.t("positionen", "positions"),
    };
    Ok(download(&format!("{name}-{suffix}"), body))
}

async fn positions(
    state: &AppState,
    f: &Format,
    portfolio: Uuid,
    list: &[AccountInfo],
) -> ApiResult<Vec<u8>> {
    let headers: Vec<&str> = if f.de() {
        vec![
            "Konto",
            "Kontoart",
            "Name",
            "ISIN",
            "Symbol",
            "Anlageklasse",
            "Stück",
            "Einstand",
            "Kurs",
            "Kurs vom",
            "Wert",
            "Währung",
        ]
    } else {
        vec![
            "Account",
            "Account type",
            "Name",
            "ISIN",
            "Symbol",
            "Asset class",
            "Quantity",
            "Cost basis",
            "Price",
            "Price date",
            "Value",
            "Currency",
        ]
    };
    let holdings =
        crate::investments::load_holdings(&mut *state.db.acquire().await?, portfolio, None).await?;
    let values: HashMap<Uuid, Option<ferrofolio_types::Money>> =
        crate::accounts::load_accounts(&state.db, portfolio, None)
            .await?
            .into_iter()
            .map(|a| (a.id, a.value))
            .collect();
    let num = |v: Option<Decimal>| v.map(|v| f.num(v)).unwrap_or_default();
    let mut rows = Vec::new();
    for a in list {
        let aid = Uuid::parse_str(&a.id).ok();
        let held: Vec<_> = holdings.iter().filter(|h| Some(h.account_id) == aid).collect();
        if held.is_empty() {
            // An account without positions: its balance.
            let value = aid.and_then(|id| values.get(&id).cloned().flatten());
            rows.push(vec![
                a.name.clone(),
                f.account_kind(a.kind).to_owned(),
                f.t("Kontostand", "Balance").to_owned(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                num(value.as_ref().map(|v| v.amount)),
                value
                    .map(|v| v.currency.to_string())
                    .unwrap_or_else(|| a.currency.clone()),
            ]);
        }
        for h in held {
            rows.push(vec![
                a.name.clone(),
                f.account_kind(a.kind).to_owned(),
                h.name.clone(),
                h.isin.clone().unwrap_or_default(),
                h.symbol.clone().unwrap_or_default(),
                f.asset_class(h.asset_class).to_owned(),
                f.num(h.quantity),
                num(h.cost_basis.map(|c| c.amount)),
                num(h.price.map(|p| p.amount)),
                h.price_as_of.map(|d| f.day(d)).unwrap_or_default(),
                num(h.value.map(|v| v.amount)),
                h.value
                    .or(h.price)
                    .map(|v| v.currency.to_string())
                    .unwrap_or_else(|| a.currency.clone()),
            ]);
        }
    }
    f.csv(&headers, rows, &[0, 1, 2, 6, 10, 11])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formulas_are_defused_but_numbers_are_not() {
        assert_eq!(guard("=HYPERLINK(\"x\")"), "'=HYPERLINK(\"x\")");
        assert_eq!(guard("@SUM(A1)"), "'@SUM(A1)");
        assert_eq!(guard("+49 30 123"), "'+49 30 123");
        assert_eq!(guard("-cmd"), "'-cmd");
        assert_eq!(guard("-12,50"), "-12,50");
        assert_eq!(guard("Miete"), "Miete");
        assert_eq!(guard(""), "");
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Haushalt & Depot"), "haushalt-depot");
        assert_eq!(slug("Tagesgeld (Bank)"), "tagesgeld-bank");
        assert_eq!(slug("Größe"), "groesse");
        assert_eq!(slug("…"), "export");
    }

    #[test]
    fn german_numbers_and_dates() {
        let f = Format(Locale::De);
        assert_eq!(f.num(Decimal::new(-123450, 2)), "-1234,5");
        assert_eq!(f.day(NaiveDate::from_ymd_opt(2026, 3, 5).unwrap()), "05.03.2026");
        let f = Format(Locale::En);
        assert_eq!(f.num(Decimal::new(-123450, 2)), "-1234.5");
    }

    #[test]
    fn empty_columns_are_left_out() {
        let f = Format(Locale::En);
        let rows = vec![vec!["1".into(), String::new(), "x".into()]];
        let out = String::from_utf8(f.csv(&["a", "b", "c"], rows, &[0]).unwrap()).unwrap();
        assert_eq!(out, "a,c\n1,x\n");
    }
}
