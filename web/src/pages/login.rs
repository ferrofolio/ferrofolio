//! Login and sign-up: passkey, username and password, single sign-on.

use ferrofolio_types::SignupMode;
use ferrofolio_types::auth::{
    LoginRequest, PASSWORD_MIN_LENGTH, PasskeyChallenge, PasskeyLoginRequest, PasskeyResponse,
    PasskeySignupRequest, Session as ApiSession, SignupRequest,
};
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;

use crate::ui::{
    Button, ButtonVariant, Card, CardContent, CardDescription, CardHeader, CardTitle, ErrorAlert, Field,
    Input, Logo, PasswordInput,
};
use crate::{Session, ThemeToggle, api, passkey, query_param};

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
    let error = RwSignal::new(query_param("login_error").map(|code| match code.as_str() {
        "forbidden" => "Die Anmeldung über Single Sign-on wurde abgelehnt.".to_owned(),
        "expired" => "Die Anmeldung ist abgelaufen. Bitte noch einmal.".to_owned(),
        _ => "Die Anmeldung über Single Sign-on ist fehlgeschlagen.".to_owned(),
    }));
    let busy = RwSignal::new(false);

    // A demo server tells its shared login, so it is filled in already.
    let demo = info.demo.clone();
    let username = RwSignal::new(demo.as_ref().map(|d| d.username.clone()).unwrap_or_default());
    let password = RwSignal::new(demo.as_ref().map(|d| d.password.clone()).unwrap_or_default());
    let password_visible = RwSignal::new(false);
    let repeat = RwSignal::new(String::new());
    let repeat_visible = RwSignal::new(false);
    let submitted = RwSignal::new(false);
    let too_short = Memo::new(move |_| submitted.get() && is_too_short(&password.read()));
    let mismatch = Memo::new(move |_| repeat_mismatch(&password.read(), &repeat.read(), submitted.get()));
    let display_name = RwSignal::new(String::new());
    let invite = RwSignal::new(invitation.clone().unwrap_or_default());

    let passkeys = info.auth.passkeys && passkey::supported();
    let password_enabled = info.auth.password;

    let finish = move |result: Result<ApiSession, String>| match result {
        Ok(s) => {
            // Drop ?invitation= and ?login_error= from the address bar.
            let _ = window()
                .history()
                .and_then(|h| h.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some("/")));
            session.user.set(Some(s.user));
        }
        Err(e) => {
            error.set(Some(e));
            busy.set(false);
        }
    };

    let password_submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        error.set(None);
        let signup = mode.get_untracked() == Mode::Signup;
        if signup {
            submitted.set(true);
            if too_short.get_untracked() {
                return focus("password");
            }
            if mismatch.get_untracked() {
                return focus("password_repeat");
            }
        }
        busy.set(true);
        // Browsers may remember what a visible text field held on submit.
        password_visible.set(false);
        repeat_visible.set(false);
        let (u, p, d, i) = (
            username.get_untracked(),
            password.get_untracked(),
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
            finish(res.map_err(|e| e.message));
        });
    };

    let passkey_login = move |_| {
        busy.set(true);
        error.set(None);
        let u = username.get_untracked();
        spawn_local(async move {
            finish(passkey_login_flow(u).await);
        });
    };

    let passkey_signup = move |_| {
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

    let oidc = info.auth.oidc.clone();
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

    view! {
        <div class="flex min-h-screen flex-col items-center justify-center gap-6 p-4">
            <div class="flex w-full max-w-sm items-center justify-between">
                <Logo />
                <ThemeToggle />
            </div>
            <Card class="w-full max-w-sm">
                <CardHeader>
                    <CardTitle>
                        {move || if mode.get() == Mode::Login { "Anmelden" } else { "Konto erstellen" }}
                    </CardTitle>
                    <CardDescription>
                        {move || if mode.get() == Mode::Login {
                            "Am schnellsten mit einem Passkey."
                        } else {
                            "Am sichersten mit einem Passkey, ganz ohne Passwort."
                        }}
                    </CardDescription>
                </CardHeader>
                <CardContent class="grid gap-4">
                    <ErrorAlert message=error.into() />
                    {demo.map(|d| view! {
                        <div class="bg-muted/50 rounded-md border p-3 text-sm">
                            <p class="font-medium">"Öffentliche Demo"</p>
                            <p class="text-muted-foreground mt-1">
                                "Anmelden mit "
                                <code class="font-mono">{d.username}</code>
                                " / "
                                <code class="font-mono">{d.password}</code>
                                ". "
                                {if d.read_only {
                                    "Die Beispieldaten sind schreibgeschützt.".to_owned()
                                } else {
                                    let reset = d
                                        .reset_minutes
                                        .map(|m| format!(", die alle {m} Minuten zurückgesetzt werden"))
                                        .unwrap_or_default();
                                    format!("Alle sehen dieselben Beispieldaten{reset}. Bitte keine echten Daten eingeben.")
                                }}
                            </p>
                        </div>
                    })}
                    <Field label="Benutzername" r#for="username">
                        <Input
                            id="username"
                            value=username
                            autocomplete="username webauthn"
                            placeholder="z. B. max"
                        />
                    </Field>
                    <Show when=move || mode.get() == Mode::Signup>
                        <Field label="Anzeigename (optional)" r#for="display_name">
                            <Input id="display_name" value=display_name autocomplete="name" />
                        </Field>
                        <Show when=move || info.signup == SignupMode::Invite>
                            <Field label="Einladung" r#for="invitation">
                                <Input id="invitation" value=invite placeholder="Code aus der Einladung" />
                            </Field>
                        </Show>
                    </Show>

                    <Show when=move || passkeys>
                        <Show
                            when=move || mode.get() == Mode::Login
                            fallback=move || view! {
                                <Button disabled=busy on_click=Callback::new(passkey_signup)>
                                    "Mit Passkey registrieren"
                                </Button>
                            }
                        >
                            <Button disabled=busy on_click=Callback::new(passkey_login)>
                                "Mit Passkey anmelden"
                            </Button>
                        </Show>
                    </Show>

                    {oidc.clone().map(|o| view! {
                        <a
                            href=oidc_href
                            class="border bg-background shadow-xs hover:bg-accent hover:text-accent-foreground dark:bg-input/30 dark:border-input inline-flex h-9 items-center justify-center rounded-md px-4 text-sm font-medium"
                        >
                            {format!("Mit {} anmelden", o.display_name)}
                        </a>
                    })}

                    <Show when=move || password_enabled>
                        <div class="flex items-center gap-3">
                            <div class="bg-border h-px flex-1"></div>
                            <span class="text-muted-foreground shrink-0 text-xs">"oder mit Passwort"</span>
                            <div class="bg-border h-px flex-1"></div>
                        </div>
                        <form class="grid gap-4" on:submit=password_submit>
                            <Field label="Passwort" r#for="password">
                                <PasswordInput
                                    id="password"
                                    value=password
                                    visible=password_visible
                                    autocomplete=Signal::derive(move || {
                                        if mode.get() == Mode::Login { "current-password" } else { "new-password" }
                                    })
                                    invalid=too_short
                                    described_by=Signal::derive(move || {
                                        (mode.get() == Mode::Signup).then_some("password_hint")
                                    })
                                />
                                <Show when=move || mode.get() == Mode::Signup>
                                    <p
                                        id="password_hint"
                                        class=move || if too_short.get() {
                                            "text-destructive text-xs"
                                        } else {
                                            "text-muted-foreground text-xs"
                                        }
                                    >
                                        {format!("Mindestens {PASSWORD_MIN_LENGTH} Zeichen")}
                                    </p>
                                </Show>
                            </Field>
                            <Show when=move || mode.get() == Mode::Signup>
                                <Field label="Passwort wiederholen" r#for="password_repeat">
                                    <PasswordInput
                                        id="password_repeat"
                                        name="Wiederholtes Passwort"
                                        value=repeat
                                        visible=repeat_visible
                                        autocomplete="new-password"
                                        invalid=mismatch
                                        described_by=Signal::derive(move || {
                                            mismatch.get().then_some("password_repeat_error")
                                        })
                                    />
                                    <Show when=move || mismatch.get()>
                                        <p id="password_repeat_error" role="alert" class="text-destructive text-xs">
                                            "Die Passwörter stimmen nicht überein."
                                        </p>
                                    </Show>
                                </Field>
                            </Show>
                            <Button submit=true variant=ButtonVariant::Outline disabled=busy>
                                {move || if mode.get() == Mode::Login { "Anmelden" } else { "Mit Passwort registrieren" }}
                            </Button>
                        </form>
                    </Show>

                    // In sign-up mode the way back to login is always there.
                    <Show when=move || can_signup || mode.get() == Mode::Signup>
                        <button
                            type="button"
                            class="text-muted-foreground hover:text-foreground text-sm underline-offset-4 hover:underline"
                            on:click=move |_| {
                                error.set(None);
                                repeat.set(String::new());
                                submitted.set(false);
                                password_visible.set(false);
                                repeat_visible.set(false);
                                mode.update(|m| *m = if *m == Mode::Login { Mode::Signup } else { Mode::Login });
                            }
                        >
                            {move || if mode.get() == Mode::Login { "Noch kein Konto? Registrieren" } else { "Schon ein Konto? Anmelden" }}
                        </button>
                    </Show>
                </CardContent>
            </Card>
        </div>
    }
}

fn focus(id: &str) {
    if let Some(el) = document().get_element_by_id(id) {
        let _ = el.unchecked_into::<web_sys::HtmlElement>().focus();
    }
}

/// Counts characters like the server does, not bytes.
fn is_too_short(password: &str) -> bool {
    password.chars().count() < PASSWORD_MIN_LENGTH
}

/// Until the form is submitted, a repeat that is right so far is no mismatch,
/// so the message does not show from the first character on.
fn repeat_mismatch(password: &str, repeat: &str, submitted: bool) -> bool {
    if submitted {
        repeat != password
    } else {
        !password.starts_with(repeat)
    }
}

async fn passkey_login_flow(username: String) -> Result<ApiSession, String> {
    let challenge: PasskeyChallenge = api::post(
        "/api/v1/auth/passkeys/login/start",
        &PasskeyLoginRequest {
            username: Some(username).filter(|u| !u.trim().is_empty()),
        },
    )
    .await
    .map_err(|e| e.message)?;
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
    .map_err(|e| e.message)
}

async fn passkey_signup_flow(
    username: String,
    display_name: String,
    invitation: String,
) -> Result<ApiSession, String> {
    let challenge: PasskeyChallenge = api::post(
        "/api/v1/auth/passkeys/signup/start",
        &PasskeySignupRequest {
            username,
            display_name: Some(display_name).filter(|d| !d.trim().is_empty()),
            invitation: Some(invitation).filter(|i| !i.trim().is_empty()),
        },
    )
    .await
    .map_err(|e| e.message)?;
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
    .map_err(|e| e.message)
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
    .map_or("Passkey", |(_, l)| *l);
    label.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_minimum_length_counts_characters() {
        assert!(is_too_short(&"ä".repeat(PASSWORD_MIN_LENGTH - 1)));
        assert!(!is_too_short(&"ä".repeat(PASSWORD_MIN_LENGTH)));
    }

    #[test]
    fn typing_the_same_password_again_is_no_mismatch() {
        for typed in ["", "c", "correct hor", "correct horse"] {
            assert!(!repeat_mismatch("correct horse", typed, false), "{typed:?}");
        }
    }

    #[test]
    fn a_typo_is_a_mismatch_while_typing() {
        assert!(repeat_mismatch("correct horse", "corrext", false));
        assert!(repeat_mismatch("correct horse", "correct horses", false));
        assert!(repeat_mismatch("correct horse", "Correct", false));
    }

    #[test]
    fn an_unfinished_repeat_is_a_mismatch_on_submit() {
        assert!(repeat_mismatch("correct horse", "", true));
        assert!(repeat_mismatch("correct horse", "correct hors", true));
        assert!(!repeat_mismatch("correct horse", "correct horse", true));
    }
}
