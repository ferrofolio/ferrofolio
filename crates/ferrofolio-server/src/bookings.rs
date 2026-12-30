//! Bookings on accounts (interest, deposits, withdrawals, fees), interest
//! of cash accounts and the automatic booking of interest.

use std::collections::BTreeMap;
use std::str::FromStr;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{Days, NaiveDate};
use ferrofolio_core::interest::{balance_on, effective_rate, interest};
use ferrofolio_core::{Action, Currency, InterestInterval, Money};
use ferrofolio_types::portfolio::{
    Booking, BookingKind, CreateBooking, InterestPeriod, InterestSummary, InterestTerms,
};
use rust_decimal::Decimal;
use sqlx::{SqliteConnection, SqlitePool};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::app::AppState;
use crate::auth::{CurrentUser, begin_immediate};
use crate::error::{ApiResult, AppError, JsonBody};
use crate::portfolios::authorize;
use crate::util::{check_figure, clean_optional, day_or_today, from_db, parse_uuid, to_db};

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_bookings, create_booking))
        .routes(routes!(delete_booking))
        .routes(routes!(interest_summary))
}

fn bad_db(what: &str, e: impl std::fmt::Display) -> AppError {
    AppError::Internal(anyhow::anyhow!("bad {what} in database: {e}"))
}

fn decimal(s: &str) -> ApiResult<Decimal> {
    Decimal::from_str(s).map_err(|e| bad_db("amount", e))
}

fn date(s: &str) -> ApiResult<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|e| bad_db("date", e))
}

fn day_text(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

/// The account's currency and interest terms; 404 unless it belongs to the
/// portfolio.
async fn account_terms(
    db: &mut SqliteConnection,
    portfolio_id: Uuid,
    account_id: Uuid,
) -> ApiResult<(Currency, Option<InterestTerms>)> {
    let row: Option<(String, Option<String>, Option<String>, bool)> = sqlx::query_as(
        "SELECT currency, interest_rate, interest_interval, interest_auto
         FROM accounts WHERE id = ? AND portfolio_id = ?",
    )
    .bind(account_id.to_string())
    .bind(portfolio_id.to_string())
    .fetch_optional(&mut *db)
    .await?;
    let (currency, rate, interval, auto_book) = row.ok_or(AppError::NotFound("account"))?;
    let currency = currency.parse().map_err(|e| bad_db("currency", e))?;
    let terms = match (rate, interval) {
        (Some(rate), Some(interval)) => Some(InterestTerms {
            rate: decimal(&rate)?,
            interval: from_db(&interval)?,
            auto_book,
        }),
        _ => None,
    };
    Ok((currency, terms))
}

async fn load_balances(
    db: &mut SqliteConnection,
    account_id: Uuid,
) -> ApiResult<BTreeMap<NaiveDate, Decimal>> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT as_of, amount FROM balances WHERE account_id = ?")
            .bind(account_id.to_string())
            .fetch_all(&mut *db)
            .await?;
    rows.iter().map(|(d, a)| Ok((date(d)?, decimal(a)?))).collect()
}

type BookingRow = (
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
);

async fn load_bookings(
    db: &mut SqliteConnection,
    account_id: Uuid,
    currency: Currency,
) -> ApiResult<Vec<Booking>> {
    let rows: Vec<BookingRow> = sqlx::query_as(
        "SELECT id, kind, day, amount, taxes, note, source, counterparty FROM bookings
         WHERE account_id = ? ORDER BY day DESC, created_at DESC, id DESC",
    )
    .bind(account_id.to_string())
    .fetch_all(&mut *db)
    .await?;
    rows.into_iter()
        .map(|(id, kind, day, amount, taxes, note, source, counterparty)| {
            Ok(Booking {
                id: parse_uuid(&id)?,
                account_id,
                kind: from_db(&kind)?,
                day: date(&day)?,
                amount: Money::new(decimal(&amount)?, currency),
                taxes: taxes
                    .as_deref()
                    .map(decimal)
                    .transpose()?
                    .map(|t| Money::new(t, currency)),
                note,
                source,
                counterparty,
            })
        })
        .collect()
}

/// Changes the balance on `day` by `delta`, onto the balance that held
/// then. `Ok(false)` when a balance was recorded after `day`: that one
/// already tells what the account holds.
async fn shift_balance(
    db: &mut SqliteConnection,
    account_id: Uuid,
    day: NaiveDate,
    delta: Decimal,
) -> ApiResult<bool> {
    let later = sqlx::query("SELECT 1 FROM balances WHERE account_id = ? AND as_of > ? LIMIT 1")
        .bind(account_id.to_string())
        .bind(day_text(day))
        .fetch_optional(&mut *db)
        .await?;
    if later.is_some() {
        return Ok(false);
    }
    let balances = load_balances(db, account_id).await?;
    let amount = balance_on(&balances, day)
        .checked_add(delta)
        .ok_or_else(|| AppError::invalid("amount is too large"))?;
    sqlx::query(
        "INSERT INTO balances (id, account_id, as_of, amount, source) VALUES (?, ?, ?, ?, 'booking')
         ON CONFLICT (account_id, as_of) DO UPDATE SET
             id = excluded.id, amount = excluded.amount, source = excluded.source",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(account_id.to_string())
    .bind(day_text(day))
    .bind(amount.normalize().to_string())
    .execute(&mut *db)
    .await?;
    Ok(true)
}

/// Bookings of an account, newest first.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}/accounts/{account_id}/bookings",
    tag = "accounts",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("account_id" = Uuid, Path, description = "Account id")
    ),
    responses((status = 200, description = "Bookings", body = Vec<Booking>)),
    security(("session" = []))
)]
pub async fn list_bookings(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, account_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Vec<Booking>>> {
    let mut tx = state.db.begin().await?;
    authorize(&mut *tx, id, &user, Action::Read).await?;
    let (currency, _) = account_terms(&mut tx, id, account_id).await?;
    let bookings = load_bookings(&mut tx, account_id, currency).await?;
    tx.commit().await?;
    Ok(Json(bookings))
}

/// Book interest, a deposit, a withdrawal or a fee. With `update_balance`
/// the balance changes by it too (interest net of taxes).
#[utoipa::path(
    post,
    path = "/api/v1/portfolios/{id}/accounts/{account_id}/bookings",
    tag = "accounts",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("account_id" = Uuid, Path, description = "Account id")
    ),
    request_body = CreateBooking,
    responses(
        (status = 201, description = "Booked", body = Booking),
        (status = 409, description = "Interest for a period that automatic booking already credited"),
        (status = 422, description = "Invalid, or `update_balance` with a newer balance recorded")
    ),
    security(("session" = []))
)]
pub async fn create_booking(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, account_id)): Path<(Uuid, Uuid)>,
    JsonBody(req): JsonBody<CreateBooking>,
) -> ApiResult<(StatusCode, Json<Booking>)> {
    let mut tx = begin_immediate(&state).await?;
    authorize(&mut *tx, id, &user, Action::EditData).await?;
    let (currency, _) = account_terms(&mut tx, id, account_id).await?;
    if req.amount <= Decimal::ZERO {
        return Err(AppError::invalid("amount must be positive"));
    }
    check_figure("amount", req.amount)?;
    let taxes = req.taxes.filter(|t| !t.is_zero());
    match taxes {
        Some(_) if req.kind != BookingKind::Interest => {
            return Err(AppError::invalid("only interest can have taxes"));
        }
        Some(t) if t < Decimal::ZERO || t > req.amount => {
            return Err(AppError::invalid("taxes must be between 0 and the amount"));
        }
        _ => {}
    }
    let note = clean_optional("note", req.note.as_deref(), 200)?;
    let day = day_or_today(req.day)?;
    if req.kind == BookingKind::Interest
        && let Some(calculated) = calculated_for(&mut tx, account_id, day).await?
    {
        return Err(AppError::Conflict(format!(
            "the interest of this period was booked automatically on {calculated}; \
             to replace it, delete that booking first; that undoes its balance change unless a \
             newer balance was recorded since, in which case book the replacement without \
             changing the balance"
        )));
    }
    let amount = req.amount.normalize();
    let taxes = taxes.map(|t| t.normalize());
    let booking_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO bookings (id, account_id, kind, day, amount, taxes, note, source, balance_applied)
         VALUES (?, ?, ?, ?, ?, ?, ?, 'manual', ?)",
    )
    .bind(booking_id.to_string())
    .bind(account_id.to_string())
    .bind(to_db(&req.kind))
    .bind(day_text(day))
    .bind(amount.to_string())
    .bind(taxes.map(|t| t.to_string()))
    .bind(&note)
    .bind(req.update_balance)
    .execute(&mut *tx)
    .await?;
    if req.update_balance {
        let delta = balance_delta(req.kind, amount, taxes);
        if !shift_balance(&mut tx, account_id, day, delta).await? {
            return Err(AppError::invalid(
                "a newer balance is recorded; save the booking without changing the balance",
            ));
        }
    }
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(Booking {
            id: booking_id,
            account_id,
            kind: req.kind,
            day,
            amount: Money::new(amount, currency),
            taxes: taxes.map(|t| Money::new(t, currency)),
            note,
            source: "manual".into(),
            counterparty: None,
        }),
    ))
}

/// Delete a booking. A balance change it made is undone, unless a newer
/// balance was recorded since.
#[utoipa::path(
    delete,
    path = "/api/v1/portfolios/{id}/accounts/{account_id}/bookings/{booking_id}",
    tag = "accounts",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("account_id" = Uuid, Path, description = "Account id"),
        ("booking_id" = Uuid, Path, description = "Booking id")
    ),
    responses((status = 204, description = "Deleted")),
    security(("session" = []))
)]
pub async fn delete_booking(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, account_id, booking_id)): Path<(Uuid, Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    let mut tx = begin_immediate(&state).await?;
    authorize(&mut *tx, id, &user, Action::EditData).await?;
    account_terms(&mut tx, id, account_id).await?;
    type Row = (String, String, String, Option<String>, bool);
    let row: Option<Row> = sqlx::query_as(
        "SELECT kind, day, amount, taxes, balance_applied FROM bookings WHERE id = ? AND account_id = ?",
    )
    .bind(booking_id.to_string())
    .bind(account_id.to_string())
    .fetch_optional(&mut *tx)
    .await?;
    let (kind, day, amount, taxes, applied) = row.ok_or(AppError::NotFound("booking"))?;
    sqlx::query("DELETE FROM bookings WHERE id = ?")
        .bind(booking_id.to_string())
        .execute(&mut *tx)
        .await?;
    if applied {
        let taxes = taxes.as_deref().map(decimal).transpose()?;
        let delta = balance_delta(from_db(&kind)?, decimal(&amount)?, taxes);
        // A newer balance already tells what the account holds.
        shift_balance(&mut tx, account_id, date(&day)?, -delta).await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Interest of an account: the running and the last period, what was
/// received and the effective yield.
#[utoipa::path(
    get,
    path = "/api/v1/portfolios/{id}/accounts/{account_id}/interest",
    tag = "accounts",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("account_id" = Uuid, Path, description = "Account id")
    ),
    responses((status = 200, description = "Interest and yield", body = InterestSummary)),
    security(("session" = []))
)]
pub async fn interest_summary(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, account_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<InterestSummary>> {
    // One snapshot, so balances and bookings agree.
    let mut tx = state.db.begin().await?;
    authorize(&mut *tx, id, &user, Action::Read).await?;
    let (currency, terms) = account_terms(&mut tx, id, account_id).await?;
    let balances = load_balances(&mut tx, account_id).await?;
    let bookings = load_bookings(&mut tx, account_id, currency).await?;
    tx.commit().await?;
    let today = chrono::Utc::now().date_naive();
    Ok(Json(summarize(today, currency, terms, &balances, &bookings)?))
}

/// The days whose interest bookings count for a period: from a week after
/// its start to a week after its end, since banks often credit in the first
/// days of the next. Windows of adjacent periods meet without a gap.
fn booking_window(start: NaiveDate, end: NaiveDate) -> (NaiveDate, NaiveDate) {
    (start + Days::new(7), end + Days::new(7))
}

/// How a booking changes the balance: interest net of taxes.
fn balance_delta(kind: BookingKind, amount: Decimal, taxes: Option<Decimal>) -> Decimal {
    let net = amount - taxes.unwrap_or_default();
    if kind.is_credit() { net } else { -net }
}

/// The day of an automatic interest credit whose [`booking_window`] holds
/// `day`: an interest booking then would count for a period it already
/// covers. Uses the range each credit covered, whatever the terms are now.
pub(crate) async fn calculated_for(
    db: &mut SqliteConnection,
    account_id: Uuid,
    day: NaiveDate,
) -> ApiResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT day FROM bookings WHERE account_id = ? AND kind = 'interest'
             AND source = 'calculated' AND covers_from IS NOT NULL
             AND date(covers_from, '+7 days') <= ? AND date(covers_to, '+7 days') >= ?
         LIMIT 1",
    )
    .bind(account_id.to_string())
    .bind(day_text(day))
    .bind(day_text(day))
    .fetch_optional(&mut *db)
    .await?)
}

/// The next range automatic booking settles after `until`: up to the end of
/// the period, or of the month when `until` is no period end (the interval
/// changed), so that one range never spans two periods' booking windows.
fn next_range(interval: InterestInterval, until: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
    let start = until.succ_opt()?;
    let end = if interval.period_start(start) == start {
        interval.period_end(start)
    } else {
        InterestInterval::Monthly.period_end(start)
    };
    Some((start, end))
}

/// Interest booked for a period, see [`booking_window`].
fn booked_in(bookings: &[Booking], start: NaiveDate, end: NaiveDate) -> Option<Decimal> {
    let (from, to) = booking_window(start, end);
    let mut found = None;
    for b in bookings {
        if b.kind == BookingKind::Interest && b.day >= from && b.day <= to {
            *found.get_or_insert(Decimal::ZERO) += b.amount.amount;
        }
    }
    found
}

fn summarize(
    today: NaiveDate,
    currency: Currency,
    terms: Option<InterestTerms>,
    balances: &BTreeMap<NaiveDate, Decimal>,
    bookings: &[Booking],
) -> ApiResult<InterestSummary> {
    let money = |a: Decimal| Money::new(a, currency);
    let year_ago = today - Days::new(364);
    let too_large = || AppError::invalid("the interest bookings are too large to add up");
    let (mut received, mut received_12m, mut taxes) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for b in bookings.iter().filter(|b| b.kind == BookingKind::Interest) {
        received = received.checked_add(b.amount.amount).ok_or_else(too_large)?;
        let tax = b.taxes.map_or(Decimal::ZERO, |t| t.amount);
        taxes = taxes.checked_add(tax).ok_or_else(too_large)?;
        if b.day >= year_ago && b.day <= today {
            received_12m = received_12m.checked_add(b.amount.amount).ok_or_else(too_large)?;
        }
    }
    let since = balances
        .keys()
        .next()
        .map_or(today, |first| (*first).max(year_ago));
    let effective = effective_rate(balances, received_12m, since, today);
    let latest = balance_on(balances, today);

    // None when the balances are too large to compute the interest.
    let period = |start: NaiveDate, end: NaiveDate, rate: Decimal| {
        Some(InterestPeriod {
            start,
            end,
            estimate: money(interest(balances, rate, start, end)?),
            booked: booked_in(bookings, start, end).map(money),
        })
    };
    let (current, accrued, previous, yearly) = match terms {
        Some(t) if !balances.is_empty() => {
            let start = t.interval.period_start(today);
            let end = t.interval.period_end(today);
            let prev_end = start.pred_opt().unwrap_or(start);
            let prev_start = t.interval.period_start(prev_end);
            let yearly = (latest > Decimal::ZERO)
                .then(|| latest.checked_mul(t.rate)?.checked_div(Decimal::ONE_HUNDRED))
                .flatten()
                .map(|y| money(y.round_dp(2)));
            (
                period(start, end, t.rate),
                interest(balances, t.rate, start, today).map(money),
                period(prev_start, prev_end, t.rate),
                yearly,
            )
        }
        _ => (None, None, None, None),
    };
    Ok(InterestSummary {
        terms,
        current,
        accrued,
        previous,
        yearly_estimate: yearly,
        received_12m: money(received_12m),
        received: money(received),
        taxes: money(taxes),
        effective_rate: effective,
    })
}

/// Books the interest of every account with automatic booking for each
/// period that ended before `today` and was not booked yet. Returns how
/// many bookings it made.
pub async fn book_due(db: &SqlitePool, today: NaiveDate) -> anyhow::Result<usize> {
    let accounts: Vec<(String,)> = sqlx::query_as(
        "SELECT id FROM accounts
         WHERE interest_auto = 1 AND interest_rate IS NOT NULL AND interest_interval IS NOT NULL
             AND interest_booked_until IS NOT NULL AND archived = 0
             -- A bank connection books the real interest.
             AND id NOT IN (SELECT account_id FROM bank_accounts)",
    )
    .fetch_all(db)
    .await?;
    let mut booked = 0;
    for (id,) in accounts {
        let result = async {
            let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
            let n = book_account(&mut tx, &id, today).await?;
            tx.commit().await?;
            ApiResult::Ok(n)
        };
        match result.await {
            Ok(n) => booked += n,
            Err(e) => {
                tracing::warn!(account = %id, error = %e.for_log(), "automatic interest booking failed")
            }
        }
    }
    Ok(booked)
}

/// Needs a transaction. It reads the terms again, as they may have changed
/// meanwhile.
pub(crate) async fn book_account(db: &mut SqliteConnection, id: &str, today: NaiveDate) -> ApiResult<usize> {
    type Terms = (Option<String>, Option<String>, bool, Option<String>);
    let row: Option<Terms> = sqlx::query_as(
        "SELECT interest_rate, interest_interval, interest_auto, interest_booked_until
         FROM accounts WHERE id = ? AND archived = 0
             AND id NOT IN (SELECT account_id FROM bank_accounts)",
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await?;
    let Some((Some(rate), Some(interval), true, Some(until))) = row else {
        return Ok(0);
    };
    let rate = decimal(&rate)?;
    let interval: InterestInterval = from_db(&interval)?;
    let mut until = date(&until)?;
    let account_id = parse_uuid(id)?;
    let mut balances = load_balances(db, account_id).await?;
    let mut booked = 0;
    // A server that was off for long catches up, within reason.
    for _ in 0..240 {
        let Some((start, end)) = next_range(interval, until) else {
            break;
        };
        if end >= today {
            break;
        }
        let amount = interest(&balances, rate, start, end)
            .ok_or_else(|| AppError::invalid("the balance is too large to compute interest"))?;
        // Interest the bank or the user booked for this period already.
        let (from, to) = booking_window(start, end);
        let (already,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM bookings WHERE account_id = ? AND kind = 'interest' AND day >= ? AND day <= ?",
        )
        .bind(id)
        .bind(day_text(from))
        .bind(day_text(to))
        .fetch_one(&mut *db)
        .await?;
        if amount > Decimal::ZERO && already == 0 {
            let applied = shift_balance(db, account_id, end, amount).await?;
            if applied {
                balances = load_balances(db, account_id).await?;
            }
            sqlx::query(
                "INSERT INTO bookings
                     (id, account_id, kind, day, amount, source, balance_applied, covers_from, covers_to)
                 VALUES (?, ?, 'interest', ?, ?, 'calculated', ?, ?, ?)",
            )
            .bind(Uuid::now_v7().to_string())
            .bind(id)
            .bind(day_text(end))
            .bind(amount.normalize().to_string())
            .bind(applied)
            .bind(day_text(start))
            .bind(day_text(end))
            .execute(&mut *db)
            .await?;
            booked += 1;
        }
        until = end;
    }
    sqlx::query("UPDATE accounts SET interest_booked_until = ? WHERE id = ?")
        .bind(day_text(until))
        .bind(id)
        .execute(&mut *db)
        .await?;
    Ok(booked)
}

/// Books due interest shortly after start and then every few hours.
pub fn spawn_scheduler(state: AppState) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(30)).await;
        let mut tick = tokio::time::interval(Duration::from_secs(6 * 3600));
        loop {
            tick.tick().await;
            let _inside = state.gate.enter().await;
            match book_due(&state.db, chrono::Utc::now().date_naive()).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(bookings = n, "interest booked"),
                Err(e) => tracing::error!(error = %e, "automatic interest booking failed"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::dec;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn booking(day: NaiveDate, amount: Decimal) -> Booking {
        Booking {
            id: Uuid::now_v7(),
            account_id: Uuid::nil(),
            kind: BookingKind::Interest,
            day,
            amount: Money::new(amount, Currency::EUR),
            taxes: None,
            note: None,
            source: "manual".into(),
            counterparty: None,
        }
    }

    #[test]
    fn summary_of_a_savings_account() {
        let mut balances = BTreeMap::new();
        balances.insert(d(2025, 12, 31), dec!(12000));
        let terms = InterestTerms {
            rate: dec!(3),
            interval: InterestInterval::Monthly,
            auto_book: false,
        };
        let bookings = vec![
            booking(d(2026, 2, 1), dec!(30.58)),
            booking(d(2026, 3, 1), dec!(27.62)),
        ];
        let s = summarize(d(2026, 3, 10), Currency::EUR, Some(terms), &balances, &bookings).unwrap();
        let current = s.current.unwrap();
        assert_eq!((current.start, current.end), (d(2026, 3, 1), d(2026, 3, 31)));
        // 10 days of 12,000 at 3 %.
        assert_eq!(s.accrued.unwrap().amount, dec!(9.86));
        assert_eq!(current.estimate.amount, dec!(30.58));
        assert_eq!(current.booked, None);
        let previous = s.previous.unwrap();
        assert_eq!((previous.start, previous.end), (d(2026, 2, 1), d(2026, 2, 28)));
        assert_eq!(previous.estimate.amount, dec!(27.62));
        // Credited on 1 March: counts for February.
        assert_eq!(previous.booked.unwrap().amount, dec!(27.62));
        assert_eq!(s.yearly_estimate.unwrap().amount, dec!(360));
        assert_eq!(s.received.amount, dec!(58.20));
        // 58.20 over 70 days of 12,000, a year: 2.53 %.
        assert_eq!(s.effective_rate, Some(dec!(2.53)));
    }

    #[test]
    fn no_terms_no_estimates() {
        let s = summarize(d(2026, 3, 10), Currency::EUR, None, &BTreeMap::new(), &[]).unwrap();
        assert!(s.current.is_none() && s.previous.is_none() && s.accrued.is_none());
        assert_eq!(s.received.amount, Decimal::ZERO);
        assert_eq!(s.effective_rate, None);
    }

    #[test]
    fn huge_amounts_give_errors_or_no_estimates() {
        let terms = InterestTerms {
            rate: dec!(10),
            interval: InterestInterval::Monthly,
            auto_book: false,
        };
        let mut balances = BTreeMap::new();
        balances.insert(d(2026, 1, 1), Decimal::MAX);
        let s = summarize(d(2026, 3, 10), Currency::EUR, Some(terms), &balances, &[]).unwrap();
        // Not a zero estimate: no period, no yearly estimate.
        assert!(s.current.is_none() && s.previous.is_none());
        assert_eq!(s.yearly_estimate, None);

        let bookings = vec![
            booking(d(2026, 3, 2), Decimal::MAX),
            booking(d(2026, 3, 3), Decimal::MAX),
        ];
        assert!(summarize(d(2026, 3, 10), Currency::EUR, None, &BTreeMap::new(), &bookings).is_err());
    }

    #[test]
    fn ranges_never_span_two_periods() {
        let q = InterestInterval::Quarterly;
        // Aligned: the whole quarter.
        assert_eq!(
            next_range(q, d(2026, 3, 31)),
            Some((d(2026, 4, 1), d(2026, 6, 30)))
        );
        // Monthly until April, then quarterly: May alone, then June alone,
        // then the next quarter.
        assert_eq!(
            next_range(q, d(2026, 4, 30)),
            Some((d(2026, 5, 1), d(2026, 5, 31)))
        );
        assert_eq!(
            next_range(q, d(2026, 5, 31)),
            Some((d(2026, 6, 1), d(2026, 6, 30)))
        );
        assert_eq!(
            next_range(q, d(2026, 6, 30)),
            Some((d(2026, 7, 1), d(2026, 9, 30)))
        );
    }
}
