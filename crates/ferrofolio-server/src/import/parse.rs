//! Reading CSV exports of banks and brokers: encoding, separator, headers,
//! German and English numbers and dates.

use chrono::NaiveDate;
use ferrofolio_types::portfolio::{ColumnMapping, DateOrder, DecimalMark};
use rust_decimal::Decimal;
use std::str::FromStr;

use crate::util::is_plausible;

/// The file as text: UTF-8 (with or without BOM), else Windows-1252.
pub fn decode(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| windows_1252(b)).collect(),
    }
}

fn windows_1252(b: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
        '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    match b {
        0x80..=0x9F => HIGH[usize::from(b - 0x80)],
        // Latin-1 for the rest.
        b => b as char,
    }
}

/// A parsed table: headers and rows (with their line numbers).
#[derive(Clone)]
pub struct Table {
    pub headers: Vec<String>,
    pub rows: Vec<(u32, Vec<String>)>,
    pub decimal_mark: DecimalMark,
    /// Whether the file or the user told the decimal mark.
    pub decimal_mark_known: bool,
    pub date_order: DateOrder,
    /// Whether the file or the user told the order of day and month.
    pub date_order_known: bool,
    /// Reads `0.125` as 125 where `.` groups thousands, as versions up to
    /// 0.4.0 did. Only to find rows they imported.
    pub grouped_zeros: bool,
}

fn reader(text: &str, delimiter: u8, has_headers: bool) -> csv::Reader<&[u8]> {
    csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .has_headers(has_headers)
        .from_reader(text.as_bytes())
}

/// Whether a header names a field this import knows.
fn known(header: &str) -> bool {
    let h = normalize(header);
    FIELDS
        .iter()
        .flat_map(|keys| keys.iter())
        .any(|k| h == *k || h.starts_with(&format!("{k} ")))
}

/// Finds the separator and the header line (exports often start with a
/// few lines about the account) and reads the rows.
///
/// Each of the first 30 lines is tried as the header with each separator,
/// with quoted fields read as such: the best has the most known column
/// names, then the most following rows of the same width, then the most
/// columns.
pub fn table(text: &str) -> Result<Table, String> {
    let mut starts = Vec::new();
    let mut offset = 0;
    for (i, line) in text.split_inclusive('\n').enumerate().take(30) {
        if !line.trim().is_empty() {
            starts.push((i, offset));
        }
        offset += line.len();
    }
    // (score, line, offset, delimiter)
    type Candidate = ((usize, usize, usize), usize, usize, u8);
    let mut best: Option<Candidate> = None;
    for &(line, offset) in &starts {
        for delimiter in *b";\t," {
            let mut records = reader(&text[offset..], delimiter, false)
                .into_records()
                .take(21)
                .map_while(Result::ok);
            let Some(header) = records.next() else { continue };
            let width = header.len();
            if width < 2 {
                continue;
            }
            let score = (
                header.iter().filter(|h| known(h)).count(),
                records.filter(|r| r.len() == width).count(),
                width,
            );
            if best.is_none_or(|(b, ..)| score > b) {
                best = Some((score, line, offset, delimiter));
            }
        }
    }
    let (_, first_line, offset, delimiter) =
        best.ok_or("no table found: expected columns separated by ; , or tabs")?;
    let mut reader = reader(&text[offset..], delimiter, true);
    let mut headers: Vec<String> = Vec::new();
    // Columns are chosen by header, so each needs its own.
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut next: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for h in reader
        .headers()
        .map_err(|e| format!("cannot read the header: {e}"))?
    {
        let h = h.trim();
        let mut name = h.to_owned();
        while !used.insert(name.clone()) {
            let n = next.entry(h.to_owned()).or_insert(1);
            *n += 1;
            name = format!("{h} ({n})");
        }
        headers.push(name);
    }
    let mut rows = Vec::new();
    for record in reader.records() {
        let record = record.map_err(|e| {
            let line = e.position().map_or(0, |p| p.line() as usize);
            format!("line {}: {e}", first_line + line)
        })?;
        let line = first_line + record.position().map_or(0, |p| p.line() as usize);
        let fields: Vec<String> = record.iter().map(|f| unguard(f.trim()).to_owned()).collect();
        if fields.iter().all(String::is_empty) {
            continue;
        }
        if rows.len() >= 20_000 {
            return Err("more than 20,000 rows; split the file".into());
        }
        rows.push((line as u32, fields));
    }
    let (guess, _) = decimal_mark(
        rows.iter()
            .take(500)
            .flat_map(|(_, f)| f.iter().map(String::as_str)),
    );
    Ok(Table {
        headers,
        rows,
        decimal_mark: guess.unwrap_or(if delimiter == b',' {
            DecimalMark::Point
        } else {
            DecimalMark::Comma
        }),
        decimal_mark_known: false,
        date_order: DateOrder::DayFirst,
        date_order_known: false,
        grouped_zeros: false,
    })
}

impl Table {
    /// Settles how numbers and dates are read: as the user says, else as the
    /// mapped columns show. Other columns, such as notes, only help to guess.
    pub fn settle(&mut self, mapping: &ColumnMapping, mark: Option<DecimalMark>, order: Option<DateOrder>) {
        let (seen, agreed) = decimal_mark(self.numbers(mapping));
        self.decimal_mark_known = mark.is_some() || seen.is_some() && agreed;
        let mark = mark.or(seen);
        let order = order.or_else(|| date_order(self.values(&mapping.date)));
        self.date_order_known = order.is_some();
        self.decimal_mark = mark.unwrap_or(self.decimal_mark);
        self.date_order = order.unwrap_or(self.date_order);
    }

    fn values<'a>(&'a self, column: &Option<String>) -> impl Iterator<Item = &'a str> + use<'a> {
        let i = column
            .as_ref()
            .and_then(|c| self.headers.iter().position(|h| h == c));
        self.rows
            .iter()
            .filter_map(move |(_, fields)| fields.get(i?).map(String::as_str))
    }

    fn numbers<'a>(&'a self, m: &ColumnMapping) -> impl Iterator<Item = &'a str> + use<'a> {
        [&m.quantity, &m.price, &m.amount, &m.fees, &m.taxes, &m.balance]
            .map(|c| self.values(c))
            .into_iter()
            .flatten()
    }

    pub fn has_unclear_numbers(&self, mapping: &ColumnMapping) -> bool {
        self.numbers(mapping).any(is_unclear_number)
    }

    pub fn has_grouped_zeros(&self, mapping: &ColumnMapping) -> bool {
        self.numbers(mapping).any(|s| without_zero_groups(s).is_some())
    }

    pub fn number(&self, s: &str) -> Option<Decimal> {
        let ungrouped = self.grouped_zeros.then(|| without_zero_groups(s)).flatten();
        match ungrouped {
            Some((mark, text)) if mark == self.decimal_mark => number(&text, mark),
            _ => number(s, self.decimal_mark),
        }
    }

    pub fn has_unclear_dates(&self, mapping: &ColumnMapping) -> bool {
        self.values(&mapping.date).any(is_unclear_date)
    }
}

/// Drops the `'` that exports put before text a spreadsheet would run as a
/// formula.
fn unguard(field: &str) -> &str {
    match field.strip_prefix('\'') {
        Some(rest) if rest.starts_with(['=', '+', '-', '@', '\t', '\r']) => rest,
        _ => field,
    }
}

/// The order of day and month, by the dates that only exist in one;
/// `None` when they don't tell or contradict each other.
fn date_order<'a>(fields: impl Iterator<Item = &'a str>) -> Option<DateOrder> {
    let exists = |field: &str, order| slashed_date(field, order).is_some();
    let (mut day_first, mut month_first) = (false, false);
    for field in fields {
        match (
            exists(field, DateOrder::DayFirst),
            exists(field, DateOrder::MonthFirst),
        ) {
            (true, false) => day_first = true,
            (false, true) => month_first = true,
            _ => {}
        }
    }
    (day_first != month_first).then_some(if day_first {
        DateOrder::DayFirst
    } else {
        DateOrder::MonthFirst
    })
}

/// The decimal mark of the file, by the fields with a separator followed by
/// other than three digits (`12,50`, `0.5`); `None` when they don't tell.
/// Also whether they agree.
fn decimal_mark<'a>(fields: impl Iterator<Item = &'a str>) -> (Option<DecimalMark>, bool) {
    let (mut comma, mut dot) = (0usize, 0usize);
    for field in fields {
        let digits: String = field
            .chars()
            .filter(|c| !c.is_whitespace() && !matches!(c, '€' | '$' | '£' | '-' | '+' | '−' | '(' | ')'))
            .collect();
        let digits = digits.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        let digits = digits.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit() || c == '.' || c == ',') {
            continue;
        }
        if date(field, DateOrder::DayFirst).is_some() {
            continue;
        }
        let Some(i) = digits.rfind(['.', ',']) else {
            continue;
        };
        if digits[i + 1..].len() == 3 || i == 0 {
            continue;
        }
        if digits.as_bytes()[i] == b',' {
            comma += 1;
        } else {
            dot += 1;
        }
    }
    let mark = (comma != dot).then_some(if comma > dot {
        DecimalMark::Comma
    } else {
        DecimalMark::Point
    });
    (mark, comma == 0 || dot == 0)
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
const FIELDS: &[&[&str]] = &[
    DATE,
    KIND,
    ISIN,
    NAME,
    QUANTITY,
    PRICE,
    AMOUNT,
    FEES,
    TAXES,
    NOTE,
    COUNTERPARTY,
    BALANCE,
];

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
/// `EUR 12.5`. The mark decides how `1.234` and `1,234` are read.
pub fn number(s: &str, mark: DecimalMark) -> Option<Decimal> {
    // `(12,50)` is how accounting writes a negative amount.
    let trimmed = s.trim();
    let (s, negative) = match trimmed.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        Some(inner) => (inner, true),
        None => (trimmed, false),
    };
    // Letters may stand around the number (EUR 12,50), not inside it.
    let first = s.find(|c: char| c.is_ascii_digit())?;
    let last = s.rfind(|c: char| c.is_ascii_digit())?;
    if s[first..=last]
        .chars()
        .any(|c| !(c.is_ascii_digit() || matches!(c, '.' | ',' | '\'' | ' ' | '\u{a0}' | '\u{202f}')))
    {
        return None;
    }
    let value = plain_number(s, mark == DecimalMark::Comma)?;
    Some(if negative { -value.abs() } else { value })
}

fn plain_number(s: &str, decimal_comma: bool) -> Option<Decimal> {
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

/// `0.125` without its separator, and the decimal mark under which older
/// versions read it so.
fn without_zero_groups(s: &str) -> Option<(DecimalMark, String)> {
    let digits: String = s
        .chars()
        .filter(|c| c.is_ascii_digit() || matches!(c, '.' | ','))
        .collect();
    let (separator, mark) = match (digits.contains('.'), digits.contains(',')) {
        (true, false) => ('.', DecimalMark::Comma),
        (false, true) => (',', DecimalMark::Point),
        _ => return None,
    };
    let mut parts = digits.split(separator);
    let first = parts.next()?;
    let grouped = first.starts_with('0') && first.len() <= 3 && parts.all(|p| p.len() == 3);
    grouped.then(|| (mark, s.replace(separator, "")))
}

/// `1.234` or `12.345.678`: groups of three after the first. `0.125` is a
/// decimal.
fn is_grouped(s: &str, sep: char) -> bool {
    let s = s.trim_start_matches(['-', '+']);
    let mut parts = s.split(sep);
    let Some(first) = parts.next() else { return false };
    let rest: Vec<&str> = parts.collect();
    !first.is_empty()
        && first.len() <= 3
        && !first.starts_with('0')
        && !rest.is_empty()
        && rest.iter().all(|p| p.len() == 3)
}

/// `31.12.2026`, `31.12.26`, `2026-12-31` (also with a time), and with
/// slashes in the given order `31/12/2026` or `12/31/2026`.
pub fn date(s: &str, order: DateOrder) -> Option<NaiveDate> {
    first_date(s, &["%Y-%m-%d", "%d.%m.%Y", "%d.%m.%y"]).or_else(|| slashed_date(s, order))
}

fn slashed_date(s: &str, order: DateOrder) -> Option<NaiveDate> {
    first_date(
        s,
        match order {
            DateOrder::DayFirst => &["%d/%m/%Y", "%d/%m/%y"],
            DateOrder::MonthFirst => &["%m/%d/%Y", "%m/%d/%y"],
        },
    )
}

fn first_date(s: &str, formats: &[&str]) -> Option<NaiveDate> {
    let s = s.trim();
    let head = s.split(['T', ' ']).next().unwrap_or(s);
    formats
        .iter()
        .filter_map(|f| NaiveDate::parse_from_str(head, f).ok())
        .find(|d| is_plausible(*d))
}

/// Whether the decimal mark decides which number this is.
fn is_unclear_number(s: &str) -> bool {
    let comma = number(s, DecimalMark::Comma);
    comma.is_some() && number(s, DecimalMark::Point).is_some_and(|point| Some(point) != comma)
}

/// Whether the order of day and month decides which day this is.
fn is_unclear_date(s: &str) -> bool {
    let day_first = date(s, DateOrder::DayFirst);
    day_first.is_some() && date(s, DateOrder::MonthFirst).is_some_and(|other| Some(other) != day_first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::dec;

    #[test]
    fn reads_numbers() {
        assert_eq!(number("1.234,56", DecimalMark::Comma), Some(dec!(1234.56)));
        assert_eq!(number("-12,50 €", DecimalMark::Comma), Some(dec!(-12.50)));
        assert_eq!(number("1.234", DecimalMark::Comma), Some(dec!(1234)));
        assert_eq!(number("0.125", DecimalMark::Comma), Some(dec!(0.125)));
        assert_eq!(number("0,5", DecimalMark::Comma), Some(dec!(0.5)));
        assert_eq!(number("1,234.56", DecimalMark::Point), Some(dec!(1234.56)));
        assert_eq!(number("12.5", DecimalMark::Point), Some(dec!(12.5)));
        assert_eq!(number("EUR 1.5", DecimalMark::Point), Some(dec!(1.5)));
        assert_eq!(number("12,5", DecimalMark::Point), Some(dec!(12.5)));
        assert_eq!(number("1,234", DecimalMark::Point), Some(dec!(1234)));
        assert_eq!(number("100,00-", DecimalMark::Comma), Some(dec!(-100.00)));
        assert_eq!(number("−3,20", DecimalMark::Comma), Some(dec!(-3.20)));
        assert_eq!(number("", DecimalMark::Comma), None);
        assert_eq!(number("n/a", DecimalMark::Comma), None);
        assert_eq!(number("(12,50)", DecimalMark::Comma), Some(dec!(-12.50)));
        assert_eq!(number("12x50", DecimalMark::Comma), None);
        assert_eq!(number("1 234,50 EUR", DecimalMark::Comma), Some(dec!(1234.50)));
    }

    #[test]
    fn reads_dates() {
        let d = NaiveDate::from_ymd_opt(2026, 3, 5).unwrap();
        assert_eq!(date("05.03.2026", DateOrder::DayFirst), Some(d));
        assert_eq!(date("05.03.26", DateOrder::DayFirst), Some(d));
        assert_eq!(date("2026-03-05", DateOrder::DayFirst), Some(d));
        assert_eq!(date("2026-03-05T10:00:00Z", DateOrder::DayFirst), Some(d));
        assert_eq!(date("05/03/2026", DateOrder::DayFirst), Some(d));
        assert_eq!(date("gestern", DateOrder::DayFirst), None);
    }

    #[test]
    fn finds_the_header_after_preamble_lines() {
        let text = "Kontonummer;123\nZeitraum;2026\n\nBuchungstag;Valuta;Verwendungszweck;Betrag (EUR);Saldo\n05.03.2026;05.03.2026;Miete;-800,00;1.200,00\n";
        let t = table(text).unwrap();
        assert_eq!(t.decimal_mark, DecimalMark::Comma);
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
    fn separators_inside_quotes_do_not_count() {
        let text = "Datum,Notiz,Betrag\n2026-03-05,\"Miete, Strom, Wasser, Gas, Internet\",-800.00\n\
                    2026-03-06,\"a;b;c;d;e;f\",12.50\n";
        let t = table(text).unwrap();
        assert_eq!(t.headers, ["Datum", "Notiz", "Betrag"]);
        assert_eq!(t.rows.len(), 2);
        assert_eq!(t.rows[1].0, 3);
        assert_eq!(t.decimal_mark, DecimalMark::Point);

        let text = "Buchungstag;Verwendungszweck;Betrag\n05.03.2026;Ref 1,2,3,4,5,6,7;-12,50\n";
        let t = table(text).unwrap();
        assert_eq!(t.headers, ["Buchungstag", "Verwendungszweck", "Betrag"]);
        assert_eq!(t.decimal_mark, DecimalMark::Comma);
    }

    #[test]
    fn line_numbers_follow_quoted_line_breaks() {
        let text = "Datum;Notiz;Betrag\n05.03.2026;\"zwei\nZeilen\";1,00\n06.03.2026;x;y\n";
        let t = table(text).unwrap();
        assert_eq!(t.rows[0].0, 2);
        assert_eq!(t.rows[1].0, 4);
    }

    #[test]
    fn the_decimal_mark_comes_from_the_numbers() {
        let text = "Date\tAmount\tNote\n2026-03-05\t1,234.50\tx\n2026-03-06\t12.5\ty\n";
        assert_eq!(table(text).unwrap().decimal_mark, DecimalMark::Point);
        let text = "Datum\tBetrag\tNotiz\n05.03.2026\t1.234,50\tx\n";
        assert_eq!(table(text).unwrap().decimal_mark, DecimalMark::Comma);
    }

    #[test]
    fn the_order_of_day_and_month_comes_from_the_dates() {
        let read = |dates: &str| {
            let mut t = table(&format!("Date;Amount;Note\n{dates}")).unwrap();
            t.settle(&mapping(&t.headers, None), None, None);
            t
        };
        for (dates, order, known) in [
            ("03/05/2026;1\n03/15/2026;1\n", DateOrder::MonthFirst, true),
            ("03/05/2026;1\n15/03/2026;1\n", DateOrder::DayFirst, true),
            ("03/05/26;1\n03/15/26;1\n", DateOrder::MonthFirst, true),
            ("03/05/2026;1\n04/05/2026;1\n", DateOrder::DayFirst, false),
            ("03/15/2026;1\n15/03/2026;1\n", DateOrder::DayFirst, false),
            // Card statements put the day of the purchase into the text.
            ("03/05/2026;1;01/25/26 SHOP\n", DateOrder::DayFirst, false),
            ("15/03/2026;1;01/25/26 SHOP\n", DateOrder::DayFirst, true),
        ] {
            let t = read(dates);
            assert_eq!((t.date_order, t.date_order_known), (order, known), "{dates}");
        }
        let day = |m, d| NaiveDate::from_ymd_opt(2026, m, d);
        assert_eq!(date("03/05/2026", DateOrder::MonthFirst), day(3, 5));
        assert_eq!(date("03/05/2026", DateOrder::DayFirst), day(5, 3));
        // The order never changes how other dates are read.
        assert_eq!(date("03.05.2026", DateOrder::MonthFirst), day(5, 3));
        assert_eq!(date("2026-03-05", DateOrder::MonthFirst), day(3, 5));
    }

    #[test]
    fn only_values_with_two_readings_are_unclear() {
        for s in ["1.234", "1,234", "-12.345 €"] {
            assert!(is_unclear_number(s), "{s}");
        }
        for s in [
            "1.234,56",
            "1,234.56",
            "12,5",
            "12.50",
            "1234",
            "",
            "n/a",
            "1,234,567",
            "0.125",
        ] {
            assert!(!is_unclear_number(s), "{s}");
        }
        assert!(is_unclear_date("03/05/2026"));
        for s in ["05/05/2026", "03.05.2026", "2026-05-03", ""] {
            assert!(!is_unclear_date(s), "{s}");
        }
    }

    #[test]
    fn numbers_in_other_columns_settle_nothing() {
        let mut t = table("Date;Amount;Note\n2026-05-03;1.234;12.50\n").unwrap();
        t.settle(&mapping(&t.headers, None), None, None);
        assert_eq!(
            (t.decimal_mark, t.decimal_mark_known),
            (DecimalMark::Point, false)
        );
        assert!(t.has_unclear_numbers(&mapping(&t.headers, None)));
    }

    #[test]
    fn numbers_that_contradict_each_other_settle_nothing() {
        let mut t =
            table("Date;Amount\n2026-05-03;1.234\n2026-05-03;12,50\n2026-05-03;12.50\n2026-05-03;12.50\n")
                .unwrap();
        t.settle(&mapping(&t.headers, None), None, None);
        assert_eq!(
            (t.decimal_mark, t.decimal_mark_known),
            (DecimalMark::Point, false)
        );
        t.settle(&mapping(&t.headers, None), Some(DecimalMark::Comma), None);
        assert_eq!((t.decimal_mark, t.decimal_mark_known), (DecimalMark::Comma, true));
    }

    #[test]
    fn what_the_user_says_wins_over_the_file() {
        let mut t = table("Date;Amount\n15/03/2026;1,5\n").unwrap();
        t.settle(
            &mapping(&t.headers, None),
            Some(DecimalMark::Point),
            Some(DateOrder::MonthFirst),
        );
        assert_eq!(t.decimal_mark, DecimalMark::Point);
        assert_eq!(t.date_order, DateOrder::MonthFirst);
    }

    #[test]
    fn two_columns_are_a_table() {
        let t = table("Date;Amount\n2026-03-05;12.50\n").unwrap();
        assert_eq!(t.headers, ["Date", "Amount"]);
    }

    #[test]
    fn duplicate_headers_get_their_own_names() {
        let t = table("Datum;Betrag;Betrag\n05.03.2026;1;2\n").unwrap();
        assert_eq!(t.headers, ["Datum", "Betrag", "Betrag (2)"]);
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
        assert_eq!(decode(b"\x8a\x91x\x92 \x85"), "Š‘x’ …");
        assert_eq!(decode("\u{feff}Gebühr".as_bytes()), "Gebühr");
    }
}
