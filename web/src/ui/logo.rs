//! The ferrofolio logo: a lowercase f whose crossbar is the double bar of
//! the euro sign. Same shapes as `docs/images/logo.svg`; the tile takes the
//! text colour, so it turns light in dark mode.

use leptos::prelude::*;

const TILE_F: &str = "M211.6 419.3L211.6 164.2Q211.6 130.9 230.0 111.8Q248.4 92.7 287.3 92.7L335.3 92.7L335.3 138.4L298.3 138.4Q284.0 138.4 277.3 145.8Q270.7 153.1 270.7 167.2L270.7 419.3ZM176.6 298.8L176.6 262.7L331.4 262.7L326.4 298.8ZM176.6 229.0L176.6 193.0L336.9 193.0L331.9 229.0Z";

/// Logo tile followed by the word "ferrofolio".
#[component]
pub fn Logo() -> impl IntoView {
    // Text looks centred by its cap height, which in this font sits a pixel
    // above the middle of its line box. Lifting the logo by that pixel puts
    // the tile's middle and the word's baseline level with the nav labels.
    view! {
        <span class="flex -translate-y-px items-center gap-2">
            <svg viewBox="0 0 512 512" class="size-7 shrink-0" aria-hidden="true">
                <rect width="512" height="512" rx="112" class="fill-foreground" />
                <path d=TILE_F class="fill-background" />
            </svg>
            <span class="text-lg font-semibold tracking-tight">"ferrofolio"</span>
        </span>
    }
}
