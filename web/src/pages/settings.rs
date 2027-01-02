//! Account security, sharing, more portfolios and invitations.

use crate::t;
use ferrofolio_types::PortfolioRole;
use ferrofolio_types::auth::{
    ChangePasswordRequest, CreateInvitationRequest, Credential, CredentialKind, Invitation, PasskeyChallenge,
    PasskeyRegisterRequest, PasskeyResponse,
};
use ferrofolio_types::portfolio::{Member, Portfolio, ShareRequest, ShareRole};
use leptos::prelude::*;
use leptos::task::spawn_local;

use super::login::{device_label, focus};
use super::new_password::{NewPassword, NewPasswordFields};
use super::shell::{CreatePortfolioCard, Portfolios, SettingsDrafts, role_badge};
use crate::format::{date_format, date_text};
use crate::i18n::Language;
use crate::problem::Problem;
use crate::ui::{
    Badge, BadgeVariant, Button, ButtonVariant, Card, CardContent, CardDescription, CardHeader, CardTitle,
    DeleteButton, ErrorAlert, Field, Input, PasswordInput, ProblemAlert, Select,
};
use crate::{Session, api, offline, passkey};

#[component]
pub fn SettingsPage(portfolio: Option<Portfolio>) -> impl IntoView {
    let session = Session::get();
    let is_admin = session.user.get_untracked().is_some_and(|u| u.is_admin);
    let demo = session
        .system
        .get_untracked()
        .is_some_and(|(_, info)| info.demo.is_some());
    let passkeys = session
        .system
        .get_untracked()
        .is_some_and(|(_, info)| info.auth.passkeys)
        && passkey::supported();
    // A new language rebuilds the page, which would lose the result.
    let restoring = RwSignal::new(false);
    view! {
        <h1 class="text-2xl font-semibold tracking-tight">{t!("Settings")}</h1>
        <div class="grid gap-6 lg:grid-cols-2">
            <div class="grid content-start gap-6">
                <LoginMethods passkeys />
                {portfolio.clone().map(|p| view! { <Sharing portfolio=p /> })}
                {portfolio.map(|p| view! { <ExportCard portfolio=p /> })}
            </div>
            <div class="grid content-start gap-6">
                <LanguageCard disabled=restoring />
                <CreatePortfolioCard />
                <Show when=move || is_admin>
                    <Invitations />
                    {(!demo).then(|| view! { <super::backups::BackupsCard restoring /> })}
                </Show>
                <offline::OfflineCard />
                <super::about::AboutCard />
            </div>
        </div>
    }
}

const LANGUAGE: &str = "language";

#[component]
fn LanguageCard(#[prop(into)] disabled: Signal<bool>) -> impl IntoView {
    let language = Session::get().language;
    let code = |l: Language| l.code().to_owned();
    let value = RwSignal::new(language.get_untracked().map_or_else(String::new, code));
    let mut options = vec![(String::new(), t!("Automatic (language of the device)").to_owned())];
    options.extend(Language::ALL.map(|l| (code(l), l.name().to_owned())));
    Effect::new(move |before: Option<String>| {
        let picked = value.get();
        if before.is_some_and(|b| b != picked) {
            language.choose(Language::from_code(&picked));
            // The page was rebuilt, which took the focus from the field.
            focus_later(LANGUAGE);
        }
        picked
    });
    view! {
        <Card>
            <CardHeader>
                <CardTitle>{t!("Language")}</CardTitle>
                <CardDescription>
                    {t!("Applies to this browser. If a device's language is not available, English is used.")}
                </CardDescription>
            </CardHeader>
            <CardContent>
                <Field label=t!("Language of the web UI") r#for=LANGUAGE>
                    <Select id=LANGUAGE value options disabled />
                </Field>
            </CardContent>
        </Card>
    }
}

#[component]
fn LoginMethods(passkeys: bool) -> impl IntoView {
    let version = RwSignal::new(0u32);
    let creds = LocalResource::new(move || {
        version.track();
        api::get::<Vec<Credential>>("/api/v1/auth/credentials")
    });
    let error = RwSignal::new(None::<Problem>);
    let remove = move |id: uuid::Uuid| {
        spawn_local(async move {
            match api::delete(&format!("/api/v1/auth/credentials/{id}")).await {
                Ok(()) => version.update(|v| *v += 1),
                Err(e) => error.set(Some(e.into())),
            }
        });
    };
    let demo = Session::get()
        .system
        .get_untracked()
        .is_some_and(|(_, info)| info.demo.is_some());
    // A failed reload must not take away a form that is being filled in.
    let kinds = Memo::new(
        move |last: Option<&Option<Vec<CredentialKind>>>| match creds.get() {
            Some(Ok(list)) => Some(list.iter().map(|c| c.kind).collect()),
            _ => last.cloned().flatten(),
        },
    );
    let has = move |kind| kinds.read().as_ref().is_some_and(|k| k.contains(&kind));
    let has_password = Memo::new(move |_| has(CredentialKind::Password));
    let has_sso = Memo::new(move |_| has(CredentialKind::Oidc));
    let has_passkey = Memo::new(move |_| has(CredentialKind::Passkey));
    let can_add = passkeys && !demo;
    let on_added = Callback::new(move |()| version.update(|v| *v += 1));
    view! {
        <Card>
            <CardHeader>
                <CardTitle>{t!("Sign-in")}</CardTitle>
                <CardDescription>{t!("Passkeys are safer than passwords. The last sign-in method cannot be removed.")}</CardDescription>
            </CardHeader>
            <CardContent class="grid gap-3">
                <ErrorAlert message=error.into() />
                {move || creds.get().map(|r| match r {
                    Err(e) => view! { <ProblemAlert problem=e /> }.into_any(),
                    Ok(list) => list.into_iter().map(|c| {
                        let id = c.id;
                        let kind = match c.kind {
                            CredentialKind::Password => t!("Password"),
                            CredentialKind::Passkey => t!("Passkey"),
                            CredentialKind::Oidc => t!("Single sign-on"),
                        };
                        let used = c.last_used_at.as_deref().map(|d| t!("last used {day}", day = date_text(d))).unwrap_or_else(|| t!("never used").into());
                        view! {
                            <div class="flex items-center justify-between gap-2">
                                <div>
                                    <div class="flex items-center gap-2 text-sm font-medium">
                                        <Badge variant=BadgeVariant::Secondary>{kind}</Badge>
                                        {c.label.clone()}
                                    </div>
                                    <div class="text-muted-foreground text-xs">{used}</div>
                                </div>
                                <DeleteButton label=t!("Remove") question=t!("Really remove?") on_delete=Callback::new(move |()| remove(id)) />
                            </div>
                        }
                    }).collect_view().into_any(),
                })}
                <Show when=move || can_add && !has_sso.get() && has_password.get()>
                    <AddPasskey on_added />
                </Show>
                <Show when=move || can_add && !has_sso.get() && !has_password.get() && has_passkey.get()>
                    <AddAnotherPasskey on_added />
                </Show>
                <Show when=move || can_add && has_sso.get()>
                    <p class="text-muted-foreground text-sm">
                        {t!("Accounts with single sign-on cannot add passkeys.")}
                    </p>
                </Show>
                <Show when=move || !demo && has_password.get()>
                    <ChangePassword />
                </Show>
            </CardContent>
        </Card>
    }
}

/// Only once the field or the button is on the page again.
pub(super) fn focus_later(id: &'static str) {
    request_animation_frame(move || focus(id));
}

#[derive(Clone, Copy)]
pub struct CurrentPassword {
    pub password: RwSignal<String>,
    pub visible: RwSignal<bool>,
    pub refused: RwSignal<Option<String>>,
}

impl CurrentPassword {
    pub fn new() -> Self {
        Self {
            password: RwSignal::new(String::new()),
            visible: RwSignal::new(false),
            refused: RwSignal::new(None),
        }
    }

    fn clear(self) {
        self.password.set(String::new());
        self.visible.set(false);
        self.refused.set(None);
    }
}

#[component]
pub fn CurrentPasswordField(
    id: &'static str,
    error_id: &'static str,
    form: CurrentPassword,
    readonly: RwSignal<bool>,
) -> impl IntoView {
    let wrong = Memo::new(move |_| form.refused.get().is_some_and(|r| r == *form.password.read()));
    view! {
        <Field label=t!("Current password") r#for=id>
            <PasswordInput
                id=id
                label=t!("Current password")
                value=form.password
                visible=form.visible
                autocomplete="current-password"
                invalid=wrong
                described_by=Signal::derive(move || wrong.get().then_some(error_id))
                readonly=readonly
            />
            <Show when=move || wrong.get()>
                <p id=error_id role="alert" class="text-destructive text-xs">
                    {t!("The current password is wrong.")}
                </p>
            </Show>
        </Field>
    }
}

const ADD_PASSKEY: &str = "add-passkey";
const PASSKEY_PASSWORD: &str = "passkey-password";

async fn register_passkey(req: &PasskeyRegisterRequest) -> Result<Credential, AddPasskeyError> {
    let challenge: PasskeyChallenge = api::post("/api/v1/auth/passkeys/register/start", req)
        .await
        .map_err(|e| match e.code.as_str() {
            "bad_credentials" => AddPasskeyError::WrongPassword,
            _ => AddPasskeyError::Other(e.into()),
        })?;
    let credential = passkey::create(&challenge.options)
        .await
        .map_err(AddPasskeyError::Other)?;
    finish_passkey(challenge.challenge_id, credential)
        .await
        .map_err(AddPasskeyError::Other)
}

async fn finish_passkey(
    challenge_id: uuid::Uuid,
    credential: serde_json::Value,
) -> Result<Credential, Problem> {
    let req = PasskeyResponse {
        challenge_id,
        credential,
        label: Some(device_label()),
    };
    Ok(api::post("/api/v1/auth/passkeys/register/finish", &req).await?)
}

/// Asks for a passkey the account already has.
pub(super) async fn existing_passkey() -> Result<PasskeyResponse, Problem> {
    let ask: PasskeyChallenge =
        api::post("/api/v1/auth/passkeys/register/confirm", &serde_json::json!({})).await?;
    Ok(PasskeyResponse {
        challenge_id: ask.challenge_id,
        credential: passkey::get(&ask.options).await?,
        label: None,
    })
}

async fn confirm_with_passkey() -> Result<PasskeyChallenge, Problem> {
    let req = PasskeyRegisterRequest {
        confirmation: Some(existing_passkey().await?),
        ..Default::default()
    };
    Ok(api::post("/api/v1/auth/passkeys/register/start", &req).await?)
}

enum AddPasskeyError {
    WrongPassword,
    Other(Problem),
}

#[component]
fn AddPasskey(on_added: Callback<()>) -> impl IntoView {
    let username = Session::get()
        .user
        .get_untracked()
        .map(|u| u.username)
        .unwrap_or_default();
    let current = CurrentPassword::new();
    let open = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let added = RwSignal::new(false);
    let error = RwSignal::new(None::<Problem>);
    let show = move |_| {
        added.set(false);
        open.set(true);
        focus_later(PASSKEY_PASSWORD);
    };
    let close = move || {
        current.clear();
        error.set(None);
        open.set(false);
        focus_later(ADD_PASSKEY);
    };
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if busy.get_untracked() {
            return;
        }
        error.set(None);
        current.refused.set(None);
        current.visible.set(false);
        busy.set(true);
        let req = PasskeyRegisterRequest {
            current_password: Some(current.password.get_untracked()),
            confirmation: None,
        };
        spawn_local(async move {
            let res = register_passkey(&req).await;
            if busy.is_disposed() {
                return;
            }
            busy.set(false);
            match res {
                Ok(_) => {
                    close();
                    added.set(true);
                    on_added.run(());
                }
                Err(AddPasskeyError::WrongPassword) => {
                    current.refused.set(req.current_password);
                    focus(PASSKEY_PASSWORD);
                }
                Err(AddPasskeyError::Other(problem)) => {
                    error.set(Some(problem));
                    focus(PASSKEY_PASSWORD);
                }
            }
        });
    };
    let username = StoredValue::new(username);
    view! {
        <div>
            <Show
                when=move || open.get()
                fallback=move || view! {
                    <div>
                        <Button id=ADD_PASSKEY variant=ButtonVariant::Outline on_click=Callback::new(show)>
                            {t!("Add passkey")}
                        </Button>
                    </div>
                }
            >
                <form class="grid gap-4 rounded-lg border p-4" method="post" on:submit=submit>
                    <input type="text" name="username" autocomplete="username" value=username.get_value() readonly hidden />
                    <CurrentPasswordField id=PASSKEY_PASSWORD error_id="passkey-password-error" form=current readonly=busy />
                    <ErrorAlert message=error.into() />
                    <div class="flex flex-wrap gap-2">
                        <Button submit=true disabled=busy>{t!("Add passkey")}</Button>
                        <Button variant=ButtonVariant::Ghost disabled=busy on_click=Callback::new(move |_| close())>{t!("Cancel")}</Button>
                    </div>
                </form>
            </Show>
            // Always on the page: screen readers miss a status that appears along
            // with its text.
            <div role="status" class="text-sm">
                {move || added.get().then(|| view! { <p class="mt-3">{t!("Passkey added.")}</p> })}
            </div>
        </div>
    }
}

const CONFIRM_PASSKEY: &str = "confirm-passkey";
const CREATE_PASSKEY: &str = "create-passkey";

/// A little less than the server allows, so that no device keeps a passkey
/// the server then refuses.
const CONFIRMED_MS: f64 = 4.0 * 60.0 * 1000.0;

/// For accounts without a password. Each of the two browser prompts gets its
/// own click, since some browsers open one only right after a click.
#[component]
fn AddAnotherPasskey(on_added: Callback<()>) -> impl IntoView {
    let open = RwSignal::new(false);
    let confirmed = RwSignal::new(None::<(f64, PasskeyChallenge)>);
    let busy = RwSignal::new(false);
    let added = RwSignal::new(false);
    let error = RwSignal::new(None::<Problem>);
    let show = move |_| {
        added.set(false);
        open.set(true);
        focus_later(CONFIRM_PASSKEY);
    };
    let close = move || {
        confirmed.set(None);
        error.set(None);
        open.set(false);
        focus_later(ADD_PASSKEY);
    };
    let confirm = move |_| {
        error.set(None);
        busy.set(true);
        spawn_local(async move {
            let res = confirm_with_passkey().await;
            if busy.is_disposed() {
                return;
            }
            busy.set(false);
            match res {
                Ok(challenge) => {
                    confirmed.set(Some((js_sys::Date::now(), challenge)));
                    focus_later(CREATE_PASSKEY);
                }
                Err(problem) => {
                    error.set(Some(problem));
                    focus_later(CONFIRM_PASSKEY);
                }
            }
        });
    };
    let create = move |_| {
        let Some((at, challenge)) = confirmed.get_untracked() else {
            return;
        };
        if js_sys::Date::now() - at > CONFIRMED_MS {
            confirmed.set(None);
            error.set(Some(
                t!("The confirmation has expired. Please confirm again.").into(),
            ));
            return focus_later(CONFIRM_PASSKEY);
        }
        error.set(None);
        busy.set(true);
        spawn_local(async move {
            let created = passkey::create(&challenge.options).await;
            let res = match created {
                Ok(credential) => {
                    let res = finish_passkey(challenge.challenge_id, credential).await;
                    // The server accepts an answer to this challenge only once.
                    let _ = confirmed.try_set(None);
                    res
                }
                Err(problem) => Err(problem),
            };
            if busy.is_disposed() {
                return;
            }
            busy.set(false);
            match res {
                Ok(_) => {
                    close();
                    added.set(true);
                    on_added.run(());
                }
                Err(problem) => {
                    error.set(Some(problem));
                    focus_later(if confirmed.read_untracked().is_some() {
                        CREATE_PASSKEY
                    } else {
                        CONFIRM_PASSKEY
                    });
                }
            }
        });
    };
    let is_confirmed = Memo::new(move |_| confirmed.read().is_some());
    view! {
        <div>
            <Show
                when=move || open.get()
                fallback=move || view! {
                    <div>
                        <Button id=ADD_PASSKEY variant=ButtonVariant::Outline on_click=Callback::new(show)>
                            {t!("Add passkey")}
                        </Button>
                    </div>
                }
            >
                <div class="grid gap-4 rounded-lg border p-4">
                    <p role="status" class="text-sm">
                        {move || if is_confirmed.get() {
                            t!("Confirmed. Now create the new passkey.")
                        } else {
                            t!("First confirm that it is you with an existing passkey.")
                        }}
                    </p>
                    <ErrorAlert message=error.into() />
                    <div class="flex flex-wrap gap-2">
                        <Show
                            when=move || is_confirmed.get()
                            fallback=move || view! {
                                <Button id=CONFIRM_PASSKEY disabled=busy on_click=Callback::new(confirm)>{t!("Confirm with a passkey")}</Button>
                            }
                        >
                            <Button id=CREATE_PASSKEY disabled=busy on_click=Callback::new(create)>{t!("Create new passkey")}</Button>
                        </Show>
                        <Button variant=ButtonVariant::Ghost disabled=busy on_click=Callback::new(move |_| close())>{t!("Cancel")}</Button>
                    </div>
                </div>
            </Show>
            <div role="status" class="text-sm">
                {move || added.get().then(|| view! { <p class="mt-3">{t!("Passkey added.")}</p> })}
            </div>
        </div>
    }
}

const CHANGE_PASSWORD: &str = "change-password";
const CURRENT_PASSWORD: &str = "current-password";

#[component]
fn ChangePassword() -> impl IntoView {
    let (username, display_name) = Session::get()
        .user
        .get_untracked()
        .map(|u| (u.username, u.display_name))
        .unwrap_or_default();
    let new_password = NewPassword::new(Signal::stored([username.clone(), display_name]));
    let current = CurrentPassword::new();
    let open = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let changed = RwSignal::new(false);
    let error = RwSignal::new(None::<Problem>);
    let show = move |_| {
        changed.set(false);
        open.set(true);
        focus_later(CURRENT_PASSWORD);
    };
    let close = move || {
        new_password.clear();
        current.clear();
        error.set(None);
        open.set(false);
        focus_later(CHANGE_PASSWORD);
    };
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if busy.get_untracked() {
            return;
        }
        error.set(None);
        current.refused.set(None);
        if let Some(field) = new_password.submit() {
            return focus(field);
        }
        busy.set(true);
        current.visible.set(false);
        new_password.hide();
        let judged = new_password.judged();
        let req = ChangePasswordRequest {
            current_password: current.password.get_untracked(),
            new_password: new_password.password.get_untracked(),
        };
        spawn_local(async move {
            let res = api::post::<_, ()>("/api/v1/auth/password", &req).await;
            if busy.is_disposed() {
                return;
            }
            busy.set(false);
            match res {
                Ok(()) => {
                    close();
                    changed.set(true);
                }
                Err(e) if e.code == "bad_credentials" => {
                    current.refused.set(Some(req.current_password));
                    focus(CURRENT_PASSWORD);
                }
                Err(e) if e.code == "weak_password" => focus(new_password.refuse(judged)),
                Err(e) => error.set(Some(e.into())),
            }
        });
    };
    let username = StoredValue::new(username);
    view! {
        <div>
            <Show
                when=move || open.get()
                fallback=move || view! {
                    <div>
                        <Button id=CHANGE_PASSWORD variant=ButtonVariant::Outline on_click=Callback::new(show)>
                            {t!("Change password")}
                        </Button>
                    </div>
                }
            >
                <form class="grid gap-4 rounded-lg border p-4" method="post" on:submit=submit>
                    // Tells password managers which login to update.
                    <input type="text" name="username" autocomplete="username" value=username.get_value() readonly hidden />
                    <CurrentPasswordField id=CURRENT_PASSWORD error_id="current-password-error" form=current readonly=busy />
                    <NewPasswordFields form=new_password label=t!("New password") readonly=busy />
                    <ErrorAlert message=error.into() />
                    <div class="flex flex-wrap gap-2">
                        <Button submit=true disabled=busy>{t!("Change password")}</Button>
                        <Button variant=ButtonVariant::Ghost disabled=busy on_click=Callback::new(move |_| close())>{t!("Cancel")}</Button>
                    </div>
                </form>
            </Show>
            // Always on the page: screen readers miss a status that appears along
            // with its text.
            <div role="status" class="text-sm">
                {move || changed.get().then(|| view! {
                    <p class="mt-3">{t!("Password changed. All other sessions were signed out.")}</p>
                })}
            </div>
        </div>
    }
}

/// The whole portfolio as CSV: every movement, or what is held today.
#[component]
fn ExportCard(portfolio: Portfolio) -> impl IntoView {
    let pid = portfolio.id;
    let name = portfolio.name.clone();
    let picked = expect_context::<SettingsDrafts>().export_locale;
    let locale = RwSignal::new(
        picked
            .get_untracked()
            .unwrap_or_else(|| Language::current().code().to_owned()),
    );
    Effect::new(move |before: Option<String>| {
        let now = locale.get();
        if before.is_some_and(|b| b != now) {
            picked.set(Some(now.clone()));
        }
        now
    });
    let error = RwSignal::new(None::<Problem>);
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
            let _ = error.try_set(res.err().map(Problem::from));
        });
    };
    let run = StoredValue::new(run);
    view! {
        <Card>
            <CardHeader>
                <CardTitle>{t!("Export: {name}", name = portfolio.name)}</CardTitle>
                <CardDescription>
                    {t!("All accounts as a CSV file, to analyze or keep. To import the data again, use the export of a single account (on its page); otherwise the movements of all accounts end up in one.")}
                </CardDescription>
            </CardHeader>
            <CardContent class="grid gap-4">
                <Field label=t!("Format") r#for="export-locale">
                    <Select
                        id="export-locale"
                        value=locale
                        options=vec![
                            ("de".to_owned(), t!("Excel (German): semicolon, decimal comma").to_owned()),
                            ("en".to_owned(), t!("International: comma, decimal point, ISO date").to_owned()),
                        ]
                    />
                </Field>
                <div class="flex flex-wrap gap-2">
                    <Button variant=ButtonVariant::Outline disabled=pending on_click=Callback::new(move |_| run.with_value(|r| r("movements", t!("movements"))))>
                        {t!("All movements")}
                    </Button>
                    <Button variant=ButtonVariant::Outline disabled=pending on_click=Callback::new(move |_| run.with_value(|r| r("positions", t!("positions"))))>
                        {t!("Positions and balances")}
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
    let error = RwSignal::new(None::<Problem>);
    spawn_local(async move {
        match api::get(&format!("/api/v1/portfolios/{pid}/members")).await {
            Ok(list) => members.set(list),
            Err(e) => error.set(Some(e.into())),
        }
    });
    let SettingsDrafts {
        share_with: username,
        share_role: role,
        ..
    } = expect_context();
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
                    t!("This user does not exist.").into()
                } else {
                    e.into()
                })),
            }
        });
    };
    let portfolios = expect_context::<Portfolios>();
    let remove = move |uid: uuid::Uuid| {
        spawn_local(async move {
            let asked = offline::generation();
            match api::delete(&format!("/api/v1/portfolios/{pid}/members/{uid}")).await {
                Ok(()) if Some(uid) == me => {
                    // Left it: it is gone from the switcher, show another one.
                    portfolios.list.update(|l| l.retain(|p| p.id != pid));
                    let next = portfolios.list.with_untracked(|l| l.first().map(|p| p.id));
                    portfolios.selected.set(next);
                    portfolios.list.with_untracked(|l| api::keep_portfolios(l, asked));
                }
                Ok(()) => members.update(|m| m.retain(|x| x.user.id != uid)),
                Err(e) => error.set(Some(e.into())),
            }
        });
    };
    view! {
        <Card>
            <CardHeader>
                <CardTitle>{t!("Sharing: {name}", name = portfolio.name)}</CardTitle>
                <CardDescription>{t!("Editors can change data, viewers can only look. Only the owner can transfer ownership.")}</CardDescription>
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
                                    <DeleteButton
                                        label=if Some(uid) == me { t!("Leave") } else { t!("Remove") }
                                        question=if Some(uid) == me { t!("Really leave?") } else { t!("Really remove?") }
                                        on_delete=Callback::new(move |()| remove(uid))
                                    />
                                </Show>
                            </div>
                        </div>
                    }
                }).collect_view()}
                <Show when=move || is_owner>
                    <form class="grid gap-3 sm:grid-cols-[1fr_9rem_auto] sm:items-end" on:submit=share>
                        <Field label=t!("Username") r#for="share_user"><Input id="share_user" value=username required=true /></Field>
                        <Field label=t!("Role") r#for="share_role">
                            <Select id="share_role" value=role options=vec![("viewer".to_owned(), t!("Viewer").to_owned()), ("editor".to_owned(), t!("Editor").to_owned())] />
                        </Field>
                        <Button submit=true>{t!("Share with user")}</Button>
                    </form>
                </Show>
            </CardContent>
        </Card>
    }
}

#[component]
fn Invitations() -> impl IntoView {
    let list = RwSignal::new(Vec::<Invitation>::new());
    let SettingsDrafts {
        invitation_link: created,
        invitation_admin: admin,
        ..
    } = expect_context();
    let error = RwSignal::new(None::<Problem>);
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
                Err(e) => error.set(Some(e.into())),
            }
        });
    };
    view! {
        <Card>
            <CardHeader>
                <CardTitle>{t!("Invitations")}</CardTitle>
                <CardDescription>{t!("A link is valid for 7 days and works once.")}</CardDescription>
            </CardHeader>
            <CardContent class="grid gap-3">
                <ErrorAlert message=error.into() />
                <div class="flex items-end gap-2">
                    <Field label=t!("Role") r#for="inv_admin">
                        <Select id="inv_admin" value=admin options=vec![("no".to_owned(), t!("User").to_owned()), ("yes".to_owned(), t!("Admin").to_owned())] />
                    </Field>
                    <Button on_click=Callback::new(create)>{t!("Create invitation")}</Button>
                </div>
                {move || created.get().map(|link| view! {
                    <div class="bg-muted rounded-md p-3 text-sm">
                        <div class="mb-1 font-medium">{t!("New invitation link (shown only now):")}</div>
                        <code class="break-all">{link}</code>
                    </div>
                })}
                {move || list.get().into_iter().map(|i| {
                    let state = match &i.used_by {
                        Some(u) => t!("used by @{name}", name = u.username),
                        None => t!("valid until {day}", day = i.expires_at.format(date_format())),
                    };
                    view! {
                        <div class="flex items-center justify-between text-sm">
                            <span class="text-muted-foreground">{state}</span>
                            {i.admin.then(|| view! { <Badge>{t!("Admin")}</Badge> })}
                        </div>
                    }
                }).collect_view()}
            </CardContent>
        </Card>
    }
}
