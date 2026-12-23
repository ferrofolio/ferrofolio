use leptos::prelude::*;

use super::cn;

const INPUT: &str = "file:text-foreground placeholder:text-muted-foreground selection:bg-primary selection:text-primary-foreground dark:bg-input/30 border-input h-9 w-full min-w-0 rounded-md border bg-transparent px-3 py-1 text-base shadow-xs transition-[color,box-shadow] outline-none disabled:pointer-events-none disabled:cursor-not-allowed disabled:opacity-50 md:text-sm focus-visible:border-ring focus-visible:ring-ring/50 focus-visible:ring-[3px] aria-invalid:ring-destructive/20 aria-invalid:border-destructive";

/// Text input bound to a signal.
#[component]
pub fn Input(
    value: RwSignal<String>,
    #[prop(optional, into)] id: String,
    #[prop(optional, into)] kind: Option<&'static str>,
    #[prop(optional, into)] placeholder: String,
    #[prop(optional, into)] autocomplete: Option<&'static str>,
    #[prop(optional, into)] class: String,
    #[prop(optional)] required: bool,
    #[prop(optional, into)] step: Option<&'static str>,
) -> impl IntoView {
    view! {
        <input
            id=id
            type=kind.unwrap_or("text")
            class=cn(&[INPUT, &class])
            placeholder=placeholder
            autocomplete=autocomplete
            required=required
            step=step
            prop:value=move || value.get()
            on:input=move |ev| value.set(event_target_value(&ev))
        />
    }
}

/// Native select styled like an input. Options are (value, label).
#[component]
pub fn Select(
    value: RwSignal<String>,
    #[prop(into)] options: Vec<(String, String)>,
    #[prop(optional, into)] id: String,
    #[prop(optional, into)] class: String,
) -> impl IntoView {
    view! {
        <select
            id=id
            class=cn(&[INPUT, "pr-8", &class])
            prop:value=move || value.get()
            on:change=move |ev| value.set(event_target_value(&ev))
        >
            {options
                .into_iter()
                .map(|(v, label)| {
                    let selected = v.clone();
                    view! { <option value=v selected=move || value.get() == selected>{label}</option> }
                })
                .collect_view()}
        </select>
    }
}

/// On/off switch; `label` says what it switches.
#[component]
pub fn Switch(
    #[prop(into)] checked: Signal<bool>,
    on_toggle: Callback<()>,
    #[prop(into)] label: String,
) -> impl IntoView {
    view! {
        <button
            type="button"
            role="switch"
            aria-checked=move || checked.get().to_string()
            aria-label=label
            class=move || cn(&[
                "focus-visible:border-ring focus-visible:ring-ring/50 inline-flex h-5 w-9 shrink-0 items-center rounded-full border border-transparent shadow-xs transition-all outline-none focus-visible:ring-[3px]",
                if checked.get() { "bg-primary" } else { "bg-input dark:bg-input/80" },
            ])
            on:click=move |_| on_toggle.run(())
        >
            <span class=move || cn(&[
                "bg-background pointer-events-none block size-4 rounded-full transition-transform",
                if checked.get() { "translate-x-4" } else { "translate-x-0.5 dark:bg-foreground" },
            ])></span>
        </button>
    }
}

#[component]
pub fn Label(#[prop(optional, into)] r#for: String, children: Children) -> impl IntoView {
    view! {
        <label
            for=r#for
            class="flex items-center gap-2 text-sm leading-none font-medium select-none"
        >
            {children()}
        </label>
    }
}

/// Label above a control.
#[component]
pub fn Field(#[prop(into)] label: String, #[prop(into)] r#for: String, children: Children) -> impl IntoView {
    view! {
        <div class="grid gap-2">
            <Label r#for=r#for>{label}</Label>
            {children()}
        </div>
    }
}

/// Error message shown under a form (shadcn Alert, destructive).
#[component]
pub fn ErrorAlert(message: Signal<Option<String>>) -> impl IntoView {
    view! {
        <Show when=move || message.get().is_some()>
            <div
                role="alert"
                class="text-destructive bg-card relative w-full rounded-lg border px-4 py-3 text-sm"
            >
                {move || message.get().unwrap_or_default()}
            </div>
        </Show>
    }
}

/// shadcn Progress; `value` is 0 to 100.
#[component]
pub fn Progress(value: f64) -> impl IntoView {
    let width = format!("width: {}%", value.clamp(0.0, 100.0));
    view! {
        <div class="bg-primary/20 relative h-2 w-full overflow-hidden rounded-full">
            <div class="bg-primary h-full transition-all" style=width></div>
        </div>
    }
}

#[component]
pub fn Separator() -> impl IntoView {
    view! { <div class="bg-border h-px w-full shrink-0"></div> }
}
