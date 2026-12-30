//! Return figures of the securities: TTWROR and XIRR.

use crate::t;
use ferrofolio_types::portfolio::{PerformanceMetrics, PerformanceRange, PortfolioPerformance};
use leptos::prelude::*;
use rust_decimal::Decimal;
use uuid::Uuid;

use super::depots::Shown;
use super::detail::segmented;
use super::investments::signed;
use crate::api;
use crate::format::{amount, date_format, money, percent};
use crate::ui::{Card, CardContent, CardDescription, CardHeader, CardTitle, ProblemAlert};

fn range_key(r: PerformanceRange) -> &'static str {
    match r {
        PerformanceRange::OneMonth => "1m",
        PerformanceRange::ThreeMonths => "3m",
        PerformanceRange::SixMonths => "6m",
        PerformanceRange::YearToDate => "ytd",
        PerformanceRange::OneYear => "1y",
        PerformanceRange::ThreeYears => "3y",
        PerformanceRange::FiveYears => "5y",
        PerformanceRange::Max => "max",
    }
}

/// Performance of the portfolio, or only of `accounts`.
async fn load(
    pid: Uuid,
    range: PerformanceRange,
    accounts: Option<&[Uuid]>,
) -> Result<PortfolioPerformance, api::Error> {
    let mut path = format!("/api/v1/portfolios/{pid}/performance?range={}", range_key(range));
    if let Some(ids) = accounts {
        let ids: Vec<String> = ids.iter().map(Uuid::to_string).collect();
        path.push_str(&format!("&accounts={}", ids.join(",")));
    }
    api::get(&path).await
}

/// `5.3` → `+5,30 %`.
fn pct(p: Option<Decimal>) -> (String, &'static str) {
    match p {
        None => ("–".into(), "text-muted-foreground"),
        Some(p) => {
            let sign = if p > Decimal::ZERO { "+" } else { "" };
            let class = if p < Decimal::ZERO {
                "text-destructive"
            } else if p > Decimal::ZERO {
                "text-emerald-600 dark:text-emerald-400"
            } else {
                ""
            };
            (format!("{sign}{}", percent(&amount(p))), class)
        }
    }
}

fn tile(label: &'static str, hint: &'static str, (value, class): (String, &'static str)) -> impl IntoView {
    view! {
        <div class="grid content-start gap-1 rounded-lg border p-3" title=hint>
            <div class="text-muted-foreground text-xs">{label}</div>
            <div class=format!("text-lg font-semibold tabular-nums {class}")>{value}</div>
        </div>
    }
}

/// TTWROR, XIRR and gain of one period as tiles.
pub fn metric_tiles(m: &PerformanceMetrics) -> impl IntoView + use<> {
    let (gain, gain_class) = signed(&m.gain);
    let annual = m.ttwror_annualized.map(|a| pct(Some(a)));
    view! {
        <div class="grid grid-cols-2 gap-3 sm:grid-cols-4">
            {tile("TTWROR", t!("Time-weighted return: independent of when and how much was paid in"), pct(m.ttwror))}
            {match annual {
                Some(a) => tile("TTWROR p. a.", t!("Time-weighted return per year"), a).into_any(),
                None => tile("XIRR p. a.", t!("Internal rate of return: the return on the money as it was actually paid in"), pct(m.xirr)).into_any(),
            }}
            {m.ttwror_annualized.is_some().then(|| tile("XIRR p. a.", t!("Internal rate of return: the return on the money as it was actually paid in"), pct(m.xirr)))}
            {tile(t!("Gain"), t!("Final value minus initial value minus deposits: price gains, dividends and realized gains"), (gain, gain_class))}
            {m.ttwror_annualized.is_none().then(|| tile(t!("Paid in (net)"), t!("Buys minus sells and dividends in this period"), (money(&m.net_inflow), "")))}
        </div>
    }
}

/// Return of the depots shown over a chosen period.
#[component]
pub fn PerformanceCard(pid: Uuid, #[prop(into)] shown: Signal<Shown>) -> impl IntoView {
    let range = RwSignal::new(PerformanceRange::Max);
    // The label comes with the figures, so they never stand under the name
    // of depots still being loaded.
    let data = LocalResource::new(move || {
        let (range, shown) = (range.get(), shown.get());
        async move {
            // There is nothing to ask for while every depot is hidden.
            if shown.notice().is_some() {
                return None;
            }
            let result = load(pid, range, shown.filter.as_deref()).await;
            Some((result, shown.label))
        }
    });
    let picker = segmented(
        range,
        vec![
            (PerformanceRange::OneMonth, "1M"),
            (PerformanceRange::YearToDate, "YTD"),
            (PerformanceRange::OneYear, t!("1Y")),
            (PerformanceRange::ThreeYears, t!("3Y")),
            (PerformanceRange::Max, t!("Max")),
        ],
    );
    view! {
        <Card>
            <CardHeader>
                <div class="flex flex-wrap items-start justify-between gap-3">
                    <div class="grid min-w-0 flex-1 basis-56 gap-1.5">
                        <CardTitle>{t!("Return")}</CardTitle>
                        <CardDescription class="wrap-anywhere">
                            {move || match data.get().flatten() {
                                Some((Ok(PortfolioPerformance { total: Some(m), .. }), label)) => t!("{label}, {from} to {to}", label, from = m.from.format(date_format()), to = m.to.format(date_format())),
                                Some((_, label)) => label,
                                None => shown.with(|s| s.label.clone()),
                            }}
                        </CardDescription>
                    </div>
                    {picker}
                </div>
            </CardHeader>
            <CardContent class="grid gap-2">
                {move || match data.get().flatten().map(|(result, _)| result) {
                    None => view! { <p class="text-muted-foreground text-sm">{t!("Loading …")}</p> }.into_any(),
                    Some(Err(e)) => view! { <ProblemAlert problem=e /> }.into_any(),
                    Some(Ok(PortfolioPerformance { total: None, .. })) => view! {
                        <p class="text-muted-foreground text-sm">{t!("No values in this period yet.")}</p>
                    }.into_any(),
                    Some(Ok(PortfolioPerformance { total: Some(m), .. })) => metric_tiles(&m).into_any(),
                }}
                <p class="text-muted-foreground text-xs">
                    {t!("TTWROR measures performance independently of deposits and withdrawals (comparable with funds), XIRR the return on your money at the times you paid it in.")}
                </p>
            </CardContent>
        </Card>
    }
}

/// Return of one position or securities account since its start.
#[component]
pub fn EntityPerformance(
    pid: Uuid,
    /// A position, or else a securities account.
    #[prop(optional)]
    holding: Option<Uuid>,
    #[prop(optional)] account: Option<Uuid>,
) -> impl IntoView {
    let data = LocalResource::new(move || load(pid, PerformanceRange::Max, None));
    move || {
        let p = data.get()?.ok()?;
        let m = match holding {
            Some(h) => p.holdings.into_iter().find(|x| x.holding_id == h)?.metrics,
            None => {
                p.accounts
                    .into_iter()
                    .find(|x| Some(x.account_id) == account)?
                    .metrics
            }
        };
        Some(view! {
            <Card>
                <CardHeader>
                    <CardTitle>{t!("Return")}</CardTitle>
                    <CardDescription>{t!("Since {day}", day = m.from.format(date_format()))}</CardDescription>
                </CardHeader>
                <CardContent>{metric_tiles(&m)}</CardContent>
            </Card>
        })
    }
}
