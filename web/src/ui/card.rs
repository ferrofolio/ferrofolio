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

slot!(
    Card,
    div,
    "bg-card text-card-foreground flex flex-col gap-6 rounded-xl border py-6 shadow-sm"
);
slot!(CardHeader, div, "grid auto-rows-min items-start gap-1.5 px-6");
slot!(CardTitle, div, "leading-none font-semibold");
slot!(CardDescription, div, "text-muted-foreground text-sm");
slot!(CardContent, div, "px-6");
slot!(CardFooter, div, "flex items-center px-6");
