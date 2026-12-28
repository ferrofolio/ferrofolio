//! Password hashing with Argon2id (default parameters of the `argon2`
//! crate). Hashing runs on the blocking pool so it never stalls requests,
//! and only a few times at once: each hash takes 19 MiB, and anyone can ask
//! for one by trying to sign in.

use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, LazyLock, OnceLock};

use anyhow::Context;
use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use ferrofolio_types::password::{MIN_LENGTH, is_long_enough};
use tokio::sync::Semaphore;

use super::pending::LoginLimiter;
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
    let hard = run(move || {
        let personal: Vec<&str> = personal.iter().map(String::as_str).collect();
        is_hard_to_guess(&password, &personal)
    })
    .await?;
    if hard { Ok(()) } else { Err(AppError::WeakPassword) }
}

/// Whether guessing takes more than 10^10 attempts.
fn is_hard_to_guess(candidate: &str, personal: &[&str]) -> bool {
    let judged: String = composed(candidate).chars().take(JUDGED_CHARS).collect();
    let folded = fold(&judged);
    let reversed: String = folded.chars().rev().collect();
    let matters = |word: &str| {
        let folded_word = fold(word);
        word.chars().count() > 2 && (folded.contains(&folded_word) || reversed.contains(&folded_word))
    };

    let names: Vec<String> = personal
        .iter()
        .map(|name| composed(&name.to_lowercase()))
        .flat_map(|name| [spelled_out(&name), with_umlauts(&name), name])
        .collect();
    let parts: BTreeSet<&str> = names
        .iter()
        .flat_map(|name| {
            name.split(|c: char| !c.is_alphanumeric())
                .chain(name.split(|c: char| !c.is_alphabetic()))
        })
        .filter(|part| matters(part))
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
        .chain(names.iter().map(String::as_str))
        .chain(COMMON)
        .map(str::to_owned)
        .chain(pairs)
        .filter(|word| matters(word))
        .collect();
    // zxcvbn ranks words by position, and the last of equal words counts.
    // Words that do not matter keep their place but not their cost.
    let mut ranked: HashSet<String> = words.iter().cloned().collect();
    words.extend(GERMAN.lines().map(|word| {
        [word.to_owned(), spelled_out(word)]
            .into_iter()
            .find(|word| matters(word) && ranked.insert(word.clone()))
            .unwrap_or_default()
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

/// Some systems type an umlaut as a letter with combining dots.
fn composed(text: &str) -> String {
    text.replace("a\u{308}", "ä")
        .replace("o\u{308}", "ö")
        .replace("u\u{308}", "ü")
        .replace("A\u{308}", "Ä")
        .replace("O\u{308}", "Ö")
        .replace("U\u{308}", "Ü")
}

fn spelled_out(word: &str) -> String {
    word.replace('ä', "ae")
        .replace('ö', "oe")
        .replace('ü', "ue")
        .replace('ß', "ss")
}

/// Usernames cannot have umlauts, but the password of `schroeder` can.
fn with_umlauts(word: &str) -> String {
    word.replace("ae", "ä")
        .replace("oe", "ö")
        .replace("ue", "ü")
        .replace("ss", "ß")
}

/// Fewer than the attempts a limiter allows, so that correct passwords being
/// checked at the same time do not use them up on their own.
const MAX_SLOTS: usize = 8;

fn slots() -> usize {
    std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MAX_SLOTS)
}

/// Runs password work on the blocking pool once a slot is free. The work
/// itself holds the slot, since it goes on when the client hangs up.
async fn run<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> anyhow::Result<T> {
    static SLOTS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(slots())));
    let slot = SLOTS.clone().acquire_owned().await?;
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        work()
    })
    .await
    .context("password task failed")
}

pub async fn hash(password: String) -> anyhow::Result<String> {
    run(move || hash_blocking(&password)).await?
}

fn hash_blocking(password: &str) -> anyhow::Result<String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| anyhow::anyhow!("cannot hash password: {e}"))
}

/// The attempts that a password check counts towards.
pub struct Attempts {
    pub limiter: Arc<LoginLimiter>,
    pub key: String,
}

/// Checks `password` against a stored hash. Without a hash (unknown user)
/// it verifies against a dummy hash, so both cases take the same time.
pub async fn verify(stored: Option<String>, password: String, attempts: Option<Attempts>) -> ApiResult<()> {
    run(move || {
        // Only now, as a request that gives up while it waits guesses nothing.
        if attempts.as_ref().is_some_and(|a| !a.limiter.attempt(&a.key)) {
            return Err(AppError::TooManyAttempts);
        }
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
        if !(known && ok) {
            return Err(AppError::BadCredentials);
        }
        if let Some(a) = attempts {
            a.limiter.succeeded(&a.key);
        }
        Ok(())
    })
    .await?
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
            verify(Some(h.clone()), "correct horse battery".into(), None)
                .await
                .is_ok()
        );
        for (stored, wrong) in [(Some(h), "wrong password"), (None, "ferrofolio-dummy-password")] {
            let refused = verify(stored, wrong.into(), None).await;
            assert!(matches!(refused, Err(AppError::BadCredentials)));
        }
    }

    #[tokio::test]
    async fn only_as_much_runs_at_once_as_there_are_slots() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static RUNNING: AtomicUsize = AtomicUsize::new(0);
        static PEAK: AtomicUsize = AtomicUsize::new(0);
        let work = || {
            PEAK.fetch_max(RUNNING.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(20));
            RUNNING.fetch_sub(1, Ordering::SeqCst);
        };
        // A client that hangs up does not stop its work, so it must not
        // free the slot either.
        for _ in 0..slots() * 2 {
            let gone = tokio::time::timeout(std::time::Duration::from_millis(1), run(work));
            let _ = gone.await;
        }
        futures_util::future::join_all((0..slots() * 4).map(|_| run(work))).await;
        assert!(PEAK.load(Ordering::SeqCst) <= slots());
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
            "Überraschung2026",
            "SCHÜLERZEITUNG26",
            "STRAẞENBAHN2026!",
            "hcsnuwkcülG2026!",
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
            ("Erika.Mustermann-85", ["erika", "Erika Mustermann"]),
            ("rellüM-1985!!!", ["jmueller", "Jürgen Müller"]),
            ("b4by5h4rk-2026", ["b4by5h4rk", "b4by5h4rk"]),
            ("b4by5h4rk-2026", ["tom.b4by5h4rk", "Tom"]),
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
