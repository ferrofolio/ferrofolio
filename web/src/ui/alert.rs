use crate::t;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;

use super::{Button, ButtonSize, ButtonVariant};
use crate::problem::Problem;

#[wasm_bindgen]
extern "C" {
    /// Defined in index.html.
    #[wasm_bindgen(js_name = ferrofolioCopyText)]
    async fn copy_text(text: &str, shown: &web_sys::Element) -> JsValue;
}

#[derive(Clone, Copy, PartialEq)]
enum Copied {
    No,
    Yes,
    /// The text is selected instead, for the keyboard or the long-press menu.
    Refused,
}

/// Technical lines of an error, with a button that copies them.
#[component]
pub fn TechnicalDetails(#[prop(into)] text: String, #[prop(optional)] open: bool) -> impl IntoView {
    let shown = NodeRef::<leptos::html::Pre>::new();
    let copied = RwSignal::new(Copied::No);
    let value = text.clone();
    let copy = move |_| {
        let Some(el) = shown.get_untracked() else { return };
        let value = value.clone();
        spawn_local(async move {
            let ok = copy_text(&value, &el).await.is_truthy();
            let _ = copied.try_set(if ok { Copied::Yes } else { Copied::Refused });
        });
    };
    view! {
        <details open=open class="min-w-0 text-sm">
            <summary class="text-muted-foreground cursor-pointer text-xs">{t!("Technical details")}</summary>
            <div class="bg-muted/50 mt-2 grid justify-items-start gap-2 rounded-md border p-3">
                <pre
                    node_ref=shown
                    class="text-foreground w-full font-mono text-xs whitespace-pre-wrap [overflow-wrap:anywhere]"
                >
                    {text}
                </pre>
                <Button variant=ButtonVariant::Outline size=ButtonSize::Sm on_click=Callback::new(copy)>
                    <span aria-live="polite">
                        {move || match copied.get() {
                            Copied::No => t!("Copy"),
                            Copied::Yes => t!("Copied"),
                            Copied::Refused => t!("Selected, please copy it yourself"),
                        }}
                    </span>
                </Button>
            </div>
        </details>
    }
}

/// One error (shadcn Alert, destructive).
#[component]
pub fn ProblemAlert(#[prop(into)] problem: Problem) -> impl IntoView {
    view! {
        <div role="alert" class="bg-card grid w-full min-w-0 gap-2 rounded-lg border px-4 py-3 text-sm">
            <p class="text-destructive [overflow-wrap:anywhere]">{problem.message}</p>
            {problem.details.map(|text| view! { <TechnicalDetails text /> })}
        </div>
    }
}

/// Error shown under a form while there is one.
#[component]
pub fn ErrorAlert(message: Signal<Option<Problem>>) -> impl IntoView {
    move || message.get().map(|problem| view! { <ProblemAlert problem /> })
}
