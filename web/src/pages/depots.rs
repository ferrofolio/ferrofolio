//! Which depots the depot page shows, and what they add up to.

use std::collections::{BTreeMap, HashSet};

use ferrofolio_types::portfolio::{Account, Holding};
use ferrofolio_types::{AccountKind, Currency, Money};
use leptos::prelude::*;
use rust_decimal::Decimal;
use uuid::Uuid;

use super::detail::InlineForm;
use super::investments::{percent, signed};
use super::shell::{Nav, Page};
use crate::Session;
use crate::format::money;
use crate::ui::{
    Button, ButtonSize, ButtonVariant, Card, CardContent, CardDescription, CardHeader, CardTitle, Switch,
};

/// Whether an account counts as a depot, as on the server: securities
/// accounts and any other account with positions.
pub fn is_depot(account: &Account, holdings: &[Holding]) -> bool {
    account.kind == AccountKind::Brokerage || holdings.iter().any(|h| h.account_id == account.id)
}

/// The depots of a portfolio that are not archived.
pub fn depots(accounts: &[Account], holdings: &[Holding]) -> Vec<Account> {
    accounts
        .iter()
        .filter(|a| !a.archived && is_depot(a, holdings))
        .cloned()
        .collect()
}

fn first_securities_account(accounts: &[Account]) -> Option<&Account> {
    accounts
        .iter()
        .find(|a| !a.archived && a.kind == AccountKind::Brokerage)
}

/// The accounts to add positions and savings plans to: the depots, or any
/// account as long as there is no securities account. The one to `keep` stays
/// on offer after that.
fn depot_options(accounts: &[Account], holdings: &[Holding], keep: Option<Uuid>) -> Vec<(String, String)> {
    let any = first_securities_account(accounts).is_none();
    accounts
        .iter()
        .filter(|a| !a.archived && (any || is_depot(a, holdings) || keep == Some(a.id)))
        .map(|a| (a.id.to_string(), a.name.clone()))
        .collect()
}

/// The account a form selected for lack of a securities account; empty once
/// the user picks one.
fn stopgap_account(form: InlineForm) -> RwSignal<String> {
    form.field(7)
}

/// What the user picks stays, and answers the question for another account.
pub fn account_picked(form: InlineForm) {
    stopgap_account(form).set(String::new());
    form.error.set(None);
}

/// Selected in a form instead of an account that is gone.
const GONE: &str = "gone";

/// The depots to offer in a form, one of them selected: at first one that is
/// shown. The draft must not end up in another account unnoticed, so the user
/// has to choose again if the selected one is gone. Only the first securities
/// account takes the place of an account selected for lack of one.
pub fn draft_depots(
    form: InlineForm,
    accounts: &[Account],
    holdings: &[Holding],
    shown: Signal<Shown>,
) -> Vec<(String, String)> {
    let (account, stopgap) = (form.field(0), stopgap_account(form));
    let current = account.get_untracked();
    let active = accounts
        .iter()
        .any(|a| !a.archived && a.id.to_string() == current);
    let gives_way = active && current == stopgap.get_untracked();
    let keep = Uuid::parse_str(&current).ok().filter(|_| !gives_way);
    let mut options = depot_options(accounts, holdings, keep);
    let depot = first_securities_account(accounts).map(|a| a.id.to_string());
    if depot.is_some() {
        stopgap.set(String::new());
    }
    if options.iter().any(|(id, _)| *id == current) {
        return options;
    }
    if current.is_empty() {
        let shown: Vec<String> =
            shown.with_untracked(|s| s.depots.iter().map(|a| a.id.to_string()).collect());
        let first = options
            .iter()
            .find(|(id, _)| shown.contains(id))
            .or(options.first())
            .map(|(id, _)| id.clone())
            .unwrap_or_default();
        if depot.is_none() {
            stopgap.set(first.clone());
        }
        account.set(first);
    } else if let Some(depot) = depot.filter(|_| gives_way) {
        account.set(depot);
    } else {
        account.set(GONE.to_owned());
        if !options.is_empty() {
            options.insert(0, (GONE.to_owned(), "Bitte wählen".to_owned()));
            form.error.set(Some(
                "Das gewählte Depot steht nicht mehr zur Auswahl. Wähle ein anderes.".into(),
            ));
        }
    }
    options
}

/// Drops the position picked for a savings plan if its depot no longer has it.
pub fn keep_position(form: InlineForm, holdings: &[Holding]) {
    let [account, holding, name] = std::array::from_fn(|i| form.field(i));
    let (depot, picked) = (account.get_untracked(), holding.get_untracked());
    let offered = |h: &Holding| h.id.to_string() == picked && h.account_id.to_string() == depot;
    if picked.is_empty() || holdings.iter().any(offered) {
        return;
    }
    holding.set(String::new());
    // A name typed before the position was picked would let the plan be saved
    // without it.
    name.set(String::new());
    if depot != GONE {
        form.error.set(Some(
            "Die gewählte Position steht nicht mehr zur Auswahl. Wähle eine andere oder benenne den Sparplan."
                .into(),
        ));
    }
}

/// The depots that are not hidden. A single depot cannot be hidden: there
/// is no switch to bring it back.
fn visible(depots: &[Account], hidden: &HashSet<Uuid>) -> Vec<Account> {
    depots
        .iter()
        .filter(|a| depots.len() == 1 || !hidden.contains(&a.id))
        .cloned()
        .collect()
}

/// What depots are worth and gained, one amount per currency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepotTotals {
    pub value: Vec<Money>,
    pub invested: Vec<Money>,
    pub gain: Vec<Money>,
}

impl DepotTotals {
    pub fn of(depots: &[Account], holdings: &[Holding]) -> Self {
        let held = || {
            holdings
                .iter()
                .filter(|h| depots.iter().any(|a| a.id == h.account_id))
        };
        Self {
            value: per_currency(depots.iter().filter_map(|a| a.value)),
            invested: per_currency(held().filter_map(|h| h.cost_basis)),
            gain: per_currency(held().filter_map(|h| h.gain)),
        }
    }

    /// The gain with its percentage, one line per currency.
    pub fn gain_lines(&self) -> impl IntoView + use<> {
        gains_since_purchase(&self.gain, &self.invested)
            .into_iter()
            .map(|(text, class)| {
                view! { <div class=format!("text-sm font-medium tabular-nums {class}")>{text}</div> }
            })
            .collect_view()
    }
}

/// Each gain with its percentage of the cost, and the class that colors it.
pub fn gains_since_purchase(gain: &[Money], invested: &[Money]) -> Vec<(String, &'static str)> {
    gain.iter()
        .map(|g| {
            let (text, class) = signed(g);
            let pct = invested
                .iter()
                .find(|cost| cost.currency == g.currency)
                .and_then(|cost| percent(g.amount, cost.amount))
                .map(|p| format!(" ({p})"))
                .unwrap_or_default();
            (format!("{text}{pct}"), class)
        })
        .collect()
}

/// What to say in place of a gain when no position in `depots` has one.
pub fn missing_gain(depots: &[Account], holdings: &[Holding]) -> &'static str {
    let held = || {
        holdings
            .iter()
            .filter(|h| !is_empty(h) && depots.iter().any(|a| a.id == h.account_id))
    };
    if held().next().is_none() {
        "Keine offenen Positionen"
    } else if held().all(|h| h.value.is_none()) {
        "Noch keine Kurse eingetragen"
    } else if held().all(|h| h.cost_basis.is_none()) {
        "Noch kein Einstand eingetragen"
    } else {
        "Kurs oder Einstand fehlt"
    }
}

fn per_currency(amounts: impl Iterator<Item = Money>) -> Vec<Money> {
    let mut sums: BTreeMap<Currency, Decimal> = BTreeMap::new();
    for m in amounts {
        *sums.entry(m.currency).or_default() += m.amount;
    }
    sums.into_iter().map(|(c, a)| Money::new(a, c)).collect()
}

/// Whether a position adds nothing to any sum, e.g. after a sale.
fn is_empty(h: &Holding) -> bool {
    h.quantity.is_zero() && h.cost_basis.is_none_or(|c| c.amount.is_zero())
}

/// One security with its positions in the depots shown, at least one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    /// None if nothing says what the position holds.
    pub key: Option<SumKey>,
    pub parts: Vec<Holding>,
    /// None if it is too large to represent.
    pub quantity: Option<Decimal>,
    /// Positions without a price count with their purchase cost.
    pub value: Option<Money>,
    /// `value` in the base currency; none without a price or an exchange rate.
    pub value_base: Option<Money>,
    pub gain: Option<Money>,
    /// Every known purchase cost, as in the totals of the depots.
    pub invested: Decimal,
}

impl Position {
    /// `parts` hold the same security in accounts of the same currency.
    pub fn of(key: Option<SumKey>, parts: Vec<Holding>) -> Self {
        let sum = |amount: fn(&Holding) -> Option<Money>| {
            let mut amounts = parts.iter().filter_map(amount);
            let first = amounts.next()?;
            amounts.try_fold(first, |a, b| {
                Some(Money::new(a.amount.checked_add(b.amount)?, a.currency))
            })
        };
        let value = sum(|h| h.value.or(h.cost_basis));
        let value_base = sum(|h| h.value.map_or(h.cost_base, |_| h.value_base))
            .filter(|_| parts.iter().any(|h| h.value_base.is_some()));
        Self {
            quantity: parts
                .iter()
                .try_fold(Decimal::ZERO, |sum, h| sum.checked_add(h.quantity)),
            value,
            value_base,
            gain: sum(|h| h.gain),
            invested: sum(|h| h.cost_basis).map_or(Decimal::ZERO, |m| m.amount),
            key,
            parts,
        }
    }

    /// The value at current prices; none when no part has one.
    pub fn market_value(&self) -> Option<Money> {
        self.value
            .filter(|_| self.parts.iter().any(|h| h.value.is_some()))
    }

    /// Whether the value adds up current prices and purchase costs, or leaves
    /// out a part without either.
    pub fn partly_priced(&self) -> bool {
        let unpriced = |h: &Holding| h.value.is_none() && !is_empty(h);
        self.market_value().is_some() && self.parts.iter().any(unpriced)
    }

    /// The parts to describe the position by: without empty ones, unless
    /// there are no others.
    pub fn counting(&self) -> Vec<&Holding> {
        let counting: Vec<_> = self.parts.iter().filter(|h| !is_empty(h)).collect();
        if counting.is_empty() {
            self.parts.iter().collect()
        } else {
            counting
        }
    }

    pub fn depot_count(&self) -> usize {
        self.parts
            .iter()
            .map(|h| h.account_id)
            .collect::<HashSet<_>>()
            .len()
    }

    pub fn ids(&self) -> Vec<Uuid> {
        self.parts.iter().map(|h| h.id).collect()
    }
}

/// What positions must share to be added up: the security and the currency.
pub type SumKey = (String, Currency);

/// The positions in `depots`, by name. The same security in several of them
/// is one position, unless their currencies differ: amounts cannot be added
/// up then. A symbol can be in one depot twice; only there, both stay apart.
pub fn positions(holdings: &[Holding], depots: &[Account]) -> Vec<Position> {
    let mut groups: Vec<(Option<SumKey>, Vec<Holding>)> = Vec::new();
    for h in holdings {
        let Some(depot) = depots.iter().find(|a| a.id == h.account_id) else {
            continue;
        };
        let key = h.instrument.clone().map(|i| (i, depot.currency));
        match groups.iter_mut().find(|(k, _)| key.is_some() && *k == key) {
            Some((_, parts)) => parts.push(h.clone()),
            None => groups.push((key, vec![h.clone()])),
        }
    }
    let mut positions: Vec<Position> = groups
        .into_iter()
        .flat_map(|(key, parts)| {
            let sum = Position::of(key.clone(), parts);
            if sum.depot_count() > 1 {
                return vec![sum];
            }
            let alone = |h| Position::of(key.clone(), vec![h]);
            sum.parts.into_iter().map(alone).collect()
        })
        .collect();
    positions.sort_by_cached_key(|p| p.parts[0].name.to_lowercase());
    positions
}

/// The depots shown, to ask the server for and to name in the page.
#[derive(Clone, PartialEq)]
pub struct Shown {
    pub depots: Vec<Account>,
    hidden: Vec<Uuid>,
    /// `None` when no depot is hidden.
    pub filter: Option<Vec<Uuid>>,
    pub label: String,
}

impl Shown {
    fn of(depots: &[Account], hidden: &HashSet<Uuid>) -> Self {
        let shown = visible(depots, hidden);
        let hidden: Vec<Uuid> = depots
            .iter()
            .map(|a| a.id)
            .filter(|id| shown.iter().all(|a| a.id != *id))
            .collect();
        let label = match shown.as_slice() {
            _ if hidden.is_empty() => "Alle Depots".to_owned(),
            [one] => format!("Nur {}", one.name),
            some => format!("{} von {} Depots", some.len(), depots.len()),
        };
        Self {
            filter: (!hidden.is_empty()).then(|| shown.iter().map(|a| a.id).collect()),
            hidden,
            depots: shown,
            label,
        }
    }

    /// How many depots there are, hidden ones included.
    pub fn total(&self) -> usize {
        self.depots.len() + self.hidden.len()
    }

    /// Whether a list of what is on `accounts` has to name them: with a
    /// single depot, everything is expected to be there.
    pub fn names_accounts(&self, mut accounts: impl Iterator<Item = Uuid>) -> bool {
        self.total() > 1 || accounts.any(|id| self.depots.iter().all(|a| a.id != id))
    }

    /// Whether to list what belongs to `account`. Savings plans can be on
    /// accounts that are no depots: without a switch to bring them back, they
    /// always show.
    pub fn covers(&self, account: Uuid) -> bool {
        !self.hidden.contains(&account)
    }

    /// Why a list is empty although there are depots.
    pub fn notice(&self) -> Option<&'static str> {
        (self.total() > 0 && self.depots.is_empty())
            .then_some("Alle Depots sind ausgeblendet. Blende oben mindestens eines ein.")
    }

    /// What an empty list of `things` says; `none` if the choice of depots
    /// has nothing to do with it.
    pub fn empty_text(&self, things: &str, none: &str) -> String {
        match self.notice() {
            Some(notice) => notice.to_owned(),
            None if self.filter.is_some() => format!("Keine {things} in den eingeblendeten Depots."),
            None => none.to_owned(),
        }
    }
}

/// What the user folded away on the depot page. Kept above the pages, so it
/// outlives a reload of their data.
#[derive(Clone, Copy)]
pub struct DepotView {
    /// Hidden rather than shown ones, so that a new depot shows up. Saved
    /// in the browser.
    hidden: RwSignal<HashSet<Uuid>>,
    /// Securities whose single positions are unfolded.
    pub unfolded: RwSignal<HashSet<SumKey>>,
    /// The security to scroll to once the depot page lists it.
    revealed: RwSignal<Option<SumKey>>,
}

impl DepotView {
    pub fn provide() {
        let storage = || window().local_storage().ok().flatten();
        // Members of a portfolio can share a browser.
        let user = Session::get().user.get_untracked().map(|u| u.id);
        let storage_key = format!("hiddenDepots:{}", user.unwrap_or_default());
        let stored = storage()
            .and_then(|s| s.get_item(&storage_key).ok().flatten())
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        let hidden = RwSignal::new(stored);
        Effect::new(move |_| {
            let json = hidden.with(serde_json::to_string);
            if let (Some(storage), Ok(json)) = (storage(), json) {
                let _ = storage.set_item(&storage_key, &json);
            }
        });
        provide_context(Self {
            hidden,
            unfolded: RwSignal::new(HashSet::new()),
            revealed: RwSignal::new(None),
        });
    }

    pub fn get() -> Self {
        expect_context::<Self>()
    }

    pub fn shown(self, depots: &[Account]) -> Shown {
        self.hidden.with(|hidden| Shown::of(depots, hidden))
    }

    /// Shows a depot, e.g. because something was added to it. That can end
    /// after the user signed out, which takes the choice away.
    pub fn show(self, id: Uuid) {
        if self.hidden.try_with_untracked(|h| h.contains(&id)) == Some(true) {
            self.hidden.update(|h| {
                h.remove(&id);
            });
        }
    }

    fn toggle(self, id: Uuid) {
        self.hidden.update(|h| {
            if !h.remove(&id) {
                h.insert(id);
            }
        });
    }

    fn show_all(self, depots: &[Account]) {
        self.hidden
            .update(|h| h.retain(|id| depots.iter().all(|a| a.id != *id)));
    }

    fn show_only(self, id: Uuid, depots: &[Account]) {
        self.hidden.update(|h| {
            h.extend(depots.iter().map(|a| a.id));
            h.remove(&id);
        });
    }

    /// Makes sure the depot page shows a position in all its depots, and
    /// scrolls to it.
    pub fn reveal(self, position: &Position) {
        self.hidden
            .update(|h| h.retain(|id| position.parts.iter().all(|p| p.account_id != *id)));
        self.unfolded.update(|u| u.extend(position.key.clone()));
        self.revealed.set(position.key.clone());
    }

    /// Forgets the security to scroll to: the user went elsewhere before it
    /// was listed.
    pub fn forget_revealed(self) {
        let _ = self.revealed.try_set(None);
    }

    /// Whether to scroll to this security now; only true once.
    pub fn take_revealed(self, key: &SumKey) -> bool {
        let found = self.revealed.with_untracked(|r| r.as_ref() == Some(key));
        if found {
            self.revealed.set(None);
        }
        found
    }
}

/// The depots with a switch each, to choose which ones the page covers.
#[component]
pub fn DepotSwitches(pid: Uuid, depots: Vec<Account>, holdings: Vec<Holding>) -> impl IntoView {
    let nav = Nav::get();
    let choice = DepotView::get();
    let all = StoredValue::new(depots.clone());
    let shown = Memo::new(move |_| all.with_value(|all| choice.shown(all)));
    let row = move |depot: Account| {
        let id = depot.id;
        let on = Signal::derive(move || shown.with(|s| s.depots.iter().any(|a| a.id == id)));
        let alone = Signal::derive(move || on.get() && shown.with(|s| s.depots.len() == 1));
        let count = holdings.iter().filter(|h| h.account_id == id).count();
        let subtitle = [
            depot.institution.clone(),
            Some(match count {
                0 => "noch keine Positionen".to_owned(),
                1 => "1 Position".to_owned(),
                n => format!("{n} Positionen"),
            }),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let value = depot.value.as_ref().map(money).unwrap_or_else(|| "–".into());
        let gain = DepotTotals::of(std::slice::from_ref(&depot), &holdings).gain_lines();
        view! {
            <li class="flex flex-wrap items-center gap-x-3 gap-y-2 border-b py-3 first:pt-0 last:border-b-0 last:pb-0">
                <Switch checked=on label=format!("{} einblenden", depot.name) on_toggle=Callback::new(move |_| choice.toggle(id)) />
                <div class="min-w-0 flex-1">
                    <button
                        type="button"
                        class="text-left font-medium wrap-anywhere underline-offset-4 hover:underline"
                        title="Details öffnen"
                        on:click=move |_| nav.go(Page::Depot { portfolio: pid, id })
                    >
                        {depot.name.clone()}
                    </button>
                    <div class="text-muted-foreground truncate text-xs">{subtitle}</div>
                </div>
                // A line of its own on a phone, so names stay readable.
                <div class="flex w-full items-center justify-between gap-3 pl-12 sm:w-auto sm:pl-0">
                    <div class=move || format!("sm:text-right {}", if on.get() { "" } else { "opacity-50" })>
                        <div class="font-medium tabular-nums">{value}</div>
                        {gain}
                    </div>
                    <Button
                        variant=ButtonVariant::Outline
                        size=ButtonSize::Sm
                        disabled=alone
                        on_click=Callback::new(move |_| all.with_value(|all| choice.show_only(id, all)))
                        attr:aria-label=format!("Nur dieses einblenden: {}", depot.name)
                    >
                        "Nur dieses"
                    </Button>
                </div>
            </li>
        }
    };
    view! {
        <Card>
            <CardHeader>
                <div class="flex flex-wrap items-start justify-between gap-3">
                    <div class="grid min-w-0 flex-1 basis-56 gap-1.5">
                        <CardTitle>"Depots"</CardTitle>
                        <CardDescription>"Was eingeblendet ist, zählt auf dieser Seite mit. Ein Klick auf den Namen öffnet das Depot."</CardDescription>
                    </div>
                    <Show when=move || shown.with(|s| s.filter.is_some())>
                        <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm on_click=Callback::new(move |_| all.with_value(|all| choice.show_all(all)))>
                            "Alle einblenden"
                        </Button>
                    </Show>
                </div>
            </CardHeader>
            <CardContent>
                <ul>{depots.into_iter().map(row).collect_view()}</ul>
            </CardContent>
        </Card>
    }
}

#[cfg(test)]
mod tests {
    use ferrofolio_types::portfolio::{GoalWeighting, PriceMode};
    use ferrofolio_types::{AccountKind, AssetClass, Currency};

    use super::*;

    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    fn eur(s: &str) -> Money {
        Money::new(dec(s), Currency::EUR)
    }

    fn usd(s: &str) -> Money {
        Money::new(dec(s), Currency::USD)
    }

    fn account(id: u128, kind: AccountKind, value: Money) -> Account {
        Account {
            id: Uuid::from_u128(id),
            name: format!("Konto {id}"),
            kind,
            currency: value.currency,
            institution: None,
            iban: None,
            archived: false,
            balance: None,
            value: Some(value),
            goal_weighting: GoalWeighting::default(),
            interest: None,
        }
    }

    fn depot(id: u128, value: Money) -> Account {
        account(id, AccountKind::Brokerage, value)
    }

    /// `quantity` units of `instrument` at 10 each, bought for `cost`.
    fn holding(depot: &Account, name: &str, instrument: Option<u128>, quantity: &str, cost: &str) -> Holding {
        let money = |amount| Money::new(amount, depot.currency);
        let value = dec(quantity) * dec("10");
        Holding {
            id: Uuid::from_u128(depot.id.as_u128() * 1000 + instrument.unwrap_or(999)),
            account_id: depot.id,
            instrument: instrument.map(|i| format!("SYMBOL:{i}")),
            name: name.into(),
            isin: None,
            symbol: None,
            asset_class: AssetClass::Stock,
            quantity: dec(quantity),
            cost_basis: Some(money(dec(cost))),
            price: Some(money(dec("10"))),
            price_as_of: None,
            price_mode: PriceMode::Auto,
            price_source: None,
            price_time: None,
            quoted_price: None,
            price_stale: false,
            value: Some(money(value)),
            value_base: Some(eur(&value.to_string())),
            cost_base: Some(eur(cost)),
            gain: Some(money(value - dec(cost))),
            source: "manual".into(),
        }
    }

    #[test]
    fn the_filter_and_label_name_what_is_shown() {
        let all = [depot(1, eur("1")), depot(2, eur("2")), depot(3, eur("3"))];
        let shown = |hidden: &[u128]| {
            let s = Shown::of(&all, &hidden.iter().copied().map(Uuid::from_u128).collect());
            (s.filter.map(|f| f.len()), s.label)
        };
        assert_eq!(shown(&[]), (None, "Alle Depots".into()));
        // An id of another portfolio changes nothing here.
        assert_eq!(shown(&[9]), (None, "Alle Depots".into()));
        assert_eq!(shown(&[2]), (Some(2), "2 von 3 Depots".into()));
        assert_eq!(shown(&[2, 3]), (Some(1), "Nur Konto 1".into()));
        assert_eq!(shown(&[1, 2, 3]), (Some(0), "0 von 3 Depots".into()));
    }

    #[test]
    fn a_savings_plan_shows_unless_its_depot_is_hidden() {
        let all = [depot(1, eur("1")), depot(2, eur("2"))];
        let covers = |depots: &[Account], hidden: &[u128], account| {
            Shown::of(depots, &hidden.iter().copied().map(Uuid::from_u128).collect())
                .covers(Uuid::from_u128(account))
        };
        assert!(covers(&all, &[], 1));
        assert!(!covers(&all, &[1], 1));
        assert!(covers(&all, &[1], 2));
        assert!(covers(&all[..1], &[1], 1));
        // No depot: nothing on the page could bring it back.
        for hidden in [&[][..], &[1], &[1, 2], &[9]] {
            assert!(covers(&all, hidden, 9));
        }
    }

    fn ids(accounts: &[Account]) -> Vec<u128> {
        accounts.iter().map(|a| a.id.as_u128()).collect()
    }

    #[test]
    fn plans_name_their_account_unless_it_is_the_only_depot() {
        let all = [depot(1, eur("1")), depot(2, eur("2"))];
        let named = |depots: &[Account], plans: &[u128]| {
            Shown::of(depots, &HashSet::new()).names_accounts(plans.iter().copied().map(Uuid::from_u128))
        };
        assert!(named(&all, &[1]));
        assert!(!named(&all[..1], &[1, 1]));
        assert!(named(&all[..1], &[1, 9]));
        assert!(named(&[], &[8, 9]));
    }

    #[test]
    fn depots_are_securities_accounts_and_accounts_with_positions() {
        let mut archived = depot(3, eur("10"));
        archived.archived = true;
        let other = account(4, AccountKind::Other, eur("10"));
        let holdings = [
            holding(&other, "Gold", Some(1), "1", "5"),
            holding(&archived, "Gold", Some(1), "1", "5"),
        ];
        let accounts = [
            depot(1, eur("0")),
            account(2, AccountKind::Checking, eur("50")),
            archived,
            other,
        ];
        assert_eq!(ids(&depots(&accounts, &holdings)), [1, 4]);
    }

    #[test]
    fn positions_go_to_depots_or_to_any_account_without_one() {
        let mut archived = depot(3, eur("10"));
        archived.archived = true;
        let (depot, giro, other) = (
            depot(1, eur("0")),
            account(2, AccountKind::Checking, eur("50")),
            account(4, AccountKind::Other, eur("10")),
        );
        let held = [holding(&other, "Gold", Some(1), "1", "5")];
        let options = |accounts: &[&Account], holdings: &[Holding], picked: Option<u128>| -> Vec<String> {
            let accounts: Vec<Account> = accounts.iter().copied().cloned().collect();
            depot_options(&accounts, holdings, picked.map(Uuid::from_u128))
                .into_iter()
                .map(|(_, name)| name)
                .collect()
        };
        assert_eq!(
            options(&[&depot, &giro, &other, &archived], &held, None),
            ["Konto 1", "Konto 4"]
        );
        assert_eq!(options(&[&depot, &giro, &other], &[], None), ["Konto 1"]);
        assert_eq!(
            options(&[&giro, &other, &archived], &[], None),
            ["Konto 2", "Konto 4"]
        );
        assert_eq!(options(&[&giro, &other], &held, None), ["Konto 2", "Konto 4"]);
        // Picked while there was no depot yet.
        assert_eq!(
            options(&[&depot, &giro, &other], &[], Some(4)),
            ["Konto 1", "Konto 4"]
        );
        assert_eq!(options(&[&depot, &archived], &[], Some(3)), ["Konto 1"]);
    }

    #[test]
    fn an_empty_list_says_when_hidden_depots_are_the_reason() {
        let all = [depot(1, eur("1")), depot(2, eur("2"))];
        let text = |depots: &[Account], hidden: &[u128]| {
            Shown::of(depots, &hidden.iter().copied().map(Uuid::from_u128).collect())
                .empty_text("Sparpläne", "Noch keine Sparpläne.")
        };
        assert_eq!(text(&all, &[]), "Noch keine Sparpläne.");
        assert_eq!(text(&[], &[]), "Noch keine Sparpläne.");
        assert_eq!(text(&all, &[2]), "Keine Sparpläne in den eingeblendeten Depots.");
        assert!(text(&all, &[1, 2]).starts_with("Alle Depots sind ausgeblendet."));
    }

    #[test]
    fn hidden_depots_are_left_out_but_never_the_only_one() {
        let hidden = HashSet::from([Uuid::from_u128(1)]);
        let two = [depot(1, eur("1")), depot(2, eur("2"))];
        assert_eq!(ids(&visible(&two, &hidden)), [2]);
        assert_eq!(ids(&visible(&two, &HashSet::new())), [1, 2]);
        assert_eq!(ids(&visible(&two[..1], &hidden)), [1]);
    }

    #[test]
    fn totals_cover_only_the_given_depots_and_keep_currencies_apart() {
        let (a, b, c) = (depot(1, eur("100")), depot(2, usd("50")), depot(3, eur("30")));
        let holdings = [
            holding(&a, "Apple", Some(1), "10", "80"),
            holding(&b, "Apple", Some(1), "5", "60"),
            holding(&c, "Apple", Some(1), "3", "10"),
        ];
        assert_eq!(
            DepotTotals::of(&[a.clone(), b], &holdings),
            DepotTotals {
                value: vec![eur("100"), usd("50")],
                invested: vec![eur("80"), usd("60")],
                gain: vec![eur("20"), usd("-10")],
            }
        );
        assert_eq!(DepotTotals::of(&[a, c], &holdings).value, [eur("130")]);
    }

    #[test]
    fn a_gain_is_a_percentage_of_the_cost_in_its_own_currency() {
        let texts = |gain: &[Money], invested: &[Money]| {
            gains_since_purchase(gain, invested)
                .into_iter()
                .map(|(text, _)| text)
                .collect::<Vec<_>>()
        };
        let cost = [eur("1000"), usd("200")];
        // No position in EUR has a price, so there is no gain in EUR.
        assert_eq!(texts(&[usd("50")], &cost), ["+50,00 $ (+25,0 %)"]);
        assert_eq!(
            texts(&[eur("-100"), usd("50")], &cost),
            ["−100,00 € (-10,0 %)", "+50,00 $ (+25,0 %)"]
        );
        assert_eq!(texts(&[usd("50")], &[eur("1000")]), ["+50,00 $"]);
        assert!(texts(&[], &cost).is_empty());
    }

    #[test]
    fn a_missing_gain_is_put_down_to_what_is_missing() {
        let a = depot(1, eur("0"));
        let without = |no_price: bool, no_cost: bool| {
            let mut h = holding(&a, "Apple", Some(1), "10", "80");
            h.gain = None;
            if no_price {
                (h.price, h.value, h.value_base) = (None, None, None);
            }
            if no_cost {
                (h.cost_basis, h.cost_base) = (None, None);
            }
            h
        };
        let text = |holdings: &[Holding]| missing_gain(std::slice::from_ref(&a), holdings);
        let (unpriced, no_cost) = (without(true, false), without(false, true));
        let mut sold = no_cost.clone();
        sold.quantity = Decimal::ZERO;

        assert_eq!(
            text(std::slice::from_ref(&unpriced)),
            "Noch keine Kurse eingetragen"
        );
        assert_eq!(text(&[without(true, true)]), "Noch keine Kurse eingetragen");
        assert_eq!(
            text(std::slice::from_ref(&no_cost)),
            "Noch kein Einstand eingetragen"
        );
        assert_eq!(
            text(&[unpriced.clone(), no_cost.clone()]),
            "Kurs oder Einstand fehlt"
        );
        assert_eq!(text(&[]), "Keine offenen Positionen");
        assert_eq!(text(std::slice::from_ref(&sold)), "Keine offenen Positionen");
        assert_eq!(text(&[sold, unpriced]), "Noch keine Kurse eingetragen");
        let mut archived = a.clone();
        archived.archived = true;
        let holdings = [no_cost];
        assert_eq!(
            missing_gain(&depots(&[archived], &holdings), &holdings),
            "Keine offenen Positionen"
        );
    }

    #[test]
    fn a_security_in_several_depots_is_one_position() {
        let (a, b) = (depot(1, eur("0")), depot(2, eur("0")));
        let holdings = [
            holding(&a, "Bayer", Some(2), "1", "5"),
            holding(&a, "Zalando", Some(3), "1", "5"),
            holding(&b, "adidas", Some(4), "1", "5"),
            holding(&b, "Bayer AG", Some(2), "2.5", "30"),
        ];
        let all = positions(&holdings, &[a.clone(), b]);
        let names: Vec<&str> = all.iter().map(|p| p.parts[0].name.as_str()).collect();
        assert_eq!(names, ["adidas", "Bayer", "Zalando"]);
        let bayer = &all[1];
        assert_eq!(bayer.parts.len(), 2);
        assert_eq!(bayer.quantity, Some(dec("3.5")));
        assert_eq!(bayer.value, Some(eur("35")));
        assert_eq!(bayer.value_base, Some(eur("35")));
        assert_eq!(bayer.gain, Some(eur("0")));
        assert_eq!(bayer.invested, dec("35"));
        assert!(!bayer.partly_priced());

        let one = positions(&holdings, &[a]);
        assert_eq!(one.len(), 2);
        assert_eq!(one[0].quantity, Some(dec("1")));
    }

    #[test]
    fn positions_that_cannot_be_added_up_stay_apart() {
        let (a, b) = (depot(1, eur("0")), depot(2, usd("0")));
        let holdings = [
            holding(&a, "Apple", Some(1), "1", "5"),
            holding(&b, "Apple", Some(1), "1", "5"),
            // Twice in one depot: a symbol does not have to be unique.
            holding(&a, "Bitcoin", Some(2), "1", "5"),
            holding(&a, "Bitcoin", Some(2), "1", "5"),
            // Nothing says these two are the same.
            holding(&a, "Fonds", None, "1", "5"),
            holding(&b, "Fonds", None, "1", "5"),
        ];
        let all = positions(&holdings, &[a, b]);
        assert_eq!(all.len(), 6);
        assert!(all.iter().all(|p| p.parts.len() == 1));
    }

    #[test]
    fn a_part_without_a_price_counts_at_its_converted_cost() {
        let (a, b) = (depot(1, usd("0")), depot(2, usd("0")));
        // Rounded to cents, 0.01 USD is 0.01 EUR: no rate for the others.
        let mut tiny = holding(&a, "Apple", Some(1), "0.001", "1");
        tiny.value_base = Some(eur("0.01"));
        let mut unpriced = holding(&b, "Apple", Some(1), "4", "1000");
        unpriced.cost_base = Some(eur("900"));
        (unpriced.price, unpriced.value, unpriced.value_base, unpriced.gain) = (None, None, None, None);
        let all = positions(&[tiny, unpriced], &[a, b]);
        assert_eq!(all[0].value, Some(usd("1000.01")));
        assert_eq!(all[0].value_base, Some(eur("900.01")));
    }

    #[test]
    fn a_sold_out_part_does_not_hide_the_cost_of_an_unpriced_one() {
        let (a, b) = (depot(1, eur("0")), depot(2, eur("0")));
        let sold_out = holding(&a, "Apple", Some(1), "0", "0");
        let mut unpriced = holding(&b, "Apple", Some(1), "4", "50");
        (unpriced.price, unpriced.value, unpriced.value_base, unpriced.gain) = (None, None, None, None);
        let all = positions(&[sold_out, unpriced], &[a, b]);
        assert_eq!(all[0].value_base, Some(eur("50")));
    }

    #[test]
    fn a_sold_out_part_needs_no_price() {
        let (a, b) = (depot(1, eur("0")), depot(2, eur("0")));
        let held = holding(&a, "Apple", Some(1), "4", "50");
        let mut sold_out = holding(&b, "Apple", Some(1), "0", "0");
        (sold_out.price, sold_out.value, sold_out.value_base, sold_out.gain) = (None, None, None, None);
        let partly_priced = |sold_out: &Holding| {
            positions(&[held.clone(), sold_out.clone()], &[a.clone(), b.clone()])[0].partly_priced()
        };
        assert!(!partly_priced(&sold_out));
        // The totals of the server count a cost whatever the quantity.
        sold_out.cost_basis = Some(eur("30"));
        assert!(partly_priced(&sold_out));
    }

    #[test]
    fn an_empty_part_says_nothing_about_the_price() {
        let (a, b) = (depot(1, eur("0")), depot(2, eur("0")));
        let held = holding(&a, "Apple", Some(1), "4", "50");
        let mut sold_out = holding(&b, "Apple", Some(1), "0", "0");
        (sold_out.price, sold_out.value, sold_out.value_base, sold_out.gain) = (None, None, None, None);
        let shown = |holdings: &[Holding]| -> Vec<Uuid> {
            let all = positions(holdings, &[a.clone(), b.clone()]);
            all[0].counting().iter().map(|h| h.account_id).collect()
        };
        assert_eq!(shown(&[sold_out.clone(), held.clone()]), [a.id]);
        assert_eq!(
            shown(&[held.clone(), holding(&b, "Apple", Some(1), "1", "5")]),
            [a.id, b.id]
        );
        assert_eq!(shown(std::slice::from_ref(&sold_out)), [b.id]);
    }

    #[test]
    fn amounts_too_large_to_add_up_have_no_sum() {
        let (a, b) = (depot(1, usd("0")), depot(2, usd("0")));
        let holdings = [&a, &b].map(|d| Holding {
            quantity: Decimal::MAX,
            value_base: Some(Money::new(Decimal::MAX, Currency::EUR)),
            ..holding(d, "Apple", Some(1), "1", "5")
        });
        let all = positions(&holdings, &[a, b]);
        assert_eq!(all[0].value, Some(usd("20")));
        assert_eq!(all[0].quantity, None);
        assert_eq!(all[0].value_base, None);
    }

    #[test]
    fn a_symbol_entered_twice_in_a_depot_counts_in_the_sum_of_several() {
        let (a, b) = (depot(1, eur("0")), depot(2, eur("0")));
        let holdings = [
            holding(&a, "Bitcoin", Some(2), "1", "5"),
            holding(&a, "Bitcoin", Some(2), "2", "5"),
            holding(&b, "Bitcoin", Some(2), "4", "5"),
            holding(&b, "Bitcoin", Some(2), "8", "5"),
        ];
        let all = positions(&holdings, &[a, b]);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].quantity, Some(dec("15")));
        assert_eq!(all[0].depot_count(), 2);
    }

    #[test]
    fn positions_are_sorted_by_name_also_when_a_symbol_is_in_one_depot_twice() {
        let a = depot(1, eur("0"));
        let holdings = [
            holding(&a, "Alpha", Some(1), "1", "5"),
            holding(&a, "Beta", Some(2), "1", "5"),
            holding(&a, "Zulu", Some(1), "1", "5"),
        ];
        let all = positions(&holdings, &[a]);
        let names: Vec<&str> = all.iter().map(|p| p.parts[0].name.as_str()).collect();
        assert_eq!(names, ["Alpha", "Beta", "Zulu"]);
    }

    #[test]
    fn a_part_without_a_price_counts_at_cost() {
        let (a, b) = (depot(1, eur("0")), depot(2, eur("0")));
        let mut unpriced = holding(&b, "Apple", Some(1), "4", "50");
        (unpriced.price, unpriced.value, unpriced.value_base, unpriced.gain) = (None, None, None, None);
        let priced = holding(&a, "Apple", Some(1), "10", "80");
        let all = positions(&[priced, unpriced.clone()], &[a, b.clone()]);
        assert_eq!(all[0].quantity, Some(dec("14")));
        assert_eq!(all[0].value, Some(eur("150")));
        assert_eq!(all[0].value_base, Some(eur("150")));
        assert_eq!(all[0].gain, Some(eur("20")));
        // The same percentage as in the totals of these depots.
        assert_eq!(all[0].invested, dec("130"));
        assert_eq!(all[0].market_value(), Some(eur("150")));
        assert!(all[0].partly_priced());

        let at_cost = positions(std::slice::from_ref(&unpriced), std::slice::from_ref(&b));
        assert_eq!(at_cost[0].value, Some(eur("50")));
        assert_eq!(at_cost[0].market_value(), None);
        assert!(!at_cost[0].partly_priced());

        unpriced.cost_basis = None;
        let alone = positions(&[unpriced], &[b]);
        assert_eq!(alone[0].value, None);
        assert_eq!(alone[0].gain, None);
    }

    #[test]
    fn only_a_stopgap_account_gives_way_to_the_first_depot() {
        let owner = Owner::new();
        owner.set();
        let giro = account(1, AccountKind::Checking, eur("0"));
        let safe = account(2, AccountKind::Other, eur("0"));
        let bank = depot(3, eur("0"));
        let before = [giro.clone(), safe.clone()];
        let after = [giro.clone(), safe.clone(), bank.clone()];
        let id = |a: &Account| a.id.to_string();
        let offer = |form: InlineForm, accounts: &[Account]| {
            let shown = Shown::of(&depots(accounts, &[]), &HashSet::new());
            draft_depots(form, accounts, &[], Signal::derive(move || shown.clone())).len()
        };
        let pick = |form: InlineForm, a: &Account| {
            form.field(0).set(id(a));
            account_picked(form);
        };

        let untouched = InlineForm::new();
        assert_eq!(offer(untouched, &before), 2);
        assert_eq!(untouched.field(0).get_untracked(), id(&giro));
        assert_eq!(offer(untouched, &after), 1);
        assert_eq!(untouched.field(0).get_untracked(), id(&bank));

        for picked in [&safe, &giro] {
            let form = InlineForm::new();
            offer(form, &before);
            pick(form, picked);
            assert_eq!(offer(form, &after), 2);
            assert_eq!(form.field(0).get_untracked(), id(picked));
        }
    }

    #[test]
    fn a_draft_asks_again_when_its_picked_account_is_gone() {
        let owner = Owner::new();
        owner.set();
        let (a, b) = (depot(1, eur("0")), depot(2, eur("0")));
        let form = InlineForm::new();
        let offer = |accounts: &[Account]| {
            let shown = Shown::of(&depots(accounts, &[]), &HashSet::new());
            draft_depots(form, accounts, &[], Signal::derive(move || shown.clone()))
        };
        let both = [a.clone(), b.clone()];
        offer(&both);
        form.field(0).set(b.id.to_string());
        account_picked(form);

        for _reload in 0..2 {
            let options = offer(std::slice::from_ref(&a));
            let selected = form.field(0).get_untracked();
            assert_eq!(options.len(), 2);
            assert_eq!(options[0].0, selected);
            assert!(Uuid::parse_str(&selected).is_err());
            assert!(form.error.get_untracked().is_some());
        }

        form.field(0).set(a.id.to_string());
        account_picked(form);
        assert!(form.error.get_untracked().is_none());
        assert_eq!(offer(std::slice::from_ref(&a)).len(), 1);
        assert_eq!(form.field(0).get_untracked(), a.id.to_string());
    }

    #[test]
    fn a_draft_asks_again_when_its_suggested_account_is_archived() {
        let owner = Owner::new();
        owner.set();
        let offer = |form: InlineForm, accounts: &[Account]| {
            let shown = Shown::of(&depots(accounts, &[]), &HashSet::new());
            draft_depots(form, accounts, &[], Signal::derive(move || shown.clone()));
            form.field(0).get_untracked()
        };
        let archived = |a: &Account| Account {
            archived: true,
            ..a.clone()
        };
        let (a, b) = (depot(1, eur("0")), depot(2, eur("0")));
        let (giro, safe) = (
            account(3, AccountKind::Checking, eur("0")),
            account(4, AccountKind::Other, eur("0")),
        );
        for (first, before, after) in [
            (&a, vec![a.clone(), b.clone()], vec![archived(&a), b.clone()]),
            (&a, vec![a.clone(), b.clone()], vec![b.clone()]),
            (
                &giro,
                vec![giro.clone(), safe.clone()],
                vec![archived(&giro), safe.clone()],
            ),
            (&giro, vec![giro.clone()], vec![archived(&giro), b.clone()]),
        ] {
            let form = InlineForm::new();
            assert_eq!(offer(form, &before), first.id.to_string());
            for _reload in 0..2 {
                assert_eq!(offer(form, &after), GONE);
                assert!(form.error.get_untracked().is_some());
            }
        }
    }

    #[test]
    fn a_draft_stays_with_a_suggested_depot_that_became_another_account() {
        let owner = Owner::new();
        owner.set();
        let (a, b) = (depot(1, eur("0")), depot(2, eur("0")));
        let giro = Account {
            kind: AccountKind::Checking,
            ..a.clone()
        };
        let form = InlineForm::new();
        for accounts in [[a.clone(), b.clone()], [giro, b]] {
            let shown = Shown::of(&depots(&accounts, &[]), &HashSet::new());
            draft_depots(form, &accounts, &[], Signal::derive(move || shown.clone()));
            assert_eq!(form.field(0).get_untracked(), a.id.to_string());
        }
    }

    #[test]
    fn a_draft_that_outlived_the_first_depot_stays_where_it_is() {
        let owner = Owner::new();
        owner.set();
        let (giro, bank) = (account(1, AccountKind::Checking, eur("0")), depot(2, eur("0")));
        let both = [giro.clone(), bank];
        let gold = [holding(&giro, "Gold", Some(1), "1", "5")];
        let form = InlineForm::new();
        for (accounts, holdings) in [(&both[..1], &gold[..]), (&both, &gold), (&both, &[])] {
            let shown = Shown::of(&depots(accounts, holdings), &HashSet::new());
            draft_depots(form, accounts, holdings, Signal::derive(move || shown.clone()));
            assert_eq!(form.field(0).get_untracked(), giro.id.to_string());
        }
    }

    #[test]
    fn a_stopgap_account_gives_way_to_nothing_but_the_first_depot() {
        let owner = Owner::new();
        owner.set();
        let (giro, wallet, bank) = (
            account(1, AccountKind::Checking, eur("0")),
            account(2, AccountKind::Other, eur("0")),
            depot(3, eur("0")),
        );
        let all = [giro.clone(), wallet.clone(), bank.clone()];
        let bitcoin = [holding(&wallet, "Bitcoin", Some(1), "1", "5")];
        for hidden in [HashSet::new(), HashSet::from([bank.id])] {
            let form = InlineForm::new();
            let offer = |accounts: &[Account], holdings: &[Holding]| {
                let shown = Shown::of(&depots(accounts, holdings), &hidden);
                draft_depots(form, accounts, holdings, Signal::derive(move || shown.clone()));
                form.field(0).get_untracked()
            };
            assert_eq!(offer(&all[..2], &[]), giro.id.to_string());
            assert_eq!(offer(&all, &bitcoin), bank.id.to_string());
        }
    }

    #[test]
    fn a_plan_draft_forgets_a_position_that_is_gone() {
        let owner = Owner::new();
        owner.set();
        let (a, b) = (depot(1, eur("0")), depot(2, eur("0")));
        let gold = holding(&a, "Gold", Some(1), "1", "5");
        let draft = |account: &str, position: Option<&Holding>| {
            let form = InlineForm::new();
            form.field(0).set(account.to_owned());
            form.field(1)
                .set(position.map(|h| h.id.to_string()).unwrap_or_default());
            form.field(2).set("Name".into());
            keep_position(form, std::slice::from_ref(&gold));
            (
                form.field(1).get_untracked(),
                form.field(2).get_untracked(),
                form.error.get_untracked().is_some(),
            )
        };
        let (at_a, at_b) = (a.id.to_string(), b.id.to_string());
        let gone = holding(&a, "Silber", Some(2), "1", "5");
        assert_eq!(
            draft(&at_a, Some(&gold)),
            (gold.id.to_string(), "Name".into(), false)
        );
        assert_eq!(draft(&at_a, None), (String::new(), "Name".into(), false));
        assert_eq!(draft(&at_a, Some(&gone)), (String::new(), String::new(), true));
        assert_eq!(draft(&at_b, Some(&gold)), (String::new(), String::new(), true));
        // The missing depot has a message of its own.
        assert_eq!(draft(GONE, Some(&gold)), (String::new(), String::new(), false));
    }

    #[test]
    fn the_choice_of_depots_leaves_other_portfolios_alone() {
        let owner = Owner::new();
        owner.set();
        let all = [depot(1, eur("1")), depot(2, eur("2")), depot(3, eur("3"))];
        let elsewhere = Uuid::from_u128(9);
        let view = DepotView {
            hidden: RwSignal::new(HashSet::from([elsewhere])),
            unfolded: RwSignal::new(HashSet::new()),
            revealed: RwSignal::new(None),
        };
        let shown = || ids(&view.shown(&all).depots);
        view.toggle(all[0].id);
        assert_eq!(shown(), [2, 3]);
        view.show_only(all[0].id, &all);
        assert_eq!(shown(), [1]);
        view.show(all[2].id);
        assert_eq!(shown(), [1, 3]);

        let holdings = [
            holding(&all[0], "Apple", Some(1), "1", "5"),
            holding(&all[1], "Apple", Some(1), "1", "5"),
        ];
        view.show_only(all[2].id, &all);
        let apple = &positions(&holdings, &all)[0];
        view.reveal(apple);
        assert_eq!(shown(), [1, 2, 3]);
        let key = ("SYMBOL:1".to_owned(), Currency::EUR);
        assert_eq!(view.unfolded.get_untracked(), HashSet::from([key.clone()]));
        assert!(!view.take_revealed(&("SYMBOL:1".into(), Currency::USD)));
        assert!(view.take_revealed(&key));
        assert!(!view.take_revealed(&key));
        view.reveal(apple);
        view.forget_revealed();
        assert!(!view.take_revealed(&key));

        view.show_only(all[2].id, &all);
        view.show_all(&all);
        assert_eq!(view.hidden.get_untracked(), HashSet::from([elsewhere]));
    }
}
