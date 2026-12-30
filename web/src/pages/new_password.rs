//! Choosing a new password: the rules and the repeat, shared by sign-up and
//! the settings.

use crate::t;
use ferrofolio_types::password::{MIN_LENGTH, is_long_enough};
use leptos::prelude::*;

use crate::i18n::inside;
use crate::ui::{Field, PasswordInput};

const PASSWORD_ID: &str = "new-password";
const REPEAT_ID: &str = "new-password-repeat";

/// Until the form is submitted, a repeat that is right so far is no mismatch,
/// so the message does not show from the first character on.
fn repeat_mismatch(first: &str, repeat: &str, submitted: bool) -> bool {
    if submitted {
        repeat != first
    } else {
        !first.starts_with(repeat)
    }
}

/// A new password and its repeat, with what is wrong about them.
#[derive(Clone, Copy)]
pub struct NewPassword {
    pub password: RwSignal<String>,
    pub visible: RwSignal<bool>,
    repeat: RwSignal<String>,
    repeat_visible: RwSignal<bool>,
    submitted: RwSignal<bool>,
    /// The user's own names, which the password must not contain.
    names: Signal<[String; 2]>,
    refused: RwSignal<Option<Judged>>,
}

/// Only the server has the word lists; it answers for one exact password and
/// the names it goes with.
#[derive(Clone, PartialEq)]
pub struct Judged {
    password: String,
    names: [String; 2],
}

impl NewPassword {
    pub fn new(names: Signal<[String; 2]>) -> Self {
        Self {
            password: RwSignal::new(String::new()),
            visible: RwSignal::new(false),
            repeat: RwSignal::new(String::new()),
            repeat_visible: RwSignal::new(false),
            submitted: RwSignal::new(false),
            names,
            refused: RwSignal::new(None),
        }
    }

    fn long_enough(&self) -> bool {
        is_long_enough(&self.password.read())
    }

    fn too_short(&self) -> bool {
        self.submitted.get() && !self.long_enough()
    }

    fn guessable(&self) -> bool {
        self.refused.with(|refused| {
            refused
                .as_ref()
                .is_some_and(|r| r.password == *self.password.read() && r.names == *self.names.read())
        })
    }

    fn mismatch(&self) -> bool {
        repeat_mismatch(&self.password.read(), &self.repeat.read(), self.submitted.get())
    }

    /// Checks what can be checked here; returns the id of the first field to
    /// correct.
    pub fn submit(&self) -> Option<&'static str> {
        self.refused.set(None);
        self.submitted.set(true);
        untrack(|| {
            if self.too_short() {
                Some(PASSWORD_ID)
            } else {
                self.mismatch().then_some(REPEAT_ID)
            }
        })
    }

    /// What the server is about to judge.
    pub fn judged(&self) -> Judged {
        Judged {
            password: self.password.get_untracked(),
            names: self.names.get_untracked(),
        }
    }

    /// The server found the password too easy to guess; returns the id of its
    /// field.
    pub fn refuse(&self, judged: Judged) -> &'static str {
        self.refused.set(Some(judged));
        PASSWORD_ID
    }

    /// Browsers may remember what a visible text field held on submit.
    pub fn hide(&self) {
        self.visible.set(false);
        self.repeat_visible.set(false);
    }

    pub fn clear(&self) {
        self.password.set(String::new());
        self.repeat.set(String::new());
        self.refused.set(None);
        self.submitted.set(false);
        self.hide();
    }
}

/// The fields for a [`NewPassword`].
#[component]
pub fn NewPasswordFields(
    form: NewPassword,
    #[prop(default = t!("Password"))] label: &'static str,
    #[prop(into)] readonly: Signal<bool>,
) -> impl IntoView {
    let long_enough = Memo::new(move |_| form.long_enough());
    let too_short = Memo::new(move |_| form.too_short());
    let guessable = Memo::new(move |_| form.guessable());
    let mismatch = Memo::new(move |_| form.mismatch());
    view! {
        <Field label=label r#for=PASSWORD_ID>
            <PasswordInput
                id=PASSWORD_ID
                label
                value=form.password
                visible=form.visible
                autocomplete="new-password"
                invalid=Signal::derive(move || too_short.get() || guessable.get())
                described_by="new-password-rules"
                readonly
            />
            <ul id="new-password-rules" class="grid gap-1 text-xs">
                <Rule met=long_enough failed=too_short text=t!("At least {MIN_LENGTH} characters", MIN_LENGTH) />
                <Rule
                    failed=guessable
                    text=t!("Hard to guess: without your name, common passwords or sequences like 1234")
                />
            </ul>
            <p class="text-muted-foreground text-xs">
                {t!("Tip: let your password manager generate one, or take four random words.")}
            </p>
        </Field>
        <Field label=t!("Repeat {label}", label = inside(label)) r#for=REPEAT_ID>
            <PasswordInput
                id=REPEAT_ID
                label=t!("Repeated password")
                value=form.repeat
                visible=form.repeat_visible
                autocomplete="new-password"
                invalid=mismatch
                described_by=Signal::derive(move || {
                    mismatch.get().then_some("new-password-repeat-error")
                })
                readonly
            />
            <Show when=move || mismatch.get()>
                <p id="new-password-repeat-error" role="alert" class="text-destructive text-xs">
                    {t!("The passwords do not match.")}
                </p>
            </Show>
        </Field>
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
                            <span class="sr-only">{t!("Met: ")}</span>
                        </Show>
                        {text}
                    </span>
                }
            >
                <span role="alert"><span class="sr-only">{t!("Not met: ")}</span>{text}</span>
            </Show>
        </li>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "correct horse battery";

    fn form(first: &str, repeat: &str) -> (Owner, NewPassword, RwSignal<[String; 2]>) {
        let owner = Owner::new();
        owner.set();
        let names = RwSignal::new(["max".to_owned(), String::new()]);
        let form = NewPassword::new(names.into());
        form.password.set(first.into());
        form.repeat.set(repeat.into());
        (owner, form, names)
    }

    #[test]
    fn submitting_leads_to_the_first_field_to_correct() {
        let (_owner, form, _) = form("short", "other");
        assert!(!form.too_short());
        assert_eq!(form.submit(), Some(PASSWORD_ID));
        assert!(form.too_short() && form.mismatch());
        form.password.set(GOOD.into());
        assert_eq!(form.submit(), Some(REPEAT_ID));
        assert!(!form.too_short() && form.mismatch());
        form.repeat.set(GOOD.into());
        assert_eq!(form.submit(), None);
        assert!(!form.mismatch());
    }

    #[test]
    fn a_password_is_refused_only_together_with_the_names_it_was_judged_with() {
        let (_owner, form, names) = form(GOOD, GOOD);
        assert_eq!(form.refuse(form.judged()), PASSWORD_ID);
        assert!(form.guessable());
        form.password.set(format!("{GOOD} staple"));
        assert!(!form.guessable());
        form.password.set(GOOD.into());
        assert!(form.guessable());
        names.set(["moritz".into(), String::new()]);
        assert!(!form.guessable());
    }

    #[test]
    fn clearing_forgets_the_passwords_and_what_was_wrong() {
        let (_owner, form, _) = form("short", "other");
        form.submit();
        form.refuse(form.judged());
        form.visible.set(true);
        form.repeat_visible.set(true);
        form.clear();
        assert_eq!((form.password.get(), form.repeat.get()), Default::default());
        assert!(!form.too_short() && !form.guessable() && !form.mismatch());
        assert!(!form.visible.get() && !form.repeat_visible.get());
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
