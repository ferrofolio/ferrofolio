//! Interest and bookings on the detail page of a cash account.

use ferrofolio_types::portfolio::{
    Account, Booking, BookingKind, CreateBooking, InterestPeriod, InterestSummary, InterestTerms,
    UpdateAccount,
};
use ferrofolio_types::{Currency, InterestInterval};
use leptos::prelude::*;
use leptos::task::spawn_local;
use rust_decimal::Decimal;
use uuid::Uuid;

use super::dashboard::{chrono_date, from_key, key};
use super::detail::InlineForm;
use crate::api;
use crate::format::{edit_amount, money, parse_amount};
use crate::ui::{
    Badge, BadgeVariant, Button, ButtonSize, ButtonVariant, Card, CardContent, CardDescription, CardHeader,
    CardTitle, ErrorAlert, Field, Input, Select,
};

/// The inline forms of the interest and bookings cards, kept at page level
/// like the balance form, so a reload keeps their drafts.
#[derive(Clone, Copy)]
pub struct AccountForms {
    pub interest: InlineForm,
    pub booking: InlineForm,
}

impl AccountForms {
    pub fn new() -> Self {
        Self {
            interest: InlineForm::new(),
            booking: InlineForm::new(),
        }
    }
}

pub fn interval_label(i: InterestInterval) -> &'static str {
    match i {
        InterestInterval::Monthly => "monatlich",
        InterestInterval::Quarterly => "quartalsweise",
        InterestInterval::HalfYearly => "halbjährlich",
        InterestInterval::Yearly => "jährlich",
    }
}

fn booking_label(k: BookingKind) -> &'static str {
    match k {
        BookingKind::Interest => "Zinsen",
        BookingKind::Deposit => "Einzahlung",
        BookingKind::Withdrawal => "Auszahlung",
        BookingKind::Fee => "Gebühr",
    }
}

/// `2.75` → `2,75 %`.
pub fn rate_text(rate: Decimal) -> String {
    format!("{} %", rate.normalize().to_string().replace('.', ","))
}

fn period_text(p: &InterestPeriod) -> String {
    format!("{} – {}", p.start.format("%d.%m."), p.end.format("%d.%m.%Y"))
}

/// A checkbox bound to a draft field ("1" = checked).
fn checkbox(id: &'static str, label: &'static str, value: RwSignal<String>) -> impl IntoView {
    view! {
        <label for=id class="flex items-center gap-2 text-sm select-none">
            <input
                id=id
                type="checkbox"
                class="accent-primary size-4"
                prop:checked=move || !value.get().is_empty()
                on:change=move |ev| value.set(if event_target_checked(&ev) { "1".into() } else { String::new() })
            />
            {label}
        </label>
    }
}

fn row(label: impl Into<String>, value: String) -> impl IntoView {
    let label = label.into();
    view! {
        <dt class="text-muted-foreground">{label}</dt>
        <dd class="text-right font-medium tabular-nums">{value}</dd>
    }
}

#[component]
pub fn InterestCard(
    pid: Uuid,
    aid: Uuid,
    summary: InterestSummary,
    can_edit: bool,
    reload: Callback<()>,
) -> impl IntoView {
    let form = expect_context::<AccountForms>().interest;
    let open = form.open;
    let terms = summary.terms;
    let edit = move |_| {
        let was_open = open.get_untracked();
        form.toggle();
        if !was_open {
            let t = terms.unwrap_or(InterestTerms {
                rate: Decimal::ZERO,
                interval: InterestInterval::Monthly,
                auto_book: false,
            });
            if terms.is_some() {
                form.field(0).set(edit_amount(t.rate));
            }
            form.field(1).set(key(&t.interval));
            form.field(2)
                .set(if t.auto_book { "1".into() } else { String::new() });
        }
    };
    let mut rows: Vec<(String, String)> = Vec::new();
    if let Some(t) = terms {
        rows.push(("Zinssatz".into(), format!("{} p. a.", rate_text(t.rate))));
        rows.push(("Gutschrift".into(), interval_label(t.interval).into()));
        rows.push((
            "Buchung".into(),
            if t.auto_book { "automatisch" } else { "von Hand" }.into(),
        ));
        if let (Some(a), Some(c)) = (&summary.accrued, &summary.current) {
            rows.push((
                "Aufgelaufen seit".to_owned() + &c.start.format(" %d.%m.").to_string(),
                money(a),
            ));
            rows.push((
                format!("Voraussichtlich zum {}", c.end.format("%d.%m.")),
                money(&c.estimate),
            ));
        }
        if let Some(y) = &summary.yearly_estimate {
            rows.push(("Pro Jahr beim jetzigen Stand".into(), money(y)));
        }
    }
    rows.push(("Erhalten, 12 Monate".into(), money(&summary.received_12m)));
    rows.push(("Erhalten, gesamt".into(), money(&summary.received)));
    if !summary.taxes.amount.is_zero() {
        rows.push(("Davon Steuern".into(), money(&summary.taxes)));
    }
    let effective = summary.effective_rate.map(rate_text);
    view! {
        <Card>
            <CardHeader>
                <div class="flex flex-wrap items-start justify-between gap-3">
                    <div class="grid min-w-0 flex-1 basis-40 gap-1.5">
                        <CardTitle>"Zinsen"</CardTitle>
                        <CardDescription>
                            {if terms.is_some() { "Auf den Kontostand, taggenau (act/365)" } else { "Noch kein Zinssatz hinterlegt" }}
                        </CardDescription>
                    </div>
                    <Show when=move || can_edit>
                        <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(edit)>
                            {move || if open.get() { "Abbrechen" } else if terms.is_some() { "Ändern" } else { "Hinterlegen" }}
                        </Button>
                    </Show>
                </div>
            </CardHeader>
            <CardContent class="grid gap-4">
                {move || open.get().then(|| view! {
                    <InterestForm pid aid form done=form.done(reload) has_terms=terms.is_some() />
                })}
                {effective.map(|e| view! {
                    <div class="grid gap-1 rounded-lg border p-3">
                        <div class="text-muted-foreground text-xs">"Effektive Rendite, 12 Monate"</div>
                        <div class="text-xl font-semibold tabular-nums">{format!("{e} p. a.")}</div>
                        <div class="text-muted-foreground text-xs">"Gebuchte Zinsen im Verhältnis zum durchschnittlichen Kontostand"</div>
                    </div>
                })}
                <dl class="grid grid-cols-[auto_1fr] gap-x-4 gap-y-2 text-sm">
                    {rows.into_iter().map(|(k, v)| row(k, v)).collect_view()}
                </dl>
            </CardContent>
        </Card>
    }
}

#[component]
fn InterestForm(
    pid: Uuid,
    aid: Uuid,
    form: InlineForm,
    done: Callback<()>,
    has_terms: bool,
) -> impl IntoView {
    let [rate, interval, auto] = [form.field(0), form.field(1), form.field(2)];
    let pending = form.pending;
    let error = form.error;
    let options: Vec<(String, String)> = [
        InterestInterval::Monthly,
        InterestInterval::Quarterly,
        InterestInterval::HalfYearly,
        InterestInterval::Yearly,
    ]
    .iter()
    .map(|i| (key(i), interval_label(*i).to_owned()))
    .collect();
    let send = move |interest: Option<InterestTerms>| {
        pending.set(true);
        spawn_local(async move {
            let req = UpdateAccount {
                interest: Some(interest),
                ..Default::default()
            };
            match api::patch::<_, Account>(&format!("/api/v1/portfolios/{pid}/accounts/{aid}"), &req).await {
                Ok(_) => {
                    let _ = pending.try_set(false);
                    let _ = done.try_run(());
                }
                Err(e) => {
                    let _ = error.try_set(Some(e.message));
                    let _ = pending.try_set(false);
                }
            }
        });
    };
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if pending.get_untracked() {
            return;
        }
        let Some(r) = parse_amount(&rate.get_untracked()) else {
            error.set(Some("Bitte einen Zinssatz eingeben, z. B. 2,75".into()));
            return;
        };
        let Some(i) = from_key::<InterestInterval>(&interval.get_untracked()) else {
            return;
        };
        send(Some(InterestTerms {
            rate: r,
            interval: i,
            auto_book: !auto.get_untracked().is_empty(),
        }));
    };
    let remove = move |_| {
        if !pending.get_untracked() {
            send(None);
        }
    };
    view! {
        <form class="bg-muted/40 grid gap-3 rounded-md border p-3 sm:grid-cols-2 sm:items-end" on:submit=submit>
            <Field label="Zinssatz (% p. a.)" r#for="int_rate"><Input id="int_rate" value=rate placeholder="2,75" required=true /></Field>
            <Field label="Gutschrift" r#for="int_interval"><Select id="int_interval" value=interval options=options /></Field>
            <div class="grid gap-1 sm:col-span-2">
                {checkbox("int_auto", "Zinsen automatisch buchen", auto)}
                <p class="text-muted-foreground text-xs">
                    "Am Ende jeder Periode aus den Kontoständen berechnet; der Kontostand steigt um die Zinsen, solange kein neuerer eingetragen ist. Frühere Perioden werden nicht nachgebucht."
                </p>
            </div>
            <div class="sm:col-span-2"><ErrorAlert message=error.into() /></div>
            <div class="flex flex-wrap gap-2 sm:col-span-2">
                <Button submit=true size=ButtonSize::Sm disabled=pending>"Speichern"</Button>
                <Show when=move || has_terms>
                    <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm disabled=pending on_click=Callback::new(remove)>"Zinsen entfernen"</Button>
                </Show>
            </div>
        </form>
    }
}

#[component]
pub fn Bookings(
    pid: Uuid,
    aid: Uuid,
    currency: Currency,
    bookings: Vec<Booking>,
    /// The last interest period, to offer booking what it earned.
    previous: Option<InterestPeriod>,
    can_edit: bool,
    reload: Callback<()>,
) -> impl IntoView {
    let form = expect_context::<AccountForms>().booking;
    let open = form.open;
    let error = RwSignal::new(None::<String>);
    let empty = bookings.is_empty();
    // Offer the last period's interest when nothing was booked for it.
    let suggestion = previous.filter(|p| p.booked.is_none() && p.estimate.amount > Decimal::ZERO);
    let prefill = move |p: &InterestPeriod| {
        form.toggle();
        form.field(0).set(key(&BookingKind::Interest));
        form.field(1).set(p.end.format("%Y-%m-%d").to_string());
        form.field(2).set(edit_amount(p.estimate.amount));
        form.field(5).set("1".into());
    };
    view! {
        <Card>
            <CardHeader>
                <div class="flex flex-wrap items-start justify-between gap-3">
                    <div class="grid min-w-0 flex-1 basis-56 gap-1.5">
                        <CardTitle>"Buchungen"</CardTitle>
                        <CardDescription>"Zinsen, Ein- und Auszahlungen, Gebühren"</CardDescription>
                    </div>
                    <Show when=move || can_edit>
                        <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(move |_| {
                            let was_open = open.get_untracked();
                            form.toggle();
                            if !was_open {
                                form.field(0).set(key(&BookingKind::Interest));
                                form.field(5).set("1".into());
                            }
                        })>
                            {move || if open.get() { "Abbrechen" } else { "Buchung hinzufügen" }}
                        </Button>
                    </Show>
                </div>
            </CardHeader>
            <CardContent class="grid gap-1">
                {suggestion.filter(|_| can_edit).map(|p| {
                    let text = format!("Zinsen für {} buchen: etwa {}", period_text(&p), money(&p.estimate));
                    view! {
                        <Show when=move || !open.get()>
                            <button
                                type="button"
                                class="bg-muted/40 hover:bg-muted mb-2 rounded-md border border-dashed px-3 py-2 text-left text-sm"
                                on:click={
                                    let p = p.clone();
                                    move |_| prefill(&p)
                                }
                            >{text.clone()}</button>
                        </Show>
                    }
                })}
                {move || open.get().then(|| view! {
                    <BookingForm pid aid currency form done=form.done(reload) />
                })}
                <ErrorAlert message=error.into() />
                <Show when=move || empty><p class="text-muted-foreground text-sm">"Noch keine Buchungen."</p></Show>
                {bookings.into_iter().map(|b| {
                    let bid = b.id;
                    let delete = move |_| {
                        spawn_local(async move {
                            match api::delete(&format!("/api/v1/portfolios/{pid}/accounts/{aid}/bookings/{bid}")).await {
                                Ok(()) => { let _ = reload.try_run(()); }
                                Err(e) => { let _ = error.try_set(Some(e.message)); }
                            }
                        });
                    };
                    let extras = [
                        b.counterparty.clone(),
                        b.taxes.map(|t| format!("Steuern {}", money(&t))),
                        (b.source == "calculated").then(|| "automatisch berechnet".to_owned()),
                        (b.source == "enable_banking").then(|| "von der Bank".to_owned()),
                        b.note.clone(),
                    ]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" · ");
                    let (sign, class) = if b.kind.is_credit() {
                        ("+", "text-emerald-600 dark:text-emerald-400")
                    } else {
                        ("−", "")
                    };
                    let variant = match b.kind {
                        BookingKind::Interest => BadgeVariant::Default,
                        BookingKind::Deposit => BadgeVariant::Secondary,
                        _ => BadgeVariant::Outline,
                    };
                    let day = b.day.format("%d.%m.%Y").to_string();
                    view! {
                        <div class="hover:bg-muted/50 -mx-2 flex items-center justify-between gap-3 rounded-md px-2 py-2.5">
                            <div class="flex min-w-0 items-center gap-3">
                                <div class="text-muted-foreground hidden w-20 shrink-0 text-xs tabular-nums sm:block">{day.clone()}</div>
                                <div class="min-w-0">
                                    <Badge variant=variant>{booking_label(b.kind)}</Badge>
                                    <div class="text-muted-foreground text-xs">
                                        <span class="sm:hidden">{day}{if extras.is_empty() { "" } else { " · " }}</span>
                                        {extras.clone()}
                                    </div>
                                </div>
                            </div>
                            <div class="flex shrink-0 items-center gap-1">
                                <span class=format!("text-sm font-medium tabular-nums {class}")>{format!("{sign}{}", money(&b.amount))}</span>
                                <Show when=move || can_edit>
                                    <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm on_click=Callback::new(delete)>"Löschen"</Button>
                                </Show>
                            </div>
                        </div>
                    }
                }).collect_view()}
            </CardContent>
        </Card>
    }
}

#[component]
fn BookingForm(
    pid: Uuid,
    aid: Uuid,
    currency: Currency,
    form: InlineForm,
    done: Callback<()>,
) -> impl IntoView {
    let [kind, date, total, taxes, note, update] = [0, 1, 2, 3, 4, 5].map(|i| form.field(i));
    let pending = form.pending;
    let error = form.error;
    let options: Vec<(String, String)> = [
        BookingKind::Interest,
        BookingKind::Deposit,
        BookingKind::Withdrawal,
        BookingKind::Fee,
    ]
    .iter()
    .map(|k| (key(k), booking_label(*k).to_owned()))
    .collect();
    let is_interest = move || kind.get() == key(&BookingKind::Interest);
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if pending.get_untracked() {
            return;
        }
        let Some(k) = from_key::<BookingKind>(&kind.get_untracked()) else {
            return;
        };
        let Some(a) = parse_amount(&total.get_untracked()) else {
            error.set(Some("Bitte einen Betrag eingeben, z. B. 42,17".into()));
            return;
        };
        let t = taxes.get_untracked();
        let t = if k != BookingKind::Interest || t.trim().is_empty() {
            None
        } else {
            match parse_amount(&t) {
                Some(t) => Some(t),
                None => {
                    error.set(Some("Bitte die Steuern als Zahl eintragen".into()));
                    return;
                }
            }
        };
        let req = CreateBooking {
            kind: k,
            day: chrono_date(&date.get_untracked()),
            amount: a,
            taxes: t,
            note: Some(note.get_untracked()).filter(|n| !n.trim().is_empty()),
            update_balance: !update.get_untracked().is_empty(),
        };
        pending.set(true);
        spawn_local(async move {
            match api::post::<_, Booking>(&format!("/api/v1/portfolios/{pid}/accounts/{aid}/bookings"), &req)
                .await
            {
                Ok(_) => {
                    let _ = pending.try_set(false);
                    let _ = done.try_run(());
                }
                Err(e) => {
                    let _ = error.try_set(Some(e.message));
                    let _ = pending.try_set(false);
                }
            }
        });
    };
    view! {
        <form class="bg-muted/40 mb-2 grid gap-3 rounded-md border p-3 sm:grid-cols-4 sm:items-end" on:submit=submit>
            <Field label="Art" r#for="bk_kind"><Select id="bk_kind" value=kind options=options /></Field>
            <Field label="Datum (leer = heute)" r#for="bk_date"><Input id="bk_date" kind="date" value=date /></Field>
            <Field label=format!("Betrag ({currency})") r#for="bk_amount"><Input id="bk_amount" value=total placeholder="42,17" required=true /></Field>
            <Show when=is_interest fallback=|| view! { <div class="hidden sm:block"></div> }>
                <Field label="Steuern" r#for="bk_taxes"><Input id="bk_taxes" value=taxes placeholder="0" /></Field>
            </Show>
            <div class="sm:col-span-2"><Field label="Notiz" r#for="bk_note"><Input id="bk_note" value=note /></Field></div>
            <div class="sm:col-span-2">{checkbox("bk_update", "Kontostand anpassen", update)}</div>
            <div class="sm:col-span-4"><ErrorAlert message=error.into() /></div>
            <div class="sm:col-span-4"><Button submit=true size=ButtonSize::Sm disabled=pending>"Speichern"</Button></div>
        </form>
    }
}

/// Short figure for the header line, e.g. "2,75 % p. a.".
pub fn badge_text(terms: &InterestTerms) -> String {
    format!(
        "{} p. a. {}",
        rate_text(terms.rate),
        interval_label(terms.interval)
    )
}
