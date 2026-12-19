use leptos::prelude::*;

use super::cn;

macro_rules! slot {
    ($name:ident, $tag:ident, $base:expr) => {
        #[component]
        pub fn $name(#[prop(optional, into)] class: String, children: Children) -> impl IntoView {
            let classes = cn(&[$base, &class]);
            view! { <$tag class=classes>{children()}</$tag> }
        }
    };
}

// Narrower padding on phones leaves room for amounts and buttons.
slot!(
    Card,
    div,
    "bg-card text-card-foreground flex flex-col gap-6 rounded-xl border py-5 shadow-sm sm:py-6"
);
slot!(
    CardHeader,
    div,
    "grid auto-rows-min items-start gap-1.5 px-4 sm:px-6"
);
slot!(CardTitle, div, "leading-none font-semibold");
slot!(CardDescription, div, "text-muted-foreground text-sm");
slot!(CardContent, div, "px-4 sm:px-6");
slot!(CardFooter, div, "flex items-center px-4 sm:px-6");
