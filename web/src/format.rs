//! German number and money formatting.

use ferrofolio_types::Money;
use rust_decimal::Decimal;

/// `1234.5` → `1.234,50`.
pub fn amount(value: Decimal) -> String {
    let rounded = value.round_dp(2);
    let negative = rounded.is_sign_negative() && !rounded.is_zero();
    let text = format!("{:.2}", rounded.abs());
    let (int, frac) = text.split_once('.').unwrap_or((&text, "00"));
    let mut grouped = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            grouped.push('.');
        }
        grouped.push(c);
    }
    format!("{}{grouped},{frac}", if negative { "−" } else { "" })
}

pub fn money(m: &Money) -> String {
    let symbol = match m.currency.as_str() {
        "EUR" => "€",
        "USD" => "$",
        "GBP" => "£",
        "CHF" => "CHF",
        other => other,
    };
    format!("{} {symbol}", amount(m.amount))
}

/// Several currencies on one line; empty means zero.
pub fn totals(list: &[Money]) -> String {
    if list.is_empty() {
        return "0,00 €".into();
    }
    list.iter().map(money).collect::<Vec<_>>().join(" · ")
}

/// Parses user input like `1.234,56`, `1234.56` or `-50`.
pub fn parse_amount(input: &str) -> Option<Decimal> {
    let s: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '€')
        .collect();
    let s = s.replace('−', "-");
    let normalized = if s.contains(',') || is_grouped(&s) {
        // German: `.` groups thousands, `,` separates decimals.
        s.replace('.', "").replace(',', ".")
    } else {
        s
    };
    normalized.parse().ok()
}

/// `15.000` or `1.250.000`: dots that can only be thousands separators.
fn is_grouped(s: &str) -> bool {
    let digits = s.trim_start_matches('-');
    let mut parts = digits.split('.');
    let first = parts.next().unwrap_or("");
    let rest: Vec<&str> = parts.collect();
    !rest.is_empty()
        && (1..=3).contains(&first.len())
        && first.chars().all(|c| c.is_ascii_digit())
        && rest
            .iter()
            .all(|p| p.len() == 3 && p.chars().all(|c| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_german_and_plain_amounts() {
        let d = |s: &str| s.parse::<Decimal>().unwrap();
        assert_eq!(parse_amount("15.000"), Some(d("15000")));
        assert_eq!(parse_amount("1.250.000"), Some(d("1250000")));
        assert_eq!(parse_amount("2.450,80"), Some(d("2450.80")));
        assert_eq!(parse_amount("1234.56"), Some(d("1234.56")));
        assert_eq!(parse_amount("12.5"), Some(d("12.5")));
        assert_eq!(parse_amount("−50 €"), Some(d("-50")));
        assert_eq!(parse_amount("abc"), None);
        assert_eq!(amount(d("-1234.5")), "−1.234,50");
    }
}
