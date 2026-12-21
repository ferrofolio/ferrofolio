//! Account security, sharing, more portfolios and invitations.

use ferrofolio_types::PortfolioRole;
use ferrofolio_types::auth::{
    CreateInvitationRequest, Credential, CredentialKind, Invitation, PasskeyChallenge, PasskeyResponse,
};
use ferrofolio_types::portfolio::{Member, Portfolio, ShareRequest, ShareRole};
use leptos::prelude::*;
use leptos::task::spawn_local;

use super::login::device_label;
use super::shell::{CreatePortfolioCard, Portfolios, role_badge};
use crate::ui::{
    Badge, BadgeVariant, Button, ButtonSize, ButtonVariant, Card, CardContent, CardDescription, CardHeader,
    CardTitle, ErrorAlert, Field, Input, Select,
};
use crate::{Session, api, passkey};

#[component]
pub fn SettingsPage(portfolio: Option<Portfolio>) -> impl IntoView {
    let session = Session::get();
    let is_admin = session.user.get_untracked().is_some_and(|u| u.is_admin);
    let passkeys = session
        .system
        .get_untracked()
        .is_some_and(|(_, info)| info.auth.passkeys)
        && passkey::supported();
    view! {
        <h1 class="text-2xl font-semibold tracking-tight">"Einstellungen"</h1>
        <div class="grid gap-6 lg:grid-cols-2">
            <div class="grid content-start gap-6">
                <LoginMethods passkeys />
                {portfolio.clone().map(|p| view! { <Sharing portfolio=p /> })}
                {portfolio.map(|p| view! { <ExportCard portfolio=p /> })}
            </div>
            <div class="grid content-start gap-6">
                <CreatePortfolioCard />
                <Show when=move || is_admin>
                    <Invitations />
                </Show>
                <super::about::AboutCard />
            </div>
        </div>
    }
}

#[component]
fn LoginMethods(passkeys: bool) -> impl IntoView {
    let version = RwSignal::new(0u32);
    let creds = LocalResource::new(move || {
        version.track();
        api::get::<Vec<Credential>>("/api/v1/auth/credentials")
    });
    let error = RwSignal::new(None::<String>);
    let add_passkey = move |_| {
        error.set(None);
        spawn_local(async move {
            let res: Result<Credential, String> = async {
                let challenge: PasskeyChallenge =
                    api::post("/api/v1/auth/passkeys/register/start", &serde_json::json!({}))
                        .await
                        .map_err(|e| e.message)?;
                let credential = passkey::create(&challenge.options).await?;
                api::post(
                    "/api/v1/auth/passkeys/register/finish",
                    &PasskeyResponse {
                        challenge_id: challenge.challenge_id,
                        credential,
                        label: Some(device_label()),
                    },
                )
                .await
                .map_err(|e| e.message)
            }
            .await;
            match res {
                Ok(_) => version.update(|v| *v += 1),
                Err(e) => error.set(Some(e)),
            }
        });
    };
    let remove = move |id: uuid::Uuid| {
        spawn_local(async move {
            match api::delete(&format!("/api/v1/auth/credentials/{id}")).await {
                Ok(()) => version.update(|v| *v += 1),
                Err(e) => error.set(Some(e.message)),
            }
        });
    };
    view! {
        <Card>
            <CardHeader>
                <CardTitle>"Anmeldung"</CardTitle>
                <CardDescription>"Passkeys sind sicherer als Passwörter. Die letzte Anmeldemethode lässt sich nicht entfernen."</CardDescription>
            </CardHeader>
            <CardContent class="grid gap-3">
                <ErrorAlert message=error.into() />
                {move || creds.get().map(|r| match r {
                    Err(e) => view! { <p class="text-destructive text-sm">{e.message}</p> }.into_any(),
                    Ok(list) => list.into_iter().map(|c| {
                        let id = c.id;
                        let kind = match c.kind {
                            CredentialKind::Password => "Passwort",
                            CredentialKind::Passkey => "Passkey",
                            CredentialKind::Oidc => "Single Sign-on",
                        };
                        let used = c.last_used_at.as_deref().map(|d| format!("zuletzt {}", &d[..10.min(d.len())])).unwrap_or_else(|| "nie benutzt".into());
                        view! {
                            <div class="flex items-center justify-between gap-2">
                                <div>
                                    <div class="flex items-center gap-2 text-sm font-medium">
                                        <Badge variant=BadgeVariant::Secondary>{kind}</Badge>
                                        {c.label.clone()}
                                    </div>
                                    <div class="text-muted-foreground text-xs">{used}</div>
                                </div>
                                <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm on_click=Callback::new(move |_| remove(id))>
                                    "Entfernen"
                                </Button>
                            </div>
                        }
                    }).collect_view().into_any(),
                })}
                <Show when=move || passkeys>
                    <div>
                        <Button variant=ButtonVariant::Outline on_click=Callback::new(add_passkey)>"Passkey hinzufügen"</Button>
                    </div>
                </Show>
            </CardContent>
        </Card>
    }
}

/// The whole portfolio as CSV: every movement, or what is held today.
#[component]
fn ExportCard(portfolio: Portfolio) -> impl IntoView {
    let pid = portfolio.id;
    let name = portfolio.name.clone();
    let locale = RwSignal::new("de".to_owned());
    let error = RwSignal::new(None::<String>);
    let pending = RwSignal::new(false);
    let run = move |view: &'static str, suffix: &'static str| {
        let file = api::file_name(&format!("{name}-{suffix}"));
        let path = format!(
            "/api/v1/portfolios/{pid}/export?view={view}&locale={}",
            locale.get_untracked()
        );
        pending.set(true);
        spawn_local(async move {
            let res = api::download(&path, &file).await;
            let _ = pending.try_set(false);
            let _ = error.try_set(res.err().map(|e| e.message));
        });
    };
    let run = StoredValue::new(run);
    view! {
        <Card>
            <CardHeader>
                <CardTitle>{format!("Export: {}", portfolio.name)}</CardTitle>
                <CardDescription>
                    "Alle Konten und Depots als CSV-Datei, zum Auswerten oder Sichern. Zum Wiedereinlesen den Export des einzelnen Kontos nehmen (auf der Kontoseite), sonst landen die Bewegungen aller Konten in einem."
                </CardDescription>
            </CardHeader>
            <CardContent class="grid gap-4">
                <Field label="Format" r#for="export-locale">
                    <Select
                        id="export-locale"
                        value=locale
                        options=vec![
                            ("de".to_owned(), "Excel (deutsch): Semikolon, Dezimalkomma".to_owned()),
                            ("en".to_owned(), "International: Komma, Dezimalpunkt, ISO-Datum".to_owned()),
                        ]
                    />
                </Field>
                <div class="flex flex-wrap gap-2">
                    <Button variant=ButtonVariant::Outline disabled=pending on_click=Callback::new(move |_| run.with_value(|r| r("movements", "bewegungen")))>
                        "Alle Bewegungen"
                    </Button>
                    <Button variant=ButtonVariant::Outline disabled=pending on_click=Callback::new(move |_| run.with_value(|r| r("positions", "positionen")))>
                        "Positionen und Kontostände"
                    </Button>
                </div>
                <ErrorAlert message=error.into() />
            </CardContent>
        </Card>
    }
}

#[component]
fn Sharing(portfolio: Portfolio) -> impl IntoView {
    let pid = portfolio.id;
    let is_owner = portfolio.role == PortfolioRole::Owner;
    let me = Session::get().user.get_untracked().map(|u| u.id);
    let members = RwSignal::new(Vec::<Member>::new());
    let error = RwSignal::new(None::<String>);
    spawn_local(async move {
        match api::get(&format!("/api/v1/portfolios/{pid}/members")).await {
            Ok(list) => members.set(list),
            Err(e) => error.set(Some(e.message)),
        }
    });
    let username = RwSignal::new(String::new());
    let role = RwSignal::new("viewer".to_owned());
    let share = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let req = ShareRequest {
            username: username.get_untracked(),
            role: if role.get_untracked() == "editor" {
                ShareRole::Editor
            } else {
                ShareRole::Viewer
            },
        };
        spawn_local(async move {
            match api::put::<_, Vec<Member>>(&format!("/api/v1/portfolios/{pid}/members"), &req).await {
                Ok(list) => {
                    members.set(list);
                    username.set(String::new());
                    error.set(None);
                }
                Err(e) => error.set(Some(if e.status == 404 {
                    "Diesen Benutzer gibt es nicht.".into()
                } else {
                    e.message
                })),
            }
        });
    };
    let portfolios = expect_context::<Portfolios>();
    let remove = move |uid: uuid::Uuid| {
        spawn_local(async move {
            match api::delete(&format!("/api/v1/portfolios/{pid}/members/{uid}")).await {
                Ok(()) if Some(uid) == me => {
                    // Left it: it is gone from the switcher, show another one.
                    portfolios.list.update(|l| l.retain(|p| p.id != pid));
                    let next = portfolios.list.with_untracked(|l| l.first().map(|p| p.id));
                    portfolios.selected.set(next);
                }
                Ok(()) => members.update(|m| m.retain(|x| x.user.id != uid)),
                Err(e) => error.set(Some(e.message)),
            }
        });
    };
    view! {
        <Card>
            <CardHeader>
                <CardTitle>{format!("Freigabe: {}", portfolio.name)}</CardTitle>
                <CardDescription>"Bearbeiter dürfen Daten ändern, Leser nur ansehen. Den Besitz kann nur der Besitzer übertragen."</CardDescription>
            </CardHeader>
            <CardContent class="grid gap-3">
                <ErrorAlert message=error.into() />
                {move || members.get().into_iter().map(|m| {
                    let uid = m.user.id;
                    let removable = m.role != PortfolioRole::Owner && (is_owner || Some(uid) == me);
                    view! {
                        <div class="flex items-center justify-between gap-2">
                            <div class="text-sm">
                                <span class="font-medium">{m.user.display_name.clone()}</span>
                                <span class="text-muted-foreground">{format!(" @{}", m.user.username)}</span>
                            </div>
                            <div class="flex items-center gap-2">
                                {role_badge(m.role)}
                                <Show when=move || removable>
                                    <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm on_click=Callback::new(move |_| remove(uid))>
                                        {if Some(uid) == me { "Verlassen" } else { "Entfernen" }}
                                    </Button>
                                </Show>
                            </div>
                        </div>
                    }
                }).collect_view()}
                <Show when=move || is_owner>
                    <form class="grid gap-3 sm:grid-cols-[1fr_9rem_auto] sm:items-end" on:submit=share>
                        <Field label="Benutzername" r#for="share_user"><Input id="share_user" value=username required=true /></Field>
                        <Field label="Rolle" r#for="share_role">
                            <Select id="share_role" value=role options=vec![("viewer".to_owned(), "Leser".to_owned()), ("editor".to_owned(), "Bearbeiter".to_owned())] />
                        </Field>
                        <Button submit=true>"Freigeben"</Button>
                    </form>
                </Show>
            </CardContent>
        </Card>
    }
}

#[component]
fn Invitations() -> impl IntoView {
    let list = RwSignal::new(Vec::<Invitation>::new());
    let created = RwSignal::new(None::<String>);
    let error = RwSignal::new(None::<String>);
    let admin = RwSignal::new("no".to_owned());
    let refresh = move || {
        spawn_local(async move {
            if let Ok(l) = api::get("/api/v1/admin/invitations").await {
                list.set(l);
            }
        })
    };
    refresh();
    let create = move |_| {
        let req = CreateInvitationRequest {
            expires_in_days: Some(7),
            admin: admin.get_untracked() == "yes",
            note: None,
        };
        spawn_local(async move {
            match api::post::<_, Invitation>("/api/v1/admin/invitations", &req).await {
                Ok(inv) => {
                    let origin = window().location().origin().unwrap_or_default();
                    created.set(inv.token.map(|t| format!("{origin}/?invitation={t}")));
                    refresh();
                }
                Err(e) => error.set(Some(e.message)),
            }
        });
    };
    view! {
        <Card>
            <CardHeader>
                <CardTitle>"Einladungen"</CardTitle>
                <CardDescription>"Ein Link gilt 7 Tage und funktioniert einmal."</CardDescription>
            </CardHeader>
            <CardContent class="grid gap-3">
                <ErrorAlert message=error.into() />
                <div class="flex items-end gap-2">
                    <Field label="Rolle" r#for="inv_admin">
                        <Select id="inv_admin" value=admin options=vec![("no".to_owned(), "Nutzer".to_owned()), ("yes".to_owned(), "Admin".to_owned())] />
                    </Field>
                    <Button on_click=Callback::new(create)>"Einladung erstellen"</Button>
                </div>
                {move || created.get().map(|link| view! {
                    <div class="bg-muted rounded-md p-3 text-sm">
                        <div class="mb-1 font-medium">"Neuer Einladungslink (wird nur jetzt angezeigt):"</div>
                        <code class="break-all">{link}</code>
                    </div>
                })}
                {move || list.get().into_iter().map(|i| {
                    let state = match &i.used_by {
                        Some(u) => format!("benutzt von @{}", u.username),
                        None => format!("gültig bis {}", i.expires_at.format("%d.%m.%Y")),
                    };
                    view! {
                        <div class="flex items-center justify-between text-sm">
                            <span class="text-muted-foreground">{state}</span>
                            {i.admin.then(|| view! { <Badge>"Admin"</Badge> })}
                        </div>
                    }
                }).collect_view()}
            </CardContent>
        </Card>
    }
}
