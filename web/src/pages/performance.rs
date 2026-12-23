//! Return figures of the securities: TTWROR and XIRR.

use ferrofolio_types::portfolio::{PerformanceMetrics, PerformanceRange, PortfolioPerformance};
use leptos::prelude::*;
use rust_decimal::Decimal;
use uuid::Uuid;

use super::detail::segmented;
use super::investments::signed;
use crate::api;
use crate::format::{amount, money};
use crate::ui::{Card, CardContent, CardDescription, CardHeader, CardTitle};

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

pub async fn load(pid: Uuid, range: PerformanceRange) -> Result<PortfolioPerformance, api::Error> {
    api::get(&format!(
        "/api/v1/portfolios/{pid}/performance?range={}",
        range_key(range)
    ))
    .await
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
            (format!("{sign}{} %", amount(p)), class)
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
            {tile("TTWROR", "Zeitgewichtete Rendite: unabhängig davon, wann und wie viel eingezahlt wurde", pct(m.ttwror))}
            {match annual {
                Some(a) => tile("TTWROR p. a.", "Zeitgewichtete Rendite pro Jahr", a).into_any(),
                None => tile("XIRR p. a.", "Interner Zinsfuß: die Rendite des Geldes, so wie es tatsächlich eingezahlt wurde", pct(m.xirr)).into_any(),
            }}
            {m.ttwror_annualized.is_some().then(|| tile("XIRR p. a.", "Interner Zinsfuß: die Rendite des Geldes, so wie es tatsächlich eingezahlt wurde", pct(m.xirr)))}
            {tile("Gewinn", "Endwert minus Anfangswert minus Einzahlungen: Kursgewinne, Dividenden und realisierte Gewinne", (gain, gain_class))}
            {m.ttwror_annualized.is_none().then(|| tile("Eingezahlt (netto)", "Käufe minus Verkäufe und Dividenden im Zeitraum", (money(&m.net_inflow), "")))}
        </div>
    }
}

/// Return of all securities over a chosen period.
#[component]
pub fn PerformanceCard(pid: Uuid) -> impl IntoView {
    let range = RwSignal::new(PerformanceRange::Max);
    let data = LocalResource::new(move || load(pid, range.get()));
    let picker = segmented(
        range,
        vec![
            (PerformanceRange::OneMonth, "1M"),
            (PerformanceRange::YearToDate, "YTD"),
            (PerformanceRange::OneYear, "1J"),
            (PerformanceRange::ThreeYears, "3J"),
            (PerformanceRange::Max, "Max"),
        ],
    );
    view! {
        <Card>
            <CardHeader>
                <div class="flex flex-wrap items-start justify-between gap-3">
                    <div class="grid min-w-0 flex-1 basis-56 gap-1.5">
                        <CardTitle>"Rendite"</CardTitle>
                        <CardDescription>
                            {move || match data.get() {
                                Some(Ok(PortfolioPerformance { total: Some(m), .. })) => format!(
                                    "Alle Depots, {} bis {}",
                                    m.from.format("%d.%m.%Y"),
                                    m.to.format("%d.%m.%Y")
                                ),
                                _ => "Alle Depots".to_owned(),
                            }}
                        </CardDescription>
                    </div>
                    {picker}
                </div>
            </CardHeader>
            <CardContent class="grid gap-2">
                {move || match data.get() {
                    None => view! { <p class="text-muted-foreground text-sm">"Lade …"</p> }.into_any(),
                    Some(Err(e)) => view! { <p class="text-destructive text-sm">{e.message}</p> }.into_any(),
                    Some(Ok(PortfolioPerformance { total: None, .. })) => view! {
                        <p class="text-muted-foreground text-sm">"Noch keine Werte in diesem Zeitraum."</p>
                    }.into_any(),
                    Some(Ok(PortfolioPerformance { total: Some(m), .. })) => metric_tiles(&m).into_any(),
                }}
                <p class="text-muted-foreground text-xs">
                    "TTWROR misst die Wertentwicklung unabhängig von Ein- und Auszahlungen (vergleichbar mit Fonds), XIRR die Rendite deines Geldes zu den Zeitpunkten, an denen du es eingezahlt hast."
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
    let data = LocalResource::new(move || load(pid, PerformanceRange::Max));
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
                    <CardTitle>"Rendite"</CardTitle>
                    <CardDescription>{format!("Seit {}", m.from.format("%d.%m.%Y"))}</CardDescription>
                </CardHeader>
                <CardContent>{metric_tiles(&m)}</CardContent>
            </Card>
        })
    }
}
