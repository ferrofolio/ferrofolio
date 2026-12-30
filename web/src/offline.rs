//! Keeps the last answers of the backend on this device, so the figures can be
//! read without a connection. Only what `is_kept` names is written, and
//! signing out deletes it.

use std::cell::Cell;

use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;
use wasm_bindgen::prelude::*;

use crate::format::date_text;
use crate::ui::{
    Button, ButtonSize, ButtonVariant, Card, CardContent, CardDescription, CardHeader, CardTitle, Switch,
};
use crate::{Session, api, t};

// Runs one after the other, so an answer that arrives after signing out is not
// written behind the deletion. The generation is in localStorage because the
// user may sign out in another window.
#[wasm_bindgen(inline_js = r#"
const NAME = "ferrofolio-data";
const TIME = "x-kept-at";
const GENERATION = "offlineGeneration";
let ownGeneration = 0;
const currentGeneration = () => {
  try { return Number(localStorage[GENERATION]) || 0; } catch { return ownGeneration; }
};
let queue = Promise.resolve();
const enqueue = (run) => (queue = queue.then(run).catch((e) => console.warn("offline data", e)));
export function offline_supported() { return "caches" in window; }
export function offline_installed() { return navigator.standalone === true || matchMedia("(display-mode: standalone)").matches; }
export function offline_generation() { return currentGeneration(); }
export function offline_keep(path, text, asked) {
  enqueue(async () => {
    if (asked !== currentGeneration()) return;
    const cache = await caches.open(NAME);
    await cache.put(path, new Response(text, { headers: { [TIME]: new Date().toISOString() } }));
  });
}
export function offline_find(path) {
  return enqueue(async () => {
    const found = await caches.match(path, { cacheName: NAME });
    return found && [found.headers.get(TIME), await found.text()];
  });
}
export function offline_drop(path) {
  enqueue(async () => { if (await caches.has(NAME)) await (await caches.open(NAME)).delete(path); });
}
export function offline_forget() {
  ownGeneration = currentGeneration() + 1;
  try { localStorage[GENERATION] = ownGeneration; } catch {}
  return enqueue(async () => { if ("caches" in window) await caches.delete(NAME); });
}
export function offline_local_time(iso) {
  const time = new Date(iso);
  const two = (n) => String(n).padStart(2, "0");
  return `${time.getFullYear()}-${two(time.getMonth() + 1)}-${two(time.getDate())} ${two(time.getHours())}:${two(time.getMinutes())}`;
}
"#)]
extern "C" {
    fn offline_supported() -> bool;
    fn offline_installed() -> bool;
    fn offline_generation() -> u32;
    fn offline_keep(path: &str, text: &str, asked: u32);
    fn offline_drop(path: &str);
    async fn offline_find(path: &str) -> JsValue;
    async fn offline_forget();
    /// `2026-12-31 14:05`
    fn offline_local_time(iso: &str) -> String;
}

const SETTING: &str = "offlineData";
/// Whose data is kept.
const OWNER: &str = "offlineOwner";
const CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

thread_local! {
    static STATE: State = State { shown_since: ArcRwSignal::new(None), unreachable: ArcRwSignal::new(false) };
    /// Set where the choice could not be saved.
    static CHOICE: Cell<Option<bool>> = const { Cell::new(None) };
}

#[derive(Clone)]
struct State {
    /// When the oldest kept answer on this page is from.
    shown_since: ArcRwSignal<Option<String>>,
    unreachable: ArcRwSignal<bool>,
}

fn state() -> State {
    STATE.with(Clone::clone)
}

/// An answer the backend gave earlier.
pub struct Kept {
    pub time: String,
    pub text: String,
}

/// Figures and what is needed to show them. Not the members of a portfolio,
/// invitations, login methods or the bank application.
pub fn is_kept(path: &str) -> bool {
    let route = path.split('?').next().unwrap_or_default();
    match route {
        "/api/v1/system" | "/api/v1/auth/me" | "/api/v1/portfolios" => true,
        _ => {
            route.starts_with("/api/v1/portfolios/")
                && matches!(
                    route.split('/').nth(5),
                    Some(
                        "summary"
                            | "holdings"
                            | "savings-plans"
                            | "history"
                            | "performance"
                            | "accounts"
                            | "connections"
                    )
                )
        }
    }
}

fn storage() -> Option<web_sys::Storage> {
    window().local_storage().ok().flatten()
}

/// On in the installed app, off in a browser tab, which may be on a shared
/// computer, unless the user chose otherwise.
pub fn is_enabled() -> bool {
    if !offline_supported() {
        return false;
    }
    if let Some(choice) = CHOICE.get() {
        return choice;
    }
    let stored = storage().and_then(|s| s.get_item(SETTING).ok().flatten());
    match stored.as_deref() {
        Some("on") => true,
        Some("off") => false,
        _ => offline_installed(),
    }
}

fn set_enabled(on: bool) {
    let saved = storage().is_some_and(|s| s.set_item(SETTING, if on { "on" } else { "off" }).is_ok());
    CHOICE.set((!saved).then_some(on));
    if on {
        spawn_local(api::keep_session());
    } else {
        spawn_local(forget());
    }
}

/// Taken before a request, so its answer is not kept if the user signs out in
/// the meantime.
pub fn generation() -> u32 {
    offline_generation()
}

pub fn keep(path: &str, text: &str, asked: u32) {
    if is_enabled() {
        offline_keep(path, text, asked);
    }
}

pub async fn find(path: &str) -> Option<Kept> {
    if !is_enabled() {
        return None;
    }
    let found: js_sys::Array = offline_find(path).await.dyn_into().ok()?;
    Some(Kept {
        time: found.get(0).as_string()?,
        text: found.get(1).as_string()?,
    })
}

/// The user no longer has access to it, or it is gone.
pub fn drop_kept(path: &str) {
    if offline_supported() {
        offline_drop(path);
    }
}

pub async fn forget() {
    if let Some(storage) = storage() {
        let _ = storage.remove_item(OWNER);
    }
    offline_forget().await;
}

/// Deletes what is kept for someone else. The login may have changed in
/// another window, also one that keeps nothing itself.
pub async fn claim(user: Uuid) {
    let Some(storage) = storage() else { return };
    let user = user.to_string();
    let owner = storage.get_item(OWNER).ok().flatten();
    if owner.as_ref().is_some_and(|owner| *owner != user) {
        forget().await;
        api::keep_session().await;
    }
    if is_enabled() {
        let _ = storage.set_item(OWNER, &user);
    }
}

/// Whether anything on this page was kept rather than loaded.
pub fn is_shown() -> bool {
    state().shown_since.with_untracked(Option::is_some)
}

pub fn is_unreachable() -> bool {
    state().unreachable.get_untracked()
}

pub fn set_unreachable(unreachable: bool) {
    let signal = state().unreachable;
    if signal.get_untracked() != unreachable {
        signal.set(unreachable);
    }
}

pub fn shown(kept: &Kept) {
    let since = state().shown_since;
    // ISO times in UTC sort by their text.
    if since.with_untracked(|s| s.as_ref().is_none_or(|s| *s > kept.time)) {
        since.set(Some(kept.time.clone()));
    }
}

/// `2026-12-31 14:05` as `31 Dec 2026, 14:05` or `31.12.2026, 14:05`.
fn time_text(local: &str) -> String {
    match local.split_once(' ') {
        Some((day, time)) => format!("{}, {time}", date_text(day)),
        None => local.to_owned(),
    }
}

#[component]
pub fn OfflineNotice() -> impl IntoView {
    let State {
        shown_since,
        unreachable,
    } = state();
    let language = Session::get().language;
    let check = {
        move || {
            if is_shown() && is_unreachable() && !document().hidden() {
                spawn_local(async {
                    if api::is_reachable().await {
                        set_unreachable(false);
                    }
                });
            }
        }
    };
    if let Ok(interval) = set_interval_with_handle(check, CHECK_EVERY) {
        on_cleanup(move || interval.clear());
    }
    move || {
        language.track();
        let unreachable = unreachable.clone();
        shown_since.get().map(|since| {
            let time = time_text(&offline_local_time(&since));
            view! {
                <div
                    role="status"
                    class="flex flex-wrap items-center justify-center gap-x-3 gap-y-1 bg-amber-100 px-4 py-1.5 text-center text-sm text-amber-950 dark:bg-amber-950 dark:text-amber-100"
                >
                    <span>
                        {move || if unreachable.get() { t!("No connection to the server.") } else { t!("The server can be reached again.") }}
                        {t!(" Data as of {time}", time)}
                    </span>
                    <Button
                        variant=ButtonVariant::Outline
                        size=ButtonSize::Sm
                        on_click=Callback::new(|_| {
                            let _ = window().location().reload();
                        })
                    >
                        {t!("Refresh")}
                    </Button>
                </div>
            }
        })
    }
}

#[component]
pub fn OfflineCard() -> impl IntoView {
    let enabled = RwSignal::new(is_enabled());
    let toggle = Callback::new(move |()| {
        let on = !enabled.get_untracked();
        set_enabled(on);
        enabled.set(on);
    });
    offline_supported().then(|| {
        view! {
            <Card>
                <CardHeader>
                    <CardTitle>{t!("Without a connection")}</CardTitle>
                    <CardDescription>
                        {t!("Keeps the most recently loaded balances, holdings and bookings on this device, unencrypted. You can then see them even when the server cannot be reached. Signing out deletes them.")}
                    </CardDescription>
                </CardHeader>
                <CardContent class="flex items-center justify-between gap-4 text-sm">
                    <span>{t!("Store data on this device")}</span>
                    <Switch checked=enabled on_toggle=toggle label=t!("Store data on this device") />
                </CardContent>
            </Card>
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PORTFOLIO: &str = "/api/v1/portfolios/6f0e9c1c-0000-4000-8000-000000000001";

    #[test]
    fn figures_are_kept() {
        for path in [
            "",
            "/summary",
            "/holdings",
            "/holdings/1/history?range=1y",
            "/history?range=max",
            "/performance?range=1y&accounts=1",
            "/accounts/1/bookings",
            "/connections",
        ] {
            let path = if path.is_empty() {
                "/api/v1/portfolios".to_owned()
            } else {
                format!("{PORTFOLIO}{path}")
            };
            assert!(is_kept(&path), "{path}");
        }
        assert!(is_kept("/api/v1/auth/me") && is_kept("/api/v1/system"));
    }

    #[test]
    fn the_time_follows_the_language() {
        assert_eq!(time_text("2026-12-31 14:05"), "31 Dec 2026, 14:05");
        crate::i18n::Language::German.make_current();
        assert_eq!(time_text("2026-12-31 14:05"), "31.12.2026, 14:05");
    }

    #[test]
    fn what_gives_access_is_not_kept() {
        for path in [
            "/api/v1/auth/credentials",
            "/api/v1/admin/invitations",
            "/api/v1/enable-banking/app",
            "/api/v1/instruments/search?q=summary",
        ] {
            assert!(!is_kept(path), "{path}");
        }
        assert!(!is_kept(&format!("{PORTFOLIO}/members")));
        assert!(!is_kept(&format!("{PORTFOLIO}/export?view=accounts")));
    }
}
