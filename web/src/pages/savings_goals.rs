//! Savings goals (Sparziele): how far each one is, its editor, and how the
//! goals share one account.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use ferrofolio_types::portfolio::{
    Account, CreateSavingsGoal, GoalWeight, GoalWeighting, SavingsGoal, SavingsGoalSummary, UpdateSavingsGoal,
};
use ferrofolio_types::savings::{LOWEST_PRIORITY, free, percentages, progress, rebalance};
use ferrofolio_types::{Currency, Money, WeightingMode};
use leptos::ev::PointerEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use uuid::Uuid;
use wasm_bindgen::JsCast;

use super::detail::segmented_with;
use crate::api;
use crate::format::{parse_amount, short_amount, short_money, short_totals};
use crate::ui::{
    Button, ButtonVariant, Card, CardContent, CardHeader, CardTitle, ErrorAlert, Field, Input, Select,
    Separator,
};

const TARGET_HINT: &str = "Bitte einen Zielbetrag eingeben, z. B. 1.234,56";

enum Write {
    Goal(Uuid, UpdateSavingsGoal),
    Delete(Uuid),
    Weighting(Uuid, GoalWeighting),
}

impl Write {
    async fn send(self, pid: Uuid) -> Result<(), api::Error> {
        let base = format!("/api/v1/portfolios/{pid}");
        match self {
            Write::Goal(id, change) => {
                api::patch::<_, SavingsGoal>(&format!("{base}/savings-goals/{id}"), &change).await?;
            }
            Write::Delete(id) => api::delete(&format!("{base}/savings-goals/{id}")).await?,
            Write::Weighting(id, weighting) => {
                api::put::<_, Account>(&format!("{base}/accounts/{id}/goal-weighting"), &weighting).await?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Writes {
    queue: VecDeque<Write>,
    running: bool,
}

/// The accounts and goals of a portfolio. A change shows at once, since the
/// split is worked out here with the server's own code, and is then saved.
#[derive(Clone, Copy)]
pub struct Savings {
    pid: Uuid,
    accounts: RwSignal<Vec<Account>>,
    goals: RwSignal<Vec<SavingsGoal>>,
    progress: Memo<Vec<SavingsGoalSummary>>,
    writes: StoredValue<Rc<RefCell<Writes>>, LocalStorage>,
    error: RwSignal<Option<String>>,
}

impl Savings {
    pub fn new(pid: Uuid, accounts: Vec<Account>, goals: Vec<SavingsGoal>) -> Self {
        let accounts = RwSignal::new(accounts);
        let goals = RwSignal::new(goals);
        Self {
            pid,
            accounts,
            goals,
            progress: Memo::new(move |_| accounts.with(|a| goals.with(|g| progress(a, g)))),
            writes: StoredValue::new_local(Rc::default()),
            error: RwSignal::new(None),
        }
    }

    pub fn replace(&self, accounts: Vec<Account>, goals: Vec<SavingsGoal>) {
        self.accounts.set(accounts);
        self.goals.set(goals);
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

    /// Sends writes one after the other, so quick changes to the same goal
    /// arrive in order.
    fn save(self, write: Write) {
        self.error.set(None);
        let writes = self.writes.get_value();
        writes.borrow_mut().queue.push_back(write);
        if std::mem::replace(&mut writes.borrow_mut().running, true) {
            return;
        }
        let pid = self.pid;
        spawn_local(async move {
            loop {
                let next = writes.borrow_mut().queue.pop_front();
                let Some(write) = next else { break };
                if let Err(e) = write.send(pid).await {
                    writes.borrow_mut().queue.clear();
                    let _ = self.error.try_set(Some(e.message));
                    self.restore().await;
                }
            }
            writes.borrow_mut().running = false;
        });
    }

    /// Goes back to what the server has after a change was refused.
    async fn restore(self) {
        let base = format!("/api/v1/portfolios/{}", self.pid);
        if let Ok(accounts) = api::get(&format!("{base}/accounts")).await {
            let _ = self.accounts.try_set(accounts);
        }
        if let Ok(goals) = api::get(&format!("{base}/savings-goals")).await {
            let _ = self.goals.try_set(goals);
        }
    }

    fn change_goal(self, goal: SavingsGoal) {
        let Some(old) = self
            .goals
            .with_untracked(|l| l.iter().find(|g| g.id == goal.id).cloned())
        else {
            return;
        };
        if old == goal {
            return;
        }
        let id = goal.id;
        let change = UpdateSavingsGoal {
            name: (old.name != goal.name).then(|| goal.name.clone()),
            priority: (old.priority != goal.priority).then_some(goal.priority),
            target: (old.target != goal.target).then_some(goal.target),
            account_ids: (old.account_ids != goal.account_ids).then(|| goal.account_ids.clone()),
        };
        self.goals.update(|l| {
            if let Some(slot) = l.iter_mut().find(|g| g.id == id) {
                *slot = goal;
            }
        });
        self.save(Write::Goal(id, change));
    }

    fn delete_goal(self, id: Uuid) {
        self.goals.update(|l| l.retain(|g| g.id != id));
        self.save(Write::Delete(id));
    }

    fn set_weighting(self, account_id: Uuid, weighting: GoalWeighting) {
        self.accounts.update(|l| {
            if let Some(account) = l.iter_mut().find(|a| a.id == account_id) {
                account.goal_weighting = weighting;
            }
        });
    }

    fn save_weighting(self, account_id: Uuid) {
        let weighting = self.accounts.with_untracked(|l| {
            l.iter()
                .find(|a| a.id == account_id)
                .map(|a| a.goal_weighting.clone())
        });
        if let Some(weighting) = weighting {
            self.save(Write::Weighting(account_id, weighting));
        }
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

fn goal_color(goal: &SavingsGoal) -> String {
    format!("--goal: var(--goal-{})", goal.color)
}

fn width(part: Decimal, whole: Decimal) -> String {
    let share = part.checked_div(whole).unwrap_or_default() * Decimal::ONE_HUNDRED;
    format!("width: {}%", share.to_f64().unwrap_or(0.0).clamp(0.0, 100.0))
}

/// A goal's accounts share its colour, the first in full strength.
fn shade(position: usize) -> &'static str {
    ["opacity: 1", "opacity: .55", "opacity: .3", "opacity: .18"][position % 4]
}

/// Parts of a whole side by side, as CSS for the part's colour and width.
fn stacked_bar(parts: Vec<String>, class: &str, label: String) -> impl IntoView + use<> {
    view! {
        <div class=format!("bg-input flex w-full overflow-hidden {class}") role="img" aria-label=label>
            {parts.into_iter().map(|style| view! {
                <span class="border-card block bg-(--goal) not-last:border-r-2" style=style></span>
            }).collect_view()}
        </div>
    }
}

fn legend_item(style: String, text: String) -> impl IntoView {
    view! {
        <span class="inline-flex items-center gap-2 whitespace-nowrap tabular-nums">
            <span class="size-2.5 shrink-0 rounded-full bg-(--goal,var(--input))" style=style></span>
            {text}
        </span>
    }
}

/// How far a goal is, by the accounts that hold the money for it.
pub fn goal_bar(summary: &SavingsGoalSummary) -> impl IntoView + use<> {
    let target = summary.goal.target.amount;
    let percent = summary
        .saved
        .amount
        .checked_div(target)
        .map_or(0, |p| (p * Decimal::ONE_HUNDRED).to_u32().unwrap_or(0));
    let parts = summary.accounts.iter().enumerate();
    stacked_bar(
        parts
            .map(|(i, share)| {
                format!(
                    "{}; {}; {}",
                    goal_color(&summary.goal),
                    width(share.amount.amount, target),
                    shade(i)
                )
            })
            .collect(),
        "h-2 rounded-full",
        format!("{percent} Prozent erreicht"),
    )
}

/// What is left to do for a goal.
pub fn goal_status(summary: &SavingsGoalSummary) -> String {
    if summary.goal.target.amount.is_zero() {
        "Noch kein Zielbetrag".into()
    } else if summary.goal.account_ids.is_empty() {
        "Noch kein Konto ausgewählt".into()
    } else if summary.missing.amount.is_zero() {
        "✓ Ziel erreicht".into()
    } else {
        format!("Noch {} bis zum Ziel", short_money(&summary.missing))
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
        let name = |id: Uuid| savings.account(id).map(|a| a.name).unwrap_or_default();
        let target =
            (!s.goal.target.amount.is_zero()).then(|| format!(" von {}", short_money(&s.goal.target)));
        let legend = s
            .accounts
            .iter()
            .enumerate()
            .map(|(i, share)| {
                let text = format!("{} {}", name(share.account_id), short_money(&share.amount));
                legend_item(format!("{}; {}", goal_color(&s.goal), shade(i)), text)
            })
            .collect_view();
        Some(view! {
            <div class="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
                <span class="min-w-0 font-medium break-words">{s.goal.name.clone()}</span>
                <span class="ml-auto whitespace-nowrap tabular-nums">
                    <span class="text-lg font-semibold">{short_money(&s.saved)}</span>
                    <span class="text-muted-foreground">{target}</span>
                </span>
            </div>
            {goal_bar(&s)}
            {(!s.accounts.is_empty()).then(|| view! {
                <div class="flex flex-wrap gap-x-5 gap-y-1 text-sm">{legend}</div>
            })}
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
    let free_cash = move || {
        savings.progress.with(|goals| {
            savings.accounts.with(|accounts| {
                let mut totals: Vec<Money> = Vec::new();
                for a in accounts.iter().filter(|a| !a.archived && a.kind.is_cash()) {
                    let amount = free(a, goals);
                    match totals.iter_mut().find(|t| t.currency == a.currency) {
                        Some(total) => total.amount += amount,
                        None => totals.push(Money::new(amount, a.currency)),
                    }
                }
                short_totals(&totals)
            })
        })
    };
    view! {
        <Card>
            <CardContent class="grid gap-7">
                <ErrorAlert message=savings.error.into() />
                <Show when=move || sorted.with(Vec::is_empty) && !adding.get()>
                    <p class="text-muted-foreground text-sm">"Noch keine Sparziele."</p>
                </Show>
                <For each=move || sorted.get() key=|(_, id)| *id let((_, id))>
                    <div class="grid gap-4">
                        {move || heading(id).map(priority_heading)}
                        <GoalProgress savings summary=Signal::derive(move || savings.summary(id))>
                            {can_edit.then(|| {
                                let open = move || editing.get() == Some(id);
                                view! {
                                    <button
                                        type="button"
                                        class="bg-background hover:bg-accent dark:bg-input/30 h-8 shrink-0 rounded-md border px-3 text-sm font-medium shadow-xs"
                                        aria-expanded=move || open().to_string()
                                        on:click=move |_| editing.update(|e| *e = (*e != Some(id)).then_some(id))
                                    >
                                        {move || if open() { "Fertig" } else { "Bearbeiten" }}
                                    </button>
                                }
                            })}
                        </GoalProgress>
                        {move || (editing.get() == Some(id)).then(|| savings.goals.with_untracked(|l| {
                            l.iter().find(|g| g.id == id).cloned()
                        })).flatten().map(|goal| view! {
                            <EditGoal savings goal />
                        })}
                    </div>
                </For>
                {move || adding.get().then(|| view! {
                    <AddGoal savings currency=base_currency close=Callback::new(move |_| { let _ = adding.try_set(false); }) />
                })}
                <Separator />
                <div class="flex flex-wrap items-center justify-between gap-3">
                    <Show when=move || can_edit && !adding.get()>
                        <Button variant=ButtonVariant::Outline on_click=Callback::new(move |_| {
                            editing.set(None);
                            adding.set(true);
                        })>
                            "Sparziel hinzufügen"
                        </Button>
                    </Show>
                    <span class="ml-auto whitespace-nowrap tabular-nums">
                        <span class="text-muted-foreground">"Frei "</span>
                        <span class="text-lg font-semibold">{free_cash}</span>
                    </span>
                </div>
            </CardContent>
        </Card>
    }
}

fn priority_heading(priority: u8) -> impl IntoView {
    view! {
        <h2 class="text-muted-foreground text-sm font-medium">{format!("Priorität {priority}")}</h2>
    }
}

#[component]
fn EditGoal(savings: Savings, goal: SavingsGoal) -> impl IntoView {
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
    let delete = move |_| {
        if confirming.get_untracked() {
            savings.delete_goal(id);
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
            <Button variant=ButtonVariant::Outline class="text-destructive" on_click=Callback::new(delete)>
                {move || if confirming.get() { "Wirklich löschen?" } else { "Löschen" }}
            </Button>
        </GoalEditor>
    }
}

/// A new goal. It previews what it would get before it is saved.
#[component]
fn AddGoal(savings: Savings, currency: Currency, close: Callback<()>) -> impl IntoView {
    let draft = RwSignal::new(SavingsGoal {
        id: Uuid::nil(),
        name: String::new(),
        priority: 2,
        target: Money::zero(currency),
        account_ids: Vec::new(),
        color: 1,
    });
    let form = GoalForm::new(draft.into());
    let pending = RwSignal::new(false);
    let summary = Signal::derive(move || {
        let mut goals = savings.goals.get();
        goals.push(draft.get());
        savings.accounts.with(|a| progress(a, &goals)).pop()
    });
    let submit = move |_| {
        let goal = draft.get_untracked();
        if goal.name.is_empty() {
            form.error.set(Some("Bitte einen Namen eingeben.".into()));
            return;
        }
        if goal.target.amount.is_zero() {
            form.error.set(Some(TARGET_HINT.into()));
            return;
        }
        if pending.get_untracked() {
            return;
        }
        pending.set(true);
        spawn_local(async move {
            let uri = format!("/api/v1/portfolios/{}/savings-goals", savings.pid);
            let new = CreateSavingsGoal {
                name: goal.name,
                priority: goal.priority,
                target: goal.target,
                account_ids: goal.account_ids,
            };
            match api::post::<_, SavingsGoal>(&uri, &new).await {
                Ok(created) => {
                    let _ = savings.goals.try_update(|l| l.push(created));
                    let _ = close.try_run(());
                }
                Err(e) => {
                    let _ = form.error.try_set(Some(e.message));
                    let _ = pending.try_set(false);
                }
            }
        });
    };
    view! {
        <GoalEditor savings form summary change=Callback::new(move |g| draft.set(g)) submit=Callback::new(submit)>
            <Button submit=true disabled=pending>"Hinzufügen"</Button>
            <Button variant=ButtonVariant::Ghost on_click=Callback::new(move |_| close.run(()))>"Abbrechen"</Button>
        </GoalEditor>
    }
}

/// The text fields of a goal's editor, next to the goal they belong to.
#[derive(Clone, Copy)]
struct GoalForm {
    goal: Signal<SavingsGoal>,
    name: RwSignal<String>,
    target: RwSignal<String>,
    priority: RwSignal<String>,
    error: RwSignal<Option<String>>,
}

impl GoalForm {
    fn new(goal: Signal<SavingsGoal>) -> Self {
        let form = Self {
            goal,
            name: RwSignal::new(String::new()),
            target: RwSignal::new(String::new()),
            priority: RwSignal::new(String::new()),
            error: RwSignal::new(None),
        };
        Effect::new(move |_| {
            let goal = goal.get();
            let amount = goal.target.amount;
            form.name.set(goal.name);
            form.target.set(if amount.is_zero() {
                String::new()
            } else {
                short_amount(amount)
            });
            form.priority.set(goal.priority.to_string());
        });
        form
    }

    /// The goal with what the fields say. An empty field is fine as long as
    /// the goal has nothing there either.
    fn read(&self) -> Result<SavingsGoal, &'static str> {
        let mut goal = self.goal.get_untracked();
        let name = self.name.get_untracked().trim().to_owned();
        if name.is_empty() && !goal.name.is_empty() {
            return Err("Bitte einen Namen eingeben.");
        }
        goal.name = name;
        let target = self.target.get_untracked();
        if !(target.trim().is_empty() && goal.target.amount.is_zero()) {
            goal.target.amount = parse_amount(&target)
                .map(|v| v.round_dp(2).normalize())
                .filter(|v| *v > Decimal::ZERO)
                .ok_or(TARGET_HINT)?;
        }
        if let Ok(priority) = self.priority.get_untracked().parse() {
            goal.priority = priority;
        }
        Ok(goal)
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
    let apply = move || match form.read() {
        Ok(goal) => {
            form.error.set(None);
            change.run(goal);
            true
        }
        Err(e) => {
            form.error.set(Some(e.into()));
            false
        }
    };
    let priorities: Vec<(String, String)> = (1..=LOWEST_PRIORITY)
        .map(|p| (p.to_string(), p.to_string()))
        .collect();
    let currency = form.goal.with_untracked(|g| g.target.currency);
    let symbol = short_money(&Money::zero(currency))
        .trim_start_matches("0 ")
        .to_owned();
    view! {
        <form
            class="grid gap-5 rounded-lg border p-4 sm:grid-cols-[2fr_1.2fr_1fr]"
            on:change=move |_| { apply(); }
            on:submit=move |ev| {
                ev.prevent_default();
                if apply() {
                    submit.run(());
                }
            }
        >
            <Field label="Name" r#for=format!("goal-name-{id}")>
                <Input id=format!("goal-name-{id}") value=form.name placeholder="z. B. Urlaub" />
            </Field>
            <Field label=format!("Zielbetrag in {symbol}") r#for=format!("goal-target-{id}")>
                <Input id=format!("goal-target-{id}") value=form.target placeholder="1.000" />
            </Field>
            <Field label="Priorität" r#for=format!("goal-priority-{id}")>
                <Select id=format!("goal-priority-{id}") value=form.priority options=priorities />
            </Field>
            <div class="sm:col-span-3">
                <GoalAccounts savings goal=form.goal summary change />
            </div>
            <Show when=move || form.error.with(Option::is_some)>
                <div class="sm:col-span-3"><ErrorAlert message=form.error.into() /></div>
            </Show>
            <div class="flex gap-2 sm:col-span-3">{children()}</div>
        </form>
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

/// Moving a list row takes the focus from the control that moved it.
fn focus_later(ids: [String; 2]) {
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
        ev.prevent_default();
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
    let release = move |commit: bool| {
        let Some(d) = drag.get_untracked() else { return };
        drag.set(None);
        let mut ids = used.get_untracked();
        let to = d.to(ids.len());
        if commit && to != d.from && d.from < ids.len() {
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
            focus_later([format!("goal-{goal_id}-use-{id}"), String::new()]);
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
                    ("down", "↓", format!("{name} nach unten"))
                } else {
                    ("up", "↑", format!("{name} nach oben"))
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
                        on:pointerup=move |_| release(true)
                        on:pointercancel=move |_| release(false)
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
                            {archived.then_some(" (archiviert)")}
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
            <div class="text-sm leading-none font-medium">"Konten"</div>
            <Show when=move || used.with(|l| l.len() > 1)>
                <p class="text-muted-foreground text-sm">"Das oberste Konto wird zuerst verwendet."</p>
            </Show>
            <ul>
                <For each=move || rows.get() key=|id| *id let:id>{row(id)}</For>
            </ul>
            <Show when=move || rows.with(Vec::is_empty)>
                <p class="text-muted-foreground text-sm">"Noch kein passendes Konto."</p>
            </Show>
        </div>
    }
}

/// What an account's money is for: one bar in the colours of the goals.
/// Nothing for an account that has no money or cannot be planned with.
#[component]
pub fn AccountSplit(
    savings: Savings,
    account_id: Uuid,
    /// The large bar of the account's own page, which always shows what is free.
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
        let label = parts
            .iter()
            .map(|(goal, amount)| format!("{} {}", goal.name, short_money(amount)))
            .collect::<Vec<_>>()
            .join(", ");
        let bar = parts
            .iter()
            .map(|(goal, amount)| format!("{}; {}", goal_color(goal), width(amount.amount, value.amount)))
            .collect();
        let class = if large {
            "h-8 rounded-lg"
        } else {
            "h-2 rounded-full"
        };
        Some(view! {
            <div class="grid gap-2">
                {stacked_bar(bar, class, label)}
                <div class="flex flex-wrap gap-x-5 gap-y-1 text-sm">
                    {parts.iter().map(|(goal, amount)| {
                        legend_item(goal_color(goal), format!("{} {}", goal.name, short_money(amount)))
                    }).collect_view()}
                    {(large || left > Decimal::ZERO).then(|| {
                        legend_item(String::new(), format!("Frei {}", short_money(&Money::new(left, value.currency))))
                    })}
                </div>
            </div>
        })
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
                        .flat_map(|(_, ids)| {
                            let shares = savings.shares(&account, WeightingMode::ByTarget, ids);
                            weigh(ids, shares)
                        })
                        .collect()
                })
            });
        }
        weighting.mode = mode;
        savings.set_weighting(account_id, weighting);
        savings.save_weighting(account_id);
    };
    view! {
        <Show when=move || levels.with(|l| !l.is_empty())>
            <Card>
                <CardHeader>
                    <CardTitle>"Sparziele"</CardTitle>
                </CardHeader>
                <CardContent class="grid gap-7">
                    <ErrorAlert message=savings.error.into() />
                    <AccountSplit savings account_id large=true />
                    <Show when=move || shared.get() && can_edit>
                        <div>
                            {segmented_with(
                                mode.into(),
                                select,
                                vec![
                                    (WeightingMode::ByTarget, "Nach Zielbetrag"),
                                    (WeightingMode::Custom, "Eigene Gewichtung"),
                                ],
                                "Aufteilung",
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
    // The shares when a drag began: the others keep the ratio they had then,
    // even after passing through zero.
    let before = StoredValue::new(None::<Vec<u8>>);
    let slide = move |position: usize, value: u8| {
        let from = before.get_value().unwrap_or_else(|| shares.get_untracked());
        let new = ids.with_value(|ids| weigh(ids, rebalance(&from, position, value)));
        before.set_value(Some(from));
        let Some(account) = untrack(|| savings.account(account_id)) else {
            return;
        };
        let mut weighting = account.goal_weighting;
        weighting
            .weights
            .retain(|w| new.iter().all(|n| n.goal_id != w.goal_id));
        weighting.weights.extend(new);
        savings.set_weighting(account_id, weighting);
    };
    let settle = move || {
        before.set_value(None);
        savings.save_weighting(account_id);
    };
    ids.get_value()
        .into_iter()
        .enumerate()
        .map(|(position, id)| {
            let share = move || shares.with(|s| s.get(position).copied().unwrap_or(0));
            let own = move || several && mode.get() == WeightingMode::Custom;
            let color = move || savings.goal(id).as_ref().map(goal_color);
            let name = move || format!("Anteil {}", savings.goal(id).map(|g| g.name).unwrap_or_default());
            view! {
                <div class="grid gap-2.5">
                    <GoalProgress savings summary=Signal::derive(move || savings.summary(id))>
                        <Show when=move || several && !own()>
                            <span class="text-muted-foreground shrink-0 text-sm tabular-nums">
                                {move || format!("Anteil {} %", share())}
                            </span>
                        </Show>
                    </GoalProgress>
                    <Show when=own>
                        <div class="bg-muted flex items-center gap-4 rounded-lg px-4 py-1 text-sm" style=color>
                            <span>"Anteil"</span>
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
                            <output class="w-12 text-right font-medium tabular-nums">{move || format!("{} %", share())}</output>
                        </div>
                    </Show>
                </div>
            }
        })
        .collect_view()
}

/// The goals on the start page, one bar each.
#[component]
pub fn GoalsGlance(goals: Vec<SavingsGoalSummary>) -> impl IntoView {
    goals
        .into_iter()
        .map(|s| {
            view! {
                <div class="grid gap-1.5 text-sm">
                    <div class="flex items-baseline justify-between gap-2">
                        <span class="truncate">{s.goal.name.clone()}</span>
                        <span class="font-medium whitespace-nowrap tabular-nums">{short_money(&s.saved)}</span>
                    </div>
                    {goal_bar(&s)}
                    <div class="text-muted-foreground text-xs tabular-nums">{goal_status(&s)}</div>
                </div>
            }
        })
        .collect_view()
}

#[cfg(test)]
mod tests {
    use super::*;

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
