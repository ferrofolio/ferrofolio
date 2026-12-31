use leptos::prelude::*;

use super::{Button, ButtonSize, ButtonVariant};
use crate::t;

/// How many more rows one click shows.
const STEP: usize = 50;

/// The first `shown` rows of a long list, and a button for more. The caller
/// keeps the signal, so a reload of the page's data does not fold the list.
#[component]
pub fn LongList<T, F, V>(items: Vec<T>, shown: RwSignal<usize>, row: F) -> impl IntoView
where
    T: Clone + Send + Sync + 'static,
    F: Fn(T) -> V + Send + Sync + 'static,
    V: IntoView + 'static,
{
    move || {
        let count = shown.get();
        let rest = items.len().saturating_sub(count);
        view! {
            {items.iter().take(count).cloned().map(&row).collect_view()}
            {(rest > 0).then(|| view! {
                <Button variant=ButtonVariant::Ghost size=ButtonSize::Sm on_click=Callback::new(move |_| shown.update(|n| *n += STEP))>
                    {t!("Show older (another {rest})", rest)}
                </Button>
            })}
        }
    }
}
