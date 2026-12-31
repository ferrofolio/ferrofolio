//! Detail pages of one position and one account: value over time, key
//! figures, metadata and history (transactions or balances).

use crate::t;
use ferrofolio_types::portfolio::{
    Account, Balance, Booking, CreateTransaction, History, HistorySource, Holding, InterestSummary,
    Portfolio, SavingsPlan, Summary, Transaction, TransactionKind, TransactionLedger,
};
use ferrofolio_types::portfolio::{ImportTarget, PriceMode, UpdateAccount};
use ferrofolio_types::{AccountKind, Money, PortfolioRole};
use leptos::prelude::*;
use leptos::task::spawn_local;
use rust_decimal::Decimal;
use uuid::Uuid;

use super::chart::{LineChart, Point, Range, RangePicker, in_range};
use super::dashboard::{BalanceForm, account_kind_label, chrono_date, from_key, key};
use super::depot::error_view;
use super::depots::is_depot;
use super::import::{ImportCard, ImportState};
use super::interest::{AccountForms, Bookings, InterestCard, badge_text};
use super::investments::{asset_class_label, interval_label, local_time, percent, signed, source_label};
use super::performance::EntityPerformance;
use super::savings_goals::{AccountGoals, Savings};
use super::shell::{Nav, Page};
use crate::api;
use crate::format::{self, amount, date_format, example, money, number, parse_amount, symbol, with_unit};
use crate::problem::Problem;
use crate::ui::{
    AmountInput, Badge, BadgeVariant, Button, ButtonSize, ButtonVariant, Card, CardContent, CardDescription,
    CardHeader, CardTitle, DeleteButton, ErrorAlert, Field, Input, LongList, Select,
};

fn quantity_text(q: Decimal) -> String {
    number(q)
}

/// Back link, title, subtitle line and badges.
#[component]
fn DetailHeader(
    back: Page,
    #[prop(into)] back_label: String,
    #[prop(into)] title: String,
    children: Children,
) -> impl IntoView {
    let nav = Nav::get();
    view! {
        <div class="grid gap-2">
            <button
                type="button"
                class="text-muted-foreground hover:text-foreground w-fit text-sm"
                on:click=move |_| nav.go(back)
            >
                {format!("← {back_label}")}
            </button>
            <h1 class="text-2xl font-semibold tracking-tight wrap-anywhere">{title}</h1>
            <div class="text-muted-foreground flex flex-wrap items-center gap-2 text-sm">{children()}</div>
        </div>
    }
}

/// What the back link calls the list a detail page was opened from.
fn list_label(list: Page) -> &'static str {
    match list {
        Page::Holdings => t!("Investments"),
        _ => t!("Accounts"),
    }
}

/// Title of a missing account, named after the list it was opened from.
fn account_not_found(list: Page) -> &'static str {
    match list {
        Page::Holdings => t!("Brokerage account not found"),
        _ => t!("Account not found"),
    }
}

/// A detail address whose portfolio the user cannot see (deleted, or no
/// longer shared with them).
#[component]
pub fn UnknownPortfolio(page: Page) -> impl IntoView {
    let (back, back_label, title) = match page {
        Page::Account { .. } | Page::Depot { .. } => {
            let back = page.section().home();
            (back, list_label(back), account_not_found(back))
        }
        _ => (Page::Holdings, t!("Investments"), t!("Position not found")),
    };
    view! {
        <DetailHeader back back_label title>
            {t!("Its portfolio no longer exists or is no longer shared with you.")}
        </DetailHeader>
    }
}

/// Big number with its change over the chosen range, the range picker and
/// the chart.
#[component]
pub fn ValueCard(
    #[prop(into)] title: String,
    /// Current value, shown big.
    #[prop(into)]
    headline: String,
    series: Signal<Vec<Point>>,
    #[prop(into)] unit: String,
    #[prop(optional)] note: Option<String>,
    #[prop(optional)] toggle: Option<AnyView>,
    /// The series the change over the range is computed from, if not the
    /// one shown (for a position: the price, so buys don't count as gains).
    #[prop(optional)]
    change_of: Option<Signal<Vec<Point>>>,
    #[prop(optional, into)] change_label: Option<String>,
    /// Show the change of the gain (value minus baseline) instead, so money
    /// paid in does not count.
    #[prop(optional)]
    gain_change: bool,
    /// Shared with other cards, e.g. when a toggle swaps the card.
    #[prop(optional)]
    range: Option<RwSignal<Range>>,
) -> impl IntoView {
    let range = range.unwrap_or_else(|| RwSignal::new(Range::Year));
    let unit_chart = unit.clone();
    let shown = Signal::derive(move || in_range(&series.get(), range.get()));
    let change_label = change_label.unwrap_or_else(|| t!(" in this period").into());
    let change = move || {
        let pts = match change_of {
            Some(c) => in_range(&c.get(), range.get()),
            None => shown.get(),
        };
        let (first, last) = if gain_change {
            let (a, b) = (pts.first()?, pts.last()?);
            (a.1 - a.2, b.1 - b.2)
        } else {
            (pts.first()?.1, pts.last()?.1)
        };
        let diff = last - first;
        let pct = percent(diff, first);
        let class = if diff.is_sign_negative() && !diff.is_zero() {
            "text-red-600 dark:text-red-400"
        } else {
            "text-emerald-600 dark:text-emerald-400"
        };
        let sign = if diff.is_sign_negative() { "" } else { "+" };
        let text = if gain_change {
            format!("{sign}{}", with_unit(&amount(diff), &unit))
        } else if change_of.is_some() {
            pct.unwrap_or_else(|| "–".into())
        } else {
            match pct {
                Some(pct) => format!("{sign}{} ({pct})", with_unit(&amount(diff), &unit)),
                // From zero there is no percentage; the change alone.
                None => format!("{sign}{}", with_unit(&amount(diff), &unit)),
            }
        };
        Some(view! {
            <span class=format!("text-sm font-medium tabular-nums {class}")>{text}</span>
            <span class="text-muted-foreground text-sm">{change_label.clone()}</span>
        })
    };
    view! {
        <Card>
            <CardHeader>
                <div class="flex flex-wrap items-start justify-between gap-3">
                    <div class="grid gap-1">
                        <CardDescription>{title}</CardDescription>
                        <div class="text-3xl font-semibold tracking-tight tabular-nums">{headline}</div>
                        <div>{change}</div>
                    </div>
                    <div class="flex flex-wrap items-center gap-2">
                        {toggle}
                        <RangePicker range />
                    </div>
                </div>
            </CardHeader>
            <CardContent class="grid gap-2">
                <LineChart points=shown unit=unit_chart />
                {note.map(|n| view! { <p class="text-muted-foreground text-xs">{n}</p> })}
            </CardContent>
        </Card>
    }
}

/// Segmented toggle between views of a chart, e.g. Wert / Kurs / Rendite %.
pub fn segmented<T: Copy + PartialEq + Send + Sync + 'static>(
    selected: RwSignal<T>,
    options: Vec<(T, &'static str)>,
) -> AnyView {
    segmented_with(selected.into(), move |v| selected.set(v), options, t!("View"))
}

/// Like [`segmented`], for a choice that is stored elsewhere.
pub fn segmented_with<T: Copy + PartialEq + Send + Sync + 'static>(
    selected: Signal<T>,
    select: impl Fn(T) + Copy + Send + 'static,
    options: Vec<(T, &'static str)>,
    label: &'static str,
) -> AnyView {
    view! {
        <div class="bg-muted text-muted-foreground inline-flex items-center rounded-lg p-[3px]" role="group" aria-label=label>
            {options.into_iter().map(|(m, label)| view! {
                <button
                    type="button"
                    aria-pressed=move || (selected.get() == m).to_string()
                    class=move || format!(
                        "inline-flex h-7 items-center rounded-md px-2.5 text-xs font-medium {}",
                        if selected.get() == m { "bg-background text-foreground shadow-sm dark:bg-input/30" } else { "hover:text-foreground" },
                    )
                    on:click=move |_| select(m)
                >{label}</button>
            }).collect_view()}
        </div>
    }
    .into_any()
}

/// Gain over the baseline in percent of the baseline, per day (baseline 0).
/// Days without a baseline (nothing invested yet) are left out.
pub fn return_series(points: &[Point]) -> Vec<Point> {
    points
        .iter()
        .filter(|p| !p.2.is_zero())
        .map(|p| {
            (
                p.0,
                ((p.1 - p.2) / p.2 * Decimal::ONE_HUNDRED).round_dp(2),
                Decimal::ZERO,
            )
        })
        .collect()
}

/// The current return in percent, from the latest point of a series of
/// value and baseline, e.g. "+8,30 %"; "–" when the latest point has no
/// baseline (e.g. everything sold), rather than an older return.
pub fn percent_headline(points: &[Point]) -> String {
    match return_series(&points[points.len().saturating_sub(1)..]).last() {
        Some(p) => format!(
            "{}{}",
            if p.1.is_sign_negative() { "" } else { "+" },
            format::percent(&amount(p.1))
        ),
        None => "–".into(),
    }
}

/// The completion callback for one opened inline form. It belongs to the
/// page, not the form, so a save that lands after the form was closed still
/// refreshes; it closes the form only if no newer one was opened since, so
/// a late save never discards a fresh draft.
pub fn instance_done(
    owner: &Owner,
    open: RwSignal<bool>,
    opened: RwSignal<u32>,
    reload: Callback<()>,
) -> Callback<()> {
    opened.update_untracked(|g| *g = g.wrapping_add(1));
    let generation = opened.get_untracked();
    owner.with(|| {
        Callback::new(move |_: ()| {
            if opened.try_get_untracked() == Some(generation) {
                let _ = open.try_set(false);
            }
            let _ = reload.try_run(());
        })
    })
}

/// An inline form on a detail page, kept at page level. Saving reloads the
/// page data, which rebuilds the views below the page; state kept there
/// would be lost, so whether the form is open, which opening it is, a save
/// under way and the draft itself live here instead.
#[derive(Clone, Copy)]
pub struct InlineForm {
    pub open: RwSignal<bool>,
    opened: RwSignal<u32>,
    pub pending: RwSignal<bool>,
    pub error: RwSignal<Option<Problem>>,
    fields: [RwSignal<String>; 8],
    owner: StoredValue<Option<Owner>, LocalStorage>,
}

impl InlineForm {
    pub fn new() -> Self {
        Self {
            open: RwSignal::new(false),
            opened: RwSignal::new(0),
            pending: RwSignal::new(false),
            error: RwSignal::new(None),
            fields: std::array::from_fn(|_| RwSignal::new(String::new())),
            owner: StoredValue::new_local(Owner::current()),
        }
    }

    /// Opens a fresh form, or closes the open one.
    pub fn toggle(self) {
        if !self.open.get_untracked() {
            self.opened.update(|g| *g = g.wrapping_add(1));
            for f in self.fields {
                f.set(String::new());
            }
            self.error.set(None);
        }
        self.open.update(|o| *o = !*o);
    }

    /// A draft field; empty whenever the form is opened.
    pub fn field(self, i: usize) -> RwSignal<String> {
        self.fields[i]
    }

    /// Shows why a save failed, unless the form was opened anew since.
    pub fn failed(self) -> impl Fn(Problem) + Copy {
        let generation = self.opened.get_untracked();
        move |problem| {
            if self.opened.try_get_untracked() == Some(generation) {
                let _ = self.error.try_set(Some(problem));
            }
        }
    }

    /// The completion callback for the current opening, owned by the page:
    /// it always refreshes, and closes the form only if it was not closed
    /// and reopened since, so a late save never discards a newer draft.
    pub fn done(self, reload: Callback<()>) -> Callback<()> {
        let generation = self.opened.get_untracked();
        let opened = self.opened;
        let open = self.open;
        let make = move || {
            Callback::new(move |_: ()| {
                if opened.try_get_untracked() == Some(generation) {
                    let _ = open.try_set(false);
                }
                let _ = reload.try_run(());
            })
        };
        match self.owner.get_value() {
            Some(owner) => owner.with(make),
            None => make(),
        }
    }
}

/// Label/value rows.
fn facts<K: Into<String>>(rows: Vec<(K, String)>) -> impl IntoView {
    view! {
        <dl class="grid grid-cols-[auto_1fr] gap-x-4 gap-y-2 text-sm">
            {rows.into_iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| view! {
                <dt class="text-muted-foreground">{k.into()}</dt>
                <dd class="text-right font-medium tabular-nums wrap-anywhere">{v}</dd>
            }).collect_view()}
        </dl>
    }
}

fn stat(label: &'static str, value: String, class: &'static str) -> impl IntoView {
    view! {
        <div class="grid content-start gap-1 rounded-lg border p-3">
            <div class="text-muted-foreground text-xs">{label}</div>
            <div class=format!("font-semibold tabular-nums {class}")>{value}</div>
        </div>
    }
}

fn gain_class(m: &Money) -> &'static str {
    signed(m).1
}

// ------------------------------------------------------------------ position

#[derive(Clone)]
struct HoldingData {
    holding: Holding,
    history: History,
    ledger: TransactionLedger,
    accounts: Vec<Account>,
    plans: Vec<SavingsPlan>,
}

async fn load_holding(pid: Uuid, id: Uuid) -> Result<Option<HoldingData>, api::Error> {
    let base = format!("/api/v1/portfolios/{pid}");
    // The position comes with its ledger, from one database snapshot: read
    // separately, a sale in between would show the old units next to the
    // new realized gain and count that gain twice.
    let ledger: TransactionLedger = match api::get(&format!("{base}/holdings/{id}/transactions")).await {
        Ok(l) => l,
        Err(e) if e.status == 404 => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(Some(HoldingData {
        holding: ledger.holding.clone(),
        history: api::get(&format!("{base}/holdings/{id}/history")).await?,
        ledger,
        accounts: api::get(&format!("{base}/accounts")).await?,
        plans: api::get(&format!("{base}/savings-plans")).await?,
    }))
}

#[derive(Clone, Copy, PartialEq)]
enum Measure {
    Value,
    Price,
    Return,
}

#[component]
pub fn HoldingDetail(portfolio: Portfolio, id: Uuid) -> impl IntoView {
    let pid = portfolio.id;
    let can_edit = portfolio.role >= PortfolioRole::Editor;
    let version = RwSignal::new(0u32);
    let data = LocalResource::new(move || {
        version.track();
        load_holding(pid, id)
    });
    let reload = Callback::new(move |_: ()| version.update(|v| *v += 1));
    provide_context(InlineForm::new());
    view! {
        {move || match data.get() {
            None => view! { <p class="text-muted-foreground text-sm">{t!("Loading …")}</p> }.into_any(),
            Some(Err(e)) => error_view(e),
            Some(Ok(None)) => view! {
                <DetailHeader back=Page::Holdings back_label=t!("Investments") title=t!("Position not found")>
                    {t!("The position was deleted or does not belong to this portfolio.")}
                </DetailHeader>
            }.into_any(),
            Some(Ok(Some(d))) => view! { <HoldingView pid data=d can_edit reload /> }.into_any(),
        }}
    }
}

/// Value and price series of a position, each with what it is measured
/// against: the purchase cost of what was held that day, and the average
/// purchase price. Quantity and cost follow the transactions if there are
/// any, else today's.
fn position_series(
    prices: &[(ferrofolio_types::NaiveDate, Decimal)],
    transactions: &[Transaction],
    quantity: Decimal,
    cost: Decimal,
) -> (Vec<Point>, Vec<Point>) {
    // The ledger comes newest first; reversed, a stable sort by day keeps
    // the server's order within a day (a buy before a same-day sell).
    let mut trades: Vec<&Transaction> = transactions
        .iter()
        .rev()
        .filter(|t| t.kind != TransactionKind::Dividend && t.quantity.is_some())
        .collect();
    trades.sort_by_key(|t| t.day);
    let avg = |c: Decimal, q: Decimal| if q.is_zero() { None } else { Some(c / q) };
    if trades.is_empty() {
        let avg_price = avg(cost, quantity);
        return prices
            .iter()
            .map(|(d, p)| {
                (
                    (*d, (p * quantity).round_dp(2), cost),
                    (*d, *p, avg_price.unwrap_or(*p)),
                )
            })
            .unzip();
    }
    let first = trades[0].day;
    let (mut held, mut invested, mut i) = (Decimal::ZERO, Decimal::ZERO, 0);
    prices
        .iter()
        .filter(|(d, _)| *d >= first)
        .map(|(d, p)| {
            while i < trades.len() && trades[i].day <= *d {
                let t = trades[i];
                let q = t.quantity.unwrap_or_default();
                let fees = t.fees.map_or(Decimal::ZERO, |f| f.amount);
                if t.kind == TransactionKind::Buy {
                    held += q;
                    invested += t.amount.amount + fees;
                } else {
                    invested -= avg(invested, held).unwrap_or_default() * q;
                    held -= q;
                }
                i += 1;
            }
            (
                (*d, (p * held).round_dp(2), invested.round_dp(2)),
                (*d, *p, avg(invested, held).unwrap_or(*p)),
            )
        })
        .unzip()
}

#[component]
fn HoldingView(pid: Uuid, data: HoldingData, can_edit: bool, reload: Callback<()>) -> impl IntoView {
    let nav = Nav::get();
    let HoldingData {
        holding: h,
        history,
        ledger,
        accounts,
        plans,
    } = data;
    let unit = symbol(history.currency);
    let raw: Vec<_> = history.points.iter().map(|p| (p.day, p.value)).collect();
    let (values, prices) = position_series(
        &raw,
        &ledger.transactions,
        h.quantity,
        h.cost_basis.map_or(Decimal::ZERO, |c| c.amount),
    );
    let measure = RwSignal::new(Measure::Value);
    let range = RwSignal::new(Range::Year);
    let note = match history.source {
        HistorySource::Manual => {
            Some(t!("No market prices available; the chart only shows the manual price.").to_owned())
        }
        _ => None,
    };

    let account = accounts.iter().find(|a| a.id == h.account_id).cloned();
    let plan = plans.iter().find(|p| p.holding_id == Some(h.id)).cloned();
    let headline = h.value.as_ref().map(money).unwrap_or_else(|| "–".into());
    let price_headline = h.price.as_ref().map(money).unwrap_or_else(|| "–".into());
    let avg_price = match (h.cost_basis, h.quantity.is_zero()) {
        (Some(c), false) => money(&Money::new((c.amount / h.quantity).round_dp(2), c.currency)),
        _ => "–".into(),
    };
    let (gain_text, gain_cls) = h.gain.as_ref().map(signed).unwrap_or(("–".into(), ""));
    let gain_pct = match (h.gain, h.cost_basis) {
        (Some(g), Some(c)) => percent(g.amount, c.amount)
            .map(|p| format!(" ({p})"))
            .unwrap_or_default(),
        _ => String::new(),
    };
    // A fully sold position has no unrealized gain left, only what the
    // ledger realized.
    let unrealized = h.gain.or_else(|| {
        h.quantity
            .is_zero()
            .then(|| Money::new(Decimal::ZERO, ledger.realized_gain.currency))
    });
    let total_return = unrealized.map(|g| {
        Money::new(
            g.amount + ledger.realized_gain.amount + ledger.dividends.amount,
            g.currency,
        )
    });
    let price_note = match (&h.price_source, &h.price_time, h.price_as_of) {
        (Some(src), Some(t), _) => format!("{}, {}", source_label(src), local_time(t)),
        (Some(src), None, Some(d)) => format!("{}, {}", source_label(src), d.format(date_format())),
        _ => String::new(),
    };
    let meta = vec![
        (t!("Asset class"), asset_class_label(h.asset_class).to_owned()),
        ("ISIN", h.isin.clone().unwrap_or_default()),
        (t!("Symbol"), h.symbol.clone().unwrap_or_default()),
        (
            t!("Brokerage account"),
            account.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
        ),
        (
            t!("Price"),
            h.price.as_ref().map(money).unwrap_or_else(|| "–".into()),
        ),
        (
            t!("Market price"),
            h.quoted_price.as_ref().map(money).unwrap_or_default(),
        ),
        (t!("Price source"), price_note),
        (
            t!("Price mode"),
            if h.price_mode == PriceMode::Manual {
                t!("manual")
            } else {
                t!("automatic")
            }
            .to_owned(),
        ),
        (
            t!("Savings plan"),
            plan.as_ref()
                .map(|p| {
                    let next = p
                        .next_execution
                        .map(|d| t!(", next {day}", day = d.format(date_format())))
                        .unwrap_or_default();
                    format!(
                        "{} {}{}{}",
                        money(&p.amount),
                        interval_label(p.interval),
                        next,
                        if p.active { "" } else { t!(" (paused)") }
                    )
                })
                .unwrap_or_default(),
        ),
    ];
    let hid = h.id;
    let delete_error = RwSignal::new(None::<Problem>);
    let delete = move |()| {
        spawn_local(async move {
            match api::delete(&format!("/api/v1/portfolios/{pid}/holdings/{hid}")).await {
                // Only leave if the user is still on this position.
                Ok(()) if matches!(nav.0.try_get_untracked(), Some(Page::Holding { id, .. }) if id == hid) => {
                    nav.go(Page::Holdings)
                }
                Ok(()) => {}
                Err(e) => {
                    let _ = delete_error.try_set(Some(e.into()));
                }
            }
        });
    };
    let stale = h.price_stale;
    let currency = history.currency;
    let has_transactions = !ledger.transactions.is_empty();

    view! {
        <DetailHeader back=Page::Holdings back_label=t!("Investments") title=h.name.clone()>
            <Badge variant=BadgeVariant::Secondary>{asset_class_label(h.asset_class)}</Badge>
            {h.isin.clone().map(|i| view! { <span>{i}</span> })}
            {account.as_ref().map(|a| {
                let aid = a.id;
                view! {
                    <button type="button" class="hover:text-foreground text-left wrap-anywhere underline-offset-4 hover:underline" on:click=move |_| nav.go(Page::Depot { portfolio: pid, id: aid })>
                        {a.name.clone()}
                    </button>
                }
            })}
            <Show when=move || stale><Badge variant=BadgeVariant::Outline>{t!("Price outdated")}</Badge></Show>
        </DetailHeader>
        {move || {
            let toggle = segmented(
                measure,
                vec![(Measure::Value, t!("Value")), (Measure::Price, t!("Price")), (Measure::Return, t!("Return %"))],
            );
            match measure.get() {
                Measure::Return => {
                    let pts = return_series(&values);
                    // Today's return from the holding itself, so a sale
                    // after the last quote is not shown with an older return.
                    let headline = match (h.gain, h.cost_basis) {
                        (Some(g), Some(c)) if !h.quantity.is_zero() => {
                            let today = values.last().map_or_else(Default::default, |p| p.0);
                            percent_headline(&[(today, c.amount + g.amount, c.amount)])
                        }
                        _ => "–".into(),
                    };
                    view! {
                        <ValueCard
                            title=t!("Return of the position")
                            headline
                            series=Signal::derive(move || pts.clone())
                            unit="%"
                            note=t!("Price gain relative to the cost basis on each day. Green above, red below 0%.").to_owned()
                            change_label=t!(" percentage points in this period")
                            gain_change=true
                            toggle
                            range
                        />
                    }
                    .into_any()
                }
                m => {
                    let is_price = m == Measure::Price;
                    let pts = if is_price { prices.clone() } else { values.clone() };
                    let price_pts = prices.clone();
                    view! {
                        <ValueCard
                            title=if is_price { t!("Price per unit") } else { t!("Position value") }
                            headline=if is_price { price_headline.clone() } else { headline.clone() }
                            series=Signal::derive(move || pts.clone())
                            unit=unit.clone()
                            note=note.clone().unwrap_or_default()
                            toggle
                            change_of=Signal::derive(move || price_pts.clone())
                            change_label=t!(" price change in this period")
                            range
                        />
                    }
                    .into_any()
                }
            }
        }}
        <div class="grid grid-cols-2 gap-3 md:grid-cols-4">
            {stat(t!("Units"), quantity_text(h.quantity), "")}
            {stat(t!("Avg. purchase price"), avg_price, "")}
            {stat(t!("Cost basis"), h.cost_basis.as_ref().map(money).unwrap_or_else(|| "–".into()), "")}
            {stat(t!("Price gain"), format!("{gain_text}{gain_pct}"), gain_cls)}
            {stat(t!("Realized"), signed(&ledger.realized_gain).0, gain_class(&ledger.realized_gain))}
            {stat(t!("Dividends"), money(&ledger.dividends), "")}
            {stat(t!("Fees and taxes"), money(&Money::new(ledger.fees.amount + ledger.taxes.amount, ledger.fees.currency)), "")}
            {stat(
                t!("Total return"),
                total_return.as_ref().map(|m| signed(m).0).unwrap_or_else(|| "–".into()),
                total_return.as_ref().map(gain_class).unwrap_or(""),
            )}
        </div>
        <EntityPerformance pid holding=hid />
        <div class="grid gap-6 lg:grid-cols-5">
            <div class="flex flex-col gap-6 lg:col-span-3">
                <Transactions pid hid=h.id ledger=ledger.transactions currency can_edit reload />
            </div>
            <div class="flex flex-col gap-6 lg:col-span-2">
                <Card>
                    <CardHeader><CardTitle>{t!("Details")}</CardTitle></CardHeader>
                    <CardContent>{facts(meta)}</CardContent>
                </Card>
                <Show when=move || can_edit>
                    <Card>
                        <CardHeader>
                            <CardTitle>{t!("Delete position")}</CardTitle>
                            <CardDescription>
                                {if has_transactions { t!("Deletes the position and all its transactions.") } else { t!("Deletes the position.") }}
                            </CardDescription>
                        </CardHeader>
                        <CardContent class="grid gap-3">
                            <ErrorAlert message=delete_error.into() />
                            <div><DeleteButton label=t!("Delete position") variant=ButtonVariant::Outline on_delete=Callback::new(delete) /></div>
                        </CardContent>
                    </Card>
                </Show>
            </div>
        </div>
    }
}

fn kind_label(kind: TransactionKind) -> &'static str {
    match kind {
        TransactionKind::Buy => t!("Buy"),
        TransactionKind::Sell => t!("Sell"),
        TransactionKind::Dividend => t!("Dividend"),
    }
}

#[component]
fn Transactions(
    pid: Uuid,
    hid: Uuid,
    ledger: Vec<Transaction>,
    currency: ferrofolio_types::Currency,
    can_edit: bool,
    reload: Callback<()>,
) -> impl IntoView {
    // Page-level, so a reload keeps an open draft and a save under way.
    let form = expect_context::<InlineForm>();
    let adding = form.open;
    let error = RwSignal::new(None::<Problem>);
    let empty = ledger.is_empty();
    view! {
        <Card>
            <CardHeader>
                <div class="flex flex-wrap items-start justify-between gap-3">
                    <div class="grid min-w-0 flex-1 basis-56 gap-1.5">
                        <CardTitle>{t!("Transactions")}</CardTitle>
                        <CardDescription>{t!("Buys, sells and dividends. Units and cost basis follow from them.")}</CardDescription>
                    </div>
                    <Show when=move || can_edit>
                        <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(move |_| form.toggle())>
                            {move || if adding.get() { t!("Cancel") } else { t!("Add transaction") }}
                        </Button>
                    </Show>
                </div>
            </CardHeader>
            <CardContent class="grid gap-1">
                {move || adding.get().then(|| view! {
                    <AddTransaction pid hid currency form done=form.done(reload) />
                })}
                <ErrorAlert message=error.into() />
                <Show when=move || empty>
                    <p class="text-muted-foreground text-sm">
                        {t!("No transactions yet. The first one turns what you hold now into the opening position.")}
                    </p>
                </Show>
                {ledger.into_iter().map(|t| {
                    let tid = t.id;
                    let detail = match (t.quantity, t.price) {
                        (Some(q), Some(p)) => format!("{} × {}", quantity_text(q), money(&p)),
                        _ => String::new(),
                    };
                    let extras = [
                        t.fees.map(|f| t!("Fees {amount}", amount = money(&f))),
                        t.taxes.map(|x| t!("Taxes {amount}", amount = money(&x))),
                        (t.source == "opening").then(|| t!("Opening position").to_owned()),
                        t.note.clone(),
                    ]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" · ");
                    let (sign, class) = match t.kind {
                        TransactionKind::Buy => ("−", ""),
                        TransactionKind::Sell | TransactionKind::Dividend => ("+", "text-emerald-600 dark:text-emerald-400"),
                    };
                    let variant = match t.kind {
                        TransactionKind::Buy => BadgeVariant::Secondary,
                        TransactionKind::Sell => BadgeVariant::Outline,
                        TransactionKind::Dividend => BadgeVariant::Default,
                    };
                    let delete = move |()| {
                        spawn_local(async move {
                            match api::delete(&format!("/api/v1/portfolios/{pid}/holdings/{hid}/transactions/{tid}")).await {
                                Ok(()) => { let _ = reload.try_run(()); }
                                Err(e) => { let _ = error.try_set(Some(e.into())); }
                            }
                        });
                    };
                    view! {
                        <div class="hover:bg-muted/50 -mx-2 flex items-center justify-between gap-3 rounded-md px-2 py-2.5">
                            <div class="flex min-w-0 items-center gap-3">
                                <div class="text-muted-foreground hidden w-20 shrink-0 text-xs tabular-nums sm:block">{t.day.format(date_format()).to_string()}</div>
                                <div class="min-w-0">
                                    <div class="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-sm font-medium">
                                        <Badge variant=variant>{kind_label(t.kind)}</Badge>
                                        <span class="text-muted-foreground font-normal tabular-nums">{detail}</span>
                                    </div>
                                    <div class="text-muted-foreground text-xs">
                                        <span class="sm:hidden">{t.day.format(date_format()).to_string()}{if extras.is_empty() { "" } else { " · " }}</span>
                                        {extras.clone()}
                                    </div>
                                </div>
                            </div>
                            <div class="flex shrink-0 items-center gap-1">
                                <span class=format!("text-sm font-medium tabular-nums {class}")>{format!("{sign}{}", money(&t.amount))}</span>
                                <Show when=move || can_edit>
                                    <DeleteButton on_delete=Callback::new(delete) />
                                </Show>
                            </div>
                        </div>
                    }
                }).collect_view()}
            </CardContent>
        </Card>
    }
}

#[component]
fn AddTransaction(
    pid: Uuid,
    hid: Uuid,
    currency: ferrofolio_types::Currency,
    form: InlineForm,
    done: Callback<()>,
) -> impl IntoView {
    // The draft lives with the page, so a reload does not clear it.
    let pending = form.pending;
    let [kind, date, quantity, price, total, fees, taxes, note] = std::array::from_fn(|i| form.field(i));
    if kind.get_untracked().is_empty() {
        kind.set("buy".to_owned());
    }
    // Also page-level, so a failure after a remount still shows.
    let error = form.error;
    let options = [
        TransactionKind::Buy,
        TransactionKind::Sell,
        TransactionKind::Dividend,
    ]
    .iter()
    .map(|k| (key(k), kind_label(*k).to_owned()))
    .collect::<Vec<_>>();
    let is_trade = move || kind.get() != "dividend";
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if pending.get_untracked() {
            return;
        }
        let Some(k) = from_key::<TransactionKind>(&kind.get_untracked()) else {
            return;
        };
        let trade = k != TransactionKind::Dividend;
        let opt = |s: RwSignal<String>| -> Result<Option<Decimal>, ()> {
            let s = s.get_untracked();
            if s.trim().is_empty() {
                Ok(None)
            } else {
                parse_amount(&s).map(Some).ok_or(())
            }
        };
        // Hidden trade fields don't count for a dividend.
        let trade_field = |s| if trade { opt(s) } else { Ok(None) };
        let (Ok(q), Ok(p), Ok(a), Ok(f), Ok(t)) = (
            trade_field(quantity),
            trade_field(price),
            opt(total),
            opt(fees),
            opt(taxes),
        ) else {
            error.set(Some(
                t!(
                    "Please enter numbers, e.g. {example}",
                    example = example("1234.56")
                )
                .into(),
            ));
            return;
        };
        let req = CreateTransaction {
            kind: k,
            day: chrono_date(&date.get_untracked()),
            quantity: q,
            price: p,
            amount: a,
            fees: f,
            taxes: t,
            note: Some(note.get_untracked()).filter(|n| !n.trim().is_empty()),
        };
        pending.set(true);
        spawn_local(async move {
            match api::post::<_, Transaction>(
                &format!("/api/v1/portfolios/{pid}/holdings/{hid}/transactions"),
                &req,
            )
            .await
            {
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
        <form class="bg-muted/40 mb-2 grid gap-3 rounded-md border p-3 sm:grid-cols-4 sm:items-end" on:submit=submit>
            <Field label=t!("Type") r#for="tx_kind"><Select id="tx_kind" value=kind options=options /></Field>
            <Field label=t!("Date (empty = today)") r#for="tx_date"><Input id="tx_date" kind="date" value=date /></Field>
            <Show when=is_trade>
                <Field label=t!("Units") r#for="tx_qty"><AmountInput id="tx_qty" value=quantity placeholder="10" /></Field>
                <Field label=t!("Price per unit ({currency})", currency) r#for="tx_price"><AmountInput id="tx_price" value=price placeholder=example("131.4") /></Field>
            </Show>
            <Show
                when=is_trade
                fallback=move || view! {
                    <Field label=t!("Gross dividend ({currency})", currency) r#for="tx_amount"><AmountInput id="tx_amount" value=total placeholder=example("12.5") /></Field>
                }
            >
                <Field label=t!("Amount ({currency}, optional)", currency) r#for="tx_amount"><AmountInput id="tx_amount" value=total placeholder=t!("instead of the price, not both") /></Field>
            </Show>
            <Field label=t!("Fees") r#for="tx_fees"><AmountInput id="tx_fees" value=fees placeholder="0" /></Field>
            <Field label=t!("Taxes") r#for="tx_taxes"><AmountInput id="tx_taxes" value=taxes placeholder="0" /></Field>
            <Field label=t!("Note") r#for="tx_note"><Input id="tx_note" value=note /></Field>
            <div class="sm:col-span-4"><ErrorAlert message=error.into() /></div>
            <div class="sm:col-span-4"><Button submit=true size=ButtonSize::Sm disabled=pending>{t!("Save")}</Button></div>
        </form>
    }
}

// ------------------------------------------------------------------- account

#[derive(Clone)]
struct AccountData {
    account: Account,
    history: History,
    balances: Vec<Balance>,
    holdings: Vec<Holding>,
    plans: Vec<SavingsPlan>,
    /// With all accounts and goals: how much a goal takes from this account
    /// depends on the others too.
    summary: Summary,
    bookings: Vec<Booking>,
    /// None when the summary failed: the rest of the page still shows.
    interest: Option<InterestSummary>,
}

async fn load_account(pid: Uuid, id: Uuid) -> Result<Option<AccountData>, api::Error> {
    let base = format!("/api/v1/portfolios/{pid}");
    let summary: Summary = api::get(&format!("{base}/summary")).await?;
    let Some(account) = summary.accounts.iter().find(|a| a.id == id).cloned() else {
        return Ok(None);
    };
    let holdings: Vec<Holding> = api::get(&format!("{base}/holdings")).await?;
    let plans: Vec<SavingsPlan> = api::get(&format!("{base}/savings-plans")).await?;
    Ok(Some(AccountData {
        history: api::get(&format!("{base}/accounts/{id}/history")).await?,
        balances: api::get(&format!("{base}/accounts/{id}/balances")).await?,
        holdings: holdings.into_iter().filter(|h| h.account_id == id).collect(),
        plans: plans.into_iter().filter(|p| p.account_id == id).collect(),
        bookings: api::get(&format!("{base}/accounts/{id}/bookings")).await?,
        interest: api::get(&format!("{base}/accounts/{id}/interest")).await.ok(),
        account,
        summary,
    }))
}

#[component]
pub fn AccountDetail(
    portfolio: Portfolio,
    id: Uuid,
    /// The list it was opened from.
    back: Page,
) -> impl IntoView {
    let pid = portfolio.id;
    let can_edit = portfolio.role >= PortfolioRole::Editor;
    let version = RwSignal::new(0u32);
    let savings = Savings::of(pid);
    let data = LocalResource::new(move || {
        version.track();
        savings.latest(async move || load_account(pid, id).await)
    });
    let reload = Callback::new(move |_: ()| version.update(|v| *v += 1));
    let found = move || data.get().and_then(Result::ok).flatten();
    Effect::new(move |_| {
        if let Some(d) = found() {
            savings.replace(d.summary);
        }
    });
    let shown = Memo::new(move |_| found().is_some());
    let balances_shown = RwSignal::new(10);
    let bookings_shown = RwSignal::new(20);
    provide_context(InlineForm::new());
    provide_context(AccountForms::new());
    provide_context(ImportState::new());
    view! {
        {move || match data.get() {
            None => view! { <p class="text-muted-foreground text-sm">{t!("Loading …")}</p> }.into_any(),
            Some(Err(e)) => error_view(e),
            Some(Ok(None)) => view! {
                <DetailHeader back back_label=list_label(back) title=account_not_found(back)>
                    {t!("The account was deleted or does not belong to this portfolio.")}
                </DetailHeader>
            }.into_any(),
            Some(Ok(Some(d))) => view! { <AccountValue pid data=d back /> }.into_any(),
        }}
        // Outside the data branches, so a reload does not take away a slider
        // that is being dragged.
        <Show when=move || shown.get()>
            <AccountGoals savings account_id=id can_edit />
        </Show>
        {move || found().map(|d| view! { <AccountView pid data=d can_edit balances_shown bookings_shown reload /> })}
    }
}

/// The account's header and what it is worth over time.
#[component]
fn AccountValue(pid: Uuid, data: AccountData, back: Page) -> impl IntoView {
    let AccountData {
        account: a,
        history,
        balances,
        holdings,
        ..
    } = data;
    let unit = symbol(a.currency);
    let series: Vec<Point> = history
        .points
        .iter()
        .map(|p| (p.day, p.value, p.invested.unwrap_or_default()))
        .collect();
    let note = match history.source {
        HistorySource::Positions => {
            t!("Value of the positions from market prices and the units according to the transactions.")
        }
        HistorySource::Balances if balances.iter().any(|b| b.source == "calculated") => {
            t!("From the balances. The days before the first bank sync are calculated from the transactions.")
        }
        HistorySource::Balances => t!("From the balances entered."),
        _ => "",
    }
    .to_owned();
    let headline = a.value.as_ref().map(money).unwrap_or_else(|| "–".into());
    let depot = is_depot(&a, &holdings);
    // Investment semantics (gain without deposits, return) only where the
    // line is the value of positions, not recorded balances.
    let invested = history.source == HistorySource::Positions;
    view! {
        <DetailHeader back back_label=list_label(back) title=a.name.clone()>
            <Badge variant=BadgeVariant::Secondary>{account_kind_label(a.kind)}</Badge>
            {a.interest.map(|t| view! { <Badge variant=BadgeVariant::Outline>{badge_text(&t)}</Badge> })}
            {a.institution.clone().map(|i| view! { <span>{i}</span> })}
            {a.archived.then(|| view! { <Badge variant=BadgeVariant::Outline>{t!("archived")}</Badge> })}
        </DetailHeader>
        {
            let measure = RwSignal::new(Measure::Value);
            let range = RwSignal::new(Range::Year);
            move || {
                if invested && measure.get() == Measure::Return {
                    let pts = return_series(&series);
                    let toggle = segmented(measure, vec![(Measure::Value, t!("Value")), (Measure::Return, t!("Return %"))]);
                    return view! {
                        <ValueCard
                            title=t!("Return of the account")
                            headline=percent_headline(&series)
                            series=Signal::derive(move || pts.clone())
                            unit="%"
                            note=t!("Price gain of the positions relative to their cost basis on each day. Green above, red below 0%.").to_owned()
                            change_label=t!(" percentage points in this period")
                            gain_change=true
                            toggle
                            range
                        />
                    }
                    .into_any();
                }
                let pts = series.clone();
                let toggle = invested
                    .then(|| segmented(measure, vec![(Measure::Value, t!("Value")), (Measure::Return, t!("Return %"))]));
                view! {
                    <ValueCard
                        title=if depot { t!("Investments value") } else { t!("Balance") }
                        headline=headline.clone()
                        series=Signal::derive(move || pts.clone())
                        unit=unit.clone()
                        note=note.clone()
                        toggle=toggle.unwrap_or_else(|| ().into_any())
                        gain_change=invested
                        change_label=if invested { t!(" gain in this period (without deposits)") } else { t!(" in this period") }
                        range
                    />
                }
                .into_any()
            }
        }
        {invested.then(|| view! { <EntityPerformance pid account=a.id /> })}
    }
}

#[component]
fn AccountView(
    pid: Uuid,
    data: AccountData,
    can_edit: bool,
    balances_shown: RwSignal<usize>,
    bookings_shown: RwSignal<usize>,
    reload: Callback<()>,
) -> impl IntoView {
    let nav = Nav::get();
    let AccountData {
        account: a,
        balances,
        holdings,
        plans,
        bookings,
        interest,
        ..
    } = data;
    // Interest and bookings belong to cash accounts, or to any account that
    // has some already.
    let cash = a.kind.is_cash() || a.interest.is_some() || !bookings.is_empty();
    // Automatic booking settles the last period itself: no offer to book it.
    let suggest = interest
        .as_ref()
        .filter(|i| !i.terms.as_ref().is_some_and(|t| t.auto_book))
        .and_then(|i| i.previous.clone());
    let brokerage = a.kind == AccountKind::Brokerage;
    let depot = is_depot(&a, &holdings);
    let meta = vec![
        (t!("Type"), account_kind_label(a.kind).to_owned()),
        (t!("Bank"), a.institution.clone().unwrap_or_default()),
        ("IBAN", a.iban.clone().unwrap_or_default()),
        (t!("Currency"), a.currency.to_string()),
        (
            t!("Last balance"),
            a.balance
                .as_ref()
                .map(|b| b.as_of.format(date_format()).to_string())
                .unwrap_or_default(),
        ),
        (
            t!("Status"),
            if a.archived {
                t!("archived").to_owned()
            } else {
                String::new()
            },
        ),
    ];
    // Page-level, so a reload keeps an open draft.
    let form = expect_context::<InlineForm>();
    let adding = form.open;
    let account_for_form = a.clone();
    let error = RwSignal::new(None::<Problem>);
    let aid = a.id;
    let no_balances = balances.is_empty();
    // Change against the previous (older) balance.
    let rows: Vec<(Balance, Option<Decimal>)> = balances
        .iter()
        .enumerate()
        .map(|(i, b)| {
            (
                b.clone(),
                balances
                    .get(i + 1)
                    .map(|prev| b.amount.amount - prev.amount.amount),
            )
        })
        .collect();
    let balance_row = move |(b, change): (Balance, Option<Decimal>)| {
        let bid = b.id;
        let delete = move |()| {
            spawn_local(async move {
                match api::delete(&format!("/api/v1/portfolios/{pid}/accounts/{aid}/balances/{bid}")).await {
                    Ok(()) => {
                        let _ = reload.try_run(());
                    }
                    Err(e) => {
                        let _ = error.try_set(Some(e.into()));
                    }
                }
            });
        };
        let change = change.map(|c| {
            let (text, class) = signed(&Money::new(c, b.amount.currency));
            view! { <span class=format!("text-xs tabular-nums {class}")>{text}</span> }
        });
        view! {
            <div class="hover:bg-muted/50 -mx-2 flex flex-wrap items-center justify-between gap-2 rounded-md px-2 py-2 sm:gap-3">
                <div class="text-sm tabular-nums">{b.as_of.format(date_format()).to_string()}</div>
                <div class="ml-auto flex shrink-0 items-center gap-1 sm:gap-3">
                    // Change under the balance on a phone, beside it from sm up.
                    <div class="flex flex-col items-end sm:flex-row-reverse sm:items-center sm:gap-3">
                        <span class="font-medium tabular-nums">{money(&b.amount)}</span>
                        {change}
                    </div>
                    <Show when=move || can_edit>
                        <DeleteButton on_delete=Callback::new(delete) />
                    </Show>
                </div>
            </div>
        }
    };

    view! {
        <div class="grid gap-6 lg:grid-cols-5">
            <div class="flex flex-col gap-6 lg:col-span-3">
                {depot.then(|| {
                    let empty = holdings.is_empty();
                    view! {
                        <Card>
                            <CardHeader>
                                <CardTitle>{t!("Positions")}</CardTitle>
                                <CardDescription>{t!("In this account")}</CardDescription>
                            </CardHeader>
                            <CardContent class="grid gap-1">
                                <Show when=move || empty><p class="text-muted-foreground text-sm">{t!("No positions yet.")}</p></Show>
                                {holdings.iter().map(|h| {
                                    let id = h.id;
                                    let gain = h.gain.as_ref().map(|g| {
                                        let (text, class) = signed(g);
                                        let pct = h.cost_basis.and_then(|c| percent(g.amount, c.amount)).unwrap_or(text);
                                        view! { <span class=format!("text-xs font-medium {class}")>{pct}</span> }
                                    });
                                    view! {
                                        <button type="button" class="hover:bg-muted/50 -mx-2 flex items-center justify-between gap-3 rounded-md px-2 py-2.5 text-left" on:click=move |_| nav.go(Page::Holding { portfolio: pid, id })>
                                            <div class="min-w-0">
                                                <div class="truncate font-medium">{h.name.clone()}</div>
                                                <div class="text-muted-foreground text-xs">{t!("{n} units", n = quantity_text(h.quantity))}</div>
                                            </div>
                                            <div class="shrink-0 text-right">
                                                <div class="font-medium tabular-nums">{h.value.as_ref().map(money).unwrap_or_else(|| "–".into())}</div>
                                                {gain}
                                            </div>
                                        </button>
                                    }
                                }).collect_view()}
                            </CardContent>
                        </Card>
                    }
                })}
                <Card>
                    <CardHeader>
                        <div class="flex flex-wrap items-start justify-between gap-3">
                            <div class="grid min-w-0 flex-1 basis-56 gap-1.5">
                                <CardTitle>{t!("Balances")}</CardTitle>
                                <CardDescription>
                                    {if depot { t!("A brokerage account with positions counts with their value; balances are optional.") } else { t!("Newest first") }}
                                </CardDescription>
                            </div>
                            <Show when=move || can_edit>
                                <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(move |_| form.toggle())>
                                    {move || if adding.get() { t!("Cancel") } else { t!("Enter balance") }}
                                </Button>
                            </Show>
                        </div>
                    </CardHeader>
                    <CardContent class="grid gap-1">
                        {move || adding.get().then(|| view! {
                            <BalanceForm pid account=account_for_form.clone() done=form.done(reload) draft=(form.field(0), form.field(1)) pending=form.pending error=form.error />
                        })}
                        <ErrorAlert message=error.into() />
                        <Show when=move || no_balances><p class="text-muted-foreground text-sm">{t!("No balances yet.")}</p></Show>
                        <LongList items=rows shown=balances_shown row=balance_row />
                    </CardContent>
                </Card>
                {cash.then(|| view! {
                    <Bookings pid aid currency=a.currency bookings shown=bookings_shown previous=suggest can_edit reload />
                })}
            </div>
            <div class="flex flex-col gap-6 lg:col-span-2">
                <MasterData pid aid name=a.name.clone() rows=meta can_edit reload />
                {interest.filter(|_| cash).map(|summary| view! {
                    <InterestCard pid aid summary can_edit reload />
                })}
                <ImportCard
                    pid
                    aid
                    name=a.name.clone()
                    target=if brokerage { ImportTarget::Transactions } else { ImportTarget::Bookings }
                    currency=a.currency
                    can_edit
                    reload
                />
                {(!plans.is_empty()).then(|| view! {
                    <Card>
                        <CardHeader><CardTitle>{t!("Savings plans")}</CardTitle></CardHeader>
                        <CardContent class="grid gap-2 text-sm">
                            {plans.iter().map(|p| view! {
                                <div class="flex items-baseline justify-between gap-2">
                                    <span class="truncate">{p.name.clone()}</span>
                                    <span class="tabular-nums">{format!("{} {}", money(&p.amount), interval_label(p.interval))}</span>
                                </div>
                            }).collect_view()}
                        </CardContent>
                    </Card>
                })}
            </div>
        </div>
    }
}

#[component]
fn MasterData(
    pid: Uuid,
    aid: Uuid,
    name: String,
    rows: Vec<(&'static str, String)>,
    can_edit: bool,
    reload: Callback<()>,
) -> impl IntoView {
    let form = expect_context::<AccountForms>().name;
    let open = form.open;
    let current = name.clone();
    let edit = Callback::new(move |_| {
        form.toggle();
        form.field(0).set(current.clone());
    });
    let rows = [(t!("Name"), name)].into_iter().chain(rows).collect();
    view! {
        <Card>
            <CardHeader>
                <div class="flex flex-wrap items-center justify-between gap-3">
                    <CardTitle>{t!("Details")}</CardTitle>
                    <Show when=move || can_edit>
                        <Button variant=ButtonVariant::Outline size=ButtonSize::Sm disabled=form.pending on_click=edit>
                            {move || if open.get() { t!("Cancel") } else { t!("Rename") }}
                        </Button>
                    </Show>
                </div>
            </CardHeader>
            <CardContent class="grid gap-4">
                {move || open.get().then(|| view! {
                    <RenameForm pid aid form done=form.done(reload) />
                })}
                {facts(rows)}
            </CardContent>
        </Card>
    }
}

#[component]
fn RenameForm(pid: Uuid, aid: Uuid, form: InlineForm, done: Callback<()>) -> impl IntoView {
    let name = form.field(0);
    let pending = form.pending;
    let error = form.error;
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if pending.get_untracked() {
            return;
        }
        let name = match account_name(&name.get_untracked()) {
            Ok(name) => name,
            Err(message) => {
                error.set(Some(message.into()));
                return;
            }
        };
        let req = UpdateAccount {
            name: Some(name),
            ..Default::default()
        };
        error.set(None);
        pending.set(true);
        spawn_local(async move {
            match api::patch::<_, Account>(&format!("/api/v1/portfolios/{pid}/accounts/{aid}"), &req).await {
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
        <form class="bg-muted/40 grid gap-3 rounded-md border p-3" on:submit=submit>
            <Field label=t!("Name") r#for="acc_rename"><Input id="acc_rename" value=name required=true readonly=pending /></Field>
            <ErrorAlert message=error.into() />
            <div><Button submit=true size=ButtonSize::Sm disabled=pending>{t!("Save")}</Button></div>
        </form>
    }
}

/// The server's limits, checked here for a German message.
fn account_name(input: &str) -> Result<String, &'static str> {
    let name = input.trim();
    if name.is_empty() {
        return Err(t!("Please enter a name."));
    }
    if name.chars().count() > 100 {
        return Err(t!("The name can have at most 100 characters."));
    }
    Ok(name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_name_is_trimmed_and_must_fit() {
        assert_eq!(account_name("  Haushaltskonto "), Ok("Haushaltskonto".to_owned()));
        assert_eq!(account_name(" \t "), Err("Please enter a name."));
        let longest = "ä".repeat(100);
        assert_eq!(account_name(&longest), Ok(longest.clone()));
        assert_eq!(
            account_name(&format!("{longest}ä")),
            Err("The name can have at most 100 characters.")
        );
    }
}
