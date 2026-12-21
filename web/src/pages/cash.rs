//! Konten: accounts with their balances, and reserves, each on its own tab.
//! The forms to add one stay folded away until asked for.

use ferrofolio_types::PortfolioRole;
use ferrofolio_types::portfolio::Portfolio;
use leptos::prelude::*;

use super::banking::BankConnections;
use super::dashboard::{Accounts, AddAccount, AddReserve, Reserves, load};
use super::depot::error_view;
use super::detail::instance_done;
use super::shell::{Nav, Page, Section, SectionHeader};
use crate::format::totals;
use crate::ui::{Button, ButtonSize, ButtonVariant};

#[component]
pub fn CashPage(portfolio: Portfolio) -> impl IntoView {
    let pid = portfolio.id;
    let can_edit = portfolio.role >= PortfolioRole::Editor;
    let base_currency = portfolio.base_currency;
    let nav = Nav::get();
    let session = crate::Session::get();
    let bank_sync = move || session.system.get().is_some_and(|(_, s)| s.bank_sync);
    let version = RwSignal::new(0u32);
    let data = LocalResource::new(move || {
        version.track();
        load(pid)
    });
    let reload = Callback::new(move |_: ()| version.update(|v| *v += 1));
    // One open state per form, so a save finishing late closes only the
    // form that sent it, never a newer draft in the other tab.
    let adding_account = RwSignal::new(false);
    let adding_reserve = RwSignal::new(false);
    let adding = move || match nav.0.get() {
        Page::Reserves => adding_reserve,
        _ => adding_account,
    };
    // A new tab starts with its form folded.
    Effect::new(move |_| {
        nav.0.track();
        adding_account.set(false);
        adding_reserve.set(false);
    });

    let add_label = move || match (adding().get(), nav.0.get()) {
        (true, _) => "Abbrechen",
        (false, Page::Reserves) => "Rücklage hinzufügen",
        (false, _) => "Konto hinzufügen",
    };

    // Each opened form gets its own callback; see `instance_done`.
    let owner = Owner::current().expect("component owner");
    let opened = RwSignal::new(0u32);
    view! {
        <SectionHeader
            section=Section::Cash
            title="Konten und Rücklagen"
            actions=move || can_edit.then(|| view! {
                <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(move |_| adding().update(|a| *a = !*a))>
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
        // Outside the data branch, so refreshed lists keep an open draft.
        {move || match nav.0.get() {
            Page::Reserves => adding_reserve
                .get()
                .then(|| view! { <AddReserve pid base_currency reload=instance_done(&owner, adding_reserve, opened, reload) /> }.into_any()),
            _ => adding_account
                .get()
                .then(|| view! { <AddAccount pid reload=instance_done(&owner, adding_account, opened, reload) /> }.into_any()),
        }}
        {move || match data.get() {
            None => view! { <p class="text-muted-foreground text-sm">"Lade …"</p> }.into_any(),
            Some(Err(e)) => error_view(e),
            Some(Ok(d)) => match nav.0.get() {
                Page::Reserves => view! { <Reserves summary=d.summary.clone() /> }.into_any(),
                _ => view! {
                    <Accounts pid accounts=d.accounts.clone() reserves=d.reserves.clone() can_edit reload />
                }.into_any(),
            },
        }}
        {move || (bank_sync() && nav.0.get() == Page::Accounts).then(|| view! {
            <BankConnections pid can_edit reload_accounts=reload />
        })}
    }
}
