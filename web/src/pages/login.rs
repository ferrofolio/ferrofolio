//! Login and sign-up: passkey, username and password, single sign-on.

use ferrofolio_types::SignupMode;
use ferrofolio_types::auth::{
    LoginRequest, PasskeyChallenge, PasskeyLoginRequest, PasskeyResponse, PasskeySignupRequest,
    Session as ApiSession, SignupRequest,
};
use ferrofolio_types::password::{MIN_LENGTH, is_long_enough};
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;

use crate::problem::Problem;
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
    let error = RwSignal::new(query_param("login_error").map(|code| {
        let message = match code.as_str() {
            "expired" => return "Die Anmeldung ist abgelaufen. Bitte noch einmal.".into(),
            "forbidden" => {
                "Die Anmeldung über Single Sign-on wurde abgelehnt. Den Grund nennt das Log des Backends."
            }
            _ => {
                "Die Anmeldung über Single Sign-on ist fehlgeschlagen. Den Grund nennt das Log des Backends."
            }
        };
        Problem::in_log(message, "single sign-on")
    }));
    let busy = RwSignal::new(false);

    // A demo server tells its shared login, so it is filled in already.
    let demo = info.demo.clone();
    let username = RwSignal::new(demo.as_ref().map(|d| d.username.clone()).unwrap_or_default());
    let password = RwSignal::new(demo.as_ref().map(|d| d.password.clone()).unwrap_or_default());
    let display_name = RwSignal::new(String::new());
    let password_visible = RwSignal::new(false);
    let repeat = RwSignal::new(String::new());
    let repeat_visible = RwSignal::new(false);
    let submitted = RwSignal::new(false);
    let long_enough = Memo::new(move |_| is_long_enough(&password.read()));
    let too_short = Signal::derive(move || submitted.get() && !long_enough.get());
    // Only the server has the word lists; it answers for one exact password
    // and the names sent with it.
    let judged = [password, username, display_name];
    let rejected = RwSignal::new(None::<[String; 3]>);
    let guessable = Memo::new(move |_| rejected.get() == Some(judged.map(|field| field.get())));
    let mismatch = Memo::new(move |_| repeat_mismatch(&password.read(), &repeat.read(), submitted.get()));
    let invite = RwSignal::new(invitation.clone().unwrap_or_default());

    let passkeys = info.auth.passkeys && passkey::supported();
    let password_enabled = info.auth.password;

    let finish = move |result: Result<ApiSession, Problem>| match result {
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

    let password_submit = move || {
        error.set(None);
        rejected.set(None);
        let signup = mode.get_untracked() == Mode::Signup;
        if signup {
            submitted.set(true);
            if too_short.get_untracked() {
                return focus("new-password");
            }
            if mismatch.get_untracked() {
                return focus("new-password-repeat");
            }
        }
        busy.set(true);
        // Browsers may remember what a visible text field held on submit.
        password_visible.set(false);
        repeat_visible.set(false);
        let sent = judged.map(|field| field.get_untracked());
        let i = invite.get_untracked();
        spawn_local(async move {
            let [p, u, d] = sent.clone();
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
                    rejected.set(Some(sent));
                    busy.set(false);
                    focus("new-password");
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
                <Field label="Benutzername" r#for="username">
                    <Input
                        id="username"
                        value=username
                        autocomplete=if signup { "username" } else { "username webauthn" }
                        placeholder="z. B. max"
                        required=signup || password_enabled
                        verbatim=true
                        readonly=busy
                        attr:name="username"
                    />
                </Field>
                {signup.then(|| view! {
                    <Field label="Anzeigename (optional)" r#for="display_name">
                        <Input
                            id="display_name"
                            value=display_name
                            autocomplete="name"
                            readonly=busy
                            attr:name="display_name"
                        />
                    </Field>
                    {needs_invitation.then(|| view! {
                        <Field label="Einladung" r#for="invitation">
                            <Input
                                id="invitation"
                                value=invite
                                placeholder="Code aus der Einladung"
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
                        {if signup { "Mit Passkey registrieren" } else { "Mit Passkey anmelden" }}
                    </Button>
                })}

                {oidc.get_value().map(|o| view! {
                    <a
                        href=oidc_href
                        class="border bg-background shadow-xs hover:bg-accent hover:text-accent-foreground dark:bg-input/30 dark:border-input inline-flex h-9 items-center justify-center rounded-md px-4 text-sm font-medium"
                    >
                        {format!("Mit {} anmelden", o.display_name)}
                    </a>
                })}

                {password_enabled.then(|| view! {
                    <div class="flex items-center gap-3">
                        <div class="bg-border h-px flex-1"></div>
                        <span class="text-muted-foreground shrink-0 text-xs">"oder mit Passwort"</span>
                        <div class="bg-border h-px flex-1"></div>
                    </div>
                    {if signup {
                        view! {
                            <Field label="Passwort" r#for="new-password">
                                <PasswordInput
                                    id="new-password"
                                    value=password
                                    visible=password_visible
                                    autocomplete="new-password"
                                    invalid=Signal::derive(move || too_short.get() || guessable.get())
                                    described_by="new-password-rules"
                                    readonly=busy
                                />
                                <ul id="new-password-rules" class="grid gap-1 text-xs">
                                    <Rule met=long_enough failed=too_short text=format!("Mindestens {MIN_LENGTH} Zeichen") />
                                    <Rule
                                        failed=guessable
                                        text="Schwer zu erraten: ohne deinen Namen, gängige Passwörter oder Folgen wie 1234"
                                    />
                                </ul>
                                <p class="text-muted-foreground text-xs">
                                    "Tipp: Lass dir eines vom Passwortmanager erzeugen oder nimm vier zufällige Wörter."
                                </p>
                            </Field>
                            <Field label="Passwort wiederholen" r#for="new-password-repeat">
                                <PasswordInput
                                    id="new-password-repeat"
                                    label="Wiederholtes Passwort"
                                    value=repeat
                                    visible=repeat_visible
                                    autocomplete="new-password"
                                    invalid=mismatch
                                    described_by=Signal::derive(move || {
                                        mismatch.get().then_some("new-password-repeat-error")
                                    })
                                    readonly=busy
                                />
                                <Show when=move || mismatch.get()>
                                    <p id="new-password-repeat-error" role="alert" class="text-destructive text-xs">
                                        "Die Passwörter stimmen nicht überein."
                                    </p>
                                </Show>
                            </Field>
                        }.into_any()
                    } else {
                        view! {
                            <Field label="Passwort" r#for="password">
                                <PasswordInput
                                    id="password"
                                    value=password
                                    visible=password_visible
                                    autocomplete="current-password"
                                    readonly=busy
                                />
                            </Field>
                        }.into_any()
                    }}
                    <Button submit=true variant=ButtonVariant::Outline disabled=busy>
                        {if signup { "Mit Passwort registrieren" } else { "Anmelden" }}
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
                                password.set(String::new());
                                repeat.set(String::new());
                                rejected.set(None);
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

/// One requirement for the password: neutral at first, ticked once known to be
/// met, red when the form was submitted without it.
#[component]
fn Rule(
    #[prop(optional, into)] met: Signal<bool>,
    #[prop(into)] failed: Signal<bool>,
    #[prop(into)] text: Signal<String>,
) -> impl IntoView {
    view! {
        <li class=move || match (met.get(), failed.get()) {
            (true, _) => "flex gap-1.5 text-emerald-700 dark:text-emerald-400",
            (false, true) => "text-destructive flex gap-1.5",
            (false, false) => "text-muted-foreground flex gap-1.5",
        }>
            <svg
                class="mt-0.5 size-3 shrink-0"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                stroke-width="3"
                stroke-linecap="round"
                stroke-linejoin="round"
                aria-hidden="true"
            >
                <path d=move || match (met.get(), failed.get()) {
                    (true, _) => "M20 6 9 17l-5-5",
                    (false, true) => "M18 6 6 18M6 6l12 12",
                    (false, false) => "M12 4a8 8 0 1 0 0 16 8 8 0 0 0 0-16",
                } />
            </svg>
            <Show
                when=move || failed.get()
                fallback=move || view! {
                    <span>
                        <Show when=move || met.get()>
                            <span class="sr-only">"Erfüllt: "</span>
                        </Show>
                        {text}
                    </span>
                }
            >
                <span role="alert"><span class="sr-only">"Nicht erfüllt: "</span>{text}</span>
            </Show>
        </li>
    }
}

/// Until the form is submitted, a repeat that is right so far is no mismatch,
/// so the message does not show from the first character on.
fn repeat_mismatch(first: &str, repeat: &str, submitted: bool) -> bool {
    if submitted {
        repeat != first
    } else {
        !first.starts_with(repeat)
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
    .map_or("Passkey", |(_, l)| *l);
    label.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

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
