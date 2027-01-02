//! Depot side of the dashboard: allocation, positions and savings plans.

use crate::t;
use ferrofolio_types::market::{InstrumentHit, RefreshReport};
use ferrofolio_types::portfolio::{
    Account, AllocationGroup, AllocationSlice, CreateHolding, CreateSavingsPlan, Holding, PriceMode,
    SavingsPlan, UpdateHolding, UpdateSavingsPlan,
};
use ferrofolio_types::{AssetClass, Money, SavingsInterval};
use leptos::prelude::*;
use leptos::task::spawn_local;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use uuid::Uuid;

use super::dashboard::{chrono_date, from_key, key};
use super::depots::{
    DepotView, Position, Shown, SumKey, account_picked, draft_depots, keep_position, positions,
};
use super::detail::InlineForm;
use crate::api;
use crate::format::{self, date_format, day_format, edit_amount, example, money, number, parse_amount};
use crate::problem::Problem;
use crate::ui::{
    AmountInput, Badge, BadgeVariant, Button, ButtonSize, ButtonVariant, Card, CardContent, CardDescription,
    CardHeader, CardTitle, DeleteButton, ErrorAlert, Field, Input, Select,
};

pub fn asset_class_label(class: AssetClass) -> &'static str {
    match class {
        AssetClass::Etf => t!("ETF"),
        AssetClass::Stock => t!("Stock"),
        AssetClass::Fund => t!("Fund"),
        AssetClass::Bond => t!("Bond"),
        AssetClass::Crypto => t!("Crypto"),
        AssetClass::Commodity => t!("Commodity"),
        AssetClass::Other => t!("Other"),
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
        SavingsInterval::Weekly => t!("weekly"),
        SavingsInterval::Biweekly => t!("every two weeks"),
        SavingsInterval::Monthly => t!("monthly"),
        SavingsInterval::EveryTwoMonths => t!("every two months"),
        SavingsInterval::Quarterly => t!("quarterly"),
        SavingsInterval::HalfYearly => t!("every six months"),
        SavingsInterval::Yearly => t!("yearly"),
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
        AllocationGroup::Etf => t!("ETFs"),
        AllocationGroup::Stock => t!("Stocks"),
        AllocationGroup::Fund => t!("Funds"),
        AllocationGroup::Bond => t!("Bonds"),
        AllocationGroup::Crypto => t!("Crypto"),
        AllocationGroup::Commodity => t!("Commodities"),
        AllocationGroup::OtherSecurities => t!("Other securities"),
        AllocationGroup::Depot => t!("Brokerage account without positions"),
        AllocationGroup::Cash => t!("Cash"),
        AllocationGroup::Other => t!("Other"),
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
    let p = part
        .checked_div(whole.abs())?
        .checked_mul(Decimal::ONE_HUNDRED)?
        .round_dp(1);
    let sign = if p > Decimal::ZERO { "+" } else { "" };
    Some(format!(
        "{sign}{}",
        format::percent(&format::decimal_text(&p.to_string()))
    ))
}

pub fn source_label(source: &str) -> &str {
    match source {
        "boerse_frankfurt" => "Börse Frankfurt",
        "yahoo" => "Yahoo",
        "manual" => t!("manual"),
        other => other,
    }
}

/// `18 Dec 17:35` in the browser's time zone.
pub fn local_time(t: &ferrofolio_types::DateTime<ferrofolio_types::Utc>) -> String {
    let local = in_browser_zone(t);
    format!("{} {}", local.format(day_format()), local.format("%H:%M"))
}

/// `18 Dec 2026, 17:35` in the browser's time zone.
pub fn local_date_time(t: &ferrofolio_types::DateTime<ferrofolio_types::Utc>) -> String {
    let local = in_browser_zone(t);
    format!("{}, {}", local.format(date_format()), local.format("%H:%M"))
}

fn in_browser_zone(
    t: &ferrofolio_types::DateTime<ferrofolio_types::Utc>,
) -> ferrofolio_types::DateTime<ferrofolio_types::Utc> {
    let offset = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(t.timestamp_millis() as f64))
        .get_timezone_offset();
    *t - chrono::TimeDelta::minutes(offset as i64)
}

fn refresh_error(e: &str) -> String {
    if e.starts_with("no provider knows this instrument") {
        t!("no provider knows this security").into()
    } else if e.contains("no provider supports") {
        t!("no ISIN and no symbol").into()
    } else {
        t!("providers cannot be reached").into()
    }
}

fn report_text(r: &RefreshReport) -> String {
    let mut parts = Vec::new();
    match r.updated {
        0 => {}
        1 => parts.push(t!("1 price updated").to_owned()),
        n => parts.push(t!("{n} prices updated", n)),
    }
    if r.skipped > 0 {
        parts.push(t!("{n} fetched just now", n = r.skipped));
    }
    for f in &r.failed {
        parts.push(format!("{}: {}", f.name, refresh_error(&f.error)));
    }
    if parts.is_empty() {
        t!("No positions with automatic prices.").into()
    } else {
        parts.join(" · ")
    }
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
                <CardTitle>{t!("Allocation")}</CardTitle>
                <CardDescription>
                    {if several { t!("Net worth by asset class, per currency") } else { t!("Net worth by asset class") }}
                </CardDescription>
            </CardHeader>
            <CardContent class="grid gap-6">
                <Show when=move || empty>
                    <p class="text-muted-foreground text-sm">{t!("Nothing to allocate yet.")}</p>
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
                                    <span class="font-medium">{format::percent(&format::decimal_text(&format!("{:.1}", share(s.value.amount))))}</span>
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
    static LAST_REPORT: std::cell::RefCell<Option<(Uuid, RefreshReport)>> = const { std::cell::RefCell::new(None) };
}

fn take_report(pid: Uuid) -> Option<RefreshReport> {
    LAST_REPORT.with(|r| {
        let mut r = r.borrow_mut();
        match r.take() {
            Some((p, report)) if p == pid => Some(report),
            other => {
                *r = other;
                None
            }
        }
    })
}

/// The forms for a new position and a new savings plan, kept at page level
/// so a reload, e.g. after adding the depot they are meant for, keeps their
/// drafts.
#[derive(Clone, Copy)]
pub struct DepotForms {
    position: InlineForm,
    /// The search hit chosen for the position, as (ISIN, name, symbol). Name
    /// hits from Yahoo have no ISIN, only a symbol to get prices by; it
    /// counts while ISIN and name are still the ones it came with.
    hit: RwSignal<Option<(String, String, Option<String>)>>,
    plan: InlineForm,
}

impl DepotForms {
    pub fn new() -> Self {
        Self {
            position: InlineForm::new(),
            hit: RwSignal::new(None),
            plan: InlineForm::new(),
        }
    }
}

#[component]
pub fn Holdings(
    pid: Uuid,
    holdings: Vec<Holding>,
    accounts: Vec<Account>,
    #[prop(into)] shown: Signal<Shown>,
    can_edit: bool,
    reload: Callback<()>,
) -> impl IntoView {
    let DepotForms {
        position: form, hit, ..
    } = expect_context::<DepotForms>();
    let adding = form.open;
    let refreshing = RwSignal::new(false);
    let report = RwSignal::new(take_report(pid));
    let for_form = StoredValue::new((accounts.clone(), holdings.clone()));
    let listed = Memo::new(move |_| shown.with(|s| positions(&holdings, &s.depots)));
    let empty = Memo::new(move |_| listed.with(Vec::is_empty));
    let empty_text = move || {
        shown.with(|s| {
            let none = match s.total() {
                _ if !can_edit => t!("No positions yet."),
                0 => {
                    t!("No positions yet. Add a brokerage account above, then enter your ETFs and stocks with units, cost basis and price.")
                }
                _ => {
                    t!("No positions yet. Enter your ETFs and stocks with units, cost basis and price.")
                }
            };
            s.empty_text(t!("No positions in the accounts shown."), none)
        })
    };
    let refresh_failed = RwSignal::new(None::<Problem>);
    let refresh = move |_| {
        refreshing.set(true);
        refresh_failed.set(None);
        spawn_local(async move {
            let res =
                api::post::<_, RefreshReport>(&format!("/api/v1/portfolios/{pid}/quotes/refresh"), &()).await;
            let _ = refreshing.try_set(false);
            match res {
                Ok(r) => {
                    let _ = report.try_set(Some(r.clone()));
                    LAST_REPORT.with(|last| *last.borrow_mut() = Some((pid, r)));
                    let _ = reload.try_run(());
                }
                Err(e) => {
                    let _ = report.try_set(None);
                    let _ = refresh_failed.try_set(Some(e.into()));
                }
            }
        });
    };
    let several_depots = move || shown.with(|s| s.total() > 1);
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
                    <CardTitle>{t!("Positions")}</CardTitle>
                    <CardDescription>{t!("Stocks, ETFs and more. Prices come automatically through the ISIN.")}</CardDescription>
                </div>
                <Show when=move || can_edit>
                    <div class="flex flex-wrap justify-end gap-2">
                        <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm disabled=Signal::derive(move || refreshing.get()) on_click=Callback::new(refresh)>
                            {move || if refreshing.get() { t!("Updating …") } else { t!("Update prices") }}
                        </Button>
                        <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(move |_| form.toggle())>
                            {move || if adding.get() { t!("Cancel") } else { t!("Add position") }}
                        </Button>
                    </div>
                </Show>
                </div>
            </CardHeader>
            <CardContent class="grid gap-3">
                {move || report.get().map(|r| view! { <p class="text-muted-foreground text-sm" role="status">{report_text(&r)}</p> })}
                <ErrorAlert message=refresh_failed.into() />
                {move || adding.get().then(|| {
                    let depots = for_form.with_value(|(accounts, holdings)| draft_depots(form, accounts, holdings, shown));
                    view! { <AddHolding pid depots form hit done=form.done(reload) /> }
                })}
                <Show when=move || empty.get()>
                    <p class="text-muted-foreground text-sm">{empty_text}</p>
                </Show>
                <Show when=move || !empty.get()>
                    <div class="text-muted-foreground hidden grid-cols-[minmax(10rem,1fr)_6rem_9rem_8rem_8rem_9rem] gap-3 border-b pb-2 text-xs font-medium lg:grid">
                        <span>{t!("Name")}</span>
                        <span class="text-right">{t!("Units")}</span>
                        <span class="text-right">{t!("Price")}</span>
                        <span class="text-right">{t!("Value")}</span>
                        <span class="text-right">{t!("Gain/loss")}</span>
                        <span></span>
                    </div>
                </Show>
                // By the positions in it, so a row that stays the same keeps an
                // open form when a depot is switched.
                <For
                    each=move || listed.get()
                    key=Position::ids
                    children=move |p| {
                        let first = &p.parts[0];
                        let subtitle = |depot: Option<String>| {
                            [Some(asset_class_label(first.asset_class).to_owned()), first.isin.clone(), depot]
                                .into_iter()
                                .flatten()
                                .collect::<Vec<_>>()
                                .join(" · ")
                        };
                        if let Some(sum_key) = p.key.clone().filter(|_| p.parts.len() > 1) {
                            let subtitle = subtitle(Some(t!("in {n} accounts", n = p.depot_count())));
                            let parts = p.parts.iter().map(|h| (account_name(h.account_id), h.clone())).collect();
                            view! { <MergedRow pid position=p sum_key subtitle parts can_edit reload /> }.into_any()
                        } else {
                            let subtitle = subtitle(several_depots().then(|| account_name(first.account_id)));
                            let holding = first.clone();
                            let name = holding.name.clone();
                            view! {
                                <div class="border-b pb-3 last:border-b-0 last:pb-0">
                                    <HoldingRow pid holding name subtitle can_edit reload />
                                </div>
                            }.into_any()
                        }
                    }
                />
            </CardContent>
        </Card>
    }
}

/// Columns of a position; on phones two of them, the name on its own line.
const ROW: &str =
    "grid grid-cols-2 items-center gap-x-3 gap-y-1 lg:grid-cols-[minmax(10rem,1fr)_6rem_9rem_8rem_8rem_9rem]";

/// Quantity, price, value and gain of a position.
fn figures(position: &Position) -> impl IntoView + use<> {
    let parts = position.counting();
    let first = parts[0];
    let quantity = position.quantity.map_or("–".into(), number);
    // Depots can value the same security differently, e.g. one by hand.
    let same_price = parts.iter().all(|p| p.price == first.price);
    let source = |p: &Holding| (p.price_source.clone(), p.price_time, p.price_as_of);
    let same_source = parts.iter().all(|p| source(p) == source(first));
    let price = match &first.price {
        Some(p) if same_price => money(p),
        None if same_price => "–".into(),
        _ => t!("various").into(),
    };
    let price_note = match (&first.price_source, &first.price_time, first.price_as_of) {
        _ if !same_price || !same_source => String::new(),
        (Some(src), Some(t), _) => format!("{}, {}", source_label(src), local_time(t)),
        (Some(src), None, Some(d)) => format!("{}, {}", source_label(src), d.format(date_format())),
        _ => String::new(),
    };
    let quoted = first.quoted_price.as_ref().filter(|_| same_price).map(money);
    let value = position.value.as_ref().map(money).unwrap_or_else(|| "–".into());
    let (gain, gain_class) = position
        .gain
        .as_ref()
        .map(signed)
        .unwrap_or(("–".into(), "text-muted-foreground"));
    let gain_pct = position.gain.and_then(|g| percent(g.amount, position.invested));
    view! {
        <div class="text-muted-foreground text-sm tabular-nums lg:text-right lg:text-foreground">
            <span class="lg:hidden">{t!("Units: ")}</span>{quantity}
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
    }
}

/// What to know about the price; for several positions, of any of them.
fn badges(position: &Position) -> impl IntoView + use<> {
    let parts = position.counting();
    let any = |test: fn(&Holding) -> bool| parts.iter().any(|h| test(h));
    view! {
        {any(|h| h.price.is_none()).then(|| view! { <Badge variant=BadgeVariant::Outline>{t!("Price missing")}</Badge> })}
        {any(|h| h.price_stale).then(|| view! { <Badge variant=BadgeVariant::Outline>{t!("outdated")}</Badge> })}
        {any(|h| h.price_mode == PriceMode::Manual).then(|| view! { <Badge variant=BadgeVariant::Secondary>{t!("manual")}</Badge> })}
    }
}

/// A security held in several depots: its sum, and the single positions
/// when unfolded.
#[component]
fn MergedRow(
    pid: Uuid,
    position: Position,
    sum_key: SumKey,
    #[prop(into)] subtitle: String,
    /// Depot name and position.
    parts: Vec<(String, Holding)>,
    can_edit: bool,
    reload: Callback<()>,
) -> impl IntoView {
    let choice = DepotView::get();
    let unfolded = choice.unfolded;
    let first = &position.parts[0];
    // Names a user gave can differ, or tell two positions in one depot apart.
    let same_name = position.parts.iter().all(|h| h.name == first.name);
    let key = StoredValue::new(sum_key);
    let open = Memo::new(move |_| key.with_value(|key| unfolded.with(|u| u.contains(key))));
    let toggle = move |_| {
        unfolded.update(|u| {
            let key = key.get_value();
            if !u.remove(&key) {
                u.insert(key);
            }
        })
    };
    let row = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        if let Some(row) = row.get()
            && key.with_value(|key| choice.take_revealed(key))
        {
            let options = web_sys::ScrollIntoViewOptions::new();
            options.set_block(web_sys::ScrollLogicalPosition::Center);
            row.scroll_into_view_with_scroll_into_view_options(&options);
        }
    });
    view! {
        <div class="grid gap-3 border-b pb-3 last:border-b-0 last:pb-0">
            <div class=ROW node_ref=row>
                <div class="col-span-2 min-w-0 lg:col-span-1">
                    <div class="flex items-center gap-2 font-medium">
                        <button
                            type="button"
                            class="flex min-w-0 items-center gap-1 text-left underline-offset-4 hover:underline"
                            aria-expanded=move || open.get().to_string()
                            on:click=toggle
                        >
                            <span class="truncate">{first.name.clone()}</span>
                            <svg
                                class=move || format!("text-muted-foreground size-4 shrink-0 transition-transform {}", if open.get() { "rotate-180" } else { "" })
                                viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"
                            >
                                <path d="m6 9 6 6 6-6" />
                            </svg>
                        </button>
                        {badges(&position)}
                    </div>
                    <div class="text-muted-foreground truncate text-xs">{subtitle}</div>
                </div>
                {figures(&position)}
            </div>
            {move || open.get().then(|| view! {
                <div class="grid gap-3 border-l-2 pl-3">
                    {parts.iter().cloned().map(|(depot, holding)| {
                        let subtitle = if same_name { String::new() } else { holding.name.clone() };
                        view! { <HoldingRow pid holding name=depot subtitle can_edit reload /> }
                    }).collect_view()}
                </div>
            })}
        </div>
    }
}

/// One position in one depot.
#[component]
fn HoldingRow(
    pid: Uuid,
    holding: Holding,
    /// What the row is called: the security, or below it the depot.
    #[prop(into)]
    name: String,
    #[prop(into)] subtitle: String,
    can_edit: bool,
    reload: Callback<()>,
) -> impl IntoView {
    let editing = RwSignal::new(false);
    let nav = super::shell::Nav::get();
    let hid = holding.id;
    let position = Position::of(None, vec![holding.clone()]);
    let row_error = RwSignal::new(None::<Problem>);
    let delete = move |()| {
        row_error.set(None);
        spawn_local(async move {
            match api::delete(&format!("/api/v1/portfolios/{pid}/holdings/{hid}")).await {
                Ok(_) => {
                    let _ = reload.try_run(());
                }
                Err(e) => {
                    let _ = row_error.try_set(Some(e.into()));
                }
            }
        });
    };
    view! {
        <div class="grid gap-2">
            <div class=ROW>
                <div class="col-span-2 min-w-0 lg:col-span-1">
                    <div class="flex items-center gap-2 font-medium">
                        <button
                            type="button"
                            class="truncate text-left underline-offset-4 hover:underline"
                            on:click=move |_| nav.go(super::shell::Page::Holding { portfolio: pid, id: hid })
                        >
                            {name}
                        </button>
                        {badges(&position)}
                    </div>
                    <div class="text-muted-foreground truncate text-xs">{subtitle}</div>
                </div>
                {figures(&position)}
                <div class="col-span-2 flex justify-end gap-1 lg:col-span-1">
                    <Show when=move || can_edit>
                        <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(move |_| editing.update(|e| *e = !*e))>
                            {t!("Price")}
                        </Button>
                        <DeleteButton on_delete=Callback::new(delete) />
                    </Show>
                </div>
            </div>
            <ErrorAlert message=row_error.into() />
            {
                let holding = holding.clone();
                move || editing.get().then(|| view! {
                    <PriceForm pid holding=holding.clone() open=editing reload />
                })
            }
        </div>
    }
}

#[component]
fn PriceForm(pid: Uuid, holding: Holding, open: RwSignal<bool>, reload: Callback<()>) -> impl IntoView {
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
        (
            "auto".to_owned(),
            t!("Automatic (market, otherwise manual)").to_owned(),
        ),
        ("manual".to_owned(), t!("Manual only").to_owned()),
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
            error.set(Some(
                t!(
                    "Please enter numbers, e.g. {example}",
                    example = example("1234.56")
                )
                .into(),
            ));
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
                Ok(_) => {
                    // A switched depot can have taken the form away meanwhile.
                    let _ = open.try_set(false);
                    let _ = reload.try_run(());
                }
                Err(e) => {
                    let _ = error.try_set(Some(e.into()));
                }
            }
        });
    };
    view! {
        <form class="bg-muted/40 grid gap-3 rounded-md border p-3 sm:grid-cols-[1fr_1fr_1fr_1fr_auto] sm:items-end" on:submit=submit>
            <div class="sm:col-span-5">
                {if can_auto {
                    view! {
                        <Field label=t!("Price source") r#for=format!("mode-{hid}")>
                            <Select id=format!("mode-{hid}") value=mode options=mode_options />
                        </Field>
                    }.into_any()
                } else {
                    view! {
                        <p class="text-muted-foreground text-xs">{t!("There are no automatic prices without an ISIN; the price stays manual.")}</p>
                    }.into_any()
                }}
            </div>
            <Field label=t!("Price per unit (manual)") r#for=format!("price-{hid}")>
                <AmountInput id=format!("price-{hid}") value=price placeholder=example("98.45") />
            </Field>
            <Field label=t!("Price date (empty = today)") r#for=format!("pdate-{hid}")>
                <Input id=format!("pdate-{hid}") kind="date" value=date />
            </Field>
            <Field label=t!("Units") r#for=format!("qty-{hid}")>
                <AmountInput id=format!("qty-{hid}") value=quantity />
            </Field>
            <Field label=t!("Total cost basis") r#for=format!("cost-{hid}")>
                <AmountInput id=format!("cost-{hid}") value=cost />
            </Field>
            <Button submit=true>{t!("Save")}</Button>
            <div class="sm:col-span-5"><ErrorAlert message=error.into() /></div>
        </form>
    }
}

/// Why a form cannot be saved without an account.
fn no_account(depots: &[(String, String)]) -> &'static str {
    if depots.is_empty() {
        t!("Add a brokerage account first.")
    } else {
        t!("Please choose a brokerage account.")
    }
}

#[component]
fn AddHolding(
    pid: Uuid,
    depots: Vec<(String, String)>,
    form: InlineForm,
    hit: RwSignal<Option<(String, String, Option<String>)>>,
    done: Callback<()>,
) -> impl IntoView {
    let choice = DepotView::get();
    let [account, name, isin, class, quantity, cost, price] = std::array::from_fn(|i| form.field(i));
    if class.get_untracked().is_empty() {
        class.set("etf".to_owned());
        hit.set(None);
    }
    let pending = form.pending;
    let error = form.error;
    let hits = RwSignal::new(Vec::<InstrumentHit>::new());
    let searching = RwSignal::new(false);
    let no_depot = depots.is_empty();
    let no_account = no_account(&depots);
    let search = move |_| {
        let q = Some(isin.get_untracked())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| name.get_untracked());
        if q.trim().chars().count() < 2 {
            error.set(Some(t!("Enter an ISIN or a name.").into()));
            return;
        }
        searching.set(true);
        error.set(None);
        let failed = form.failed();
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
                    failed(t!("Nothing found. You can still add the position.").into());
                }
                Ok(found) => hits.set(found),
                Err(e) => failed(e.into()),
            }
        });
    };
    let choose = move |h: InstrumentHit| {
        name.set(h.name.clone());
        isin.set(h.isin.clone().unwrap_or_default());
        hit.set(Some((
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
        if pending.get_untracked() {
            return;
        }
        let Ok(aid) = Uuid::parse_str(&account.get_untracked()) else {
            error.set(Some(no_account.into()));
            return;
        };
        let Some(qty) = parse_amount(&quantity.get_untracked()) else {
            error.set(Some(t!("Please enter the number of units.").into()));
            return;
        };
        let optional = |s: String| (!s.trim().is_empty()).then(|| parse_amount(&s));
        let cost_basis = optional(cost.get_untracked());
        let price_value = optional(price.get_untracked());
        if matches!(cost_basis, Some(None)) || matches!(price_value, Some(None)) {
            error.set(Some(t!("Cost basis and price must be numbers.").into()));
            return;
        }
        let req = CreateHolding {
            name: name.get_untracked(),
            isin: Some(isin.get_untracked()).filter(|s| !s.trim().is_empty()),
            symbol: hit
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
        pending.set(true);
        error.set(None);
        let failed = form.failed();
        spawn_local(async move {
            let res =
                api::post::<_, Holding>(&format!("/api/v1/portfolios/{pid}/accounts/{aid}/holdings"), &req)
                    .await;
            let _ = pending.try_set(false);
            match res {
                Ok(_) => {
                    choice.show(aid);
                    let _ = done.try_run(());
                }
                Err(e) => failed(e.into()),
            }
        });
    };
    view! {
        <form class="bg-muted/40 grid gap-3 rounded-md border p-3 sm:grid-cols-2 lg:grid-cols-3" on:submit=submit>
            <Show when=move || no_depot>
                <p class="text-sm sm:col-span-2 lg:col-span-3">{t!("Add a brokerage account above first.")}</p>
            </Show>
            <Field label=t!("Brokerage account") r#for="h_account"><Select id="h_account" value=account options=depots on:change=move |_| account_picked(form) /></Field>
            <Field label=t!("Name") r#for="h_name"><Input id="h_name" value=name required=true placeholder=t!("e.g. MSCI World") /></Field>
            <Field label="ISIN" r#for="h_isin">
                <div class="flex gap-2">
                    <Input id="h_isin" value=isin placeholder="IE00B4L5Y983" />
                    <Button variant=ButtonVariant::Outline disabled=Signal::derive(move || searching.get()) on_click=Callback::new(search)>
                        {t!("Look up")}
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
            <Field label=t!("Asset class") r#for="h_class"><Select id="h_class" value=class options=class_options /></Field>
            <Field label=t!("Units") r#for="h_qty"><AmountInput id="h_qty" value=quantity required=true placeholder=format::decimal_text("12.5") /></Field>
            <Field label=t!("Total cost basis (optional)") r#for="h_cost"><AmountInput id="h_cost" value=cost placeholder=example("5000") /></Field>
            <Field label=t!("Price (empty = automatic)") r#for="h_price"><AmountInput id="h_price" value=price placeholder=example("98.45") /></Field>
            <div class="sm:col-span-2 lg:col-span-3"><ErrorAlert message=error.into() /></div>
            <div class="sm:col-span-2 lg:col-span-3"><Button submit=true disabled=pending>{t!("Create position")}</Button></div>
        </form>
    }
}

#[component]
pub fn SavingsPlans(
    pid: Uuid,
    plans: Vec<SavingsPlan>,
    holdings: Vec<Holding>,
    accounts: Vec<Account>,
    #[prop(into)] shown: Signal<Shown>,
    can_edit: bool,
    reload: Callback<()>,
) -> impl IntoView {
    let form = expect_context::<DepotForms>().plan;
    let adding = form.open;
    let named = shown.with_untracked(|s| s.names_accounts(plans.iter().map(|p| p.account_id)));
    let listed = Memo::new(move |_| {
        shown.with(|s| {
            plans
                .iter()
                .filter(|p| s.covers(p.account_id))
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let for_form = StoredValue::new((accounts.clone(), holdings));
    view! {
        <Card>
            <CardHeader>
                <div class="flex flex-wrap items-start justify-between gap-3">
                <div class="grid min-w-0 flex-1 basis-56 gap-1.5">
                    <CardTitle>{t!("Savings plans")}</CardTitle>
                    <CardDescription>{t!("What you invest regularly.")}</CardDescription>
                </div>
                <Show when=move || can_edit>
                    <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(move |_| form.toggle())>
                        {move || if adding.get() { t!("Cancel") } else { t!("Add savings plan") }}
                    </Button>
                </Show>
                </div>
            </CardHeader>
            <CardContent class="grid gap-3">
                {move || adding.get().then(|| {
                    let (accounts, holdings) = for_form.get_value();
                    let depots = draft_depots(form, &accounts, &holdings, shown);
                    view! { <AddPlan pid depots holdings form done=form.done(reload) /> }
                })}
                <Show when=move || listed.with(Vec::is_empty)>
                    <p class="text-muted-foreground text-sm">
                        {move || shown.with(|s| s.empty_text(t!("No savings plans in the accounts shown."), t!("No savings plans yet.")))}
                    </p>
                </Show>
                <For
                    each=move || listed.get()
                    key=|p| p.id
                    children=move |p| {
                        let depot = accounts
                            .iter()
                            .find(|a| named && a.id == p.account_id)
                            .map(|a| a.name.clone());
                        view! { <PlanRow pid plan=p depot can_edit reload /> }
                    }
                />
            </CardContent>
        </Card>
    }
}

#[component]
fn PlanRow(
    pid: Uuid,
    plan: SavingsPlan,
    /// Its name, unless there is only one.
    depot: Option<String>,
    can_edit: bool,
    reload: Callback<()>,
) -> impl IntoView {
    let id = plan.id;
    let active = plan.active;
    let next = plan
        .next_execution
        .map(|d| t!("next run {day}", day = d.format(date_format())))
        .unwrap_or_else(|| t!("paused").into());
    let monthly = (plan.interval != SavingsInterval::Monthly && active)
        .then(|| t!("≈ {amount} / month", amount = money(&plan.monthly)));
    let subtitle = [plan.isin.clone(), depot, Some(next)]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    // Weekly rhythms ignore the day of the month.
    let rhythm = match plan.interval {
        SavingsInterval::Weekly | SavingsInterval::Biweekly => interval_label(plan.interval).to_owned(),
        other => t!(
            "{interval}, on day {day}.",
            interval = interval_label(other),
            day = plan.day_of_month
        ),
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
                Ok(_) => {
                    let _ = reload.try_run(());
                }
                Err(e) => {
                    let _ = row_error.try_set(Some(e.into()));
                }
            }
        });
    };
    let delete = move |()| {
        row_error.set(None);
        spawn_local(async move {
            match api::delete(&format!("/api/v1/portfolios/{pid}/savings-plans/{id}")).await {
                Ok(_) => {
                    let _ = reload.try_run(());
                }
                Err(e) => {
                    let _ = row_error.try_set(Some(e.into()));
                }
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
                        {if active { t!("Pause") } else { t!("Resume") }}
                    </Button>
                    <DeleteButton on_delete=Callback::new(delete) />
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
    form: InlineForm,
    done: Callback<()>,
) -> impl IntoView {
    let choice = DepotView::get();
    let [account, holding, name, amount_text, interval, day] = std::array::from_fn(|i| form.field(i));
    if interval.get_untracked().is_empty() {
        interval.set("monthly".to_owned());
        day.set("1".to_owned());
    }
    let pending = form.pending;
    let error = form.error;
    let no_account = no_account(&depots);
    keep_position(form, &holdings);
    let interval_options: Vec<(String, String)> = INTERVALS
        .iter()
        .map(|i| (key(i), interval_label(*i).to_owned()))
        .collect();
    let day_options: Vec<(String, String)> = (1..=28).map(|d| (d.to_string(), format!("{d}."))).collect();
    let holding_options = Memo::new(move |_| {
        let aid = account.get();
        let mut list = vec![(String::new(), t!("None (enter a name)").to_owned())];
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
        if pending.get_untracked() {
            return;
        }
        let Ok(account_id) = Uuid::parse_str(&account.get_untracked()) else {
            error.set(Some(no_account.into()));
            return;
        };
        let Some(value) = parse_amount(&amount_text.get_untracked()) else {
            error.set(Some(t!("Please enter the amount, e.g. 250").into()));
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
        pending.set(true);
        error.set(None);
        let failed = form.failed();
        spawn_local(async move {
            let res =
                api::post::<_, SavingsPlan>(&format!("/api/v1/portfolios/{pid}/savings-plans"), &req).await;
            let _ = pending.try_set(false);
            match res {
                Ok(_) => {
                    choice.show(account_id);
                    let _ = done.try_run(());
                }
                Err(e) => failed(e.into()),
            }
        });
    };
    view! {
        <form class="bg-muted/40 grid gap-3 rounded-md border p-3 sm:grid-cols-2" on:submit=submit>
            <Field label=t!("Brokerage account") r#for="sp_account"><Select id="sp_account" value=account options=depots on:change=move |_| account_picked(form) /></Field>
            <Field label=t!("Position") r#for="sp_holding">
                {move || view! { <Select id="sp_holding" value=holding options=holding_options.get() on:change=move |_| error.set(None) /> }}
            </Field>
            <Show when=free_name>
                <div class="sm:col-span-2">
                    <Field label=t!("Name") r#for="sp_name"><Input id="sp_name" value=name placeholder=t!("e.g. FTSE All-World") /></Field>
                </div>
            </Show>
            <Field label=t!("Amount per run") r#for="sp_amount"><AmountInput id="sp_amount" value=amount_text required=true placeholder=example("250") /></Field>
            <Field label=t!("Interval") r#for="sp_interval"><Select id="sp_interval" value=interval options=interval_options /></Field>
            <Field label=t!("Day of the month") r#for="sp_day"><Select id="sp_day" value=day options=day_options /></Field>
            <div class="sm:col-span-2"><ErrorAlert message=error.into() /></div>
            <div class="sm:col-span-2"><Button submit=true disabled=pending>{t!("Create savings plan")}</Button></div>
        </form>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentages_are_signed_and_none_without_a_usable_base() {
        let pct = |part, whole| percent(Decimal::new(part, 2), Decimal::new(whole, 2));
        assert_eq!(pct(500, 10_000).as_deref(), Some("+5.0%"));
        assert_eq!(pct(-1_234, 10_000).as_deref(), Some("−12.3%"));
        // A credit card from −100 € to −50 € went up.
        assert_eq!(pct(5_000, -10_000).as_deref(), Some("+50.0%"));
        assert_eq!(pct(-5_000, -10_000).as_deref(), Some("−50.0%"));
        assert_eq!(pct(500, 0), None);
        assert_eq!(percent(Decimal::from(10u128.pow(28)), Decimal::ONE), None);
        assert_eq!(percent(Decimal::from(10u128.pow(28)), Decimal::new(1, 2)), None);
    }
}
