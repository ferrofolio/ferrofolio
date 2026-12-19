//! Konten: accounts with their balances, and reserves, each on its own tab.
//! The forms to add one stay folded away until asked for.

use ferrofolio_types::PortfolioRole;
use ferrofolio_types::portfolio::Portfolio;
use leptos::prelude::*;

use super::dashboard::{Accounts, AddAccount, AddReserve, Reserves, load};
use super::depot::error_view;
use super::shell::{Nav, Page, Section, SectionHeader};
use crate::format::totals;
use crate::ui::{Button, ButtonSize, ButtonVariant};

#[component]
pub fn CashPage(portfolio: Portfolio) -> impl IntoView {
    let pid = portfolio.id;
    let can_edit = portfolio.role >= PortfolioRole::Editor;
    let base_currency = portfolio.base_currency;
    let nav = Nav::get();
    let version = RwSignal::new(0u32);
    let data = LocalResource::new(move || {
        version.track();
        load(pid)
    });
    let reload = Callback::new(move |_: ()| version.update(|v| *v += 1));
    let adding = RwSignal::new(false);
    // A new tab starts with its form folded.
    Effect::new(move |_| {
        nav.0.track();
        adding.set(false);
    });

    let add_label = move || match (adding.get(), nav.0.get()) {
        (true, _) => "Abbrechen",
        (false, Page::Reserves) => "Rücklage hinzufügen",
        (false, _) => "Konto hinzufügen",
    };

    // Outlives tab switches, so a pending save still closes the form.
    let done = Callback::new(move |_: ()| {
        adding.set(false);
        let _ = reload.try_run(());
    });
    view! {
        <SectionHeader
            section=Section::Cash
            title="Konten und Rücklagen"
            actions=move || can_edit.then(|| view! {
                <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(move |_| adding.update(|a| *a = !*a))>
                    {add_label}
                </Button>
            })
        >
            {move || data.get().and_then(Result::ok).map(|d| view! {
                <div class="text-right">
                    <div class="text-xl font-semibold tabular-nums">{totals(&d.summary.cash)}</div>
                    <span class="text-muted-foreground text-sm">"Cash gesamt"</span>
                </div>
            })}
        </SectionHeader>
        {move || match data.get() {
            None => view! { <p class="text-muted-foreground text-sm">"Lade …"</p> }.into_any(),
            Some(Err(e)) => error_view(e),
            Some(Ok(d)) => {
                match nav.0.get() {
                    Page::Reserves => view! {
                        {move || adding.get().then(|| view! { <AddReserve pid base_currency reload=done /> })}
                        <Reserves summary=d.summary.clone() />
                    }.into_any(),
                    _ => view! {
                        {move || adding.get().then(|| view! { <AddAccount pid reload=done /> })}
                        <Accounts pid accounts=d.accounts.clone() reserves=d.reserves.clone() can_edit reload />
                    }.into_any(),
                }
            }
        }}
    }
}
