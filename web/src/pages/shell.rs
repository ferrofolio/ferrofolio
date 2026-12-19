//! Signed-in layout: header with portfolio switcher, then the page.

use ferrofolio_types::portfolio::{CreatePortfolio, Portfolio};
use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;

use crate::ui::{
    Badge, BadgeVariant, Button, ButtonSize, ButtonVariant, Card, CardContent, CardDescription, CardHeader,
    CardTitle, ErrorAlert, Field, Input,
};
use crate::{Session, ThemeToggle, api};

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Overview,
    Settings,
}

/// The caller's portfolios and the one shown.
#[derive(Clone, Copy)]
pub struct Portfolios {
    pub list: RwSignal<Vec<Portfolio>>,
    pub selected: RwSignal<Option<Uuid>>,
}

impl Portfolios {
    pub fn current(&self) -> Option<Portfolio> {
        let id = self.selected.get()?;
        self.list.with(|l| l.iter().find(|p| p.id == id).cloned())
    }
}

fn stored_selection() -> Option<Uuid> {
    let storage = window().local_storage().ok()??;
    storage
        .get_item("portfolio")
        .ok()?
        .and_then(|s| Uuid::parse_str(&s).ok())
}

#[component]
pub fn Shell() -> impl IntoView {
    let session = Session::get();
    let page = RwSignal::new(Page::Overview);
    let portfolios = Portfolios {
        list: RwSignal::new(Vec::new()),
        selected: RwSignal::new(None),
    };
    provide_context(portfolios);
    let loaded = RwSignal::new(false);
    // A failed load is not an empty account: it gets a retry, not the
    // first-portfolio form.
    let load_error = RwSignal::new(None::<String>);
    let load = move || {
        load_error.set(None);
        spawn_local(async move {
            match api::get::<Vec<Portfolio>>("/api/v1/portfolios").await {
                Ok(list) => {
                    let stored = stored_selection().filter(|id| list.iter().any(|p| p.id == *id));
                    portfolios.selected.set(stored.or(list.first().map(|p| p.id)));
                    portfolios.list.set(list);
                    loaded.set(true);
                }
                Err(e) => load_error.set(Some(e.message)),
            }
        });
    };
    load();
    Effect::new(move |_| {
        if let (Some(id), Ok(Some(storage))) = (portfolios.selected.get(), window().local_storage()) {
            let _ = storage.set_item("portfolio", &id.to_string());
        }
    });

    let logout_error = RwSignal::new(None::<String>);
    let logout = move |_| {
        spawn_local(async move {
            // Only show the login page once the server has ended the session
            // (or it had already expired); otherwise the cookie still works.
            match api::post_empty("/api/v1/auth/logout").await {
                Ok(()) => session.signed_out(),
                Err(e) if e.is_unauthorized() => session.signed_out(),
                Err(e) => logout_error.set(Some(format!("Abmelden fehlgeschlagen: {}", e.message))),
            }
        });
    };

    let user_name = move || session.user.get().map(|u| u.display_name).unwrap_or_default();
    let nav = move |target: Page, label: &'static str| {
        view! {
            <Button
                variant=if page.get() == target { ButtonVariant::Secondary } else { ButtonVariant::Ghost }
                size=ButtonSize::Sm
                on_click=Callback::new(move |_| page.set(target))
            >
                {label}
            </Button>
        }
    };

    let demo = session
        .system
        .get_untracked()
        .and_then(|(_, info)| info.demo)
        .map(|d| match d.reset_minutes {
            _ if d.read_only => "Schreibgeschützte Demo mit Beispieldaten.".to_owned(),
            Some(m) => format!("Demo mit Beispieldaten. Änderungen werden alle {m} Minuten zurückgesetzt."),
            None => "Demo mit Beispieldaten. Bitte keine echten Daten eingeben.".to_owned(),
        });

    view! {
        {demo.map(|text| view! {
            <div class="bg-primary text-primary-foreground px-4 py-1.5 text-center text-xs">{text}</div>
        })}
        <header class="bg-background/95 sticky top-0 z-10 border-b backdrop-blur">
            <div class="mx-auto flex h-14 max-w-6xl items-center gap-4 px-4">
                <span class="text-lg font-semibold tracking-tight">"ferrofolio"</span>
                <PortfolioSwitcher />
                <nav class="flex gap-1">
                    {move || nav(Page::Overview, "Übersicht")}
                    {move || nav(Page::Settings, "Einstellungen")}
                </nav>
                <div class="ml-auto flex items-center gap-2">
                    <span class="text-muted-foreground hidden text-sm sm:inline">{user_name}</span>
                    <ThemeToggle />
                    <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(logout)>
                        "Abmelden"
                    </Button>
                </div>
            </div>
        </header>
        <main class="mx-auto grid max-w-6xl gap-6 px-4 py-8">
            {move || logout_error.get().map(|e| view! { <p class="text-destructive text-sm">{e}</p> })}
            {move || load_error.get().map(|e| view! {
                <div class="grid justify-items-start gap-3">
                    <ErrorAlert message=Signal::derive(move || Some(format!("Portfolios konnten nicht geladen werden: {e}"))) />
                    <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(move |_| load())>
                        "Erneut versuchen"
                    </Button>
                </div>
            })}
            <Show when=move || loaded.get()>
                {move || match (page.get(), portfolios.current()) {
                    (Page::Settings, current) => view! { <super::settings::SettingsPage portfolio=current /> }.into_any(),
                    (Page::Overview, Some(p)) => view! { <super::dashboard::Dashboard portfolio=p /> }.into_any(),
                    (Page::Overview, None) => view! { <CreatePortfolioCard first=true /> }.into_any(),
                }}
            </Show>
        </main>
    }
}

#[component]
fn PortfolioSwitcher() -> impl IntoView {
    let portfolios = expect_context::<Portfolios>();
    view! {
        <Show when=move || { portfolios.list.with(|l| l.len() > 1) }>
            <select
                class="border-input dark:bg-input/30 h-8 rounded-md border bg-transparent px-2 text-sm"
                on:change=move |ev| {
                    if let Ok(id) = Uuid::parse_str(&event_target_value(&ev)) {
                        portfolios.selected.set(Some(id));
                    }
                }
            >
                {move || portfolios.list.get().into_iter().map(|p| {
                    let id = p.id;
                    view! {
                        <option value=id.to_string() selected=move || portfolios.selected.get() == Some(id)>
                            {p.name}
                        </option>
                    }
                }).collect_view()}
            </select>
        </Show>
        <Show when=move || { portfolios.list.with(|l| l.len() == 1) }>
            <span class="text-sm font-medium">{move || portfolios.current().map(|p| p.name)}</span>
        </Show>
    }
}

/// Create a portfolio; on an empty account it is the first thing shown.
#[component]
pub fn CreatePortfolioCard(#[prop(optional)] first: bool) -> impl IntoView {
    let portfolios = expect_context::<Portfolios>();
    let name = RwSignal::new(if first {
        "Mein Portfolio".to_owned()
    } else {
        String::new()
    });
    let error = RwSignal::new(None::<String>);
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let req = CreatePortfolio {
            name: name.get_untracked(),
            base_currency: None,
        };
        spawn_local(async move {
            match api::post::<_, Portfolio>("/api/v1/portfolios", &req).await {
                Ok(p) => {
                    portfolios.selected.set(Some(p.id));
                    portfolios.list.update(|l| l.push(p));
                    name.set(String::new());
                }
                Err(e) => error.set(Some(e.message)),
            }
        });
    };
    view! {
        <Card class=if first { "mx-auto w-full max-w-md" } else { "" }>
            <CardHeader>
                <CardTitle>{if first { "Willkommen bei ferrofolio" } else { "Neues Portfolio" }}</CardTitle>
                <CardDescription>
                    {if first {
                        "Lege dein erstes Portfolio an. Konten, Rücklagen und Freigaben hängen daran."
                    } else {
                        "Zum Beispiel für den Haushalt oder ein Kind. Du kannst es später freigeben."
                    }}
                </CardDescription>
            </CardHeader>
            <CardContent>
                <form class="grid gap-4" on:submit=submit>
                    <ErrorAlert message=error.into() />
                    <Field label="Name" r#for="portfolio_name">
                        <Input id="portfolio_name" value=name required=true />
                    </Field>
                    <Button submit=true>"Portfolio anlegen"</Button>
                </form>
            </CardContent>
        </Card>
    }
}

pub fn role_badge(role: ferrofolio_types::PortfolioRole) -> impl IntoView {
    use ferrofolio_types::PortfolioRole::*;
    let (label, variant) = match role {
        Owner => ("Besitzer", BadgeVariant::Default),
        Editor => ("Bearbeiter", BadgeVariant::Secondary),
        Viewer => ("Leser", BadgeVariant::Outline),
    };
    view! { <Badge variant=variant>{label}</Badge> }
}
