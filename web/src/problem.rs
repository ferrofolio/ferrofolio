//! What went wrong, in words for the user, plus the lines someone fixing it
//! needs. Requests carry passwords and answers carry finances or session
//! tokens, so neither bodies of requests nor JSON answers ever end up in
//! `details`: people paste those lines into public bug reports.

use ferrofolio_types::ApiError;

use crate::api::Error;

/// An error as shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub message: String,
    /// Technical lines to look at and copy.
    pub details: Option<String>,
}

impl Problem {
    pub fn prefixed(self, prefix: &str) -> Self {
        Self {
            message: format!("{prefix}: {}", self.message),
            ..self
        }
    }
}

impl From<String> for Problem {
    fn from(message: String) -> Self {
        Self {
            message,
            details: None,
        }
    }
}

impl From<&str> for Problem {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl From<Error> for Problem {
    fn from(e: Error) -> Self {
        Self {
            message: e.message,
            details: e.details,
        }
    }
}

const UNREACHABLE: &str = "Backend nicht erreichbar";
const MAX_EXCERPT: usize = 160;

/// A request as the browser sent it.
#[derive(Debug, Clone)]
pub struct Sent {
    pub time: String,
    pub method: String,
    pub url: String,
    /// Origin of the web UI.
    pub page: String,
}

/// An answer that did not come from the ferrofolio API.
#[derive(Debug, Clone, Default)]
pub struct Answer {
    pub status: u16,
    pub content_type: String,
    /// Where a redirect led, if there was one.
    pub redirected_to: Option<String>,
    pub body: String,
}

impl Sent {
    /// Scheme and host of the backend.
    fn backend(&self) -> String {
        match self.url.split_once("://") {
            Some((scheme, rest)) => {
                let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
                format!("{scheme}://{host}")
            }
            None => self.page.clone(),
        }
    }

    fn line(&self, outcome: &str) -> String {
        format!(
            "{} {} {} → {outcome}",
            self.time,
            self.method,
            without_query(&self.url)
        )
    }

    /// The browser got no answer. It does not tell pages why, so name what
    /// can be told from the addresses.
    pub fn unanswered(&self, reason: &str, offline: bool) -> Error {
        let backend = self.backend();
        let message = if offline {
            "Dieses Gerät ist gerade offline. Bitte prüfe die Internet- oder WLAN-Verbindung.".to_owned()
        } else if is_local(&backend) && !is_local(&self.page) {
            format!(
                "Als Backend ist {backend} eingestellt, also das Gerät, an dem du gerade sitzt. \
                 Trage in FERROFOLIO_API_URL die Adresse ein, unter der dein Browser das Backend erreicht."
            )
        } else if self.page.starts_with("https://") && backend.starts_with("http://") && !is_local(&backend) {
            format!(
                "Diese Seite läuft über HTTPS, das Backend aber unverschlüsselt über {backend}. \
                 Das blockiert der Browser. FERROFOLIO_API_URL braucht eine Adresse mit https://."
            )
        } else {
            let mut m = format!(
                "Der Browser bekommt von {backend} keine Antwort. Prüfe, ob der Backend-Container läuft \
                 und ob die Adresse von diesem Gerät aus erreichbar ist."
            );
            if backend != self.page {
                m.push_str(&format!(
                    " Läuft er, fehlt vermutlich {} in FERROFOLIO_CORS_ORIGINS.",
                    self.page
                ));
            }
            m
        };
        Error {
            status: 0,
            code: "network".into(),
            title: UNREACHABLE,
            message,
            details: Some(self.line(&excerpt(reason))),
        }
    }

    /// Something other than the backend answered: a reverse proxy, a login
    /// in front of it or the web UI's own container.
    pub fn foreign(&self, answer: &Answer) -> Error {
        let backend = self.backend();
        let status = answer.status;
        let title = page_title(&answer.body);
        let is_page =
            answer.content_type.starts_with("text/html") || answer.body.trim_start().starts_with('<');
        let own_ui = title.as_deref().is_some_and(|t| t.contains("ferrofolio"));
        let message = match status {
            _ if own_ui => format!(
                "Unter {backend} antwortet die Web-Oberfläche statt des Backends. Leite /api/ im Reverse-Proxy \
                 an den Backend-Container weiter oder trage in FERROFOLIO_API_URL die Adresse des Backends ein."
            ),
            502..=504 => format!(
                "Der Server unter {backend} antwortet, erreicht das Backend dahinter aber nicht (HTTP {status}). \
                 Meist ist der Backend-Container gestoppt oder startet gerade."
            ),
            413 => "Die Datei ist größer, als der Reverse-Proxy erlaubt (HTTP 413). \
                    Erhöhe dort die Grenze, bei nginx mit client_max_body_size."
                .to_owned(),
            401 | 403 | 407 => format!(
                "Der Zugriff auf {backend} wurde abgelehnt (HTTP {status}), bevor das Backend gefragt wurde. \
                 Prüfe Reverse-Proxy, Firewall und eine vorgeschaltete Anmeldung."
            ),
            404 | 405 => format!(
                "Unter {backend} gibt es diese Schnittstelle nicht (HTTP {status}). Prüfe FERROFOLIO_API_URL und \
                 die Weiterleitung von /api/ im Reverse-Proxy, und ob Backend und Web-Oberfläche dieselbe Version haben."
            ),
            200..=299 if is_page => format!(
                "Unter {backend} antwortet eine andere Webseite{} statt des Backends, zum Beispiel der \
                 Reverse-Proxy oder eine vorgeschaltete Anmeldung.",
                title.as_deref().map(|t| format!(" („{t}“)")).unwrap_or_default()
            ),
            200..=299 => format!(
                "Die Antwort von {backend} stammt nicht vom ferrofolio-Backend. Prüfe FERROFOLIO_API_URL und den \
                 Reverse-Proxy."
            ),
            _ => format!(
                "Der Server unter {backend} meldet einen Fehler (HTTP {status}), der vermutlich nicht vom \
                 ferrofolio-Backend stammt."
            ),
        };
        let mut outcome = format!("HTTP {status}");
        if !answer.content_type.is_empty() {
            outcome.push_str(&format!(", {}", excerpt(&answer.content_type)));
        }
        if let Some(url) = &answer.redirected_to {
            outcome.push_str(&format!(", weitergeleitet nach {}", without_query(url)));
        }
        let mut details = self.line(&outcome);
        // Pages can hold tokens in forms and scripts, so only their title.
        if let Some(t) = &title {
            details.push_str(&format!("\nSeitentitel: {t}"));
        } else if !is_page && !answer.body.trim().is_empty() {
            details.push_str(&format!("\nAntwort: {}", excerpt(&answer.body)));
        }
        Error {
            status,
            code: "http".into(),
            title: UNREACHABLE,
            message,
            details: Some(details),
        }
    }

    /// JSON, but not in the shape this web UI knows.
    pub fn unknown_format(&self, status: u16, reason: &serde_json::Error, web_version: &str) -> Error {
        Error {
            status,
            code: "format".into(),
            title: "Unbekannte Antwort vom Backend",
            message: "Das Backend antwortet anders, als die Web-Oberfläche es erwartet. Meist haben beide \
                      verschiedene Versionen: Bring beide Container auf denselben Stand und lade die Seite neu."
                .into(),
            details: Some(format!(
                "{}\nWeb-Oberfläche {web_version}: {}",
                self.line(&format!("HTTP {status}")),
                position(reason)
            )),
        }
    }

    /// The backend reported an error itself.
    pub fn refused(&self, status: u16, error: ApiError) -> Error {
        let Some(id) = &error.error_id else {
            let problem = backend_message(&error.message);
            return Error {
                status,
                code: error.code,
                title: "Fehler im Backend",
                message: problem.message,
                details: problem
                    .details
                    .map(|d| format!("{}\n{d}", self.line(&format!("HTTP {status}")))),
            };
        };
        let cause = match &error.cause {
            Some(cause) => one_line(cause),
            None => format!("docker compose logs backend | grep {id}"),
        };
        Error {
            status,
            title: "Fehler im Backend",
            message: format!(
                "Im Backend ist ein Fehler aufgetreten. Sein Log nennt die Ursache unter der Fehler-ID {id}."
            ),
            details: Some(format!(
                "{}\n{cause}",
                self.line(&format!("HTTP {status}, Fehler-ID {id}"))
            )),
            code: error.code,
        }
    }
}

/// The web container's own settings are missing or unusable.
pub fn bad_config(details: String) -> Error {
    Error {
        status: 0,
        code: "config".into(),
        title: "Web-Oberfläche nicht eingerichtet",
        message:
            "Die Adresse des Backends fehlt oder ist ungültig. Prüfe FERROFOLIO_API_URL beim Web-Container \
                  (mit https:// oder http:// am Anfang) und starte ihn neu."
                .into(),
        details: Some(details),
    }
}

/// serde quotes the offending value, which may be an amount or a name.
fn position(e: &serde_json::Error) -> String {
    let text = e.to_string();
    let kind = if text.starts_with("missing field") || text.starts_with("unknown variant") {
        text.split(" at line ").next().unwrap_or_default().to_owned()
    } else {
        "unerwarteter Wert".to_owned()
    };
    format!("{} (Zeile {}, Spalte {})", excerpt(&kind), e.line(), e.column())
}

fn is_local(origin: &str) -> bool {
    let host = origin.split_once("://").map_or(origin, |(_, h)| h);
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => host.split(':').next().unwrap_or_default(),
    };
    name == "localhost" || name.ends_with(".localhost") || name.starts_with("127.") || name == "::1"
}

fn without_query(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or_default()
}

fn one_line(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn excerpt(text: &str) -> String {
    let text = one_line(text);
    if text.chars().count() <= MAX_EXCERPT {
        return text;
    }
    text.chars().take(MAX_EXCERPT).chain(['…']).collect()
}

fn page_title(html: &str) -> Option<String> {
    // ASCII only, so the offsets stay valid for the original.
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let start = start + lower[start..].find('>')? + 1;
    let end = start + lower[start..].find("</title")?;
    Some(excerpt(&html[start..end])).filter(|t| !t.is_empty())
}

/// German texts for the backend's most common messages.
pub fn backend_message(message: &str) -> Problem {
    let known = [
        (
            "wrong username or password",
            "Benutzername oder Passwort ist falsch.",
        ),
        (
            "sign-up needs an invitation",
            "Für die Registrierung brauchst du eine Einladung.",
        ),
        ("sign-up is closed", "Die Registrierung ist geschlossen."),
        (
            "sign-up is only possible with single sign-on",
            "Registrierung nur über Single Sign-on.",
        ),
        ("this username is taken", "Dieser Benutzername ist vergeben."),
        (
            "the invitation is invalid, used or expired",
            "Die Einladung ist ungültig, verbraucht oder abgelaufen.",
        ),
        (
            "passkey verification failed",
            "Der Passkey konnte nicht geprüft werden.",
        ),
        (
            "too many failed attempts; try again in 15 minutes",
            "Zu viele Fehlversuche. Bitte in 15 Minuten erneut versuchen.",
        ),
        ("sign in required", "Bitte melde dich an."),
        (
            "viewers can only read this portfolio",
            "Mit Leserechten kannst du nichts ändern.",
        ),
        ("only the owner can do this", "Das darf nur der Besitzer."),
        (
            "the bank's rate limit is reached",
            "Die Bank erlaubt gerade keine weiteren Abrufe. Bitte versuche es später noch einmal.",
        ),
        (
            "the bank connection has expired or was revoked",
            "Die Freigabe der Bank ist abgelaufen oder wurde widerrufen. Mit „Erneuern“ gibst du sie wieder frei.",
        ),
    ];
    if let Some((_, de)) = known.iter().find(|(en, _)| message.starts_with(en)) {
        return (*de).into();
    }
    if message.starts_with("password must have at least") {
        return "Das Passwort braucht mindestens 10 Zeichen.".into();
    }
    if message.starts_with("username must be") {
        return "Benutzername: 3 bis 32 Zeichen, Buchstaben, Ziffern, Punkt, Unterstrich oder Bindestrich."
            .into();
    }
    let with_details = [
        (
            "cannot reach Enable Banking",
            "Das Backend erreicht Enable Banking nicht. Prüfe, ob der Server ins Internet kommt und \
             api.enablebanking.com nicht blockiert ist.",
        ),
        (
            "Enable Banking answered",
            "Enable Banking hat die Anfrage abgelehnt. Den Grund nennen die technischen Details.",
        ),
    ];
    if let Some((_, de)) = with_details.iter().find(|(en, _)| message.starts_with(en)) {
        return Problem {
            message: (*de).to_owned(),
            details: Some(one_line(message)),
        };
    }
    message.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "https://finanzen.example.org";

    fn sent(url: &str, page: &str) -> Sent {
        Sent {
            time: "2026-12-22T23:31:00Z".into(),
            method: "GET".into(),
            url: url.into(),
            page: page.into(),
        }
    }

    fn system() -> Sent {
        sent(&format!("{HOME}/api/v1/system"), HOME)
    }

    fn html(status: u16, body: &str) -> Answer {
        Answer {
            status,
            content_type: "text/html".into(),
            redirected_to: None,
            body: body.into(),
        }
    }

    #[test]
    fn the_web_ui_answering_for_the_backend_points_to_the_proxy() {
        let e = system().foreign(&html(
            200,
            "<!doctype html><html><head><TITLE>ferrofolio</TITLE></head></html>",
        ));
        assert_eq!(e.title, "Backend nicht erreichbar");
        assert!(
            e.message
                .contains("antwortet die Web-Oberfläche statt des Backends")
        );
        assert!(e.message.contains("/api/"));
        assert_eq!(
            e.details.unwrap(),
            "2026-12-22T23:31:00Z GET https://finanzen.example.org/api/v1/system → HTTP 200, text/html\n\
             Seitentitel: ferrofolio"
        );
    }

    #[test]
    fn a_login_page_in_front_is_named_and_its_tokens_are_not_shown() {
        let e = system().foreign(&Answer {
            redirected_to: Some("https://auth.example.org/login?rd=secret-token".into()),
            ..html(
                200,
                "<html><title>Anmelden</title><input value=\"csrf-token\"></html>",
            )
        });
        assert!(
            e.message.contains("andere Webseite („Anmelden“)"),
            "{}",
            e.message
        );
        let details = e.details.unwrap();
        assert!(details.contains("weitergeleitet nach https://auth.example.org/login\n"));
        assert!(!details.contains("token"), "{details}");
    }

    #[test]
    fn gateway_errors_say_that_the_backend_is_down() {
        for status in 502..=504 {
            let e = system().foreign(&html(status, "<title>502 Bad Gateway</title>"));
            assert!(
                e.message.contains("erreicht das Backend dahinter aber nicht"),
                "{status}"
            );
        }
        let other = system().foreign(&html(500, ""));
        assert!(other.message.contains("HTTP 500"));
    }

    #[test]
    fn a_plain_text_answer_is_quoted_in_one_short_line() {
        let e = system().foreign(&Answer {
            status: 200,
            content_type: "text/plain".into(),
            body: format!("not\r\n  here\u{1b}[31m {}", "x".repeat(500)),
            ..Answer::default()
        });
        let details = e.details.unwrap();
        let line = details.lines().nth(1).unwrap();
        assert!(line.starts_with("Antwort: not here [31m xxx"), "{line}");
        assert!(line.chars().count() < 200);
        assert_eq!(details.lines().count(), 2);
    }

    #[test]
    fn no_answer_names_what_the_addresses_tell() {
        let text =
            |url: &str, page: &str, offline| sent(url, page).unanswered("Failed to fetch", offline).message;
        assert!(text("https://api.example.org/x", HOME, true).contains("offline"));
        assert!(text("http://localhost:8080/x", HOME, false).contains("an dem du gerade sitzt"));
        assert!(text("http://nas.example.org/x", HOME, false).contains("blockiert der Browser"));
        let cors = text("https://api.example.org/x", HOME, false);
        assert!(
            cors.contains(&format!("{HOME} in FERROFOLIO_CORS_ORIGINS")),
            "{cors}"
        );
        let same = text(&format!("{HOME}/x"), HOME, false);
        assert!(!same.contains("CORS"), "{same}");
        let dev = text("http://localhost:8080/x", "http://localhost:3000", false);
        assert!(!dev.contains("gerade sitzt"), "{dev}");
    }

    #[test]
    fn relative_api_addresses_mean_the_page_itself() {
        assert_eq!(sent("/api/v1/system", HOME).backend(), HOME);
    }

    #[test]
    fn local_addresses() {
        for origin in ["http://localhost:8080", "http://127.0.0.1", "http://[::1]:8080"] {
            assert!(is_local(origin), "{origin}");
        }
        for origin in [
            "http://nas:8080",
            "https://localhost.example.org",
            "http://10.0.0.1",
        ] {
            assert!(!is_local(origin), "{origin}");
        }
    }

    #[test]
    fn a_different_version_is_named_without_quoting_values() {
        #[derive(Debug, serde::Deserialize)]
        struct Balance {
            #[allow(dead_code)]
            amount: u32,
        }
        let wrong = serde_json::from_str::<Balance>(r#"{"amount":"12345.67"}"#).unwrap_err();
        let e = system().unknown_format(200, &wrong, "v0.2.0");
        assert!(e.message.contains("verschiedene Versionen"));
        let details = e.details.unwrap();
        assert!(!details.contains("12345"), "{details}");
        assert!(details.contains("Web-Oberfläche v0.2.0: unerwarteter Wert (Zeile 1, Spalte"));

        let missing = serde_json::from_str::<Balance>("{}").unwrap_err();
        let details = system().unknown_format(200, &missing, "v0.2.0").details.unwrap();
        assert!(details.contains("missing field `amount` (Zeile 1"), "{details}");
    }

    #[test]
    fn internal_errors_show_the_cause_or_how_to_find_it() {
        let error = ApiError {
            error_id: Some("1a2b3c4d".into()),
            ..ApiError::new("internal", "internal server error")
        };
        let e = system().refused(500, error.clone());
        assert!(e.message.contains("Fehler-ID 1a2b3c4d"));
        assert!(
            e.details
                .unwrap()
                .ends_with("HTTP 500, Fehler-ID 1a2b3c4d\ndocker compose logs backend | grep 1a2b3c4d")
        );
        let e = system().refused(
            500,
            ApiError {
                cause: Some("database error:\nno such table".into()),
                ..error
            },
        );
        assert!(e.details.unwrap().ends_with("\ndatabase error: no such table"));
    }

    #[test]
    fn what_the_user_can_fix_needs_no_technical_lines() {
        let e = system().refused(
            401,
            ApiError::new("bad_credentials", "wrong username or password"),
        );
        assert_eq!(e.message, "Benutzername oder Passwort ist falsch.");
        assert_eq!(e.details, None);
    }

    #[test]
    fn bank_errors_keep_the_original_as_details() {
        let p = backend_message("cannot reach Enable Banking: dns error");
        assert!(p.message.contains("api.enablebanking.com"));
        assert_eq!(p.details.unwrap(), "cannot reach Enable Banking: dns error");
    }

    #[test]
    fn queries_stay_out_of_the_details() {
        let e = sent(&format!("{HOME}/api/v1/x?q=secret"), HOME).unanswered("Failed to fetch", false);
        assert!(!e.details.unwrap().contains("secret"));
    }
}
