//! Konten: accounts with their balances, and savings goals, each on its own
//! tab. The form to add an account stays folded away until asked for.

use ferrofolio_types::PortfolioRole;
use ferrofolio_types::portfolio::Portfolio;
use leptos::prelude::*;

use super::banking::BankConnections;
use super::dashboard::{Accounts, AddAccount, load};
use super::depot::error_view;
use super::detail::instance_done;
use super::savings_goals::{Savings, SavingsGoals};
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
    // Outlives a reload and is shared by both tabs, so each shows at once
    // what was changed in the other.
    let savings = Savings::new(pid);
    let data = LocalResource::new(move || {
        version.track();
        savings.latest(async move || load(pid).await)
    });
    let reload = Callback::new(move |_: ()| version.update(|v| *v += 1));
    let loaded = RwSignal::new(false);
    Effect::new(move |_| {
        if let Some(Ok(d)) = data.get() {
            savings.replace(d.accounts, d.goals);
            if !loaded.get_untracked() {
                loaded.set(true);
            }
        }
    });
    let adding_account = RwSignal::new(false);
    // A new tab starts with the form folded.
    Effect::new(move |_| {
        nav.0.track();
        adding_account.set(false);
    });
    let on_goals = Memo::new(move |_| nav.0.get() == Page::SavingsGoals);
    let on_accounts = move || nav.0.get() == Page::Accounts;

    // Each opened form gets its own callback; see `instance_done`.
    let owner = Owner::current().expect("component owner");
    let opened = RwSignal::new(0u32);
    view! {
        <SectionHeader
            section=Section::Cash
            title="Konten und Sparziele"
            actions=move || (can_edit && on_accounts()).then(|| view! {
                <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(move |_| adding_account.update(|a| *a = !*a))>
                    {move || if adding_account.get() { "Abbrechen" } else { "Konto hinzufügen" }}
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
        // Both outside the data branch, so refreshed lists keep an open draft.
        {move || (on_accounts() && adding_account.get()).then(|| view! {
            <AddAccount pid reload=instance_done(&owner, adding_account, opened, reload) />
        })}
        {move || (loaded.get() && on_goals.get()).then(|| view! {
            <SavingsGoals savings base_currency can_edit />
        })}
        {move || match data.get() {
            None => view! { <p class="text-muted-foreground text-sm">"Lade …"</p> }.into_any(),
            Some(Err(e)) => error_view(e),
            Some(Ok(d)) => (!on_goals.get()).then(|| view! {
                <Accounts pid accounts=d.accounts.clone() savings can_edit reload />
            }).into_any(),
        }}
        {move || (bank_sync() && on_accounts()).then(|| view! {
            <BankConnections pid can_edit reload_accounts=reload />
        })}
    }
}
