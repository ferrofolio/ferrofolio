//! Bank connections (Enable Banking) on the Konten page.

use ferrofolio_types::banking::{
    Bank, BankConnection, ConnectionStatus, StartConnection, StartedConnection, SyncReport,
};
use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;

use super::investments::local_time;
use crate::api;
use crate::ui::{
    Badge, BadgeVariant, Button, ButtonSize, ButtonVariant, Card, CardContent, CardDescription, CardHeader,
    CardTitle, ErrorAlert, Field, Input, Select,
};

const COUNTRIES: [(&str, &str); 8] = [
    ("DE", "Deutschland"),
    ("AT", "Österreich"),
    ("NL", "Niederlande"),
    ("BE", "Belgien"),
    ("FR", "Frankreich"),
    ("ES", "Spanien"),
    ("IT", "Italien"),
    ("FI", "Finnland"),
];

/// `bank=connected` or `bank_error=…` in the hash route, set by the server
/// after the bank's login.
fn outcome_from_hash() -> Option<Result<(), String>> {
    let hash = window().location().hash().ok()?;
    let (_, query) = hash.split_once('?')?;
    for (k, v) in query.split('&').filter_map(|kv| kv.split_once('=')) {
        match k {
            "bank" if v == "connected" => return Some(Ok(())),
            "bank_error" => {
                return Some(Err(match v {
                    "denied" => "Die Bank hat den Zugriff nicht freigegeben.".into(),
                    "expired" => {
                        "Die Anmeldung bei der Bank ist abgelaufen. Bitte noch einmal verbinden.".into()
                    }
                    _ => "Die Verbindung zur Bank ist fehlgeschlagen.".into(),
                }));
            }
            _ => {}
        }
    }
    None
}

/// Where the bank's login sends the browser back: this page.
fn return_to() -> Option<String> {
    let l = window().location();
    Some(format!("{}{}#/konten", l.origin().ok()?, l.pathname().ok()?))
}

async fn start(pid: Uuid, bank_name: String, country: String) -> Result<(), api::Error> {
    let req = StartConnection {
        bank_name,
        country,
        return_to: return_to(),
    };
    let started: StartedConnection =
        api::post(&format!("/api/v1/portfolios/{pid}/connections"), &req).await?;
    let _ = window().location().set_href(&started.url);
    Ok(())
}

#[component]
pub fn BankConnections(pid: Uuid, can_edit: bool, reload_accounts: Callback<()>) -> impl IntoView {
    let version = RwSignal::new(0u32);
    let connections = LocalResource::new(move || {
        version.track();
        async move { api::get::<Vec<BankConnection>>(&format!("/api/v1/portfolios/{pid}/connections")).await }
    });
    let reload = Callback::new(move |_: ()| {
        version.update(|v| *v += 1);
        reload_accounts.run(());
    });
    let adding = RwSignal::new(false);
    let message = RwSignal::new(None::<String>);
    let error = RwSignal::new(None::<String>);
    match outcome_from_hash() {
        Some(Ok(())) => message.set(Some(
            "Bank verbunden. Kontostände und Umsätze werden gerade abgerufen.".into(),
        )),
        Some(Err(e)) => error.set(Some(e)),
        None => {}
    }
    view! {
        <Card>
            <CardHeader>
                <div class="flex flex-wrap items-start justify-between gap-3">
                    <div class="grid min-w-0 flex-1 basis-56 gap-1.5">
                        <CardTitle>"Bankverbindungen"</CardTitle>
                        <CardDescription>"Kontostände und Umsätze automatisch über Enable Banking"</CardDescription>
                    </div>
                    <Show when=move || can_edit>
                        <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(move |_| adding.update(|a| *a = !*a))>
                            {move || if adding.get() { "Abbrechen" } else { "Bank verbinden" }}
                        </Button>
                    </Show>
                </div>
            </CardHeader>
            <CardContent class="grid gap-3">
                {move || message.get().map(|m| view! {
                    <div role="status" class="rounded-lg border px-4 py-3 text-sm">{m}</div>
                })}
                <ErrorAlert message=error.into() />
                {move || adding.get().then(|| view! { <ConnectForm pid /> })}
                {move || match connections.get() {
                    None => view! { <p class="text-muted-foreground text-sm">"Lade …"</p> }.into_any(),
                    Some(Err(e)) => view! { <p class="text-destructive text-sm">{e.message}</p> }.into_any(),
                    Some(Ok(list)) if list.is_empty() => view! {
                        <p class="text-muted-foreground text-sm">"Noch keine Bank verbunden."</p>
                    }.into_any(),
                    Some(Ok(list)) => list
                        .into_iter()
                        .map(|c| view! { <ConnectionRow pid connection=c can_edit reload message error /> })
                        .collect_view()
                        .into_any(),
                }}
            </CardContent>
        </Card>
    }
}

#[component]
fn ConnectionRow(
    pid: Uuid,
    connection: BankConnection,
    can_edit: bool,
    reload: Callback<()>,
    message: RwSignal<Option<String>>,
    error: RwSignal<Option<String>>,
) -> impl IntoView {
    let cid = connection.id;
    let busy = RwSignal::new(false);
    let now = chrono::DateTime::from_timestamp_millis(js_sys::Date::now() as i64).unwrap_or_default();
    let days_left = connection.valid_until.map(|v| (v - now).num_days());
    let (badge, variant) = match connection.status {
        ConnectionStatus::Active if days_left.is_some_and(|d| d < 14) => {
            ("läuft bald ab", BadgeVariant::Destructive)
        }
        ConnectionStatus::Active => ("aktiv", BadgeVariant::Secondary),
        ConnectionStatus::Expired => ("abgelaufen", BadgeVariant::Destructive),
        ConnectionStatus::Error | ConnectionStatus::Pending => ("Fehler", BadgeVariant::Destructive),
    };
    let details = [
        connection
            .valid_until
            .map(|v| format!("Zugriff bis {}", v.format("%d.%m.%Y"))),
        connection
            .last_sync_at
            .map(|t| format!("zuletzt abgerufen {}", local_time(&t))),
        connection
            .paused_until
            .map(|t| format!("pausiert bis {}", local_time(&t))),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let accounts = connection
        .accounts
        .iter()
        .map(|a| a.name.clone())
        .collect::<Vec<_>>()
        .join(", ");
    let renew_needed = connection.status == ConnectionStatus::Expired || days_left.is_some_and(|d| d < 14);
    let bank = connection.bank_name.clone();
    let country = connection.bank_country.clone();
    let sync = move |_| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            match api::post::<_, SyncReport>(&format!("/api/v1/portfolios/{pid}/connections/{cid}/sync"), &())
                .await
            {
                Ok(r) => {
                    let _ = message.try_set(Some(match r.bookings {
                        0 => "Abgerufen, keine neuen Umsätze.".to_owned(),
                        1 => "Abgerufen, 1 neuer Umsatz.".to_owned(),
                        n => format!("Abgerufen, {n} neue Umsätze."),
                    }));
                    let _ = error.try_set(None);
                }
                Err(e) => {
                    let _ = error.try_set(Some(e.message));
                }
            }
            let _ = busy.try_set(false);
            let _ = reload.try_run(());
        });
    };
    let renew = move |_| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        let (bank, country) = (bank.clone(), country.clone());
        spawn_local(async move {
            if let Err(e) = start(pid, bank, country).await {
                let _ = error.try_set(Some(e.message));
                let _ = busy.try_set(false);
            }
        });
    };
    let disconnect = move |_| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            match api::delete(&format!("/api/v1/portfolios/{pid}/connections/{cid}")).await {
                Ok(()) => {
                    let _ = message.try_set(Some(
                        "Verbindung getrennt. Die Konten bleiben mit ihren Daten erhalten.".into(),
                    ));
                }
                Err(e) => {
                    let _ = error.try_set(Some(e.message));
                }
            }
            let _ = busy.try_set(false);
            let _ = reload.try_run(());
        });
    };
    view! {
        <div class="grid gap-2 rounded-lg border p-3">
            <div class="flex flex-wrap items-center justify-between gap-2">
                <div class="flex min-w-0 items-center gap-2">
                    <span class="truncate font-medium">{connection.bank_name.clone()}</span>
                    <Badge variant=variant>{badge}</Badge>
                </div>
                <Show when=move || can_edit>
                    <div class="flex flex-wrap gap-1">
                        {(!renew_needed).then(|| view! {
                            <Button variant=ButtonVariant::Outline size=ButtonSize::Sm disabled=busy on_click=Callback::new(sync)>"Jetzt abrufen"</Button>
                        })}
                        <Button variant=if renew_needed { ButtonVariant::Default } else { ButtonVariant::Ghost } size=ButtonSize::Sm disabled=busy on_click=Callback::new(renew.clone())>"Erneuern"</Button>
                        <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm disabled=busy on_click=Callback::new(disconnect)>"Trennen"</Button>
                    </div>
                </Show>
            </div>
            <div class="text-muted-foreground text-xs">{details}</div>
            {(!accounts.is_empty()).then(|| view! { <div class="text-sm">{accounts}</div> })}
            {connection.last_error.clone().map(|e| view! { <div class="text-destructive text-xs">{e}</div> })}
        </div>
    }
}

#[component]
fn ConnectForm(pid: Uuid) -> impl IntoView {
    let country = RwSignal::new("DE".to_owned());
    let search = RwSignal::new(String::new());
    let chosen = RwSignal::new(String::new());
    let pending = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let banks = LocalResource::new(move || {
        let c = country.get();
        async move { api::get::<Vec<Bank>>(&format!("/api/v1/banks?country={c}")).await }
    });
    let countries: Vec<(String, String)> = COUNTRIES
        .iter()
        .map(|(c, n)| ((*c).to_owned(), (*n).to_owned()))
        .collect();
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if pending.get_untracked() {
            return;
        }
        let bank = chosen.get_untracked();
        if bank.is_empty() {
            error.set(Some("Bitte eine Bank auswählen.".into()));
            return;
        }
        pending.set(true);
        let country = country.get_untracked();
        spawn_local(async move {
            if let Err(e) = start(pid, bank, country).await {
                let _ = error.try_set(Some(e.message));
                let _ = pending.try_set(false);
            }
        });
    };
    view! {
        <form class="bg-muted/40 grid gap-3 rounded-md border p-3 sm:grid-cols-2 sm:items-end" on:submit=submit>
            <Field label="Land" r#for="eb_country"><Select id="eb_country" value=country options=countries /></Field>
            <Field label="Suche" r#for="eb_search"><Input id="eb_search" value=search placeholder="z. B. Sparkasse" /></Field>
            <div class="sm:col-span-2">
                {move || match banks.get() {
                    None => view! { <p class="text-muted-foreground text-sm">"Lade Banken …"</p> }.into_any(),
                    Some(Err(e)) => view! { <p class="text-destructive text-sm">{e.message}</p> }.into_any(),
                    Some(Ok(list)) => {
                        let needle = search.get().to_lowercase();
                        let shown: Vec<Bank> = list
                            .into_iter()
                            .filter(|b| needle.is_empty() || b.name.to_lowercase().contains(&needle))
                            .take(50)
                            .collect();
                        if shown.is_empty() {
                            return view! { <p class="text-muted-foreground text-sm">"Keine Bank gefunden."</p> }.into_any();
                        }
                        view! {
                            <div class="grid max-h-64 gap-1 overflow-y-auto" role="listbox" aria-label="Banken">
                                {shown.into_iter().map(|b| {
                                    let name = b.name.clone();
                                    let selected = Signal::derive({
                                        let name = name.clone();
                                        move || chosen.get() == name
                                    });
                                    let days = b.max_consent_days.map(|d| format!("Zugriff bis {d} Tage")).unwrap_or_default();
                                    view! {
                                        <button
                                            type="button"
                                            role="option"
                                            aria-selected=move || selected.get().to_string()
                                            class=move || format!(
                                                "flex items-center justify-between gap-2 rounded-md border px-3 py-2 text-left text-sm {}",
                                                if selected.get() { "border-primary bg-background" } else { "hover:bg-background" },
                                            )
                                            on:click={
                                                let name = name.clone();
                                                move |_| chosen.set(name.clone())
                                            }
                                        >
                                            <span class="truncate">{b.name.clone()}</span>
                                            <span class="text-muted-foreground shrink-0 text-xs">{days}</span>
                                        </button>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }
                }}
            </div>
            <p class="text-muted-foreground text-xs sm:col-span-2">
                "Du meldest dich bei deiner Bank an und gibst den Lesezugriff frei. Konten mit gleicher IBAN werden übernommen, die übrigen neu angelegt."
            </p>
            <div class="sm:col-span-2"><ErrorAlert message=error.into() /></div>
            <div class="sm:col-span-2"><Button submit=true size=ButtonSize::Sm disabled=pending>"Weiter zur Bank"</Button></div>
        </form>
    }
}
