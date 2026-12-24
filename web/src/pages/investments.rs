//! Depot side of the dashboard: allocation, positions and savings plans.

use ferrofolio_types::market::{InstrumentHit, RefreshReport};
use ferrofolio_types::portfolio::{
    Account, AllocationGroup, AllocationSlice, CreateHolding, CreateSavingsPlan, Holding, PriceMode,
    SavingsPlan, UpdateHolding, UpdateSavingsPlan,
};
use ferrofolio_types::{AccountKind, AssetClass, Money, SavingsInterval};
use leptos::prelude::*;
use leptos::task::spawn_local;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use uuid::Uuid;

use super::dashboard::{chrono_date, from_key, key};
use crate::api;
use crate::format::{edit_amount, money, parse_amount};
use crate::problem::Problem;
use crate::ui::{
    Badge, BadgeVariant, Button, ButtonSize, ButtonVariant, Card, CardContent, CardDescription, CardHeader,
    CardTitle, ErrorAlert, Field, Input, Select,
};

pub fn asset_class_label(class: AssetClass) -> &'static str {
    match class {
        AssetClass::Etf => "ETF",
        AssetClass::Stock => "Aktie",
        AssetClass::Fund => "Fonds",
        AssetClass::Bond => "Anleihe",
        AssetClass::Crypto => "Krypto",
        AssetClass::Commodity => "Rohstoff",
        AssetClass::Other => "Sonstiges",
    }
}

const ASSET_CLASSES: [AssetClass; 7] = [
    AssetClass::Etf,
    AssetClass::Stock,
    AssetClass::Fund,
    AssetClass::Bond,
    AssetClass::Crypto,
    AssetClass::Commodity,
    AssetClass::Other,
];

pub fn interval_label(interval: SavingsInterval) -> &'static str {
    match interval {
        SavingsInterval::Weekly => "wöchentlich",
        SavingsInterval::Biweekly => "alle zwei Wochen",
        SavingsInterval::Monthly => "monatlich",
        SavingsInterval::EveryTwoMonths => "alle zwei Monate",
        SavingsInterval::Quarterly => "vierteljährlich",
        SavingsInterval::HalfYearly => "halbjährlich",
        SavingsInterval::Yearly => "jährlich",
    }
}

const INTERVALS: [SavingsInterval; 7] = [
    SavingsInterval::Monthly,
    SavingsInterval::EveryTwoMonths,
    SavingsInterval::Quarterly,
    SavingsInterval::HalfYearly,
    SavingsInterval::Yearly,
    SavingsInterval::Weekly,
    SavingsInterval::Biweekly,
];

fn group_label(group: AllocationGroup) -> &'static str {
    match group {
        AllocationGroup::Etf => "ETFs",
        AllocationGroup::Stock => "Aktien",
        AllocationGroup::Fund => "Fonds",
        AllocationGroup::Bond => "Anleihen",
        AllocationGroup::Crypto => "Krypto",
        AllocationGroup::Commodity => "Rohstoffe",
        AllocationGroup::OtherSecurities => "Sonstige Wertpapiere",
        AllocationGroup::Depot => "Depot ohne Positionen",
        AllocationGroup::Cash => "Cash",
        AllocationGroup::Other => "Sonstiges",
    }
}

fn group_color(group: AllocationGroup) -> &'static str {
    match group {
        AllocationGroup::Etf => "var(--chart-1)",
        AllocationGroup::Stock => "var(--chart-2)",
        AllocationGroup::Fund => "var(--chart-3)",
        AllocationGroup::Bond => "var(--chart-4)",
        AllocationGroup::Crypto => "var(--chart-5)",
        AllocationGroup::Commodity => "oklch(0.7 0.12 100)",
        AllocationGroup::OtherSecurities | AllocationGroup::Depot => "oklch(0.55 0.08 260)",
        AllocationGroup::Cash => "var(--muted-foreground)",
        AllocationGroup::Other => "var(--border)",
    }
}

/// `+1.234,56 €` in green or `−12,00 €` in red.
pub fn signed(m: &Money) -> (String, &'static str) {
    let text = money(m);
    if m.amount > Decimal::ZERO {
        (format!("+{text}"), "text-emerald-600 dark:text-emerald-400")
    } else if m.amount < Decimal::ZERO {
        (text, "text-destructive")
    } else {
        (text, "text-muted-foreground")
    }
}

pub fn percent(part: Decimal, whole: Decimal) -> Option<String> {
    (!whole.is_zero()).then(|| {
        let p = (part / whole * Decimal::ONE_HUNDRED).round_dp(1);
        let sign = if p > Decimal::ZERO { "+" } else { "" };
        format!("{sign}{} %", p.to_string().replace('.', ","))
    })
}

pub fn source_label(source: &str) -> &str {
    match source {
        "boerse_frankfurt" => "Börse Frankfurt",
        "yahoo" => "Yahoo",
        "manual" => "manuell",
        other => other,
    }
}

/// `18.12. 17:35` in the browser's time zone.
pub fn local_time(t: &ferrofolio_types::DateTime<ferrofolio_types::Utc>) -> String {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(t.timestamp_millis() as f64));
    format!(
        "{:02}.{:02}. {:02}:{:02}",
        d.get_date(),
        d.get_month() + 1,
        d.get_hours(),
        d.get_minutes()
    )
}

fn refresh_error(e: &str) -> String {
    if e.starts_with("no provider knows this instrument") {
        "kein Anbieter kennt das Wertpapier".into()
    } else if e.contains("no provider supports") {
        "keine ISIN und kein Kürzel".into()
    } else {
        "Anbieter nicht erreichbar".into()
    }
}

fn report_text(r: &RefreshReport) -> String {
    let mut parts = Vec::new();
    match r.updated {
        0 => {}
        1 => parts.push("1 Kurs aktualisiert".to_owned()),
        n => parts.push(format!("{n} Kurse aktualisiert")),
    }
    if r.skipped > 0 {
        parts.push(format!("{} gerade erst abgefragt", r.skipped));
    }
    for f in &r.failed {
        parts.push(format!("{}: {}", f.name, refresh_error(&f.error)));
    }
    if parts.is_empty() {
        "Keine Positionen mit automatischem Kurs.".into()
    } else {
        parts.join(" · ")
    }
}

/// Accounts that can hold positions: depots first, others if none exist.
fn depots(accounts: &[Account]) -> Vec<(String, String)> {
    let active = || accounts.iter().filter(|a| !a.archived);
    let brokerage: Vec<_> = active().filter(|a| a.kind == AccountKind::Brokerage).collect();
    let list = if brokerage.is_empty() {
        active().collect()
    } else {
        brokerage
    };
    list.into_iter()
        .map(|a| (a.id.to_string(), a.name.clone()))
        .collect()
}

/// Positive slices grouped by currency, in the order the currencies appear.
/// Amounts in different currencies cannot be added up without rates, so
/// each currency gets its own split.
fn by_currency(slices: Vec<AllocationSlice>) -> Vec<Vec<AllocationSlice>> {
    let mut groups: Vec<Vec<AllocationSlice>> = Vec::new();
    for s in slices.into_iter().filter(|s| s.value.amount > Decimal::ZERO) {
        match groups
            .iter_mut()
            .find(|g| g[0].value.currency == s.value.currency)
        {
            Some(g) => g.push(s),
            None => groups.push(vec![s]),
        }
    }
    groups
}

#[component]
pub fn AllocationCard(slices: Vec<AllocationSlice>) -> impl IntoView {
    let groups = by_currency(slices);
    let empty = groups.is_empty();
    let several = groups.len() > 1;
    view! {
        <Card>
            <CardHeader>
                <CardTitle>"Aufteilung"</CardTitle>
                <CardDescription>
                    {if several { "Vermögen nach Anlageklasse, je Währung" } else { "Vermögen nach Anlageklasse" }}
                </CardDescription>
            </CardHeader>
            <CardContent class="grid gap-6">
                <Show when=move || empty>
                    <p class="text-muted-foreground text-sm">"Noch nichts zu verteilen."</p>
                </Show>
                {groups.into_iter().map(|slices| view! { <AllocationSplit slices several /> }).collect_view()}
            </CardContent>
        </Card>
    }
}

#[component]
fn AllocationSplit(slices: Vec<AllocationSlice>, several: bool) -> impl IntoView {
    let total: Decimal = slices.iter().map(|s| s.value.amount).sum();
    let share = move |v: Decimal| {
        if total.is_zero() {
            0.0
        } else {
            (v / total * Decimal::ONE_HUNDRED).to_f64().unwrap_or(0.0)
        }
    };
    let heading = several.then(|| slices[0].value.currency.as_str().to_owned());
    view! {
            <div class="grid gap-4">
                {heading.map(|c| view! { <h3 class="text-sm font-medium">{c}</h3> })}
                <div class="bg-muted flex h-3 w-full gap-0.5 overflow-hidden rounded-full" aria-hidden="true">
                    {slices.iter().map(|s| {
                        let style = format!("width: {:.2}%; background: {}", share(s.value.amount), group_color(s.group));
                        view! { <div class="h-full" style=style title=group_label(s.group)></div> }
                    }).collect_view()}
                </div>
                <ul class="grid gap-2 text-sm">
                    {slices.iter().map(|s| {
                        let dot = format!("background: {}", group_color(s.group));
                        view! {
                            <li class="flex items-center justify-between gap-3">
                                <span class="flex items-center gap-2">
                                    <span class="size-2.5 shrink-0 rounded-full" style=dot></span>
                                    {group_label(s.group)}
                                </span>
                                <span class="tabular-nums">
                                    <span class="font-medium">{format!("{:.1} %", share(s.value.amount)).replace('.', ",")}</span>
                                    <span class="text-muted-foreground ml-2">{money(&s.value)}</span>
                                </span>
                            </li>
                        }
                    }).collect_view()}
                </ul>
            </div>
    }
}

thread_local! {
    /// The last refresh report per portfolio. A refresh reloads the
    /// dashboard, which rebuilds [`Holdings`]; the new one picks it up once.
    static LAST_REPORT: std::cell::RefCell<Option<(Uuid, String)>> = const { std::cell::RefCell::new(None) };
}

fn take_report(pid: Uuid) -> Option<String> {
    LAST_REPORT.with(|r| {
        let mut r = r.borrow_mut();
        match r.take() {
            Some((p, text)) if p == pid => Some(text),
            other => {
                *r = other;
                None
            }
        }
    })
}

#[component]
pub fn Holdings(
    pid: Uuid,
    holdings: Vec<Holding>,
    accounts: Vec<Account>,
    can_edit: bool,
    reload: Callback<()>,
) -> impl IntoView {
    let adding = RwSignal::new(false);
    let refreshing = RwSignal::new(false);
    let report = RwSignal::new(take_report(pid));
    let refresh_failed = RwSignal::new(None::<Problem>);
    let empty = holdings.is_empty();
    let depot_options = depots(&accounts);
    let refresh = move |_| {
        refreshing.set(true);
        refresh_failed.set(None);
        spawn_local(async move {
            let res =
                api::post::<_, RefreshReport>(&format!("/api/v1/portfolios/{pid}/quotes/refresh"), &()).await;
            refreshing.set(false);
            match res {
                Ok(r) => {
                    let text = report_text(&r);
                    report.set(Some(text.clone()));
                    LAST_REPORT.with(|last| *last.borrow_mut() = Some((pid, text)));
                    reload.run(());
                }
                Err(e) => {
                    report.set(None);
                    refresh_failed.set(Some(e.into()));
                }
            }
        });
    };
    let several_depots = accounts
        .iter()
        .filter(|a| !a.archived && a.kind == AccountKind::Brokerage)
        .count()
        > 1;
    let account_name = move |id: Uuid| {
        accounts
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.name.clone())
            .unwrap_or_default()
    };
    view! {
        <Card>
            <CardHeader>
                <div class="flex flex-wrap items-start justify-between gap-3">
                <div class="grid min-w-0 flex-1 basis-56 gap-1.5">
                    <CardTitle>"Positionen"</CardTitle>
                    <CardDescription>"Aktien, ETFs und mehr. Kurse kommen automatisch über die ISIN."</CardDescription>
                </div>
                <Show when=move || can_edit>
                    <div class="flex flex-wrap justify-end gap-2">
                        <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm disabled=Signal::derive(move || refreshing.get()) on_click=Callback::new(refresh)>
                            {move || if refreshing.get() { "Aktualisiere …" } else { "Kurse aktualisieren" }}
                        </Button>
                        <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(move |_| adding.update(|a| *a = !*a))>
                            {move || if adding.get() { "Abbrechen" } else { "Position hinzufügen" }}
                        </Button>
                    </div>
                </Show>
                </div>
            </CardHeader>
            <CardContent class="grid gap-3">
                {move || report.get().map(|r| view! { <p class="text-muted-foreground text-sm" role="status">{r}</p> })}
                <ErrorAlert message=refresh_failed.into() />
                {
                    let depot_options = depot_options.clone();
                    move || adding.get().then(|| view! {
                        <AddHolding pid depots=depot_options.clone() done=Callback::new(move |_| { adding.set(false); reload.run(()); }) />
                    })
                }
                <Show when=move || empty>
                    <p class="text-muted-foreground text-sm">
                        "Noch keine Positionen. Lege ein Depot als Konto an und trage deine ETFs und Aktien mit Stückzahl, Einstand und Kurs ein."
                    </p>
                </Show>
                <Show when=move || !empty>
                    <div class="text-muted-foreground hidden grid-cols-[minmax(10rem,1fr)_5rem_9rem_8rem_8rem_9rem] gap-3 border-b pb-2 text-xs font-medium lg:grid">
                        <span>"Name"</span>
                        <span class="text-right">"Stück"</span>
                        <span class="text-right">"Kurs"</span>
                        <span class="text-right">"Wert"</span>
                        <span class="text-right">"Gewinn/Verlust"</span>
                        <span></span>
                    </div>
                </Show>
                {holdings.into_iter().map(|h| {
                    let depot = several_depots.then(|| account_name(h.account_id));
                    view! { <HoldingRow pid holding=h depot can_edit reload /> }
                }).collect_view()}
            </CardContent>
        </Card>
    }
}

#[component]
fn HoldingRow(
    pid: Uuid,
    holding: Holding,
    depot: Option<String>,
    can_edit: bool,
    reload: Callback<()>,
) -> impl IntoView {
    let editing = RwSignal::new(false);
    let nav = super::shell::Nav::get();
    let hid = holding.id;
    let subtitle = [
        Some(asset_class_label(holding.asset_class).to_owned()),
        holding.isin.clone(),
        depot,
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let price = holding.price.as_ref().map(money).unwrap_or_else(|| "–".into());
    let price_note = match (&holding.price_source, &holding.price_time, holding.price_as_of) {
        (Some(src), Some(t), _) => format!("{}, {}", source_label(src), local_time(t)),
        (Some(src), None, Some(d)) => format!("{}, {}", source_label(src), d.format("%d.%m.%Y")),
        _ => String::new(),
    };
    let quoted = holding.quoted_price.as_ref().map(money);
    let stale = holding.price_stale;
    let manual_mode = holding.price_mode == PriceMode::Manual;
    let value = holding
        .value
        .or(holding.cost_basis)
        .as_ref()
        .map(money)
        .unwrap_or_else(|| "–".into());
    let (gain, gain_class) = holding
        .gain
        .as_ref()
        .map(signed)
        .unwrap_or(("–".into(), "text-muted-foreground"));
    let gain_pct = match (holding.gain, holding.cost_basis) {
        (Some(g), Some(c)) => percent(g.amount, c.amount),
        _ => None,
    };
    let no_price = holding.price.is_none();
    let quantity = holding.quantity.normalize().to_string().replace('.', ",");
    let row_error = RwSignal::new(None::<Problem>);
    let delete = move |_| {
        row_error.set(None);
        spawn_local(async move {
            match api::delete(&format!("/api/v1/portfolios/{pid}/holdings/{hid}")).await {
                Ok(_) => reload.run(()),
                Err(e) => row_error.set(Some(e.into())),
            }
        });
    };
    view! {
        <div class="grid gap-2 border-b pb-3 last:border-b-0 last:pb-0">
            <div class="grid grid-cols-2 items-center gap-x-3 gap-y-1 lg:grid-cols-[minmax(10rem,1fr)_5rem_9rem_8rem_8rem_9rem]">
                <div class="col-span-2 min-w-0 lg:col-span-1">
                    <div class="flex items-center gap-2 font-medium">
                        <button
                            type="button"
                            class="truncate text-left underline-offset-4 hover:underline"
                            on:click=move |_| nav.go(super::shell::Page::Holding { portfolio: pid, id: hid })
                        >
                            {holding.name.clone()}
                        </button>
                        <Show when=move || no_price>
                            <Badge variant=BadgeVariant::Outline>"Kurs fehlt"</Badge>
                        </Show>
                        <Show when=move || stale>
                            <Badge variant=BadgeVariant::Outline>"veraltet"</Badge>
                        </Show>
                        <Show when=move || manual_mode>
                            <Badge variant=BadgeVariant::Secondary>"manuell"</Badge>
                        </Show>
                    </div>
                    <div class="text-muted-foreground truncate text-xs">{subtitle}</div>
                </div>
                <div class="text-muted-foreground text-sm tabular-nums lg:text-right lg:text-foreground">
                    <span class="lg:hidden">"Stück: "</span>{quantity}
                </div>
                <div class="text-right text-sm tabular-nums">
                    <div>{price}</div>
                    {quoted.map(|q| view! { <div class="text-muted-foreground text-xs">{q}</div> })}
                    <div class="text-muted-foreground text-xs leading-tight">{price_note}</div>
                </div>
                <div class="font-medium tabular-nums lg:text-right">{value}</div>
                <div class=format!("text-right text-sm tabular-nums {gain_class}")>
                    <div>{gain}</div>
                    <div class="text-xs">{gain_pct}</div>
                </div>
                <div class="col-span-2 flex justify-end gap-1 lg:col-span-1">
                    <Show when=move || can_edit>
                        <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(move |_| editing.update(|e| *e = !*e))>
                            "Kurs"
                        </Button>
                        <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm on_click=Callback::new(delete)>
                            "Löschen"
                        </Button>
                    </Show>
                </div>
            </div>
            <ErrorAlert message=row_error.into() />
            {
                let holding = holding.clone();
                move || editing.get().then(|| view! {
                    <PriceForm pid holding=holding.clone() done=Callback::new(move |_| { editing.set(false); reload.run(()); }) />
                })
            }
        </div>
    }
}

#[component]
fn PriceForm(pid: Uuid, holding: Holding, done: Callback<()>) -> impl IntoView {
    let hid = holding.id;
    // Full precision, and only fields the user changed are sent, so opening
    // and saving the form never rounds a stored value.
    let initial_price = holding.price.map(|p| edit_amount(p.amount)).unwrap_or_default();
    let initial_cost = holding
        .cost_basis
        .map(|c| edit_amount(c.amount))
        .unwrap_or_default();
    let price = RwSignal::new(initial_price.clone());
    let initial_quantity = edit_amount(holding.quantity);
    let quantity = RwSignal::new(initial_quantity.clone());
    let cost = RwSignal::new(initial_cost.clone());
    let date = RwSignal::new(String::new());
    let mode = RwSignal::new(key(&holding.price_mode));
    let was_auto = matches!(holding.price_mode, PriceMode::Auto);
    let can_auto = holding.isin.is_some() || holding.symbol.is_some();
    let mode_options = vec![
        ("auto".to_owned(), "Automatisch (Börse, sonst manuell)".to_owned()),
        ("manual".to_owned(), "Nur manuell".to_owned()),
    ];
    let error = RwSignal::new(None::<Problem>);
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let optional = |s: String| -> Result<Option<Decimal>, ()> {
            if s.trim().is_empty() {
                Ok(None)
            } else {
                parse_amount(&s).map(Some).ok_or(())
            }
        };
        let price_text = price.get_untracked();
        let cost_text = cost.get_untracked();
        let quantity_text = quantity.get_untracked();
        // Positions with transactions take quantity and cost from them, so
        // a price edit must not send the prefilled values back.
        let quantity_changed = quantity_text != initial_quantity;
        let price_changed = price_text != initial_price;
        let cost_changed = cost_text != initial_cost;
        let (Ok(price), Ok(quantity), Ok(cost_basis)) =
            (optional(price_text), optional(quantity_text), optional(cost_text))
        else {
            error.set(Some("Bitte Zahlen eintragen, z. B. 1.234,56".into()));
            return;
        };
        // A new price date or a switch to manual pricing needs the price
        // itself, or the server has nothing to apply it to.
        let price_as_of = chrono_date(&date.get_untracked());
        let price_mode = from_key(&mode.get_untracked());
        let to_manual = was_auto && matches!(price_mode, Some(PriceMode::Manual));
        let price = price.filter(|_| price_changed || price_as_of.is_some() || to_manual);
        let cost_basis = cost_basis.filter(|_| cost_changed);
        let quantity = quantity.filter(|_| quantity_changed);
        let req = UpdateHolding {
            price,
            quantity,
            cost_basis,
            price_as_of,
            price_mode,
            ..Default::default()
        };
        spawn_local(async move {
            match api::patch::<_, Holding>(&format!("/api/v1/portfolios/{pid}/holdings/{hid}"), &req).await {
                Ok(_) => done.run(()),
                Err(e) => error.set(Some(e.into())),
            }
        });
    };
    view! {
        <form class="bg-muted/40 grid gap-3 rounded-md border p-3 sm:grid-cols-[1fr_1fr_1fr_1fr_auto] sm:items-end" on:submit=submit>
            <div class="sm:col-span-5">
                {if can_auto {
                    view! {
                        <Field label="Kursquelle" r#for=format!("mode-{hid}")>
                            <Select id=format!("mode-{hid}") value=mode options=mode_options />
                        </Field>
                    }.into_any()
                } else {
                    view! {
                        <p class="text-muted-foreground text-xs">"Ohne ISIN gibt es keine automatischen Kurse; der Kurs bleibt manuell."</p>
                    }.into_any()
                }}
            </div>
            <Field label="Kurs je Stück (manuell)" r#for=format!("price-{hid}")>
                <Input id=format!("price-{hid}") value=price placeholder="98,45" />
            </Field>
            <Field label="Kursdatum (leer = heute)" r#for=format!("pdate-{hid}")>
                <Input id=format!("pdate-{hid}") kind="date" value=date />
            </Field>
            <Field label="Stück" r#for=format!("qty-{hid}")>
                <Input id=format!("qty-{hid}") value=quantity />
            </Field>
            <Field label="Einstand gesamt" r#for=format!("cost-{hid}")>
                <Input id=format!("cost-{hid}") value=cost />
            </Field>
            <Button submit=true>"Speichern"</Button>
            <div class="sm:col-span-5"><ErrorAlert message=error.into() /></div>
        </form>
    }
}

#[component]
fn AddHolding(pid: Uuid, depots: Vec<(String, String)>, done: Callback<()>) -> impl IntoView {
    let account = RwSignal::new(depots.first().map(|d| d.0.clone()).unwrap_or_default());
    let name = RwSignal::new(String::new());
    let isin = RwSignal::new(String::new());
    // The quote symbol of the chosen search hit (Yahoo name hits have no ISIN).
    // The chosen hit as (ISIN, name, symbol); its symbol only counts while
    // ISIN and name are still the ones it came with.
    let selected = RwSignal::new(None::<(String, String, Option<String>)>);
    let class = RwSignal::new("etf".to_owned());
    let quantity = RwSignal::new(String::new());
    let cost = RwSignal::new(String::new());
    let price = RwSignal::new(String::new());
    let error = RwSignal::new(None::<Problem>);
    let hits = RwSignal::new(Vec::<InstrumentHit>::new());
    let searching = RwSignal::new(false);
    let no_depot = depots.is_empty();
    let search = move |_| {
        let q = Some(isin.get_untracked())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| name.get_untracked());
        if q.trim().chars().count() < 2 {
            error.set(Some("Gib eine ISIN oder einen Namen ein.".into()));
            return;
        }
        searching.set(true);
        spawn_local(async move {
            let path = format!(
                "/api/v1/instruments/search?q={}",
                js_sys::encode_uri_component(q.trim())
            );
            let res = api::get::<Vec<InstrumentHit>>(&path).await;
            searching.set(false);
            match res {
                Ok(found) if found.is_empty() => {
                    hits.set(Vec::new());
                    error.set(Some(
                        "Nichts gefunden. Du kannst die Position trotzdem anlegen.".into(),
                    ));
                }
                Ok(found) => {
                    error.set(None);
                    hits.set(found);
                }
                Err(e) => error.set(Some(e.into())),
            }
        });
    };
    let choose = move |h: InstrumentHit| {
        name.set(h.name.clone());
        isin.set(h.isin.clone().unwrap_or_default());
        selected.set(Some((
            h.isin.clone().unwrap_or_default(),
            h.name.clone(),
            h.symbol.clone(),
        )));
        if let Some(c) = h
            .asset_class
            .clone()
            .filter(|c| from_key::<AssetClass>(c).is_some())
        {
            class.set(c);
        }
        hits.set(Vec::new());
    };
    let class_options: Vec<(String, String)> = ASSET_CLASSES
        .iter()
        .map(|c| (key(c), asset_class_label(*c).to_owned()))
        .collect();
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let Ok(aid) = Uuid::parse_str(&account.get_untracked()) else {
            error.set(Some("Lege zuerst ein Depot als Konto an.".into()));
            return;
        };
        let Some(qty) = parse_amount(&quantity.get_untracked()) else {
            error.set(Some("Bitte die Stückzahl eintragen.".into()));
            return;
        };
        let optional = |s: String| (!s.trim().is_empty()).then(|| parse_amount(&s));
        let cost_basis = optional(cost.get_untracked());
        let price_value = optional(price.get_untracked());
        if matches!(cost_basis, Some(None)) || matches!(price_value, Some(None)) {
            error.set(Some("Einstand und Kurs müssen Zahlen sein.".into()));
            return;
        }
        let req = CreateHolding {
            name: name.get_untracked(),
            isin: Some(isin.get_untracked()).filter(|s| !s.trim().is_empty()),
            symbol: selected
                .get_untracked()
                .filter(|(i, n, _)| *i == isin.get_untracked() && *n == name.get_untracked())
                .and_then(|(_, _, s)| s),
            asset_class: from_key(&class.get_untracked()).unwrap_or(AssetClass::Etf),
            quantity: qty,
            cost_basis: cost_basis.flatten(),
            price: price_value.flatten(),
            price_as_of: None,
            price_mode: None,
        };
        spawn_local(async move {
            match api::post::<_, Holding>(&format!("/api/v1/portfolios/{pid}/accounts/{aid}/holdings"), &req)
                .await
            {
                Ok(_) => done.run(()),
                Err(e) => error.set(Some(e.into())),
            }
        });
    };
    view! {
        <form class="bg-muted/40 grid gap-3 rounded-md border p-3 sm:grid-cols-2 lg:grid-cols-3" on:submit=submit>
            <Show when=move || no_depot>
                <p class="text-sm sm:col-span-2 lg:col-span-3">"Lege unten zuerst ein Konto der Art „Depot“ an."</p>
            </Show>
            <Field label="Depot" r#for="h_account"><Select id="h_account" value=account options=depots /></Field>
            <Field label="Name" r#for="h_name"><Input id="h_name" value=name required=true placeholder="z. B. MSCI World" /></Field>
            <Field label="ISIN" r#for="h_isin">
                <div class="flex gap-2">
                    <Input id="h_isin" value=isin placeholder="IE00B4L5Y983" />
                    <Button variant=ButtonVariant::Outline disabled=Signal::derive(move || searching.get()) on_click=Callback::new(search)>
                        "Suchen"
                    </Button>
                </div>
            </Field>
            <Show when=move || !hits.get().is_empty()>
                <ul class="bg-background divide-y rounded-md border text-sm sm:col-span-2 lg:col-span-3">
                    <For each=move || hits.get().into_iter().enumerate() key=|(i, h)| (*i, h.name.clone()) let:item>
                        {
                            let (_, hit) = item;
                            let label = [hit.isin.clone(), hit.symbol.clone(), hit.exchange.clone(), hit.asset_class.as_deref().and_then(from_key::<AssetClass>).map(|c| asset_class_label(c).to_owned())]
                                .into_iter().flatten().collect::<Vec<_>>().join(" · ");
                            let h = hit.clone();
                            view! {
                                <li>
                                    <button type="button" class="hover:bg-muted w-full px-3 py-2 text-left" on:click=move |_| choose(h.clone())>
                                        <div class="font-medium">{hit.name.clone()}</div>
                                        <div class="text-muted-foreground text-xs">{label}</div>
                                    </button>
                                </li>
                            }
                        }
                    </For>
                </ul>
            </Show>
            <Field label="Anlageklasse" r#for="h_class"><Select id="h_class" value=class options=class_options /></Field>
            <Field label="Stück" r#for="h_qty"><Input id="h_qty" value=quantity required=true placeholder="12,5" /></Field>
            <Field label="Einstand gesamt (optional)" r#for="h_cost"><Input id="h_cost" value=cost placeholder="5.000,00" /></Field>
            <Field label="Kurs (leer = automatisch)" r#for="h_price"><Input id="h_price" value=price placeholder="98,45" /></Field>
            <div class="sm:col-span-2 lg:col-span-3"><ErrorAlert message=error.into() /></div>
            <div class="sm:col-span-2 lg:col-span-3"><Button submit=true>"Position anlegen"</Button></div>
        </form>
    }
}

#[component]
pub fn SavingsPlans(
    pid: Uuid,
    plans: Vec<SavingsPlan>,
    holdings: Vec<Holding>,
    accounts: Vec<Account>,
    can_edit: bool,
    reload: Callback<()>,
) -> impl IntoView {
    let adding = RwSignal::new(false);
    let empty = plans.is_empty();
    let depot_options = depots(&accounts);
    view! {
        <Card>
            <CardHeader>
                <div class="flex flex-wrap items-start justify-between gap-3">
                <div class="grid min-w-0 flex-1 basis-56 gap-1.5">
                    <CardTitle>"Sparpläne"</CardTitle>
                    <CardDescription>"Was regelmäßig ins Depot fließt."</CardDescription>
                </div>
                <Show when=move || can_edit>
                    <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(move |_| adding.update(|a| *a = !*a))>
                        {move || if adding.get() { "Abbrechen" } else { "Sparplan hinzufügen" }}
                    </Button>
                </Show>
                </div>
            </CardHeader>
            <CardContent class="grid gap-3">
                {
                    let depot_options = depot_options.clone();
                    let holdings = holdings.clone();
                    move || adding.get().then(|| view! {
                        <AddPlan pid depots=depot_options.clone() holdings=holdings.clone() done=Callback::new(move |_| { adding.set(false); reload.run(()); }) />
                    })
                }
                <Show when=move || empty>
                    <p class="text-muted-foreground text-sm">"Noch keine Sparpläne."</p>
                </Show>
                {plans.into_iter().map(|p| view! { <PlanRow pid plan=p can_edit reload /> }).collect_view()}
            </CardContent>
        </Card>
    }
}

#[component]
fn PlanRow(pid: Uuid, plan: SavingsPlan, can_edit: bool, reload: Callback<()>) -> impl IntoView {
    let id = plan.id;
    let active = plan.active;
    let next = plan
        .next_execution
        .map(|d| format!("nächste Ausführung {}", d.format("%d.%m.%Y")))
        .unwrap_or_else(|| "pausiert".into());
    let monthly = (plan.interval != SavingsInterval::Monthly && active)
        .then(|| format!("≈ {} / Monat", money(&plan.monthly)));
    let subtitle = [plan.isin.clone(), Some(next)]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    // Weekly rhythms ignore the day of the month.
    let rhythm = match plan.interval {
        SavingsInterval::Weekly | SavingsInterval::Biweekly => interval_label(plan.interval).to_owned(),
        other => format!("{}, am {}.", interval_label(other), plan.day_of_month),
    };
    let row_error = RwSignal::new(None::<Problem>);
    let toggle = move |_| {
        row_error.set(None);
        spawn_local(async move {
            let req = UpdateSavingsPlan {
                active: Some(!active),
                ..Default::default()
            };
            match api::patch::<_, SavingsPlan>(&format!("/api/v1/portfolios/{pid}/savings-plans/{id}"), &req)
                .await
            {
                Ok(_) => reload.run(()),
                Err(e) => row_error.set(Some(e.into())),
            }
        });
    };
    let delete = move |_| {
        row_error.set(None);
        spawn_local(async move {
            match api::delete(&format!("/api/v1/portfolios/{pid}/savings-plans/{id}")).await {
                Ok(_) => reload.run(()),
                Err(e) => row_error.set(Some(e.into())),
            }
        });
    };
    view! {
        <div class=format!("grid gap-2 border-b pb-3 last:border-b-0 last:pb-0 {}", if active { "" } else { "opacity-60" })>
            <div class="flex items-start justify-between gap-3">
                <div class="min-w-0">
                    <div class="truncate font-medium">{plan.name.clone()}</div>
                    <div class="text-muted-foreground truncate text-xs">{subtitle}</div>
                </div>
                <div class="shrink-0 text-right">
                    <div class="font-medium tabular-nums">{money(&plan.amount)}</div>
                    <div class="text-muted-foreground text-xs">{rhythm}</div>
                    <div class="text-muted-foreground text-xs">{monthly}</div>
                </div>
            </div>
            <Show when=move || can_edit>
                <div class="flex justify-end gap-1">
                    <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(toggle)>
                        {if active { "Pausieren" } else { "Fortsetzen" }}
                    </Button>
                    <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm on_click=Callback::new(delete)>
                        "Löschen"
                    </Button>
                </div>
            </Show>
            <ErrorAlert message=row_error.into() />
        </div>
    }
}

#[component]
fn AddPlan(
    pid: Uuid,
    depots: Vec<(String, String)>,
    holdings: Vec<Holding>,
    done: Callback<()>,
) -> impl IntoView {
    let account = RwSignal::new(depots.first().map(|d| d.0.clone()).unwrap_or_default());
    let holding = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let amount_text = RwSignal::new(String::new());
    let interval = RwSignal::new("monthly".to_owned());
    let day = RwSignal::new("1".to_owned());
    let error = RwSignal::new(None::<Problem>);
    let interval_options: Vec<(String, String)> = INTERVALS
        .iter()
        .map(|i| (key(i), interval_label(*i).to_owned()))
        .collect();
    let day_options: Vec<(String, String)> = (1..=28).map(|d| (d.to_string(), format!("{d}."))).collect();
    let holding_options = Memo::new(move |_| {
        let aid = account.get();
        let mut list = vec![(String::new(), "Keine (frei benennen)".to_owned())];
        list.extend(
            holdings
                .iter()
                .filter(|h| h.account_id.to_string() == aid)
                .map(|h| (h.id.to_string(), h.name.clone())),
        );
        list
    });
    // A holding picked for another depot must not stick when the depot changes.
    Effect::new(move |prev: Option<String>| {
        let aid = account.get();
        if prev.is_some_and(|p| p != aid) {
            holding.set(String::new());
        }
        aid
    });
    let free_name = move || holding.get().is_empty();
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let Ok(account_id) = Uuid::parse_str(&account.get_untracked()) else {
            error.set(Some("Lege zuerst ein Depot als Konto an.".into()));
            return;
        };
        let Some(value) = parse_amount(&amount_text.get_untracked()) else {
            error.set(Some("Bitte die Sparrate eintragen, z. B. 250".into()));
            return;
        };
        let req = CreateSavingsPlan {
            account_id,
            // Only a position of the chosen depot.
            holding_id: Uuid::parse_str(&holding.get_untracked()).ok().filter(|h| {
                holding_options
                    .get_untracked()
                    .iter()
                    .any(|(id, _)| *id == h.to_string())
            }),
            name: Some(name.get_untracked()).filter(|s| !s.trim().is_empty()),
            isin: None,
            amount: value,
            interval: from_key(&interval.get_untracked()).unwrap_or(SavingsInterval::Monthly),
            day_of_month: day.get_untracked().parse().ok(),
        };
        spawn_local(async move {
            match api::post::<_, SavingsPlan>(&format!("/api/v1/portfolios/{pid}/savings-plans"), &req).await
            {
                Ok(_) => done.run(()),
                Err(e) => error.set(Some(e.into())),
            }
        });
    };
    view! {
        <form class="bg-muted/40 grid gap-3 rounded-md border p-3 sm:grid-cols-2" on:submit=submit>
            <Field label="Depot" r#for="sp_account"><Select id="sp_account" value=account options=depots /></Field>
            <Field label="Position" r#for="sp_holding">
                {move || view! { <Select id="sp_holding" value=holding options=holding_options.get() /> }}
            </Field>
            <Show when=free_name>
                <div class="sm:col-span-2">
                    <Field label="Name" r#for="sp_name"><Input id="sp_name" value=name placeholder="z. B. FTSE All-World" /></Field>
                </div>
            </Show>
            <Field label="Sparrate" r#for="sp_amount"><Input id="sp_amount" value=amount_text required=true placeholder="250,00" /></Field>
            <Field label="Rhythmus" r#for="sp_interval"><Select id="sp_interval" value=interval options=interval_options /></Field>
            <Field label="Ausführungstag" r#for="sp_day"><Select id="sp_day" value=day options=day_options /></Field>
            <div class="sm:col-span-2"><ErrorAlert message=error.into() /></div>
            <div class="sm:col-span-2"><Button submit=true>"Sparplan anlegen"</Button></div>
        </form>
    }
}
