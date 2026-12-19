//! ferrofolio web UI. A client of the public API only; no data access of its own.

mod api;
mod format;
mod pages;
mod passkey;
mod ui;

use ferrofolio_types::SystemInfo;
use ferrofolio_types::auth::User;
use leptos::prelude::*;
use leptos::task::spawn_local;

use ui::{Button, ButtonSize, ButtonVariant, Card, CardDescription, CardHeader, CardTitle};

fn main() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}

/// Shared across pages.
#[derive(Clone, Copy)]
pub struct Session {
    pub user: RwSignal<Option<User>>,
    pub system: RwSignal<Option<(String, SystemInfo)>>,
}

impl Session {
    pub fn get() -> Self {
        expect_context::<Session>()
    }

    /// Called when the backend says the session is gone.
    pub fn signed_out(&self) {
        self.user.set(None);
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
    };
    provide_context(session);
    let (state, set_state) = signal(Loading::Pending);

    spawn_local(async move {
        let system: Result<SystemInfo, api::Error> = api::get("/api/v1/system").await;
        let base = api::base().await;
        match (system, base) {
            (Ok(info), Ok(base)) => session.system.set(Some((base, info))),
            (Err(e), _) | (_, Err(e)) => {
                set_state.set(Loading::Failed(e.message));
                return;
            }
        }
        if let Ok(user) = api::get::<User>("/api/v1/auth/me").await {
            session.user.set(Some(user));
        }
        set_state.set(Loading::Done);
    });

    view! {
        <div class="min-h-screen">
            {move || match state.get() {
                Loading::Pending => view! { <Centered title="Verbinde mit dem Backend …" /> }.into_any(),
                Loading::Failed(e) => view! { <Centered title="Backend nicht erreichbar" detail=e /> }.into_any(),
                Loading::Done => view! {
                    <Show
                        when=move || session.user.get().is_some()
                        fallback=|| view! { <pages::login::LoginPage /> }
                    >
                        <pages::shell::Shell />
                    </Show>
                }.into_any(),
            }}
        </div>
    }
}

#[derive(Clone, PartialEq)]
enum Loading {
    Pending,
    Failed(String),
    Done,
}

#[component]
fn Centered(#[prop(into)] title: String, #[prop(optional, into)] detail: String) -> impl IntoView {
    view! {
        <div class="flex min-h-screen items-center justify-center p-4">
            <Card class="w-full max-w-sm">
                <CardHeader>
                    <CardTitle>{title}</CardTitle>
                    <CardDescription>{detail}</CardDescription>
                </CardHeader>
            </Card>
        </div>
    }
}

#[component]
pub fn ThemeToggle() -> impl IntoView {
    let toggle = move |_| {
        let Some(root) = document().document_element() else {
            return;
        };
        let dark = root.class_list().toggle("dark").unwrap_or(false);
        if let Ok(Some(storage)) = window().local_storage() {
            let _ = storage.set_item("theme", if dark { "dark" } else { "light" });
        }
    };
    view! {
        <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm on_click=Callback::new(toggle)>
            "Hell/Dunkel"
        </Button>
    }
}
