//! CSV import on the detail page of an account: a broker export into a
//! securities account, a bank statement into a cash account.
//!
//! Choosing a file shows a preview (a dry run on the server) with the
//! detected columns; the columns can be corrected before importing.

use crate::t;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ferrofolio_types::Currency;
use ferrofolio_types::Money;
use ferrofolio_types::portfolio::{
    ColumnMapping, DateOrder, DecimalMark, ImportReport, ImportRequest, ImportRow, ImportStatus, ImportTarget,
};
use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

use crate::api;
use crate::format::{date_format, date_text, decimal_text, money, number};
use crate::i18n::Language;
use crate::problem::{Problem, backend_message};
use crate::ui::{
    Badge, BadgeVariant, Button, ButtonSize, ButtonVariant, Card, CardContent, CardDescription, CardHeader,
    CardTitle, ErrorAlert,
};

/// Rows shown in the preview; the counts cover the whole file.
const PREVIEW_ROWS: usize = 50;

/// Kept at page level, so the result survives the reload after an import.
#[derive(Clone, Copy)]
pub struct ImportState {
    file: RwSignal<Option<(String, String)>>,
    mapping: RwSignal<Option<ColumnMapping>>,
    /// How to read the file; `None` leaves it to the server.
    decimal_mark: RwSignal<Option<DecimalMark>>,
    date_order: RwSignal<Option<DateOrder>>,
    report: RwSignal<Option<ImportReport>>,
    /// Whether the column choices are unfolded; every choice draws them anew.
    columns_open: RwSignal<bool>,
    done: RwSignal<Option<String>>,
    /// Rows the last import could not take.
    failed: RwSignal<Vec<ImportRow>>,
    error: RwSignal<Option<Problem>>,
    pending: RwSignal<bool>,
    /// Counts requests, so only the answer to the latest one is shown.
    generation: RwSignal<u32>,
}

impl ImportState {
    pub fn new() -> Self {
        Self {
            file: RwSignal::new(None),
            mapping: RwSignal::new(None),
            decimal_mark: RwSignal::new(None),
            date_order: RwSignal::new(None),
            report: RwSignal::new(None),
            columns_open: RwSignal::new(false),
            done: RwSignal::new(None),
            failed: RwSignal::new(Vec::new()),
            error: RwSignal::new(None),
            pending: RwSignal::new(false),
            generation: RwSignal::new(0),
        }
    }

    fn reset(&self) {
        self.file.set(None);
        self.mapping.set(None);
        self.decimal_mark.set(None);
        self.date_order.set(None);
        self.report.set(None);
        self.columns_open.set(false);
        self.error.set(None);
    }
}

type Slot = fn(&mut ColumnMapping) -> &mut Option<String>;

/// The columns the user can set, per target.
fn slots(target: ImportTarget) -> Vec<(&'static str, Slot)> {
    match target {
        ImportTarget::Transactions => vec![
            (t!("Date"), |m| &mut m.date),
            (t!("Type"), |m| &mut m.kind),
            ("ISIN", |m| &mut m.isin),
            (t!("Name"), |m| &mut m.name),
            (t!("Units"), |m| &mut m.quantity),
            (t!("Price"), |m| &mut m.price),
            (t!("Amount"), |m| &mut m.amount),
            (t!("Fees"), |m| &mut m.fees),
            (t!("Taxes"), |m| &mut m.taxes),
        ],
        ImportTarget::Bookings => vec![
            (t!("Date"), |m| &mut m.date),
            (t!("Amount"), |m| &mut m.amount),
            (t!("Counterparty"), |m| &mut m.counterparty),
            (t!("Purpose"), |m| &mut m.note),
            (t!("Type"), |m| &mut m.kind),
            (t!("Taxes"), |m| &mut m.taxes),
            (t!("Balance after booking"), |m| &mut m.balance),
        ],
    }
}

fn kind_label(kind: &str) -> &str {
    match kind {
        "buy" => t!("Buy"),
        "sell" => t!("Sell"),
        "dividend" => t!("Dividend"),
        "interest" => t!("Interest"),
        "deposit" => t!("Deposit"),
        "withdrawal" => t!("Withdrawal"),
        "fee" => t!("Fee"),
        other => other,
    }
}

/// The server explains rows in English; these are the usual cases.
fn message_text(m: &str) -> String {
    let quoted = || m.split('"').nth(1).unwrap_or_default().to_owned();
    if m == "not a buy, sell or dividend" {
        t!("not a trade or dividend (e.g. a deposit or withdrawal)").into()
    } else if m.starts_with("no valid date") {
        t!("not a valid date").into()
    } else if m.ends_with("is not a number") {
        t!("“{value}” is not a number", value = quoted())
    } else if m == "amount is too large" {
        t!("amount is too large").into()
    } else if m == "price is too large" {
        t!("price is too large").into()
    } else if m.ends_with("is too large") {
        t!("“{value}” is too large", value = quoted())
    } else if m.ends_with("is not an ISIN") {
        t!("“{value}” is not an ISIN", value = quoted())
    } else if m == "no ISIN and no name" {
        t!("neither ISIN nor name").into()
    } else if m.starts_with("cannot tell whether") {
        t!("type unclear: buy, sell or dividend?").into()
    } else if m == "only a balance" {
        t!("only a balance").into()
    } else if m == "no amount" {
        t!("no amount").into()
    } else if let Some(rest) = m.strip_prefix("on ")
        && let Some((day, rest)) = rest.split_once(" only ")
        && let Some((held, rest)) = rest.split_once(" units were held, not ")
    {
        t!(
            "only {held} units were held on {day}, not {rest}",
            held = decimal_text(held),
            day = date_text(day),
            rest = decimal_text(rest)
        )
    } else if let Some(name) = m.strip_suffix(" is not in this account") {
        t!("{name} is not in this account", name)
    } else if m == "cannot add the position: name is longer than 120 characters" {
        t!("name is longer than 120 characters").into()
    } else if let Some(isin) = m
        .strip_prefix("cannot add the position: ")
        .and_then(|m| m.strip_suffix(" is not a valid ISIN"))
    {
        t!("{isin} is not a valid ISIN", isin)
    } else if m == "the position's quantity and cost are too far apart" {
        t!("the position's units and cost basis do not match").into()
    } else if m == "set the purchase cost of the position before recording transactions" {
        t!("the position has units without a purchase price: enter the cost basis first").into()
    } else if let Some(day) = m.strip_prefix("the interest of this period was booked automatically on ") {
        t!(
            "interest for this period was already booked automatically on {day}",
            day = date_text(day)
        )
    } else {
        m.to_owned()
    }
}

fn status_badge(s: ImportStatus) -> impl IntoView {
    let (text, variant) = match s {
        ImportStatus::New => (t!("new"), BadgeVariant::Default),
        ImportStatus::Duplicate => (t!("already there"), BadgeVariant::Secondary),
        ImportStatus::Skipped => (t!("skipped"), BadgeVariant::Outline),
        ImportStatus::Error => (t!("Error"), BadgeVariant::Destructive),
    };
    view! { <Badge variant>{text}</Badge> }
}

fn counts(r: &ImportReport, preview: bool) -> String {
    let mut parts = vec![if preview {
        t!("{n} new", n = r.imported)
    } else {
        t!("{n} imported", n = r.imported)
    }];
    if r.duplicates > 0 {
        parts.push(t!("{n} already there", n = r.duplicates));
    }
    if r.skipped > 0 {
        parts.push(t!("{n} skipped", n = r.skipped));
    }
    if r.errors > 0 {
        parts.push(t!("{n} with errors", n = r.errors));
    }
    if r.balances > 0 {
        parts.push(t!("{n} balances", n = r.balances));
    }
    parts.join(" · ")
}

async fn read_file(input: &web_sys::HtmlInputElement) -> Result<Option<(String, String)>, String> {
    let Some(file) = input.files().and_then(|f| f.get(0)) else {
        return Ok(None);
    };
    if file.size() > 5.0 * 1024.0 * 1024.0 {
        return Err(t!("The file is larger than 5 MB.").into());
    }
    let buffer = JsFuture::from(file.array_buffer())
        .await
        .map_err(|_| t!("The file could not be read.").to_owned())?;
    let bytes = js_sys::Uint8Array::new(&buffer).to_vec();
    Ok(Some((file.name(), STANDARD.encode(bytes))))
}

async fn run(
    pid: Uuid,
    aid: Uuid,
    target: ImportTarget,
    state: ImportState,
    dry_run: bool,
) -> Option<ImportReport> {
    let (_, content) = state.file.try_get_untracked()??;
    let req = ImportRequest {
        target,
        content,
        dry_run,
        mapping: state.mapping.get_untracked(),
        decimal_mark: state.decimal_mark.get_untracked(),
        date_order: state.date_order.get_untracked(),
    };
    state.generation.update(|g| *g += 1);
    let generation = state.generation.get_untracked();
    state.pending.set(true);
    let res =
        api::post::<_, ImportReport>(&format!("/api/v1/portfolios/{pid}/accounts/{aid}/import"), &req).await;
    // The page is gone, or a newer request was made meanwhile.
    if state.generation.try_get_untracked() != Some(generation) {
        return None;
    }
    let _ = state.pending.try_set(false);
    match res {
        Ok(r) => {
            let _ = state.error.try_set(None);
            Some(r)
        }
        Err(e) => {
            let _ = state.error.try_set(Some(Problem {
                message: e.message,
                details: e.details,
            }));
            None
        }
    }
}

fn preview(pid: Uuid, aid: Uuid, target: ImportTarget, state: ImportState) {
    spawn_local(async move {
        let generation = state.generation.get_untracked() + 1;
        let r = run(pid, aid, target, state, true).await;
        if state.generation.try_get_untracked() != Some(generation) {
            return;
        }
        if let Some(r) = &r {
            let _ = state.mapping.try_set(Some(r.mapping.clone()));
            let problem = r.problem.clone().map(|p| backend_message(&p));
            if problem.is_some() || r.unclear_numbers || r.unclear_dates {
                let _ = state.columns_open.try_set(true);
            }
            let _ = state.error.try_set(problem);
        }
        let _ = state.report.try_set(r);
    });
}

#[component]
pub fn ImportCard(
    pid: Uuid,
    aid: Uuid,
    /// Account name, for the export's file name.
    name: String,
    target: ImportTarget,
    currency: Currency,
    /// Viewers only get the export.
    can_edit: bool,
    reload: Callback<()>,
) -> impl IntoView {
    let state = expect_context::<ImportState>();
    let input = NodeRef::<leptos::html::Input>::new();
    let description = match (can_edit, target) {
        (false, _) => t!("All movements of this account as a CSV file, e.g. for Excel"),
        (true, ImportTarget::Transactions) => {
            t!(
                "Read buys, sells and dividends from an export of your bank or broker, or export all movements"
            )
        }
        (true, ImportTarget::Bookings) => {
            t!(
                "Read transactions from a statement of your bank, with balances if the file has them, or export all movements"
            )
        }
    };
    let exporting = RwSignal::new(false);
    let export = move |_| {
        let file = api::file_name(&name);
        exporting.set(true);
        spawn_local(async move {
            let res = api::download(
                &format!(
                    "/api/v1/portfolios/{pid}/accounts/{aid}/export?locale={}",
                    Language::current().code()
                ),
                &file,
            )
            .await;
            let _ = exporting.try_set(false);
            if let Err(e) = res {
                let _ = state.error.try_set(Some(e.into()));
            }
        });
    };
    let on_file = move |_| {
        let Some(el) = input.get() else { return };
        let el: web_sys::HtmlInputElement = el.unchecked_into();
        spawn_local(async move {
            state.done.set(None);
            state.failed.set(Vec::new());
            match read_file(&el).await {
                Ok(Some(file)) => {
                    state.reset();
                    state.file.set(Some(file));
                    preview(pid, aid, target, state);
                }
                Ok(None) => {}
                Err(e) => state.error.set(Some(e.into())),
            }
            el.set_value("");
        });
    };
    let import = move |_| {
        spawn_local(async move {
            let name = state.file.get_untracked().map(|f| f.0).unwrap_or_default();
            if let Some(r) = run(pid, aid, target, state, false).await {
                state.reset();
                state.done.set(Some(format!("{name}: {}", counts(&r, false))));
                state.failed.set(
                    r.rows
                        .into_iter()
                        .filter(|r| r.status == ImportStatus::Error)
                        .collect(),
                );
                reload.run(());
            }
        });
    };
    let choose = move |_| {
        if let Some(el) = input.get() {
            el.click();
        }
    };
    view! {
        <Card>
            <CardHeader>
                <div class="flex flex-wrap items-start justify-between gap-3">
                    <div class="grid min-w-0 flex-1 basis-56 gap-1.5">
                        <CardTitle>{if can_edit { t!("CSV import and export") } else { t!("CSV export") }}</CardTitle>
                        <CardDescription>{description}</CardDescription>
                    </div>
                    <div class="flex gap-2">
                        <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm disabled=exporting on_click=Callback::new(export)>
                            {t!("Export")}
                        </Button>
                        <Show when=move || can_edit>
                            <Button variant=ButtonVariant::Outline size=ButtonSize::Sm disabled=state.pending on_click=Callback::new(choose)>
                                {t!("Choose file")}
                            </Button>
                        </Show>
                    </div>
                    <input
                        node_ref=input
                        type="file"
                        accept=".csv,.txt,text/csv,text/plain"
                        class="hidden"
                        aria-label=t!("CSV file")
                        on:change=on_file
                    />
                </div>
            </CardHeader>
            <CardContent class="grid gap-4">
                {move || state.done.get().map(|d| view! {
                    <p role="status" class="bg-muted/40 rounded-md border px-3 py-2 text-sm">{d}</p>
                })}
                {move || {
                    let failed = state.failed.get();
                    (!failed.is_empty()).then(|| view! {
                        <div class="-mx-2 grid gap-0.5">
                            <p class="text-muted-foreground px-2 text-xs">{t!("Not imported:")}</p>
                            {failed.into_iter().map(|r| row(r, currency)).collect_view()}
                        </div>
                    })
                }}
                <ErrorAlert message=state.error.into() />
                {move || {
                    let file = state.file.get();
                    let r = state.report.get();
                    match (file, r) {
                        (None, _) => (can_edit && state.done.get().is_none()).then(|| view! {
                            <p class="text-muted-foreground text-sm">
                                {t!("Columns are recognized by their headers, in German or English. ")}
                                {t!("You see what will be imported beforehand; rows that were imported before are recognized.")}
                            </p>
                        }.into_any()),
                        (Some(_), None) => Some(view! {
                            <p class="text-muted-foreground text-sm">{move || if state.pending.get() { t!("Reading the file …") } else { "" }}</p>
                        }.into_any()),
                        (Some((name, _)), Some(r)) => Some(view! {
                            <Preview pid aid target currency name report=r />
                            <div class="flex flex-wrap gap-2">
                                <Button
                                    disabled=Signal::derive(move || state.pending.get() || state.report.get().is_none_or(|r| r.imported == 0 && r.balances == 0))
                                    on_click=Callback::new(import)
                                >
                                    {move || {
                                        let n = state.report.get().map(|r| r.imported).unwrap_or_default();
                                        if n == 1 { t!("Import 1 row").to_owned() } else { t!("Import {n} rows", n) }
                                    }}
                                </Button>
                                <Button variant=ButtonVariant::Ghost on_click=Callback::new(move |_| state.reset())>{t!("Discard")}</Button>
                            </div>
                        }.into_any()),
                    }
                }}
            </CardContent>
        </Card>
    }
}

#[component]
fn Preview(
    pid: Uuid,
    aid: Uuid,
    target: ImportTarget,
    currency: Currency,
    name: String,
    report: ImportReport,
) -> impl IntoView {
    let state = expect_context::<ImportState>();
    let columns = report.columns.clone();
    let mut options = vec![(String::new(), "–".to_owned())];
    options.extend(columns.iter().map(|c| (c.clone(), c.clone())));
    let selects = slots(target)
        .into_iter()
        .enumerate()
        .map(|(i, (label, slot))| {
            let id = format!("import-col-{i}");
            let label_for = id.clone();
            let current = state
                .mapping
                .get_untracked()
                .and_then(|mut m| slot(&mut m).clone())
                .unwrap_or_default();
            let options = options.clone();
            view! {
                <label for=label_for class="grid gap-1 text-xs">
                    <span class="text-muted-foreground">{label}</span>
                    <select
                        id=id
                        class="border-input bg-background h-8 rounded-md border px-2 text-sm"
                        on:change=move |ev| {
                            let v = event_target_value(&ev);
                            state.mapping.update(|m| {
                                let m = m.get_or_insert_with(ColumnMapping::default);
                                // Empty: no such column, rather than "detect".
                                *slot(m) = Some(v);
                            });
                            preview(pid, aid, target, state);
                        }
                    >
                        {options.into_iter().map(|(value, text)| {
                            let selected = value == current;
                            view! { <option value=value selected=selected>{text}</option> }
                        }).collect_view()}
                    </select>
                </label>
            }
        })
        .collect_view();
    let format_select = |id: &'static str,
                         label: &'static str,
                         options: [(&'static str, bool); 2],
                         choose: fn(ImportState, usize)| {
        view! {
            <label for=id class="grid gap-1 text-xs">
                <span class="text-muted-foreground">{label}</span>
                <select
                    id=id
                    class="border-input bg-background h-8 rounded-md border px-2 text-sm"
                    on:change=move |ev| {
                        choose(state, usize::from(event_target_value(&ev) == "1"));
                        preview(pid, aid, target, state);
                    }
                >
                    {options.into_iter().enumerate().map(|(i, (text, selected))| {
                        view! { <option value=i.to_string() selected=selected>{text}</option> }
                    }).collect_view()}
                </select>
            </label>
        }
    };
    let (mark, order) = (report.decimal_mark, report.date_order);
    let formats = view! {
        {format_select(
            "import-decimal-mark",
            t!("Numbers"),
            [("1.234,56", mark == DecimalMark::Comma), ("1,234.56", mark == DecimalMark::Point)],
            |s, i| s.decimal_mark.set(Some([DecimalMark::Comma, DecimalMark::Point][i])),
        )}
        {format_select(
            "import-date-order",
            t!("Dates with slashes"),
            [
                (t!("Day/month/year"), order == DateOrder::DayFirst),
                (t!("Month/day/year"), order == DateOrder::MonthFirst),
            ],
            |s, i| s.date_order.set(Some([DateOrder::DayFirst, DateOrder::MonthFirst][i])),
        )}
    };
    let warnings = [
        (report.imported_otherwise > 0).then(|| {
            t!("{n} of these rows were imported before with another number or date format. Delete those entries first, or they count twice.", n = report.imported_otherwise)
        }),
        report.unclear_numbers.then(|| {
            t!("The file does not show whether numbers like 1.234 or 1,234 are thousands or decimals. Check them and choose another number format below if they are wrong.").to_owned()
        }),
        report.unclear_dates.then(|| {
            t!("The file does not show whether 03/05 is in March or in May. Check the dates and choose another date format below if they are wrong.").to_owned()
        }),
    ];
    let new_positions = (!report.new_positions.is_empty())
        .then(|| t!("New positions: {names}", names = report.new_positions.join(", ")));
    let kept_by_hand = (!report.kept_by_hand.is_empty()).then(|| {
        t!("What you entered by hand stays as the opening position, and the imported buys are added: {names}", names = report.kept_by_hand.join(", "))
    });
    let summary = if report.problem.is_some() {
        String::new()
    } else {
        counts(&report, true)
    };
    let total = report.rows.len();
    let more = total.saturating_sub(PREVIEW_ROWS);
    // Errors first, so none hide behind the cut.
    let mut rows = report.rows;
    rows.sort_by_key(|r| r.status != ImportStatus::Error);
    let rows = rows
        .into_iter()
        .take(PREVIEW_ROWS)
        .map(|r| row(r, currency))
        .collect_view();
    view! {
        <div class="grid gap-1">
            <div class="truncate text-sm font-medium">{name}</div>
            <div class="text-muted-foreground text-sm">{summary}</div>
            {new_positions.map(|t| view! { <div class="text-muted-foreground text-sm">{t}</div> })}
            {warnings.into_iter().flatten().map(|t| view! { <div role="status" class="text-sm text-amber-700 dark:text-amber-400">{t}</div> }).collect_view()}
            {kept_by_hand.map(|t| view! { <div class="text-sm text-amber-700 dark:text-amber-400">{t}</div> })}
        </div>
        <details
            class="rounded-md border px-3 py-2"
            open=state.columns_open.get_untracked()
            on:toggle=move |ev| state.columns_open.set(event_target::<web_sys::HtmlDetailsElement>(&ev).open())
        >
            <summary class="cursor-pointer text-sm">{t!("Columns and formats")}</summary>
            <div class="mt-3 grid grid-cols-2 gap-3 sm:grid-cols-3">{selects}{formats}</div>
        </details>
        <div class="-mx-2 grid gap-0.5">
            {rows}
            {(more > 0).then(|| view! {
                <p class="text-muted-foreground px-2 pt-1 text-xs">{t!("… and {more} more rows", more)}</p>
            })}
        </div>
    }
}

fn row(r: ImportRow, currency: Currency) -> impl IntoView {
    let detail = [
        r.kind.as_deref().map(|k| kind_label(k).to_owned()),
        r.quantity.map(|q| t!("{n} units", n = number(q))),
        r.message.as_deref().map(message_text),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let dim = matches!(r.status, ImportStatus::Duplicate | ImportStatus::Skipped);
    let failed = r.status == ImportStatus::Error;
    view! {
        <div class=format!("flex items-center justify-between gap-3 rounded-md px-2 py-1.5 {}", if dim { "opacity-60" } else { "" })>
            <div class="min-w-0">
                <div class="truncate text-sm">
                    <span class="tabular-nums">{r.day.map(|d| d.format(date_format()).to_string()).unwrap_or_else(|| t!("Row {n}", n = r.line))}</span>
                    {r.label.map(|l| view! { <span class="text-muted-foreground">" · "{l}</span> })}
                </div>
                <div class=if failed { "text-destructive text-xs" } else { "text-muted-foreground truncate text-xs" }>{detail}</div>
            </div>
            <div class="flex shrink-0 items-center gap-2">
                {r.amount.map(|a| view! { <span class="text-sm tabular-nums">{money(&Money::new(a, currency))}</span> })}
                {status_badge(r.status)}
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_say_in_the_language_of_the_user_why_they_are_refused() {
        Language::German.make_current();
        for (message, text) in [
            (
                "\"1000000000000000\" is too large",
                "„1000000000000000“ ist zu groß",
            ),
            ("amount is too large", "Betrag ist zu groß"),
            ("price is too large", "Kurs ist zu groß"),
            (
                "cannot add the position: US0378331006 is not a valid ISIN",
                "US0378331006 ist keine gültige ISIN",
            ),
            (
                "cannot add the position: name is longer than 120 characters",
                "Name ist länger als 120 Zeichen",
            ),
        ] {
            assert_eq!(message_text(message), text);
        }
    }
}
