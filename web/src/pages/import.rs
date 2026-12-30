//! CSV import on the detail page of an account: a broker export into a
//! securities account, a bank statement into a cash account.
//!
//! Choosing a file shows a preview (a dry run on the server) with the
//! detected columns; the columns can be corrected before importing.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ferrofolio_types::Currency;
use ferrofolio_types::Money;
use ferrofolio_types::portfolio::{
    ColumnMapping, ImportReport, ImportRequest, ImportRow, ImportStatus, ImportTarget,
};
use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

use crate::api;
use crate::format::money;
use crate::problem::Problem;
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
            ("Datum", |m| &mut m.date),
            ("Art", |m| &mut m.kind),
            ("ISIN", |m| &mut m.isin),
            ("Name", |m| &mut m.name),
            ("Stück", |m| &mut m.quantity),
            ("Kurs", |m| &mut m.price),
            ("Betrag", |m| &mut m.amount),
            ("Gebühren", |m| &mut m.fees),
            ("Steuern", |m| &mut m.taxes),
        ],
        ImportTarget::Bookings => vec![
            ("Datum", |m| &mut m.date),
            ("Betrag", |m| &mut m.amount),
            ("Gegenpartei", |m| &mut m.counterparty),
            ("Verwendungszweck", |m| &mut m.note),
            ("Art", |m| &mut m.kind),
            ("Steuern", |m| &mut m.taxes),
            ("Saldo", |m| &mut m.balance),
        ],
    }
}

fn kind_label(kind: &str) -> &str {
    match kind {
        "buy" => "Kauf",
        "sell" => "Verkauf",
        "dividend" => "Dividende",
        "interest" => "Zinsen",
        "deposit" => "Einzahlung",
        "withdrawal" => "Auszahlung",
        "fee" => "Gebühr",
        other => other,
    }
}

/// The server explains rows in English; these are the usual cases.
fn message_text(m: &str) -> String {
    let quoted = || m.split('"').nth(1).unwrap_or_default().to_owned();
    if m == "not a buy, sell or dividend" {
        "keine Transaktion (z. B. Ein- oder Auszahlung)".into()
    } else if m.starts_with("no valid date") {
        "kein gültiges Datum".into()
    } else if m.ends_with("is not a number") {
        format!("„{}“ ist keine Zahl", quoted())
    } else if m == "amount is too large" {
        "Betrag ist zu groß".into()
    } else if m == "price is too large" {
        "Kurs ist zu groß".into()
    } else if m.ends_with("is too large") {
        format!("„{}“ ist zu groß", quoted())
    } else if m.ends_with("is not an ISIN") {
        format!("„{}“ ist keine ISIN", quoted())
    } else if m == "no ISIN and no name" {
        "weder ISIN noch Name".into()
    } else if m.starts_with("cannot tell whether") {
        "Art unklar: Kauf, Verkauf oder Dividende?".into()
    } else if m == "only a balance" {
        "nur Kontostand".into()
    } else if m == "no amount" {
        "kein Betrag".into()
    } else if let Some(rest) = m.strip_prefix("on ")
        && let Some((day, rest)) = rest.split_once(" only ")
        && let Some((held, rest)) = rest.split_once(" units were held, not ")
    {
        format!("am {day} waren nur {held} Stück im Bestand, nicht {rest}")
    } else if let Some(name) = m.strip_suffix(" is not in this account") {
        format!("{name} ist nicht in diesem Depot")
    } else if m == "cannot add the position: name is longer than 120 characters" {
        "Name ist länger als 120 Zeichen".into()
    } else if let Some(isin) = m
        .strip_prefix("cannot add the position: ")
        .and_then(|m| m.strip_suffix(" is not a valid ISIN"))
    {
        format!("{isin} ist keine gültige ISIN")
    } else if m == "the position's quantity and cost are too far apart" {
        "Stückzahl und Einstand der Position passen nicht zusammen".into()
    } else if m == "set the purchase cost of the position before recording transactions" {
        "Position hat Stück ohne Kaufpreis: erst den Einstand eintragen".into()
    } else if let Some(day) = m.strip_prefix("the interest of this period was booked automatically on ") {
        let day = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d")
            .map(|d| d.format("%d.%m.%Y").to_string())
            .unwrap_or_else(|_| day.to_owned());
        format!("Zinsen für diesen Zeitraum wurden am {day} schon automatisch gebucht")
    } else {
        m.to_owned()
    }
}

/// Errors about the file as a whole.
fn error_text(m: String) -> String {
    match m.as_str() {
        "the file is larger than 5 MB" | "the request is too large" => {
            "Die Datei ist größer als 5 MB.".into()
        }
        "content must be base64" => "Die Datei ließ sich nicht lesen.".into(),
        "no table found: expected columns separated by ; , or tabs" => {
            "Keine Tabelle gefunden: erwartet werden Spalten, getrennt durch Semikolon, Komma oder Tab."
                .into()
        }
        "no date column found; set it in the mapping" => {
            "Keine Datumsspalte erkannt; bitte unter „Spalten“ wählen.".into()
        }
        "no amount column found; set it in the mapping" => {
            "Keine Betragsspalte erkannt; bitte unter „Spalten“ wählen.".into()
        }
        "no ISIN or name column found; set one in the mapping" => {
            "Weder ISIN- noch Namensspalte erkannt; bitte unter „Spalten“ wählen.".into()
        }
        "transactions go into a securities account" => "Transaktionen gehören in ein Depot.".into(),
        "more than 20,000 rows; split the file" => {
            "Mehr als 20.000 Zeilen; bitte die Datei aufteilen.".into()
        }
        _ => m,
    }
}

fn status_badge(s: ImportStatus) -> impl IntoView {
    let (text, variant) = match s {
        ImportStatus::New => ("neu", BadgeVariant::Default),
        ImportStatus::Duplicate => ("schon da", BadgeVariant::Secondary),
        ImportStatus::Skipped => ("übersprungen", BadgeVariant::Outline),
        ImportStatus::Error => ("Fehler", BadgeVariant::Destructive),
    };
    view! { <Badge variant>{text}</Badge> }
}

fn counts(r: &ImportReport, preview: bool) -> String {
    let mut parts = vec![if preview {
        format!("{} neu", r.imported)
    } else {
        format!("{} importiert", r.imported)
    }];
    if r.duplicates > 0 {
        parts.push(format!("{} schon vorhanden", r.duplicates));
    }
    if r.skipped > 0 {
        parts.push(format!("{} übersprungen", r.skipped));
    }
    if r.errors > 0 {
        parts.push(format!("{} mit Fehler", r.errors));
    }
    if r.balances > 0 {
        parts.push(format!("{} Kontostände", r.balances));
    }
    parts.join(" · ")
}

async fn read_file(input: &web_sys::HtmlInputElement) -> Result<Option<(String, String)>, String> {
    let Some(file) = input.files().and_then(|f| f.get(0)) else {
        return Ok(None);
    };
    if file.size() > 5.0 * 1024.0 * 1024.0 {
        return Err("Die Datei ist größer als 5 MB.".into());
    }
    let buffer = JsFuture::from(file.array_buffer())
        .await
        .map_err(|_| "Die Datei ließ sich nicht lesen.".to_owned())?;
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
                message: error_text(e.message),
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
            let problem = r.problem.clone().map(|p| error_text(p).into());
            if problem.is_some() {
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
        (false, _) => "Alle Bewegungen dieses Kontos als CSV-Datei, z. B. für Excel",
        (true, ImportTarget::Transactions) => {
            "Käufe, Verkäufe und Dividenden aus dem Export deiner Bank oder deines Brokers einlesen, oder alle Bewegungen exportieren"
        }
        (true, ImportTarget::Bookings) => {
            "Umsätze aus dem Kontoauszug deiner Bank einlesen, mit Saldo, wenn die Datei einen hat, oder alle Bewegungen exportieren"
        }
    };
    let exporting = RwSignal::new(false);
    let export = move |_| {
        let file = api::file_name(&name);
        exporting.set(true);
        spawn_local(async move {
            let res = api::download(&format!("/api/v1/portfolios/{pid}/accounts/{aid}/export"), &file).await;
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
                        <CardTitle>{if can_edit { "CSV-Import und -Export" } else { "CSV-Export" }}</CardTitle>
                        <CardDescription>{description}</CardDescription>
                    </div>
                    <div class="flex gap-2">
                        <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm disabled=exporting on_click=Callback::new(export)>
                            "Exportieren"
                        </Button>
                        <Show when=move || can_edit>
                            <Button variant=ButtonVariant::Outline size=ButtonSize::Sm disabled=state.pending on_click=Callback::new(choose)>
                                "Datei wählen"
                            </Button>
                        </Show>
                    </div>
                    <input
                        node_ref=input
                        type="file"
                        accept=".csv,.txt,text/csv,text/plain"
                        class="hidden"
                        aria-label="CSV-Datei"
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
                            <p class="text-muted-foreground px-2 text-xs">"Nicht übernommen:"</p>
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
                                "Spalten werden an ihren Überschriften erkannt, deutsch oder englisch. "
                                "Vor dem Import siehst du, was übernommen wird; schon importierte Zeilen werden erkannt."
                            </p>
                        }.into_any()),
                        (Some(_), None) => Some(view! {
                            <p class="text-muted-foreground text-sm">{move || if state.pending.get() { "Lese die Datei …" } else { "" }}</p>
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
                                        if n == 1 { "1 Zeile importieren".to_owned() } else { format!("{n} Zeilen importieren") }
                                    }}
                                </Button>
                                <Button variant=ButtonVariant::Ghost on_click=Callback::new(move |_| state.reset())>"Verwerfen"</Button>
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
    let new_positions = (!report.new_positions.is_empty())
        .then(|| format!("Neue Positionen: {}", report.new_positions.join(", ")));
    let kept_by_hand = (!report.kept_by_hand.is_empty()).then(|| {
        format!(
            "Von Hand gepflegter Bestand bleibt als Anfangsbestand, die importierten Käufe kommen hinzu: {}",
            report.kept_by_hand.join(", ")
        )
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
            {kept_by_hand.map(|t| view! { <div class="text-sm text-amber-700 dark:text-amber-400">{t}</div> })}
        </div>
        <details
            class="rounded-md border px-3 py-2"
            open=state.columns_open.get_untracked()
            on:toggle=move |ev| state.columns_open.set(event_target::<web_sys::HtmlDetailsElement>(&ev).open())
        >
            <summary class="cursor-pointer text-sm">"Spalten"</summary>
            <div class="mt-3 grid grid-cols-2 gap-3 sm:grid-cols-3">{selects}</div>
        </details>
        <div class="-mx-2 grid gap-0.5">
            {rows}
            {(more > 0).then(|| view! {
                <p class="text-muted-foreground px-2 pt-1 text-xs">{format!("… und {more} weitere Zeilen")}</p>
            })}
        </div>
    }
}

fn row(r: ImportRow, currency: Currency) -> impl IntoView {
    let detail = [
        r.kind.as_deref().map(|k| kind_label(k).to_owned()),
        r.quantity
            .map(|q| format!("{} Stück", q.normalize().to_string().replace('.', ","))),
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
                    <span class="tabular-nums">{r.day.map(|d| d.format("%d.%m.%Y").to_string()).unwrap_or_else(|| format!("Zeile {}", r.line))}</span>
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
    fn rows_say_in_german_why_they_are_refused() {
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
