//! shadcn/ui components ported to Leptos.
//!
//! Like shadcn itself, these are not a dependency but code we own: classes and
//! variants follow https://ui.shadcn.com/docs/components so the look matches.
//! Not every variant is used yet, hence the `dead_code` allowance.
#![allow(dead_code)]

mod alert;
mod badge;
mod button;
mod card;
mod form;
mod list;
mod logo;

pub use alert::{ErrorAlert, ProblemAlert, TechnicalDetails};
pub use badge::{Badge, BadgeVariant};
pub use button::{Button, ButtonSize, ButtonVariant, DeleteButton};
#[allow(unused_imports)]
pub use card::{Card, CardContent, CardDescription, CardFooter, CardHeader, CardTitle};
#[allow(unused_imports)]
pub use form::{AmountInput, Field, Input, Label, PasswordInput, Progress, Select, Separator, Switch};
pub use list::LongList;
pub use logo::Logo;

/// Joins class lists, skipping empty parts (a tiny `cn()`).
pub fn cn(parts: &[&str]) -> String {
    parts
        .iter()
        .copied()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}
