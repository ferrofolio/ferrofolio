//! Reading CSV exports of banks and brokers: encoding, separator, headers,
//! German and English numbers and dates.

use chrono::{Datelike, NaiveDate};
use ferrofolio_types::portfolio::ColumnMapping;
use rust_decimal::Decimal;
use std::str::FromStr;

/// The file as text: UTF-8 (with or without BOM), else Windows-1252.
pub fn decode(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| windows_1252(b)).collect(),
    }
}

fn windows_1252(b: u8) -> char {
    match b {
        0x80 => '€',
        0x84 => '„',
        0x93 => '“',
        0x94 => '”',
        0x96 => '–',
        0x97 => '—',
        0x9A => 'š',
        0x9E => 'ž',
        // Latin-1 for the rest.
        b => b as char,
    }
}

/// A parsed table: headers and rows (with their line numbers).
pub struct Table {
    pub delimiter: u8,
    pub headers: Vec<String>,
    pub rows: Vec<(u32, Vec<String>)>,
}

impl Table {
    /// Decimal comma: German exports separate fields with `;`.
    pub fn decimal_comma(&self) -> bool {
        self.delimiter == b';'
    }
}

/// Finds the separator and the header line (exports often start with a
/// few lines about the account) and reads the rows.
pub fn table(text: &str) -> Result<Table, String> {
    let lines: Vec<&str> = text.lines().collect();
    let count = |line: &str, d: char| line.matches(d).count();
    // The header is the first of the first 30 lines with the most fields.
    let mut best: Option<(usize, u8, usize)> = None;
    for (i, line) in lines.iter().take(30).enumerate() {
        for d in [';', '\t', ','] {
            let n = count(line, d);
            if n >= 2 && best.is_none_or(|(_, _, m)| n > m) {
                best = Some((i, d as u8, n));
            }
        }
    }
    let (start, delimiter, _) = best.ok_or("no table found: expected columns separated by ; , or tabs")?;
    let body = lines[start..].join("\n");
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .has_headers(true)
        .from_reader(body.as_bytes());
    let headers = reader
        .headers()
        .map_err(|e| format!("cannot read the header: {e}"))?
        .iter()
        .map(|h| h.trim().to_owned())
        .collect::<Vec<_>>();
    let mut rows = Vec::new();
    for (i, record) in reader.records().enumerate() {
        let record = record.map_err(|e| format!("line {}: {e}", start + i + 2))?;
        let fields: Vec<String> = record.iter().map(|f| f.trim().to_owned()).collect();
        if fields.iter().all(String::is_empty) {
            continue;
        }
        if rows.len() >= 20_000 {
            return Err("more than 20,000 rows; split the file".into());
        }
        rows.push(((start + i + 2) as u32, fields));
    }
    Ok(Table {
        delimiter,
        headers,
        rows,
    })
}

/// Lower case, umlauts spelled out, only letters, digits and spaces.
fn normalize(h: &str) -> String {
    let h = h
        .to_lowercase()
        .replace('ä', "ae")
        .replace('ö', "oe")
        .replace('ü', "ue")
        .replace('ß', "ss");
    let cleaned: String = h
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

const DATE: &[&str] = &[
    "buchungstag",
    "buchungsdatum",
    "datum",
    "date",
    "transaction date",
    "handelstag",
    "schlusstag",
    "ausfuehrungsdatum",
    "booking date",
    "valuta",
    "wertstellung",
    "value date",
];
const KIND: &[&str] = &[
    "typ",
    "type",
    "art",
    "transaktionsart",
    "transaktion",
    "transaction type",
    "buchungsart",
    "umsatzart",
    "vorgang",
];
const ISIN: &[&str] = &["isin"];
const NAME: &[&str] = &[
    "name",
    "wertpapier",
    "wertpapiername",
    "bezeichnung",
    "titel",
    "security",
    "instrument",
    "produkt",
    "asset",
];
const QUANTITY: &[&str] = &[
    "anzahl", "stueck", "stuck", "menge", "quantity", "shares", "nominale", "units",
];
const PRICE: &[&str] = &[
    "kurs",
    "preis",
    "price",
    "ausfuehrungskurs",
    "share price",
    "stueckpreis",
];
const AMOUNT: &[&str] = &[
    "betrag",
    "amount",
    "umsatz",
    "gesamtbetrag",
    "total",
    "wert",
    "value",
    "gesamt",
];
const FEES: &[&str] = &[
    "gebuehren",
    "gebuehr",
    "fees",
    "fee",
    "provision",
    "entgelt",
    "kosten",
    "commission",
];
const TAXES: &[&str] = &["steuern", "steuer", "taxes", "tax", "quellensteuer"];
const NOTE: &[&str] = &[
    "verwendungszweck",
    "buchungstext",
    "notiz",
    "note",
    "beschreibung",
    "description",
    "text",
    "reference",
    "details",
];
const COUNTERPARTY: &[&str] = &[
    "beguenstigter zahlungspflichtiger",
    "zahlungsempfaenger",
    "name zahlungsbeteiligter",
    "empfaenger",
    "auftraggeber",
    "auftraggeber empfaenger",
    "counterparty",
    "payee",
    "gegenseite",
    "gegenpartei",
    "partner",
];
const BALANCE: &[&str] = &["saldo", "kontostand", "balance", "saldo nach buchung"];

/// The header of the column for one field: an exact match first, then one
/// that starts with a key (e.g. "Betrag (EUR)").
fn find(headers: &[String], keys: &[&str], taken: &[String]) -> Option<String> {
    let norm: Vec<String> = headers.iter().map(|h| normalize(h)).collect();
    let free = |i: usize| !taken.contains(&headers[i]);
    for key in keys {
        if let Some(i) = (0..headers.len()).find(|&i| free(i) && norm[i] == *key) {
            return Some(headers[i].clone());
        }
    }
    for key in keys {
        if let Some(i) = (0..headers.len()).find(|&i| free(i) && norm[i].starts_with(&format!("{key} "))) {
            return Some(headers[i].clone());
        }
    }
    None
}

/// Detects the columns; fields set in `given` win.
pub fn mapping(headers: &[String], given: Option<&ColumnMapping>) -> ColumnMapping {
    let given = given.cloned().unwrap_or_default();
    let mut taken: Vec<String> = [
        &given.date,
        &given.kind,
        &given.isin,
        &given.name,
        &given.quantity,
        &given.price,
        &given.amount,
        &given.fees,
        &given.taxes,
        &given.note,
        &given.counterparty,
        &given.balance,
    ]
    .into_iter()
    .flatten()
    .cloned()
    .collect();
    let mut pick = |set: &Option<String>, keys: &[&str]| -> Option<String> {
        if set.is_some() {
            return set.clone();
        }
        let found = find(headers, keys, &taken)?;
        taken.push(found.clone());
        Some(found)
    };
    // Specific fields first, so "Saldo" or "Kurs" are not taken as amount.
    let isin = pick(&given.isin, ISIN);
    let date = pick(&given.date, DATE);
    let balance = pick(&given.balance, BALANCE);
    let fees = pick(&given.fees, FEES);
    let taxes = pick(&given.taxes, TAXES);
    let quantity = pick(&given.quantity, QUANTITY);
    let price = pick(&given.price, PRICE);
    let counterparty = pick(&given.counterparty, COUNTERPARTY);
    let kind = pick(&given.kind, KIND);
    let amount = pick(&given.amount, AMOUNT);
    let note = pick(&given.note, NOTE);
    let name = pick(&given.name, NAME);
    ColumnMapping {
        date,
        kind,
        isin,
        name,
        quantity,
        price,
        amount,
        fees,
        taxes,
        note,
        counterparty,
        balance,
    }
}

/// A number as exports write it: `1.234,56`, `-12,50 €`, `1,234.56`,
/// `EUR 12.5`. With `decimal_comma` a lone `.` groups thousands.
pub fn number(s: &str, decimal_comma: bool) -> Option<Decimal> {
    let s: String = s
        .chars()
        .filter(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '-' | '+' | '−'))
        .collect();
    let s = s.replace('−', "-");
    if !s.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    let (dot, comma) = (s.rfind('.'), s.rfind(','));
    let normalized = match (dot, comma) {
        (Some(d), Some(c)) if c > d => s.replace('.', "").replace(',', "."),
        (Some(_), Some(_)) => s.replace(',', ""),
        (None, Some(_)) => {
            if decimal_comma || s.matches(',').count() == 1 && !is_grouped(&s, ',') {
                s.replace(',', ".")
            } else {
                s.replace(',', "")
            }
        }
        (Some(_), None) => {
            if decimal_comma && (s.matches('.').count() > 1 || is_grouped(&s, '.')) {
                s.replace('.', "")
            } else {
                s
            }
        }
        (None, None) => s,
    };
    // A trailing minus, as some banks write it.
    let normalized = match normalized.strip_suffix('-') {
        Some(n) => format!("-{n}"),
        None => normalized,
    };
    Decimal::from_str(normalized.trim_start_matches('+')).ok()
}

/// `1.234` or `12.345.678`: groups of three after the first.
fn is_grouped(s: &str, sep: char) -> bool {
    let s = s.trim_start_matches(['-', '+']);
    let mut parts = s.split(sep);
    let Some(first) = parts.next() else { return false };
    let rest: Vec<&str> = parts.collect();
    !first.is_empty() && first.len() <= 3 && !rest.is_empty() && rest.iter().all(|p| p.len() == 3)
}

/// `31.12.2026`, `31.12.26`, `2026-12-31` (also with a time), `31/12/2026`.
pub fn date(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    let head = s.split(['T', ' ']).next().unwrap_or(s);
    let plausible = |d: NaiveDate| (1900..=2200).contains(&d.year());
    ["%Y-%m-%d", "%d.%m.%Y", "%d/%m/%Y", "%d.%m.%y", "%d/%m/%y"]
        .iter()
        .filter_map(|f| NaiveDate::parse_from_str(head, f).ok())
        .find(|d| plausible(*d))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::dec;

    #[test]
    fn reads_numbers() {
        assert_eq!(number("1.234,56", true), Some(dec!(1234.56)));
        assert_eq!(number("-12,50 €", true), Some(dec!(-12.50)));
        assert_eq!(number("1.234", true), Some(dec!(1234)));
        assert_eq!(number("0,5", true), Some(dec!(0.5)));
        assert_eq!(number("1,234.56", false), Some(dec!(1234.56)));
        assert_eq!(number("12.5", false), Some(dec!(12.5)));
        assert_eq!(number("EUR 1.5", false), Some(dec!(1.5)));
        assert_eq!(number("12,5", false), Some(dec!(12.5)));
        assert_eq!(number("1,234", false), Some(dec!(1234)));
        assert_eq!(number("100,00-", true), Some(dec!(-100.00)));
        assert_eq!(number("−3,20", true), Some(dec!(-3.20)));
        assert_eq!(number("", true), None);
        assert_eq!(number("n/a", true), None);
    }

    #[test]
    fn reads_dates() {
        let d = NaiveDate::from_ymd_opt(2026, 3, 5).unwrap();
        assert_eq!(date("05.03.2026"), Some(d));
        assert_eq!(date("05.03.26"), Some(d));
        assert_eq!(date("2026-03-05"), Some(d));
        assert_eq!(date("2026-03-05T10:00:00Z"), Some(d));
        assert_eq!(date("05/03/2026"), Some(d));
        assert_eq!(date("gestern"), None);
    }

    #[test]
    fn finds_the_header_after_preamble_lines() {
        let text = "Kontonummer;123\nZeitraum;2026\n\nBuchungstag;Valuta;Verwendungszweck;Betrag (EUR);Saldo\n05.03.2026;05.03.2026;Miete;-800,00;1.200,00\n";
        let t = table(text).unwrap();
        assert_eq!(t.delimiter, b';');
        assert_eq!(t.headers.len(), 5);
        assert_eq!(t.rows.len(), 1);
        assert_eq!(t.rows[0].0, 5);
        let m = mapping(&t.headers, None);
        assert_eq!(m.date.as_deref(), Some("Buchungstag"));
        assert_eq!(m.amount.as_deref(), Some("Betrag (EUR)"));
        assert_eq!(m.balance.as_deref(), Some("Saldo"));
        assert_eq!(m.note.as_deref(), Some("Verwendungszweck"));
    }

    #[test]
    fn maps_a_broker_export() {
        let headers: Vec<String> = [
            "Datum",
            "Typ",
            "Wertpapier",
            "ISIN",
            "Stück",
            "Kurs",
            "Betrag",
            "Gebühren",
            "Steuern",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let m = mapping(&headers, None);
        assert_eq!(m.kind.as_deref(), Some("Typ"));
        assert_eq!(m.name.as_deref(), Some("Wertpapier"));
        assert_eq!(m.quantity.as_deref(), Some("Stück"));
        assert_eq!(m.price.as_deref(), Some("Kurs"));
        assert_eq!(m.fees.as_deref(), Some("Gebühren"));
        // A mapping given by the user wins.
        let given = ColumnMapping {
            amount: Some("Kurs".into()),
            ..Default::default()
        };
        let m = mapping(&headers, Some(&given));
        assert_eq!(m.amount.as_deref(), Some("Kurs"));
        assert_eq!(m.price, None);
    }

    #[test]
    fn decodes_windows_1252() {
        assert_eq!(decode(b"Geb\xfchr \x80"), "Gebühr €");
        assert_eq!(decode("\u{feff}Gebühr".as_bytes()), "Gebühr");
    }
}
