use crate::t;
use leptos::html::Span;
use leptos::prelude::*;
use leptos::wasm_bindgen::JsCast;

use super::cn;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ButtonVariant {
    #[default]
    Default,
    Destructive,
    Outline,
    Secondary,
    Ghost,
    Link,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ButtonSize {
    #[default]
    Default,
    Sm,
    Lg,
    Icon,
}

const BASE: &str = "inline-flex items-center justify-center gap-2 whitespace-nowrap rounded-md text-sm font-medium transition-all disabled:pointer-events-none disabled:opacity-50 shrink-0 outline-none focus-visible:border-ring focus-visible:ring-ring/50 focus-visible:ring-[3px]";

impl ButtonVariant {
    fn classes(self) -> &'static str {
        match self {
            Self::Default => "bg-primary text-primary-foreground shadow-xs hover:bg-primary/90",
            Self::Destructive => "bg-destructive text-white shadow-xs hover:bg-destructive/90",
            Self::Outline => {
                "border bg-background shadow-xs hover:bg-accent hover:text-accent-foreground dark:bg-input/30 dark:border-input dark:hover:bg-input/50"
            }
            Self::Secondary => "bg-secondary text-secondary-foreground shadow-xs hover:bg-secondary/80",
            Self::Ghost => "hover:bg-accent hover:text-accent-foreground dark:hover:bg-accent/50",
            Self::Link => "text-primary underline-offset-4 hover:underline",
        }
    }
}

impl ButtonSize {
    fn classes(self) -> &'static str {
        match self {
            Self::Default => "h-9 px-4 py-2",
            Self::Sm => "h-8 rounded-md gap-1.5 px-3",
            Self::Lg => "h-10 rounded-md px-6",
            Self::Icon => "size-9",
        }
    }
}

#[component]
pub fn Button(
    #[prop(optional)] variant: ButtonVariant,
    #[prop(optional)] size: ButtonSize,
    #[prop(optional, into)] class: String,
    #[prop(optional, into)] id: Option<&'static str>,
    #[prop(optional, into)] disabled: Signal<bool>,
    /// Submit button of a form instead of a plain button.
    #[prop(optional)]
    submit: bool,
    #[prop(optional, into)] on_click: Option<Callback<leptos::ev::MouseEvent>>,
    children: Children,
) -> impl IntoView {
    let classes = cn(&[BASE, variant.classes(), size.classes(), &class]);
    view! {
        <button
            id=id
            type=if submit { "submit" } else { "button" }
            class=classes
            disabled=move || disabled.get()
            on:click=move |ev| {
                if let Some(cb) = on_click {
                    cb.run(ev);
                }
            }
        >
            {children()}
        </button>
    }
}

/// Deletes something for good, so it asks: the first click only changes the
/// text, the second one runs it. Going elsewhere takes the question back.
#[component]
pub fn DeleteButton(
    #[prop(default = t!("Delete"))] label: &'static str,
    #[prop(default = t!("Really delete?"))] question: &'static str,
    #[prop(default = ButtonVariant::Ghost)] variant: ButtonVariant,
    on_delete: Callback<()>,
) -> impl IntoView {
    let asking = RwSignal::new(false);
    let place = NodeRef::<Span>::new();
    let click = move |ev: leptos::ev::MouseEvent| {
        if !asking.get_untracked() {
            asking.set(true);
            // Safari does not focus a clicked button, and one without the
            // focus cannot lose it.
            if let Some(button) = place
                .get_untracked()
                .and_then(|p| p.first_element_child())
                .and_then(|b| b.dyn_into::<web_sys::HtmlElement>().ok())
            {
                let _ = button.focus();
            }
        } else if ev.detail() < 2 {
            // Not the second half of a double click.
            asking.set(false);
            on_delete.run(());
        }
    };
    view! {
        <span
            node_ref=place
            on:focusout=move |_| asking.set(false)
            // Safari takes the focus from a button that is pressed, which would
            // take the question back before the second click.
            on:mousedown=move |ev| if asking.get_untracked() { ev.prevent_default() }
            // Holding Enter would click again and again.
            on:keydown=move |ev| if ev.repeat() { ev.prevent_default() }
        >
            <Button variant size=ButtonSize::Sm on_click=Callback::new(click)>
                <span aria-live="polite">{move || if asking.get() { question } else { label }}</span>
            </Button>
        </span>
    }
}
