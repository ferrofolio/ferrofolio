//! Bank connections (Enable Banking) on the Konten page.

use ferrofolio_types::banking::{
    Bank, BankConnection, ConnectionStatus, Disconnected, EnableBankingApp, EnableBankingSetup, OpenConsent,
    SaveEnableBankingApp, StartConnection, StartedConnection, SyncReport,
};
use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;

use super::investments::local_time;
use crate::api;
use crate::problem::{Problem, backend_message};
use crate::ui::{
    Badge, BadgeVariant, Button, ButtonSize, ButtonVariant, Card, CardContent, CardDescription, CardHeader,
    CardTitle, ErrorAlert, Field, Input, ProblemAlert, Select,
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

/// `bank=connected&connection={id}` or `bank_error=…` in the hash route,
/// set by the server after the bank's login.
fn outcome_from_hash() -> Option<Result<Option<Uuid>, Problem>> {
    let hash = window().location().hash().ok()?;
    let (route, query) = hash.split_once('?')?;
    // Read once: a reload must not report the login again.
    let _ = window()
        .history()
        .and_then(|h| h.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(route)));
    let params: Vec<(&str, &str)> = query.split('&').filter_map(|kv| kv.split_once('=')).collect();
    for &(k, v) in &params {
        match k {
            "bank" if v == "connected" => {
                let id = params
                    .iter()
                    .find(|(k, _)| *k == "connection")
                    .and_then(|(_, v)| Uuid::parse_str(v).ok());
                return Some(Ok(id));
            }
            "bank_error" => {
                return Some(Err(match v {
                    "denied" => "Die Bank hat den Zugriff nicht freigegeben.".into(),
                    "expired" => {
                        "Die Anmeldung bei der Bank ist abgelaufen. Bitte noch einmal verbinden.".into()
                    }
                    _ => Problem::in_log(
                        "Die Verbindung zur Bank ist fehlgeschlagen. Den Grund nennt das Log des Backends.",
                        "connecting a bank failed",
                    ),
                }));
            }
            _ => {}
        }
    }
    None
}

pub async fn sleep(ms: i32) {
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
    });
    let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
}

/// A connection that was just made, before its first sync settled.
fn first_sync_running(c: &BankConnection) -> bool {
    c.status == ConnectionStatus::Active && c.last_sync_at.is_none() && c.last_error.is_none()
}

/// Waits for the first sync of a new connection and reports how it went.
async fn watch_first_sync(
    pid: Uuid,
    id: Uuid,
    message: RwSignal<Option<String>>,
    error: RwSignal<Option<Problem>>,
) {
    for _ in 0..20 {
        sleep(3000).await;
        let Ok(list) =
            api::get_live::<Vec<BankConnection>>(&format!("/api/v1/portfolios/{pid}/connections")).await
        else {
            continue;
        };
        let Some(c) = list.iter().find(|c| c.id == id) else {
            return;
        };
        if first_sync_running(c) {
            continue;
        }
        match (&c.last_sync_at, &c.last_error) {
            (None, Some(e)) => {
                let _ = message.try_set(None);
                let _ = error.try_set(Some(
                    backend_message(e).prefixed("Der erste Abruf ist fehlgeschlagen"),
                ));
            }
            _ => {
                let _ = message.try_set(Some("Bank verbunden und abgerufen.".into()));
            }
        }
        return;
    }
    let _ = message.try_set(Some(
        "Der erste Abruf dauert länger. Bitte die Seite später neu laden oder „Jetzt abrufen“ nutzen.".into(),
    ));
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
    let setup_version = RwSignal::new(0u32);
    let setup = LocalResource::new(move || {
        setup_version.track();
        async move { api::get::<EnableBankingSetup>("/api/v1/enable-banking/app").await }
    });
    let has_app = move || matches!(setup.get(), Some(Ok(EnableBankingSetup { app: Some(_), .. })));
    let adding = RwSignal::new(false);
    let message = RwSignal::new(None::<String>);
    let error = RwSignal::new(None::<Problem>);
    let reload_setup = Callback::new(move |_: ()| {
        error.set(None);
        setup_version.update(|v| *v += 1);
        version.update(|v| *v += 1);
    });
    let open_consents = expect_context::<OpenConsents>().0;
    match outcome_from_hash() {
        Some(Ok(id)) => {
            message.set(Some(
                "Bank verbunden. Kontostände und Umsätze werden gerade abgerufen.".into(),
            ));
            // The first sync runs after the redirect; show its outcome.
            if let Some(id) = id {
                spawn_local(async move {
                    watch_first_sync(pid, id, message, error).await;
                    let _ = version.try_update(|v| *v += 1);
                    reload_accounts.run(());
                });
            }
        }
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
                    <Show when=move || can_edit && has_app()>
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
                {move || open_consents_notice(&open_consents.read()).map(|n| view! {
                    <div class="flex flex-wrap items-start justify-between gap-2 rounded-lg border px-4 py-3 text-sm">
                        <p role="status" class="min-w-0 flex-1 basis-56">{n}</p>
                        <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm on_click=Callback::new(move |_| open_consents.set(Vec::new()))>"Ausblenden"</Button>
                    </div>
                })}
                <ErrorAlert message=error.into() />
                {move || match setup.get() {
                    None => None,
                    Some(Err(e)) => Some(view! { <ProblemAlert problem=e /> }.into_any()),
                    Some(Ok(s)) => Some(view! { <AppSetup setup=s reload=reload_setup reload_connections=reload /> }.into_any()),
                }}
                {move || (adding.get() && has_app()).then(|| view! { <ConnectForm pid /> })}
                {move || match connections.get() {
                    None => view! { <p class="text-muted-foreground text-sm">"Lade …"</p> }.into_any(),
                    Some(Err(e)) => view! { <ProblemAlert problem=e /> }.into_any(),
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

/// Consents that could not be ended. The backend does not know them any
/// more, so they outlive the page that asked for it.
#[derive(Clone, Copy, Default)]
pub struct OpenConsents(RwSignal<Vec<OpenConsent>>);

impl OpenConsents {
    fn add(self, consents: Vec<OpenConsent>) {
        let _ = self.0.try_update(|open| open.extend(consents));
    }
}

fn open_consents_notice(open: &[OpenConsent]) -> Option<String> {
    if open.is_empty() {
        return None;
    }
    let banks: Vec<String> = open
        .iter()
        .map(|c| match c.valid_until {
            Some(v) => format!("{} (bis {})", c.bank_name, v.format("%d.%m.%Y")),
            None => c.bank_name.clone(),
        })
        .collect();
    Some(format!(
        "Der Zugriff ließ sich über Enable Banking nicht beenden und gilt womöglich noch bei: {}. \
         Viele Banken zeigen solche Zugriffe im Online-Banking an. Widerrufen kann sie dort, wer die \
         Bank verbunden hat.",
        banks.join(", ")
    ))
}

/// The user's own Enable Banking application: a guide and the form until
/// one is saved, then its status.
#[component]
fn AppSetup(
    setup: EnableBankingSetup,
    reload: Callback<()>,
    reload_connections: Callback<()>,
) -> impl IntoView {
    let editing = RwSignal::new(setup.app.is_none());
    let redirect_url = setup.redirect_url.clone();
    let app = setup.app.clone();
    move || {
        if editing.get() {
            view! {
                <AppForm
                    redirect_url=redirect_url.clone()
                    app_id=app.as_ref().map(|a| a.app_id.clone()).unwrap_or_default()
                    has_app=app.is_some()
                    on_saved=Callback::new(move |_| {
                        editing.set(false);
                        reload.run(());
                    })
                    on_cancel=Callback::new(move |_| editing.set(false))
                />
            }
            .into_any()
        } else if let Some(app) = app.clone() {
            view! { <AppStatus app redirect_url=redirect_url.clone() reload reload_connections on_edit=Callback::new(move |_| editing.set(true)) /> }
                .into_any()
        } else {
            ().into_any()
        }
    }
}

#[component]
fn AppStatus(
    app: EnableBankingApp,
    redirect_url: String,
    reload: Callback<()>,
    reload_connections: Callback<()>,
    on_edit: Callback<()>,
) -> impl IntoView {
    let open_consents = expect_context::<OpenConsents>();
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<Problem>);
    let confirm_remove = RwSignal::new(false);
    let label = match (&app.name, &app.environment) {
        (Some(n), Some(e)) => format!("{n} ({})", e.to_lowercase()),
        (Some(n), None) => n.clone(),
        _ => app.app_id.clone(),
    };
    let app_id = app.app_id.clone();
    let check = move |_| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        let req = SaveEnableBankingApp {
            app_id: app_id.clone(),
            private_key: None,
        };
        spawn_local(async move {
            match api::put::<_, EnableBankingApp>("/api/v1/enable-banking/app", &req).await {
                Ok(_) => {
                    let _ = reload.try_run(());
                }
                Err(e) => {
                    let _ = error.try_set(Some(e.into()));
                }
            }
            let _ = busy.try_set(false);
        });
    };
    let remove = move |_| {
        if !confirm_remove.get_untracked() {
            confirm_remove.set(true);
            return;
        }
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            match api::delete_with_answer::<Disconnected>("/api/v1/enable-banking/app").await {
                Ok(d) => {
                    open_consents.add(d.open_consents);
                    let _ = reload.try_run(());
                }
                Err(e) => {
                    let _ = error.try_set(Some(e.into()));
                    let _ = reload_connections.try_run(());
                }
            }
            let _ = busy.try_set(false);
        });
    };
    view! {
        <div class="grid gap-2 rounded-lg border p-3 text-sm">
            <div class="flex flex-wrap items-center justify-between gap-2">
                <div class="min-w-0">
                    <span class="text-muted-foreground">"Deine Enable-Banking-Anwendung: "</span>
                    <span class="font-medium">{label}</span>
                </div>
                <div class="flex flex-wrap gap-1">
                    <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm disabled=busy on_click=Callback::new(check)>"Erneut prüfen"</Button>
                    <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm disabled=busy on_click=Callback::new(move |_| on_edit.run(()))>"Ändern"</Button>
                    <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm disabled=busy on_click=Callback::new(remove)>
                        {move || if confirm_remove.get() { "Wirklich entfernen?" } else { "Entfernen" }}
                    </Button>
                </div>
            </div>
            <div class="text-muted-foreground text-xs">{format!("geprüft {}", local_time(&app.checked_at))}</div>
            {move || confirm_remove.get().then(|| view! {
                <p class="text-xs">"Entfernen trennt auch die Banken, die du damit verbunden hast. Die Konten bleiben."</p>
            })}
            {(app.active == Some(false)).then(|| view! {
                <p class="text-destructive text-xs">
                    "Die Anwendung ist noch nicht aktiv. Aktiviere sie im Enable-Banking-Control-Panel mit „Activate by linking accounts“ und verknüpfe dort deine Konten."
                </p>
            })}
            {(!app.redirect_registered).then(|| view! {
                <p class="text-destructive text-xs">
                    "Diese Rückleitungsadresse ist bei der Anwendung nicht eingetragen, die Bank kann dich sonst nicht zurückschicken: "
                    <code class="break-all">{redirect_url.clone()}</code>
                </p>
            })}
            <ErrorAlert message=error.into() />
        </div>
    }
}

const KEY_CLASS: &str = "border-input dark:bg-input/30 placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-ring/50 min-h-24 w-full rounded-md border bg-transparent px-3 py-2 font-mono text-xs shadow-xs outline-none focus-visible:ring-[3px]";

struct KeyFile {
    app_id: Option<String>,
    private_key: String,
}

/// Accepts the formats the backend accepts, PKCS#8 and PKCS#1.
fn is_rsa_private_key(pem: &str) -> bool {
    let Ok((label, document)) = pkcs8::SecretDocument::from_pem(pem) else {
        return false;
    };
    let key = match label {
        "PRIVATE KEY" => match pkcs8::PrivateKeyInfo::try_from(document.as_bytes()) {
            Ok(info) => info.private_key,
            Err(_) => return false,
        },
        "RSA PRIVATE KEY" => document.as_bytes(),
        _ => return false,
    };
    pkcs1::RsaPrivateKey::try_from(key).is_ok()
}

/// Enable Banking names the file after the application id. Browsers and file
/// managers add to that name, as in `{id} (1).pem`, so the id is searched for.
fn parse_key_file(name: &str, text: &str) -> Option<KeyFile> {
    const ID_LEN: usize = uuid::fmt::Hyphenated::LENGTH;
    if !is_rsa_private_key(text.trim()) {
        return None;
    }
    let app_id = name
        .char_indices()
        .filter_map(|(i, _)| name.get(i..i + ID_LEN))
        .find(|id| Uuid::try_parse(id).is_ok())
        .map(str::to_owned);
    Some(KeyFile {
        app_id,
        private_key: text.to_owned(),
    })
}

async fn read_key_file(file: &web_sys::File) -> Result<KeyFile, String> {
    let name = file.name();
    if file.size() > 1024.0 * 1024.0 {
        return Err(format!("„{name}“ ist zu groß für eine Schlüsseldatei."));
    }
    let text = wasm_bindgen_futures::JsFuture::from(file.text())
        .await
        .ok()
        .and_then(|t| t.as_string())
        .ok_or_else(|| format!("„{name}“ ließ sich nicht lesen."))?;
    parse_key_file(&name, &text).ok_or_else(|| {
        format!("„{name}“ enthält keinen gültigen privaten Schlüssel. Wähle die .pem-Datei, die der Browser nach „Register“ heruntergeladen hat.")
    })
}

#[component]
fn AppForm(
    redirect_url: String,
    app_id: String,
    has_app: bool,
    on_saved: Callback<()>,
    on_cancel: Callback<()>,
) -> impl IntoView {
    let app_id = RwSignal::new(app_id);
    let key = RwSignal::new(String::new());
    let pending = RwSignal::new(false);
    let error = RwSignal::new(None::<Problem>);
    let uploaded = RwSignal::new(None::<&'static str>);
    let file_error = RwSignal::new(None::<Problem>);
    let file_input = NodeRef::<leptos::html::Input>::new();
    let choose_file = move |_| {
        if let Some(el) = file_input.get() {
            el.click();
        }
    };
    let read_file = move |_| {
        let Some(input) = file_input.get() else { return };
        let Some(file) = input.files().and_then(|f| f.get(0)) else {
            return;
        };
        // Choosing the same file again must fire another change event.
        input.set_value("");
        uploaded.set(None);
        file_error.set(None);
        pending.set(true);
        spawn_local(async move {
            let read = read_key_file(&file).await;
            let _ = pending.try_set(false);
            let found = match read {
                Ok(found) => found,
                Err(e) => {
                    let _ = file_error.try_set(Some(e.into()));
                    return;
                }
            };
            let id_missing = app_id
                .try_with_untracked(|id| id.trim().is_empty())
                .unwrap_or(true);
            let status = match (&found.app_id, id_missing) {
                (Some(_), _) => "Application-ID und Schlüssel übernommen.",
                (None, true) => {
                    "Schlüssel übernommen. Der Dateiname enthält keine Application-ID, bitte trag sie unten ein."
                }
                (None, false) => {
                    "Schlüssel übernommen. Der Dateiname enthält keine Application-ID, bitte prüfe, ob die eingetragene passt."
                }
            };
            if let Some(id) = found.app_id {
                let _ = app_id.try_set(id);
            }
            let _ = key.try_set(found.private_key);
            let _ = uploaded.try_set(Some(status));
            let _ = error.try_set(None);
        });
    };
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if pending.get_untracked() {
            return;
        }
        pending.set(true);
        let k = key.get_untracked();
        let req = SaveEnableBankingApp {
            app_id: app_id.get_untracked().trim().to_owned(),
            private_key: (!k.trim().is_empty()).then_some(k),
        };
        spawn_local(async move {
            match api::put::<_, EnableBankingApp>("/api/v1/enable-banking/app", &req).await {
                Ok(_) => {
                    let _ = on_saved.try_run(());
                }
                Err(e) => {
                    let _ = error.try_set(Some(e.into()));
                }
            }
            let _ = pending.try_set(false);
        });
    };
    view! {
        <form class="bg-muted/40 grid gap-3 rounded-md border p-3" on:submit=submit>
            <div class="grid gap-2 text-sm">
                <p class="font-medium">"Eigene Enable-Banking-Anwendung einrichten"</p>
                <p class="text-muted-foreground">
                    "Die Konten werden über Enable Banking abgerufen. Dafür brauchst du ein eigenes, kostenloses Konto dort. Im kostenlosen, eingeschränkten Modus liest eine Anwendung nur die Konten, die du selbst mit ihr verknüpft hast."
                </p>
                <ol class="text-muted-foreground list-decimal space-y-1 pl-5">
                    <li>
                        "Melde dich bei "
                        <a class="underline" href="https://enablebanking.com/sign-in" target="_blank" rel="noopener noreferrer">"enablebanking.com"</a>
                        " an und lege unter „"
                        <a class="underline" href="https://enablebanking.com/cp/applications" target="_blank" rel="noopener noreferrer">"API applications"</a>
                        "“ eine Anwendung mit der Umgebung „Production“ an. Wähle „Generate in the browser“ für den Schlüssel."
                    </li>
                    <li>
                        "Trag als „Allowed redirect URL“ genau diese Adresse ein: "
                        <code class="text-foreground break-all">{redirect_url.clone()}</code>
                    </li>
                    <li>"Nach „Register“ lädt der Browser eine .pem-Datei herunter. Sie ist der private Schlüssel, ihr Name ist die Application-ID."</li>
                    <li>"Aktiviere die Anwendung mit „Activate by linking accounts“ und verknüpfe alle Konten, die du abrufen willst."</li>
                    <li>"Lade die .pem-Datei hier über „Zertifikat hochladen“ hoch und speichere. Danach verbindest du deine Bank noch einmal über ferrofolio."</li>
                </ol>
            </div>
            <div class="flex flex-wrap items-center gap-x-3 gap-y-2">
                <Button variant=ButtonVariant::Outline disabled=pending on_click=Callback::new(choose_file)>"Zertifikat hochladen"</Button>
                <input
                    node_ref=file_input
                    type="file"
                    accept=".pem,application/x-pem-file,text/plain"
                    class="hidden"
                    aria-label="Zertifikat (.pem)"
                    on:change=read_file
                />
                <p role="status" class="text-muted-foreground min-w-0 flex-1 basis-56 text-sm break-words">
                    {move || uploaded.get().unwrap_or("Application-ID und Schlüssel werden aus der Datei übernommen.")}
                </p>
            </div>
            <ErrorAlert message=file_error.into() />
            <Field label="Application-ID" r#for="eb_app_id">
                <Input id="eb_app_id" value=app_id placeholder="z. B. 1a2b3c4d-5e6f-7a8b-9c0d-1e2f3a4b5c6d" autocomplete="off" required=true />
            </Field>
            <Field label="Privater Schlüssel" r#for="eb_key">
                <textarea
                    id="eb_key"
                    class=KEY_CLASS
                    spellcheck="false"
                    autocomplete="off"
                    placeholder=if has_app { "Leer lassen, um den gespeicherten Schlüssel zu behalten" } else { "-----BEGIN PRIVATE KEY----- …" }
                    prop:value=move || key.get()
                    on:input=move |ev| key.set(event_target_value(&ev))
                ></textarea>
            </Field>
            <p class="text-muted-foreground text-xs">
                "Der Schlüssel wird vor dem Speichern bei Enable Banking geprüft und danach nicht mehr angezeigt."
            </p>
            <ErrorAlert message=error.into() />
            <div class="flex flex-wrap gap-2">
                <Button submit=true size=ButtonSize::Sm disabled=pending>"Prüfen und speichern"</Button>
                {has_app.then(|| view! {
                    <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm on_click=Callback::new(move |_| on_cancel.run(()))>"Abbrechen"</Button>
                })}
            </div>
        </form>
    }
}

#[component]
fn ConnectionRow(
    pid: Uuid,
    connection: BankConnection,
    can_edit: bool,
    reload: Callback<()>,
    message: RwSignal<Option<String>>,
    error: RwSignal<Option<Problem>>,
) -> impl IntoView {
    let open_consents = expect_context::<OpenConsents>();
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
    let older_missing =
        connection.last_sync_at.is_some() && connection.accounts.iter().any(|a| !a.history_complete);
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
                    let _ = error.try_set(Some(e.into()));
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
                let _ = error.try_set(Some(e.into()));
                let _ = busy.try_set(false);
            }
        });
    };
    let confirming = RwSignal::new(false);
    let disconnect = move |_| {
        if busy.get_untracked() {
            return;
        }
        if !confirming.get_untracked() {
            confirming.set(true);
            return;
        }
        confirming.set(false);
        busy.set(true);
        spawn_local(async move {
            match api::delete_with_answer::<Disconnected>(&format!(
                "/api/v1/portfolios/{pid}/connections/{cid}"
            ))
            .await
            {
                Ok(d) => {
                    let _ = message.try_set(Some(
                        "Verbindung getrennt. Die Konten bleiben mit ihren Daten erhalten.".into(),
                    ));
                    let _ = error.try_set(None);
                    open_consents.add(d.open_consents);
                }
                Err(e) => {
                    let _ = error.try_set(Some(e.into()));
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
                        <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm disabled=busy on_click=Callback::new(disconnect)>
                            {move || if confirming.get() { "Wirklich trennen?" } else { "Trennen" }}
                        </Button>
                    </div>
                </Show>
            </div>
            <div class="text-muted-foreground text-xs">{details}</div>
            {(!accounts.is_empty()).then(|| view! { <div class="text-sm wrap-anywhere">{accounts}</div> })}
            {older_missing.then(|| view! {
                <p class="text-xs">
                    "Ältere Umsätze können noch fehlen: Banken geben sie nur kurz nach der Anmeldung heraus. „Erneuern“ holt alles, was die Bank noch hat."
                </p>
            })}
            {connection.last_error.as_deref().map(|e| view! { <ProblemAlert problem=backend_message(e) /> })}
        </div>
    }
}

#[component]
fn ConnectForm(pid: Uuid) -> impl IntoView {
    let country = RwSignal::new("DE".to_owned());
    let search = RwSignal::new(String::new());
    let chosen = RwSignal::new(String::new());
    let pending = RwSignal::new(false);
    let error = RwSignal::new(None::<Problem>);
    // Each list keeps its country: while another loads, the old one stays.
    let banks = LocalResource::new(move || {
        let c = country.get();
        async move {
            let list = api::get::<Vec<Bank>>(&format!("/api/v1/banks?country={c}")).await;
            (c, list)
        }
    });
    Effect::watch(
        move || country.get(),
        move |_, _, _| chosen.set(String::new()),
        false,
    );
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
        let country = country.get_untracked();
        let listed = matches!(
            banks.get_untracked(),
            Some((c, Ok(list))) if c == country && list.iter().any(|b| b.name == bank)
        );
        if !listed {
            error.set(Some("Bitte eine Bank auswählen.".into()));
            return;
        }
        pending.set(true);
        spawn_local(async move {
            if let Err(e) = start(pid, bank, country).await {
                let _ = error.try_set(Some(e.into()));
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
                    Some((c, _)) if c != country.get() => view! { <p class="text-muted-foreground text-sm">"Lade Banken …"</p> }.into_any(),
                    None => view! { <p class="text-muted-foreground text-sm">"Lade Banken …"</p> }.into_any(),
                    Some((_, Err(e))) => view! { <ProblemAlert problem=e /> }.into_any(),
                    Some((_, Ok(list))) => {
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

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
    // Complete PKCS#8 and PKCS#1 structures with every number set to 1.
    const KEY: &str = "-----BEGIN PRIVATE KEY-----
MDECAQAwDQYJKoZIhvcNAQEBBQAEHTAbAgEAAgEBAgEBAgEBAgEBAgEBAgEBAgEB
AgEB
-----END PRIVATE KEY-----
";
    const PKCS1_KEY: &str = "-----BEGIN RSA PRIVATE KEY-----
MBsCAQACAQECAQECAQECAQECAQECAQECAQECAQE=
-----END RSA PRIVATE KEY-----
";
    const INCOMPLETE_PKCS1_KEY: &str = "-----BEGIN RSA PRIVATE KEY-----
MBgCAQACAQECAQECAQECAQECAQECAQECAQE=
-----END RSA PRIVATE KEY-----
";
    const ED25519_KEY: &str = "-----BEGIN PRIVATE KEY-----
MC4CAQAwBQYDK2VwBCIEIAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEB
-----END PRIVATE KEY-----
";

    #[test]
    fn open_consents_name_the_banks_and_how_long() {
        assert_eq!(open_consents_notice(&[]), None);
        let consent = |bank: &str, until: Option<&str>| OpenConsent {
            bank_name: bank.into(),
            valid_until: until.map(|u| u.parse().unwrap()),
        };
        let notice = open_consents_notice(&[
            consent("Testbank", Some("2027-03-12T00:00:00Z")),
            consent("Andere Bank", None),
        ])
        .unwrap();
        assert!(
            notice.contains(": Testbank (bis 12.03.2027), Andere Bank."),
            "{notice}"
        );
    }

    #[test]
    fn key_file_gives_application_id_and_key() {
        let file = parse_key_file(&format!("{ID}.pem"), KEY).unwrap();
        assert_eq!(file.app_id.as_deref(), Some(ID));
        assert_eq!(file.private_key, KEY);
    }

    #[test]
    fn application_id_is_found_in_renamed_downloads() {
        for name in [
            format!("{ID} (1).pem"),
            format!("{ID}(2).PEM"),
            format!("{ID} – Kopie.pem"),
            format!("Schlüssel_{ID}.pem"),
            format!("{ID}.pem.txt"),
        ] {
            let file = parse_key_file(&name, KEY).unwrap();
            assert_eq!(file.app_id.as_deref(), Some(ID), "{name}");
        }
    }

    #[test]
    fn file_name_without_an_application_id_still_gives_the_key() {
        let file = parse_key_file("enable-banking.pem", KEY).unwrap();
        assert_eq!(file.app_id, None);
        assert_eq!(file.private_key, KEY);
    }

    #[test]
    fn both_rsa_key_formats_and_windows_line_ends_are_accepted() {
        for text in [PKCS1_KEY.to_owned(), KEY.replace('\n', "\r\n")] {
            assert!(parse_key_file(&format!("{ID}.pem"), &text).is_some());
        }
    }

    #[test]
    fn files_without_a_usable_private_key_are_refused() {
        for (case, text) in [
            ("empty file", String::new()),
            ("other text", "Datum;Betrag".into()),
            ("only the marker", "PRIVATE KEY-----".into()),
            ("certificate", KEY.replace("PRIVATE KEY", "CERTIFICATE")),
            ("missing end", KEY.replace("-----END PRIVATE KEY-----\n", "")),
            ("missing line", KEY.replace("AgEB\n-----END", "-----END")),
            ("not base64", KEY.replace("MDEC", "M?EC")),
            ("broken key data", KEY.replace("MDEC", "MDED")),
            ("not an RSA key", ED25519_KEY.into()),
            ("incomplete RSA key", INCOMPLETE_PKCS1_KEY.into()),
        ] {
            assert!(parse_key_file(&format!("{ID}.pem"), &text).is_none(), "{case}");
        }
    }
}
