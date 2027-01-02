use crate::t;
use leptos::attr::custom::custom_attribute;
use leptos::prelude::*;

use super::cn;
use crate::format::{Unclear, amount, number, unclear_amount};
use crate::i18n::inside;

const INPUT: &str = "file:text-foreground placeholder:text-muted-foreground selection:bg-primary selection:text-primary-foreground dark:bg-input/30 border-input h-9 w-full min-w-0 rounded-md border bg-transparent px-3 py-1 text-base shadow-xs transition-[color,box-shadow] outline-none disabled:pointer-events-none disabled:cursor-not-allowed disabled:opacity-50 md:text-sm focus-visible:border-ring focus-visible:ring-ring/50 focus-visible:ring-[3px] aria-invalid:ring-destructive/20 aria-invalid:border-destructive";

/// Text input bound to a signal.
#[component]
pub fn Input(
    value: RwSignal<String>,
    #[prop(optional, into)] id: String,
    #[prop(optional, into)] kind: MaybeProp<&'static str>,
    #[prop(optional, into)] placeholder: String,
    #[prop(optional, into)] autocomplete: MaybeProp<&'static str>,
    #[prop(optional, into)] class: String,
    #[prop(optional, into)] invalid: Signal<bool>,
    /// Id of the element with the hint or error for this input.
    #[prop(optional, into)]
    described_by: MaybeProp<String>,
    #[prop(optional)] required: bool,
    /// For input that is not prose, such as usernames: no spell check, no
    /// autocorrect, no automatic capitals.
    #[prop(optional)]
    verbatim: bool,
    #[prop(optional, into)] step: Option<&'static str>,
    #[prop(optional, into)] readonly: Signal<bool>,
) -> impl IntoView {
    view! {
        <input
            id=id
            type=move || kind.get().unwrap_or("text")
            class=cn(&[INPUT, &class])
            placeholder=placeholder
            autocomplete=move || autocomplete.get()
            spellcheck=verbatim.then_some("false")
            autocapitalize=verbatim.then_some("none")
            {..custom_attribute("autocorrect", verbatim.then_some("off"))}
            aria-invalid=move || invalid.get().then_some("true")
            aria-describedby=move || described_by.get()
            required=required
            step=step
            readonly=move || readonly.get()
            prop:value=move || value.get()
            on:input=move |ev| value.set(event_target_value(&ev))
        />
    }
}

/// Input for an amount. Says how it reads an amount like `15.000`, which is
/// another one in another language.
#[component]
pub fn AmountInput(
    value: RwSignal<String>,
    #[prop(into)] id: String,
    #[prop(optional, into)] placeholder: String,
    #[prop(optional, into)] invalid: Signal<bool>,
    #[prop(optional, into)] described_by: MaybeProp<String>,
    #[prop(optional)] required: bool,
) -> impl IntoView {
    let unclear = Memo::new(move |_| value.with(|v| unclear_amount(v)));
    let hint_id = format!("{id}-reading");
    let describing = hint_id.clone();
    view! {
        <div class="grid gap-1">
            <Input
                id=id
                value=value
                placeholder=placeholder
                invalid=invalid
                described_by=Signal::derive(move || {
                    let ids = [described_by.get(), unclear.get().map(|_| describing.clone())];
                    let ids = ids.into_iter().flatten().collect::<Vec<_>>().join(" ");
                    (!ids.is_empty()).then_some(ids)
                })
                required=required
            />
            <p id=hint_id aria-live="polite" class="text-xs text-amber-700 empty:hidden dark:text-amber-400">
                {move || unclear.get().map(|u| match u {
                    Unclear::Thousands(v, other) => {
                        t!("Read as {value}. If you mean decimals, type {other}.", value = amount(v), other)
                    }
                    Unclear::Decimals(v, other) => {
                        t!("Read as {value}. If you mean thousands, type {other}.", value = number(v), other)
                    }
                })}
            </p>
        </div>
    }
}

/// Password input with a button that shows or hides what was typed.
#[component]
pub fn PasswordInput(
    value: RwSignal<String>,
    visible: RwSignal<bool>,
    #[prop(into)] id: String,
    /// What the show button calls this field.
    #[prop(default = t!("Password"))]
    label: &'static str,
    #[prop(optional, into)] autocomplete: MaybeProp<&'static str>,
    #[prop(optional, into)] invalid: Signal<bool>,
    #[prop(optional, into)] described_by: MaybeProp<&'static str>,
    #[prop(optional, into)] readonly: Signal<bool>,
) -> impl IntoView {
    let action = move || {
        if visible.get() {
            t!("Hide {label}", label = inside(label))
        } else {
            t!("Show {label}", label = inside(label))
        }
    };
    view! {
        <div class="relative">
            // Edge adds its own reveal button; one is enough.
            <Input
                id=id.clone()
                kind=Signal::derive(move || if visible.get() { "text" } else { "password" })
                value=value
                autocomplete=autocomplete
                invalid=invalid
                described_by=Signal::derive(move || described_by.get().map(str::to_owned))
                readonly=readonly
                class="pr-9 [&::-ms-reveal]:hidden"
                required=true
                // A visible password is a text field to the browser: cloud spell
                // checkers would receive it and phones would autocorrect it.
                verbatim=true
                attr:name=id.clone()
            />
            <button
                type="button"
                class="text-muted-foreground hover:text-foreground focus-visible:ring-ring/50 absolute inset-y-0 right-0 inline-flex w-9 items-center justify-center rounded-md outline-none focus-visible:ring-[3px]"
                title=action
                aria-label=action
                aria-controls=id
                on:click=move |_| visible.update(|v| *v = !*v)
            >
                <svg
                    class="size-4"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    stroke-width="2"
                    stroke-linecap="round"
                    stroke-linejoin="round"
                    aria-hidden="true"
                >
                    <path d="M2.06 12.35a1 1 0 0 1 0-.7 10.75 10.75 0 0 1 19.88 0 1 1 0 0 1 0 .7 10.75 10.75 0 0 1-19.88 0" />
                    <circle cx="12" cy="12" r="3" />
                    <Show when=move || visible.get()>
                        <path d="m3 3 18 18" />
                    </Show>
                </svg>
            </button>
        </div>
    }
}

/// Native select styled like an input. Options are (value, label).
#[component]
pub fn Select(
    value: RwSignal<String>,
    #[prop(into)] options: Vec<(String, String)>,
    #[prop(optional, into)] id: String,
    #[prop(optional, into)] class: String,
    #[prop(optional, into)] disabled: Signal<bool>,
) -> impl IntoView {
    view! {
        <select
            id=id
            disabled=move || disabled.get()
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
