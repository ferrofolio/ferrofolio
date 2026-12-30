//! Depot: positions and savings plans, each on its own tab, of all depots
//! or the ones chosen.

use crate::t;
use ferrofolio_types::PortfolioRole;
use ferrofolio_types::portfolio::Portfolio;
use leptos::prelude::*;

use super::dashboard::{AddAccount, load};
use super::depots::{DepotSwitches, DepotTotals, DepotView, depots};
use super::detail::instance_done;
use super::investments::{DepotForms, Holdings, SavingsPlans};
use super::performance::PerformanceCard;
use super::shell::{Nav, Page, Section, SectionHeader};
use crate::format::totals;
use crate::ui::{Button, ButtonSize, ButtonVariant, ProblemAlert};
use crate::{Session, api};

#[component]
pub fn DepotPage(portfolio: Portfolio) -> impl IntoView {
    let pid = portfolio.id;
    let can_edit = portfolio.role >= PortfolioRole::Editor;
    let nav = Nav::get();
    let choice = DepotView::get();
    on_cleanup(move || choice.forget_revealed());
    let version = RwSignal::new(0u32);
    let data = LocalResource::new(move || {
        version.track();
        load(pid)
    });
    let reload = Callback::new(move |_: ()| version.update(|v| *v += 1));
    provide_context(DepotForms::new());
    let adding = RwSignal::new(false);
    // Each opened form gets its own callback; see `instance_done`.
    let owner = Owner::current().expect("component owner");
    let opened = RwSignal::new(0u32);

    view! {
        <SectionHeader
            section=Section::Depot
            title=t!("Investments")
            actions=move || can_edit.then(|| view! {
                <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(move |_| adding.update(|a| *a = !*a))>
                    {move || if adding.get() { t!("Cancel") } else { t!("Add brokerage account") }}
                </Button>
            })
        >
            {move || data.get().and_then(Result::ok).map(|d| {
                let shown = choice.shown(&depots(&d.summary.accounts, &d.holdings));
                let sums = DepotTotals::of(&shown.depots, &d.holdings);
                view! {
                    <div class="text-right">
                        {shown.filter.is_some().then(|| view! { <div class="text-muted-foreground text-sm wrap-anywhere">{shown.label}</div> })}
                        <div class="text-xl font-semibold tabular-nums">{totals(&sums.value)}</div>
                        {sums.gain_lines()}
                    </div>
                }
            })}
        </SectionHeader>
        // Outside the data branch, so refreshed lists keep an open draft.
        {move || adding.get().then(|| view! {
            <AddAccount pid depot=true reload=instance_done(&owner, adding, opened, reload) />
        })}
        {move || match data.get() {
            None => view! { <p class="text-muted-foreground text-sm">{t!("Loading …")}</p> }.into_any(),
            Some(Err(e)) => error_view(e),
            Some(Ok(d)) => {
                let all = depots(&d.summary.accounts, &d.holdings);
                // A depot left alone has no switch to bring it back.
                if let [only] = all.as_slice() {
                    choice.show(only.id);
                }
                let switches = (all.len() > 1).then(|| view! {
                    <DepotSwitches pid depots=all.clone() holdings=d.holdings.clone() />
                });
                // The cards follow the switches from inside: rebuilding them
                // would drop the chosen period and open forms.
                let shown = Memo::new(move |_| choice.shown(&all));
                view! {
                    {switches}
                    {move || {
                        let d = d.clone();
                        match nav.0.get() {
                            Page::Plans => {
                                choice.forget_revealed();
                                view! {
                                    <SavingsPlans pid plans=d.plans holdings=d.holdings accounts=d.summary.accounts shown can_edit reload />
                                }.into_any()
                            }
                            _ => view! {
                                <div class:hidden=move || shown.with(|s| s.notice().is_some())>
                                    <PerformanceCard pid shown />
                                </div>
                                <Holdings pid holdings=d.holdings accounts=d.summary.accounts shown can_edit reload />
                            }.into_any(),
                        }
                    }}
                }.into_any()
            }
        }}
    }
}

pub fn error_view(e: api::Error) -> AnyView {
    if e.is_unauthorized() {
        Session::get().signed_out();
    }
    view! { <ProblemAlert problem=e /> }.into_any()
}
