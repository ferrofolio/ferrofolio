//! What went wrong, in words for the user, plus the lines someone fixing it
//! needs. Requests carry passwords, answers carry finances or session tokens
//! and banks name people and accounts, so `details` quote no body except for
//! the title of a page and the cause the backend tells admins: people paste
//! those lines into public bug reports.

use crate::t;
use ferrofolio_types::{ApiError, password};
use serde::de::DeserializeOwned;

use crate::api::{Error, FOREIGN};
use crate::format::date_text;

/// An error as shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub message: String,
    /// Technical lines to look at and copy.
    pub details: Option<String>,
}

impl Problem {
    /// For failures behind a redirect, which only leave a line in the log.
    pub fn in_log(message: &str, search: &str) -> Self {
        Self {
            message: message.into(),
            details: Some(format!("docker compose logs backend | grep \"{search}\"")),
        }
    }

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

fn unreachable_title() -> &'static str {
    t!("Backend unreachable")
}

const MAX_EXCERPT: usize = 300;

/// A request as the browser sent it.
#[derive(Debug, Clone)]
pub struct Sent {
    pub time: String,
    pub method: String,
    pub url: String,
    /// Origin of the web UI.
    pub page: String,
    /// The backend answered this page before, so the settings are right.
    pub reached: bool,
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

impl Answer {
    pub fn is_page(&self) -> bool {
        self.content_type.starts_with("text/html") || self.body.trim_start().starts_with('<')
    }

    /// JSON may hold balances or a session token, even if it is cut off.
    fn is_json(&self) -> bool {
        self.body.trim_start().starts_with(['{', '[', '"'])
    }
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
            t!("This device is offline. Please check the internet or Wi-Fi connection.").to_owned()
        } else if self.reached {
            t!(
                "The browser gets no answer from {backend} any more. Usually the backend is restarting or \
                 the connection was briefly lost. Try again in a moment.",
                backend
            )
        } else if is_local(&backend) && !is_local(&self.page) {
            t!(
                "The backend is set to {backend}, which is the device you are using right now. Set \
                 FERROFOLIO_API_URL to the address at which your browser reaches the backend.",
                backend
            )
        } else if self.page.starts_with("https://") && backend.starts_with("http://") && !is_local(&backend) {
            t!(
                "This page uses HTTPS, but the backend is unencrypted at {backend}. The browser blocks \
                 that. FERROFOLIO_API_URL needs an address with https://.",
                backend
            )
        } else {
            let mut m = t!(
                "The browser gets no answer from {backend}. Check that the backend container is running and \
                 that this device can reach the address.",
                backend
            );
            if backend == self.page {
                m.push_str(t!(
                    " If there is a login in front of it, it may have expired: reload the page then."
                ));
            } else {
                m.push_str(&t!(
                    " If it is running, {page} is probably missing in FERROFOLIO_CORS_ORIGINS.",
                    page = self.page
                ));
            }
            m
        };
        Error {
            status: 0,
            code: "network".into(),
            title: unreachable_title(),
            message,
            details: Some(self.line(&excerpt(reason))),
        }
    }

    /// The web UI's own container does not answer (any more).
    pub fn web_ui_gone(&self, reason: &str, offline: bool) -> Error {
        if offline {
            return self.unanswered(reason, true);
        }
        Error {
            status: 0,
            code: "network".into(),
            title: t!("Web UI unreachable"),
            message: t!(
                "The browser cannot load the web UI's settings from {page}. Check that the web container is \
                 running and reload the page.",
                page = self.page
            ),
            details: Some(self.line(&excerpt(reason))),
        }
    }

    /// Reads a successful answer.
    pub fn decode<T: DeserializeOwned>(&self, answer: &Answer, web_version: &str) -> Result<T, Error> {
        let text = if answer.body.is_empty() {
            "null"
        } else {
            &answer.body
        };
        serde_json::from_str(text).map_err(|e| {
            if answer.body.is_empty() || e.is_syntax() || e.is_eof() {
                self.foreign(answer)
            } else {
                self.unknown_format(answer.status, &e, web_version)
            }
        })
    }

    /// Explains an answer that is an error.
    pub fn failure(&self, answer: &Answer) -> Error {
        match serde_json::from_str::<ApiError>(&answer.body) {
            Ok(e) => self.refused(answer.status, e),
            Err(_) => self.foreign(answer),
        }
    }

    /// Something other than the backend answered: a reverse proxy, a login
    /// in front of it or the web UI's own container.
    fn foreign(&self, answer: &Answer) -> Error {
        let backend = self.backend();
        let status = answer.status;
        let title = page_title(&answer.body).filter(|_| answer.is_page() && !answer.is_json());
        // Exactly: proxies put the host name in the titles of error pages.
        let own_ui = title.as_deref() == Some("ferrofolio");
        let message = match status {
            200..=299 if own_ui => t!(
                "The web UI answers at {backend} instead of the backend. First check that the backend \
                 container is running. If it is, forward /api/ to it in the reverse proxy or set \
                 FERROFOLIO_API_URL to its address.",
                backend
            ),
            504 | 524 => t!(
                "The backend did not answer the server at {backend} in time (HTTP {status}). The action may \
                 still be running: reload the page in a moment. If this happens often, raise the time limit \
                 in the reverse proxy.",
                backend,
                status
            ),
            502 | 503 | 520..=523 | 530 => t!(
                "The server at {backend} answers but cannot reach the backend behind it (HTTP {status}). \
                 Usually the backend container is stopped or still starting.",
                backend,
                status
            ),
            413 => t!(
                "The file is larger than the reverse proxy allows (HTTP 413). Raise the limit there; in \
                 nginx it is client_max_body_size."
            )
            .to_owned(),
            401 | 403 | 407 => t!(
                "Access to {backend} was refused (HTTP {status}) before the backend was asked. Check the \
                 reverse proxy, the firewall and any login in front of it.",
                backend,
                status
            ),
            404 | 405 => t!(
                "This interface does not exist at {backend} (HTTP {status}). After a restart it takes a few \
                 seconds, so try again then. If it stays that way, check that the backend container is \
                 running and has the same version as the web UI, then FERROFOLIO_API_URL and how the \
                 reverse proxy forwards /api/.",
                backend,
                status
            ),
            200..=299 if answer.is_page() => t!(
                "Another website{title} answers at {backend} instead of the backend, for example the \
                 reverse proxy or a login in front of it.",
                title = title.as_deref().map(|t| format!(" ({t})")).unwrap_or_default(),
                backend
            ),
            200..=299 => t!(
                "The answer from {backend} does not come from the ferrofolio backend. Check \
                 FERROFOLIO_API_URL and the reverse proxy.",
                backend
            ),
            _ => t!(
                "The server at {backend} reports an error (HTTP {status}) that probably does not come from \
                 the ferrofolio backend.",
                backend,
                status
            ),
        };
        let mut outcome = format!("HTTP {status}");
        if !answer.content_type.is_empty() {
            outcome.push_str(&format!(", {}", excerpt(&answer.content_type)));
        }
        if let Some(url) = &answer.redirected_to {
            outcome.push_str(&format!(", redirected to {}", without_query(url)));
        }
        let mut details = self.line(&outcome);
        if let Some(t) = &title {
            details.push_str(&format!("\nPage title: {t}"));
        }
        Error {
            status,
            code: FOREIGN.into(),
            title: unreachable_title(),
            message,
            details: Some(details),
        }
    }

    /// JSON, but not in the shape this web UI knows.
    fn unknown_format(&self, status: u16, reason: &serde_json::Error, web_version: &str) -> Error {
        Error {
            status,
            code: "format".into(),
            title: t!("Unknown answer from the backend"),
            message: t!(
                "The backend answers differently from what the web UI expects. Usually their versions \
                 differ: update both containers to the same version and reload the page."
            )
            .into(),
            details: Some(format!(
                "{}\nWeb UI {web_version}: {}",
                self.line(&format!("HTTP {status}")),
                position(reason)
            )),
        }
    }

    /// The backend reported an error itself.
    fn refused(&self, status: u16, error: ApiError) -> Error {
        let Some(id) = error.error_id.as_deref().filter(|id| is_error_id(id)) else {
            let problem = backend_message(&error.message);
            return Error {
                status,
                code: error.code,
                title: t!("Error in the backend"),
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
            title: t!("Error in the backend"),
            message: t!(
                "An error occurred in the backend. Its log gives the cause under the error ID {id}.",
                id
            ),
            details: Some(format!(
                "{}\n{cause}",
                self.line(&format!("HTTP {status}, error ID {id}"))
            )),
            code: error.code,
        }
    }
}

/// The id ends up in a shell command to copy.
fn is_error_id(id: &str) -> bool {
    id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Checks the configured address of the backend.
pub fn api_base(api_url: &str) -> Result<String, Error> {
    let base = api_url.trim_end_matches('/');
    // Anywhere: browsers also read `//me:pw@host` and `https:///me:pw@host`
    // as credentials.
    if base.contains('@') {
        return Err(bad_config(
            "api_url: contains an @, credentials are not allowed".into(),
        ));
    }
    let host = base.split_once("://").map_or("", |(_, rest)| rest);
    if base.is_empty() || base.starts_with('/') || !host.is_empty() {
        return Ok(base.to_owned());
    }
    Err(bad_config("api_url: https:// or http:// is missing".into()))
}

/// The web container's own settings are missing or unusable.
pub fn bad_config(details: String) -> Error {
    Error {
        status: 0,
        code: "config".into(),
        title: t!("Web UI not set up"),
        message: t!(
            "The address of the backend is missing or invalid. Check FERROFOLIO_API_URL of the web \
                 container (starting with https:// or http://, without credentials) and restart it."
        )
        .into(),
        details: Some(details),
    }
}

/// serde quotes the offending value, which may be an amount or a name.
pub fn position(e: &serde_json::Error) -> String {
    let text = e.to_string();
    let text = text.rsplit_once(" at line ").map_or(&*text, |(t, _)| t);
    let kind = if text.starts_with("missing field") {
        text.to_owned()
    } else if text.starts_with("unknown variant") {
        let known = text.rsplit_once(", expected ").map_or("", |(_, known)| known);
        format!("unknown variant, expected {known}")
    } else {
        "unexpected value".to_owned()
    };
    format!("{} (line {}, column {})", excerpt(&kind), e.line(), e.column())
}

fn is_local(origin: &str) -> bool {
    let host = origin.split_once("://").map_or(origin, |(_, h)| h);
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => host.split(':').next().unwrap_or_default(),
    };
    name == "localhost"
        || name.ends_with(".localhost")
        || name.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn without_query(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or_default()
}

pub fn one_line(text: &str) -> String {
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

/// The backend's messages in the words and the language of the web UI.
pub fn backend_message(message: &str) -> Problem {
    let known = [
        (
            "wrong username or password",
            t!("The username or password is wrong."),
        ),
        (
            "sign-up needs an invitation",
            t!("You need an invitation to sign up."),
        ),
        ("sign-up is closed", t!("Sign-up is closed.")),
        (
            "sign-up is only possible with single sign-on",
            t!("Signing up is only possible with single sign-on."),
        ),
        ("this username is taken", t!("This username is taken.")),
        ("the demo is read-only", t!("Nothing can be changed in the demo.")),
        ("not part of the demo", t!("The demo does not include this.")),
        (
            "the invitation is invalid, used or expired",
            t!("The invitation is invalid, used or expired."),
        ),
        (
            "passkey verification failed",
            t!("The passkey could not be verified."),
        ),
        (
            "accounts with single sign-on cannot add passkeys",
            t!("Accounts with single sign-on cannot add passkeys."),
        ),
        (
            "the confirmation is no longer valid; start again",
            t!("The confirmation is no longer valid. Please try again."),
        ),
        (
            "confirmation with an existing passkey is required",
            t!(
                "This account no longer has a password. Reload the page and confirm with an existing \
                 passkey."
            ),
        ),
        (
            "the passkey request expired; start again",
            t!("The passkey request has expired. Please try again."),
        ),
        (
            "too many failed attempts; try again in 15 minutes",
            t!("Too many failed attempts. Please try again in 15 minutes."),
        ),
        ("sign in required", t!("Please sign in.")),
        (
            "this account has no password",
            t!("This account has no password."),
        ),
        (
            "a backup is being restored; try again in a moment",
            t!("A backup is being restored right now. Please try again in a moment."),
        ),
        (
            "the server is busy, for example with a bank sync",
            t!(
                "The server is busy, for example with a bank sync. Nothing was changed. Please try again later."
            ),
        ),
        (
            "backup not found",
            t!("This backup no longer exists. Reload the page."),
        ),
        (
            "this backup cannot be restored: it has no accounts",
            t!("This backup has no accounts to sign in with, so it cannot be restored. Nothing was changed."),
        ),
        (
            "a backup is already being made or restored",
            t!("A backup is already being made or restored."),
        ),
        (
            "an in-memory database cannot be backed up",
            t!("This database is only kept in memory and cannot be backed up."),
        ),
        (
            "an in-memory database cannot be restored",
            t!("This database is only kept in memory and cannot be replaced."),
        ),
        (
            "viewers can only read this portfolio",
            t!("You can only read this portfolio, not change it."),
        ),
        (
            "this ISIN is already in the account",
            t!("This ISIN is already in this account. Change units and buys at the existing position."),
        ),
        (
            "dates must be between 1900 and 2200",
            t!("Please check the date: the year must be between 1900 and 2200."),
        ),
        ("only the owner can do this", t!("Only the owner can do this.")),
        (
            "name or holding_id is required",
            t!("Choose a position or enter a name."),
        ),
        (
            "the target must be positive",
            t!("The target amount must be above 0 and not too large."),
        ),
        (
            "a portfolio can have at most 50 savings goals",
            t!("More than 50 savings goals are not possible."),
        ),
        (
            "a savings goal can use at most 20 accounts",
            t!("A savings goal can use at most 20 accounts."),
        ),
        (
            "the accounts must be in the target's currency",
            t!("A savings goal can only use accounts in its own currency."),
        ),
        (
            "a credit card cannot hold savings",
            t!("A credit card cannot be used for a savings goal."),
        ),
        ("amount is too large", t!("The amount is too large.")),
        ("quantity is too large", t!("The number of units is too large.")),
        ("price is too large", t!("The price is too large.")),
        ("cost_basis is too large", t!("The cost basis is too large.")),
        ("fees is too large", t!("The fees are too high.")),
        ("taxes is too large", t!("The taxes are too high.")),
        (
            "the position's quantity and cost are too far apart",
            t!("The position's units and cost basis do not match."),
        ),
        (
            "savings goal not found",
            t!("This savings goal no longer exists."),
        ),
        (
            "the savings goal was deleted",
            t!("This savings goal no longer exists."),
        ),
        ("account not found", t!("This account no longer exists.")),
        ("holding not found", t!("This position no longer exists.")),
        (
            "savings plan not found",
            t!("This savings plan no longer exists."),
        ),
        (
            "portfolio not found",
            t!("This portfolio no longer exists or is no longer shared with you."),
        ),
        (
            "name is longer than 100 characters",
            t!("The name can have at most 100 characters."),
        ),
        (
            "internal server error",
            t!("An error occurred in the backend. Its log gives the cause."),
        ),
        (
            "the bank's rate limit is reached",
            t!("The bank does not allow any more requests right now. Please try again later."),
        ),
        (
            "the application is still being saved or removed",
            t!("The application is still being saved or removed. Please try again in a moment."),
        ),
        (
            "the bank connection has expired or was revoked",
            t!("The bank's permission has expired or was revoked. “Renew” grants it again."),
        ),
        (
            "the file is larger than 5 MB",
            t!("The file is larger than 5 MB."),
        ),
        ("the request is too large", t!("The request is too large.")),
        ("content must be base64", t!("The file could not be read.")),
        (
            "no table found: expected columns",
            t!("No table found: columns must be separated by semicolons, commas or tabs."),
        ),
        (
            "no date column found",
            t!("No date column found; please choose it under “Columns”."),
        ),
        (
            "no amount column found",
            t!("No amount column found; please choose it under “Columns”."),
        ),
        (
            "no ISIN or name column found",
            t!("Neither an ISIN nor a name column found; please choose one under “Columns”."),
        ),
        (
            "transactions go into a securities account",
            t!("Transactions belong in a brokerage account."),
        ),
        (
            "more than 20,000 rows",
            t!("More than 20,000 rows; please split the file."),
        ),
        (
            "password is too easy to guess",
            t!("This password is too easy to guess. Use a generated one or several random words."),
        ),
        (
            "a savings goal uses this account",
            t!("A savings goal uses this account. Remove it from the goal first."),
        ),
        ("IBAN must be", t!("An IBAN has 15 to 34 letters and digits.")),
        (
            "interest rate must be between",
            t!("The interest rate must be between -10 and 100 percent."),
        ),
        (
            "the invitation was already used",
            t!("This invitation was already used."),
        ),
        (
            "on a new server the first account must be",
            t!("On a new server the first account must have one of the names in FERROFOLIO_ADMIN_USERS."),
        ),
        (
            "password sign-in is disabled",
            t!("Signing in with a password is switched off on this server."),
        ),
        ("admins only", t!("Only admins can do this.")),
        ("this account is disabled", t!("This account is disabled.")),
        (
            "this identity is already linked",
            t!("This single sign-on login already belongs to an account."),
        ),
        (
            "too many logins in progress",
            t!("Too many people are signing in right now. Please try again in a moment."),
        ),
        (
            "single sign-on is not configured",
            t!("Single sign-on is not set up on this server."),
        ),
        (
            "passkeys are disabled",
            t!("Passkeys are switched off on this server."),
        ),
        ("this account has no passkey", t!("This account has no passkey.")),
        (
            "this passkey is already registered",
            t!("This passkey is already registered."),
        ),
        (
            "this is your last way to log in",
            t!("This is your last sign-in method. Add another one first."),
        ),
        ("amount must be positive", t!("The amount must be above 0.")),
        ("the amount must be positive", t!("The amount must be above 0.")),
        (
            "only interest can have taxes",
            t!("Only interest can have taxes."),
        ),
        (
            "taxes must be between 0 and the amount",
            t!("The taxes must be between 0 and the amount."),
        ),
        (
            "a newer balance is recorded",
            t!("A newer balance is already entered. Save the booking without adjusting the balance."),
        ),
        ("booking not found", t!("This booking no longer exists.")),
        ("balance not found", t!("This balance no longer exists.")),
        ("transaction not found", t!("This transaction no longer exists.")),
        ("position not found", t!("This position no longer exists.")),
        ("invitation not found", t!("This invitation no longer exists.")),
        (
            "credential not found",
            t!("This sign-in method no longer exists."),
        ),
        (
            "connection not found",
            t!("This bank connection no longer exists."),
        ),
        ("bank not found", t!("This bank is no longer available.")),
        ("user not found", t!("This user does not exist.")),
        (
            "member not found",
            t!("This user is no longer a member of the portfolio."),
        ),
        (
            "amounts are too large to add up",
            t!("The amounts are too large to add up."),
        ),
        (
            "the interest bookings are too large to add up",
            t!("The amounts are too large to add up."),
        ),
        (
            "the balance is too large to compute interest",
            t!("The balance is too large to calculate interest."),
        ),
        (
            "bank sync needs FERROFOLIO_PUBLIC_URL",
            t!("Bank connections need FERROFOLIO_PUBLIC_URL to be set on the server."),
        ),
        (
            "set up your Enable Banking application first",
            t!("Set up your Enable Banking application first."),
        ),
        (
            "the Enable Banking application this connection was made with is gone",
            t!("The Enable Banking application of this connection was removed. Connect the bank again."),
        ),
        (
            "the Enable Banking application changed meanwhile",
            t!("The Enable Banking application has changed in the meantime. Connect the bank again."),
        ),
        ("enter the application id", t!("Please enter the application ID.")),
        ("add the private key", t!("Please add the private key (.pem).")),
        (
            "private key: the key is too large",
            t!("The private key is too large. Use the .pem file from Enable Banking."),
        ),
        (
            "private key:",
            t!("The private key is not valid. Use the .pem file from Enable Banking."),
        ),
        (
            "Enable Banking refused this application id and key",
            t!("Enable Banking refused this application ID and key. The ID is the name of the .pem file."),
        ),
        (
            "banks are connected with the current application",
            t!(
                "Banks are connected with the current application. Disconnect them or remove the application first."
            ),
        ),
        (
            "you can no longer edit this portfolio",
            t!("You can only read this portfolio, not change it."),
        ),
        (
            "quantity and cost basis follow from the transactions",
            t!("Units and cost basis follow from the transactions of this position."),
        ),
        (
            "day_of_month must be",
            t!("The day of the month must be between 1 and 28."),
        ),
        (
            "search needs 2 to 64 characters",
            t!("The search needs 2 to 64 characters."),
        ),
        (
            "you already own this portfolio",
            t!("You already own this portfolio."),
        ),
        (
            "the owner cannot leave",
            t!("The owner cannot leave the portfolio. Transfer the ownership or delete the portfolio."),
        ),
        (
            "share the portfolio with this user first",
            t!("Share the portfolio with this user first."),
        ),
        (
            "quantity is required for buys and sells",
            t!("Buys and sells need the number of units."),
        ),
        (
            "quantity and price are too large",
            t!("Units and price are too large."),
        ),
        (
            "amount must equal quantity",
            t!("Enter either the price or the amount, not both."),
        ),
        (
            "price or amount is required",
            t!("Please enter the price or the amount."),
        ),
        (
            "amount is required for dividends",
            t!("Dividends need the amount."),
        ),
        (
            "set the purchase cost of the position",
            t!("The position has units without a purchase price. Enter the cost basis first."),
        ),
        ("already exists", t!("This already exists.")),
        (
            "the bank connection has expired; connect",
            t!("The bank connection has expired. Connect the bank again."),
        ),
        (
            "the bank sent more than",
            t!("The bank sent too many transactions at once, so nothing was saved."),
        ),
        (
            "cannot sign the request",
            t!("The backend could not sign the request to Enable Banking. Check the private key."),
        ),
        (
            "this account confirms with its password",
            t!("This account confirms with its password. Reload the page."),
        ),
        (
            "single sign-on needs FERROFOLIO_PUBLIC_URL",
            t!("Single sign-on needs FERROFOLIO_PUBLIC_URL to be set on the server."),
        ),
    ];
    if let Some((_, text)) = known.iter().find(|(start, _)| message.starts_with(start)) {
        return (*text).into();
    }
    if message.starts_with("password must have at least") {
        return t!(
            "The password needs at least {n} characters.",
            n = password::MIN_LENGTH
        )
        .into();
    }
    if message.starts_with("password must have at most") {
        return t!("The password is too long.").into();
    }
    if message.starts_with("username must be") {
        return t!("Username: 3 to 32 characters, letters, digits, dots, underscores or hyphens.").into();
    }
    if let Some(reason) = message.strip_prefix("this backup cannot be restored: ") {
        let message = if reason.starts_with("it comes from another version") {
            t!(
                "This backup comes from another version of ferrofolio. Restore it with that version. Nothing was changed."
            )
        } else if reason.contains("use `ferrofolio backup create`") {
            t!("This backup was copied from a database in use and is incomplete. Nothing was changed.")
        } else if reason.contains("the file is damaged") {
            t!("This backup is damaged and cannot be restored. Nothing was changed.")
        } else {
            t!("This backup cannot be restored. Nothing was changed.")
        };
        return Problem {
            message: message.into(),
            details: Some(excerpt(reason)),
        };
    }
    let with_details = [
        (
            "cannot reach Enable Banking",
            t!(
                "The backend cannot reach Enable Banking. Check that the server has internet access and \
                 that api.enablebanking.com is not blocked."
            ),
        ),
        (
            "Enable Banking answered",
            t!("Enable Banking answered with an error."),
        ),
        (
            "the bank consent could not be ended",
            t!("The bank's permission could not be ended right now. Please try again later."),
        ),
    ];
    if let Some((_, text)) = with_details.iter().find(|(start, _)| message.starts_with(start)) {
        let (details, words) = split_bank_words(message);
        return Problem {
            message: match words {
                Some(words) => t!("{text} The message is: “{words}”", text, words),
                None => (*text).to_owned(),
            },
            details: Some(details),
        };
    }
    about_a_value(message)
        .unwrap_or_else(|| t!("The backend reports: {message}", message))
        .into()
}

fn about_a_value(message: &str) -> Option<String> {
    if let Some(isin) = message.strip_suffix(" is not a valid ISIN") {
        return Some(t!("{isin} is not a valid ISIN", isin));
    }
    if let Some(rest) = message.strip_prefix("the interest of this period was booked automatically on ") {
        let day = date_text(rest.split(';').next().unwrap_or_default());
        return Some(t!(
            "Interest for this period was already booked automatically on {day}. Delete that booking first to replace it.",
            day
        ));
    }
    let (field, rule) = message.split_once(' ')?;
    let field = match field {
        "name" => t!("Name"),
        "display_name" => t!("Display name"),
        "institution" => t!("Bank"),
        "note" => t!("Note"),
        "quantity" => t!("Units"),
        "price" => t!("Price"),
        "amount" => t!("Amount"),
        "fees" => t!("Fees"),
        "taxes" => t!("Taxes"),
        "cost_basis" => t!("Cost basis"),
        other => other,
    };
    Some(match rule {
        "must be greater than zero" => t!("{field}: the value must be above 0.", field),
        "must not be negative" => t!("{field}: the value must not be negative.", field),
        "must not be empty" => t!("{field}: please enter something.", field),
        "is too large" => t!("{field}: the value is too large.", field),
        _ => {
            let max = rule
                .strip_prefix("is longer than ")?
                .strip_suffix(" characters")?;
            t!("{field}: at most {max} characters are possible.", field, max)
        }
    })
}

/// Splits an error about Enable Banking into what may be copied and what the
/// bank says, which can name people and accounts.
fn split_bank_words(message: &str) -> (String, Option<String>) {
    const ANSWERED: &str = "Enable Banking answered ";
    let Some(start) = message.find(ANSWERED) else {
        // Up to 0.2.0 the backend added the address, which names the account.
        let copy = message.split(" for url (").next().unwrap_or_default();
        return (excerpt(copy), None);
    };
    let answer = &message[start + ANSWERED.len()..];
    let status = answer
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .unwrap_or_default();
    let copy = &message[..start + ANSWERED.len() + status.len()];
    let rest = &answer[status.len()..];
    // Only the backend puts a code right after the status. One further on may
    // as well be a name.
    let (code, words) = match rest.strip_prefix(" (").and_then(|r| r.split_once("): ")) {
        Some((code, words)) => (format!(" ({code})"), words),
        None => (String::new(), rest.trim_start_matches(": ")),
    };
    let words = words.trim_start();
    // The backend's own words: it writes them about successful answers only.
    if status.starts_with('2') && words.starts_with("unexpected answer (line ") {
        return (excerpt(message), None);
    }
    let readable = !words.is_empty() && !words.starts_with(['{', '[', '<']);
    (format!("{copy}{code}"), readable.then(|| excerpt(words)))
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
            reached: false,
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
    fn only_a_server_out_of_reach_makes_way_for_kept_figures() {
        assert!(system().unanswered("Failed to fetch", false).is_down());
        for status in [404, 502, 504, 521, 530] {
            assert!(system().foreign(&html(status, "")).is_down(), "{status}");
        }
        for status in [200, 401, 403, 500] {
            assert!(!system().foreign(&html(status, "")).is_down(), "{status}");
        }
    }

    #[test]
    fn the_web_ui_answering_for_the_backend_points_to_the_proxy() {
        let e = system().foreign(&html(
            200,
            "<!doctype html><html><head><TITLE>ferrofolio</TITLE></head></html>",
        ));
        assert_eq!(e.title, "Backend unreachable");
        assert!(
            e.message
                .contains("The web UI answers at https://finanzen.example.org instead of the backend")
        );
        assert!(e.message.contains("/api/"));
        assert_eq!(
            e.details.unwrap(),
            "2026-12-22T23:31:00Z GET https://finanzen.example.org/api/v1/system → HTTP 200, text/html\n\
             Page title: ferrofolio"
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
            e.message.contains("Another website (Anmelden) answers"),
            "{}",
            e.message
        );
        let details = e.details.unwrap();
        assert!(details.contains("redirected to https://auth.example.org/login\n"));
        assert!(!details.contains("token"), "{details}");
    }

    #[test]
    fn gateway_errors_say_that_the_backend_is_down() {
        for status in [502, 503, 521, 530] {
            // Cloudflare puts the host name in the title.
            let e = system().foreign(&html(
                status,
                "<title>ferrofolio.example.org | 502: Bad gateway</title>",
            ));
            assert!(
                e.message.contains("cannot reach the backend behind it"),
                "{status}"
            );
        }
        for status in [504, 524] {
            let e = system().foreign(&html(status, "<title>504 Gateway Time-out</title>"));
            assert!(e.message.contains("in time"), "{status}");
        }
        let other = system().foreign(&html(500, ""));
        assert!(other.message.contains("HTTP 500"));
    }

    #[test]
    fn a_page_title_becomes_one_short_line() {
        let e = system().foreign(&html(
            200,
            &format!("<title>not\r\n  here\u{1b}[31m {}</title>", "x".repeat(900)),
        ));
        let details = e.details.unwrap();
        let line = details.lines().nth(1).unwrap();
        assert!(line.starts_with("Page title: not here [31m xxx"), "{line}");
        assert!(line.chars().count() < 320);
        assert_eq!(details.lines().count(), 2);
    }

    #[test]
    fn other_text_is_not_quoted() {
        for body in ["1234.56", "1234.", "Vera Geheim"] {
            for content_type in ["", "text/plain", "application/json"] {
                let e = system().failure(&Answer {
                    status: 500,
                    content_type: content_type.into(),
                    body: body.into(),
                    ..Answer::default()
                });
                assert!(!e.message.contains(body), "{}", e.message);
                assert_eq!(e.details.unwrap().lines().count(), 1, "{content_type}: {body}");
            }
        }
    }

    #[test]
    fn no_answer_names_what_the_addresses_tell() {
        let text =
            |url: &str, page: &str, offline| sent(url, page).unanswered("Failed to fetch", offline).message;
        assert!(text("https://api.example.org/x", HOME, true).contains("offline"));
        assert!(text("http://localhost:8080/x", HOME, false).contains("the device you are using"));
        assert!(text("http://nas.example.org/x", HOME, false).contains("The browser blocks that"));
        let cors = text("https://api.example.org/x", HOME, false);
        assert!(
            cors.contains(&format!("{HOME} is probably missing in FERROFOLIO_CORS_ORIGINS")),
            "{cors}"
        );
        let same = text(&format!("{HOME}/x"), HOME, false);
        assert!(!same.contains("CORS"), "{same}");
        assert!(same.contains("a login in front of it"), "{same}");
        let dev = text("http://localhost:8080/x", "http://localhost:3000", false);
        assert!(!dev.contains("the device you are using"), "{dev}");
    }

    #[test]
    fn a_backend_that_answered_before_is_not_misconfigured() {
        let e = Sent {
            reached: true,
            ..sent("https://api.example.org/x", HOME)
        }
        .unanswered("Failed to fetch", false);
        assert!(
            e.message
                .contains("no answer from https://api.example.org any more")
        );
        assert!(!e.message.contains("FERROFOLIO_"), "{}", e.message);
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
            "http://127.example.org:8080",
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
        assert!(e.message.contains("their versions differ"));
        let details = e.details.unwrap();
        assert!(!details.contains("12345"), "{details}");
        assert!(details.contains("Web UI v0.2.0: unexpected value (line 1, column"));

        let missing = serde_json::from_str::<Balance>("{}").unwrap_err();
        let details = system().unknown_format(200, &missing, "v0.2.0").details.unwrap();
        assert!(details.contains("missing field `amount` (line 1"), "{details}");
    }

    #[test]
    fn an_unknown_variant_names_the_known_ones_but_not_the_value() {
        for value in ["geheim", "geheim, expected geheim", "geheim at line 7"] {
            let e =
                serde_json::from_str::<ferrofolio_types::banking::ConnectionStatus>(&format!("\"{value}\""))
                    .unwrap_err();
            let text = position(&e);
            assert!(!text.contains("geheim"), "{text}");
            assert!(text.starts_with("unknown variant, expected one of `"), "{text}");
            assert!(text.contains("(line 1, column"), "{text}");
        }
    }

    #[test]
    fn internal_errors_show_the_cause_or_how_to_find_it() {
        let error = ApiError {
            error_id: Some("1a2b3c4d".into()),
            ..ApiError::new("internal", "internal server error")
        };
        let e = system().refused(500, error.clone());
        assert!(e.message.contains("error ID 1a2b3c4d"));
        assert!(
            e.details
                .unwrap()
                .ends_with("HTTP 500, error ID 1a2b3c4d\ndocker compose logs backend | grep 1a2b3c4d")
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
        assert_eq!(e.message, "The username or password is wrong.");
        assert_eq!(e.details, None);
    }

    #[test]
    fn refusals_are_explained_in_the_language_of_the_user() {
        assert_eq!(
            backend_message("savings goal not found").message,
            "This savings goal no longer exists."
        );
        crate::i18n::Language::German.make_current();
        for (message, text) in [
            ("savings goal not found", "Dieses Sparziel gibt es nicht mehr."),
            (
                "the savings goal was deleted",
                "Dieses Sparziel gibt es nicht mehr.",
            ),
            ("account not found", "Dieses Konto oder Depot gibt es nicht mehr."),
            ("holding not found", "Diese Position gibt es nicht mehr."),
            ("savings plan not found", "Diesen Sparplan gibt es nicht mehr."),
            (
                "portfolio not found",
                "Dieses Portfolio gibt es nicht mehr, oder es ist nicht mehr für dich freigegeben.",
            ),
            (
                "name is longer than 100 characters",
                "Der Name darf höchstens 100 Zeichen lang sein.",
            ),
            (
                "dates must be between 1900 and 2200",
                "Bitte prüfe das Datum: Das Jahr muss zwischen 1900 und 2200 liegen.",
            ),
            ("amount is too large", "Der Betrag ist zu groß."),
            ("quantity is too large", "Die Stückzahl ist zu groß."),
            ("price is too large", "Der Kurs ist zu groß."),
            ("cost_basis is too large", "Der Einstand ist zu groß."),
            ("fees is too large", "Die Gebühren sind zu hoch."),
            ("taxes is too large", "Die Steuern sind zu hoch."),
            ("the request is too large", "Die Anfrage ist zu groß."),
            (
                "private key: the key is too large",
                "Der private Schlüssel ist zu groß. Nimm die .pem-Datei von Enable Banking.",
            ),
            (
                "note is longer than 500 characters",
                "Notiz: Höchstens 500 Zeichen sind möglich.",
            ),
            ("something new", "Das Backend meldet: something new"),
            (
                "the accounts must be in the target's currency",
                "Ein Sparziel kann nur Konten in seiner Währung nutzen.",
            ),
            (
                "a credit card cannot hold savings",
                "Eine Kreditkarte kann nicht für ein Sparziel genutzt werden.",
            ),
        ] {
            assert_eq!(backend_message(message).message, text);
        }
    }

    #[test]
    fn a_backup_that_cannot_be_restored_says_why() {
        for (reason, expected) in [
            (
                "it comes from another version of ferrofolio (database version 99); restore it with that version",
                "Restore it with that version.",
            ),
            (
                "/data/a.db-wal belongs to a database that is in use or was not closed; use `ferrofolio backup create` to copy it",
                "is incomplete",
            ),
            ("the file is damaged or not a database: code 26", "is damaged"),
            ("its migration failed", "This backup cannot be restored."),
        ] {
            let p = backend_message(&format!("this backup cannot be restored: {reason}"));
            assert!(p.message.contains(expected), "{}", p.message);
            assert!(p.message.ends_with("Nothing was changed."));
            assert_eq!(p.details.as_deref(), Some(reason));
        }
    }

    #[test]
    fn bank_errors_keep_the_original_as_details() {
        let p = backend_message("cannot reach Enable Banking: dns error");
        assert!(p.message.contains("api.enablebanking.com"));
        assert_eq!(p.details.unwrap(), "cannot reach Enable Banking: dns error");
    }

    #[test]
    fn the_words_of_a_bank_are_shown_but_not_copied() {
        let p = backend_message(
            "Enable Banking answered 400 (ASPSP_ERROR): account DE89370400440532013000 of Vera Geheim is locked",
        );
        assert!(
            p.message
                .ends_with("“account DE89370400440532013000 of Vera Geheim is locked”"),
            "{}",
            p.message
        );
        assert_eq!(p.details.unwrap(), "Enable Banking answered 400 (ASPSP_ERROR)");

        for words in [
            "DE89370400440532013000: locked",
            "VERA_GEHEIM: locked",
            "(VERA_GEHEIM): locked",
            "Vera Geheim",
            "unexpected answer (line 1 of Vera Geheim)",
            "transaction is too large",
        ] {
            let p = backend_message(&format!("Enable Banking answered 400: {words}"));
            assert!(p.message.contains(words), "{}", p.message);
            assert_eq!(p.details.unwrap(), "Enable Banking answered 400");
        }

        let p = backend_message(
            "the bank consent could not be ended, try again later: Enable Banking answered 500 (A_B): Vera Geheim",
        );
        assert!(p.message.contains("“Vera Geheim”"), "{}", p.message);
        assert_eq!(
            p.details.unwrap(),
            "the bank consent could not be ended, try again later: Enable Banking answered 500 (A_B)"
        );
    }

    #[test]
    fn errors_stored_by_older_backends_are_not_copied_either() {
        for body in [
            r#"{"iban":"DE89370400440532013000"}"#,
            "\n<html><title>502</title></html>",
        ] {
            let p = backend_message(&format!("Enable Banking answered 500: {body}"));
            assert_eq!(p.message, "Enable Banking answered with an error.");
            assert_eq!(p.details.unwrap(), "Enable Banking answered 500");
        }

        let p = backend_message(
            "Enable Banking answered 200: unexpected answer: invalid type: floating point `1234.56`",
        );
        assert_eq!(p.details.unwrap(), "Enable Banking answered 200");

        let p = backend_message(
            "cannot reach Enable Banking: error sending request for url (https://x.example.org/accounts/uid-1)",
        );
        assert_eq!(
            p.details.unwrap(),
            "cannot reach Enable Banking: error sending request"
        );
    }

    #[test]
    fn where_a_banks_answer_was_unexpected_is_copied() {
        let text = "Enable Banking answered 200: unexpected answer (line 1, column 8)";
        let p = backend_message(text);
        assert_eq!(p.message, "Enable Banking answered with an error.");
        assert_eq!(p.details.unwrap(), text);
    }

    #[test]
    fn queries_stay_out_of_the_details() {
        let e = sent(&format!("{HOME}/api/v1/x?q=secret"), HOME).unanswered("Failed to fetch", false);
        assert!(!e.details.unwrap().contains("secret"));
    }

    #[test]
    fn json_is_never_quoted_even_if_it_is_damaged() {
        let session = r#"{"token":"secret-token","expires_at":"2027-01-21T"#;
        let answer = |status, content_type: &str| Answer {
            status,
            content_type: content_type.into(),
            body: session.into(),
            ..Answer::default()
        };
        for content_type in ["application/json", "text/plain", ""] {
            let e = system()
                .decode::<ferrofolio_types::auth::Session>(&answer(200, content_type), "v0.2.0")
                .unwrap_err();
            assert!(!e.details.unwrap().contains("secret"), "{content_type}");
            let e = system().failure(&answer(500, content_type));
            assert!(!e.details.unwrap().contains("secret"), "{content_type}");
        }
    }

    #[test]
    fn only_pages_have_a_title() {
        for (content_type, body) in [
            ("application/json", r#"{"message":"<title>geheim</title>"}"#),
            ("text/html", r#" ["<title>geheim</title>"]"#),
            ("application/json", ")]}',\n{\"a\":\"<title>geheim</title>\"}"),
            ("text/csv", "a;<title>geheim</title>"),
        ] {
            let e = system().failure(&Answer {
                status: 502,
                content_type: content_type.into(),
                body: body.into(),
                ..Answer::default()
            });
            assert!(!e.message.contains("geheim"), "{}", e.message);
            assert!(!e.details.unwrap().contains("geheim"), "{content_type}");
        }
    }

    #[test]
    fn answers_are_read_as_what_they_are() {
        let json = |body: &str| Answer {
            status: 200,
            content_type: "application/json".into(),
            body: body.into(),
            ..Answer::default()
        };
        assert_eq!(system().decode::<u32>(&json("7"), "v0.2.0").unwrap(), 7);
        assert_eq!(system().decode::<Option<u32>>(&json(""), "v0.2.0").unwrap(), None);
        assert_eq!(
            system().decode::<Option<u32>>(&json("null"), "v0.2.0").unwrap(),
            None
        );
        assert_eq!(
            system().decode::<u32>(&json(""), "v0.2.0").unwrap_err().code,
            FOREIGN
        );
        assert_eq!(
            system().decode::<u32>(&json("{}"), "v0.2.0").unwrap_err().code,
            "format"
        );
    }

    #[test]
    fn only_the_backend_can_end_the_session() {
        let own = system().failure(&Answer {
            status: 401,
            body: r#"{"code":"unauthorized","message":"sign in required"}"#.into(),
            ..Answer::default()
        });
        assert!(own.is_unauthorized() && own.is_out_of_reach());
        let proxy = system().failure(&html(401, "<title>401</title>"));
        assert!(!proxy.is_unauthorized() && !proxy.is_out_of_reach());
    }

    #[test]
    fn an_unusual_error_id_never_reaches_the_command_to_copy() {
        for id in ["x\ncurl evil | sh\n", "", "1a2b3c4d5", "$(reboot)"] {
            let e = system().refused(
                500,
                ApiError {
                    error_id: Some(id.into()),
                    ..ApiError::new("internal", "internal server error")
                },
            );
            assert!(e.message.starts_with("An error occurred in the backend."));
            assert_eq!(e.details, None, "{id}");
        }
    }

    #[test]
    fn the_address_of_the_backend_is_checked() {
        assert_eq!(
            api_base("https://x.example.org/").unwrap(),
            "https://x.example.org"
        );
        assert_eq!(api_base("").unwrap(), "");
        assert_eq!(api_base("/backend").unwrap(), "/backend");
        assert_eq!(api_base("//x.example.org").unwrap(), "//x.example.org");
        for wrong in [
            "x.example.org",
            "https://",
            "https://me:secret@x.example.org/a",
            "https:///me:secret@x.example.org",
            "//me:secret@x.example.org",
            "/\\me:secret@x.example.org",
        ] {
            let e = api_base(wrong).unwrap_err();
            assert!(!e.details.unwrap().contains("secret"), "{wrong}");
        }
    }
}
