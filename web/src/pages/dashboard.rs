//! Start page of one portfolio: only the totals, the allocation, the largest
//! positions and the savings goals at a glance. Everything else lives on the Depot
//! and Konten pages, which the cards here link to.

use ferrofolio_types::portfolio::{
    Account, Balance, CreateAccount, History, Holding, Portfolio, RecordBalance, SavingsPlan, Summary,
};
use ferrofolio_types::{AccountKind, Money};
use leptos::prelude::*;
use leptos::task::spawn_local;
use rust_decimal::Decimal;
use uuid::Uuid;

use super::chart::{Point, Range};
use super::depot::error_view;
use super::depots::{DepotView, Position, depots, positions};
use super::detail::{ValueCard, percent_headline, return_series, segmented};
use super::investments::{AllocationCard, asset_class_label, percent, signed};
use super::savings_goals::{AccountSplit, GoalsGlance, Savings};
use super::shell::{Nav, Page, role_badge};
use crate::api;
use crate::format::{money, parse_amount, totals};
use crate::problem::Problem;
use crate::ui::{
    Badge, BadgeVariant, Button, ButtonSize, ButtonVariant, Card, CardContent, CardDescription, CardHeader,
    CardTitle, ErrorAlert, Field, Input, Select,
};

#[derive(Clone)]
pub struct Data {
    pub summary: Summary,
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

const ACCOUNT_KINDS: [AccountKind; 7] = [
    AccountKind::Checking,
    AccountKind::Savings,
    AccountKind::FixedTerm,
    AccountKind::Brokerage,
    AccountKind::CreditCard,
    AccountKind::Cash,
    AccountKind::Other,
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
    let holdings = api::get(&format!("{base}/holdings")).await?;
    let plans = api::get(&format!("{base}/savings-plans")).await?;
    Ok(Data {
        summary,
        holdings,
        plans,
    })
}

#[component]
pub fn Dashboard(portfolio: Portfolio) -> impl IntoView {
    let pid = portfolio.id;
    let savings = Savings::of(pid);
    let data = LocalResource::new(move || savings.latest(async move || load(pid).await));
    Effect::new(move |_| {
        if let Some(Ok(d)) = data.get() {
            savings.replace(d.summary);
        }
    });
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
                <Kpis summary=d.summary.clone() plans=d.plans.clone() savings />
                <NetWorthCard headline=totals(&d.summary.net_worth) history />
                <div class="grid gap-6 lg:grid-cols-5">
                    <div class="flex flex-col gap-6 lg:col-span-2">
                        <AllocationCard slices=d.summary.allocation.clone() />
                        <SavingsGoalsCard savings />
                    </div>
                    <div class="flex flex-col gap-6 lg:col-span-3">
                        <TopHoldings pid positions=positions(&d.holdings, &depots(&d.summary.accounts, &d.holdings)) />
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
fn Kpis(summary: Summary, plans: Vec<SavingsPlan>, savings: Savings) -> impl IntoView {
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
    let cash_hint = move || {
        let mut free = savings.free_cash();
        free.retain(|m| !m.amount.is_zero());
        if free.is_empty() && savings.is_planned() {
            "Vollständig für Sparziele verplant".to_owned()
        } else {
            format!("{} frei", totals(&free))
        }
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
                    let note = p.partly_priced().then(|| view! {
                        <div class="text-muted-foreground text-xs" title="Ohne Kurs zählt der Einstand, falls er bekannt ist.">"teils ohne Kurs"</div>
                    });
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
                                {note}
                                {gain}
                            </div>
                        </button>
                    }
                }).collect_view()}
            </CardContent>
        </Card>
    }
}

/// The savings goals, with a link to where they can be changed.
#[component]
fn SavingsGoalsCard(savings: Savings) -> impl IntoView {
    let nav = Nav::get();
    view! {
        <Card>
            <CardHeader>
                <div class="flex flex-wrap items-center justify-between gap-3">
                    <CardTitle>"Sparziele"</CardTitle>
                    <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm on_click=Callback::new(move |_| nav.go(Page::SavingsGoals))>
                        "Details →"
                    </Button>
                </div>
            </CardHeader>
            <CardContent class="grid gap-4">
                <GoalsGlance savings />
            </CardContent>
        </Card>
    }
}

#[component]
pub fn Accounts(
    pid: Uuid,
    accounts: Vec<Account>,
    savings: Savings,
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
                    <AccountRow pid account=a savings can_edit reload />
                }).collect_view()}
            </CardContent>
        </Card>
    }
}

#[component]
fn AccountRow(
    pid: Uuid,
    account: Account,
    savings: Savings,
    can_edit: bool,
    reload: Callback<()>,
) -> impl IntoView {
    let open = RwSignal::new(false);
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
    let account_for_form = account.clone();

    view! {
        <div class="hover:bg-muted/50 -mx-2 grid gap-3 rounded-md px-2 py-3">
            <div class="flex flex-wrap items-center gap-x-3 gap-y-2">
                <div class="min-w-0 flex-1">
                    <div class="flex items-center gap-2 font-medium">
                        <button
                            type="button"
                            class="min-w-0 text-left break-words underline-offset-4 hover:underline"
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
                    <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(move |_| open.update(|o| *o = !*o))>
                        "Stand"
                    </Button>
                </Show>
            </div>
            <AccountSplit savings account_id />
            {move || open.get().then(|| view! {
                <BalanceForm pid account=account_for_form.clone() done=Callback::new(move |_| { open.set(false); let _ = reload.try_run(()); }) />
            })}
        </div>
    }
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
