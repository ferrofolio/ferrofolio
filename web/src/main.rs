//! ferrofolio web UI. A client of the public API only; no data access of its own.

mod api;
mod ui;

use ferrofolio_types::{EncryptionMode, SignupMode, SystemInfo};
use leptos::prelude::*;

use ui::{
    Badge, BadgeVariant, Button, ButtonSize, ButtonVariant, Card, CardContent, CardDescription, CardHeader,
    CardTitle,
};

fn main() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}

#[component]
fn App() -> impl IntoView {
    let system = LocalResource::new(api::system_info);

    view! {
        <div class="min-h-screen">
            <header class="border-b">
                <div class="mx-auto flex h-14 max-w-5xl items-center justify-between px-4">
                    <span class="text-lg font-semibold tracking-tight">"ferrofolio"</span>
                    <ThemeToggle />
                </div>
            </header>
            <main class="mx-auto grid max-w-5xl gap-6 px-4 py-8">
                <div>
                    <h1 class="text-2xl font-semibold tracking-tight">"Willkommen"</h1>
                    <p class="text-muted-foreground text-sm">
                        "Grundgerüst der Web-UI. Konten, Rücklagen und Depots folgen in M1."
                    </p>
                </div>
                {move || match system.get() {
                    None => view! { <StatusCard title="Verbinde mit dem Backend …" /> }.into_any(),
                    Some(Err(e)) => view! { <StatusCard title="Backend nicht erreichbar" detail=e /> }.into_any(),
                    Some(Ok((base, info))) => view! { <SystemCard base info /> }.into_any(),
                }}
            </main>
        </div>
    }
}

#[component]
fn StatusCard(#[prop(into)] title: String, #[prop(optional, into)] detail: String) -> impl IntoView {
    view! {
        <Card>
            <CardHeader>
                <CardTitle>{title}</CardTitle>
                <CardDescription>{detail}</CardDescription>
            </CardHeader>
        </Card>
    }
}

#[component]
fn SystemCard(base: String, info: SystemInfo) -> impl IntoView {
    let mut logins = Vec::new();
    if info.auth.passkeys {
        logins.push("Passkey".to_owned());
    }
    if info.auth.password {
        logins.push("Passwort".to_owned());
    }
    if let Some(oidc) = &info.auth.oidc {
        logins.push(oidc.display_name.clone());
    }
    let signup = match info.signup {
        SignupMode::Open => "offen",
        SignupMode::Invite => "nur mit Einladung",
        SignupMode::OidcOnly => "nur über OIDC",
        SignupMode::Closed => "geschlossen",
    };
    let encryption = match info.encryption {
        EncryptionMode::Off => "aus",
        EncryptionMode::AtRest => "ruhende Daten",
        EncryptionMode::UserKeys => "pro Portfolio",
    };

    view! {
        <Card>
            <CardHeader>
                <CardTitle>"Server"</CardTitle>
                <CardDescription>{format!("{} {} unter {base}", info.name, info.version)}</CardDescription>
            </CardHeader>
            <CardContent>
                <dl class="grid grid-cols-[max-content_1fr] gap-x-6 gap-y-3 text-sm">
                    <dt class="text-muted-foreground">"Anmeldung"</dt>
                    <dd class="flex flex-wrap gap-1.5">
                        {logins.into_iter().map(|l| view! { <Badge variant=BadgeVariant::Secondary>{l}</Badge> }).collect_view()}
                    </dd>
                    <dt class="text-muted-foreground">"Registrierung"</dt>
                    <dd>{signup}</dd>
                    <dt class="text-muted-foreground">"Verschlüsselung"</dt>
                    <dd>{encryption}</dd>
                    <dt class="text-muted-foreground">"Admin-Dashboard"</dt>
                    <dd>
                        {if info.admin_dashboard {
                            view! { <Badge>"aktiv"</Badge> }.into_any()
                        } else {
                            view! { <Badge variant=BadgeVariant::Outline>"aus"</Badge> }.into_any()
                        }}
                    </dd>
                </dl>
            </CardContent>
        </Card>
    }
}

#[component]
fn ThemeToggle() -> impl IntoView {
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
