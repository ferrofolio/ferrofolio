//! Savings goals (Sparziele): how far each one is, its editor, and how the
//! goals share one account.

use crate::t;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use ferrofolio_types::portfolio::{
    Account, CreateSavingsGoal, GoalWeight, GoalWeighting, SavingsGoal, SavingsGoalSummary, Summary,
    UpdateSavingsGoal,
};
use ferrofolio_types::savings::{LOWEST_PRIORITY, free, percentages, progress, rebalance};
use ferrofolio_types::{Currency, Money, WeightingMode};
use leptos::ev::{Event, KeyboardEvent, PointerEvent};
use leptos::prelude::*;
use leptos::task::spawn_local;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use uuid::Uuid;
use wasm_bindgen::JsCast;

use super::banking::sleep;
use super::detail::segmented_with;
use crate::format::{
    example, parse_amount, percent as percent_text, short_amount, short_money, short_totals, symbol,
};
use crate::problem::Problem;
use crate::ui::{
    AmountInput, Button, ButtonVariant, Card, CardContent, CardHeader, CardTitle, ErrorAlert, Field, Input,
    Label, Select, Separator,
};
use crate::{api, offline};

/// Between two tries to reach the server.
const RETRY_MS: i32 = 5000;

/// The goals on an account, with all that their shares depend on.
type Sharing = Vec<(Uuid, u8, Money)>;

#[derive(Clone)]
enum Write {
    Create(SavingsGoal),
    /// Of a goal, with the accounts it had until then.
    Goal(Uuid, UpdateSavingsGoal, Vec<Uuid>),
    Delete(Uuid),
    /// Of an account, with the goals it was made for.
    Weighting(Uuid, GoalWeighting, Sharing),
}

/// What to do with the oldest change.
enum Next {
    Send(Write),
    /// The server has it already.
    Saved,
    /// Someone else has changed the same.
    Dropped,
}

/// What the server has after a write.
enum Saved {
    Goal(SavingsGoal),
    Account(Account),
    Nothing,
}

impl Write {
    fn between(old: SavingsGoal, new: SavingsGoal) -> Option<Self> {
        let change = UpdateSavingsGoal {
            name: (old.name != new.name).then(|| new.name.clone()),
            priority: (old.priority != new.priority).then_some(new.priority),
            target: (old.target != new.target).then_some(new.target),
            account_ids: (old.account_ids != new.account_ids).then(|| new.account_ids.clone()),
        };
        (old != new).then_some(Write::Goal(new.id, change, old.account_ids))
    }

    async fn send(self, pid: Uuid) -> Result<Saved, api::Error> {
        let base = format!("/api/v1/portfolios/{pid}");
        Ok(match self {
            // Sent again with the same id, it is not created twice.
            Write::Create(goal) => {
                let new = CreateSavingsGoal {
                    id: Some(goal.id),
                    name: goal.name,
                    priority: goal.priority,
                    target: goal.target,
                    account_ids: goal.account_ids,
                };
                Saved::Goal(api::post(&format!("{base}/savings-goals"), &new).await?)
            }
            Write::Goal(id, change, _) => {
                Saved::Goal(api::patch(&format!("{base}/savings-goals/{id}"), &change).await?)
            }
            Write::Delete(id) => {
                api::delete(&format!("{base}/savings-goals/{id}")).await?;
                Saved::Nothing
            }
            Write::Weighting(id, weighting, _) => {
                Saved::Account(api::put(&format!("{base}/accounts/{id}/goal-weighting"), &weighting).await?)
            }
        })
    }
}

#[derive(Clone, Default, PartialEq)]
struct State {
    accounts: Vec<Account>,
    goals: Vec<SavingsGoal>,
}

/// The order of an account's weights means nothing, so they are kept in one
/// that can be compared.
fn sorted(mut account: Account) -> Account {
    account.goal_weighting.weights.sort_by_key(|w| w.goal_id);
    account
}

impl State {
    fn sharing(&self, account_id: Uuid) -> Sharing {
        self.goals
            .iter()
            .filter(|g| g.account_ids.contains(&account_id))
            .map(|g| (g.id, g.priority, g.target))
            .collect()
    }

    /// Whether a write still means what the user saw. New accounts replace all
    /// the goal had, so these must be the same. A weighting replaces all
    /// weights of an account, so it must find the goals it was made for; only
    /// one without a weight may have joined them.
    fn fits(&self, write: &Write) -> bool {
        match write {
            Write::Goal(id, change, had) => {
                let goal = self.goals.iter().find(|g| g.id == *id);
                goal.is_some_and(|g| change.account_ids.is_none() || g.account_ids == *had)
            }
            Write::Create(_) | Write::Delete(_) => true,
            Write::Weighting(account_id, _, goals) => {
                let account = self.accounts.iter().find(|a| a.id == *account_id);
                let weighted = |goal| account.is_some_and(|a| a.goal_weighting.weight(goal).is_some());
                let now = self.sharing(*account_id);
                goals.iter().all(|g| now.contains(g))
                    && now.iter().all(|g| goals.contains(g) || !weighted(g.0))
            }
        }
    }

    /// Whether the server has what it should after a write. If not, someone
    /// else has changed the same.
    fn agrees(&self, saved: &Saved) -> bool {
        match saved {
            Saved::Goal(goal) => self.goals.contains(goal),
            Saved::Account(account) => self.accounts.contains(&sorted(account.clone())),
            Saved::Nothing => true,
        }
    }

    /// Whether the server has a write already, though its answer got lost.
    fn has(&self, write: &Write) -> bool {
        let known = match write {
            Write::Goal(id, ..) => self.goals.iter().any(|g| g.id == *id),
            Write::Weighting(id, ..) => self.accounts.iter().any(|a| a.id == *id),
            Write::Create(_) | Write::Delete(_) => true,
        };
        let mut done = self.clone();
        done.apply(write);
        known && done == *self
    }

    /// Whether what a write changes is not the same as in an older state.
    fn differs(&self, old: &State, write: &Write) -> bool {
        match write {
            Write::Goal(id, change, _) => {
                let find = |state: &State| state.goals.iter().find(|g| g.id == *id).cloned();
                find(self).zip(find(old)).is_some_and(|(now, old)| {
                    change.name.is_some() && now.name != old.name
                        || change.priority.is_some() && now.priority != old.priority
                        || change.target.is_some() && now.target != old.target
                        || change.account_ids.is_some() && now.account_ids != old.account_ids
                })
            }
            Write::Create(_) | Write::Delete(_) => false,
            Write::Weighting(id, ..) => {
                let find = |state: &State| {
                    let account = state.accounts.iter().find(|a| a.id == *id);
                    account.map(|a| a.goal_weighting.clone())
                };
                find(self) != find(old)
            }
        }
    }

    /// Does what the server does with a write.
    fn apply(&mut self, write: &Write) {
        match write {
            Write::Create(goal) => {
                if self.goals.iter().all(|g| g.id != goal.id) {
                    self.goals.push(goal.clone());
                }
            }
            Write::Goal(id, change, _) => {
                let Some(goal) = self.goals.iter_mut().find(|g| g.id == *id) else {
                    return;
                };
                let change = change.clone();
                goal.name = change.name.unwrap_or_else(|| goal.name.clone());
                goal.priority = change.priority.unwrap_or(goal.priority);
                goal.target = change.target.unwrap_or(goal.target);
                if let Some(account_ids) = change.account_ids {
                    goal.account_ids = account_ids;
                    let linked = goal.account_ids.clone();
                    self.forget_weights(*id, &linked);
                }
            }
            Write::Delete(id) => {
                self.goals.retain(|g| g.id != *id);
                self.forget_weights(*id, &[]);
            }
            Write::Weighting(id, weighting, _) => self.set_weighting(*id, weighting),
        }
    }

    fn set_weighting(&mut self, account_id: Uuid, weighting: &GoalWeighting) {
        if let Some(account) = self.accounts.iter_mut().find(|a| a.id == account_id) {
            account.goal_weighting = weighting.clone();
            *account = sorted(account.clone());
        }
    }

    /// A goal's weight goes with its link to an account.
    fn forget_weights(&mut self, goal: Uuid, linked: &[Uuid]) {
        for account in self.accounts.iter_mut().filter(|a| !linked.contains(&a.id)) {
            account.goal_weighting.weights.retain(|w| w.goal_id != goal);
        }
    }
}

/// What the server has, and the changes it does not have yet, oldest first.
#[derive(Default)]
struct Sync {
    stored: State,
    /// `stored` is not what the server has, and was not read again yet.
    stale: bool,
    /// Each with what the server had when the user made it.
    waiting: VecDeque<(Write, State)>,
    /// The first waiting change may be on its way.
    sending: bool,
    /// The change that failed last and why, until the goals are read again.
    failed: Option<(Write, Problem)>,
    /// What the user was told about why changes wait.
    told: Option<(Uuid, Problem)>,
    /// A weighting still being dragged.
    preview: Option<(Uuid, GoalWeighting)>,
}

impl Sync {
    fn shown(&self) -> State {
        let mut state = self.stored.clone();
        self.waiting.iter().for_each(|(w, _)| state.apply(w));
        if let Some((account_id, weighting)) = &self.preview {
            state.set_weighting(*account_id, weighting);
        }
        state
    }

    fn push(&mut self, write: Write) {
        // A key held on a slider makes many weightings; only the last matters.
        let unsent = self.waiting.len() > usize::from(self.sending);
        let mut before = None;
        if let (Write::Weighting(new, ..), Some((Write::Weighting(last, ..), _))) =
            (&write, self.waiting.back())
            && unsent
            && new == last
        {
            before = self.waiting.pop_back().map(|(_, before)| before);
        }
        let before = before.unwrap_or_else(|| self.stored.clone());
        self.waiting.push_back((write, before));
    }

    /// Decides about the oldest change, now that `stored` is up to date.
    fn next(&mut self) -> Option<Next> {
        let (write, before) = self.waiting.front()?;
        if self.stored.has(write) {
            self.settle(true);
            return Some(Next::Saved);
        }
        if self.stored.differs(before, write) || !self.stored.fits(write) {
            self.settle(false);
            return Some(Next::Dropped);
        }
        Some(Next::Send(write.clone()))
    }

    /// Takes over what the server has. If that drops changes because an earlier
    /// one failed, the answer is why that one did.
    fn store(&mut self, stored: State) -> Option<Problem> {
        self.stored = stored;
        self.stale = false;
        let (failed, reason) = self.failed.take()?;
        let before = self.waiting.len();
        self.drop_followers(&failed);
        (self.waiting.len() < before).then_some(reason)
    }

    /// Shows what this device kept. Whether a change was saved is only decided
    /// on what the server has now.
    fn store_kept(&mut self, stored: State) {
        if self.waiting.is_empty() {
            self.stored = stored;
        }
        self.stale = true;
    }

    /// Drops the changes that only made sense after one that failed.
    fn drop_followers(&mut self, failed: &Write) {
        let mut without = self.stored.clone();
        let mut with = self.stored.clone();
        with.apply(failed);
        self.waiting.retain(|(write, _)| {
            let keep = without.fits(write) || !with.fits(write);
            if keep {
                without.apply(write);
            }
            with.apply(write);
            keep
        });
    }

    /// Takes in the answer to the oldest change.
    fn settle(&mut self, accepted: bool) {
        if let Some((write, _)) = self.waiting.pop_front()
            && accepted
        {
            self.stored.apply(&write);
            self.waiting
                .iter_mut()
                .for_each(|(_, before)| before.apply(&write));
        }
    }

    /// Undoes the oldest change. If that was a new goal, the answer is the goal
    /// with all the user has changed since.
    fn refuse(&mut self, reason: Problem) -> Option<SavingsGoal> {
        let shown = self.shown();
        let (write, _) = self.waiting.pop_front()?;
        let mut goal = None;
        if let Write::Create(new) = &write {
            goal = shown.goals.into_iter().find(|g| g.id == new.id);
            self.waiting.retain(|(write, _)| match write {
                Write::Goal(id, ..) | Write::Delete(id) => *id != new.id,
                Write::Weighting(_, _, goals) => goals.iter().all(|g| g.0 != new.id),
                Write::Create(_) => true,
            });
        }
        self.failed = Some((write, reason));
        self.stale = true;
        goal
    }
}

/// The savings of each portfolio opened so far. Kept above the pages, so a
/// change still on its way is known to the next page as well.
#[derive(Clone)]
pub struct SavingsStores {
    owner: Owner,
    open: StoredValue<HashMap<Uuid, Savings>>,
    /// Why the last change was not saved, and in which portfolio.
    pub error: RwSignal<Option<(Uuid, Problem)>>,
}

impl SavingsStores {
    pub fn new() -> Self {
        Self {
            owner: Owner::new(),
            open: StoredValue::new(HashMap::new()),
            error: RwSignal::new(None),
        }
    }

    /// Whether the server may not have everything yet.
    pub fn unsaved(&self) -> bool {
        self.open.with_value(|l| {
            l.values()
                .any(|s| s.sync.with_value(|sync| !sync.borrow().waiting.is_empty()))
        })
    }
}

/// The accounts and goals of a portfolio. A change shows at once, since the
/// split is worked out here with the server's own code, and is then saved.
#[derive(Clone, Copy)]
pub struct Savings {
    pid: Uuid,
    accounts: RwSignal<Vec<Account>>,
    goals: RwSignal<Vec<SavingsGoal>>,
    progress: Memo<Vec<SavingsGoalSummary>>,
    sync: StoredValue<Rc<RefCell<Sync>>, LocalStorage>,
    /// Goes up whenever what a page is still loading may be out of date.
    answered: RwSignal<u32>,
    /// New goals the server refused and why, to be corrected.
    refused: RwSignal<Vec<(SavingsGoal, Problem)>>,
    error: RwSignal<Option<(Uuid, Problem)>>,
}

impl Savings {
    pub fn of(pid: Uuid) -> Self {
        let SavingsStores { owner, open, error } = expect_context();
        let known = open.with_value(|l| l.get(&pid).copied());
        known.unwrap_or_else(|| {
            let new = owner.with(|| Self::new(pid, error));
            open.update_value(|l| {
                l.insert(pid, new);
            });
            new
        })
    }

    fn new(pid: Uuid, error: RwSignal<Option<(Uuid, Problem)>>) -> Self {
        let accounts = RwSignal::new(Vec::new());
        let goals = RwSignal::new(Vec::new());
        Self {
            pid,
            accounts,
            goals,
            progress: Memo::new(move |_| accounts.with(|a| goals.with(|g| progress(a, g)))),
            sync: StoredValue::new_local(Rc::default()),
            answered: RwSignal::new(0),
            refused: RwSignal::new(Vec::new()),
            error,
        }
    }

    fn count_answer(self) {
        let _ = self.answered.try_update(|n| *n += 1);
    }

    /// Runs `load` again if a change was saved in the meantime, since what it
    /// read may be older than the change.
    pub async fn latest<T>(self, load: impl AsyncFn() -> T) -> T {
        loop {
            let before = self.answered.try_get_untracked();
            let data = load().await;
            let now = self.answered.try_get_untracked();
            if now == before || now.is_none() {
                return data;
            }
        }
    }

    /// Takes over what the server has. Changes on their way stay visible.
    pub fn replace(self, summary: Summary) {
        self.take(summary, offline::is_shown());
    }

    fn take(self, summary: Summary, kept: bool) {
        if let Some(sync) = self.sync.try_get_value() {
            let stored = State {
                accounts: summary.accounts.into_iter().map(sorted).collect(),
                goals: summary.savings_goals.into_iter().map(|s| s.goal).collect(),
            };
            let dropped = if kept {
                sync.borrow_mut().store_kept(stored);
                None
            } else {
                sync.borrow_mut().store(stored)
            };
            self.show(&sync.borrow());
            if let Some(reason) = dropped {
                let _ = self.error.try_set(Some((self.pid, reason)));
            }
        }
    }

    fn show(self, sync: &Sync) {
        let State { accounts, goals } = sync.shown();
        let _ = self.accounts.try_set(accounts);
        let _ = self.goals.try_set(goals);
    }

    fn goal(&self, id: Uuid) -> Option<SavingsGoal> {
        self.goals.with(|l| l.iter().find(|g| g.id == id).cloned())
    }

    fn account(&self, id: Uuid) -> Option<Account> {
        self.accounts.with(|l| l.iter().find(|a| a.id == id).cloned())
    }

    fn summary(&self, id: Uuid) -> Option<SavingsGoalSummary> {
        self.progress
            .with(|l| l.iter().find(|s| s.goal.id == id).cloned())
    }

    /// The reason why changes wait stays.
    fn clear_error(self) {
        if !self.sync.get_value().borrow().stale {
            self.error.set(None);
        }
    }

    fn save(self, write: Write) {
        self.clear_error();
        let sync = self.sync.get_value();
        sync.borrow_mut().push(write);
        self.show(&sync.borrow());
        self.send_waiting();
    }

    /// Sends changes one after the other, so quick changes to the same goal
    /// arrive in order.
    fn send_waiting(self) {
        let Some(sync) = self.sync.try_get_value() else {
            return;
        };
        if std::mem::replace(&mut sync.borrow_mut().sending, true) {
            return;
        }
        spawn_local(async move {
            let mut again = false;
            while self.recover(&sync).await {
                let next = sync.borrow_mut().next();
                let write = match next {
                    None => break,
                    Some(Next::Send(write)) => write,
                    Some(done) => {
                        self.count_answer();
                        self.show(&sync.borrow());
                        if matches!(done, Next::Dropped) {
                            let _ = self.error.try_set(Some((
                                self.pid,
                                t!("The savings goals have changed in the meantime. Please try again.")
                                    .into(),
                            )));
                        }
                        again = false;
                        continue;
                    }
                };
                let result = write.send(self.pid).await;
                self.count_answer();
                match result {
                    // Stays the first one, and may have been saved all the same.
                    Err(e) if e.is_unanswered() => {
                        sync.borrow_mut().stale = true;
                        if again {
                            self.pause(&sync, e).await;
                        }
                        again = true;
                        continue;
                    }
                    Ok(saved) => {
                        sync.borrow_mut().settle(true);
                        let agrees = sync.borrow().stored.agrees(&saved);
                        sync.borrow_mut().stale |= !agrees;
                    }
                    Err(e) => {
                        let reason = Problem::from(e);
                        let to_correct = sync.borrow_mut().refuse(reason.clone());
                        self.show(&sync.borrow());
                        let _ = self.error.try_set(Some((self.pid, reason.clone())));
                        if let Some(goal) = to_correct {
                            let _ = self.refused.try_update(|l| l.push((goal, reason)));
                        }
                    }
                }
                again = false;
            }
            let told = sync.borrow_mut().told.take();
            if told.is_some() && self.error.try_get_untracked() == Some(told) {
                let _ = self.error.try_set(None);
            }
            sync.borrow_mut().sending = false;
        });
    }

    /// After a change failed, or someone else changed the same, waits until the
    /// goals could be read again. False if nothing can be saved any more.
    async fn recover(self, sync: &RefCell<Sync>) -> bool {
        loop {
            // The next login must not send what is left.
            if self.signed_out() {
                return false;
            }
            if !sync.borrow().stale {
                return true;
            }
            let Err(e) = self.refresh().await else { continue };
            if e.is_out_of_reach() {
                sync.borrow_mut().waiting.clear();
                sync.borrow_mut().failed = None;
                self.show(&sync.borrow());
                let _ = self.error.try_set(Some((self.pid, e.into())));
                return false;
            }
            self.pause(sync, e).await;
        }
    }

    /// Waits before the next try. Says why, unless something else is shown.
    async fn pause(self, sync: &RefCell<Sync>, e: api::Error) {
        let waiting = !sync.borrow().waiting.is_empty();
        if waiting && self.error.try_get_untracked().flatten().is_none() {
            let told = Some((self.pid, Problem::from(e)));
            sync.borrow_mut().told = told.clone();
            let _ = self.error.try_set(told);
        }
        sleep(RETRY_MS).await;
    }

    fn signed_out(self) -> bool {
        self.sync.try_get_value().is_none()
    }

    /// Reads what the server has, once.
    async fn refresh(self) -> Result<(), api::Error> {
        let uri = format!("/api/v1/portfolios/{}/summary", self.pid);
        self.take(self.latest(async || api::get_live(&uri).await).await?, false);
        Ok(())
    }

    fn change_goal(self, goal: SavingsGoal) {
        let old = untrack(|| self.goal(goal.id));
        if let Some(write) = old.and_then(|old| Write::between(old, goal)) {
            self.save(write);
        }
    }

    fn delete_goal(self, id: Uuid) {
        self.save(Write::Delete(id));
    }

    fn weighting(&self, account_id: Uuid) -> Option<GoalWeighting> {
        untrack(|| self.account(account_id)).map(|a| a.goal_weighting)
    }

    /// Shows a weighting without saving it yet, or ends that.
    fn preview_weighting(self, preview: Option<(Uuid, GoalWeighting)>) {
        if let Some(sync) = self.sync.try_get_value() {
            sync.borrow_mut().preview = preview;
            self.show(&sync.borrow());
        }
    }

    fn save_weighting(self, account_id: Uuid, weighting: GoalWeighting) {
        self.preview_weighting(None);
        if self.weighting(account_id).is_some_and(|w| w != weighting) {
            let goals = self.sync.get_value().borrow().shown().sharing(account_id);
            self.save(Write::Weighting(account_id, weighting, goals));
        }
    }

    /// Whether any goal has money.
    pub fn is_planned(&self) -> bool {
        self.progress
            .with(|l| l.iter().any(|s| !s.saved.amount.is_zero()))
    }

    /// Cash that no goal uses, per currency.
    pub fn free_cash(&self) -> Vec<Money> {
        let mut totals: Vec<Money> = Vec::new();
        self.progress.with(|goals| {
            self.accounts.with(|accounts| {
                for a in accounts.iter().filter(|a| !a.archived && a.kind.is_cash()) {
                    let amount = free(a, goals);
                    match totals.iter_mut().find(|t| t.currency == a.currency) {
                        Some(total) => total.amount += amount,
                        None => totals.push(Money::new(amount, a.currency)),
                    }
                }
            });
        });
        totals
    }

    /// Goals that draw on an account, by priority.
    fn levels(&self, account_id: Uuid) -> Vec<(u8, Vec<Uuid>)> {
        let mut levels: Vec<(u8, Vec<Uuid>)> = Vec::new();
        self.goals.with(|goals| {
            for priority in 1..=LOWEST_PRIORITY {
                let ids: Vec<Uuid> = goals
                    .iter()
                    .filter(|g| g.priority == priority && g.account_ids.contains(&account_id))
                    .map(|g| g.id)
                    .collect();
                if !ids.is_empty() {
                    levels.push((priority, ids));
                }
            }
        });
        levels
    }

    /// How some goals share an account, in percent.
    fn shares(&self, account: &Account, mode: WeightingMode, ids: &[Uuid]) -> Vec<u8> {
        let inputs: Vec<_> = ids
            .iter()
            .filter_map(|id| self.goal(*id))
            .map(|g| (g.target.amount, account.goal_weighting.weight(g.id)))
            .collect();
        percentages(mode, &inputs)
    }
}

fn percent(part: Decimal, whole: Decimal) -> f64 {
    let share = part.checked_div(whole).unwrap_or_default() * Decimal::ONE_HUNDRED;
    share.to_f64().unwrap_or(0.0).clamp(0.0, 100.0)
}

/// A part of a bar. Money that is not used is drawn like an empty track.
#[derive(Clone, PartialEq)]
struct Part {
    share: f64,
    used: bool,
    /// Name and amount, shown while the part is pointed at.
    about: Option<(String, String)>,
}

/// The part to show next when an arrow key is pressed.
fn step(parts: &[Part], from: Option<usize>, forward: bool) -> Option<usize> {
    let shown = |i: &usize| parts[*i].about.is_some();
    let last = parts.len();
    if forward {
        (from.map_or(0, |i| i + 1)..last).find(shown).or(from)
    } else {
        (0..from.unwrap_or(last)).rev().find(shown).or(from)
    }
}

/// Parts of a whole side by side. What a part stands for shows on hover, on a
/// tap or with the arrow keys.
#[component]
fn StackedBar(parts: Vec<Part>, #[prop(optional)] large: bool, label: String) -> impl IntoView {
    let active = RwSignal::new(None::<usize>);
    // Thin bars get a taller area to point at than what is drawn.
    let (area, bar) = if large {
        ("-my-1 h-6", "h-4")
    } else {
        ("-my-2 h-6", "h-2")
    };
    let segments = parts
        .iter()
        .enumerate()
        .map(|(i, part)| {
            let shown = part.about.is_some();
            let color = if part.used { "bg-primary" } else { "bg-primary/20" };
            let used = part.used;
            let faded = move || used && active.get().is_some_and(|a| a != i);
            view! {
                <span
                    class="group flex min-w-1 basis-0 items-center"
                    style=format!("flex-grow: {}", part.share)
                    on:pointerenter=move |_| active.set(shown.then_some(i))
                >
                    <span class=format!("w-full transition-opacity group-first:rounded-l-full group-last:rounded-r-full {color} {bar}") class=("opacity-40", faded)></span>
                </span>
            }
        })
        .collect_view();
    let reachable = parts.iter().any(|p| p.about.is_some()).then_some("0");
    let parts = StoredValue::new(parts);
    let tooltip = move || {
        let i = active.get()?;
        let (center, (name, amount)) = parts.with_value(|parts| {
            let before: f64 = parts[..i].iter().map(|p| p.share).sum();
            Some((before + parts[i].share / 2.0, parts[i].about.clone()?))
        })?;
        // Shifted by its own width as far as it is along the bar, it never
        // sticks out at either end.
        let style = format!("left: {center:.2}%; transform: translateX(-{center:.2}%)");
        Some(view! {
            <div
                class="bg-popover text-popover-foreground pointer-events-none absolute bottom-full z-10 w-max max-w-full rounded-md border px-2 py-1 text-xs shadow-md"
                style=style
            >
                <div class="text-muted-foreground break-words">{name}</div>
                <div class="font-medium tabular-nums">{amount}</div>
            </div>
        })
    };
    let on_key = move |ev: KeyboardEvent| {
        if ev.alt_key() || ev.ctrl_key() || ev.meta_key() || ev.shift_key() {
            return;
        }
        let next = match ev.key().as_str() {
            "ArrowRight" => parts.with_value(|p| step(p, active.get_untracked(), true)),
            "ArrowLeft" => parts.with_value(|p| step(p, active.get_untracked(), false)),
            "Escape" => None,
            _ => return,
        };
        ev.prevent_default();
        active.set(next);
    };
    view! {
        <div
            class=format!("focus-visible:ring-ring/50 relative rounded-md outline-none focus-visible:ring-[3px] {area}")
            tabindex=reachable
            role="img"
            aria-label=label
            // A tap keeps the part shown until something else gets the focus.
            on:pointerleave=move |ev| {
                if ev.pointer_type() != "touch" {
                    active.set(None);
                }
            }
            on:pointercancel=move |_| active.set(None)
            on:blur=move |_| active.set(None)
            on:keydown=on_key
        >
            <div class="flex h-full gap-0.5">{segments}</div>
            {tooltip}
        </div>
    }
}

/// How far a goal is, by the accounts that hold the money for it.
fn goal_bar(summary: &SavingsGoalSummary, accounts: &[Account]) -> impl IntoView + use<> {
    let target = summary.goal.target.amount;
    let mut parts: Vec<Part> = summary
        .accounts
        .iter()
        .map(|share| {
            let account = accounts.iter().find(|a| a.id == share.account_id);
            Part {
                share: percent(share.amount.amount, target),
                used: true,
                about: account.map(|a| (a.name.clone(), short_money(&share.amount))),
            }
        })
        .collect();
    let mut label = t!(
        "{percent} percent reached",
        percent = format!("{:.0}", percent(summary.saved.amount, target).floor())
    );
    for (name, amount) in parts.iter().filter_map(|p| p.about.as_ref()) {
        label += &format!(", {name} {amount}");
    }
    if summary.saved.amount < target || target.is_zero() {
        parts.push(Part {
            share: 100.0 - percent(summary.saved.amount, target),
            used: false,
            about: None,
        });
    }
    view! { <StackedBar parts label /> }
}

/// What is left to do for a goal.
pub fn goal_status(summary: &SavingsGoalSummary) -> String {
    if summary.goal.target.amount.is_zero() {
        t!("No target amount yet").into()
    } else if summary.goal.account_ids.is_empty() {
        t!("No account chosen yet").into()
    } else if summary.missing.amount.is_zero() {
        t!("✓ Goal reached").into()
    } else {
        t!("{amount} to go", amount = short_money(&summary.missing))
    }
}

/// A goal with its progress; `children` go next to the status line.
#[component]
fn GoalProgress(
    savings: Savings,
    summary: Signal<Option<SavingsGoalSummary>>,
    children: Children,
) -> impl IntoView {
    let details = move || {
        let s = summary.get()?;
        let target = (!s.goal.target.amount.is_zero())
            .then(|| t!(" of {target}", target = short_money(&s.goal.target)));
        Some(view! {
            <div class="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
                <span class="min-w-0 font-medium break-words">{s.goal.name.clone()}</span>
                <span class="ml-auto whitespace-nowrap tabular-nums">
                    <span class="text-lg font-semibold">{short_money(&s.saved)}</span>
                    <span class="text-muted-foreground">{target}</span>
                </span>
            </div>
            {savings.accounts.with(|accounts| goal_bar(&s, accounts))}
        })
    };
    view! {
        <div class="grid gap-2.5">
            {details}
            <div class="flex min-h-8 items-center justify-between gap-3">
                <span class="text-muted-foreground text-sm tabular-nums">
                    {move || summary.get().as_ref().map(goal_status)}
                </span>
                {children()}
            </div>
        </div>
    }
}

/// The Sparziele tab: every goal by priority, each with its editor.
#[component]
pub fn SavingsGoals(savings: Savings, base_currency: Currency, can_edit: bool) -> impl IntoView {
    let editing = RwSignal::new(None::<Uuid>);
    let adding = RwSignal::new(false);
    Effect::new(move |_| {
        if can_edit && !adding.get() && savings.refused.with(|l| !l.is_empty()) {
            adding.set(true);
            refocus([field_id("name", Uuid::nil())]);
        }
    });
    // One flat list, so a goal keeps its open editor when its priority changes.
    let sorted = Memo::new(move |_| {
        let mut list: Vec<(u8, Uuid)> = savings
            .goals
            .with(|l| l.iter().map(|g| (g.priority, g.id)).collect());
        list.sort_by_key(|(priority, _)| *priority);
        list
    });
    let heading = move |id: Uuid| {
        sorted.with(|l| {
            let at = l.iter().position(|(_, i)| *i == id)?;
            let priority = l[at].0;
            (at == 0 || l[at - 1].0 != priority).then_some(priority)
        })
    };
    let close = Callback::new(move |()| {
        if adding.try_set(false).is_none() {
            refocus([ADD_BUTTON.to_owned()]);
        }
    });
    // The next goal takes the place of a deleted one, also for the keyboard.
    let delete = move |id: Uuid| {
        let near = sorted.with_untracked(|l| {
            let at = l.iter().position(|(_, i)| *i == id)?;
            l.get(at + 1)
                .or_else(|| l.get(at.checked_sub(1)?))
                .map(|(_, i)| *i)
        });
        savings.delete_goal(id);
        refocus(
            near.map(|id| field_id("edit", id))
                .into_iter()
                .chain([ADD_BUTTON.to_owned()]),
        );
    };
    view! {
        <Card>
            <CardContent class="grid gap-7">
                <Show when=move || sorted.with(Vec::is_empty) && !adding.get()>
                    <p class="text-muted-foreground text-sm">{t!("No savings goals yet.")}</p>
                </Show>
                <For each=move || sorted.get() key=|(_, id)| *id let((_, id))>
                    <div class="grid gap-4">
                        {move || heading(id).map(priority_heading)}
                        <GoalProgress savings summary=Signal::derive(move || savings.summary(id))>
                            {can_edit.then(|| {
                                let open = move || editing.get() == Some(id);
                                let text = move || if open() { t!("Done") } else { t!("Edit") };
                                let name = move || savings.goal(id).map(|g| g.name).unwrap_or_default();
                                view! {
                                    <button
                                        type="button"
                                        id=field_id("edit", id)
                                        class="bg-background hover:bg-accent dark:bg-input/30 h-8 shrink-0 rounded-md border px-3 text-sm font-medium shadow-xs"
                                        aria-expanded=move || open().to_string()
                                        aria-label=move || format!("{}: {}", text(), name())
                                        on:click=move |_| editing.update(|e| *e = (*e != Some(id)).then_some(id))
                                    >
                                        {text}
                                    </button>
                                }
                            })}
                        </GoalProgress>
                        {move || (editing.get() == Some(id)).then(|| savings.goals.with_untracked(|l| {
                            l.iter().find(|g| g.id == id).cloned()
                        })).flatten().map(|goal| view! {
                            <EditGoal savings goal delete=Callback::new(move |()| delete(id)) />
                        })}
                    </div>
                </For>
                {move || adding.get().then(|| view! {
                    <AddGoal savings currency=base_currency close />
                })}
                <Separator />
                <div class="flex flex-wrap items-center justify-between gap-3">
                    <Show when=move || can_edit && !adding.get()>
                        <Button id=ADD_BUTTON variant=ButtonVariant::Outline on_click=Callback::new(move |_| {
                            editing.set(None);
                            adding.set(true);
                            focus_later([field_id("name", Uuid::nil())]);
                        })>
                            {t!("Add savings goal")}
                        </Button>
                    </Show>
                    <span class="ml-auto whitespace-nowrap tabular-nums">
                        <span class="text-muted-foreground">{t!("Unassigned ")}</span>
                        <span class="text-lg font-semibold">{move || short_totals(&savings.free_cash())}</span>
                    </span>
                </div>
            </CardContent>
        </Card>
    }
}

fn priority_heading(priority: u8) -> impl IntoView {
    view! {
        <h2 class="text-muted-foreground text-sm font-medium">{t!("Priority {priority}", priority)}</h2>
    }
}

#[component]
fn EditGoal(savings: Savings, goal: SavingsGoal, delete: Callback<()>) -> impl IntoView {
    let id = goal.id;
    let confirming = RwSignal::new(false);
    // Stays on the last state while a deleted goal's editor goes away.
    let current = Memo::new(move |last: Option<&SavingsGoal>| {
        savings
            .goal(id)
            .or_else(|| last.cloned())
            .unwrap_or_else(|| goal.clone())
    });
    let form = GoalForm::new(current.into());
    let confirm = move |_| {
        if confirming.get_untracked() {
            delete.run(());
        } else {
            confirming.set(true);
        }
    };
    view! {
        <GoalEditor
            savings
            form
            summary=Signal::derive(move || savings.summary(id))
            change=Callback::new(move |g| savings.change_goal(g))
            submit=Callback::new(|_| ())
        >
            // Changes save themselves, but without a submit button browsers
            // ignore Enter in a form with several fields.
            <button type="submit" hidden></button>
            <Button variant=ButtonVariant::Outline class="text-destructive" on_click=Callback::new(confirm)>
                {move || if confirming.get() { t!("Really delete?") } else { t!("Delete") }}
            </Button>
        </GoalEditor>
    }
}

/// A new goal. It previews what it would get before it is saved.
#[component]
fn AddGoal(savings: Savings, currency: Currency, close: Callback<()>) -> impl IntoView {
    let empty = SavingsGoal {
        id: Uuid::nil(),
        name: String::new(),
        priority: 2,
        target: Money::zero(currency),
        account_ids: Vec::new(),
    };
    let refused = savings
        .refused
        .try_update(|l| (!l.is_empty()).then(|| l.remove(0)))
        .flatten();
    let (goal, reason) = refused.unzip();
    let draft = RwSignal::new(goal.map_or(empty, |g| SavingsGoal { id: Uuid::nil(), ..g }));
    let form = GoalForm::new(draft.into());
    form.error.set(reason.clone());
    // The form says it now.
    if reason.is_some() && savings.error.get_untracked() == reason.map(|r| (savings.pid, r)) {
        savings.error.set(None);
    }
    let summary = Signal::derive(move || {
        let mut goals = savings.goals.get();
        goals.push(draft.get());
        savings.accounts.with(|a| progress(a, &goals)).pop()
    });
    let submit = move |_| {
        let goal = SavingsGoal {
            id: Uuid::new_v4(),
            ..draft.get_untracked()
        };
        savings.save(Write::Create(goal));
        close.run(());
    };
    view! {
        <GoalEditor
            savings
            form
            summary
            change=Callback::new(move |g| draft.set(g))
            submit=Callback::new(submit)
        >
            // Pressing the button must not leave the field first: a message that
            // appears then moves the button away, and the click misses it.
            <Button submit=true on:mousedown=|ev| ev.prevent_default()>{t!("Add")}</Button>
            <Button variant=ButtonVariant::Ghost on_click=Callback::new(move |_| close.run(()))>{t!("Cancel")}</Button>
        </GoalEditor>
    }
}

/// The currencies a goal can be in: its own first, then those of the accounts
/// it could use.
fn goal_currencies(accounts: &[Account], own: Currency) -> Vec<Currency> {
    let mut list = vec![own];
    for a in accounts.iter().filter(|a| !a.archived && a.kind.can_save()) {
        if !list.contains(&a.currency) {
            list.push(a.currency);
        }
    }
    list
}

fn target_amount(text: &str) -> Option<Decimal> {
    parse_amount(text)
        .map(|v| v.round_dp(2).normalize())
        .filter(|v| *v > Decimal::ZERO)
}

/// What is wrong with the text fields of a goal's editor.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct FieldErrors {
    name: bool,
    target: bool,
}

/// The text fields of a goal's editor, next to the goal they belong to.
#[derive(Clone, Copy)]
struct GoalForm {
    goal: Signal<SavingsGoal>,
    name: RwSignal<String>,
    target: RwSignal<String>,
    currency: RwSignal<String>,
    priority: RwSignal<String>,
    field_errors: RwSignal<FieldErrors>,
    /// What belongs to no field, such as a refused save.
    error: RwSignal<Option<Problem>>,
}

impl GoalForm {
    fn new(goal: Signal<SavingsGoal>) -> Self {
        let amount_text = |goal: &SavingsGoal| {
            let amount = goal.target.amount;
            if amount.is_zero() {
                String::new()
            } else {
                short_amount(amount)
            }
        };
        let start = goal.get_untracked();
        let form = Self {
            goal,
            name: RwSignal::new(start.name.clone()),
            target: RwSignal::new(amount_text(&start)),
            currency: RwSignal::new(start.target.currency.to_string()),
            priority: RwSignal::new(start.priority.to_string()),
            field_errors: RwSignal::default(),
            error: RwSignal::new(None),
        };
        // Only what has changed, so text being typed elsewhere stays.
        Effect::new(move |last: Option<SavingsGoal>| {
            let goal = goal.get();
            let last = last.as_ref().unwrap_or(&start);
            if last.name != goal.name {
                form.name.set(goal.name.clone());
            }
            if last.target.amount != goal.target.amount {
                form.target.set(amount_text(&goal));
            }
            if last.target.currency != goal.target.currency {
                form.currency.set(goal.target.currency.to_string());
            }
            if last.priority != goal.priority {
                form.priority.set(goal.priority.to_string());
            }
            goal
        });
        form
    }

    /// The goal in the currency just chosen, without accounts in the old one.
    fn in_other_currency(&self) -> Option<SavingsGoal> {
        let mut goal = self.goal.get_untracked();
        let currency = self.currency.get_untracked().parse().ok()?;
        (currency != goal.target.currency).then(|| {
            goal.target.currency = currency;
            goal.account_ids.clear();
            goal
        })
    }

    /// The goal with what the fields say. Until the form is submitted, an
    /// empty field is fine as long as the goal has nothing there either.
    fn read(&self, submitted: bool) -> Result<SavingsGoal, FieldErrors> {
        let mut goal = self.goal.get_untracked();
        let mut errors = FieldErrors::default();
        let name = self.name.get_untracked().trim().to_owned();
        if name.is_empty() && (submitted || !goal.name.is_empty()) {
            errors.name = true;
        }
        goal.name = name;
        let target = self.target.get_untracked();
        if submitted || !target.trim().is_empty() || !goal.target.amount.is_zero() {
            match target_amount(&target) {
                Some(amount) => goal.target.amount = amount,
                None => errors.target = true,
            }
        }
        if let Ok(priority) = self.priority.get_untracked().parse() {
            goal.priority = priority;
        }
        if errors == FieldErrors::default() {
            Ok(goal)
        } else {
            Err(errors)
        }
    }
}

#[component]
fn GoalEditor(
    savings: Savings,
    form: GoalForm,
    summary: Signal<Option<SavingsGoalSummary>>,
    /// Gets the goal after each finished change.
    change: Callback<SavingsGoal>,
    submit: Callback<()>,
    children: Children,
) -> impl IntoView {
    let id = form.goal.with_untracked(|g| g.id);
    let apply = move |submitted: bool| match form.read(submitted) {
        Ok(goal) => {
            form.error.set(None);
            let moves = form.goal.with_untracked(|g| g.priority != goal.priority);
            change.run(goal);
            if moves {
                focus_later([field_id("priority", id)]);
            }
            true
        }
        Err(e) => {
            form.error.set(None);
            // A mark from submitting stays until its own field is corrected.
            form.field_errors.update(|shown| {
                shown.name |= e.name;
                shown.target |= e.target;
            });
            if submitted {
                let field = if e.name { "name" } else { "target" };
                focus_later([field_id(field, id)]);
            }
            false
        }
    };
    // Not only once the field is left: a click on the button does that, and
    // would miss it when the message above it goes away.
    Effect::watch(
        move || (form.name.get(), form.target.get()),
        move |_, _, _| form.error.set(None),
        false,
    );
    Effect::watch(
        move || !form.name.read().trim().is_empty(),
        move |valid, _, _| {
            if *valid {
                form.field_errors.update(|e| e.name = false);
            }
        },
        false,
    );
    Effect::watch(
        move || target_amount(&form.target.read()).is_some(),
        move |valid, _, _| {
            if *valid {
                form.field_errors.update(|e| e.target = false);
            }
        },
        false,
    );
    let name_error = Memo::new(move |_| {
        form.field_errors
            .get()
            .name
            .then(|| t!("Please enter a name.").to_owned())
    });
    let target_error = Memo::new(move |_| {
        form.field_errors.get().target.then(|| {
            t!(
                "Please enter a target amount, e.g. {example}",
                example = example("1234.56")
            )
        })
    });
    let priorities: Vec<(String, String)> = (1..=LOWEST_PRIORITY)
        .map(|p| (p.to_string(), p.to_string()))
        .collect();
    // A saved goal keeps its currency while it has accounts, so that a slip
    // does not take them away.
    let own_currency = form.goal.with_untracked(|g| g.target.currency);
    let currencies = Memo::new(move |_| {
        let fixed = form.goal.with(|g| !g.id.is_nil() && !g.account_ids.is_empty());
        let all = savings.accounts.with(|l| goal_currencies(l, own_currency));
        if fixed || all.len() == 1 { Vec::new() } else { all }
    });
    let choice = move || currencies.with(|l| !l.is_empty());
    let target_label = move || {
        if choice() {
            return t!("Target amount").to_owned();
        }
        let currency = symbol(form.goal.with(|g| g.target.currency));
        t!("Target amount in {currency}", currency)
    };
    let class = move || {
        let columns = if choice() {
            "sm:grid-cols-[2fr_1.2fr_1fr_1fr]"
        } else {
            "sm:grid-cols-[2fr_1.2fr_1fr]"
        };
        format!("grid items-start gap-5 rounded-lg border p-4 {columns}")
    };
    view! {
        <form
            class=class
            on:change=move |_| {
                // Leaving the page with text in a field fires this as well,
                // when the form is already gone.
                if !form.name.is_disposed() {
                    apply(false);
                }
            }
            on:submit=move |ev| {
                ev.prevent_default();
                if apply(true) {
                    submit.run(());
                }
            }
        >
            <Field label=t!("Name") r#for=field_id("name", id)>
                <Input
                    id=field_id("name", id)
                    value=form.name
                    placeholder=t!("e.g. Vacation")
                    invalid=Signal::derive(move || name_error.get().is_some())
                    described_by=Signal::derive(move || name_error.get().map(|_| field_id("name-error", id)))
                />
                <FieldError id=field_id("name-error", id) message=name_error />
            </Field>
            <div class="grid gap-2">
                <Label r#for=field_id("target", id)>{target_label}</Label>
                <AmountInput
                    id=field_id("target", id)
                    value=form.target
                    placeholder=short_amount(Decimal::ONE_THOUSAND)
                    invalid=Signal::derive(move || target_error.get().is_some())
                    described_by=Signal::derive(move || target_error.get().map(|_| field_id("target-error", id)))
                />
                <FieldError id=field_id("target-error", id) message=target_error />
            </div>
            {move || choice().then(|| {
                let options: Vec<(String, String)> =
                    currencies.get().iter().map(|c| (c.to_string(), c.to_string())).collect();
                // Applied on its own: the list of accounts depends on it,
                // even while another field holds something invalid.
                let choose = move |ev: Event| {
                    ev.stop_propagation();
                    if let Some(goal) = form.in_other_currency() {
                        change.run(goal);
                    }
                };
                view! {
                    <div on:change=choose>
                        <Field label=t!("Currency") r#for=field_id("currency", id)>
                            <Select id=field_id("currency", id) value=form.currency options />
                        </Field>
                    </div>
                }
            })}
            <Field label=t!("Priority") r#for=field_id("priority", id)>
                <Select id=field_id("priority", id) value=form.priority options=priorities />
            </Field>
            <div class="sm:col-span-full">
                <GoalAccounts savings goal=form.goal summary change />
            </div>
            <Show when=move || form.error.with(Option::is_some)>
                <div class="sm:col-span-full"><ErrorAlert message=form.error.into() /></div>
            </Show>
            <div class="flex gap-2 sm:col-span-full">{children()}</div>
        </form>
    }
}

#[component]
fn FieldError(id: String, #[prop(into)] message: Signal<Option<String>>) -> impl IntoView {
    move || {
        let id = id.clone();
        message
            .get()
            .map(|text| view! { <p id=id role="alert" class="text-destructive text-xs">{text}</p> })
    }
}

/// A row being dragged to a new place.
#[derive(Clone, Copy, PartialEq)]
struct Drag {
    from: usize,
    start: f64,
    offset: f64,
    row_height: f64,
}

impl Drag {
    fn to(&self, rows: usize) -> usize {
        let steps = (self.offset / self.row_height).round() as isize;
        self.from.saturating_add_signed(steps).min(rows.saturating_sub(1))
    }

    /// How far the row at `position` moves to make room.
    fn shift(&self, position: usize, rows: usize) -> f64 {
        let to = self.to(rows);
        if position == self.from {
            self.offset
        } else if self.from < position && position <= to {
            -self.row_height
        } else if to <= position && position < self.from {
            self.row_height
        } else {
            0.0
        }
    }
}

const ADD_BUTTON: &str = "goal-add";

fn field_id(field: &str, goal: Uuid) -> String {
    format!("goal-{field}-{goal}")
}

/// Focuses the first of these that can be used, once a change is on the page.
/// Moving a list row takes the focus from the control that moved it.
fn focus_later(ids: impl IntoIterator<Item = String> + 'static) {
    request_animation_frame(move || {
        for id in ids {
            let element = document()
                .get_element_by_id(&id)
                .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok());
            if let Some(e) = element.filter(|e| !e.has_attribute("disabled")) {
                let _ = e.focus();
                return;
            }
        }
    });
}

/// The same, but only if the change took away what had the focus. If the user
/// is somewhere else by now, it stays there.
fn refocus(ids: impl IntoIterator<Item = String> + 'static) {
    request_animation_frame(move || {
        if document().active_element() == document().body().map(Into::into) {
            focus_later(ids);
        }
    });
}

/// The accounts of a goal, in the order it uses them, then the others.
#[component]
fn GoalAccounts(
    savings: Savings,
    goal: Signal<SavingsGoal>,
    summary: Signal<Option<SavingsGoalSummary>>,
    change: Callback<SavingsGoal>,
) -> impl IntoView {
    let goal_id = goal.with_untracked(|g| g.id);
    let used = Memo::new(move |_| goal.with(|g| g.account_ids.clone()));
    let rows = Memo::new(move |_| {
        let used = used.get();
        let currency = goal.with(|g| g.target.currency);
        let others: Vec<Uuid> = savings.accounts.with(|l| {
            l.iter()
                .filter(|a| !a.archived && a.kind.can_save() && a.currency == currency)
                .map(|a| a.id)
                .filter(|id| !used.contains(id))
                .collect()
        });
        used.into_iter().chain(others).collect::<Vec<Uuid>>()
    });
    let set_accounts = move |ids: Vec<Uuid>| {
        let mut goal = goal.get_untracked();
        goal.account_ids = ids;
        change.run(goal);
    };
    let drag = RwSignal::new(None::<Drag>);
    let grab = move |ev: PointerEvent, from: usize| {
        let Some(target) = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) else {
            return;
        };
        let (Ok(Some(handle)), Ok(Some(row))) = (target.closest("button"), target.closest("li")) else {
            return;
        };
        if ev.button() != 0 {
            return;
        }
        // Keeps the text from being selected, but also the focus in a field
        // whose new text is not applied before it is left.
        ev.prevent_default();
        let active = document().active_element();
        if let Some(field) = active.and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok()) {
            let _ = field.blur();
        }
        let _ = handle.set_pointer_capture(ev.pointer_id());
        drag.set(Some(Drag {
            from,
            start: f64::from(ev.client_y()),
            offset: 0.0,
            row_height: row.get_bounding_client_rect().height().max(1.0),
        }));
    };
    let pull = move |ev: PointerEvent| {
        if drag.with_untracked(Option::is_some) {
            drag.update(|d| {
                if let Some(d) = d {
                    d.offset = f64::from(ev.client_y()) - d.start;
                }
            });
        }
    };
    // `at` is where the row is now, or nothing if the drag was interrupted. A
    // reload may have moved the row in the meantime.
    let release = move |at: Option<usize>| {
        let Some(d) = drag.get_untracked() else { return };
        drag.set(None);
        let mut ids = used.get_untracked();
        let to = d.to(ids.len());
        if at == Some(d.from) && to != d.from {
            let id = ids.remove(d.from);
            ids.insert(to, id);
            set_accounts(ids);
        }
    };
    let row = move |id: Uuid| {
        let Some(account) = savings
            .accounts
            .with_untracked(|l| l.iter().find(|a| a.id == id).cloned())
        else {
            return ().into_any();
        };
        let position = Memo::new(move |_| used.with(|l| l.iter().position(|a| *a == id)));
        let sortable = Memo::new(move |_| position.get().is_some() && used.with(|l| l.len() > 1));
        let amount = move || {
            position.get()?;
            let summary = summary.get()?;
            let share = summary.accounts.iter().find(|s| s.account_id == id);
            Some(share.map_or_else(
                || short_money(&Money::zero(summary.goal.target.currency)),
                |s| short_money(&s.amount),
            ))
        };
        let style = move || {
            let (d, at) = (drag.get()?, position.get()?);
            let shift = d.shift(at, used.with(Vec::len));
            Some(format!("transform: translateY({shift}px)"))
        };
        let class = move || {
            let state = match drag.get() {
                Some(d) if position.get() == Some(d.from) => "relative z-10 rounded-md shadow-lg",
                Some(_) => "transition-transform",
                None => "",
            };
            format!("bg-card flex min-h-12 items-center gap-2 border-t last:border-b {state}")
        };
        let toggle = move |_| {
            let mut ids = used.get_untracked();
            match ids.iter().position(|a| *a == id) {
                Some(at) => {
                    ids.remove(at);
                }
                None => ids.push(id),
            }
            set_accounts(ids);
            focus_later([format!("goal-{goal_id}-use-{id}")]);
        };
        let step = move |down: bool| {
            let mut ids = used.get_untracked();
            let Some(at) = ids.iter().position(|a| *a == id) else {
                return;
            };
            let to = if down { at + 1 } else { at.wrapping_sub(1) };
            if to < ids.len() {
                ids.swap(at, to);
                set_accounts(ids);
                let button = |down: bool| format!("goal-{goal_id}-{}-{id}", if down { "down" } else { "up" });
                focus_later([button(down), button(!down)]);
            }
        };
        let arrow = {
            let name = account.name.clone();
            move |down: bool| {
                let (key, sign, label) = if down {
                    ("down", "↓", t!("Move {name} down", name))
                } else {
                    ("up", "↑", t!("Move {name} up", name))
                };
                let at_end = move || {
                    let end = if down {
                        used.with(|l| l.len().saturating_sub(1))
                    } else {
                        0
                    };
                    position.get() == Some(end)
                };
                view! {
                    <button
                        type="button"
                        id=format!("goal-{goal_id}-{key}-{id}")
                        class="hover:bg-accent size-9 shrink-0 rounded-md disabled:pointer-events-none disabled:opacity-25"
                        aria-label=label
                        disabled=at_end
                        on:click=move |_| step(down)
                    >{sign}</button>
                }
            }
        };
        let archived = account.archived;
        let name = account.name.clone();
        view! {
            <li class=class style=style>
                <Show when=move || sortable.get() fallback=|| view! { <span class="w-7 shrink-0"></span> }>
                    <button
                        type="button"
                        tabindex="-1"
                        aria-hidden="true"
                        class="text-muted-foreground flex h-11 w-7 shrink-0 cursor-grab touch-none items-center justify-center active:cursor-grabbing"
                        on:pointerdown=move |ev| {
                            if let Some(at) = position.get_untracked() {
                                grab(ev, at);
                            }
                        }
                        on:pointermove=pull
                        on:pointerup=move |_| release(position.get_untracked())
                        on:pointercancel=move |_| release(None)
                        on:lostpointercapture=move |_| release(None)
                    >
                        <svg width="12" height="20" viewBox="0 0 12 20" fill="currentColor">
                            <circle cx="3" cy="4" r="1.6" /><circle cx="9" cy="4" r="1.6" />
                            <circle cx="3" cy="10" r="1.6" /><circle cx="9" cy="10" r="1.6" />
                            <circle cx="3" cy="16" r="1.6" /><circle cx="9" cy="16" r="1.6" />
                        </svg>
                    </button>
                </Show>
                <label class="flex min-h-11 min-w-0 flex-1 cursor-pointer items-center gap-3 py-1">
                    <input
                        type="checkbox"
                        id=format!("goal-{goal_id}-use-{id}")
                        class="accent-primary size-4.5 shrink-0"
                        prop:checked=move || position.get().is_some()
                        on:change=toggle
                    />
                    // The amount goes below the name on a phone.
                    <span class="flex min-w-0 flex-1 flex-col sm:flex-row sm:items-center sm:justify-between sm:gap-3">
                        <span class=move || if position.get().is_some() { "truncate" } else { "text-muted-foreground truncate" }>
                            {name}
                            {archived.then_some(t!(" (archived)"))}
                        </span>
                        <span class="shrink-0 text-sm tabular-nums">{amount}</span>
                    </span>
                </label>
                <Show when=move || sortable.get()>
                    <span class="flex shrink-0">{arrow(false)}{arrow(true)}</span>
                </Show>
            </li>
        }
        .into_any()
    };
    view! {
        <div class="grid gap-2">
            <div id=field_id("accounts", goal_id) class="text-sm leading-none font-medium">{t!("Accounts")}</div>
            <Show when=move || used.with(|l| l.len() > 1)>
                <p class="text-muted-foreground text-sm">{t!("The account at the top is used first.")}</p>
            </Show>
            <ul aria-labelledby=field_id("accounts", goal_id)>
                <For each=move || rows.get() key=|id| *id let:id>{row(id)}</For>
            </ul>
            <Show when=move || rows.with(Vec::is_empty)>
                <p class="text-muted-foreground text-sm">{t!("No suitable account yet.")}</p>
            </Show>
        </div>
    }
}

/// What an account's money is for: one bar with a part for each goal.
/// Nothing for an account that has no money or cannot be planned with.
#[component]
pub fn AccountSplit(
    savings: Savings,
    account_id: Uuid,
    /// The large bar of the account's own page.
    #[prop(optional)]
    large: bool,
) -> impl IntoView {
    move || {
        let account = savings.account(account_id)?;
        let value = account.value.filter(|v| v.amount > Decimal::ZERO)?;
        let mut parts = savings.progress.with(|goals| {
            goals
                .iter()
                .filter_map(|s| {
                    let share = s.accounts.iter().find(|share| share.account_id == account_id)?;
                    Some((s.goal.clone(), share.amount))
                })
                .collect::<Vec<_>>()
        });
        parts.sort_by_key(|(goal, _)| goal.priority);
        let planned = savings.goals.with(|l| {
            !l.is_empty() && (account.kind.is_cash() || l.iter().any(|g| g.account_ids.contains(&account_id)))
        });
        if account.archived || !planned {
            return None;
        }
        let left = savings.progress.with(|goals| free(&account, goals));
        let mut parts: Vec<Part> = parts
            .into_iter()
            .map(|(goal, amount)| Part {
                share: percent(amount.amount, value.amount),
                used: true,
                about: Some((goal.name, short_money(&amount))),
            })
            .collect();
        if left > Decimal::ZERO {
            parts.push(Part {
                share: percent(left, value.amount),
                used: false,
                about: Some((
                    t!("Unassigned").into(),
                    short_money(&Money::new(left, value.currency)),
                )),
            });
        }
        let label = parts
            .iter()
            .filter_map(|p| p.about.as_ref())
            .map(|(name, amount)| format!("{name} {amount}"))
            .collect::<Vec<_>>()
            .join(", ");
        Some(view! { <StackedBar parts large label /> })
    }
}

/// The goals on an account's own page, and how they share it.
#[component]
pub fn AccountGoals(savings: Savings, account_id: Uuid, can_edit: bool) -> impl IntoView {
    let levels = Memo::new(move |_| savings.levels(account_id));
    let shared = Memo::new(move |_| levels.with(|l| l.iter().any(|(_, ids)| ids.len() > 1)));
    let mode = Memo::new(move |_| {
        savings
            .account(account_id)
            .map(|a| a.goal_weighting.mode)
            .unwrap_or_default()
    });
    let select = move |mode: WeightingMode| {
        let Some(account) = untrack(|| savings.account(account_id)) else {
            return;
        };
        let mut weighting = account.goal_weighting.clone();
        // Own weights start from what the goals get now.
        if mode == WeightingMode::Custom && weighting.weights.is_empty() {
            weighting.weights = untrack(|| {
                levels.with(|l| {
                    l.iter()
                        .filter(|(_, ids)| ids.len() > 1)
                        .flat_map(|(_, ids)| {
                            let shares = savings.shares(&account, WeightingMode::ByTarget, ids);
                            weigh(ids, shares)
                        })
                        .collect()
                })
            });
        }
        weighting.mode = mode;
        savings.save_weighting(account_id, weighting);
    };
    view! {
        <Show when=move || levels.with(|l| !l.is_empty())>
            <Card>
                <CardHeader>
                    <CardTitle>{t!("Savings goals")}</CardTitle>
                </CardHeader>
                <CardContent class="grid gap-7">
                    <AccountSplit savings account_id large=true />
                    <Show when=move || shared.get() && can_edit>
                        <div>
                            {segmented_with(
                                mode.into(),
                                select,
                                vec![
                                    (WeightingMode::ByTarget, t!("By target amount")),
                                    (WeightingMode::Custom, t!("Custom weights")),
                                ],
                                t!("Allocation"),
                            )}
                        </div>
                    </Show>
                    <For each=move || levels.get() key=|level| level.clone() let((priority, ids))>
                        <div class="grid gap-4">
                            {priority_heading(priority)}
                            <div class="grid gap-7">
                                <AccountLevel savings account_id ids mode can_edit />
                            </div>
                        </div>
                    </For>
                </CardContent>
            </Card>
        </Show>
    }
}

fn weigh(ids: &[Uuid], shares: Vec<u8>) -> Vec<GoalWeight> {
    ids.iter()
        .zip(shares)
        .map(|(goal_id, weight)| GoalWeight {
            goal_id: *goal_id,
            weight,
        })
        .collect()
}

/// Every weight keeps its place, so the same weights compare as equal.
fn set_weights(weighting: &mut GoalWeighting, new: Vec<GoalWeight>) {
    for n in new {
        match weighting.weights.iter_mut().find(|w| w.goal_id == n.goal_id) {
            Some(known) => known.weight = n.weight,
            None => weighting.weights.push(n),
        }
    }
}

/// Goals of one priority on one account.
#[component]
fn AccountLevel(
    savings: Savings,
    account_id: Uuid,
    ids: Vec<Uuid>,
    mode: Memo<WeightingMode>,
    can_edit: bool,
) -> impl IntoView {
    let several = ids.len() > 1;
    let ids = StoredValue::new(ids);
    let shares = Memo::new(move |_| {
        savings
            .account(account_id)
            .map(|a| ids.with_value(|ids| savings.shares(&a, mode.get(), ids)))
            .unwrap_or_default()
    });
    // The shares when a drag began: the other goals keep the ratio they had
    // then, even after passing through zero.
    let before = StoredValue::new(None::<Vec<u8>>);
    let slide = move |position: usize, value: u8| {
        let Some(mut weighting) = savings.weighting(account_id) else {
            return;
        };
        let from = before.get_value().unwrap_or_else(|| shares.get_untracked());
        let new = rebalance(&from, position, value);
        if new == from {
            // Released here, the slider counts as unchanged: `settle` would
            // not run.
            before.set_value(None);
            savings.preview_weighting(None);
            return;
        }
        before.set_value(Some(from));
        set_weights(&mut weighting, ids.with_value(|ids| weigh(ids, new)));
        savings.preview_weighting(Some((account_id, weighting)));
    };
    let settle = move || {
        before.set_value(None);
        if let Some(weighting) = savings.weighting(account_id) {
            savings.save_weighting(account_id, weighting);
        }
    };
    on_cleanup(move || {
        if before.try_get_value().flatten().is_some() {
            savings.preview_weighting(None);
        }
    });
    ids.get_value()
        .into_iter()
        .enumerate()
        .map(|(position, id)| {
            let share = move || shares.with(|s| s.get(position).copied().unwrap_or(0));
            let own = move || several && mode.get() == WeightingMode::Custom;
            let name = move || t!("Share {name}", name = savings.goal(id).map(|g| g.name).unwrap_or_default());
            view! {
                <div class="grid gap-2.5">
                    <GoalProgress savings summary=Signal::derive(move || savings.summary(id))>
                        <Show when=move || several && !own()>
                            <span class="text-muted-foreground shrink-0 text-sm tabular-nums">
                                {move || t!("Share {name} %", name = share())}
                            </span>
                        </Show>
                    </GoalProgress>
                    <Show when=own>
                        <div class="bg-muted flex items-center gap-4 rounded-lg px-4 py-1 text-sm">
                            <span>{t!("Share")}</span>
                            <input
                                type="range"
                                min="0"
                                max="100"
                                step="1"
                                class="share-slider min-w-0 flex-1"
                                aria-label=name
                                disabled=!can_edit
                                style=move || format!("--share: {}%", share())
                                prop:value=move || share().to_string()
                                on:input=move |ev| {
                                    if let Ok(value) = event_target_value(&ev).parse() {
                                        slide(position, value);
                                    }
                                }
                                on:change=move |_| settle()
                            />
                            <output class="w-12 text-right font-medium tabular-nums">{move || percent_text(&share().to_string())}</output>
                        </div>
                    </Show>
                </div>
            }
        })
        .collect_view()
}

/// The goals on the start page, one bar each.
#[component]
pub fn GoalsGlance(savings: Savings) -> impl IntoView {
    move || {
        let mut goals = savings.progress.get();
        if goals.is_empty() {
            return view! { <p class="text-muted-foreground text-sm">{t!("No savings goals yet.")}</p> }
                .into_any();
        }
        goals.sort_by_key(|s| s.goal.priority);
        goals
            .into_iter()
            .map(|s| {
                view! {
                    <div class="grid gap-1.5 text-sm">
                        <div class="flex items-baseline justify-between gap-2">
                            <span class="truncate">{s.goal.name.clone()}</span>
                            <span class="font-medium whitespace-nowrap tabular-nums">{short_money(&s.saved)}</span>
                        </div>
                        {savings.accounts.with(|accounts| goal_bar(&s, accounts))}
                        <div class="text-muted-foreground text-xs tabular-nums">{goal_status(&s)}</div>
                    </div>
                }
            })
            .collect_view()
            .into_any()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use ferrofolio_types::AccountKind;

    use super::*;

    fn sync(linked: &[u128], weights: &[u8]) -> Sync {
        let account = |id: u128| {
            let weights: Vec<_> = weights
                .iter()
                .map(|w| serde_json::json!({"goal_id": Uuid::from_u128(9), "weight": w}))
                .collect();
            serde_json::from_value(serde_json::json!({
                "id": Uuid::from_u128(id), "name": "", "kind": "savings", "currency": "EUR", "archived": false,
                "goal_weighting": {"mode": "custom", "weights": weights}
            }))
            .unwrap()
        };
        let goal = SavingsGoal {
            id: Uuid::from_u128(9),
            name: "Urlaub".into(),
            priority: 2,
            target: Money::new(Decimal::ONE_HUNDRED, Currency::EUR),
            account_ids: linked.iter().map(|&a| Uuid::from_u128(a)).collect(),
        };
        Sync {
            stored: State {
                accounts: vec![account(1), account(2)],
                goals: vec![goal],
            },
            ..Sync::default()
        }
    }

    fn ids(accounts: &[u128]) -> Vec<Uuid> {
        accounts.iter().map(|&a| Uuid::from_u128(a)).collect()
    }

    fn link(accounts: &[u128]) -> Write {
        let change = UpdateSavingsGoal {
            account_ids: Some(ids(accounts)),
            ..UpdateSavingsGoal::default()
        };
        Write::Goal(Uuid::from_u128(9), change, ids(&[1]))
    }

    fn linked(state: &State) -> Vec<u128> {
        state.goals[0].account_ids.iter().map(Uuid::as_u128).collect()
    }

    fn weights(state: &State) -> [Option<u8>; 2] {
        [0, 1].map(|i| state.accounts[i].goal_weighting.weight(Uuid::from_u128(9)))
    }

    #[test]
    fn a_reload_keeps_changes_that_are_on_their_way() {
        let mut open = sync(&[1], &[]);
        open.push(link(&[1, 2]));
        open.stored = sync(&[1], &[]).stored;
        assert_eq!(linked(&open.shown()), [1, 2]);
        open.settle(true);
        assert_eq!(
            (linked(&open.stored), linked(&open.shown())),
            (vec![1, 2], vec![1, 2])
        );
    }

    #[test]
    fn a_kept_answer_does_not_decide_about_a_change() {
        let mut open = sync(&[1], &[]);
        open.push(link(&[1, 2]));
        open.store_kept(sync(&[1, 2], &[]).stored);
        assert!(open.stale);
        assert_eq!((linked(&open.stored), open.waiting.len()), (vec![1], 1));
    }

    #[test]
    fn a_change_made_on_a_kept_answer_waits_for_the_server() {
        let mut open = sync(&[1], &[]);
        open.store_kept(sync(&[1, 2], &[]).stored);
        assert_eq!(linked(&open.shown()), [1, 2]);
        open.push(link(&[1]));
        assert!(open.stale);
        open.store(sync(&[2], &[]).stored);
        assert!(matches!(open.next(), Some(Next::Dropped)));
    }

    #[test]
    fn a_refused_change_is_undone_alone() {
        let mut open = sync(&[1, 2], &[60]);
        let rename = UpdateSavingsGoal {
            name: Some("Reise".into()),
            ..UpdateSavingsGoal::default()
        };
        open.push(link(&[1]));
        open.push(link(&[2]));
        open.push(Write::Goal(Uuid::from_u128(9), rename, ids(&[1])));
        open.settle(true);
        assert_eq!(linked(&open.shown()), [2]);
        open.settle(false);
        let shown = open.shown();
        assert_eq!((linked(&shown), weights(&shown)), (vec![1], [Some(60), None]));
        assert_eq!(shown.goals[0].name, "Reise");
    }

    /// A weighting for the goals as they are shown now.
    fn weigh(open: &Sync, account: u128) -> Write {
        let id = Uuid::from_u128(account);
        Write::Weighting(id, GoalWeighting::default(), open.shown().sharing(id))
    }

    #[test]
    fn a_weighting_only_fits_the_goals_it_was_made_for() {
        let goal = Uuid::from_u128(9);
        let change = UpdateSavingsGoal::default;
        let fits_without = |refused: Write, account| {
            let mut open = sync(&[1], &[60]);
            open.push(refused);
            open.push(weigh(&open, account));
            open.settle(false);
            open.stored.fits(&open.waiting[0].0)
        };
        let priority = UpdateSavingsGoal {
            priority: Some(1),
            ..change()
        };
        let target = UpdateSavingsGoal {
            target: Some(Money::zero(Currency::EUR)),
            ..change()
        };
        let name = UpdateSavingsGoal {
            name: Some("Reise".into()),
            ..change()
        };
        assert!(!fits_without(Write::Delete(goal), 1));
        assert!(!fits_without(Write::Goal(goal, priority, ids(&[1])), 1));
        assert!(!fits_without(Write::Goal(goal, target, ids(&[1])), 1));
        assert!(!fits_without(link(&[]), 1));
        assert!(!fits_without(link(&[1, 2]), 2));
        assert!(fits_without(link(&[1, 2]), 1));
        assert!(fits_without(Write::Goal(goal, name, ids(&[1])), 1));
        assert!(fits_without(Write::Delete(goal), 2));
    }

    #[test]
    fn new_accounts_only_fit_a_goal_with_the_accounts_it_had() {
        assert!(sync(&[1], &[]).stored.fits(&link(&[1, 2])));
        assert!(!sync(&[1, 2], &[]).stored.fits(&link(&[2])));
        let rename = UpdateSavingsGoal {
            name: Some("Reise".into()),
            ..UpdateSavingsGoal::default()
        };
        let rename = Write::Goal(Uuid::from_u128(9), rename, ids(&[1]));
        assert!(sync(&[1, 2], &[]).stored.fits(&rename));
    }

    #[test]
    fn an_answer_shows_whether_someone_else_changed_the_same() {
        let State { accounts, goals } = sync(&[1], &[60]).stored;
        let goal = || Saved::Goal(goals[0].clone());
        let account = || Saved::Account(accounts[0].clone());
        let same = sync(&[1], &[60]).stored;
        assert!(same.agrees(&goal()) && same.agrees(&account()));
        assert!(!sync(&[1, 2], &[60]).stored.agrees(&goal()));
        assert!(!sync(&[1], &[50]).stored.agrees(&account()));
    }

    #[test]
    fn what_builds_on_a_failed_change_goes_with_it() {
        let relink = |now: &[u128], had: &[u128]| match link(now) {
            Write::Goal(id, change, _) => Write::Goal(id, change, ids(had)),
            other => other,
        };
        let left = |failed: Write, waiting: Vec<Write>, stored: &[u128]| {
            let mut open = sync(&[1], &[]);
            waiting.into_iter().for_each(|write| open.push(write));
            open.failed = Some((failed, "Warum".into()));
            let reason = open.store(sync(stored, &[]).stored);
            assert_eq!(reason.is_some(), open.waiting.len() == 1);
            open.waiting.len()
        };
        let other = || Write::Delete(Uuid::from_u128(8));
        let follower = || vec![relink(&[2], &[1, 2]), other()];
        assert_eq!(left(relink(&[1, 2], &[1]), follower(), &[1]), 1);
        // Only the answer got lost.
        assert_eq!(left(relink(&[1, 2], &[1]), follower(), &[1, 2]), 2);
        // Someone else's change is not the failed one's fault.
        assert_eq!(left(other(), follower(), &[1]), 2);
        assert_eq!(
            left(other(), vec![relink(&[2], &[1]), relink(&[1], &[2])], &[1]),
            2
        );
    }

    #[test]
    fn a_change_whose_answer_got_lost_is_not_sent_again() {
        let stored = sync(&[1], &[]).stored;
        assert!(!stored.has(&Write::Delete(Uuid::from_u128(9))));
        assert!(stored.has(&Write::Delete(Uuid::from_u128(8))));
        assert!(!stored.has(&link(&[1, 2])));
        assert!(stored.has(&link(&[1])));
        let weigh = |weight| {
            let weighting = sync(&[1], &[weight]).stored.accounts[0].goal_weighting.clone();
            Write::Weighting(Uuid::from_u128(1), weighting, Vec::new())
        };
        let weighted = sync(&[1], &[60]).stored;
        assert!(weighted.has(&weigh(60)) && !weighted.has(&weigh(50)));
        // Whoever changes a goal that is gone must learn about it.
        let gone = State {
            goals: Vec::new(),
            ..stored
        };
        assert!(!gone.has(&link(&[1])));
    }

    #[test]
    fn a_second_try_does_not_undo_what_someone_else_did_meanwhile() {
        let old = sync(&[1], &[60]).stored;
        let with = |name: &str, priority| {
            let mut state = old.clone();
            state.goals[0].name = name.into();
            state.goals[0].priority = priority;
            state
        };
        let rename = UpdateSavingsGoal {
            name: Some("Reise".into()),
            ..UpdateSavingsGoal::default()
        };
        let rename = Write::Goal(Uuid::from_u128(9), rename, ids(&[1]));
        assert!(!with("Urlaub", 3).differs(&old, &rename));
        assert!(with("Ferien", 2).differs(&old, &rename));
        let weighting = old.accounts[0].goal_weighting.clone();
        let weigh = Write::Weighting(Uuid::from_u128(1), weighting, Vec::new());
        assert!(!with("Ferien", 3).differs(&old, &weigh));
        assert!(sync(&[1], &[50]).stored.differs(&old, &weigh));
    }

    fn new_goal(name: &str) -> SavingsGoal {
        SavingsGoal {
            id: Uuid::from_u128(10),
            name: name.into(),
            ..sync(&[1], &[]).stored.goals.remove(0)
        }
    }

    #[test]
    fn a_new_goal_waits_like_any_other_change() {
        let mut open = sync(&[1], &[]);
        let create = Write::Create(new_goal("Boot"));
        open.push(create.clone());
        assert!(!open.stored.has(&create));
        open.store(sync(&[1], &[]).stored);
        assert_eq!(open.shown().goals.len(), 2);
        open.settle(true);
        assert_eq!(open.stored.goals[1], new_goal("Boot"));
        // Only the answer got lost, and someone else renamed the goal since.
        let mut stored = sync(&[1], &[]).stored;
        stored.goals.push(new_goal("Yacht"));
        assert!(stored.has(&create));
        open.push(create);
        open.store(stored);
        assert_eq!(open.shown().goals[1..], [new_goal("Yacht")]);
    }

    #[test]
    fn a_refused_goal_takes_its_changes_along() {
        let refuse = |later: Write| {
            let mut open = sync(&[1], &[]);
            open.push(Write::Create(new_goal("Boot")));
            open.push(later);
            open.push(weigh(&open, 1));
            open.push(Write::Delete(Uuid::from_u128(9)));
            let to_correct = open.refuse("Warum".into());
            assert!(open.stale);
            open.store(sync(&[1], &[]).stored);
            assert!(matches!(open.waiting.back(), Some((Write::Delete(_), _))));
            (open.waiting.len(), to_correct)
        };
        let rename = Write::between(new_goal("Boot"), new_goal("Yacht")).unwrap();
        assert_eq!(refuse(rename), (1, Some(new_goal("Yacht"))));
        // The weighting was made without the goal the user had deleted again.
        assert_eq!(refuse(Write::Delete(new_goal("").id)), (2, None));
        let retarget = SavingsGoal {
            target: Money::new(Decimal::TEN, Currency::EUR),
            ..new_goal("Boot")
        };
        let change = Write::between(new_goal("Boot"), retarget.clone()).unwrap();
        assert_eq!(refuse(change), (1, Some(retarget)));
    }

    fn rename(open: &Sync, name: &str) -> Write {
        let old = open.shown().goals.remove(0);
        let new = SavingsGoal {
            name: name.into(),
            ..old.clone()
        };
        Write::between(old, new).unwrap()
    }

    /// Whether the oldest change is sent, dropped or saved already.
    fn next(open: &mut Sync) -> &'static str {
        match open.next() {
            Some(Next::Send(_)) => "send",
            Some(Next::Dropped) => "dropped",
            Some(Next::Saved) => "saved",
            None => "nothing",
        }
    }

    #[test]
    fn a_change_does_not_undo_what_someone_else_did_while_it_waited() {
        let named = |name: &str| {
            let mut state = sync(&[1], &[]).stored;
            state.goals[0].name = name.into();
            state
        };
        let mut open = sync(&[1], &[]);
        open.push(Write::Create(new_goal("Boot")));
        open.push(rename(&open, "Reise"));
        open.push(rename(&open, "Weltreise"));
        open.push(link(&[1, 2]));
        assert_eq!(next(&mut open), "send");
        open.store(named("Ferien"));
        assert_eq!(next(&mut open), "send");
        open.settle(true);
        assert_eq!([next(&mut open), next(&mut open)], ["dropped", "dropped"]);
        assert_eq!(open.shown().goals[0].name, "Ferien");
        // They changed something else.
        assert_eq!(next(&mut open), "send");
        open.settle(true);
        assert_eq!(next(&mut open), "nothing");
    }

    #[test]
    fn a_change_builds_on_the_own_ones_before_it() {
        let mut open = sync(&[1], &[]);
        open.push(rename(&open, "Reise"));
        open.push(rename(&open, "Weltreise"));
        assert_eq!(next(&mut open), "send");
        // Only the answer got lost.
        let mut stored = sync(&[1], &[]).stored;
        stored.goals[0].name = "Reise".into();
        open.store(stored);
        assert_eq!([next(&mut open), next(&mut open)], ["saved", "send"]);
    }

    #[test]
    fn the_order_of_weights_does_not_matter() {
        let weighting = |goals: [u128; 2]| GoalWeighting {
            mode: WeightingMode::Custom,
            weights: goals
                .map(|goal| GoalWeight {
                    goal_id: Uuid::from_u128(goal),
                    weight: goal as u8,
                })
                .into(),
        };
        let mut open = sync(&[1], &[]);
        let account = Uuid::from_u128(1);
        open.push(Write::Weighting(
            account,
            weighting([9, 8]),
            open.shown().sharing(account),
        ));
        let mut answer = open.stored.accounts[0].clone();
        answer.goal_weighting = weighting([8, 9]);
        let mut stored = open.stored.clone();
        stored.accounts[0] = answer.clone();
        open.store(stored);
        assert_eq!(next(&mut open), "saved");
        assert!(open.stored.agrees(&Saved::Account(answer)));
    }

    #[test]
    fn a_weighting_fits_if_its_goals_got_there_in_another_way() {
        let refused = || {
            let mut open = sync(&[1], &[]);
            open.push(link(&[1, 2]));
            open
        };
        // A later change linked the account as well.
        let mut open = refused();
        open.push(link(&[2, 1]));
        open.push(weigh(&open, 2));
        open.settle(false);
        open.settle(true);
        assert!(open.stored.fits(&open.waiting[0].0));
        // The server had saved the change, only its answer got lost.
        let mut open = refused();
        open.push(weigh(&open, 2));
        open.settle(false);
        open.stored = sync(&[1, 2], &[]).stored;
        assert!(open.stored.fits(&open.waiting[0].0));
    }

    #[test]
    fn a_new_goal_leaves_a_weighting_as_it_is() {
        let mut open = sync(&[1], &[60]);
        open.push(weigh(&open, 1));
        open.stored.apply(&Write::Create(new_goal("Boot")));
        assert!(open.stored.fits(&open.waiting[0].0));
    }

    #[test]
    fn a_goal_loses_its_weight_on_accounts_it_leaves() {
        let mut open = sync(&[1, 2], &[60]);
        open.push(link(&[2]));
        open.push(link(&[2, 1]));
        assert_eq!(weights(&open.shown()), [None, Some(60)]);
    }

    #[test]
    fn a_held_key_sends_the_last_weighting_only() {
        let weight = |account, weight| {
            let mut weighting = sync(&[1], &[weight]).stored.accounts[0].goal_weighting.clone();
            weighting.weights[0].weight = weight;
            Write::Weighting(Uuid::from_u128(account), weighting, Vec::new())
        };
        let mut open = sync(&[1, 2], &[60]);
        open.push(weight(1, 61));
        open.sending = true;
        (62..70).for_each(|w| open.push(weight(1, w)));
        open.push(weight(2, 10));
        open.push(weight(1, 70));
        assert_eq!(open.waiting.len(), 4);
        open.settle(true);
        assert_eq!(weights(&open.stored), [Some(61), Some(60)]);
        open.settle(true);
        assert_eq!(weights(&open.stored), [Some(69), Some(60)]);
        assert_eq!(weights(&open.shown()), [Some(70), Some(10)]);
    }

    #[test]
    fn a_weight_set_to_what_it_was_changes_nothing() {
        let weights = |list: &[(u128, u8)]| -> Vec<GoalWeight> {
            list.iter()
                .map(|&(goal, weight)| GoalWeight {
                    goal_id: Uuid::from_u128(goal),
                    weight,
                })
                .collect()
        };
        let mut weighting = GoalWeighting {
            weights: weights(&[(1, 60), (2, 40)]),
            ..GoalWeighting::default()
        };
        set_weights(&mut weighting, weights(&[(1, 60)]));
        assert_eq!(weighting.weights, weights(&[(1, 60), (2, 40)]));
        set_weights(&mut weighting, weights(&[(3, 5), (1, 55)]));
        assert_eq!(weighting.weights, weights(&[(1, 55), (2, 40), (3, 5)]));
    }

    #[test]
    fn a_reload_keeps_a_slider_that_is_being_dragged() {
        let mut open = sync(&[1, 2], &[60]);
        let dragged = sync(&[1, 2], &[80]).stored.accounts[0].goal_weighting.clone();
        open.preview = Some((Uuid::from_u128(1), dragged));
        open.stored = sync(&[1, 2], &[50]).stored;
        assert_eq!(weights(&open.shown()), [Some(80), Some(50)]);
    }

    #[test]
    fn loads_again_when_a_change_was_saved_meanwhile() {
        let owner = Owner::new();
        owner.set();
        let savings = Savings::new(Uuid::nil(), RwSignal::new(None));
        let loads = Cell::new(0);
        let load = async || {
            loads.set(loads.get() + 1);
            if loads.get() == 1 {
                savings.count_answer();
            }
            loads.get()
        };
        let mut load = pin!(savings.latest(load));
        let result = load.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        assert_eq!(result, Poll::Ready(2));
    }

    #[test]
    fn a_goal_can_be_in_the_currency_of_any_account_it_can_use() {
        let usd: Currency = "USD".parse().unwrap();
        let chf: Currency = "CHF".parse().unwrap();
        let mut accounts = sync(&[], &[]).stored.accounts;
        assert_eq!(goal_currencies(&accounts, Currency::EUR), [Currency::EUR]);
        accounts[1].currency = usd;
        assert_eq!(goal_currencies(&accounts, Currency::EUR), [Currency::EUR, usd]);
        assert_eq!(goal_currencies(&accounts, chf), [chf, Currency::EUR, usd]);
        accounts[1].archived = true;
        assert_eq!(goal_currencies(&accounts, Currency::EUR), [Currency::EUR]);
        accounts[0].kind = AccountKind::CreditCard;
        assert_eq!(goal_currencies(&accounts, chf), [chf]);
    }

    fn form_for(goal: &SavingsGoal) -> GoalForm {
        GoalForm {
            goal: Signal::stored(goal.clone()),
            name: RwSignal::new(goal.name.clone()),
            target: RwSignal::new("100".into()),
            currency: RwSignal::new("EUR".into()),
            priority: RwSignal::new("2".into()),
            field_errors: RwSignal::default(),
            error: RwSignal::new(None),
        }
    }

    #[test]
    fn every_wrong_field_of_a_goal_is_named() {
        let owner = Owner::new();
        owner.set();
        let form = form_for(&sync(&[1], &[]).stored.goals[0]);
        let wrong = |name: &str, target: &str| {
            form.name.set(name.into());
            form.target.set(target.into());
            form.read(false).err()
        };
        let errors = |name, target| Some(FieldErrors { name, target });
        assert_eq!(wrong("Urlaub", "100"), None);
        assert_eq!(wrong(" ", "100"), errors(true, false));
        for target in ["", "0", "-5", "viel"] {
            assert_eq!(wrong("Urlaub", target), errors(false, true));
            assert_eq!(wrong("", target), errors(true, true));
        }
    }

    #[test]
    fn a_new_goal_may_have_empty_fields_until_it_is_submitted() {
        let owner = Owner::new();
        owner.set();
        let mut goal = sync(&[1], &[]).stored.goals.remove(0);
        goal.name = String::new();
        goal.target = Money::zero(Currency::EUR);
        let form = form_for(&goal);
        form.target.set(String::new());
        assert!(form.read(false).is_ok());
        let both = FieldErrors {
            name: true,
            target: true,
        };
        assert_eq!(form.read(true), Err(both));
    }

    #[test]
    fn another_currency_takes_the_accounts_off_a_goal() {
        let owner = Owner::new();
        owner.set();
        let goal = sync(&[1, 2], &[]).stored.goals.remove(0);
        let form = form_for(&goal);
        form.target.set("100 $".into());
        assert_eq!(form.in_other_currency(), None);
        form.currency.set("USD".into());
        let changed = form.in_other_currency().unwrap();
        assert_eq!(changed.target.to_string(), "100 USD");
        assert!(changed.account_ids.is_empty());
        // Until that is applied, the other fields belong to the old currency.
        form.target.set("200".into());
        let read = form.read(false).unwrap();
        assert_eq!(read.target.to_string(), "200 EUR");
        assert_eq!(read.account_ids, goal.account_ids);
    }

    #[test]
    fn arrow_keys_skip_parts_that_say_nothing() {
        let part = |about: bool| Part {
            share: 25.0,
            used: true,
            about: about.then(Default::default),
        };
        let parts = [part(true), part(false), part(true), part(false)];
        let walk = |from, forward| step(&parts, from, forward);
        assert_eq!((walk(None, true), walk(None, false)), (Some(0), Some(2)));
        assert_eq!((walk(Some(0), true), walk(Some(2), true)), (Some(2), Some(2)));
        assert_eq!((walk(Some(2), false), walk(Some(0), false)), (Some(0), Some(0)));
        assert_eq!(step(&[part(false)], None, true), None);
    }

    #[test]
    fn a_dragged_row_moves_the_rows_it_passes() {
        let drag = |from, offset| Drag {
            from,
            start: 0.0,
            offset,
            row_height: 50.0,
        };
        assert_eq!(drag(0, 20.0).to(3), 0);
        assert_eq!(drag(0, 60.0).to(3), 1);
        assert_eq!(drag(0, 900.0).to(3), 2);
        assert_eq!(drag(2, -900.0).to(3), 0);
        let shifts = |d: Drag| [0, 1, 2].map(|at| d.shift(at, 3));
        assert_eq!(shifts(drag(0, 60.0)), [60.0, -50.0, 0.0]);
        assert_eq!(shifts(drag(2, -100.0)), [50.0, 50.0, -100.0]);
    }
}
