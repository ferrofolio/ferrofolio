//! Password hashing with Argon2id (default parameters of the `argon2`
//! crate). Hashing runs on the blocking pool so it never stalls requests.

use std::collections::HashSet;
use std::sync::OnceLock;

use anyhow::Context;
use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use ferrofolio_types::password::{MIN_LENGTH, is_long_enough};

use crate::error::{ApiResult, AppError};

pub const MAX_LENGTH: usize = 1024;

/// How much of a password is judged. The time zxcvbn needs explodes with
/// length and symbols, and anyone can send a password to sign up with.
const JUDGED_CHARS: usize = 32;

/// Common guesses that the word lists lack or rank too low.
const COMMON: [&str; 10] = [
    "ferrofolio",
    "passwort",
    "meinpasswort",
    "ichliebedich",
    "qwertzuiop",
    "asdfghjkl",
    "yxcvbnm",
    "sparkasse",
    "volksbank",
    "lieblingsmensch",
];

/// German words by frequency; the lists of zxcvbn are mostly English. For the
/// source and licence see `german-words.NOTICE.md`.
const GERMAN: &str = include_str!("german-words.txt");

pub fn validate(password: &str) -> ApiResult<()> {
    if !is_long_enough(password) {
        return Err(AppError::invalid(format!(
            "password must have at least {MIN_LENGTH} characters"
        )));
    }
    if password.len() > MAX_LENGTH {
        return Err(AppError::invalid(format!(
            "password must have at most {MAX_LENGTH} bytes"
        )));
    }
    Ok(())
}

/// Rejects passwords an attacker would try early. `personal` holds the
/// user's names.
pub async fn check_strength(password: &str, personal: &[&str]) -> ApiResult<()> {
    let password = password.to_owned();
    let personal: Vec<String> = personal.iter().map(|&p| p.to_owned()).collect();
    let hard = tokio::task::spawn_blocking(move || {
        let personal: Vec<&str> = personal.iter().map(String::as_str).collect();
        is_hard_to_guess(&password, &personal)
    })
    .await
    .context("password strength task failed")?;
    if hard { Ok(()) } else { Err(AppError::WeakPassword) }
}

/// Whether guessing takes more than 10^10 attempts.
fn is_hard_to_guess(candidate: &str, personal: &[&str]) -> bool {
    let judged: String = without_umlauts(candidate).chars().take(JUDGED_CHARS).collect();
    let folded = fold(&judged);
    let reversed: String = folded.chars().rev().collect();
    let occurs = |word: &String| {
        let word = fold(word);
        folded.contains(&word) || reversed.contains(&word)
    };

    let names: Vec<String> = personal
        .iter()
        .map(|name| without_umlauts(&name.to_lowercase()))
        .collect();
    let parts: Vec<&str> = names
        .iter()
        .flat_map(|name| name.split(|c: char| !c.is_alphabetic()))
        .filter(|part| part.chars().count() > 2)
        .collect();
    // A separator would count as one more piece to guess.
    let pairs = parts.iter().flat_map(|a| {
        parts
            .iter()
            .flat_map(move |b| ["", " ", ".", "-", "_"].map(|separator| format!("{a}{separator}{b}")))
    });
    let mut words: Vec<String> = parts
        .iter()
        .copied()
        .chain(COMMON)
        .map(str::to_owned)
        .chain(names.iter().filter(|name| name.chars().count() > 2).cloned())
        .chain(pairs)
        .filter(occurs)
        .collect();
    // zxcvbn ranks words by position, and the last of equal words counts.
    // Words that do not matter keep their place but not their cost.
    let mut ranked: HashSet<String> = words.iter().cloned().collect();
    words.extend(GERMAN.lines().map(|word| {
        let word = without_umlauts(word);
        if occurs(&word) && ranked.insert(word.clone()) {
            word
        } else {
            String::new()
        }
    }));

    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    zxcvbn::zxcvbn(&judged, &words).score() == zxcvbn::Score::Four
}

/// Maps characters that zxcvbn takes for one another, such as `0` and `o`,
/// to the same letter.
fn fold(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            '4' | '@' => 'a',
            '8' => 'b',
            '(' | '{' | '[' | '<' => 'c',
            '3' => 'e',
            '6' | '9' => 'g',
            '1' | '!' | '|' | '7' | '+' | 'l' | 't' => 'i',
            '0' => 'o',
            '$' | '5' => 's',
            '%' => 'x',
            '2' => 'z',
            c => c,
        })
        .collect()
}

/// One spelling for all: `ue` for `ü`, whether that is one character or a
/// `u` with combining dots.
fn without_umlauts(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            'ä' => plain.push_str("ae"),
            'ö' => plain.push_str("oe"),
            'ü' => plain.push_str("ue"),
            'Ä' => plain.push_str("Ae"),
            'Ö' => plain.push_str("Oe"),
            'Ü' => plain.push_str("Ue"),
            'ß' => plain.push_str("ss"),
            '\u{308}' => plain.push('e'),
            c => plain.push(c),
        }
    }
    plain
}

pub async fn hash(password: String) -> anyhow::Result<String> {
    tokio::task::spawn_blocking(move || hash_blocking(&password))
        .await
        .context("password hashing task failed")?
}

fn hash_blocking(password: &str) -> anyhow::Result<String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| anyhow::anyhow!("cannot hash password: {e}"))
}

/// Checks `password` against a stored hash. Without a hash (unknown user)
/// it verifies against a dummy hash, so both cases take the same time.
pub async fn verify(stored: Option<String>, password: String) -> anyhow::Result<bool> {
    tokio::task::spawn_blocking(move || {
        let known = stored.is_some();
        let stored = match stored {
            Some(s) => s,
            None => dummy_hash()?.to_owned(),
        };
        let parsed =
            PasswordHash::new(&stored).map_err(|e| anyhow::anyhow!("stored hash is invalid: {e}"))?;
        let ok = Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok();
        Ok(known && ok)
    })
    .await
    .context("password verification task failed")?
}

fn dummy_hash() -> anyhow::Result<&'static str> {
    static DUMMY: OnceLock<String> = OnceLock::new();
    if let Some(h) = DUMMY.get() {
        return Ok(h);
    }
    let h = hash_blocking("ferrofolio-dummy-password")?;
    Ok(DUMMY.get_or_init(|| h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hashes_and_verifies() {
        let h = hash("correct horse battery".into()).await.unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(
            verify(Some(h.clone()), "correct horse battery".into())
                .await
                .unwrap()
        );
        assert!(!verify(Some(h), "wrong password".into()).await.unwrap());
        assert!(!verify(None, "anything at all".into()).await.unwrap());
    }

    #[test]
    fn enforces_length() {
        assert!(validate("short").is_err());
        assert!(validate(&"x".repeat(MIN_LENGTH)).is_ok());
        assert!(validate(&"x".repeat(MAX_LENGTH + 1)).is_err());
    }

    #[test]
    fn long_but_common_patterns_are_easy_to_guess() {
        for candidate in [
            "",
            "aaaaaaaaaaaaaa",
            "12345678901234",
            "qwertzuiopasdf",
            "passwortpasswort",
            "Passwort1234!!",
            "Sommer2026!!!!",
            "Ferrofolio2026!",
        ] {
            assert!(!is_hard_to_guess(candidate, &[]), "{candidate}");
        }
    }

    #[test]
    fn german_words_with_a_few_extras_are_easy_to_guess() {
        for candidate in [
            "Kartoffelsalat",
            "Lieblingsfarbe1",
            "Geburtstag1985!",
            "MeinPasswort2026!",
            "ichliebedich123",
            "Sparkasse2026!!",
            "QWERTZuiop1234!",
            "Sch0kolade1234",
            "Schm3tterling1!",
            "edalokohcS1234",
            "Glueckwunsch2026",
            "Schluesselbund1",
            "Glu\u{308}ckwunsch2026!",
            "Icherstmalschluss",
        ] {
            assert!(!is_hard_to_guess(candidate, &[]), "{candidate}");
        }
    }

    #[test]
    fn only_the_first_characters_are_judged() {
        let tail = "vT7#kQ2m!xLp9Z";
        assert!(is_hard_to_guess(tail, &[]));
        assert!(!is_hard_to_guess(&("a".repeat(JUDGED_CHARS) + tail), &[]));
    }

    #[test]
    fn personal_details_are_easy_to_guess() {
        let personal = ["erika.mustermann", "Erika Mustermann"];
        for candidate in ["Erika.Mustermann1", "MustermannErika99", "mustermann-2026"] {
            assert!(is_hard_to_guess(candidate, &[]), "{candidate}");
            assert!(!is_hard_to_guess(candidate, &personal), "{candidate}");
        }
    }

    #[test]
    fn own_names_are_easy_to_guess_however_they_are_written() {
        for (candidate, personal) in [
            ("Erika-Mustermann-85", ["erika", "Erika Mustermann"]),
            ("Mustermann_Erika_85", ["erika", "Erika Maria Mustermann"]),
            ("Jürgen-Müller-85", ["jmueller", "Jürgen Müller"]),
            ("mustermann-2026", ["mustermann85", "mustermann85"]),
            ("Kowalczyk-2026!", ["kowalczyk77", "kowalczyk77"]),
            ("Schröder-2026!!!", ["schroeder", "schroeder"]),
            ("Schroeder-2026!!!", ["max", "Schro\u{308}der"]),
        ] {
            assert!(!is_hard_to_guess(candidate, &personal), "{candidate}");
        }
    }

    #[test]
    fn names_that_are_also_german_words_are_easy_to_guess() {
        let personal = ["max", "Jürgen Zimmermann"];
        for candidate in ["JürgenZimmermann85!", "JuergenZimmermann85!", "Zimmermann-1985!"] {
            assert!(!is_hard_to_guess(candidate, &personal), "{candidate}");
        }
    }

    #[test]
    fn generated_passwords_and_passphrases_are_hard_to_guess() {
        for candidate in [
            "vT7#kQ2m!xLp9Z",
            "hukwoq-9fuxpy-Vyrcyg",
            "Kaffee Fenster Wolke",
            "correct horse battery",
            "Tisch Lampe Regen Schuh",
            "Donaudampfschifffahrt Regenschirm Kaffee",
        ] {
            assert!(is_hard_to_guess(candidate, &["max"]), "{candidate}");
        }
    }
}
