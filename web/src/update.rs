//! Notices that the server has a newer web UI than the one running. An
//! installed app is resumed rather than loaded, so without this an old build
//! could run for days.

use std::time::Duration;

use gloo_net::http::Request;
use leptos::prelude::*;
use leptos::task::spawn_local;
use web_sys::RequestCache;
use web_sys::wasm_bindgen::JsCast;

use crate::ui::{Button, ButtonSize, ButtonVariant};
use crate::{Session, t};

const CHECK_EVERY: Duration = Duration::from_secs(15 * 60);
/// A phone that wakes up often has no network yet.
const RETRY_AFTER: Duration = Duration::from_secs(5);
const RETRIES: u8 = 5;

/// Every build names its files after their content, so a page that no longer
/// names one of the running files belongs to another build.
fn is_replaced(running: &[String], page: &str) -> bool {
    page.contains("/ferrofolio-web-") && running.iter().any(|file| !page.contains(file.as_str()))
}

fn is_own_file(href: &str) -> bool {
    href.starts_with('/') && !href.starts_with("//")
}

fn running_files() -> Vec<String> {
    let Ok(links) =
        document().query_selector_all("link[rel=stylesheet], link[rel=modulepreload], link[rel=preload]")
    else {
        return Vec::new();
    };
    (0..links.length())
        .filter_map(|i| links.get(i)?.dyn_into::<web_sys::Element>().ok())
        .filter_map(|link| link.get_attribute("href"))
        .filter(|href| is_own_file(href))
        .collect()
}

async fn served_page() -> Option<String> {
    let response = Request::get("/").cache(RequestCache::NoStore).send().await.ok()?;
    if !response.ok() {
        return None;
    }
    response.text().await.ok()
}

fn check(replaced: RwSignal<bool>, latest: RwSignal<u32>, retries: u8) {
    if document().hidden() {
        return;
    }
    latest.update_untracked(|n| *n += 1);
    let own = latest.get_untracked();
    spawn_local(async move {
        let page = served_page().await;
        // A later check knows better.
        if latest.try_get_untracked() != Some(own) {
            return;
        }
        match page {
            Some(page) => replaced.set(is_replaced(&running_files(), &page)),
            None if retries > 0 => set_timeout(
                move || {
                    if latest.try_get_untracked() == Some(own) {
                        check(replaced, latest, retries - 1);
                    }
                },
                RETRY_AFTER,
            ),
            None => {}
        }
    });
}

#[component]
pub fn UpdateNotice() -> impl IntoView {
    let replaced = RwSignal::new(false);
    let latest = RwSignal::new(0);
    let language = Session::get().language;
    let listener = window_event_listener(leptos::ev::visibilitychange, move |_| {
        check(replaced, latest, RETRIES)
    });
    on_cleanup(move || listener.remove());
    // Opened without an answer in time, the app is the kept build.
    check(replaced, latest, RETRIES);
    if let Ok(interval) = set_interval_with_handle(move || check(replaced, latest, RETRIES), CHECK_EVERY) {
        on_cleanup(move || interval.clear());
    }
    view! {
        <div role="status">
            {move || {
                language.track();
                replaced.get().then(|| view! {
                    <div class="bg-background fixed inset-x-4 bottom-4 z-20 mx-auto flex max-w-md flex-wrap items-center justify-end gap-2 rounded-lg border p-3 shadow-lg">
                        <p class="mr-auto text-sm">{t!("New version available")}</p>
                        <Button
                            variant=ButtonVariant::Ghost
                            size=ButtonSize::Sm
                            on_click=Callback::new(move |_| replaced.set(false))
                        >
                            {t!("Later")}
                        </Button>
                        <Button
                            size=ButtonSize::Sm
                            on_click=Callback::new(|_| {
                                let _ = window().location().reload();
                            })
                        >
                            {t!("Reload")}
                        </Button>
                    </div>
                })
            }}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"<link rel="stylesheet" href="/input-1a.css"/><link rel="modulepreload" href="/ferrofolio-web-2b.js"/><link rel="preload" href="/ferrofolio-web-2b_bg.wasm"/>"#;

    fn running(files: &[&str]) -> Vec<String> {
        files.iter().map(|f| (*f).to_owned()).collect()
    }

    #[test]
    fn the_same_files_are_the_same_build() {
        let files = running(&[
            "/input-1a.css",
            "/ferrofolio-web-2b.js",
            "/ferrofolio-web-2b_bg.wasm",
        ]);
        assert!(!is_replaced(&files, PAGE));
    }

    #[test]
    fn a_file_the_server_no_longer_names_means_a_new_build() {
        assert!(is_replaced(
            &running(&["/input-1a.css", "/ferrofolio-web-00.js"]),
            PAGE
        ));
        assert!(is_replaced(
            &running(&["/input-00.css", "/ferrofolio-web-2b.js"]),
            PAGE
        ));
    }

    #[test]
    fn a_page_from_a_proxy_is_not_a_new_build() {
        let files = running(&["/ferrofolio-web-2b.js"]);
        assert!(!is_replaced(&files, "<title>Sign in</title>"));
    }

    #[test]
    fn files_added_by_browser_extensions_do_not_count() {
        assert!(!is_own_file("chrome-extension://abc/style.css"));
        assert!(!is_own_file("//fonts.example/style.css"));
        assert!(is_own_file("/input-1a.css"));
    }

    #[test]
    fn unknown_running_files_are_not_a_new_build() {
        assert!(!is_replaced(&[], PAGE));
    }
}
