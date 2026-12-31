//! Server configuration, read only from `FERROFOLIO_*` environment variables
//! so that everything an admin must set fits into `docker-compose.yml`.
//!
//! Any variable can instead be given as `<NAME>_FILE` pointing at a file
//! (Docker secrets); the file's content, trimmed, is used as the value.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use ferrofolio_types::{EncryptionMode, SignupMode};
use serde::Serialize;

const PREFIX: &str = "FERROFOLIO_";

#[derive(Debug, Clone, Serialize)]
pub struct Config {
    pub listen: SocketAddr,
    pub data_dir: PathBuf,
    /// Explicit `FERROFOLIO_DATABASE_URL`; without it the database is
    /// `ferrofolio.db` inside `data_dir`.
    pub database_url: Option<String>,
    pub public_url: Option<String>,
    pub cors_origins: Vec<String>,
    pub log: String,
    pub log_json: bool,

    pub signup: SignupMode,
    pub auth_password: bool,
    pub auth_passkeys: bool,
    pub oidc: Option<OidcConfig>,
    /// Usernames that always get the admin role.
    pub admin_users: Vec<String>,
    pub admin_dashboard: bool,
    /// Sessions end after this long without use.
    #[serde(with = "duration_secs")]
    pub session_ttl: Duration,

    pub encryption: EncryptionMode,
    #[serde(with = "duration_secs")]
    pub encryption_idle_lock: Duration,
    pub master_key: Option<Secret>,

    pub quotes: QuotesConfig,

    /// Bank sync through Enable Banking; `None` when not configured.
    pub enable_banking: EnableBankingConfig,

    pub backup: BackupConfig,

    /// Public demo: seeds a sample portfolio, shows the demo login on the
    /// login screen and turns off sign-up and password changes.
    pub demo: bool,
    /// How often the demo data is reset; `None` keeps it until restart.
    #[serde(with = "duration_secs_opt")]
    pub demo_reset: Option<Duration>,

    /// Look up the latest release on GitHub twice a day.
    pub update_check: bool,
    pub update_check_url: String,
}

/// Price histories never go back further than this many days.
pub const MAX_HISTORY_DAYS: u32 = 3660;

/// Market data: which providers, how often, where.
#[derive(Debug, Clone, Serialize)]
pub struct QuotesConfig {
    /// Provider ids in the order they are tried; empty turns market data off.
    pub providers: Vec<String>,
    /// Background refresh; `None` turns it off.
    #[serde(with = "duration_secs_opt")]
    pub interval: Option<Duration>,
    /// Days of daily closes fetched for each instrument, more when its first
    /// trade is longer ago; 0 fetches none.
    pub history_days: u32,
    /// Convert foreign-currency prices with ECB reference rates.
    pub fx_rates: bool,
    pub boerse_frankfurt_url: String,
    pub yahoo_url: String,
    pub ecb_url: String,
}

/// Bank sync through Enable Banking. Each user brings their own Enable
/// Banking application, so only the API and the schedule are configured
/// here.
#[derive(Debug, Clone, Serialize)]
pub struct EnableBankingConfig {
    pub api_url: String,
    /// Background sync of all connections; `None` turns it off. Banks
    /// often allow only four background reads a day.
    #[serde(with = "duration_secs_opt")]
    pub sync_interval: Option<Duration>,
}

/// Backups of the database into `backups` inside the data directory.
#[derive(Debug, Clone, Serialize)]
pub struct BackupConfig {
    /// `None` turns the schedule off, but not the backup before a migration.
    #[serde(with = "duration_secs_opt")]
    pub interval: Option<Duration>,
    /// How many scheduled backups are kept, and how many from before
    /// migrations (at least two).
    pub keep: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct OidcConfig {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: Option<Secret>,
    pub display_name: String,
    /// Members of this group (from the `groups` claim) become admins.
    pub admin_group: Option<String>,
    /// Scopes requested in addition to `openid`.
    pub scopes: Vec<String>,
}

/// A value that must never appear in logs or API responses.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: String) -> Self {
        Self(value)
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

impl Serialize for Secret {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str("<redacted>")
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("{var}: {message}")]
    Invalid { var: String, message: String },
    #[error("cannot read {var} from {path}: {message}")]
    File {
        var: String,
        path: String,
        message: String,
    },
}

fn invalid(name: &str, message: impl Into<String>) -> ConfigError {
    ConfigError::Invalid {
        var: format!("{PREFIX}{name}"),
        message: message.into(),
    }
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Builds the config from any key lookup; tests pass a map.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let env = Env { lookup: &lookup };

        let data_dir = PathBuf::from(env.string("DATA_DIR")?.unwrap_or_else(|| "/data".into()));
        let database_url = env.string("DATABASE_URL")?;
        if database_url
            .as_deref()
            .is_some_and(|url| !url.starts_with("sqlite:"))
        {
            return Err(invalid(
                "DATABASE_URL",
                "only sqlite:// is supported so far (Postgres follows)",
            ));
        }

        let oidc = match env.string("OIDC_ISSUER")? {
            None => None,
            Some(issuer) => Some(OidcConfig {
                scopes: match env.list("OIDC_SCOPES")? {
                    scopes if !scopes.is_empty() => scopes,
                    _ if env.string("OIDC_ADMIN_GROUP")?.is_some() => {
                        vec!["openid".into(), "profile".into(), "email".into(), "groups".into()]
                    }
                    _ => vec!["openid".into(), "profile".into(), "email".into()],
                },
                issuer,
                client_id: env.string("OIDC_CLIENT_ID")?.ok_or_else(|| {
                    invalid("OIDC_CLIENT_ID", "required when FERROFOLIO_OIDC_ISSUER is set")
                })?,
                client_secret: env.string("OIDC_CLIENT_SECRET")?.map(Secret),
                display_name: env
                    .string("OIDC_DISPLAY_NAME")?
                    .unwrap_or_else(|| "Single sign-on".into()),
                admin_group: env.string("OIDC_ADMIN_GROUP")?,
            }),
        };

        let demo = env.bool("DEMO", false)?;
        let demo_reset = match env.string("DEMO_RESET")? {
            None => Some(Duration::from_secs(3600)),
            Some(s) if matches!(s.to_ascii_lowercase().as_str(), "off" | "0") => None,
            Some(s) => {
                let d = parse_duration(&s).ok_or_else(|| {
                    invalid("DEMO_RESET", format!("expected e.g. 1h, 30m or off, got {s:?}"))
                })?;
                if d < Duration::from_secs(5 * 60) {
                    return Err(invalid("DEMO_RESET", "must be at least 5m"));
                }
                Some(d)
            }
        };

        let mut config = Config {
            listen: env.parse("LISTEN", "0.0.0.0:8080".parse().expect("valid default"))?,
            data_dir,
            database_url,
            public_url: env
                .string("PUBLIC_URL")?
                .map(|u| u.trim_end_matches('/').to_owned()),
            cors_origins: env.list("CORS_ORIGINS")?,
            log: env.string("LOG")?.unwrap_or_else(|| "info".into()),
            log_json: match env.string("LOG_FORMAT")?.as_deref() {
                None | Some("text") => false,
                Some("json") => true,
                Some(other) => {
                    return Err(invalid(
                        "LOG_FORMAT",
                        format!("expected text or json, got {other:?}"),
                    ));
                }
            },
            signup: env.choice(
                "SIGNUP",
                SignupMode::Invite,
                &[
                    ("open", SignupMode::Open),
                    ("invite", SignupMode::Invite),
                    ("oidc_only", SignupMode::OidcOnly),
                    ("closed", SignupMode::Closed),
                ],
            )?,
            auth_password: env.bool("AUTH_PASSWORD", true)?,
            auth_passkeys: env.bool("AUTH_PASSKEYS", true)?,
            oidc,
            admin_users: env.list("ADMIN_USERS")?,
            admin_dashboard: env.bool("ADMIN_DASHBOARD", false)?,
            session_ttl: match env.string("SESSION_TTL")? {
                None => Duration::from_secs(30 * 86_400),
                Some(s) => {
                    let d = parse_duration(&s).ok_or_else(|| {
                        invalid("SESSION_TTL", format!("expected e.g. 30d, 12h or 90m, got {s:?}"))
                    })?;
                    if d < Duration::from_secs(60) || d > Duration::from_secs(3650 * 86_400) {
                        return Err(invalid("SESSION_TTL", "must be between 1m and 3650d"));
                    }
                    d
                }
            },
            encryption: env.choice(
                "ENCRYPTION_MODE",
                EncryptionMode::Off,
                &[
                    ("off", EncryptionMode::Off),
                    ("at_rest", EncryptionMode::AtRest),
                    ("user_keys", EncryptionMode::UserKeys),
                ],
            )?,
            encryption_idle_lock: match env.string("ENCRYPTION_IDLE_LOCK")? {
                None => Duration::from_secs(30 * 60),
                Some(s) => parse_duration(&s).ok_or_else(|| {
                    invalid(
                        "ENCRYPTION_IDLE_LOCK",
                        format!("expected e.g. 30m, 1h or 900s, got {s:?}"),
                    )
                })?,
            },
            master_key: env.string("MASTER_KEY")?.map(Secret),
            quotes: quotes_config(&env)?,
            enable_banking: enable_banking_config(&env)?,
            backup: backup_config(&env)?,
            demo,
            demo_reset,
            update_check: env.bool("UPDATE_CHECK", true)?,
            update_check_url: env
                .string("UPDATE_CHECK_URL")?
                .unwrap_or_else(|| crate::update::GITHUB_LATEST_RELEASE.into()),
        };
        if config.demo {
            config.enable_demo();
        }
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if !self.auth_password && !self.auth_passkeys && self.oidc.is_none() {
            return Err(invalid(
                "AUTH_PASSWORD",
                "all login methods are disabled; enable passwords, passkeys or OIDC",
            ));
        }
        if self.oidc.is_some() && self.public_url.is_none() {
            return Err(invalid(
                "PUBLIC_URL",
                "required for single sign-on (the OIDC redirect URI is built from it)",
            ));
        }
        if let Some(url) = &self.public_url
            && !(url.starts_with("https://") || url.starts_with("http://"))
        {
            return Err(invalid("PUBLIC_URL", "must start with https:// or http://"));
        }
        if self.signup == SignupMode::OidcOnly && self.oidc.is_none() {
            return Err(invalid("SIGNUP", "oidc_only needs FERROFOLIO_OIDC_ISSUER"));
        }
        if self.encryption != EncryptionMode::Off {
            match &self.master_key {
                None => return Err(invalid("MASTER_KEY", "required when encryption is enabled")),
                Some(k) if k.expose().len() < 32 => {
                    return Err(invalid("MASTER_KEY", "must be at least 32 characters"));
                }
                Some(_) => {}
            }
            // Refuse instead of reporting protection that is not there yet.
            return Err(invalid(
                "ENCRYPTION_MODE",
                "at_rest and user_keys are not implemented yet; use off for now",
            ));
        }
        if self.auth_passkeys && self.public_url.is_none() {
            tracing::warn!(
                "FERROFOLIO_PUBLIC_URL is not set, so passkeys are disabled (it is the relying party origin)"
            );
        }
        Ok(())
    }

    /// Demo mode: visitors share the seeded account and must not lock others
    /// out or create accounts of their own.
    pub fn enable_demo(&mut self) {
        self.demo = true;
        self.signup = SignupMode::Closed;
        self.auth_password = true;
        self.admin_dashboard = false;
        self.update_check = false;
        self.backup.interval = None;
    }

    /// Whether `FERROFOLIO_ADMIN_USERS` names this user.
    pub fn is_admin_user(&self, username: &str) -> bool {
        self.admin_users.iter().any(|u| u.eq_ignore_ascii_case(username))
    }

    /// Cookies get the `Secure` flag when the public URL is https.
    pub fn secure_cookies(&self) -> bool {
        self.public_url
            .as_deref()
            .is_some_and(|u| u.starts_with("https://"))
    }

    /// The config as it is safe to print.
    pub fn redacted(&self) -> &Self {
        // Secrets serialise as "<redacted>", so the config itself is safe.
        self
    }
}

fn quotes_config(env: &Env) -> Result<QuotesConfig, ConfigError> {
    let providers = match env.string("QUOTES_PROVIDERS")? {
        None => ferrofolio_quotes::providers::KNOWN
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
        Some(s) if matches!(s.to_ascii_lowercase().as_str(), "off" | "none") => Vec::new(),
        Some(_) => env.list("QUOTES_PROVIDERS")?,
    };
    for p in &providers {
        if !ferrofolio_quotes::providers::KNOWN.contains(&p.as_str()) {
            return Err(invalid(
                "QUOTES_PROVIDERS",
                format!(
                    "unknown provider {p:?}; known: {}",
                    ferrofolio_quotes::providers::KNOWN.join(", ")
                ),
            ));
        }
    }
    let interval = match env.string("QUOTES_INTERVAL")? {
        None => Some(Duration::from_secs(4 * 3600)),
        Some(s) if matches!(s.to_ascii_lowercase().as_str(), "off" | "0") => None,
        Some(s) => {
            let d = parse_duration(&s).ok_or_else(|| {
                invalid(
                    "QUOTES_INTERVAL",
                    format!("expected e.g. 4h, 30m or off, got {s:?}"),
                )
            })?;
            if d < Duration::from_secs(15 * 60) {
                return Err(invalid("QUOTES_INTERVAL", "must be at least 15m"));
            }
            Some(d)
        }
    };
    let history_days: u32 = env.parse("QUOTES_HISTORY_DAYS", 365)?;
    if history_days > MAX_HISTORY_DAYS {
        return Err(invalid("QUOTES_HISTORY_DAYS", "at most 3660 (ten years)"));
    }
    let urls = ferrofolio_quotes::providers::Urls::default();
    Ok(QuotesConfig {
        providers,
        interval,
        history_days,
        fx_rates: env.choice("FX_RATES", true, &[("ecb", true), ("off", false)])?,
        boerse_frankfurt_url: env
            .string("QUOTES_BOERSE_FRANKFURT_URL")?
            .unwrap_or(urls.boerse_frankfurt),
        yahoo_url: env.string("QUOTES_YAHOO_URL")?.unwrap_or(urls.yahoo),
        ecb_url: env
            .string("FX_ECB_URL")?
            .unwrap_or_else(|| ferrofolio_quotes::fx::DEFAULT_URL.into()),
    })
}

fn enable_banking_config(env: &Env) -> Result<EnableBankingConfig, ConfigError> {
    let sync_interval = match env.string("ENABLE_BANKING_SYNC")? {
        None => Some(Duration::from_secs(6 * 3600)),
        Some(s) if matches!(s.to_ascii_lowercase().as_str(), "off" | "0") => None,
        Some(s) => {
            let d = parse_duration(&s).ok_or_else(|| {
                invalid(
                    "ENABLE_BANKING_SYNC",
                    format!("expected e.g. 6h or off, got {s:?}"),
                )
            })?;
            if d < Duration::from_secs(3600) {
                return Err(invalid("ENABLE_BANKING_SYNC", "must be at least 1h"));
            }
            Some(d)
        }
    };
    let api_url = env
        .string("ENABLE_BANKING_URL")?
        .unwrap_or_else(|| "https://api.enablebanking.com".into())
        .trim_end_matches('/')
        .to_owned();
    // Requests carry the application's JWT and bank data: plain HTTP only
    // to a local mock.
    let secure = url::Url::parse(&api_url).is_ok_and(|u| match u.scheme() {
        "https" => true,
        "http" => match u.host() {
            Some(url::Host::Domain(d)) => d == "localhost",
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        },
        _ => false,
    });
    if !secure {
        return Err(invalid(
            "ENABLE_BANKING_URL",
            "must be an https URL (http only for localhost)",
        ));
    }
    Ok(EnableBankingConfig {
        api_url,
        sync_interval,
    })
}

fn backup_config(env: &Env) -> Result<BackupConfig, ConfigError> {
    let interval = match env.string("BACKUP_INTERVAL")? {
        None => Some(Duration::from_secs(86_400)),
        Some(s) if matches!(s.to_ascii_lowercase().as_str(), "off" | "0") => None,
        Some(s) => {
            let d = parse_duration(&s).ok_or_else(|| {
                invalid(
                    "BACKUP_INTERVAL",
                    format!("expected e.g. 1d, 12h or off, got {s:?}"),
                )
            })?;
            if d < Duration::from_secs(3600) {
                return Err(invalid("BACKUP_INTERVAL", "must be at least 1h"));
            }
            Some(d)
        }
    };
    let keep = env.parse("BACKUP_KEEP", 7)?;
    if keep == 0 {
        return Err(invalid("BACKUP_KEEP", "must be at least 1"));
    }
    Ok(BackupConfig { interval, keep })
}

struct Env<'a> {
    lookup: &'a dyn Fn(&str) -> Option<String>,
}

impl Env<'_> {
    fn string(&self, name: &str) -> Result<Option<String>, ConfigError> {
        let var = format!("{PREFIX}{name}");
        if let Some(v) = (self.lookup)(&var).filter(|v| !v.trim().is_empty()) {
            return Ok(Some(v.trim().to_owned()));
        }
        let file_var = format!("{var}_FILE");
        match (self.lookup)(&file_var).filter(|v| !v.trim().is_empty()) {
            None => Ok(None),
            Some(path) => std::fs::read_to_string(path.trim())
                .map(|s| Some(s.trim().to_owned()).filter(|s| !s.is_empty()))
                .map_err(|e| ConfigError::File {
                    var: file_var,
                    path,
                    message: e.to_string(),
                }),
        }
    }

    fn bool(&self, name: &str, default: bool) -> Result<bool, ConfigError> {
        match self.string(name)?.map(|s| s.to_ascii_lowercase()) {
            None => Ok(default),
            Some(s) if matches!(s.as_str(), "true" | "1" | "yes" | "on") => Ok(true),
            Some(s) if matches!(s.as_str(), "false" | "0" | "no" | "off") => Ok(false),
            Some(s) => Err(invalid(name, format!("expected true or false, got {s:?}"))),
        }
    }

    fn list(&self, name: &str) -> Result<Vec<String>, ConfigError> {
        Ok(self
            .string(name)?
            .map(|s| {
                s.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default())
    }

    fn parse<T: std::str::FromStr>(&self, name: &str, default: T) -> Result<T, ConfigError>
    where
        T::Err: std::fmt::Display,
    {
        match self.string(name)? {
            None => Ok(default),
            Some(s) => s.parse().map_err(|e| invalid(name, format!("{e} ({s:?})"))),
        }
    }

    fn choice<T: Copy>(&self, name: &str, default: T, options: &[(&str, T)]) -> Result<T, ConfigError> {
        match self.string(name)? {
            None => Ok(default),
            Some(s) => options
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&s))
                .map(|(_, v)| *v)
                .ok_or_else(|| {
                    let names: Vec<_> = options.iter().map(|(k, _)| *k).collect();
                    invalid(name, format!("expected one of {}, got {s:?}", names.join(", ")))
                }),
        }
    }
}

/// Parses `90s`, `30m`, `2h`, `30d` or a plain number of seconds.
fn parse_duration(s: &str) -> Option<Duration> {
    let s = s.trim();
    let (num, unit) = s
        .find(|c: char| !c.is_ascii_digit())
        .map_or((s, ""), |i| s.split_at(i));
    let n: u64 = num.parse().ok()?;
    let secs = match unit {
        "" | "s" => n,
        "m" => n.checked_mul(60)?,
        "h" => n.checked_mul(3600)?,
        "d" => n.checked_mul(86_400)?,
        _ => return None,
    };
    (secs > 0).then(|| Duration::from_secs(secs))
}

mod duration_secs {
    pub fn serialize<S: serde::Serializer>(d: &std::time::Duration, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u64(d.as_secs())
    }
}

mod duration_secs_opt {
    pub fn serialize<S: serde::Serializer>(d: &Option<std::time::Duration>, s: S) -> Result<S::Ok, S::Error> {
        match d {
            Some(d) => s.serialize_some(&d.as_secs()),
            None => s.serialize_none(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn config(vars: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (format!("{PREFIX}{k}"), (*v).to_owned()))
            .collect();
        Config::from_lookup(|k| map.get(k).cloned())
    }

    #[test]
    fn quotes_defaults_and_overrides() {
        let c = config(&[]).unwrap().quotes;
        assert_eq!(c.providers, ["boerse_frankfurt", "yahoo"]);
        assert_eq!(c.interval, Some(Duration::from_secs(4 * 3600)));
        assert!(c.fx_rates);
        let c = config(&[
            ("QUOTES_PROVIDERS", "yahoo"),
            ("QUOTES_INTERVAL", "off"),
            ("FX_RATES", "off"),
        ])
        .unwrap()
        .quotes;
        assert_eq!(c.providers, ["yahoo"]);
        assert_eq!(c.interval, None);
        assert!(!c.fx_rates);
        assert!(
            config(&[("QUOTES_PROVIDERS", "off")])
                .unwrap()
                .quotes
                .providers
                .is_empty()
        );
        assert!(config(&[("QUOTES_PROVIDERS", "bloomberg")]).is_err());
        assert!(config(&[("QUOTES_INTERVAL", "1m")]).is_err());
    }

    #[test]
    fn update_check_is_on_except_in_demos() {
        assert!(config(&[]).unwrap().update_check);
        assert!(!config(&[("UPDATE_CHECK", "false")]).unwrap().update_check);
        assert!(!config(&[("DEMO", "true")]).unwrap().update_check);
    }

    #[test]
    fn backups_are_daily_unless_configured() {
        let c = config(&[]).unwrap().backup;
        assert_eq!((c.interval, c.keep), (Some(Duration::from_secs(86_400)), 7));
        let c = config(&[("BACKUP_INTERVAL", "12h"), ("BACKUP_KEEP", "30")])
            .unwrap()
            .backup;
        assert_eq!((c.interval, c.keep), (Some(Duration::from_secs(43_200)), 30));
        for off in [("BACKUP_INTERVAL", "off"), ("DEMO", "true")] {
            assert_eq!(config(&[off]).unwrap().backup.interval, None);
        }
        assert!(config(&[("BACKUP_INTERVAL", "5m")]).is_err());
        assert!(config(&[("BACKUP_INTERVAL", "daily")]).is_err());
        assert!(config(&[("BACKUP_KEEP", "0")]).is_err());
    }

    #[test]
    fn session_ttl_bounds() {
        assert!(config(&[("SESSION_TTL", "18446744073709551615")]).is_err());
        assert!(config(&[("SESSION_TTL", "10s")]).is_err());
        assert_eq!(
            config(&[("SESSION_TTL", "60s")]).unwrap().session_ttl,
            Duration::from_secs(60)
        );
    }

    #[test]
    fn defaults_are_headless_friendly() {
        let c = config(&[]).unwrap();
        assert_eq!(c.listen.to_string(), "0.0.0.0:8080");
        assert_eq!(c.database_url, None);
        assert_eq!(c.data_dir, PathBuf::from("/data"));
        assert_eq!(c.signup, SignupMode::Invite);
        assert!(c.auth_password && c.auth_passkeys);
        assert!(!c.admin_dashboard);
        assert_eq!(c.encryption, EncryptionMode::Off);
        assert_eq!(c.encryption_idle_lock, Duration::from_secs(1800));
    }

    #[test]
    fn oidc_needs_client_id() {
        let err = config(&[("OIDC_ISSUER", "https://id.example.org")]).unwrap_err();
        assert!(err.to_string().contains("FERROFOLIO_OIDC_CLIENT_ID"));
        let err = config(&[
            ("OIDC_ISSUER", "https://id.example.org"),
            ("OIDC_CLIENT_ID", "ferrofolio"),
        ])
        .unwrap_err();
        assert!(err.to_string().contains("FERROFOLIO_PUBLIC_URL"));
        let c = config(&[
            ("PUBLIC_URL", "https://finanzen.example.org"),
            ("OIDC_ISSUER", "https://id.example.org"),
            ("OIDC_CLIENT_ID", "ferrofolio"),
            ("OIDC_DISPLAY_NAME", "Pocket-ID"),
            ("SIGNUP", "oidc_only"),
        ])
        .unwrap();
        assert_eq!(c.oidc.unwrap().display_name, "Pocket-ID");
    }

    #[test]
    fn encryption_needs_a_strong_master_key() {
        assert!(config(&[("ENCRYPTION_MODE", "user_keys")]).is_err());
        assert!(config(&[("ENCRYPTION_MODE", "user_keys"), ("MASTER_KEY", "short")]).is_err());
        // A valid key still fails until encryption is implemented, so the
        // server never claims protection it does not provide.
        let err = config(&[
            ("ENCRYPTION_MODE", "user_keys"),
            ("MASTER_KEY", "0123456789abcdef0123456789abcdef"),
        ])
        .unwrap_err();
        assert!(err.to_string().contains("not implemented"));
        let c = config(&[("ENCRYPTION_IDLE_LOCK", "45m")]).unwrap();
        assert_eq!(c.encryption_idle_lock, Duration::from_secs(2700));
    }

    #[test]
    fn secrets_can_come_from_files_and_never_print() {
        let dir = std::env::temp_dir().join(format!("ferrofolio-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("master_key");
        std::fs::write(&path, "0123456789abcdef0123456789abcdef\n").unwrap();
        let c = config(&[("MASTER_KEY_FILE", path.to_str().unwrap())]).unwrap();
        assert_eq!(
            c.master_key.as_ref().unwrap().expose(),
            "0123456789abcdef0123456789abcdef"
        );
        let printed = serde_json::to_string(c.redacted()).unwrap();
        assert!(!printed.contains("0123456789abcdef"));
        assert!(printed.contains("<redacted>"));
    }

    #[test]
    fn rejects_bad_values_with_the_variable_name() {
        let err = config(&[("ADMIN_DASHBOARD", "maybe")]).unwrap_err();
        assert!(err.to_string().starts_with("FERROFOLIO_ADMIN_DASHBOARD"));
        assert!(config(&[("AUTH_PASSWORD", "false"), ("AUTH_PASSKEYS", "false")]).is_err());
        assert!(config(&[("DATABASE_URL", "postgres://x")]).is_err());
    }

    #[test]
    fn parses_durations() {
        assert_eq!(parse_duration("90"), Some(Duration::from_secs(90)));
        assert_eq!(parse_duration("2h"), Some(Duration::from_secs(7200)));
        assert_eq!(parse_duration("0m"), None);
        assert_eq!(parse_duration("30d"), Some(Duration::from_secs(2_592_000)));
        assert_eq!(parse_duration("5w"), None);
    }
}
