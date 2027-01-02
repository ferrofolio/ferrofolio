//! CSV import: broker exports into a securities account (buys, sells,
//! dividends) and bank statements into a cash account (bookings, and the
//! balance where the file has one).
//!
//! Columns are found by their headers, in German or English; a mapping in
//! the request corrects the detection. A dry run shows what would happen.
//! Every row gets an id from its content, so importing the same file again
//! (or an overlapping one) adds nothing twice.

pub mod parse;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use axum::Json;
use axum::extract::{Path, State};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::NaiveDate;
use ferrofolio_core::{AccountKind, Action, AssetClass};
use ferrofolio_types::portfolio::{
    BookingKind, ColumnMapping, CreateHolding, CreateTransaction, DateOrder, DecimalMark, ImportReport,
    ImportRequest, ImportRow, ImportStatus, ImportTarget, PriceMode, TransactionKind,
};
use rust_decimal::Decimal;
use sha2::{Digest, Sha256};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use self::parse::Table;
use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError, JsonBody};
use crate::portfolios::authorize;
use crate::util::{MAX_FIGURE, day_to_db, decimal_to_db, from_db, to_db};

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(import))
        .layer(axum::extract::DefaultBodyLimit::max(MAX_REQUEST))
}

/// At most this much CSV.
const MAX_BYTES: usize = 5 * 1024 * 1024;

/// The request carries the file in base64, a third larger.
pub const MAX_REQUEST: usize = MAX_BYTES / 3 * 4 + 64 * 1024;

/// Whether the mapping names a column; an empty name means "none".
fn set(column: &Option<String>) -> bool {
    column.as_ref().is_some_and(|c| !c.is_empty())
}

fn hash(parts: &[&str]) -> String {
    let digest = Sha256::digest(parts.join("\u{1f}").as_bytes());
    digest.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// Gives identical rows of one file distinct ids (two equal card payments
/// on a day are two payments), stable across imports of the same file.
#[derive(Default)]
struct Ids(HashMap<String, u32>);

impl Ids {
    fn next(&mut self, base: String) -> String {
        let n = self.0.entry(base.clone()).or_default();
        *n += 1;
        format!("csv:{base}:{n}")
    }
}

/// Reads one row through the mapping.
struct Row<'a> {
    table: &'a Table,
    fields: &'a [String],
}

impl Row<'_> {
    fn get(&self, column: &Option<String>) -> Option<&str> {
        let column = column.as_ref().filter(|c| !c.is_empty())?;
        let i = self.table.headers.iter().position(|h| h == column)?;
        self.fields.get(i).map(String::as_str).filter(|s| !s.is_empty())
    }

    fn number(&self, column: &Option<String>) -> Result<Option<Decimal>, String> {
        match self.get(column) {
            None => Ok(None),
            Some(s) => match self.table.number(s) {
                None => Err(format!("{s:?} is not a number")),
                Some(n) if n.abs() > MAX_FIGURE => Err(format!("{s:?} is too large")),
                Some(n) => Ok(Some(n)),
            },
        }
    }
}

fn transaction_kind(text: &str) -> Option<Option<TransactionKind>> {
    let t = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    if has(&["storno", "cancel", "reversal", "rueckbuchung", "rückbuchung"]) {
        // A reversal undoes a row; it is not a trade of its own.
        Some(None)
    } else if has(&["verkauf", "sell", "sale"]) {
        Some(Some(TransactionKind::Sell))
    } else if has(&[
        "kauf",
        "buy",
        "purchase",
        "sparplan",
        "savings plan",
        "einbuchung",
    ]) {
        Some(Some(TransactionKind::Buy))
    } else if has(&[
        "dividend",
        "ausschuettung",
        "ausschüttung",
        "ertrag",
        "distribution",
    ]) {
        Some(Some(TransactionKind::Dividend))
    } else if t.trim().is_empty() {
        None
    } else {
        // Deposits, interest, fees ... of a broker export: not a trade.
        Some(None)
    }
}

fn booking_kind(kind: Option<&str>, note: Option<&str>, amount: Decimal) -> BookingKind {
    let text = format!("{} {}", kind.unwrap_or_default(), note.unwrap_or_default()).to_lowercase();
    if amount > Decimal::ZERO && (text.contains("zins") || text.contains("interest")) {
        BookingKind::Interest
    } else if amount < Decimal::ZERO
        && (text.contains("entgelt")
            || text.contains("gebuehr")
            || text.contains("gebühr")
            || text
                .split(|c: char| !c.is_alphanumeric())
                .any(|w| w == "fee" || w == "fees"))
    {
        BookingKind::Fee
    } else if amount < Decimal::ZERO {
        BookingKind::Withdrawal
    } else {
        BookingKind::Deposit
    }
}

fn is_isin(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 12
        && b[..2].iter().all(u8::is_ascii_uppercase)
        && b[2..11].iter().all(u8::is_ascii_alphanumeric)
        && b[11].is_ascii_digit()
}

fn guess_class(name: &str) -> AssetClass {
    let n = name.to_lowercase();
    if [
        "etf",
        "ishares",
        "vanguard",
        "xtrackers",
        "ucits",
        "msci",
        "amundi",
        "lyxor",
        "spdr",
    ]
    .iter()
    .any(|w| n.contains(w))
    {
        AssetClass::Etf
    } else if n.contains("fonds") || n.contains("fund") {
        AssetClass::Fund
    } else if n.contains("bitcoin") || n.contains("ethereum") {
        AssetClass::Crypto
    } else {
        AssetClass::Stock
    }
}

fn row(line: u32) -> ImportRow {
    ImportRow {
        line,
        status: ImportStatus::New,
        message: None,
        day: None,
        kind: None,
        label: None,
        quantity: None,
        amount: None,
    }
}

fn error(mut r: ImportRow, message: impl Into<String>) -> ImportRow {
    r.status = ImportStatus::Error;
    r.message = Some(message.into());
    r
}

/// Import a CSV file into an account: transactions into a securities
/// account, bookings into a cash account.
#[utoipa::path(
    post,
    path = "/api/v1/portfolios/{id}/accounts/{account_id}/import",
    tag = "accounts",
    params(
        ("id" = Uuid, Path, description = "Portfolio id"),
        ("account_id" = Uuid, Path, description = "Account id")
    ),
    request_body = ImportRequest,
    responses(
        (status = 200, description = "What was (or would be) imported", body = ImportReport),
        (status = 422, description = "Not a readable CSV file, or (unless it is a dry run) a needed column is missing")
    ),
    security(("session" = []))
)]
pub async fn import(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, account_id)): Path<(Uuid, Uuid)>,
    JsonBody(req): JsonBody<ImportRequest>,
) -> ApiResult<Json<ImportReport>> {
    authorize(&state.db, id, &user, Action::EditData).await?;
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT kind, currency FROM accounts WHERE id = ? AND portfolio_id = ?")
            .bind(account_id.to_string())
            .bind(id.to_string())
            .fetch_optional(&state.db)
            .await?;
    let (kind, _) = row.ok_or(AppError::NotFound("account"))?;
    let kind: AccountKind = from_db(&kind)?;
    let bytes = STANDARD
        .decode(req.content.trim())
        .map_err(|_| AppError::invalid("content must be base64"))?;
    if bytes.len() > MAX_BYTES {
        return Err(AppError::invalid("the file is larger than 5 MB"));
    }
    let mut table = parse::table(&parse::decode(&bytes)).map_err(AppError::invalid)?;
    let mapping = parse::mapping(&table.headers, req.mapping.as_ref());
    table.settle(&mapping, req.decimal_mark, req.date_order);
    if req.target == ImportTarget::Transactions
        && kind != AccountKind::Brokerage
        && kind != AccountKind::Other
    {
        return Err(AppError::invalid("transactions go into a securities account"));
    }
    if let Some(problem) = missing_column(req.target, &mapping) {
        if !req.dry_run {
            return Err(AppError::invalid(problem));
        }
        let mut preview = report(&table, mapping, true, Vec::new());
        preview.problem = Some(problem.to_owned());
        return Ok(Json(preview));
    }
    let run = async |table: &Table, dry_run: bool| {
        let mapping = mapping.clone();
        match req.target {
            ImportTarget::Transactions => transactions(&state, id, account_id, table, mapping, dry_run).await,
            ImportTarget::Bookings => bookings(&state, account_id, table, mapping, dry_run).await,
        }
    };
    let mut report = run(&table, req.dry_run).await?;
    if req.dry_run {
        // A row's id comes from its values, so rows imported with another
        // reading of the file are not recognized as duplicates.
        let mut otherwise = HashSet::new();
        for other in other_readings(&table, &mapping) {
            let lines = run(&other, true).await?.rows;
            otherwise.extend(
                lines
                    .iter()
                    .filter(|r| r.status == ImportStatus::Duplicate)
                    .map(|r| r.line),
            );
        }
        report.imported_otherwise = report
            .rows
            .iter()
            .filter(|r| r.status == ImportStatus::New && otherwise.contains(&r.line))
            .count() as u32;
    }
    Ok(Json(report))
}

/// The table with its unclear numbers and dates read in every other way, also
/// as older versions did.
fn other_readings(table: &Table, mapping: &ColumnMapping) -> Vec<Table> {
    let mut marks = vec![table.decimal_mark];
    let mut zeros = vec![false];
    if table.has_grouped_zeros(mapping) {
        zeros.push(true);
    }
    if table.has_unclear_numbers(mapping) || zeros.len() > 1 {
        marks = vec![DecimalMark::Comma, DecimalMark::Point];
    }
    let mut orders = vec![table.date_order];
    if table.has_unclear_dates(mapping) {
        orders = vec![DateOrder::DayFirst, DateOrder::MonthFirst];
    }
    let mut readings = Vec::new();
    for &decimal_mark in &marks {
        for &date_order in &orders {
            for &grouped_zeros in &zeros {
                if (decimal_mark, date_order, grouped_zeros) != (table.decimal_mark, table.date_order, false)
                {
                    readings.push(Table {
                        decimal_mark,
                        date_order,
                        grouped_zeros,
                        ..table.clone()
                    });
                }
            }
        }
    }
    readings
}

fn report(table: &Table, mapping: ColumnMapping, dry_run: bool, rows: Vec<ImportRow>) -> ImportReport {
    let count = |s: ImportStatus| rows.iter().filter(|r| r.status == s).count() as u32;
    ImportReport {
        dry_run,
        columns: table.headers.clone(),
        imported: count(ImportStatus::New),
        duplicates: count(ImportStatus::Duplicate),
        skipped: count(ImportStatus::Skipped),
        errors: count(ImportStatus::Error),
        decimal_mark: table.decimal_mark,
        date_order: table.date_order,
        unclear_numbers: !table.decimal_mark_known && table.has_unclear_numbers(&mapping),
        unclear_dates: !table.date_order_known && table.has_unclear_dates(&mapping),
        imported_otherwise: 0,
        mapping,
        rows,
        new_positions: Vec::new(),
        balances: 0,
        kept_by_hand: Vec::new(),
        problem: None,
    }
}

fn missing_column(target: ImportTarget, mapping: &ColumnMapping) -> Option<&'static str> {
    let named = set(&mapping.isin) || set(&mapping.name);
    match target {
        _ if !set(&mapping.date) => Some("no date column found; set it in the mapping"),
        ImportTarget::Transactions if !named => Some("no ISIN or name column found; set one in the mapping"),
        ImportTarget::Bookings if !set(&mapping.amount) => {
            Some("no amount column found; set it in the mapping")
        }
        _ => None,
    }
}

/// A trade or dividend read from a row.
struct Trade {
    line: u32,
    day: NaiveDate,
    kind: TransactionKind,
    isin: Option<String>,
    name: Option<String>,
    quantity: Option<Decimal>,
    price: Option<Decimal>,
    amount: Option<Decimal>,
    fees: Option<Decimal>,
    taxes: Option<Decimal>,
    note: Option<String>,
    id: String,
}

fn read_trade(
    table: &Table,
    m: &ColumnMapping,
    line: u32,
    fields: &[String],
    ids: &mut Ids,
) -> Result<Option<Trade>, String> {
    let r = Row { table, fields };
    let given_kind = r.get(&m.kind).map(transaction_kind);
    if let Some(Some(None)) = given_kind {
        return Ok(None);
    }
    let day = r
        .get(&m.date)
        .and_then(|d| parse::date(d, table.date_order))
        .ok_or_else(|| format!("no valid date in {:?}", r.get(&m.date).unwrap_or_default()))?;
    let quantity = r.number(&m.quantity)?;
    let amount = r.number(&m.amount)?;
    let kind = match given_kind {
        Some(Some(Some(k))) => k,
        Some(Some(None)) => return Ok(None),
        // Without a kind: the sign says it.
        _ => match (quantity, amount) {
            (Some(q), _) if q < Decimal::ZERO => TransactionKind::Sell,
            (Some(q), _) if q > Decimal::ZERO => TransactionKind::Buy,
            (None, Some(a)) if a > Decimal::ZERO => TransactionKind::Dividend,
            _ => return Err("cannot tell whether this is a buy, sell or dividend".into()),
        },
    };
    let isin = r.get(&m.isin).map(|s| s.trim().to_ascii_uppercase());
    if let Some(i) = &isin
        && !is_isin(i)
    {
        return Err(format!("{i:?} is not an ISIN"));
    }
    let name = r.get(&m.name).map(str::to_owned);
    if isin.is_none() && name.is_none() {
        return Err("no ISIN and no name".into());
    }
    let abs = |v: Option<Decimal>| v.map(|v| v.abs()).filter(|v| !v.is_zero());
    let t = Trade {
        line,
        day,
        kind,
        quantity: abs(quantity),
        price: abs(r.number(&m.price)?),
        amount: abs(amount),
        fees: abs(r.number(&m.fees)?),
        taxes: abs(r.number(&m.taxes)?),
        note: r.get(&m.note).map(|n| n.chars().take(200).collect()),
        id: String::new(),
        isin,
        name,
    };
    // The whole note (often an order number) tells equal trades apart.
    let base = hash(&[
        r.get(&m.note).unwrap_or_default(),
        &t.day.to_string(),
        &to_db(&t.kind),
        t.isin.as_deref().unwrap_or_default(),
        t.name.as_deref().unwrap_or_default(),
        &t.quantity.map(decimal_to_db).unwrap_or_default(),
        &t.amount.or(t.price).map(decimal_to_db).unwrap_or_default(),
    ]);
    Ok(Some(Trade {
        id: ids.next(base),
        ..t
    }))
}

/// Units of a position while the preview goes through the file, whose trades
/// are sorted by day.
#[derive(Default)]
struct Stock {
    held: Decimal,
    /// Changes by recorded transactions the file has not reached yet, oldest
    /// first; sales are negative.
    later: VecDeque<(NaiveDate, Decimal)>,
}

impl Stock {
    /// Takes the trade in, or says why the import would refuse it.
    fn record(&mut self, t: &Trade) -> Result<(), String> {
        while let Some((_, change)) = self.later.pop_front_if(|(day, _)| *day <= t.day) {
            self.held = self.held.saturating_add(change);
        }
        let q = t.quantity.unwrap_or_default();
        match t.kind {
            TransactionKind::Buy => {
                self.held = self.held.checked_add(q).ok_or("too many units")?;
            }
            TransactionKind::Sell => {
                // Sales recorded for later days need their units as well.
                let mut left = self.held;
                for (day, change) in [(t.day, -q)].iter().chain(&self.later) {
                    if left.saturating_add(*change) < Decimal::ZERO {
                        return Err(format!(
                            "on {} only {} units were held, not {}",
                            day.format("%d.%m.%Y"),
                            left.normalize(),
                            change.abs().normalize()
                        ));
                    }
                    left = left.saturating_add(*change);
                }
                self.held -= q;
            }
            TransactionKind::Dividend => {}
        }
        Ok(())
    }
}

async fn transactions(
    state: &AppState,
    portfolio: Uuid,
    account: Uuid,
    table: &Table,
    mapping: ColumnMapping,
    dry_run: bool,
) -> ApiResult<ImportReport> {
    let mut ids = Ids::default();
    let mut out: Vec<ImportRow> = Vec::new();
    let mut trades = Vec::new();
    for (line, fields) in &table.rows {
        match read_trade(table, &mapping, *line, fields, &mut ids) {
            Ok(Some(t)) => trades.push(t),
            Ok(None) => {
                let mut r = row(*line);
                r.status = ImportStatus::Skipped;
                r.message = Some("not a buy, sell or dividend".into());
                out.push(r);
            }
            Err(e) => out.push(error(row(*line), e)),
        }
    }
    // Oldest first, so sales come after the buys they sell. Files that list
    // the newest first are turned round, so trades of one day keep their
    // order in time.
    if trades
        .first()
        .zip(trades.last())
        .is_some_and(|(a, b)| a.day > b.day)
    {
        trades.reverse();
    }
    trades.sort_by_key(|t| t.day);

    type Position = (String, String, Option<String>, String, Option<String>, bool);
    // One snapshot, so a ledger started meanwhile is not counted on top of the
    // quantity it was started with.
    let mut snapshot = state.db.begin().await?;
    let existing: Vec<Position> = sqlx::query_as(
        "SELECT id, name, isin, quantity, cost_basis,
                NOT EXISTS (SELECT 1 FROM transactions t WHERE t.holding_id = holdings.id)
         FROM holdings WHERE account_id = ?",
    )
    .bind(account.to_string())
    .fetch_all(&mut *snapshot)
    .await?;
    let mut by_isin: HashMap<String, Option<Uuid>> = HashMap::new();
    let mut by_name: HashMap<String, (Option<Uuid>, Option<String>)> = HashMap::new();
    // Units held, for the preview: by position id, or by ISIN or name for
    // positions the import would create.
    let mut held: HashMap<String, Stock> = HashMap::new();
    // Positions with units but no ledger, by id, with their name and what
    // keeps a ledger from being started.
    let mut by_hand: HashMap<Uuid, (String, Option<String>)> = HashMap::new();
    for (hid, name, isin, quantity, cost, no_ledger) in existing {
        let quantity: Decimal = quantity.parse().unwrap_or_default();
        if no_ledger {
            held.entry(hid.clone()).or_default().held = quantity;
        }
        let hid = Uuid::parse_str(&hid).ok();
        if let Some(h) = hid
            && no_ledger
            && quantity > Decimal::ZERO
        {
            let cost = cost.and_then(|c| c.parse().ok());
            let refused = crate::transactions::opening(quantity, cost).err();
            by_hand.insert(h, (name.clone(), refused.map(|e| e.to_string())));
        }
        let isin = isin.map(|i| i.to_ascii_uppercase());
        if let Some(isin) = &isin {
            by_isin.insert(isin.clone(), hid);
        }
        by_name.insert(name.to_lowercase(), (hid, isin));
    }
    if dry_run {
        let recorded: Vec<(String, String, String, String)> = sqlx::query_as(
            "SELECT t.holding_id, t.day, t.kind, t.quantity
             FROM transactions t JOIN holdings h ON h.id = t.holding_id
             WHERE h.account_id = ? AND t.quantity IS NOT NULL ORDER BY t.day, t.created_at, t.id",
        )
        .bind(account.to_string())
        .fetch_all(&mut *snapshot)
        .await?;
        for (hid, day, kind, quantity) in recorded {
            let quantity: Decimal = quantity.parse().unwrap_or_default();
            let change = match from_db(&kind)? {
                TransactionKind::Buy => quantity,
                TransactionKind::Sell => -quantity,
                TransactionKind::Dividend => continue,
            };
            held.entry(hid)
                .or_default()
                .later
                .push_back((crate::transactions::day(&day)?, change));
        }
    }
    snapshot.commit().await?;
    let mut new_positions = Vec::new();
    let mut kept_by_hand = Vec::new();
    let mut created: Vec<(Uuid, String)> = Vec::new();
    let mut instruments: Vec<Uuid> = Vec::new();
    for t in trades {
        let mut r = row(t.line);
        r.day = Some(t.day);
        r.kind = Some(to_db(&t.kind));
        r.label = t.name.clone().or_else(|| t.isin.clone());
        r.quantity = t.quantity;
        r.amount = t
            .amount
            .or_else(|| Some(t.quantity?.checked_mul(t.price?)?.round_dp(2)));
        // With quantity and price, the amount may include fees: leave it out.
        let amount = if t.kind != TransactionKind::Dividend && t.quantity.is_some() && t.price.is_some() {
            None
        } else {
            t.amount
        };
        let req = CreateTransaction {
            kind: t.kind,
            day: Some(t.day),
            quantity: if t.kind == TransactionKind::Dividend {
                None
            } else {
                t.quantity
            },
            price: if t.kind == TransactionKind::Dividend {
                None
            } else {
                t.price
            },
            amount,
            fees: t.fees,
            taxes: t.taxes,
            note: t.note.clone(),
        };
        if let Err(e) = crate::transactions::figures(&req) {
            out.push(error(r, e.to_string()));
            continue;
        }
        // By name only where the ISINs don't differ: share classes (Acc,
        // Dist) often have the same name.
        let known = t.isin.as_ref().and_then(|i| by_isin.get(i)).copied().or_else(|| {
            let (h, isin) = by_name.get(&t.name.as_ref()?.to_lowercase())?;
            match (isin, &t.isin) {
                (Some(a), Some(b)) if a != b => None,
                _ => Some(*h),
            }
        });
        let holding = match known {
            Some(h) => h,
            None => {
                let name = t.name.clone().or_else(|| t.isin.clone()).unwrap_or_default();
                if t.kind != TransactionKind::Buy {
                    out.push(error(r, format!("{name} is not in this account")));
                    continue;
                }
                let new = CreateHolding {
                    name: name.clone(),
                    isin: t.isin.clone(),
                    symbol: None,
                    asset_class: guess_class(&name),
                    quantity: Decimal::ZERO,
                    cost_basis: None,
                    // Until quotes arrive, the trade's price.
                    price: t.price,
                    price_as_of: t.price.map(|_| t.day),
                    price_mode: Some(PriceMode::Auto),
                };
                let added = if dry_run {
                    // A stand-in id, so rows naming the position by ISIN or
                    // by name count its units together.
                    crate::investments::check_holding(new).map(|_| Uuid::now_v7())
                } else {
                    crate::investments::insert_holding(state, account, new)
                        .await
                        .map(|(h, instrument)| {
                            created.push((h, name.clone()));
                            instruments.extend(instrument);
                            h
                        })
                };
                let holding = match added {
                    Ok(h) => Some(h),
                    Err(e) => {
                        out.push(error(r, format!("cannot add the position: {e}")));
                        continue;
                    }
                };
                new_positions.push(name.clone());
                if let Some(i) = &t.isin {
                    by_isin.insert(i.clone(), holding);
                }
                if let Some(n) = &t.name {
                    by_name.insert(n.to_lowercase(), (holding, t.isin.clone()));
                }
                holding
            }
        };
        if let Some((name, _)) = holding.and_then(|h| by_hand.get(&h))
            && !kept_by_hand.contains(name)
        {
            kept_by_hand.push(name.clone());
        }
        let key = match holding {
            Some(h) => h.to_string(),
            None => t
                .isin
                .clone()
                .or_else(|| t.name.as_ref().map(|n| n.to_lowercase()))
                .unwrap_or_default(),
        };
        let Some(holding) = holding else {
            // Dry run: a position that would be created holds nothing yet.
            match held.entry(key).or_default().record(&t) {
                Err(e) => out.push(error(r, e)),
                Ok(()) => out.push(r),
            }
            continue;
        };
        let seen = sqlx::query("SELECT 1 FROM transactions WHERE holding_id = ? AND external_id = ?")
            .bind(holding.to_string())
            .bind(&t.id)
            .fetch_optional(&state.db)
            .await?;
        if seen.is_some() {
            r.status = ImportStatus::Duplicate;
            out.push(r);
            continue;
        }
        if dry_run {
            let refused = by_hand.get(&holding).and_then(|(_, refused)| refused.clone());
            match refused.map_or_else(|| held.entry(key).or_default().record(&t), Err) {
                Err(e) => out.push(error(r, e)),
                Ok(()) => out.push(r),
            }
            continue;
        }
        match crate::transactions::record(&state.db, portfolio, holding, req, "csv", Some(&t.id)).await {
            Ok(Some(_)) => out.push(r),
            Ok(None) => {
                r.status = ImportStatus::Duplicate;
                out.push(r);
            }
            Err(e) => out.push(error(r, e.to_string())),
        }
    }
    // A position added for rows that then all failed is not left behind.
    // One that someone has taken up meanwhile (units, cost, a savings
    // plan) stays.
    for (h, name) in created {
        let gone = sqlx::query(
            "DELETE FROM holdings WHERE id = ? AND quantity = '0' AND cost_basis IS NULL
                 AND NOT EXISTS (SELECT 1 FROM transactions WHERE holding_id = holdings.id)
                 AND NOT EXISTS (SELECT 1 FROM savings_plans WHERE holding_id = holdings.id)",
        )
        .bind(h.to_string())
        .execute(&state.db)
        .await?;
        if gone.rows_affected() > 0 {
            new_positions.retain(|n| *n != name);
        }
    }
    // Quotes of new positions are fetched afterwards, so a long file does
    // not wait for them; until then the positions show their trade prices.
    if !instruments.is_empty() {
        let (db, market, gate) = (state.db.clone(), state.market.clone(), state.gate.clone());
        tokio::spawn(async move {
            for i in instruments {
                let _inside = gate.enter().await;
                crate::market::refresh_instrument(&db, &market, i).await;
            }
        });
    }
    out.sort_by_key(|r| r.line);
    let mut rep = report(table, mapping, dry_run, out);
    new_positions.dedup();
    rep.new_positions = new_positions;
    rep.kept_by_hand = kept_by_hand;
    Ok(rep)
}

async fn bookings(
    state: &AppState,
    account: Uuid,
    table: &Table,
    mapping: ColumnMapping,
    dry_run: bool,
) -> ApiResult<ImportReport> {
    let mut ids = Ids::default();
    let mut out = Vec::new();
    // Balance per day: the one after the day's last row.
    let mut balances: Vec<(NaiveDate, Decimal)> = Vec::new();
    for (line, fields) in &table.rows {
        let r = Row { table, fields };
        let mut item = row(*line);
        let Some(day) = r
            .get(&mapping.date)
            .and_then(|d| parse::date(d, table.date_order))
        else {
            out.push(error(item, "no valid date"));
            continue;
        };
        item.day = Some(day);
        // A row with only a balance (e.g. a statement's closing line)
        // still records it.
        let balance = r.number(&mapping.balance).ok().flatten();
        let amount = match r.number(&mapping.amount) {
            Ok(Some(a)) if !a.is_zero() => a,
            Ok(_) => {
                balances.extend(balance.map(|b| (day, b)));
                item.status = ImportStatus::Skipped;
                item.message = Some(
                    if balance.is_some() {
                        "only a balance"
                    } else {
                        "no amount"
                    }
                    .into(),
                );
                out.push(item);
                continue;
            }
            Err(e) => {
                out.push(error(item, e));
                continue;
            }
        };
        let note = r.get(&mapping.note).map(|n| {
            n.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(200)
                .collect::<String>()
        });
        let counterparty = r
            .get(&mapping.counterparty)
            .map(|c| c.chars().take(140).collect::<String>());
        let kind = booking_kind(r.get(&mapping.kind), note.as_deref(), amount);
        let taxes = match r.number(&mapping.taxes) {
            Ok(t) => t.map(|t| t.abs()).filter(|t| !t.is_zero()),
            Err(e) => {
                out.push(error(item, e));
                continue;
            }
        };
        // Only interest carries taxes, as with bookings entered by hand.
        let taxes = taxes.filter(|_| kind == BookingKind::Interest);
        if taxes.is_some_and(|t| t > amount.abs()) {
            out.push(error(item, "taxes must be between 0 and the amount"));
            continue;
        }
        // Only from rows that are read, not from rows in error.
        balances.extend(balance.map(|b| (day, b)));
        item.kind = Some(to_db(&kind));
        item.label = counterparty.clone().or_else(|| note.clone());
        item.amount = Some(amount);
        // From the whole texts, before they are shortened for storage.
        let id = ids.next(hash(&[
            &day.to_string(),
            &decimal_to_db(amount),
            &r.get(&mapping.note)
                .unwrap_or_default()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            r.get(&mapping.counterparty).unwrap_or_default(),
            &taxes.map(decimal_to_db).unwrap_or_default(),
        ]));
        let seen =
            sqlx::query("SELECT 1 FROM bookings WHERE account_id = ? AND source = 'csv' AND external_id = ?")
                .bind(account.to_string())
                .bind(&id)
                .fetch_optional(&state.db)
                .await?;
        if seen.is_some() {
            item.status = ImportStatus::Duplicate;
            out.push(item);
            continue;
        }
        if kind == BookingKind::Interest
            && let Some(on) =
                crate::bookings::calculated_for(&mut *state.db.acquire().await?, account, day).await?
        {
            item.status = ImportStatus::Skipped;
            item.message = Some(format!(
                "the interest of this period was booked automatically on {on}"
            ));
            out.push(item);
            continue;
        }
        if !dry_run {
            // Interest only while no automatic credit covers the day, in the
            // same statement, so the scheduler cannot book it in between.
            let done = sqlx::query(
                "INSERT OR IGNORE INTO bookings (id, account_id, kind, day, amount, taxes, note, source, external_id,
                                                 counterparty)
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, 'csv', ?8, ?9
                 WHERE ?3 <> 'interest' OR NOT EXISTS (
                     SELECT 1 FROM bookings WHERE account_id = ?2 AND kind = 'interest'
                         AND source = 'calculated' AND covers_from IS NOT NULL
                         AND date(covers_from, '+7 days') <= ?4 AND date(covers_to, '+7 days') >= ?4)",
            )
            .bind(Uuid::now_v7().to_string())
            .bind(account.to_string())
            .bind(to_db(&kind))
            .bind(day_to_db(day))
            .bind(decimal_to_db(amount.abs()))
            .bind(taxes.map(decimal_to_db))
            .bind(&note)
            .bind(&id)
            .bind(&counterparty)
            .execute(&state.db)
            .await?;
            if done.rows_affected() == 0 {
                item.status = ImportStatus::Duplicate;
            }
        }
        out.push(item);
    }
    // Files list newest first or oldest first; within a day the row that
    // is last in time carries the day's closing balance.
    let newest_first = balances
        .first()
        .zip(balances.last())
        .is_some_and(|(a, b)| a.0 > b.0);
    let mut closing: BTreeMap<NaiveDate, Decimal> = BTreeMap::new();
    for (day, b) in &balances {
        if newest_first {
            closing.entry(*day).or_insert(*b);
        } else {
            closing.insert(*day, *b);
        }
    }
    let mut recorded = 0;
    if !dry_run {
        for (day, b) in &closing {
            // A balance recorded by hand or by the bank stays.
            let done = sqlx::query(
                "INSERT INTO balances (id, account_id, as_of, amount, source) VALUES (?, ?, ?, ?, 'csv')
                 ON CONFLICT (account_id, as_of) DO UPDATE SET
                     amount = excluded.amount, source = excluded.source
                 WHERE balances.source IN ('csv', 'calculated')",
            )
            .bind(Uuid::now_v7().to_string())
            .bind(account.to_string())
            .bind(day_to_db(*day))
            .bind(decimal_to_db(*b))
            .execute(&state.db)
            .await?;
            recorded += done.rows_affected() as u32;
        }
    } else {
        for day in closing.keys() {
            let kept: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM balances
                 WHERE account_id = ? AND as_of = ? AND source NOT IN ('csv', 'calculated')",
            )
            .bind(account.to_string())
            .bind(day_to_db(*day))
            .fetch_optional(&state.db)
            .await?;
            recorded += u32::from(kept.is_none());
        }
    }
    let mut rep = report(table, mapping, dry_run, out);
    rep.balances = recorded;
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_from_text() {
        assert_eq!(transaction_kind("Kauf"), Some(Some(TransactionKind::Buy)));
        assert_eq!(
            transaction_kind("Sparplanausführung"),
            Some(Some(TransactionKind::Buy))
        );
        assert_eq!(transaction_kind("Verkauf"), Some(Some(TransactionKind::Sell)));
        assert_eq!(
            transaction_kind("Dividende"),
            Some(Some(TransactionKind::Dividend))
        );
        assert_eq!(transaction_kind("Einzahlung"), Some(None));
        assert_eq!(transaction_kind("Storno Kauf"), Some(None));
        assert_eq!(
            booking_kind(None, Some("Kaffee"), -Decimal::ONE),
            BookingKind::Withdrawal
        );
        assert_eq!(
            booking_kind(None, Some("Monthly fee"), -Decimal::ONE),
            BookingKind::Fee
        );
        assert_eq!(
            booking_kind(None, Some("Habenzinsen"), Decimal::ONE),
            BookingKind::Interest
        );
        assert_eq!(
            booking_kind(Some("Entgelt"), None, -Decimal::ONE),
            BookingKind::Fee
        );
        assert_eq!(
            booking_kind(None, Some("Miete"), -Decimal::ONE),
            BookingKind::Withdrawal
        );
        assert_eq!(
            booking_kind(None, Some("Gehalt"), Decimal::ONE),
            BookingKind::Deposit
        );
    }

    #[test]
    fn identical_rows_get_distinct_ids() {
        let mut ids = Ids::default();
        let a = ids.next("x".into());
        let b = ids.next("x".into());
        assert_ne!(a, b);
        let mut again = Ids::default();
        assert_eq!(again.next("x".into()), a);
    }

    #[test]
    fn asset_classes_from_names() {
        assert_eq!(guess_class("iShares Core MSCI World UCITS ETF"), AssetClass::Etf);
        assert_eq!(guess_class("Apple Inc."), AssetClass::Stock);
    }
}
