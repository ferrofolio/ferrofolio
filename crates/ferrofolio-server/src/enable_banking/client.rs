//! A small client for the Enable Banking API: every request carries a JWT
//! signed with the user's application key (RS256, `kid` = application id,
//! one hour at most).
//!
//! API reference: <https://enablebanking.com/docs/api/reference/>

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::{Method, StatusCode};
use rsa::PrivateKey;
use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::DecodePrivateKey;
use rsa::sha2::Sha256;
use rsa::signature::{SignatureEncoding, Signer};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::EnableBankingConfig;

/// Most pages of bookings one account read may take.
const MAX_PAGES: usize = 500;

/// Reads an application's private key, PKCS#8 or PKCS#1 PEM.
pub fn signing_key(pem: &str) -> anyhow::Result<SigningKey<Sha256>> {
    if pem.contains("BEGIN CERTIFICATE") {
        anyhow::bail!("this is a certificate, not the private key");
    }
    if pem.contains("ENCRYPTED") {
        anyhow::bail!("the key is encrypted with a passphrase; remove it first");
    }
    let key = PrivateKey::from_pkcs8_pem(pem.trim())
        .or_else(|_| PrivateKey::from_pkcs1_pem(pem.trim()))
        .map_err(|_| anyhow::anyhow!("not an RSA private key in PEM format"))?;
    let key = SigningKey::<Sha256>::new(key);
    key.try_sign(b"ferrofolio")
        .map_err(|_| anyhow::anyhow!("this key cannot sign with RS256"))?;
    Ok(key)
}

/// With the reason (DNS, TLS, timeout), without the address: its path and
/// query name the account.
fn network(e: reqwest::Error) -> EbError {
    EbError::Network(format!("{:#}", anyhow::Error::new(e.without_url())))
}

/// One path segment, percent-encoded.
fn segment(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// JSON in a shape unknown here may hold account data, and pages are not
/// made to be read as text.
fn without_message(status: StatusCode, body: &str) -> String {
    let body = body.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let json = body.starts_with(['{', '[', '"']) || serde_json::from_str::<Value>(body).is_ok();
    if body.is_empty() || json || body.starts_with('<') {
        return status.canonical_reason().unwrap_or("unknown error").to_owned();
    }
    body.chars().take(300).collect()
}

/// The connection to the Enable Banking API, shared by all users; each
/// request is signed for one user's application with [`Banking::client`].
pub struct Banking {
    http: reqwest::Client,
    base: String,
}

impl Banking {
    pub fn new(config: &EnableBankingConfig) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("ferrofolio/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            http,
            base: config.api_url.clone(),
        })
    }

    /// A client for one application.
    pub fn client(&self, app_id: &str, private_key: &str) -> anyhow::Result<Client> {
        Ok(Client {
            http: self.http.clone(),
            base: self.base.clone(),
            app_id: app_id.to_owned(),
            key: signing_key(private_key)?,
        })
    }
}

/// Errors from Enable Banking or the bank behind it.
#[derive(Debug, thiserror::Error)]
pub enum EbError {
    /// The bank allows no more reads for now (`ASPSP_RATE_LIMIT_EXCEEDED`).
    #[error("the bank's rate limit is reached; try again later")]
    RateLimited,
    #[error("cannot sign the request: {0}")]
    Signing(String),
    /// The consent is no longer valid; the user has to authorize again.
    #[error("the bank connection has expired or was revoked")]
    Expired,
    #[error("Enable Banking answered {status}{}: {message}", .code.as_ref().map(|c| format!(" ({c})")).unwrap_or_default())]
    Api {
        status: u16,
        /// Enable Banking's error code, if it sent one.
        code: Option<String>,
        message: String,
    },
    /// Only the place: serde quotes the value there, which may be an amount
    /// or a name.
    #[error("Enable Banking answered {status}: unexpected answer (line {line}, column {column})")]
    Unexpected { status: u16, line: usize, column: usize },
    #[error("cannot reach Enable Banking: {0}")]
    Network(String),
    #[error("the bank sent more than {MAX_PAGES} pages of bookings; nothing was saved")]
    TooManyPages,
}

impl EbError {
    /// Without the message, in which banks name accounts and people.
    pub fn for_log(&self) -> String {
        match self {
            Self::Api { status, code, .. } => {
                let code = code.as_deref().unwrap_or("no code");
                format!("Enable Banking answered {status} ({code})")
            }
            other => other.to_string(),
        }
    }

    /// Whether asking again later would get the same answer.
    pub fn is_refusal(&self) -> bool {
        let Self::Api { status, code, .. } = self else {
            return false;
        };
        let timeout = *status == 408 || code.as_deref() == Some("ASPSP_TIMEOUT");
        (400..500).contains(status) && !timeout
    }
}

fn refused(status: u16, code: &str, message: String) -> EbError {
    let (code, message) = match code {
        "" => (None, message),
        code if is_error_code(code) => (Some(code.to_owned()), message),
        text => (None, format!("{text}: {message}")),
    };
    EbError::Api {
        status,
        code,
        message,
    }
}

/// Whether this is a code like `ASPSP_ERROR` and not a text or an IBAN.
fn is_error_code(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
}

/// Who is at the keyboard, for reads the user started themselves: banks
/// do not count those against the background limit. Header names are the
/// `Psu-…` ones Enable Banking takes, in lower case.
#[derive(Debug, Clone, Default)]
pub struct Psu {
    pub headers: Vec<(&'static str, String)>,
}

impl Psu {
    fn get(&self, name: &str) -> Option<&(&'static str, String)> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name))
    }

    /// The headers for a bank that needs `required` (unknown: IP and user
    /// agent). A bank takes all of them or none, so a set with one missing
    /// is not sent at all and the read counts as a background one.
    pub fn for_bank(&self, required: Option<&[String]>) -> Option<Psu> {
        let default = ["psu-ip-address".to_owned(), "psu-user-agent".to_owned()];
        let required = match required {
            Some(r) if !r.is_empty() => r,
            _ => &default[..],
        };
        let headers = required
            .iter()
            .map(|name| self.get(name).cloned())
            .collect::<Option<Vec<_>>>()?;
        Some(Psu { headers })
    }
}

pub struct Client {
    http: reqwest::Client,
    base: String,
    app_id: String,
    key: SigningKey<Sha256>,
}

impl Client {
    /// A fresh JWT for one request.
    fn jwt(&self) -> Result<String, EbError> {
        let now = chrono::Utc::now().timestamp();
        let header = json!({ "typ": "JWT", "alg": "RS256", "kid": self.app_id });
        let claims = json!({
            "iss": "enablebanking.com",
            "aud": "api.enablebanking.com",
            "iat": now,
            "exp": now + 3600,
        });
        let input = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header.to_string()),
            URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        let signature = self
            .key
            .try_sign(input.as_bytes())
            .map_err(|e| EbError::Signing(e.to_string()))?;
        Ok(format!(
            "{input}.{}",
            URL_SAFE_NO_PAD.encode(signature.to_bytes())
        ))
    }

    async fn send<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
        psu: Option<&Psu>,
    ) -> Result<T, EbError> {
        let mut req = self
            .http
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(self.jwt()?)
            .query(query);
        for (name, value) in psu.map(|p| p.headers.as_slice()).unwrap_or_default() {
            req = req.header(*name, value);
        }
        if let Some(body) = body {
            req = req.json(&body);
        }
        let res = req.send().await.map_err(network)?;
        let status = res.status();
        let text = res.text().await.map_err(network)?;
        if status.is_success() {
            let text = if text.trim().is_empty() { "null" } else { &text };
            return serde_json::from_str(text).map_err(|e| EbError::Unexpected {
                status: status.as_u16(),
                line: e.line(),
                column: e.column(),
            });
        }
        let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let code = body["error"]
            .as_str()
            .or(body["code"].as_str())
            .unwrap_or_default();
        let message = body["message"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| without_message(status, &text));
        if status == StatusCode::TOO_MANY_REQUESTS || code.contains("RATE_LIMIT") {
            return Err(EbError::RateLimited);
        }
        if code.contains("EXPIRED")
            || code.contains("CLOSED")
            || code.contains("REVOKED")
            || code == "SESSION_DOES_NOT_EXIST"
        {
            return Err(EbError::Expired);
        }
        Err(refused(status.as_u16(), code, message))
    }

    /// The application the id and key belong to.
    pub async fn application(&self) -> Result<Application, EbError> {
        self.send(Method::GET, "/application", &[], None, None).await
    }

    /// Banks of a country.
    pub async fn aspsps(&self, country: &str) -> Result<Vec<Aspsp>, EbError> {
        #[derive(Deserialize)]
        struct Res {
            aspsps: Vec<Aspsp>,
        }
        let res: Res = self
            .send(
                Method::GET,
                "/aspsps",
                &[("country", country.to_owned())],
                None,
                None,
            )
            .await?;
        Ok(res.aspsps)
    }

    /// Starts the bank login; returns the URL to send the user to.
    pub async fn start_auth(
        &self,
        bank: &str,
        country: &str,
        valid_until: chrono::DateTime<chrono::Utc>,
        state: &str,
        redirect_url: &str,
        psu: Option<&Psu>,
    ) -> Result<String, EbError> {
        #[derive(Deserialize)]
        struct Res {
            url: String,
        }
        let body = json!({
            "access": { "valid_until": valid_until.to_rfc3339_opts(chrono::SecondsFormat::Secs, true) },
            "aspsp": { "name": bank, "country": country },
            "state": state,
            "redirect_url": redirect_url,
            "psu_type": "personal",
        });
        let res: Res = self.send(Method::POST, "/auth", &[], Some(body), psu).await?;
        Ok(res.url)
    }

    /// Turns the code from the bank's redirect into a session.
    pub async fn create_session(&self, code: &str) -> Result<Session, EbError> {
        self.send(
            Method::POST,
            "/sessions",
            &[],
            Some(json!({ "code": code })),
            None,
        )
        .await
    }

    /// Ends a session at the bank (revokes the consent).
    pub async fn delete_session(&self, session_id: &str) -> Result<(), EbError> {
        let _: Value = self
            .send(
                Method::DELETE,
                &format!("/sessions/{}", segment(session_id)),
                &[],
                None,
                None,
            )
            .await?;
        Ok(())
    }

    pub async fn balances(&self, account: &str, psu: Option<&Psu>) -> Result<Vec<EbBalance>, EbError> {
        #[derive(Deserialize)]
        struct Res {
            #[serde(default)]
            balances: Vec<EbBalance>,
        }
        let res: Res = self
            .send(
                Method::GET,
                &format!("/accounts/{}/balances", segment(account)),
                &[],
                None,
                psu,
            )
            .await?;
        Ok(res.balances)
    }

    /// All transactions from `date_from` on; without it, everything the bank
    /// has.
    pub async fn transactions(
        &self,
        account: &str,
        date_from: Option<chrono::NaiveDate>,
        psu: Option<&Psu>,
    ) -> Result<Vec<EbTransaction>, EbError> {
        let path = format!("/accounts/{}/transactions", segment(account));
        let range = match date_from {
            Some(d) => ("date_from", d.format("%Y-%m-%d").to_string()),
            None => ("strategy", "longest".to_owned()),
        };
        let mut query = vec![range];
        let mut all = Vec::new();
        for _ in 0..MAX_PAGES {
            let page: TransactionPage = self.send(Method::GET, &path, &query, None, psu).await?;
            all.extend(page.transactions);
            // Pages may be empty and still continue.
            let Some(key) = page.continuation_key.filter(|k| !k.is_empty()) else {
                return Ok(all);
            };
            query.truncate(1);
            query.push(("continuation_key", key));
        }
        Err(EbError::TooManyPages)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Application {
    #[serde(default)]
    pub name: Option<String>,
    /// `PRODUCTION` or `SANDBOX`.
    #[serde(default)]
    pub environment: Option<String>,
    #[serde(default)]
    pub redirect_urls: Vec<String>,
    #[serde(default)]
    pub active: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Aspsp {
    pub name: String,
    pub country: String,
    #[serde(default)]
    pub logo: Option<String>,
    /// Longest consent the bank grants, in seconds.
    #[serde(default)]
    pub maximum_consent_validity: Option<i64>,
    /// `Psu-…` headers the bank wants on reads the user is present for.
    #[serde(default)]
    pub required_psu_headers: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Session {
    pub session_id: String,
    #[serde(default)]
    pub accounts: Vec<EbAccount>,
    #[serde(default)]
    pub access: Option<Access>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Access {
    pub valid_until: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EbAccount {
    /// Missing for accounts the bank does not make available (closed,
    /// blocked).
    #[serde(default)]
    pub uid: Option<String>,
    #[serde(default)]
    pub account_id: Option<AccountId>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub details: Option<String>,
    #[serde(default)]
    pub product: Option<String>,
    #[serde(default)]
    pub currency: Option<String>,
    /// ISO 20022 code: CACC (current), SVGS (savings), CARD, ...
    #[serde(default)]
    pub cash_account_type: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AccountId {
    #[serde(default)]
    pub iban: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Amount {
    pub currency: String,
    pub amount: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EbBalance {
    pub balance_amount: Amount,
    /// CLBD (booked, end of day), ITBD/ITAV (interim), XPCD, CLAV, ...
    #[serde(default)]
    pub balance_type: Option<String>,
    #[serde(default)]
    pub reference_date: Option<chrono::NaiveDate>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TransactionPage {
    #[serde(default)]
    pub transactions: Vec<EbTransaction>,
    #[serde(default)]
    pub continuation_key: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Party {
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BankTransactionCode {
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub sub_code: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EbTransaction {
    #[serde(default)]
    pub entry_reference: Option<String>,
    #[serde(default)]
    pub transaction_id: Option<String>,
    pub transaction_amount: Amount,
    /// CRDT (money in) or DBIT (money out).
    pub credit_debit_indicator: String,
    /// BOOK, PDNG, ...
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub booking_date: Option<chrono::NaiveDate>,
    #[serde(default)]
    pub value_date: Option<chrono::NaiveDate>,
    #[serde(default)]
    pub transaction_date: Option<chrono::NaiveDate>,
    #[serde(default)]
    pub creditor: Option<Party>,
    #[serde(default)]
    pub debtor: Option<Party>,
    #[serde(default)]
    pub remittance_information: Option<Vec<String>>,
    #[serde(default)]
    pub bank_transaction_code: Option<BankTransactionCode>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsa::pkcs1::EncodeRsaPrivateKey;
    use rsa::pkcs8::EncodePrivateKey;

    #[tokio::test]
    async fn network_errors_name_the_reason_but_not_the_account() {
        let e = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get("http://127.0.0.1:1/accounts/uid-1/transactions?continuation_key=k-1")
            .send()
            .await
            .unwrap_err();
        let text = network(e).to_string();
        assert!(text.starts_with("cannot reach Enable Banking: "), "{text}");
        assert!(text.contains("refused"), "{text}");
        assert!(!text.contains("uid-1") && !text.contains("k-1"), "{text}");
    }

    #[test]
    fn the_log_gets_the_banks_code_but_not_its_message() {
        for (code, logged) in [
            ("ASPSP_ERROR", "Enable Banking answered 400 (ASPSP_ERROR)"),
            ("DE89370400440532013000", "Enable Banking answered 400 (no code)"),
            ("Vera Geheim", "Enable Banking answered 400 (no code)"),
            ("", "Enable Banking answered 400 (no code)"),
        ] {
            let error = refused(400, code, "DE02120300000000202051 is locked".into());
            assert!(error.to_string().contains("DE02120300000000202051"));
            assert_eq!(error.for_log(), logged);
        }
    }

    #[test]
    fn only_a_code_from_enable_banking_is_set_apart() {
        let text = |code: &str, message: &str| refused(400, code, message.to_owned()).to_string();
        assert_eq!(
            text("ASPSP_ERROR", "not today"),
            "Enable Banking answered 400 (ASPSP_ERROR): not today"
        );
        assert_eq!(
            text("", "VERA_GEHEIM: locked"),
            "Enable Banking answered 400: VERA_GEHEIM: locked"
        );
        for code in ["Vera Geheim", "DE89370400440532013000"] {
            assert_eq!(
                text(code, "locked"),
                format!("Enable Banking answered 400: {code}: locked")
            );
        }
    }

    #[test]
    fn reads_a_key_in_either_pem_format() {
        let key = PrivateKey::new(&mut rand::rng(), 2048).unwrap();
        let pkcs8 = key.to_pkcs8_pem(rsa::pkcs8::LineEnding::LF).unwrap();
        let pkcs1 = key.to_pkcs1_pem(rsa::pkcs8::LineEnding::LF).unwrap();
        assert!(pkcs1.starts_with("-----BEGIN RSA PRIVATE KEY-----"));
        let expected = SigningKey::<Sha256>::new(key).sign(b"message");
        for pem in [pkcs8, pkcs1] {
            assert_eq!(signing_key(&pem).unwrap().sign(b"message"), expected);
        }
    }

    #[test]
    fn signs_a_jwt_with_the_app_id_as_kid() {
        let key = PrivateKey::new(&mut rand::rng(), 2048).unwrap();
        let pem = key.to_pkcs8_pem(rsa::pkcs8::LineEnding::LF).unwrap();
        let config = EnableBankingConfig {
            api_url: "http://localhost".into(),
            sync_interval: None,
        };
        let client = Banking::new(&config).unwrap().client("app-123", &pem).unwrap();
        let jwt = client.jwt().unwrap();
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        let header: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
        assert_eq!(header["kid"], "app-123");
        assert_eq!(header["alg"], "RS256");
        let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["aud"], "api.enablebanking.com");
        assert_eq!(
            claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap(),
            3600
        );
        use rsa::signature::Verifier;
        let verifying = rsa::pkcs1v15::VerifyingKey::<Sha256>::new(key.to_public_key());
        let signature =
            rsa::pkcs1v15::Signature::try_from(URL_SAFE_NO_PAD.decode(parts[2]).unwrap().as_slice()).unwrap();
        verifying
            .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &signature)
            .unwrap();
    }

    #[test]
    fn only_plain_text_stands_in_for_a_missing_message() {
        let status = StatusCode::BAD_GATEWAY;
        for body in [
            "",
            r#"{"iban":"DE89370400440532013000"}"#,
            r#"[{"iban":"DE89370400440532013000"#,
            r#""DE89370400440532013000""#,
            "\n<html><title>502</title></html>",
            "1234.56",
            "-7",
            "true",
            "null",
            "\u{feff}{\"iban\":\"DE89370400440532013000\"}",
            " \u{feff} 1234.56\n",
        ] {
            assert_eq!(without_message(status, body), "Bad Gateway", "{body}");
        }
        assert_eq!(
            without_message(status, " upstream connect error\n"),
            "upstream connect error"
        );
    }

    #[test]
    fn psu_headers_go_out_complete_or_not_at_all() {
        let psu = Psu {
            headers: vec![
                ("psu-ip-address", "203.0.113.7".into()),
                ("psu-user-agent", "Firefox".into()),
            ],
        };
        assert_eq!(psu.for_bank(None).unwrap().headers.len(), 2);
        let accept = ["Psu-User-Agent".to_owned()];
        assert_eq!(
            psu.for_bank(Some(&accept)).unwrap().headers,
            vec![("psu-user-agent", "Firefox".to_owned())]
        );
        let referer = ["Psu-Ip-Address".to_owned(), "Psu-Referer".to_owned()];
        assert!(psu.for_bank(Some(&referer)).is_none());
        let without_ip = Psu {
            headers: vec![("psu-user-agent", "Firefox".into())],
        };
        assert!(without_ip.for_bank(None).is_none());
    }

    #[test]
    fn refuses_certificates_and_encrypted_keys() {
        let cert = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";
        assert!(signing_key(cert).unwrap_err().to_string().contains("certificate"));
        let enc = "-----BEGIN ENCRYPTED PRIVATE KEY-----\nMIIB\n-----END ENCRYPTED PRIVATE KEY-----\n";
        assert!(signing_key(enc).unwrap_err().to_string().contains("passphrase"));
        assert!(signing_key("nonsense").is_err());
    }
}
