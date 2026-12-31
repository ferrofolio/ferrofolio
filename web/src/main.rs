//! ferrofolio web UI. A client of the public API only; no data access of its own.

mod api;
mod format;
mod i18n;
mod offline;
mod pages;
mod passkey;
mod problem;
mod ui;
mod update;

use ferrofolio_types::SystemInfo;
use ferrofolio_types::auth::User;
use leptos::prelude::*;
use leptos::task::spawn_local;

use i18n::LanguageChoice;
use problem::Problem;
use ui::{
    Button, ButtonSize, ButtonVariant, Card, CardContent, CardDescription, CardHeader, CardTitle,
    TechnicalDetails,
};

fn main() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}

/// Shared across pages.
#[derive(Clone, Copy)]
pub struct Session {
    pub user: RwSignal<Option<User>>,
    pub system: RwSignal<Option<(String, SystemInfo)>>,
    pub language: LanguageChoice,
    /// Shown on the login page after signing out.
    pub farewell: RwSignal<Option<Problem>>,
}

impl Session {
    pub fn get() -> Self {
        expect_context::<Session>()
    }

    /// Called when the backend says the session is gone.
    pub fn signed_out(&self) {
        self.user.set(None);
        offline::reset_shown();
    }
}

/// Query parameter of the current URL.
pub fn query_param(name: &str) -> Option<String> {
    let search = window().location().search().ok()?;
    search
        .trim_start_matches('?')
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.replace('+', " "))
        .map(|v| js_decode(&v))
}

fn js_decode(v: &str) -> String {
    wasm_bindgen_futures::js_sys::decode_uri_component(v)
        .ok()
        .and_then(|s| s.as_string())
        .unwrap_or_else(|| v.to_owned())
}

#[component]
fn App() -> impl IntoView {
    let session = Session {
        user: RwSignal::new(None),
        system: RwSignal::new(None),
        language: LanguageChoice::load(),
        farewell: RwSignal::new(None),
    };
    provide_context(session);
    let (state, set_state) = signal(Loading::Pending);

    spawn_local(async move {
        offline::return_from_sign_in().await;
        let system: Result<SystemInfo, api::Error> = api::get("/api/v1/system").await;
        let base = api::base().await;
        match (system, base) {
            (Ok(info), Ok(base)) => session.system.set(Some((base, info))),
            (Err(e), _) | (_, Err(e)) => {
                set_state.set(Loading::Failed(e.title, e.into()));
                return;
            }
        }
        match api::get::<User>("/api/v1/auth/me").await {
            Ok(user) => {
                offline::claim(user.id).await;
                session.user.set(Some(user));
            }
            Err(e) if e.is_unauthorized() => {}
            Err(e) => {
                set_state.set(Loading::Failed(e.title, e.into()));
                return;
            }
        }
        set_state.set(Loading::Done);
    });

    view! {
        <div class="min-h-screen">
            <offline::OfflineNotice />
            {move || match state.get() {
                Loading::Pending => view! { <Centered title=t!("Connecting to the backend …") /> }.into_any(),
                Loading::Failed(title, problem) => view! { <Centered title problem /> }.into_any(),
                Loading::Done => view! {
                    <Show
                        when=move || session.user.get().is_some()
                        fallback=|| view! { <pages::login::LoginPage /> }
                    >
                        <pages::shell::Shell />
                    </Show>
                }.into_any(),
            }}
            <update::UpdateNotice />
        </div>
    }
}

#[derive(Clone, PartialEq)]
enum Loading {
    Pending,
    Failed(&'static str, Problem),
    Done,
}

#[component]
fn Centered(#[prop(into)] title: String, #[prop(optional, into)] problem: Option<Problem>) -> impl IntoView {
    let (message, details) = problem.map(|p| (p.message, p.details)).unzip();
    let failed = message.is_some();
    view! {
        <div class="flex min-h-screen items-center justify-center p-4">
            <Card class="w-full max-w-lg">
                <CardHeader>
                    <CardTitle>{title}</CardTitle>
                    {message.map(|m| view! { <CardDescription>{m}</CardDescription> })}
                </CardHeader>
                {failed.then(|| view! {
                    <CardContent class="grid justify-items-start gap-4">
                        {details.flatten().map(|text| view! { <TechnicalDetails text open=true /> })}
                        <Button
                            variant=ButtonVariant::Outline
                            size=ButtonSize::Sm
                            on_click=Callback::new(|_| {
                                let _ = window().location().reload();
                            })
                        >
                            {t!("Try again")}
                        </Button>
                    </CardContent>
                })}
            </Card>
        </div>
    }
}

#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    /// Defined in index.html; also runs when the device scheme changes.
    /// Takes the choice too, so it holds where storage is blocked.
    #[wasm_bindgen(js_name = ferrofolioApplyColorScheme)]
    fn apply_color_scheme(choice: &str);
}

/// The user's colour scheme choice. `Auto` follows the device setting.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ColorScheme {
    Auto,
    Light,
    Dark,
}

thread_local! {
    /// The choice made on this page, which wins over storage: saving it may
    /// have failed, and toggles mounted later must show the same choice.
    static PAGE_CHOICE: std::cell::Cell<Option<ColorScheme>> = const { std::cell::Cell::new(None) };
}

impl ColorScheme {
    const KEY: &str = "colorScheme";

    fn stored() -> Self {
        if let Some(choice) = PAGE_CHOICE.with(|c| c.get()) {
            return choice;
        }
        let value = window()
            .local_storage()
            .ok()
            .flatten()
            .and_then(|s| s.get_item(Self::KEY).ok().flatten());
        match value.as_deref() {
            Some("light") => Self::Light,
            Some("dark") => Self::Dark,
            _ => Self::Auto,
        }
    }

    fn value(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Light => Some("light"),
            Self::Dark => Some("dark"),
        }
    }

    fn store(self) {
        PAGE_CHOICE.with(|c| c.set(Some(self)));
        if let Ok(Some(storage)) = window().local_storage() {
            let _ = match self.value() {
                None => storage.remove_item(Self::KEY),
                Some(v) => storage.set_item(Self::KEY, v),
            };
        }
        apply_color_scheme(self.value().unwrap_or("auto"));
    }

    fn next(self) -> Self {
        match self {
            Self::Auto => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::Auto,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Auto => t!("Color scheme: automatic"),
            Self::Light => t!("Color scheme: light"),
            Self::Dark => t!("Color scheme: dark"),
        }
    }

    /// Icon paths (Lucide, ISC licence): monitor, sun, moon.
    fn icon(self) -> impl IntoView {
        match self {
            Self::Auto => view! {
                <rect width="20" height="14" x="2" y="3" rx="2" />
                <line x1="8" x2="16" y1="21" y2="21" />
                <line x1="12" x2="12" y1="17" y2="21" />
            }
            .into_any(),
            Self::Light => view! {
                <circle cx="12" cy="12" r="4" />
                <path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41" />
            }
            .into_any(),
            Self::Dark => view! { <path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z" /> }.into_any(),
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Auto => t!("Follows the device setting. Click for light."),
            Self::Light => t!("Always light. Click for dark."),
            Self::Dark => t!("Always dark. Click to follow the device again."),
        }
    }
}

/// Icon button that cycles Auto → Hell → Dunkel. Auto is the default.
#[component]
pub fn ThemeToggle() -> impl IntoView {
    let scheme = RwSignal::new(ColorScheme::stored());
    let toggle = move |_| {
        let next = scheme.get_untracked().next();
        next.store();
        scheme.set(next);
    };
    view! {
        <button
            type="button"
            class="hover:bg-accent hover:text-accent-foreground dark:hover:bg-accent/50 focus-visible:ring-ring/50 inline-flex size-9 shrink-0 items-center justify-center rounded-md outline-none focus-visible:ring-[3px]"
            title=move || format!("{} – {}", scheme.get().label(), scheme.get().hint())
            aria-label=move || scheme.get().label()
            on:click=toggle
        >
            <svg
                class="size-4"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                stroke-width="2"
                stroke-linecap="round"
                stroke-linejoin="round"
                aria-hidden="true"
            >
                {move || scheme.get().icon()}
            </svg>
        </button>
    }
}
