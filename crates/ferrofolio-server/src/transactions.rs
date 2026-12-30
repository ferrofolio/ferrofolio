//! Buys, sells and dividends of a position.
//!
//! Once a position has transactions, its quantity and cost basis follow
//! from them with the average cost method and are written back to the
//! position after every change. The first transaction of a position that
//! already holds units takes them over as an `opening` buy, so nothing
//! entered before is lost.

use std::str::FromStr;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::NaiveDate;
use ferrofolio_core::{Action, Currency, Money};
use ferrofolio_types::portfolio::{CreateTransaction, Transaction, TransactionKind, TransactionLedger};
use rust_decimal::Decimal;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError, JsonBody};
use crate::portfolios::authorize;
use crate::util::{MAX_FIGURE, check_figure, clean_optional, day_or_today, from_db, parse_uuid, to_db};

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_transactions, create_transaction))
        .routes(routes!(delete_transaction))
}

fn dec(s: &str) -> ApiResult<Decimal> {
    Decimal::from_str(s).map_err(|e| AppError::Internal(anyhow::anyhow!("bad amount in database: {e}")))
}

fn dec_opt(s: Option<String>) -> ApiResult<Option<Decimal>> {
    s.as_deref().map(dec).transpose()
}

pub(crate) fn day(s: &str) -> ApiResult<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map_err(|e| AppError::Internal(anyhow::anyhow!("bad date in database: {e}")))
}

fn ymd(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

/// The position's quantity, cost basis, creation day and account currency,
/// if it belongs to the portfolio.
async fn position<'e>(
    db: impl sqlx::SqliteExecutor<'e>,
    portfolio: Uuid,
    holding: Uuid,
) -> ApiResult<(Decimal, Option<Decimal>, NaiveDate, Currency)> {
    let row: Option<(String, Option<String>, String, String)> = sqlx::query_as(
        "SELECT h.quantity, h.cost_basis, substr(h.created_at, 1, 10), a.currency
         FROM holdings h JOIN accounts a ON a.id = h.account_id
         WHERE h.id = ? AND a.portfolio_id = ?",
    )
    .bind(holding.to_string())
    .bind(portfolio.to_string())
    .fetch_optional(db)
    .await?;
    let (quantity, cost, created, currency) = row.ok_or(AppError::NotFound("position"))?;
    let currency = currency
        .parse()
        .map_err(|e| AppError::Internal(anyhow::anyhow!("bad currency in database: {e}")))?;
    Ok((dec(&quantity)?, dec_opt(cost)?, day(&created)?, currency))
}

type Row = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
);

/// Transactions of a position, oldest first.
pub async fn load<'e>(
    db: impl sqlx::SqliteExecutor<'e>,
    holding: Uuid,
    currency: Currency,
) -> ApiResult<Vec<Transaction>> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, kind, day, quantity, price, amount, fees, taxes, note, source
         FROM transactions WHERE holding_id = ? ORDER BY day, created_at, id",
    )
    .bind(holding.to_string())
    .fetch_all(db)
    .await?;
    let money = |v: Option<Decimal>| v.map(|v| Money::new(v, currency));
    rows.into_iter()
        .map(
            |(id, kind, d, quantity, price, amount, fees, taxes, note, source)| {
                Ok(Transaction {
                    id: parse_uuid(&id)?,
                    holding_id: holding,
                    kind: from_db(&kind)?,
                    day: day(&d)?,
                    quantity: dec_opt(quantity)?,
                    price: money(dec_opt(price)?),
                    amount: Money::new(dec(&amount)?, currency),
                    fees: money(dec_opt(fees)?),
                    taxes: money(dec_opt(taxes)?),
                    note,
                    source,
                })
            },
        )
        .collect()
}

/// What the transactions add up to, in the order given (oldest first).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Totals {
    pub quantity: Decimal,
    pub cost: Decimal,
    pub realized: Decimal,
    pub dividends: Decimal,
    pub fees: Decimal,
    pub taxes: Decimal,
}

/// Average cost: a buy adds its amount and fees to the cost; a sell takes
/// out its share of the average cost and realizes the rest.
pub fn totals(list: &[Transaction]) -> Result<Totals, String> {
    // Checked throughout: amounts too large to represent are a validation
    // error, never a panic.
    let too_large = || "the amounts of these transactions are too large to add up".to_owned();
    let add = |a: Decimal, b: Decimal| a.checked_add(b).ok_or_else(too_large);
    let sub = |a: Decimal, b: Decimal| a.checked_sub(b).ok_or_else(too_large);
    let mut t = Totals::default();
    for tx in list {
        let fees = tx.fees.map_or(Decimal::ZERO, |m| m.amount);
        let taxes = tx.taxes.map_or(Decimal::ZERO, |m| m.amount);
        t.fees = add(t.fees, fees)?;
        t.taxes = add(t.taxes, taxes)?;
        let quantity = tx.quantity.unwrap_or_default();
        match tx.kind {
            TransactionKind::Buy => {
                t.quantity = add(t.quantity, quantity)?;
                t.cost = add(t.cost, add(tx.amount.amount, fees)?)?;
            }
            TransactionKind::Sell => {
                if quantity > t.quantity {
                    return Err(format!(
                        "on {} only {} units were held, not {}",
                        tx.day.format("%d.%m.%Y"),
                        t.quantity.normalize(),
                        quantity.normalize()
                    ));
                }
                let cost_out = if t.quantity.is_zero() {
                    Decimal::ZERO
                } else {
                    t.cost
                        .checked_div(t.quantity)
                        .and_then(|avg| avg.checked_mul(quantity))
                        .ok_or_else(too_large)?
                };
                let proceeds = sub(sub(sub(tx.amount.amount, fees)?, taxes)?, cost_out)?;
                t.realized = add(t.realized, proceeds)?;
                t.cost = sub(t.cost, cost_out)?;
                t.quantity = sub(t.quantity, quantity)?;
            }
            // Net of fees and taxes; buy and sell fees are already in the
            // cost basis and the realized gain.
            TransactionKind::Dividend => {
                t.dividends = add(t.dividends, sub(sub(tx.amount.amount, fees)?, taxes)?)?;
            }
        }
    }
    t.cost = t.cost.round_dp(2);
    t.realized = t.realized.round_dp(2);
    Ok(t)
}

/// Takes SQLite's write lock for the rest of the database transaction by
/// writing first, so concurrent ledger edits of the same position run one
/// after the other instead of interleaving their reads and writes.
async fn lock(db: &mut sqlx::SqliteConnection, holding: Uuid) -> ApiResult<()> {
    sqlx::query("UPDATE holdings SET quantity = quantity WHERE id = ?")
        .bind(holding.to_string())
        .execute(db)
        .await?;
    Ok(())
}

/// Writes quantity and cost basis that follow from the transactions back
/// to the position; refuses a ledger that sells more than it holds.
async fn sync_position(db: &mut sqlx::SqliteConnection, holding: Uuid, currency: Currency) -> ApiResult<()> {
    let list = load(&mut *db, holding, currency).await?;
    let t = totals(&list).map_err(AppError::invalid)?;
    let (quantity, cost) = if list.is_empty() {
        ("0".to_owned(), None)
    } else {
        (
            t.quantity.normalize().to_string(),
            (!t.quantity.is_zero()).then(|| t.cost.normalize().to_string()),
        )
    };
    sqlx::query("UPDATE holdings SET quantity = ?, cost_basis = ? WHERE id = ?")
        .bind(quantity)
        .bind(cost)
        .bind(holding.to_string())
        .execute(db)
        .await?;
    Ok(())
}

/// A position with its transactions, realized gains and dividends.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}/holdings/{holding_id}/transactions",
    tag = "investments",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("holding_id" = Uuid, Path, description = "Position id")
    ),
    responses((status = 200, description = "The position and its transactions, newest first, from one snapshot", body = TransactionLedger)),
    security(("session" = []))
)]
pub async fn list_transactions(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, holding_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<TransactionLedger>> {
    authorize(&state.db, id, &user, Action::Read).await?;
    // One read transaction: SQLite (WAL) serves every read in it from the
    // same snapshot, so a sale committed in between cannot pair the old
    // position with the new ledger and count its gain twice.
    let mut tx = state.db.begin().await?;
    let (_, _, _, currency) = position(&mut *tx, id, holding_id).await?;
    let holding = crate::investments::load_holdings(&mut tx, id, Some(holding_id))
        .await?
        .pop()
        .ok_or(AppError::NotFound("position"))?;
    let mut list = load(&mut *tx, holding_id, currency).await?;
    tx.commit().await?;
    let t = totals(&list).unwrap_or_default();
    list.reverse();
    let m = |v: Decimal| Money::new(v.normalize(), currency);
    Ok(Json(TransactionLedger {
        holding,
        transactions: list,
        realized_gain: m(t.realized),
        dividends: m(t.dividends),
        fees: m(t.fees),
        taxes: m(t.taxes),
    }))
}

const CENT: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

/// The price of one unit, with six decimals or as many more as it takes to
/// get the amount back: an export carries the price, not the amount, into
/// the next import.
pub(crate) fn unit_price(amount: Decimal, quantity: Decimal) -> Option<Decimal> {
    let exact = amount.checked_div(quantity)?;
    let cents = amount.round_dp(2);
    let price = (6..Decimal::MAX_SCALE)
        .map(|decimals| exact.round_dp(decimals))
        .find(|price| {
            !price.is_zero()
                && price
                    .checked_mul(quantity)
                    .is_some_and(|gross| gross.round_dp(2) == cents)
        });
    Some(price.unwrap_or(exact))
}

fn positive(field: &str, v: Option<Decimal>) -> ApiResult<Option<Decimal>> {
    match v {
        Some(v) if v <= Decimal::ZERO => Err(AppError::invalid(format!("{field} must be greater than zero"))),
        Some(v) => Ok(Some(check_figure(field, v)?.normalize())),
        None => Ok(None),
    }
}

fn non_negative(field: &str, v: Option<Decimal>) -> ApiResult<Option<Decimal>> {
    match v {
        Some(v) if v < Decimal::ZERO => Err(AppError::invalid(format!("{field} must not be negative"))),
        Some(v) if v.is_zero() => Ok(None),
        Some(v) => Ok(Some(check_figure(field, v)?.normalize())),
        None => Ok(None),
    }
}

/// Record a buy, sell or dividend. Quantity and cost basis of the position
/// follow.
#[utoipa::path(
    post,
    path = "/api/v1/portfolios/{id}/holdings/{holding_id}/transactions",
    tag = "investments",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("holding_id" = Uuid, Path, description = "Position id")
    ),
    request_body = CreateTransaction,
    responses(
        (status = 201, description = "Transaction recorded", body = Transaction),
        (status = 422, description = "Invalid, e.g. selling more than held", body = ferrofolio_types::ApiError)
    ),
    security(("session" = []))
)]
pub async fn create_transaction(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, holding_id)): Path<(Uuid, Uuid)>,
    JsonBody(req): JsonBody<CreateTransaction>,
) -> ApiResult<(StatusCode, Json<Transaction>)> {
    authorize(&state.db, id, &user, Action::EditData).await?;
    let created = record(&state.db, id, holding_id, req, "manual", None)
        .await?
        .ok_or(AppError::NotFound("transaction"))?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// Quantity, price and amount of a transaction, checked and with the missing
/// one filled in.
pub(crate) fn figures(req: &CreateTransaction) -> ApiResult<(Option<Decimal>, Option<Decimal>, Decimal)> {
    let quantity = positive("quantity", req.quantity)?;
    let price = positive("price", req.price)?;
    let amount = positive("amount", req.amount)?;
    Ok(match req.kind {
        TransactionKind::Buy | TransactionKind::Sell => {
            let q = quantity.ok_or_else(|| AppError::invalid("quantity is required for buys and sells"))?;
            let too_large = || AppError::invalid("quantity and price are too large");
            let gross =
                |p: Decimal| check_figure("amount", q.checked_mul(p).ok_or_else(too_large)?.round_dp(2));
            match (price, amount) {
                (Some(p), Some(a)) if (gross(p)? - a).abs() > CENT => {
                    return Err(AppError::invalid(
                        "amount must equal quantity × price; give one of them",
                    ));
                }
                (_, Some(a)) => {
                    let p = match price {
                        Some(p) => p,
                        None => unit_price(a, q).ok_or_else(too_large)?,
                    };
                    (Some(q), Some(check_figure("price", p)?.normalize()), a)
                }
                (Some(p), None) => (Some(q), Some(p), gross(p)?.normalize()),
                (None, None) => return Err(AppError::invalid("price or amount is required")),
            }
        }
        TransactionKind::Dividend => {
            let a = amount.ok_or_else(|| AppError::invalid("amount is required for dividends"))?;
            (None, None, a)
        }
    })
}

/// Cost and price of what a position held before its first transaction. An
/// unknown purchase cost must not become a zero one: that would turn the
/// whole value into gain, and the ledger then owns the cost.
pub(crate) fn opening(held: Decimal, cost: Option<Decimal>) -> ApiResult<(Decimal, Decimal)> {
    let cost = cost.ok_or_else(|| {
        AppError::invalid("set the purchase cost of the position before recording transactions")
    })?;
    let price = unit_price(cost, held)
        .filter(|p| *p <= MAX_FIGURE)
        .ok_or_else(|| AppError::invalid("the position's quantity and cost are too far apart"))?;
    Ok((cost, price))
}

/// Validates and records a transaction; the position follows. With an
/// `external_id` (imports) a transaction recorded before under the same id
/// is not recorded again: then `None`.
pub(crate) async fn record(
    db: &sqlx::SqlitePool,
    id: Uuid,
    holding_id: Uuid,
    req: CreateTransaction,
    source: &str,
    external_id: Option<&str>,
) -> ApiResult<Option<Transaction>> {
    let d = day_or_today(req.day)?;
    let (quantity, price, amount) = figures(&req)?;
    let fees = non_negative("fees", req.fees)?;
    let taxes = non_negative("taxes", req.taxes)?;
    let note = clean_optional("note", req.note.as_deref(), 200)?;

    // Validation, ledger write and position update commit together or not
    // at all.
    let mut tx = db.begin().await?;
    lock(&mut tx, holding_id).await?;
    let (held, cost, created, currency) = position(&mut *tx, id, holding_id).await?;
    if let Some(external) = external_id {
        let seen = sqlx::query("SELECT 1 FROM transactions WHERE holding_id = ? AND external_id = ?")
            .bind(holding_id.to_string())
            .bind(external)
            .fetch_optional(&mut *tx)
            .await?;
        if seen.is_some() {
            return Ok(None);
        }
    }
    let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM transactions WHERE holding_id = ?")
        .bind(holding_id.to_string())
        .fetch_one(&mut *tx)
        .await?;
    if existing == 0 && held > Decimal::ZERO {
        // Take over what the position held before transactions, on the day
        // it was created or before the new one, whichever is earlier.
        let (opening_cost, opening_price) = opening(held, cost)?;
        sqlx::query(
            "INSERT INTO transactions (id, holding_id, kind, day, quantity, price, amount, source, note)
             VALUES (?, ?, 'buy', ?, ?, ?, ?, 'opening', 'Anfangsbestand')",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(holding_id.to_string())
        .bind(ymd(created.min(d)))
        .bind(held.normalize().to_string())
        .bind(opening_price.normalize().to_string())
        .bind(opening_cost.normalize().to_string())
        .execute(&mut *tx)
        .await?;
    }
    let tid = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO transactions (id, holding_id, kind, day, quantity, price, amount, fees, taxes, note, source,
                                   external_id)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tid.to_string())
    .bind(holding_id.to_string())
    .bind(to_db(&req.kind))
    .bind(ymd(d))
    .bind(quantity.map(|q| q.to_string()))
    .bind(price.map(|p| p.to_string()))
    .bind(amount.to_string())
    .bind(fees.map(|f| f.to_string()))
    .bind(taxes.map(|t| t.to_string()))
    .bind(&note)
    .bind(source)
    .bind(external_id)
    .execute(&mut *tx)
    .await?;
    sync_position(&mut tx, holding_id, currency).await?;
    let created = load(&mut *tx, holding_id, currency)
        .await?
        .into_iter()
        .find(|t| t.id == tid)
        .ok_or(AppError::NotFound("transaction"))?;
    tx.commit().await?;
    Ok(Some(created))
}

/// Delete a transaction. Quantity and cost basis of the position follow.
#[utoipa::path(
    delete,
    path = "/api/v1/portfolios/{id}/holdings/{holding_id}/transactions/{transaction_id}",
    tag = "investments",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("holding_id" = Uuid, Path, description = "Position id"),
        ("transaction_id" = Uuid, Path, description = "Transaction id")
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 422, description = "Later sells would exceed what is held", body = ferrofolio_types::ApiError)
    ),
    security(("session" = []))
)]
pub async fn delete_transaction(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, holding_id, transaction_id)): Path<(Uuid, Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    authorize(&state.db, id, &user, Action::EditData).await?;
    let mut tx = state.db.begin().await?;
    lock(&mut tx, holding_id).await?;
    let (_, _, _, currency) = position(&mut *tx, id, holding_id).await?;
    let deleted = sqlx::query("DELETE FROM transactions WHERE id = ? AND holding_id = ?")
        .bind(transaction_id.to_string())
        .bind(holding_id.to_string())
        .execute(&mut *tx)
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(AppError::NotFound("transaction"));
    }
    // Refuses (and rolls back) when later sells would exceed what is held.
    sync_position(&mut tx, holding_id, currency).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tx(kind: TransactionKind, q: Option<&str>, amount: &str, fees: &str) -> Transaction {
        let eur: Currency = "EUR".parse().unwrap();
        Transaction {
            id: Uuid::nil(),
            holding_id: Uuid::nil(),
            kind,
            day: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            quantity: q.map(|q| q.parse().unwrap()),
            price: None,
            amount: Money::new(amount.parse().unwrap(), eur),
            fees: Some(Money::new(fees.parse().unwrap(), eur)),
            taxes: None,
            note: None,
            source: "manual".into(),
        }
    }

    #[test]
    fn average_cost() {
        use TransactionKind::*;
        let list = [
            tx(Buy, Some("10"), "1000", "1"),
            tx(Buy, Some("10"), "1200", "1"),
            tx(Sell, Some("5"), "700", "1"),
            tx(Dividend, None, "30", "0"),
        ];
        let t = totals(&list).unwrap();
        assert_eq!(t.quantity, Decimal::from(15));
        // 2202 / 20 = 110.10 per unit; 5 sold cost 550.50.
        assert_eq!(t.cost, "1651.50".parse().unwrap());
        assert_eq!(t.realized, "148.50".parse().unwrap());
        assert_eq!(t.dividends, Decimal::from(30));
        assert_eq!(t.fees, Decimal::from(3));
    }

    #[test]
    fn a_unit_price_has_the_decimals_its_amount_needs() {
        let dec = |s: &str| s.parse::<Decimal>().unwrap();
        for (amount, quantity, price) in [
            ("100", "3", "33.333333"),
            ("1000", "10", "100"),
            ("512.34", "50000000", "0.0000102468"),
            ("12345.67", "100000", "0.1234567"),
            ("0.004", "1000000", "0.000000004"),
            ("0", "5", "0"),
        ] {
            assert_eq!(unit_price(dec(amount), dec(quantity)), Some(dec(price)));
        }
        assert_eq!(unit_price(Decimal::MAX, dec("0.01")), None);
    }

    #[test]
    fn cannot_sell_more_than_held() {
        use TransactionKind::*;
        let list = [tx(Buy, Some("1"), "100", "0"), tx(Sell, Some("2"), "250", "0")];
        assert!(totals(&list).is_err());
    }
}
