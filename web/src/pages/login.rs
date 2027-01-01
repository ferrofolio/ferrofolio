//! Login and sign-up: passkey, username and password, single sign-on.

use crate::t;
use ferrofolio_types::SignupMode;
use ferrofolio_types::auth::{
    LoginRequest, PasskeyChallenge, PasskeyLoginRequest, PasskeyResponse, PasskeySignupRequest,
    Session as ApiSession, SignupRequest,
};
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;

use super::new_password::{NewPassword, NewPasswordFields};
use crate::problem::Problem;
use crate::ui::{
    Button, ButtonVariant, Card, CardContent, CardDescription, CardHeader, CardTitle, ErrorAlert, Field,
    Input, Logo, PasswordInput,
};
use crate::{Session, ThemeToggle, api, offline, passkey, query_param};

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Login,
    Signup,
}

#[component]
pub fn LoginPage() -> impl IntoView {
    let session = Session::get();
    let (base, info) = session.system.get_untracked().expect("system info is loaded");
    let invitation = query_param("invitation");
    // The first account can always be created with a password (see
    // `setup`); after that the signup mode decides.
    let can_signup = info.setup || (info.signup != SignupMode::Closed && info.signup != SignupMode::OidcOnly);
    // An invitation link opens the sign-up form, but only where signing up
    // works; on a closed server it would hide the login.
    let mode = RwSignal::new(if invitation.is_some() && can_signup {
        Mode::Signup
    } else {
        Mode::Login
    });
    let error = RwSignal::new(query_param("login_error").map(|code| {
        let message = match code.as_str() {
            "expired" => return t!("The sign-in has expired. Please try again.").into(),
            "forbidden" => {
                t!("Single sign-on was refused. The backend's log gives the reason.")
            }
            _ => {
                t!("Single sign-on failed. The backend's log gives the reason.")
            }
        };
        Problem::in_log(message, "single sign-on")
    }));
    if let Some(farewell) = session.farewell.try_update_untracked(Option::take).flatten() {
        error.set(Some(farewell));
    }
    let busy = RwSignal::new(false);

    // A demo server tells its shared login, so it is filled in already.
    let demo = info.demo.clone();
    let username = RwSignal::new(demo.as_ref().map(|d| d.username.clone()).unwrap_or_default());
    let display_name = RwSignal::new(String::new());
    let new_password = NewPassword::new(Signal::derive(move || [username.get(), display_name.get()]));
    if let Some(demo) = &demo {
        new_password.password.set(demo.password.clone());
    }
    let invite = RwSignal::new(invitation.clone().unwrap_or_default());

    let passkeys = info.auth.passkeys && passkey::supported();
    let password_enabled = info.auth.password;

    let finish = move |result: Result<ApiSession, Problem>| match result {
        Ok(s) => {
            // Drop ?invitation= and ?login_error= from the address bar.
            let _ = window()
                .history()
                .and_then(|h| h.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some("/")));
            spawn_local(async move {
                offline::forget().await;
                offline::claim(s.user.id).await;
                offline::reset_shown();
                session.user.set(Some(s.user));
            });
        }
        Err(e) => {
            error.set(Some(e));
            busy.set(false);
        }
    };

    let password_submit = move || {
        error.set(None);
        let signup = mode.get_untracked() == Mode::Signup;
        if signup && let Some(field) = new_password.submit() {
            return focus(field);
        }
        busy.set(true);
        new_password.hide();
        let judged = new_password.judged();
        let (u, p, d, i) = (
            username.get_untracked(),
            new_password.password.get_untracked(),
            display_name.get_untracked(),
            invite.get_untracked(),
        );
        spawn_local(async move {
            let res = if signup {
                api::post(
                    "/api/v1/auth/signup",
                    &SignupRequest {
                        username: u,
                        password: p,
                        display_name: Some(d).filter(|d| !d.trim().is_empty()),
                        invitation: Some(i).filter(|i| !i.trim().is_empty()),
                    },
                )
                .await
            } else {
                api::post(
                    "/api/v1/auth/login",
                    &LoginRequest {
                        username: u,
                        password: p,
                    },
                )
                .await
            };
            match res {
                Err(e) if e.code == "weak_password" => {
                    busy.set(false);
                    focus(new_password.refuse(judged));
                }
                res => finish(res.map_err(Problem::from)),
            }
        });
    };

    let passkey_login = move || {
        busy.set(true);
        error.set(None);
        let u = username.get_untracked();
        spawn_local(async move {
            finish(passkey_login_flow(u).await);
        });
    };

    let passkey_signup = move || {
        busy.set(true);
        error.set(None);
        let (u, d, i) = (
            username.get_untracked(),
            display_name.get_untracked(),
            invite.get_untracked(),
        );
        spawn_local(async move {
            finish(passkey_signup_flow(u, d, i).await);
        });
    };

    let oidc = StoredValue::new(info.auth.oidc.clone());
    // Follows the invitation field, so a typed or corrected token is used.
    let oidc_href = Signal::derive(move || {
        let origin = window().location().origin().unwrap_or_default();
        let mut href = format!(
            "{base}/api/v1/auth/oidc/start?return_to={}",
            String::from(wasm_bindgen_futures::js_sys::encode_uri_component(&format!(
                "{origin}/"
            )))
        );
        let i = invite.get();
        let i = i.trim();
        if !i.is_empty() {
            href.push_str(&format!(
                "&invitation={}",
                String::from(wasm_bindgen_futures::js_sys::encode_uri_component(i))
            ));
        }
        href
    });

    let needs_invitation = info.signup == SignupMode::Invite;
    let form = move |mode: Mode| {
        let signup = mode == Mode::Signup;
        let use_passkey = move || if signup { passkey_signup() } else { passkey_login() };
        view! {
            <form
                class="grid gap-4"
                id=if signup { "signup" } else { "login" }
                method="post"
                on:submit=move |ev| {
                    ev.prevent_default();
                    if password_enabled {
                        password_submit();
                    } else if passkeys {
                        use_passkey();
                    }
                }
            >
                <Field label=t!("Username") r#for="username">
                    <Input
                        id="username"
                        value=username
                        autocomplete=if signup { "username" } else { "username webauthn" }
                        placeholder=t!("e.g. max")
                        required=signup || password_enabled
                        verbatim=true
                        readonly=busy
                        attr:name="username"
                    />
                </Field>
                {signup.then(|| view! {
                    <Field label=t!("Display name (optional)") r#for="display_name">
                        <Input
                            id="display_name"
                            value=display_name
                            autocomplete="name"
                            readonly=busy
                            attr:name="display_name"
                        />
                    </Field>
                    {needs_invitation.then(|| view! {
                        <Field label=t!("Invitation") r#for="invitation">
                            <Input
                                id="invitation"
                                value=invite
                                placeholder=t!("Code from the invitation")
                                autocomplete="off"
                                verbatim=true
                                readonly=busy
                            />
                        </Field>
                    })}
                })}

                {passkeys.then(|| view! {
                    // Without passwords this is the submit button, so Enter
                    // works and stops working while a request is running.
                    <Button
                        submit=!password_enabled
                        disabled=busy
                        on_click=Callback::new(move |_| if password_enabled { use_passkey() })
                    >
                        {if signup { t!("Sign up with a passkey") } else { t!("Sign in with a passkey") }}
                    </Button>
                })}

                {oidc.get_value().map(|o| view! {
                    <a
                        href=oidc_href
                        on:click=|_| offline::leave_to_sign_in()
                        class="border bg-background shadow-xs hover:bg-accent hover:text-accent-foreground dark:bg-input/30 dark:border-input inline-flex h-9 items-center justify-center rounded-md px-4 text-sm font-medium"
                    >
                        {t!("Sign in with {provider}", provider = o.display_name)}
                    </a>
                })}

                {password_enabled.then(|| view! {
                    <div class="flex items-center gap-3">
                        <div class="bg-border h-px flex-1"></div>
                        <span class="text-muted-foreground shrink-0 text-xs">{t!("or with a password")}</span>
                        <div class="bg-border h-px flex-1"></div>
                    </div>
                    {if signup {
                        view! {
                            <NewPasswordFields form=new_password readonly=busy />
                        }.into_any()
                    } else {
                        view! {
                            <Field label=t!("Password") r#for="password">
                                <PasswordInput
                                    id="password"
                                    value=new_password.password
                                    visible=new_password.visible
                                    autocomplete="current-password"
                                    readonly=busy
                                />
                            </Field>
                        }.into_any()
                    }}
                    <Button submit=true variant=ButtonVariant::Outline disabled=busy>
                        {if signup { t!("Sign up with a password") } else { t!("Sign in") }}
                    </Button>
                })}
            </form>
        }
    };

    view! {
        <div class="flex min-h-screen flex-col items-center justify-center gap-6 p-4">
            <div class="flex w-full max-w-sm items-center justify-between">
                <Logo />
                <ThemeToggle />
            </div>
            <Card class="w-full max-w-sm">
                <CardHeader>
                    <CardTitle>
                        {move || if mode.get() == Mode::Login { t!("Sign in") } else { t!("Create an account") }}
                    </CardTitle>
                    <CardDescription>
                        {move || if mode.get() == Mode::Login {
                            t!("A passkey is the fastest way.")
                        } else {
                            t!("A passkey is the safest way, with no password at all.")
                        }}
                    </CardDescription>
                </CardHeader>
                <CardContent class="grid gap-4">
                    <ErrorAlert message=error.into() />
                    {demo.map(|d| view! {
                        <div class="bg-muted/50 rounded-md border p-3 text-sm">
                            <p class="font-medium">{t!("Public demo")}</p>
                            <p class="text-muted-foreground mt-1">
                                {t!("Sign in with ")}
                                <code class="font-mono">{d.username}</code>
                                " / "
                                <code class="font-mono">{d.password}</code>
                                ". "
                                {if d.read_only {
                                    t!("The sample data is read-only.").to_owned()
                                } else {
                                    let reset = d
                                        .reset_minutes
                                        .map(|m| t!(", which is reset every {m} minutes", m))
                                        .unwrap_or_default();
                                    t!("Everyone sees the same sample data{reset}. Please do not enter real data.", reset)
                                }}
                            </p>
                        </div>
                    })}
                    // Two separate forms: password managers read a form once and
                    // miss it when the same fields change their meaning.
                    <Show
                        when=move || mode.get() == Mode::Login
                        fallback=move || form(Mode::Signup)
                    >
                        {form(Mode::Login)}
                    </Show>

                    // In sign-up mode the way back to login is always there.
                    <Show when=move || can_signup || mode.get() == Mode::Signup>
                        <button
                            type="button"
                            class="text-muted-foreground hover:text-foreground text-sm underline-offset-4 hover:underline disabled:pointer-events-none disabled:opacity-50"
                            disabled=move || busy.get()
                            on:click=move |_| {
                                error.set(None);
                                new_password.clear();
                                mode.update(|m| *m = if *m == Mode::Login { Mode::Signup } else { Mode::Login });
                            }
                        >
                            {move || if mode.get() == Mode::Login { t!("No account yet? Sign up") } else { t!("Already have an account? Sign in") }}
                        </button>
                    </Show>
                </CardContent>
            </Card>
        </div>
    }
}

pub fn focus(id: &str) {
    if let Some(el) = document().get_element_by_id(id) {
        let _ = el.unchecked_into::<web_sys::HtmlElement>().focus();
    }
}

async fn passkey_login_flow(username: String) -> Result<ApiSession, Problem> {
    let challenge: PasskeyChallenge = api::post(
        "/api/v1/auth/passkeys/login/start",
        &PasskeyLoginRequest {
            username: Some(username).filter(|u| !u.trim().is_empty()),
        },
    )
    .await?;
    let credential = passkey::get(&challenge.options).await?;
    api::post(
        "/api/v1/auth/passkeys/login/finish",
        &PasskeyResponse {
            challenge_id: challenge.challenge_id,
            credential,
            label: None,
        },
    )
    .await
    .map_err(Problem::from)
}

async fn passkey_signup_flow(
    username: String,
    display_name: String,
    invitation: String,
) -> Result<ApiSession, Problem> {
    let challenge: PasskeyChallenge = api::post(
        "/api/v1/auth/passkeys/signup/start",
        &PasskeySignupRequest {
            username,
            display_name: Some(display_name).filter(|d| !d.trim().is_empty()),
            invitation: Some(invitation).filter(|i| !i.trim().is_empty()),
        },
    )
    .await?;
    let credential = passkey::create(&challenge.options).await?;
    api::post(
        "/api/v1/auth/passkeys/signup/finish",
        &PasskeyResponse {
            challenge_id: challenge.challenge_id,
            credential,
            label: Some(device_label()),
        },
    )
    .await
    .map_err(Problem::from)
}

/// A guess for the passkey's name, e.g. "iPhone" or "Mac".
pub fn device_label() -> String {
    let ua = window().navigator().user_agent().unwrap_or_default();
    let label = [
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Android", "Android"),
        ("Macintosh", "Mac"),
        ("Windows", "Windows"),
        ("Linux", "Linux"),
    ]
    .iter()
    .find(|(needle, _)| ua.contains(needle))
    .map_or(t!("Passkey"), |(_, l)| *l);
    label.to_owned()
}
