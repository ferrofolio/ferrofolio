//! Depot: positions and savings plans, each on its own tab.

use ferrofolio_types::PortfolioRole;
use ferrofolio_types::portfolio::Portfolio;
use leptos::prelude::*;

use super::dashboard::load;
use super::investments::{Holdings, SavingsPlans, percent, signed};
use super::performance::PerformanceCard;
use super::shell::{Nav, Page, Section, SectionHeader};
use crate::format::totals;
use crate::ui::ErrorAlert;
use crate::{Session, api};

#[component]
pub fn DepotPage(portfolio: Portfolio) -> impl IntoView {
    let pid = portfolio.id;
    let can_edit = portfolio.role >= PortfolioRole::Editor;
    let nav = Nav::get();
    let version = RwSignal::new(0u32);
    let data = LocalResource::new(move || {
        version.track();
        load(pid)
    });
    let reload = Callback::new(move |_: ()| version.update(|v| *v += 1));

    view! {
        <SectionHeader section=Section::Depot title="Depot">
            {move || data.get().and_then(Result::ok).map(|d| {
                // One line per currency, each against what was invested in it.
                let gain = d.summary.gain.iter().map(|g| {
                    let (text, class) = signed(g);
                    let invested = d
                        .summary
                        .invested
                        .iter()
                        .find(|m| m.currency == g.currency)
                        .map(|m| m.amount)
                        .unwrap_or_default();
                    let pct = percent(g.amount, invested).map(|p| format!(" ({p})")).unwrap_or_default();
                    view! { <div class=format!("text-sm font-medium {class}")>{format!("{text}{pct}")}</div> }
                }).collect_view();
                view! {
                    <div class="text-right">
                        <div class="text-xl font-semibold tabular-nums">{totals(&d.summary.investments)}</div>
                        {gain}
                    </div>
                }
            })}
        </SectionHeader>
        {move || match data.get() {
            None => view! { <p class="text-muted-foreground text-sm">"Lade …"</p> }.into_any(),
            Some(Err(e)) => error_view(e),
            Some(Ok(d)) => match nav.0.get() {
                Page::Plans => view! {
                    <SavingsPlans pid plans=d.plans holdings=d.holdings accounts=d.accounts can_edit reload />
                }.into_any(),
                _ => view! {
                    <PerformanceCard pid />
                    <Holdings pid holdings=d.holdings accounts=d.accounts can_edit reload />
                }.into_any(),
            },
        }}
    }
}

pub fn error_view(e: api::Error) -> AnyView {
    if e.is_unauthorized() {
        Session::get().signed_out();
    }
    view! { <ErrorAlert message=Signal::derive(move || Some(e.message.clone())) /> }.into_any()
}
