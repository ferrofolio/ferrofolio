//! Start page of one portfolio: only the totals, the allocation, the largest
//! positions and the reserves at a glance. Everything else lives on the Depot
//! and Konten pages, which the cards here link to.

use ferrofolio_types::portfolio::{
    Account, AccountAllocation, Balance, CreateAccount, CreateReserve, History, Holding, Portfolio,
    RecordBalance, Reserve, SavingsPlan, Summary,
};
use ferrofolio_types::{AccountKind, Allocation, Money, ReserveKind};
use leptos::prelude::*;
use leptos::task::spawn_local;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use uuid::Uuid;

use super::chart::{Point, Range};
use super::depot::error_view;
use super::depots::{DepotView, Position, depots, positions};
use super::detail::{ValueCard, percent_headline, return_series, segmented};
use super::investments::{AllocationCard, asset_class_label, percent, signed};
use super::shell::{Nav, Page, role_badge};
use crate::api;
use crate::format::{money, parse_amount, totals};
use crate::problem::Problem;
use crate::ui::{
    Badge, BadgeVariant, Button, ButtonSize, ButtonVariant, Card, CardContent, CardDescription, CardHeader,
    CardTitle, ErrorAlert, Field, Input, Progress, Select,
};

#[derive(Clone)]
pub struct Data {
    pub summary: Summary,
    pub accounts: Vec<Account>,
    pub reserves: Vec<Reserve>,
    pub holdings: Vec<Holding>,
    pub plans: Vec<SavingsPlan>,
}

pub fn account_kind_label(kind: AccountKind) -> &'static str {
    match kind {
        AccountKind::Checking => "Girokonto",
        AccountKind::Savings => "Tagesgeld",
        AccountKind::FixedTerm => "Festgeld",
        AccountKind::Brokerage => "Depot",
        AccountKind::CreditCard => "Kreditkarte",
        AccountKind::Cash => "Bargeld",
        AccountKind::Other => "Sonstiges",
    }
}

fn reserve_kind_label(kind: ReserveKind) -> &'static str {
    match kind {
        ReserveKind::InstantAccess => "Tagesgeld",
        ReserveKind::FixedTerm => "Festgeld",
        ReserveKind::Cashflow => "Cashflow (Girokonto)",
        ReserveKind::Emergency => "Notgroschen",
        ReserveKind::Custom => "Eigene Rücklage",
    }
}

const ACCOUNT_KINDS: [AccountKind; 7] = [
    AccountKind::Checking,
    AccountKind::Savings,
    AccountKind::FixedTerm,
    AccountKind::Brokerage,
    AccountKind::CreditCard,
    AccountKind::Cash,
    AccountKind::Other,
];

const RESERVE_KINDS: [ReserveKind; 5] = [
    ReserveKind::InstantAccess,
    ReserveKind::FixedTerm,
    ReserveKind::Cashflow,
    ReserveKind::Emergency,
    ReserveKind::Custom,
];

/// The snake_case name serde uses, for <select> values.
pub fn key<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

pub fn from_key<T: serde::de::DeserializeOwned>(s: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(s.to_owned())).ok()
}

pub async fn load(pid: Uuid) -> Result<Data, api::Error> {
    let base = format!("/api/v1/portfolios/{pid}");
    let summary = api::get(&format!("{base}/summary")).await?;
    let accounts = api::get(&format!("{base}/accounts")).await?;
    let reserves = api::get(&format!("{base}/reserves")).await?;
    let holdings = api::get(&format!("{base}/holdings")).await?;
    let plans = api::get(&format!("{base}/savings-plans")).await?;
    Ok(Data {
        summary,
        accounts,
        reserves,
        holdings,
        plans,
    })
}

#[component]
pub fn Dashboard(portfolio: Portfolio) -> impl IntoView {
    let pid = portfolio.id;
    let data = LocalResource::new(move || load(pid));
    let history = LocalResource::new(move || async move {
        api::get::<History>(&format!("/api/v1/portfolios/{pid}/history")).await
    });

    view! {
        <div class="flex flex-wrap items-end justify-between gap-2">
            <div>
                <h1 class="text-2xl font-semibold tracking-tight">{portfolio.name.clone()}</h1>
                <p class="text-muted-foreground text-sm">
                    {format!("Besitzer: {} · ", portfolio.owner.display_name)}
                    {role_badge(portfolio.role)}
                </p>
            </div>
        </div>
        {move || match data.get() {
            None => view! { <p class="text-muted-foreground text-sm">"Lade …"</p> }.into_any(),
            Some(Err(e)) => error_view(e),
            Some(Ok(d)) => view! {
                <Kpis summary=d.summary.clone() plans=d.plans.clone() />
                <NetWorthCard headline=totals(&d.summary.net_worth) history />
                <div class="grid gap-6 lg:grid-cols-5">
                    <div class="flex flex-col gap-6 lg:col-span-2">
                        <AllocationCard slices=d.summary.allocation.clone() />
                        <ReservesGlance summary=d.summary.clone() />
                    </div>
                    <div class="flex flex-col gap-6 lg:col-span-3">
                        <TopHoldings pid positions=positions(&d.holdings, &depots(&d.accounts, &d.holdings)) />
                    </div>
                </div>
            }.into_any(),
        }}
    }
}

#[derive(Clone, Copy, PartialEq)]
enum NetWorthView {
    Sum,
    Return,
}

/// Net worth over time, or the return of the positions in percent.
#[component]
fn NetWorthCard(headline: String, history: LocalResource<Result<History, api::Error>>) -> impl IntoView {
    let view_mode = RwSignal::new(NetWorthView::Sum);
    let range = RwSignal::new(Range::Year);
    move || {
        let h = match history.get()? {
            Ok(h) => h,
            // The other cards stay; this one says what went wrong.
            Err(e) => return Some(error_view(e)),
        };
        let mode = view_mode.get();
        let toggle = segmented(
            view_mode,
            vec![
                (NetWorthView::Sum, "Vermögen"),
                (NetWorthView::Return, "Rendite %"),
            ],
        );
        Some(match mode {
            NetWorthView::Sum => {
                let points: Vec<Point> = h
                    .points
                    .iter()
                    .map(|p| (p.day, p.value, p.invested.unwrap_or_default()))
                    .collect();
                let unit = money(&Money::new(Decimal::ZERO, h.currency))
                    .trim_start_matches("0,00 ")
                    .to_owned();
                view! {
                    <ValueCard
                        title="Vermögensverlauf"
                        headline=headline.clone()
                        series=Signal::derive(move || points.clone())
                        unit
                        note="Alle Konten und Depots zusammen. Grün liegt über, rot unter dem eingesetzten Geld (Cash plus Einstand der Positionen).".to_owned()
                        change_label=" Gewinn im Zeitraum (ohne Einzahlungen)"
                        gain_change=true
                        toggle
                        range
                    />
                }
                .into_any()
            }
            NetWorthView::Return => {
                // Unrealized gain (value minus cash and cost) over the
                // purchase cost of the positions.
                let base: Vec<Point> = h
                    .points
                    .iter()
                    .filter_map(|p| {
                        let cost = p.cost?;
                        Some((p.day, cost + p.value - p.invested.unwrap_or(p.value), cost))
                    })
                    .collect();
                let points = return_series(&base);
                let current = percent_headline(&base);
                view! {
                    <ValueCard
                        title="Rendite der Positionen"
                        headline=current
                        series=Signal::derive(move || points.clone())
                        unit="%"
                        note="Kursgewinn aller Positionen im Verhältnis zu ihrem Einstand am jeweiligen Tag. Grün über, rot unter 0 %.".to_owned()
                        change_label=" Prozentpunkte im Zeitraum"
                        gain_change=true
                        toggle
                        range
                    />
                }
                .into_any()
            }
        })
    }
}

#[component]
fn Kpis(summary: Summary, plans: Vec<SavingsPlan>) -> impl IntoView {
    let nav = Nav::get();
    let tile = move |label: &'static str, value: String, hint: AnyView, target: Option<Page>| {
        let card = view! {
            <Card class="h-full gap-2">
                <CardHeader>
                    // Two tiles side by side leave little room on a small phone.
                    <CardDescription class="hyphens-auto">{label}</CardDescription>
                    <CardTitle class="text-base tabular-nums min-[360px]:text-lg sm:text-2xl">{value}</CardTitle>
                </CardHeader>
                <CardContent class="text-muted-foreground text-xs">{hint}</CardContent>
            </Card>
        };
        match target {
            Some(page) => view! {
                <button
                    type="button"
                    class="focus-visible:ring-ring/50 rounded-xl text-left transition-shadow outline-none hover:shadow-md focus-visible:ring-[3px]"
                    title=format!("{} öffnen", page.label())
                    on:click=move |_| nav.go(page)
                >
                    {card}
                </button>
            }.into_any(),
            None => card.into_any(),
        }
    };
    let gain = summary.gain.first().copied();
    let invested = summary.invested.first().map_or(Decimal::ZERO, |m| m.amount);
    let gain_hint = match gain {
        Some(g) => {
            let (text, class) = signed(&g);
            let pct = percent(g.amount, invested)
                .map(|p| format!(" ({p})"))
                .unwrap_or_default();
            view! { <span class=format!("font-medium {class}")>{format!("{text}{pct}")}</span>" seit Kauf" }
                .into_any()
        }
        None => "Noch keine Kurse eingetragen".into_any(),
    };
    let active = plans.iter().filter(|p| p.active).count();
    let next = plans
        .iter()
        .filter(|p| p.active)
        .filter_map(|p| p.next_execution)
        .min()
        .map(|d| format!(", nächste am {}", d.format("%d.%m.")))
        .unwrap_or_default();
    let plans_hint = match active {
        0 => "Kein aktiver Sparplan".to_owned(),
        1 => format!("1 aktiver Sparplan{next}"),
        n => format!("{n} aktive Sparpläne{next}"),
    };
    let unallocated = summary
        .unallocated_cash
        .iter()
        .filter(|m| !m.amount.is_zero())
        .cloned()
        .collect::<Vec<_>>();
    let cash_hint = if unallocated.is_empty() {
        "Vollständig auf Rücklagen verteilt".to_owned()
    } else {
        format!("{} ohne Rücklage", totals(&unallocated))
    };
    view! {
        <div class="grid grid-cols-2 gap-3 sm:gap-4 xl:grid-cols-4">
            {tile("Gesamtvermögen", totals(&summary.net_worth), "Depots und Konten zusammen".into_any(), None)}
            {tile("Depotwert", totals(&summary.investments), gain_hint, Some(Page::Holdings))}
            {tile("Sparrate pro Monat", totals(&summary.savings_per_month), plans_hint.into_any(), Some(Page::Plans))}
            {tile("Cash", totals(&summary.cash), cash_hint.into_any(), Some(Page::Accounts))}
        </div>
    }
}

/// How many positions the start page lists.
const TOP_HOLDINGS: usize = 5;

/// The largest positions by value, read-only, with a link to all of them.
#[component]
fn TopHoldings(pid: Uuid, positions: Vec<Position>) -> impl IntoView {
    let nav = Nav::get();
    let choice = DepotView::get();
    let count = positions.len();
    let mut top = positions;
    // Rank in the base currency so USD and EUR positions compare fairly;
    // positions without a base value (unpriced, no FX rate) go last.
    top.sort_by(|a, b| {
        let v = |p: &Position| p.value_base.map(|m| m.amount);
        v(b).cmp(&v(a))
    });
    top.truncate(TOP_HOLDINGS);
    let link_label = match count {
        0 => "Position hinzufügen".to_owned(),
        1 => "Zur Position".to_owned(),
        n => format!("Alle {n} Positionen"),
    };
    view! {
        <Card>
            <CardHeader>
                <div class="flex flex-wrap items-start justify-between gap-3">
                    <div class="grid min-w-0 flex-1 basis-56 gap-1.5">
                        <CardTitle>"Größte Positionen"</CardTitle>
                        <CardDescription>"Nach aktuellem Wert"</CardDescription>
                    </div>
                    <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm on_click=Callback::new(move |_| nav.go(Page::Holdings))>
                        {format!("{link_label} →")}
                    </Button>
                </div>
            </CardHeader>
            <CardContent class="grid gap-1">
                <Show when=move || count == 0>
                    <p class="text-muted-foreground text-sm">"Noch keine Positionen."</p>
                </Show>
                {top.into_iter().map(|p| {
                    let first = &p.parts[0];
                    let id = first.id;
                    let name = first.name.clone();
                    let class = asset_class_label(first.asset_class);
                    let several = p.parts.len() > 1;
                    let subtitle = if several {
                        format!("{class} · {} Depots", p.depot_count())
                    } else {
                        class.to_owned()
                    };
                    let value = p.market_value().as_ref().map(money).unwrap_or_else(|| "–".into());
                    let gain = p.gain.map(|g| {
                        let (text, class) = signed(&g);
                        let pct = percent(g.amount, p.invested).unwrap_or(text);
                        view! { <span class=format!("text-xs font-medium {class}")>{pct}</span> }
                    });
                    // One in several depots has no page of its own; the depot
                    // page lists its parts.
                    let open = move |_| {
                        if several {
                            choice.reveal(&p);
                            nav.go(Page::Holdings);
                        } else {
                            nav.go(Page::Holding { portfolio: pid, id });
                        }
                    };
                    view! {
                        <button
                            type="button"
                            class="hover:bg-muted/50 -mx-2 flex items-center justify-between gap-3 rounded-md px-2 py-2.5 text-left"
                            on:click=open
                        >
                            <div class="min-w-0">
                                <div class="truncate font-medium">{name}</div>
                                <div class="text-muted-foreground truncate text-xs">{subtitle}</div>
                            </div>
                            <div class="shrink-0 text-right">
                                <div class="tabular-nums font-medium">{value}</div>
                                {gain}
                            </div>
                        </button>
                    }
                }).collect_view()}
            </CardContent>
        </Card>
    }
}

/// Reserves in one line each, with a link to the Konten page.
#[component]
fn ReservesGlance(summary: Summary) -> impl IntoView {
    let nav = Nav::get();
    let empty = summary.reserves.is_empty();
    view! {
        <Card>
            <CardHeader>
                <div class="flex flex-wrap items-start justify-between gap-3">
                    <div class="grid min-w-0 flex-1 basis-56 gap-1.5">
                        <CardTitle>"Rücklagen"</CardTitle>
                        <CardDescription>"Wofür dein Cash gedacht ist"</CardDescription>
                    </div>
                    <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm on_click=Callback::new(move |_| nav.go(Page::Reserves))>
                        "Details →"
                    </Button>
                </div>
            </CardHeader>
            <CardContent class="grid gap-3">
                <Show when=move || empty>
                    <p class="text-muted-foreground text-sm">"Noch keine Rücklagen."</p>
                </Show>
                {summary.reserves.into_iter().map(|r| {
                    let progress = r.reserve.target.and_then(|t| {
                        let have = r.total.iter().find(|m| m.currency == t.currency).map_or(Decimal::ZERO, |m| m.amount);
                        (t.amount > Decimal::ZERO).then(|| (have / t.amount * Decimal::ONE_HUNDRED).to_f64().unwrap_or(0.0))
                    });
                    view! {
                        <div class="grid gap-1.5">
                            <div class="flex items-baseline justify-between gap-2 text-sm">
                                <span class="truncate">{r.reserve.name.clone()}</span>
                                <span class="tabular-nums font-medium">{totals(&r.total)}</span>
                            </div>
                            {progress.map(|p| view! { <Progress value=p /> })}
                        </div>
                    }
                }).collect_view()}
            </CardContent>
        </Card>
    }
}

#[component]
pub fn Reserves(summary: Summary) -> impl IntoView {
    let empty = summary.reserves.is_empty();
    view! {
        <Card>
            <CardHeader>
                <CardTitle>"Rücklagen"</CardTitle>
                <CardDescription>"Wofür dein Cash gedacht ist."</CardDescription>
            </CardHeader>
            <CardContent class="grid gap-5">
                <Show when=move || empty>
                    <p class="text-muted-foreground text-sm">
                        "Noch keine Rücklagen. Lege z. B. Tagesgeld, Festgeld und Cashflow an; Konten landen dann automatisch in der passenden Rücklage."
                    </p>
                </Show>
                {summary.reserves.into_iter().map(|r| {
                    let total = totals(&r.total);
                    let progress = r.reserve.target.and_then(|t| {
                        let have = r.total.iter().find(|m| m.currency == t.currency).map_or(Decimal::ZERO, |m| m.amount);
                        (t.amount > Decimal::ZERO).then(|| (have / t.amount * Decimal::ONE_HUNDRED).to_f64().unwrap_or(0.0))
                            .map(|p| (p, money(&t)))
                    });
                    view! {
                        <div class="grid gap-2">
                            <div class="flex items-baseline justify-between gap-2">
                                <div>
                                    <div class="font-medium">{r.reserve.name.clone()}</div>
                                    <div class="text-muted-foreground text-xs">{reserve_kind_label(r.reserve.kind)}</div>
                                </div>
                                <div class="tabular-nums font-medium">{total}</div>
                            </div>
                            {progress.map(|(p, target)| view! {
                                <Progress value=p />
                                <div class="text-muted-foreground text-xs">{format!("{:.0} % von {target}", p)}</div>
                            })}
                        </div>
                    }
                }).collect_view()}
            </CardContent>
        </Card>
    }
}

#[component]
pub fn Accounts(
    pid: Uuid,
    accounts: Vec<Account>,
    reserves: Vec<Reserve>,
    can_edit: bool,
    reload: Callback<()>,
) -> impl IntoView {
    let empty = accounts.is_empty();
    view! {
        <Card>
            <CardHeader>
                <CardTitle>"Konten"</CardTitle>
                <CardDescription>"Stände trägst du manuell ein oder holst sie über eine Bankverbindung."</CardDescription>
            </CardHeader>
            <CardContent class="grid gap-1">
                <Show when=move || empty>
                    <p class="text-muted-foreground text-sm">"Noch keine Konten."</p>
                </Show>
                {accounts.into_iter().map(|a| view! {
                    <AccountRow pid account=a reserves=reserves.clone() can_edit reload />
                }).collect_view()}
            </CardContent>
        </Card>
    }
}

#[component]
fn AccountRow(
    pid: Uuid,
    account: Account,
    reserves: Vec<Reserve>,
    can_edit: bool,
    reload: Callback<()>,
) -> impl IntoView {
    let open = RwSignal::new(None::<Panel>);
    let balance_text = account.value.as_ref().map(money).unwrap_or_else(|| "–".into());
    let as_of = account
        .balance
        .as_ref()
        .map(|b| format!("Stand {}", b.as_of.format("%d.%m.%Y")))
        .unwrap_or_else(|| "Noch kein Stand".into());
    let subtitle = [
        Some(account_kind_label(account.kind).to_owned()),
        account.institution.clone(),
        Some(as_of),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let archived = account.archived;
    let nav = Nav::get();
    let account_id = account.id;
    let toggle = move |p: Panel| open.update(|o| *o = if *o == Some(p) { None } else { Some(p) });
    let account_for_panel = account.clone();

    view! {
        <div class="hover:bg-muted/50 -mx-2 grid gap-3 rounded-md px-2 py-3">
            // On a phone the buttons get a line of their own below name and balance.
            <div class="flex flex-wrap items-center gap-x-3 gap-y-2">
                <div class="min-w-0 flex-1">
                    <div class="flex items-center gap-2 font-medium">
                        <button
                            type="button"
                            class="truncate text-left underline-offset-4 hover:underline"
                            on:click=move |_| nav.go(Page::Account { portfolio: pid, id: account_id })
                        >
                            {account.name.clone()}
                        </button>
                        <Show when=move || archived>
                            <Badge variant=BadgeVariant::Outline>"archiviert"</Badge>
                        </Show>
                    </div>
                    <div class="text-muted-foreground truncate text-xs">{subtitle}</div>
                </div>
                <span class="shrink-0 tabular-nums font-medium">{balance_text}</span>
                <Show when=move || can_edit>
                    <div class="flex w-full justify-end gap-2 sm:w-auto">
                        <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(move |_| toggle(Panel::Balance))>
                            "Stand"
                        </Button>
                        <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm on_click=Callback::new(move |_| toggle(Panel::Allocation))>
                            "Rücklagen"
                        </Button>
                    </div>
                </Show>
            </div>
            {move || match open.get() {
                Some(Panel::Balance) => view! {
                    <BalanceForm pid account=account_for_panel.clone() done=Callback::new(move |_| { open.set(None); let _ = reload.try_run(()); }) />
                }.into_any(),
                Some(Panel::Allocation) => view! {
                    <AllocationForm pid account=account_for_panel.clone() reserves=reserves.clone() done=Callback::new(move |_| { open.set(None); let _ = reload.try_run(()); }) />
                }.into_any(),
                None => ().into_any(),
            }}
        </div>
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Panel {
    Balance,
    Allocation,
}

#[component]
pub fn BalanceForm(
    pid: Uuid,
    account: Account,
    done: Callback<()>,
    /// Amount and date kept by the caller, e.g. across a page reload.
    #[prop(optional)]
    draft: Option<(RwSignal<String>, RwSignal<String>)>,
    /// A save under way, kept by the caller so a reopened form cannot send
    /// a second one before the first has landed.
    #[prop(optional)]
    pending: Option<RwSignal<bool>>,
    /// The save error, kept by the caller so it survives a remount.
    #[prop(optional)]
    error: Option<RwSignal<Option<Problem>>>,
) -> impl IntoView {
    let (amount, date) =
        draft.unwrap_or_else(|| (RwSignal::new(String::new()), RwSignal::new(String::new())));
    let pending = pending.unwrap_or_else(|| RwSignal::new(false));
    let error = error.unwrap_or_else(|| RwSignal::new(None::<Problem>));
    let aid = account.id;
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if pending.get_untracked() {
            return;
        }
        let Some(value) = parse_amount(&amount.get_untracked()) else {
            error.set(Some("Bitte einen Betrag eingeben, z. B. 1.234,56".into()));
            return;
        };
        let as_of = chrono_date(&date.get_untracked());
        pending.set(true);
        spawn_local(async move {
            let res = api::post::<_, Balance>(
                &format!("/api/v1/portfolios/{pid}/accounts/{aid}/balances"),
                &RecordBalance { amount: value, as_of },
            )
            .await;
            match res {
                Ok(_) => {
                    let _ = pending.try_set(false);
                    let _ = done.try_run(());
                }
                Err(e) => {
                    let _ = error.try_set(Some(e.into()));
                    let _ = pending.try_set(false);
                }
            }
        });
    };
    view! {
        <form class="bg-muted/40 grid gap-3 rounded-md border p-3 sm:grid-cols-[1fr_1fr_auto] sm:items-end" on:submit=submit>
            <Field label=format!("Kontostand ({})", account.currency) r#for=format!("amount-{aid}")>
                <Input id=format!("amount-{aid}") value=amount placeholder="1.234,56" required=true />
            </Field>
            <Field label="Datum (leer = heute)" r#for=format!("date-{aid}")>
                <Input id=format!("date-{aid}") kind="date" value=date />
            </Field>
            <Button submit=true disabled=pending>"Speichern"</Button>
            <div class="sm:col-span-3"><ErrorAlert message=error.into() /></div>
        </form>
    }
}

pub fn chrono_date(s: &str) -> Option<ferrofolio_types::NaiveDate> {
    ferrofolio_types::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

fn next_row_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// One editable allocation row: reserve, rule, value.
#[derive(Clone)]
struct Row {
    /// Stable identity for the list, so removing a row never rebinds the
    /// controls of another one.
    id: u64,
    reserve: RwSignal<String>,
    rule: RwSignal<String>,
    value: RwSignal<String>,
}

#[component]
fn AllocationForm(pid: Uuid, account: Account, reserves: Vec<Reserve>, done: Callback<()>) -> impl IntoView {
    let aid = account.id;
    let rows = RwSignal::new(
        account
            .allocations
            .iter()
            .map(|a| {
                let (rule, value) = match a.allocation {
                    Allocation::Fixed(v) => ("fixed", crate::format::amount(v)),
                    Allocation::Percent(p) => ("percent", crate::format::edit_amount(p)),
                    Allocation::Remainder => ("remainder", String::new()),
                };
                Row {
                    id: next_row_id(),
                    reserve: RwSignal::new(a.reserve_id.to_string()),
                    rule: RwSignal::new(rule.into()),
                    value: RwSignal::new(value),
                }
            })
            .collect::<Vec<_>>(),
    );
    let error = RwSignal::new(None::<Problem>);
    let reserve_options: Vec<(String, String)> = reserves
        .iter()
        .map(|r| (r.id.to_string(), r.name.clone()))
        .collect();
    let first_reserve = reserves.first().map(|r| r.id.to_string());
    let no_reserves = reserves.is_empty();
    let rule_options = vec![
        ("remainder".to_owned(), "Rest".to_owned()),
        ("fixed".to_owned(), "Fester Betrag".to_owned()),
        ("percent".to_owned(), "Prozent".to_owned()),
    ];

    let add = move |_| {
        if let Some(r) = first_reserve.clone() {
            rows.update(|rows| {
                rows.push(Row {
                    id: next_row_id(),
                    reserve: RwSignal::new(r),
                    rule: RwSignal::new("remainder".into()),
                    value: RwSignal::new(String::new()),
                })
            });
        }
    };
    let save = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let mut list = Vec::new();
        for row in rows.get_untracked() {
            let Ok(reserve_id) = Uuid::parse_str(&row.reserve.get_untracked()) else {
                continue;
            };
            let allocation = match row.rule.get_untracked().as_str() {
                "fixed" | "percent" => {
                    let Some(v) = parse_amount(&row.value.get_untracked()) else {
                        error.set(Some("Bitte bei Betrag und Prozent eine Zahl eintragen.".into()));
                        return;
                    };
                    if row.rule.get_untracked() == "fixed" {
                        Allocation::Fixed(v)
                    } else {
                        Allocation::Percent(v)
                    }
                }
                _ => Allocation::Remainder,
            };
            list.push(AccountAllocation {
                reserve_id,
                allocation,
            });
        }
        spawn_local(async move {
            match api::put::<_, Account>(
                &format!("/api/v1/portfolios/{pid}/accounts/{aid}/allocations"),
                &list,
            )
            .await
            {
                Ok(_) => {
                    let _ = done.try_run(());
                }
                Err(e) => error.set(Some(e.into())),
            }
        });
    };

    view! {
        <form class="bg-muted/40 grid gap-3 rounded-md border p-3" on:submit=save>
            <p class="text-muted-foreground text-xs">
                "Erst feste Beträge, dann Prozente, dann der Rest. Ohne Regeln landet das Konto in der Rücklage, die zu seiner Art passt."
            </p>
            <Show when=move || no_reserves>
                <p class="text-sm">"Lege zuerst rechts eine Rücklage an."</p>
            </Show>
            <For each=move || rows.get() key=|r| r.id let:row>
                {
                    let id = row.id;
                    let show_value = move || row.rule.get() != "remainder";
                    view! {
                        <div class="grid gap-2 sm:grid-cols-[1fr_9rem_8rem_auto] sm:items-center">
                            <Select value=row.reserve options=reserve_options.clone() />
                            <Select value=row.rule options=rule_options.clone() />
                            <div>
                                <Show when=show_value>
                                    <Input value=row.value placeholder=if row.rule.get_untracked() == "percent" { "10" } else { "500,00" } />
                                </Show>
                            </div>
                            <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm on_click=Callback::new(move |_| rows.update(|r| r.retain(|x| x.id != id)))>
                                "Entfernen"
                            </Button>
                        </div>
                    }
                }
            </For>
            <ErrorAlert message=error.into() />
            <div class="flex gap-2">
                <Button variant=ButtonVariant::Outline size=ButtonSize::Sm disabled=Signal::derive(move || no_reserves) on_click=Callback::new(add)>
                    "Regel hinzufügen"
                </Button>
                <Button submit=true size=ButtonSize::Sm>"Speichern"</Button>
            </div>
        </form>
    }
}

#[component]
pub fn AddAccount(
    pid: Uuid,
    reload: Callback<()>,
    /// Only offer a securities account.
    #[prop(optional)]
    depot: bool,
) -> impl IntoView {
    let name = RwSignal::new(String::new());
    let kind = RwSignal::new(key(&if depot {
        AccountKind::Brokerage
    } else {
        AccountKind::Checking
    }));
    let institution = RwSignal::new(String::new());
    let iban = RwSignal::new(String::new());
    let pending = RwSignal::new(false);
    let error = RwSignal::new(None::<Problem>);
    let options: Vec<(String, String)> = ACCOUNT_KINDS
        .iter()
        .map(|k| (key(k), account_kind_label(*k).to_owned()))
        .collect();
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if pending.get_untracked() {
            return;
        }
        let Some(kind_value) = from_key::<AccountKind>(&kind.get_untracked()) else {
            return;
        };
        let req = CreateAccount {
            name: name.get_untracked(),
            kind: kind_value,
            currency: None,
            institution: Some(institution.get_untracked()).filter(|s| !s.trim().is_empty()),
            iban: Some(iban.get_untracked()).filter(|s| !s.trim().is_empty()),
            interest: None,
        };
        pending.set(true);
        spawn_local(async move {
            let res = api::post::<_, Account>(&format!("/api/v1/portfolios/{pid}/accounts"), &req).await;
            let _ = pending.try_set(false);
            match res {
                Ok(_) => {
                    name.set(String::new());
                    institution.set(String::new());
                    iban.set(String::new());
                    error.set(None);
                    let _ = reload.try_run(());
                }
                Err(e) => error.set(Some(e.into())),
            }
        });
    };
    view! {
        <Card>
            <CardHeader>
                <CardTitle>{if depot { "Depot hinzufügen" } else { "Konto hinzufügen" }}</CardTitle>
                {depot.then(|| view! {
                    <CardDescription>"Zum Beispiel eines je Anbieter. Dieselbe Aktie kann in mehreren Depots liegen."</CardDescription>
                })}
            </CardHeader>
            <CardContent>
                <form class="grid gap-4 sm:grid-cols-2" on:submit=submit>
                    <Field label="Name" r#for="acc_name">
                        <Input id="acc_name" value=name required=true placeholder=if depot { "z. B. Depot Hausbank" } else { "z. B. Girokonto DKB" } />
                    </Field>
                    {(!depot).then(|| view! {
                        <Field label="Art" r#for="acc_kind"><Select id="acc_kind" value=kind options=options /></Field>
                    })}
                    <Field label=if depot { "Anbieter (optional)" } else { "Bank (optional)" } r#for="acc_bank"><Input id="acc_bank" value=institution /></Field>
                    {(!depot).then(|| view! {
                        <Field label="IBAN (optional)" r#for="acc_iban"><Input id="acc_iban" value=iban /></Field>
                    })}
                    <div class="sm:col-span-2"><ErrorAlert message=error.into() /></div>
                    <div class="sm:col-span-2"><Button submit=true disabled=pending>{if depot { "Depot anlegen" } else { "Konto anlegen" }}</Button></div>
                </form>
            </CardContent>
        </Card>
    }
}

#[component]
pub fn AddReserve(
    pid: Uuid,
    base_currency: ferrofolio_types::Currency,
    reload: Callback<()>,
) -> impl IntoView {
    let name = RwSignal::new(String::new());
    let kind = RwSignal::new("instant_access".to_owned());
    let target = RwSignal::new(String::new());
    let error = RwSignal::new(None::<Problem>);
    let options: Vec<(String, String)> = RESERVE_KINDS
        .iter()
        .map(|k| (key(k), reserve_kind_label(*k).to_owned()))
        .collect();
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let Some(kind_value) = from_key::<ReserveKind>(&kind.get_untracked()) else {
            return;
        };
        let target_text = target.get_untracked();
        let target_money = if target_text.trim().is_empty() {
            None
        } else {
            match parse_amount(&target_text) {
                Some(v) => Some(Money::new(v, base_currency)),
                None => {
                    error.set(Some("Das Ziel muss eine Zahl sein.".into()));
                    return;
                }
            }
        };
        let req = CreateReserve {
            name: Some(name.get_untracked())
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| reserve_kind_label(kind_value).to_owned()),
            kind: kind_value,
            target: target_money,
        };
        spawn_local(async move {
            match api::post::<_, Reserve>(&format!("/api/v1/portfolios/{pid}/reserves"), &req).await {
                Ok(_) => {
                    name.set(String::new());
                    target.set(String::new());
                    error.set(None);
                    let _ = reload.try_run(());
                }
                Err(e) => error.set(Some(e.into())),
            }
        });
    };
    view! {
        <Card>
            <CardHeader>
                <CardTitle>"Rücklage hinzufügen"</CardTitle>
            </CardHeader>
            <CardContent>
                <form class="grid gap-4" on:submit=submit>
                    <Field label="Art" r#for="res_kind"><Select id="res_kind" value=kind options=options /></Field>
                    <Field label="Name (optional)" r#for="res_name"><Input id="res_name" value=name placeholder="wie die Art" /></Field>
                    <Field label=format!("Ziel in {base_currency} (optional)") r#for="res_target"><Input id="res_target" value=target placeholder="10.000" /></Field>
                    <ErrorAlert message=error.into() />
                    <Button submit=true>"Rücklage anlegen"</Button>
                </form>
            </CardContent>
        </Card>
    }
}
