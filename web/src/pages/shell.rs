//! Signed-in layout: header with portfolio switcher, then the page.

use crate::t;
use ferrofolio_types::portfolio::{CreatePortfolio, Portfolio};
use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;

use super::savings_goals::SavingsStores;
use crate::problem::Problem;
use crate::ui::{
    Badge, BadgeVariant, Button, ButtonSize, ButtonVariant, Card, CardContent, CardDescription, CardHeader,
    CardTitle, ErrorAlert, Field, Input, Logo, ProblemAlert,
};
use crate::{Session, ThemeToggle, api, offline};

/// The pages of the signed-in area. Each has its own URL fragment, so the
/// browser's back button and bookmarks work.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Overview,
    Holdings,
    Plans,
    Accounts,
    SavingsGoals,
    Settings,
    /// Detail page of one position. The portfolio is part of the address,
    /// so a bookmark opens the right one whatever is selected.
    Holding {
        portfolio: Uuid,
        id: Uuid,
    },
    /// Detail page of one account, with its portfolio like `Holding`.
    Account {
        portfolio: Uuid,
        id: Uuid,
    },
    /// The same for an account opened as a depot.
    Depot {
        portfolio: Uuid,
        id: Uuid,
    },
}

/// A top-level section and the sub-pages in it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Overview,
    Depot,
    Cash,
    Settings,
}

impl Page {
    const ALL: [Page; 6] = [
        Page::Overview,
        Page::Holdings,
        Page::Plans,
        Page::Accounts,
        Page::SavingsGoals,
        Page::Settings,
    ];

    fn hash(self) -> String {
        match self {
            Page::Overview => "#/".into(),
            Page::Holdings => "#/investments".into(),
            Page::Plans => "#/investments/plans".into(),
            Page::Accounts => "#/accounts".into(),
            Page::SavingsGoals => "#/accounts/goals".into(),
            Page::Settings => "#/settings".into(),
            Page::Holding { portfolio, id } => format!("#/portfolio/{portfolio}/investments/position/{id}"),
            Page::Account { portfolio, id } => format!("#/portfolio/{portfolio}/accounts/{id}"),
            Page::Depot { portfolio, id } => format!("#/portfolio/{portfolio}/investments/{id}"),
        }
    }

    fn from_hash(hash: &str) -> Page {
        // Parameters after the route (e.g. `?bank=connected`) are for the page.
        let hash = hash.split_once('?').map_or(hash, |(route, _)| route);
        let hash = &without_german(hash);
        if let Some(page) = Self::detail_from_hash(hash) {
            return page;
        }
        Page::ALL
            .into_iter()
            .find(|p| p.hash() == *hash)
            .unwrap_or(Page::Overview)
    }

    /// `#/portfolio/{portfolio}/` and then `investments/position/{id}`,
    /// `investments/{id}` or `accounts/{id}`.
    fn detail_from_hash(hash: &str) -> Option<Page> {
        let rest = hash.strip_prefix("#/portfolio/")?;
        let (portfolio, rest) = rest.split_once('/')?;
        let portfolio = Uuid::parse_str(portfolio).ok()?;
        if let Some(id) = rest.strip_prefix("investments/position/") {
            return Some(Page::Holding {
                portfolio,
                id: Uuid::parse_str(id).ok()?,
            });
        }
        if let Some(id) = rest.strip_prefix("investments/") {
            return Some(Page::Depot {
                portfolio,
                id: Uuid::parse_str(id).ok()?,
            });
        }
        let id = rest.strip_prefix("accounts/")?;
        Some(Page::Account {
            portfolio,
            id: Uuid::parse_str(id).ok()?,
        })
    }

    /// The portfolio named in the address, on detail pages.
    pub fn portfolio(self) -> Option<Uuid> {
        match self {
            Page::Holding { portfolio, .. }
            | Page::Account { portfolio, .. }
            | Page::Depot { portfolio, .. } => Some(portfolio),
            _ => None,
        }
    }

    pub fn section(self) -> Section {
        match self {
            Page::Overview => Section::Overview,
            Page::Holdings | Page::Plans | Page::Holding { .. } | Page::Depot { .. } => Section::Depot,
            Page::Accounts | Page::SavingsGoals | Page::Account { .. } => Section::Cash,
            Page::Settings => Section::Settings,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Page::Overview => t!("Overview"),
            Page::Holdings => t!("Positions"),
            Page::Plans => t!("Savings plans"),
            Page::Accounts => t!("Accounts"),
            Page::SavingsGoals => t!("Savings goals"),
            Page::Settings => t!("Settings"),
            Page::Holding { .. } => t!("Position"),
            Page::Account { .. } => t!("Account"),
            Page::Depot { .. } => t!("Brokerage account"),
        }
    }
}

impl Section {
    const ALL: [Section; 4] = [
        Section::Overview,
        Section::Depot,
        Section::Cash,
        Section::Settings,
    ];

    fn label(self) -> &'static str {
        match self {
            Section::Overview => t!("Overview"),
            Section::Depot => t!("Investments"),
            Section::Cash => t!("Accounts"),
            Section::Settings => t!("Settings"),
        }
    }

    /// The page a click on the section opens.
    pub fn home(self) -> Page {
        match self {
            Section::Overview => Page::Overview,
            Section::Depot => Page::Holdings,
            Section::Cash => Page::Accounts,
            Section::Settings => Page::Settings,
        }
    }

    pub fn pages(self) -> &'static [Page] {
        match self {
            Section::Overview => &[Page::Overview],
            Section::Depot => &[Page::Holdings, Page::Plans],
            Section::Cash => &[Page::Accounts, Page::SavingsGoals],
            Section::Settings => &[Page::Settings],
        }
    }
}

/// The page shown; `go` changes it.
#[derive(Clone, Copy)]
pub struct Nav(pub RwSignal<Page>);

impl Nav {
    pub fn get() -> Self {
        expect_context::<Nav>()
    }

    pub fn go(&self, page: Page) {
        if self.0.get_untracked() != page {
            let _ = window().location().set_hash(&page.hash());
            self.0.set(page);
        }
        window().scroll_to_with_x_and_y(0.0, 0.0);
    }
}

/// Addresses were German up to 0.4.0; bookmarks of them still open.
fn without_german(hash: &str) -> String {
    [
        ("/konten/konto/", "/accounts/"),
        ("/konten", "/accounts"),
        ("/depot", "/investments"),
        ("/sparplaene", "/plans"),
        ("/sparziele", "/goals"),
        ("/einstellungen", "/settings"),
    ]
    .iter()
    .fold(hash.to_owned(), |hash, (german, english)| {
        hash.replace(german, english)
    })
}

fn current_hash() -> String {
    window().location().hash().unwrap_or_default()
}

/// The caller's portfolios and the one shown.
#[derive(Clone, Copy)]
pub struct Portfolios {
    pub list: RwSignal<Vec<Portfolio>>,
    pub selected: RwSignal<Option<Uuid>>,
}

impl Portfolios {
    pub fn current(&self) -> Option<Portfolio> {
        self.find(self.selected.get()?)
    }

    pub fn find(&self, id: Uuid) -> Option<Portfolio> {
        self.list.with(|l| l.iter().find(|p| p.id == id).cloned())
    }

    /// Select the portfolio a detail address names, if the user can see it.
    fn follow(&self, page: Page) {
        let Some(id) = page.portfolio() else { return };
        let known = self.list.with_untracked(|l| l.iter().any(|p| p.id == id));
        if known && self.selected.get_untracked() != Some(id) {
            self.selected.set(Some(id));
        }
    }
}

/// What is typed or shown once on the settings page, kept while a new language
/// rebuilds the page.
#[derive(Clone, Copy)]
pub struct SettingsDrafts {
    pub share_with: RwSignal<String>,
    pub share_role: RwSignal<String>,
    pub portfolio_name: RwSignal<String>,
    pub invitation_admin: RwSignal<String>,
    pub invitation_link: RwSignal<Option<String>>,
    /// `None` follows the language.
    pub export_locale: RwSignal<Option<String>>,
}

impl SettingsDrafts {
    fn new() -> Self {
        Self {
            share_with: RwSignal::new(String::new()),
            share_role: RwSignal::new("viewer".to_owned()),
            portfolio_name: RwSignal::new(String::new()),
            invitation_admin: RwSignal::new("no".to_owned()),
            invitation_link: RwSignal::new(None),
            export_locale: RwSignal::new(None),
        }
    }

    fn clear(self) {
        self.share_with.set(String::new());
        self.share_role.set("viewer".to_owned());
        self.portfolio_name.set(String::new());
        self.invitation_admin.set("no".to_owned());
        self.invitation_link.set(None);
        self.export_locale.set(None);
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
    let page = RwSignal::new(Page::from_hash(&current_hash()));
    let nav_ctx = Nav(page);
    provide_context(nav_ctx);
    provide_context(super::banking::OpenConsents::default());
    let portfolios = Portfolios {
        list: RwSignal::new(Vec::new()),
        selected: RwSignal::new(None),
    };
    provide_context(portfolios);
    super::depots::DepotView::provide();
    let drafts = SettingsDrafts::new();
    provide_context(drafts);
    let savings = SavingsStores::new();
    let savings_error = savings.error;
    provide_context(savings.clone());
    let unload_listener = window_event_listener(leptos::ev::beforeunload, {
        let savings = savings.clone();
        move |ev| {
            if savings.unsaved() {
                ev.prevent_default();
            }
        }
    });
    on_cleanup(move || unload_listener.remove());
    Effect::new(move |_| {
        page.track();
        portfolios.selected.track();
        savings_error.set(None);
        drafts.clear();
    });
    let refused = Signal::derive(move || {
        let (pid, problem) = savings_error.get()?;
        let elsewhere = portfolios.selected.get() != Some(pid);
        Some(match portfolios.find(pid).filter(|_| elsewhere) {
            Some(portfolio) => problem.prefixed(&portfolio.name),
            None => problem,
        })
    });
    // Typed addresses, bookmarks and the back button: a detail page brings
    // its portfolio along.
    let hash_listener = window_event_listener(leptos::ev::hashchange, move |_| {
        let target = Page::from_hash(&current_hash());
        portfolios.follow(target);
        page.set(target);
    });
    on_cleanup(move || hash_listener.remove());
    let section = Memo::new(move |_| page.get().section());
    // Detail pages replace their section's list.
    let detail = Memo::new(move |_| Some(page.get()).filter(|p| p.portfolio().is_some()));
    let loaded = RwSignal::new(false);
    // A failed load is not an empty account: it gets a retry, not the
    // first-portfolio form.
    let load_error = RwSignal::new(None::<Problem>);
    let load = move || {
        load_error.set(None);
        spawn_local(async move {
            match api::get::<Vec<Portfolio>>("/api/v1/portfolios").await {
                Ok(list) => {
                    let stored = stored_selection().filter(|id| list.iter().any(|p| p.id == *id));
                    portfolios.selected.set(stored.or(list.first().map(|p| p.id)));
                    portfolios.list.set(list);
                    portfolios.follow(page.get_untracked());
                    loaded.set(true);
                }
                Err(e) => load_error.set(Some(e.into())),
            }
        });
    };
    load();
    Effect::new(move |_| {
        if let (Some(id), Ok(Some(storage))) = (portfolios.selected.get(), window().local_storage()) {
            let _ = storage.set_item("portfolio", &id.to_string());
        }
    });

    let logout_error = RwSignal::new(None::<Problem>);
    Effect::new(move |_| {
        session.language.track();
        logout_error.set(None);
    });
    let logout =
        Callback::new(move |_| {
            let ask = t!("Some changes are not saved yet. Sign out anyway?");
            if savings.unsaved() && !window().confirm_with_message(ask).unwrap_or(true) {
                return;
            }
            spawn_local(async move {
                // Only show the login page once the server has ended the session
                // (or it had already expired); otherwise the cookie still works.
                // What is kept goes first: without a connection the rest fails.
                offline::forget().await;
                let result = api::sign_out().await;
                // Answers that arrived in between.
                let deleted = offline::forget().await;
                match result {
                    Err(e) if !e.is_unauthorized() => {
                        let prefix = if deleted {
                            t!("Signing out failed; only the data stored on this device was deleted")
                        } else {
                            t!("Signing out failed, and the data stored on this device could not be deleted")
                        };
                        logout_error.set(Some(Problem::from(e).prefixed(prefix)));
                    }
                    _ => {
                        session.farewell.set((!deleted).then(|| {
                            Problem::from(offline::not_deleted()).prefixed(t!("You are signed out"))
                        }));
                        session.signed_out();
                    }
                }
            });
        });

    let user_name = move || session.user.get().map(|u| u.display_name).unwrap_or_default();
    let nav = move |target: Section| {
        view! {
            <Button
                variant=if page.get().section() == target { ButtonVariant::Secondary } else { ButtonVariant::Ghost }
                size=ButtonSize::Sm
                // Tighter on phones, so all four sections fit beside each other.
                class="max-sm:px-2"
                on_click=Callback::new(move |_| nav_ctx.go(target.home()))
            >
                {target.label()}
            </Button>
        }
    };

    let demo = move || {
        session
            .system
            .get_untracked()
            .and_then(|(_, info)| info.demo)
            .map(|d| match d.reset_minutes {
                _ if d.read_only => t!("Read-only demo with sample data.").to_owned(),
                Some(m) => t!("Demo with sample data. Changes are reset every {m} minutes.", m),
                None => t!("Demo with sample data. Please do not enter real data.").to_owned(),
            })
    };

    let shell = move || {
        view! {
            {demo().map(|text| view! {
                <div class="bg-primary text-primary-foreground px-4 py-1.5 text-center text-xs">{text}</div>
            })}
            <header class="bg-background/95 sticky top-0 z-10 border-b backdrop-blur">
                // Wide screens: three columns with equal outer ones, so the
                // sections sit in the middle of the header whatever is left and
                // right of them. Narrower: the sections get a row of their own.
                <div class="mx-auto flex min-h-14 max-w-6xl flex-wrap items-center gap-x-4 gap-y-1 px-4 py-2 lg:grid lg:grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)]">
                    <div class="flex min-w-0 items-center gap-x-4">
                        <span class="flex items-center gap-2">
                            <Logo />
                            <super::about::PreviewBadge />
                        </span>
                        <PortfolioSwitcher />
                    </div>
                    <nav class="order-last flex w-full gap-1 overflow-x-auto md:justify-center lg:order-none lg:w-auto">
                        {move || Section::ALL.into_iter().map(nav).collect_view()}
                    </nav>
                    <div class="ml-auto flex min-w-0 items-center justify-end gap-2">
                        <span class="text-muted-foreground hidden truncate text-sm sm:inline">{user_name}</span>
                        <ThemeToggle />
                        <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=logout>
                            {t!("Sign out")}
                        </Button>
                    </div>
                </div>
                // Up here it is seen wherever the page is scrolled to, and also if
                // the user has left the page the change was made on.
                <Show when=move || refused.with(Option::is_some)>
                    <div class="mx-auto flex max-w-6xl items-start gap-1 px-4 pb-2">
                        <div class="max-h-[40dvh] min-w-0 flex-1 overflow-y-auto">
                            <ErrorAlert message=refused />
                        </div>
                        <button
                            type="button"
                            class="hover:bg-accent size-11 shrink-0 rounded-md"
                            aria-label=t!("Close message")
                            on:click=move |_| savings_error.set(None)
                        >"✕"</button>
                    </div>
                </Show>
            </header>
            // One column that may shrink below its content, so a wide row never
            // makes the whole page wider than the screen.
            <main class="mx-auto grid max-w-6xl grid-cols-[minmax(0,1fr)] gap-6 px-4 py-8">
                <ErrorAlert message=logout_error.into() />
                {move || load_error.get().map(|e| view! {
                    <div class="grid justify-items-start gap-3">
                        <ProblemAlert problem=e.prefixed(t!("The portfolios could not be loaded")) />
                        <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(move |_| load())>
                            {t!("Try again")}
                        </Button>
                    </div>
                })}
                <Show when=move || loaded.get()>
                    // By section, so switching tabs inside one keeps its data.
                    {move || match (section.get(), portfolios.current()) {
                        (Section::Settings, current) => view! { <super::settings::SettingsPage portfolio=current /> }.into_any(),
                        (_, None) => view! { <CreatePortfolioCard first=true /> }.into_any(),
                        (Section::Overview, Some(p)) => view! { <super::dashboard::Dashboard portfolio=p /> }.into_any(),
                        // A detail page shows the portfolio of its address; one the
                        // user cannot see is reported, not looked up in another.
                        (_, Some(_)) if detail.get().is_some() => {
                            let target = detail.get().unwrap_or(Page::Overview);
                            match (target, target.portfolio().and_then(|id| portfolios.find(id))) {
                                (Page::Holding { id, .. }, Some(p)) => view! { <super::detail::HoldingDetail portfolio=p id /> }.into_any(),
                                (Page::Account { id, .. } | Page::Depot { id, .. }, Some(p)) => {
                                    let back = target.section().home();
                                    view! { <super::detail::AccountDetail portfolio=p id back /> }.into_any()
                                }
                                _ => view! { <super::detail::UnknownPortfolio page=target /> }.into_any(),
                            }
                        }
                        (Section::Depot, Some(p)) => view! { <super::depot::DepotPage portfolio=p /> }.into_any(),
                        (Section::Cash, Some(p)) => view! { <super::cash::CashPage portfolio=p /> }.into_any(),
                    }}
                </Show>
            </main>
            <super::about::Footer />
        }
    };
    // Rebuilt in the new language; what is loaded, unsaved or selected is
    // kept above.
    move || {
        session.language.track();
        shell()
    }
}

#[component]
fn PortfolioSwitcher() -> impl IntoView {
    let portfolios = expect_context::<Portfolios>();
    let nav = Nav::get();
    view! {
        <Show when=move || { portfolios.list.with(|l| l.len() > 1) }>
            <select
                class="border-input dark:bg-input/30 h-8 max-w-48 min-w-0 rounded-md border bg-transparent px-2 text-sm"
                on:change=move |ev| {
                    if let Ok(id) = Uuid::parse_str(&event_target_value(&ev)) {
                        portfolios.selected.set(Some(id));
                        // A detail page belongs to the portfolio left behind.
                        let shown = nav.0.get_untracked();
                        if shown.portfolio().is_some_and(|p| p != id) {
                            nav.go(shown.section().home());
                        }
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
            <span class="truncate text-sm font-medium">{move || portfolios.current().map(|p| p.name)}</span>
        </Show>
    }
}

/// Create a portfolio; on an empty account it is the first thing shown.
#[component]
pub fn CreatePortfolioCard(#[prop(optional)] first: bool) -> impl IntoView {
    let portfolios = expect_context::<Portfolios>();
    let name = if first {
        RwSignal::new(t!("My portfolio").to_owned())
    } else {
        expect_context::<SettingsDrafts>().portfolio_name
    };
    let error = RwSignal::new(None::<Problem>);
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let req = CreatePortfolio {
            name: name.get_untracked(),
            base_currency: None,
        };
        spawn_local(async move {
            let asked = offline::generation();
            match api::post::<_, Portfolio>("/api/v1/portfolios", &req).await {
                Ok(p) => {
                    portfolios.selected.set(Some(p.id));
                    portfolios.list.update(|l| l.push(p));
                    name.set(String::new());
                    portfolios.list.with_untracked(|l| api::keep_portfolios(l, asked));
                }
                Err(e) => error.set(Some(e.into())),
            }
        });
    };
    view! {
        <Card class=if first { "mx-auto w-full max-w-md" } else { "" }>
            <CardHeader>
                <CardTitle>{if first { t!("Welcome to ferrofolio") } else { t!("New portfolio") }}</CardTitle>
                <CardDescription>
                    {if first {
                        t!("Create your first portfolio. It holds your accounts, savings goals and who may see them.")
                    } else {
                        t!("For example for the household or a child. You can share it later.")
                    }}
                </CardDescription>
            </CardHeader>
            <CardContent>
                <form class="grid gap-4" on:submit=submit>
                    <ErrorAlert message=error.into() />
                    <Field label=t!("Name") r#for="portfolio_name">
                        <Input id="portfolio_name" value=name required=true />
                    </Field>
                    <Button submit=true>{t!("Create portfolio")}</Button>
                </form>
            </CardContent>
        </Card>
    }
}

pub fn role_badge(role: ferrofolio_types::PortfolioRole) -> impl IntoView {
    use ferrofolio_types::PortfolioRole::*;
    let (label, variant) = match role {
        Owner => (t!("Owner"), BadgeVariant::Default),
        Editor => (t!("Editor"), BadgeVariant::Secondary),
        Viewer => (t!("Viewer"), BadgeVariant::Outline),
    };
    view! { <Badge variant=variant>{label}</Badge> }
}

/// Page title with the tabs of its section, e.g. Positionen | Sparpläne.
#[component]
pub fn SectionHeader(
    section: Section,
    #[prop(into)] title: String,
    /// Shown right of the tabs, e.g. an "add" button.
    #[prop(optional, into)]
    actions: Option<ViewFn>,
    #[prop(optional)] children: Option<Children>,
) -> impl IntoView {
    let nav = Nav::get();
    let tabs = section.pages();
    view! {
        <div class="grid gap-4">
            <div class="flex flex-wrap items-end justify-between gap-2">
                <h1 class="text-2xl font-semibold tracking-tight">{title}</h1>
                // Stays right-aligned when it wraps below the title on a phone.
                {children.map(|c| view! { <div class="ml-auto">{c()}</div> })}
            </div>
            <div class="flex flex-wrap items-center justify-between gap-2">
                <Show when=move || { tabs.len() > 1 }>
                // Ordinary links: each view has its own address.
                <nav class="bg-muted text-muted-foreground inline-flex w-fit items-center rounded-lg p-[3px]" aria-label=t!("Views")>
                    {tabs.iter().copied().map(|p| {
                        let active = move || nav.0.get() == p;
                        view! {
                            <a
                                href=p.hash()
                                aria-current=move || active().then_some("page")
                                class=move || format!(
                                    "inline-flex h-8 items-center rounded-md px-3 text-sm font-medium transition-[color,box-shadow] {}",
                                    if active() { "bg-background text-foreground shadow-sm dark:bg-input/30" } else { "hover:text-foreground" },
                                )
                            >
                                {p.label()}
                            </a>
                        }
                    }).collect_view()}
                </nav>
                </Show>
                {actions.map(|a| move || a.run())}
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detail_addresses_carry_the_portfolio() {
        let portfolio = Uuid::from_u128(1);
        let id = Uuid::from_u128(2);
        for page in [
            Page::Holding { portfolio, id },
            Page::Account { portfolio, id },
            Page::Depot { portfolio, id },
        ] {
            assert_eq!(Page::from_hash(&page.hash()), page);
            assert_eq!(page.portfolio(), Some(portfolio));
        }
        for page in Page::ALL {
            assert_eq!(Page::from_hash(&page.hash()), page);
            assert_eq!(page.portfolio(), None);
        }
        for (old, page) in [
            ("#/depot".to_owned(), Page::Holdings),
            ("#/depot/sparplaene".to_owned(), Page::Plans),
            ("#/konten?bank=connected".to_owned(), Page::Accounts),
            ("#/konten/sparziele".to_owned(), Page::SavingsGoals),
            ("#/einstellungen".to_owned(), Page::Settings),
            (
                format!("#/portfolio/{portfolio}/depot/position/{id}"),
                Page::Holding { portfolio, id },
            ),
            (
                format!("#/portfolio/{portfolio}/konten/konto/{id}"),
                Page::Account { portfolio, id },
            ),
            (
                format!("#/portfolio/{portfolio}/depot/{id}"),
                Page::Depot { portfolio, id },
            ),
        ] {
            assert_eq!(Page::from_hash(&old), page, "{old}");
        }
        // Old addresses without a portfolio and broken ids fall back.
        assert_eq!(Page::from_hash(&format!("#/depot/position/{id}")), Page::Overview);
        assert_eq!(Page::from_hash("#/portfolio/x/depot/position/y"), Page::Overview);
    }
}
