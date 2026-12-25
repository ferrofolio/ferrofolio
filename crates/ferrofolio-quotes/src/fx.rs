//! Foreign exchange reference rates from the European Central Bank.
//!
//! The ECB publishes rates for about 30 currencies against the euro once per
//! working day around 16:00 CET. They are official and free to use.

use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::Error;

pub const DEFAULT_URL: &str = "https://www.ecb.europa.eu/stats/eurofxref";

/// One rate: 1 EUR = `rate` units of `currency` on `day`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rate {
    pub day: NaiveDate,
    pub currency: String,
    pub rate: Decimal,
}

pub struct Ecb {
    http: reqwest::Client,
    base: String,
}

impl Ecb {
    pub fn new(http: reqwest::Client, base: impl Into<String>) -> Self {
        Self {
            http,
            base: base.into().trim_end_matches('/').to_owned(),
        }
    }

    /// Today's rates, or those of the last 90 days with `history`.
    pub async fn rates(&self, history: bool) -> Result<Vec<Rate>, Error> {
        let file = if history {
            "eurofxref-hist-90d.xml"
        } else {
            "eurofxref-daily.xml"
        };
        let text = self
            .http
            .get(format!("{}/{file}", self.base))
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        let rates = parse(&text);
        if rates.is_empty() {
            return Err(Error::Parse("no rates in ECB file".into()));
        }
        Ok(rates)
    }
}

/// Reads `<Cube time="…">` groups of `<Cube currency="…" rate="…"/>`.
/// The format is small and fixed, so a scan beats an XML dependency.
pub fn parse(xml: &str) -> Vec<Rate> {
    let mut out = Vec::new();
    let mut day = None;
    for tag in xml.split('<').skip(1) {
        let tag = tag.split('>').next().unwrap_or_default();
        if !tag.starts_with("Cube") {
            continue;
        }
        if let Some(t) = attr(tag, "time") {
            day = NaiveDate::parse_from_str(t, "%Y-%m-%d").ok();
        } else if let (Some(d), Some(c), Some(r)) = (day, attr(tag, "currency"), attr(tag, "rate"))
            && let Ok(rate) = r.parse::<Decimal>()
            && c.len() == 3
            && rate > Decimal::ZERO
        {
            out.push(Rate {
                day: d,
                currency: c.to_owned(),
                rate,
            });
        }
    }
    out
}

fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let start = tag.find(&format!("{name}='")).map(|i| (i, '\''));
    let start = start.or_else(|| tag.find(&format!("{name}=\"")).map(|i| (i, '"')))?;
    let rest = &tag[start.0 + name.len() + 2..];
    rest.split(start.1).next()
}

/// Converts `amount` from one currency to another with EUR-based rates.
/// `rate_of` returns units per euro; EUR itself is 1. `None` without a usable
/// rate, or if the result is too large to represent.
pub fn convert(
    amount: Decimal,
    from: &str,
    to: &str,
    rate_of: impl Fn(&str) -> Option<Decimal>,
) -> Option<Decimal> {
    if from == to {
        return Some(amount);
    }
    let per_eur = |c: &str| {
        if c == "EUR" {
            Some(Decimal::ONE)
        } else {
            rate_of(c)
        }
    };
    let (f, t) = (per_eur(from)?, per_eur(to)?);
    amount.checked_div(f)?.checked_mul(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::dec;

    const DAILY: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<gesmes:Envelope xmlns:gesmes="http://www.gesmes.org/xml/2002-08-01" xmlns="http://www.ecb.int/vocabulary/2002-08-01/eurofxref">
	<gesmes:subject>Reference rates</gesmes:subject>
	<Cube>
		<Cube time='2026-12-17'>
			<Cube currency='USD' rate='1.0512'/>
			<Cube currency='GBP' rate='0.8301'/>
			<Cube currency='CHF' rate='0.9375'/>
		</Cube>
		<Cube time='2026-12-16'>
			<Cube currency='USD' rate='1.0498'/>
		</Cube>
	</Cube>
</gesmes:Envelope>"#;

    #[test]
    fn parses_daily_and_history_files() {
        let r = parse(DAILY);
        assert_eq!(r.len(), 4);
        assert_eq!(r[0].currency, "USD");
        assert_eq!(r[0].rate, dec!(1.0512));
        assert_eq!(r[3].day, NaiveDate::from_ymd_opt(2026, 12, 16).unwrap());
    }

    #[test]
    fn converts_through_the_euro() {
        let rate = |c: &str| match c {
            "USD" => Some(dec!(1.25)),
            "GBP" => Some(dec!(0.8)),
            _ => None,
        };
        assert_eq!(convert(dec!(125), "USD", "EUR", rate), Some(dec!(100)));
        assert_eq!(convert(dec!(100), "EUR", "GBP", rate), Some(dec!(80.0)));
        assert_eq!(convert(dec!(125), "USD", "GBP", rate), Some(dec!(80.0)));
        assert_eq!(convert(dec!(1), "JPY", "EUR", rate), None);
        assert_eq!(convert(dec!(7), "EUR", "EUR", rate), Some(dec!(7)));
        assert_eq!(convert(dec!(1), "USD", "EUR", |_| Some(Decimal::ZERO)), None);
        assert_eq!(convert(Decimal::MAX, "EUR", "USD", rate), None);
        assert_eq!(convert(Decimal::MAX, "GBP", "EUR", rate), None);
    }
}
