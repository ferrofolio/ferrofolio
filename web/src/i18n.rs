//! The languages of the web UI. The code holds the English texts; `t!` looks
//! up their translation in `locales/<language>.json`, where the English text
//! is the key.
//!
//! Adding a language takes a file there and a [`Language`]. The tests at the
//! end find texts without a translation.

use std::cell::Cell;
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::LazyLock;

use leptos::prelude::{Get, GetUntracked, RwSignal, Set, window};

type Texts = HashMap<&'static str, &'static str>;

static GERMAN: LazyLock<Texts> =
    LazyLock::new(|| serde_json::from_str(include_str!("../locales/de.json")).unwrap_or_default());

/// A text in the language of the user: `t!("Save")`, or with values
/// `t!("Sign in with {provider}", provider = name)`. A variable of the same
/// name needs no `=`. Without values it is a `&'static str`, else a `String`.
#[macro_export]
macro_rules! t {
    ($text:literal $(,)?) => {
        $crate::i18n::text($text)
    };
    ($text:literal, $($name:ident $(= $value:expr)?),+ $(,)?) => {
        $crate::i18n::fill(
            $crate::i18n::text($text),
            &[$((stringify!($name), $crate::t!(@value $name $(, $value)?))),+],
        )
    };
    (@value $name:ident) => { &$name as &dyn std::fmt::Display };
    (@value $name:ident, $value:expr) => { &$value as &dyn std::fmt::Display };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    English,
    German,
}

thread_local! {
    static CURRENT: Cell<Language> = const { Cell::new(Language::English) };
}

impl Language {
    pub const ALL: [Self; 2] = [Self::English, Self::German];

    pub fn current() -> Self {
        CURRENT.with(Cell::get)
    }

    /// Only for this thread, so each test has its own.
    pub fn make_current(self) {
        CURRENT.with(|c| c.set(self));
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::German => "de",
        }
    }

    /// In the language itself, so everyone finds their own.
    pub fn name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::German => "Deutsch",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.code() == code)
    }

    /// The first of the user's languages there is a translation for, e.g.
    /// of `["de-AT", "de", "en"]`.
    fn preferred<'a>(tags: impl IntoIterator<Item = &'a str>) -> Self {
        tags.into_iter()
            .filter_map(|tag| tag.split(['-', '_']).next())
            .find_map(|code| Self::from_code(&code.to_ascii_lowercase()))
            .unwrap_or_default()
    }

    fn of_device() -> Self {
        let tags: Vec<String> = window()
            .navigator()
            .languages()
            .iter()
            .filter_map(|tag| tag.as_string())
            .collect();
        Self::preferred(tags.iter().map(String::as_str))
    }

    fn texts(self) -> Option<&'static Texts> {
        match self {
            Self::English => None,
            Self::German => Some(&GERMAN),
        }
    }
}

const STORAGE_KEY: &str = "language";

/// The user's choice; `None` follows the device. Texts do not change by
/// themselves: views that stay while the choice changes must track it.
#[derive(Clone, Copy)]
pub struct LanguageChoice(RwSignal<Option<Language>>);

impl LanguageChoice {
    pub fn load() -> Self {
        let stored = window()
            .local_storage()
            .ok()
            .flatten()
            .and_then(|s| s.get_item(STORAGE_KEY).ok().flatten())
            .and_then(|code| Language::from_code(&code));
        apply(stored);
        Self(RwSignal::new(stored))
    }

    pub fn track(self) {
        self.0.get();
    }

    pub fn get_untracked(self) -> Option<Language> {
        self.0.get_untracked()
    }

    pub fn choose(self, choice: Option<Language>) {
        // Holds until the page is reloaded where storage is blocked.
        if let Ok(Some(storage)) = window().local_storage() {
            let _ = match choice {
                None => storage.remove_item(STORAGE_KEY),
                Some(language) => storage.set_item(STORAGE_KEY, language.code()),
            };
        }
        apply(choice);
        self.0.set(choice);
    }
}

fn apply(choice: Option<Language>) {
    let language = choice.unwrap_or_else(Language::of_device);
    language.make_current();
    if let Some(page) = window().document().and_then(|d| d.document_element()) {
        let _ = page.set_attribute("lang", language.code());
    }
}

/// Use `t!` instead, which the tests check.
pub fn text(english: &'static str) -> &'static str {
    Language::current()
        .texts()
        .and_then(|texts| texts.get(english).copied())
        .unwrap_or(english)
}

/// Puts the values into `{name}`. Braces inside values stay as they are.
pub fn fill(text: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('{') {
        let Some((name, after)) = after.split_once('}') else {
            break;
        };
        out.push_str(before);
        if let Some((_, value)) = values.iter().find(|(n, _)| *n == name) {
            out.push_str(&value.to_string());
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// A label inside a sentence: `Show password`, but `Neues Passwort anzeigen`.
pub fn inside(label: &str) -> String {
    let mut chars = label.chars();
    match (Language::current(), chars.next()) {
        (Language::English, Some(first)) => first.to_lowercase().chain(chars).collect(),
        _ => label.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::{BTreeSet, HashSet};
    use std::path::{Path, PathBuf};

    use crate::problem::backend_message;

    /// The languages with a file, with its raw content.
    const FILES: [(Language, &str); 1] = [(Language::German, include_str!("../locales/de.json"))];

    fn sources(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .flat_map(|path| match path.is_dir() {
                true => sources(&path),
                false => vec![path],
            })
            .filter(|path| path.extension().is_some_and(|e| e == "rs"))
            .collect()
    }

    /// The code without its tests, which may quote anything.
    fn code(dir: &str) -> Vec<(String, String)> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(dir);
        sources(&root)
            .into_iter()
            .map(|path| {
                let text = std::fs::read_to_string(&path).unwrap();
                let code = text.split("#[cfg(test)]\nmod ").next().unwrap().to_owned();
                (path.strip_prefix(&root).unwrap().display().to_string(), code)
            })
            .collect()
    }

    /// The string literal at the start of `code`, and what follows it.
    fn literal(code: &str) -> Option<(String, &str)> {
        let mut chars = code.strip_prefix('"')?.char_indices();
        let mut text = String::new();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => return Some((text, &code[i + 2..])),
                '\\' => match chars.next()?.1 {
                    'n' => text.push('\n'),
                    // Continues on the next line, without its indentation.
                    '\n' => {
                        let rest = chars.as_str();
                        let skipped = rest.len() - rest.trim_start().len();
                        while chars.offset() < i + 2 + skipped {
                            chars.next();
                        }
                    }
                    other => text.push(other),
                },
                c => text.push(c),
            }
        }
        None
    }

    fn placeholders(text: &str) -> BTreeSet<&str> {
        text.split('{')
            .skip(1)
            .map(|part| part.split('}').next().unwrap())
            .collect()
    }

    /// Every `t!` with its text and the names of its values.
    fn used() -> Vec<(String, String, BTreeSet<String>)> {
        let mut found = Vec::new();
        for (file, code) in code("src") {
            if file == "i18n.rs" {
                continue;
            }
            for (i, _) in code.match_indices("t!(") {
                if code[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let (text, rest) = literal(code[i + 3..].trim_start())
                    .unwrap_or_else(|| panic!("{file}: t! needs the text itself: {}", &code[i..i + 40]));
                found.push((file.clone(), text, value_names(rest)));
            }
        }
        assert!(found.len() > 500, "found only {} texts", found.len());
        found
    }

    /// `, name, other = f(x, y))` → `name`, `other`.
    fn value_names(rest: &str) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        let (mut depth, mut at_name) = (0, false);
        let mut chars = rest.char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => {
                    let (_, after) = literal(&rest[i..]).unwrap();
                    while chars.offset() < rest.len() - after.len() {
                        chars.next();
                    }
                }
                '(' | '[' | '{' => depth += 1,
                ')' if depth == 0 => break,
                ')' | ']' | '}' => depth -= 1,
                ',' if depth == 0 => at_name = true,
                c if at_name && !c.is_whitespace() => {
                    at_name = false;
                    let name = rest[i..].split(|c: char| !c.is_alphanumeric() && c != '_');
                    names.extend(name.take(1).filter(|n| !n.is_empty()).map(str::to_owned));
                }
                _ => {}
            }
        }
        names
    }

    #[test]
    fn every_text_is_translated() {
        for language in Language::ALL {
            let Some(texts) = language.texts() else { continue };
            let missing: BTreeSet<_> = used()
                .into_iter()
                .filter(|(_, text, _)| !texts.contains_key(text.as_str()))
                .map(|(file, text, _)| format!("{file}: {text:?}"))
                .collect();
            assert!(
                missing.is_empty(),
                "add these to locales/{}.json:\n{missing:#?}",
                language.code()
            );
        }
    }

    #[test]
    fn no_translation_is_left_over_or_there_twice() {
        let used: HashSet<String> = used().into_iter().map(|(_, text, _)| text).collect();
        for (language, raw) in FILES {
            let texts = language.texts().unwrap();
            let unused: Vec<_> = texts.keys().filter(|k| !used.contains(**k)).collect();
            assert!(unused.is_empty(), "{language:?}: {unused:#?}");
            let lines = raw.lines().filter(|l| l.contains("\": \"")).count();
            assert_eq!(lines, texts.len(), "{language:?}: a text is there twice");
        }
        let translated = Language::ALL.into_iter().filter(|l| l.texts().is_some());
        assert_eq!(translated.count(), FILES.len());
    }

    #[test]
    fn values_are_named_alike_everywhere() {
        for (file, text, names) in used() {
            let expected: BTreeSet<String> = placeholders(&text).into_iter().map(str::to_owned).collect();
            assert_eq!(names, expected, "{file}: {text:?}");
            for (language, _) in FILES {
                let Some(translated) = language.texts().unwrap().get(text.as_str()) else {
                    continue;
                };
                assert_eq!(
                    placeholders(translated),
                    placeholders(&text),
                    "{language:?}: {text:?}"
                );
                let ends = |t: &str| (t.starts_with(' '), t.ends_with(' '));
                assert_eq!(ends(translated), ends(&text), "{language:?}: {text:?}");
            }
        }
    }

    /// Finds texts someone wrote in German or forgot to put into `t!`.
    #[test]
    fn texts_go_through_the_macro() {
        // Compared with what the backend or the browser says, or logged.
        const NOT_SHOWN: [&str; 4] = [
            "IBAN must be",
            "TLS certificate",
            "Enable Banking ",
            "PRIVATE KEY",
        ];
        // Names on the pages of Enable Banking.
        const THEIRS: &str = "API applications";
        // Part of the technical details, which are English in every language.
        const DETAILS: [&str; 3] = ["HTTP ", "\nPage title: ", "\nWeb UI "];
        let mut found = Vec::new();
        for (file, code) in code("src") {
            let code = code.replace("'\"'", "'_'");
            let mut rest = code.as_str();
            while let Some(start) = rest.find(['"', '/']) {
                let before = &rest[..start];
                rest = &rest[start..];
                if rest.starts_with('/') {
                    let comment = rest.starts_with("//");
                    rest = &rest[if comment {
                        rest.find('\n').unwrap_or(rest.len())
                    } else {
                        1
                    }..];
                    continue;
                }
                let (text, after) = literal(rest).unwrap_or_else(|| panic!("{file}: {}", &rest[..60]));
                rest = after;
                let before = before.trim_end();
                if before.ends_with("t!(") || before.ends_with("r#") {
                    continue;
                }
                let known = NOT_SHOWN
                    .iter()
                    .chain(&DETAILS)
                    .chain([&THEIRS])
                    .any(|k| text.contains(k));
                let umlauts = text.contains(['Ä', 'Ö', 'Ü', 'ä', 'ö', 'ü', 'ß', '„']);
                let shown = before.ends_with('>') && !before.ends_with("=>")
                    || ["title=", "label=", "placeholder=", "question="]
                        .iter()
                        .any(|attribute| before.ends_with(attribute));
                let word = |w: &str| w.len() > 2 && w.chars().all(|c| c.is_ascii_lowercase());
                let has_word = text
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|w| w.get(1..).is_some_and(word));
                let words = text.trim().contains(' ') && !text.contains([':', '[', '=']);
                let capital = text.trim_start().starts_with(|c: char| c.is_ascii_uppercase());
                let prose = has_word && (shown || capital && words);
                let name = ["Börse Frankfurt", "ferrofolio", "enablebanking.com"].contains(&text.trim());
                if (umlauts || prose) && !known && !name {
                    found.push(format!("{file}: {text:?}"));
                }
            }
        }
        assert!(found.is_empty(), "these need t!:\n{found:#?}");
    }

    /// `view!` shows a macro that is not in braces as text.
    #[test]
    fn the_macro_stands_in_braces_in_views() {
        for (file, code) in code("src") {
            for (i, _) in code.match_indices("t!(\"") {
                let before = code[..i].trim_end();
                let bare = before.ends_with("view! {") || before.ends_with('>') && !before.ends_with("=>");
                assert!(!bare, "{file}: {}", &code[i..i + 30]);
            }
        }
    }

    /// Messages only clients of the API can cause, not the web UI.
    const API_ONLY: [&str; 20] = [
        "accounts must be account ids separated by commas",
        "code exchange failed: {}",
        "country must be a two-letter code",
        "current_password is required",
        "each account may appear only once",
        "each savings goal may appear only once",
        "expires_in_days must be between 1 and 90",
        "invalid ID token: {}",
        "invalid credential: {e}",
        "invalid return_to",
        "link with POST /api/v1/auth/oidc/link",
        "missing X-Ferrofolio-Csrf header",
        "missing code",
        "no free username found",
        "return_to must be on the public URL or an allowed origin",
        "state mismatch",
        "the priority must be between 1 and {LOWEST_PRIORITY}",
        "the provider refused: {}",
        "the provider sent no ID token",
        "weights must be between 0 and 100",
    ];

    #[test]
    fn the_messages_of_the_backend_are_translated() {
        let mut messages = BTreeSet::new();
        for (file, code) in code("../crates/ferrofolio-server/src") {
            // Settings are read at the start and end up in the log.
            if file == "config.rs" {
                continue;
            }
            for (start, end) in [
                ("AppError::invalid(", ""),
                ("Self::Invalid(", ""),
                ("AppError::forbidden(", ""),
                ("AppError::Forbidden(", ""),
                ("Conflict(", ""),
                ("AppError::NotFound(", " not found"),
                ("#[error(", ""),
            ] {
                for (i, _) in code.match_indices(start) {
                    let rest = code[i + start.len()..].trim_start();
                    let rest = rest.strip_prefix("format!(").unwrap_or(rest).trim_start();
                    if let Some((text, _)) = literal(rest)
                        && !text.starts_with("{0}")
                    {
                        messages.insert(format!("{text}{end}"));
                    }
                }
            }
        }
        assert!(messages.len() > 80, "found only {}", messages.len());
        Language::German.make_current();
        let missing: Vec<_> = messages
            .iter()
            .filter(|m| !API_ONLY.contains(&m.as_str()))
            .filter(|m| {
                let sample = m
                    .replace("{field}", "name")
                    .replace("{max}", "100")
                    .replace("{MAX_GOALS}", "50")
                    .replace("{MAX_ACCOUNTS}", "20");
                backend_message(&sample).message == format!("Das Backend meldet: {sample}")
            })
            .collect();
        assert!(
            missing.is_empty(),
            "translate these in problem.rs, or list them in API_ONLY:\n{missing:#?}"
        );
    }

    #[test]
    fn the_first_language_of_the_device_with_a_translation_wins() {
        for (tags, language) in [
            (&["de-AT", "de", "en"][..], Language::German),
            (&["DE"], Language::German),
            (&["en-GB", "de"], Language::English),
            (&["fr-FR", "de", "en"], Language::German),
            (&["fr", "it"], Language::English),
            (&["den"], Language::English),
            (&[], Language::English),
        ] {
            assert_eq!(Language::preferred(tags.iter().copied()), language, "{tags:?}");
        }
    }

    #[test]
    fn values_are_put_in_once() {
        let text = || t!("“{name}” could not be read.", name = "{name} {x}");
        assert_eq!(text(), "“{name} {x}” could not be read.");
        Language::German.make_current();
        assert_eq!(text(), "„{name} {x}“ ließ sich nicht lesen.");
    }
}
