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

/// Like [`amount`], but whole amounts go without decimals: `2.500`.
pub fn short_amount(value: Decimal) -> String {
    amount(value).trim_end_matches(",00").to_owned()
}

/// Like [`money`], but whole amounts go without decimals: `2.500 €`.
pub fn short_money(m: &Money) -> String {
    money(m).replace(",00 ", " ")
}

/// [`short_money`] in several currencies on one line; empty means zero.
pub fn short_totals(list: &[Money]) -> String {
    if list.is_empty() {
        return "0 €".into();
    }
    list.iter().map(short_money).collect::<Vec<_>>().join(" · ")
}

/// Several currencies on one line; empty means zero.
pub fn totals(list: &[Money]) -> String {
    if list.is_empty() {
        return "0,00 €".into();
    }
    list.iter().map(money).collect::<Vec<_>>().join(" · ")
}

/// A value for an input field: full precision, German decimal comma, so
/// `parse_amount` reads it back unchanged.
pub fn edit_amount(value: Decimal) -> String {
    value.normalize().to_string().replace('.', ",")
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
        // `0.125` is a decimal, never a grouped thousand.
        && !first.starts_with('0')
        && rest
            .iter()
            .all(|p| p.len() == 3 && p.chars().all(|c| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_amounts_can_go_without_decimals() {
        let eur = |s: &str| Money::new(s.parse().unwrap(), ferrofolio_types::Currency::EUR);
        assert_eq!(short_money(&eur("2500")), "2.500 €");
        assert_eq!(short_money(&eur("100.10")), "100,10 €");
        assert_eq!(short_totals(&[]), "0 €");
        for (text, value) in [("2.500", "2500"), ("100,10", "100.1"), ("0,50", "0.5")] {
            let value: Decimal = value.parse().unwrap();
            assert_eq!(short_amount(value), text);
            assert_eq!(parse_amount(text), Some(value));
        }
    }

    #[test]
    fn parses_german_and_plain_amounts() {
        let d = |s: &str| s.parse::<Decimal>().unwrap();
        assert_eq!(parse_amount("15.000"), Some(d("15000")));
        assert_eq!(parse_amount("0.125"), Some(d("0.125")));
        assert_eq!(parse_amount("0.025"), Some(d("0.025")));
        for v in ["1.125", "0.004", "1234.5", "-7"] {
            assert_eq!(parse_amount(&edit_amount(d(v))), Some(d(v)));
        }
        assert_eq!(parse_amount("1.250.000"), Some(d("1250000")));
        assert_eq!(parse_amount("2.450,80"), Some(d("2450.80")));
        assert_eq!(parse_amount("1234.56"), Some(d("1234.56")));
        assert_eq!(parse_amount("12.5"), Some(d("12.5")));
        assert_eq!(parse_amount("−50 €"), Some(d("-50")));
        assert_eq!(parse_amount("abc"), None);
        assert_eq!(amount(d("-1234.5")), "−1.234,50");
    }
}
