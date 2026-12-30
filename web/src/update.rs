//! Notices that the server has a newer web UI than the one running. An
//! installed app is resumed rather than loaded, so without this an old build
//! could run for days.

use gloo_net::http::Request;
use leptos::prelude::*;
use leptos::task::spawn_local;
use web_sys::RequestCache;
use web_sys::wasm_bindgen::JsCast;

use crate::ui::{Button, ButtonSize, ButtonVariant};

/// Every build names its files after their content, so a page that no longer
/// names one of the running files belongs to another build.
fn is_replaced(running: &[String], page: &str) -> bool {
    page.contains("/ferrofolio-web-") && running.iter().any(|file| !page.contains(file.as_str()))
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
        .collect()
}

async fn served_page() -> Option<String> {
    let response = Request::get("/").cache(RequestCache::NoStore).send().await.ok()?;
    if !response.ok() {
        return None;
    }
    response.text().await.ok()
}

#[component]
pub fn UpdateNotice() -> impl IntoView {
    let replaced = RwSignal::new(false);
    let listener = window_event_listener(leptos::ev::visibilitychange, move |_| {
        if document().hidden() {
            return;
        }
        spawn_local(async move {
            if let Some(page) = served_page().await {
                replaced.set(is_replaced(&running_files(), &page));
            }
        });
    });
    on_cleanup(move || listener.remove());
    view! {
        <div role="status">
            <Show when=move || replaced.get()>
                <div class="bg-background fixed inset-x-4 bottom-4 z-20 mx-auto flex max-w-md flex-wrap items-center justify-end gap-2 rounded-lg border p-3 shadow-lg">
                    <p class="mr-auto text-sm">"Neue Version verfügbar"</p>
                    <Button
                        variant=ButtonVariant::Ghost
                        size=ButtonSize::Sm
                        on_click=Callback::new(move |_| replaced.set(false))
                    >
                        "Später"
                    </Button>
                    <Button
                        size=ButtonSize::Sm
                        on_click=Callback::new(|_| {
                            let _ = window().location().reload();
                        })
                    >
                        "Neu laden"
                    </Button>
                </div>
            </Show>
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
    fn unknown_running_files_are_not_a_new_build() {
        assert!(!is_replaced(&[], PAGE));
    }
}
