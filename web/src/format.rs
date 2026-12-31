//! Numbers, money and dates as written in the user's language.

use ferrofolio_types::{Currency, Money, NaiveDate};
use rust_decimal::Decimal;

use crate::i18n::Language;

struct Separators {
    decimal: char,
    group: char,
}

fn separators() -> Separators {
    match Language::current() {
        Language::English => Separators {
            decimal: '.',
            group: ',',
        },
        Language::German => Separators {
            decimal: ',',
            group: '.',
        },
    }
}

/// For chrono: `31 Dec 2026` or `31.12.2026`. English names the month,
/// because the order of day and month differs between countries.
pub fn date_format() -> &'static str {
    match Language::current() {
        Language::English => "%-d %b %Y",
        Language::German => "%d.%m.%Y",
    }
}

/// [`date_format`] without the year.
pub fn day_format() -> &'static str {
    match Language::current() {
        Language::English => "%-d %b",
        Language::German => "%d.%m.",
    }
}

/// `2026-12-31`, or a time on that day, as a date in [`date_format`].
pub fn date_text(day: &str) -> String {
    day.get(..10)
        .unwrap_or(day)
        .parse::<NaiveDate>()
        .map_or_else(|_| day.to_owned(), |d| d.format(date_format()).to_string())
}

/// `1234.5` → `1,234.50` or `1.234,50`.
pub fn amount(value: Decimal) -> String {
    let Separators { decimal, group } = separators();
    let rounded = value.round_dp(2);
    let negative = rounded.is_sign_negative() && !rounded.is_zero();
    let text = format!("{:.2}", rounded.abs());
    let (int, frac) = text.split_once('.').unwrap_or((&text, "00"));
    let mut grouped = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            grouped.push(group);
        }
        grouped.push(c);
    }
    format!("{}{grouped}{decimal}{frac}", if negative { "−" } else { "" })
}

/// A number with all its decimals, not grouped: `0.125` or `0,125`.
pub fn number(value: Decimal) -> String {
    decimal_text(&value.normalize().to_string())
}

/// A number written with a decimal point, in the user's language.
pub fn decimal_text(text: &str) -> String {
    text.replace('.', &separators().decimal.to_string())
}

pub fn symbol(currency: Currency) -> String {
    match currency.as_str() {
        "EUR" => "€",
        "USD" => "$",
        "GBP" => "£",
        other => other,
    }
    .to_owned()
}

/// Puts a number and its unit in order: `€5.00`, `CHF 5.00` and `5%`, or
/// `5,00 €`, `5,00 CHF` and `5 %`.
pub fn with_unit(number: &str, unit: &str) -> String {
    if Language::current() == Language::German {
        return format!("{number} {unit}");
    }
    let (minus, digits) = match number.strip_prefix(['−', '-']) {
        Some(digits) => ("−", digits),
        None => ("", number),
    };
    match unit {
        "%" => format!("{minus}{digits}%"),
        "€" | "$" | "£" => format!("{minus}{unit}{digits}"),
        _ => format!("{minus}{unit} {digits}"),
    }
}

pub fn percent(number: &str) -> String {
    with_unit(number, "%")
}

pub fn money(m: &Money) -> String {
    with_unit(&amount(m.amount), &symbol(m.currency))
}

/// Like [`amount`], but whole amounts go without decimals: `2,500`.
pub fn short_amount(value: Decimal) -> String {
    let text = amount(value);
    let zeros = format!("{}00", separators().decimal);
    text.strip_suffix(&zeros).unwrap_or(&text).to_owned()
}

/// Like [`money`], but whole amounts go without decimals: `€2,500`.
pub fn short_money(m: &Money) -> String {
    with_unit(&short_amount(m.amount), &symbol(m.currency))
}

/// [`short_money`] in several currencies on one line; empty means zero.
pub fn short_totals(list: &[Money]) -> String {
    joined(list, short_money)
}

/// Several currencies on one line; empty means zero.
pub fn totals(list: &[Money]) -> String {
    joined(list, money)
}

fn joined(list: &[Money], text: fn(&Money) -> String) -> String {
    if list.is_empty() {
        return text(&Money::zero(Currency::EUR));
    }
    list.iter().map(text).collect::<Vec<_>>().join(" · ")
}

/// A value for an input field: full precision, so `parse_amount` reads it
/// back unchanged.
pub fn edit_amount(value: Decimal) -> String {
    number(value)
}

/// An amount as an example for input, e.g. `1,234.56`.
pub fn example(value: &str) -> String {
    value.parse().map(amount).unwrap_or_default()
}

/// Parses user input like `1,234.56`, `1.234,56`, `1234.56` or `-50`. What
/// can only be read one way is read that way in every language; `1.234` and
/// `1,234` depend on the language.
pub fn parse_amount(input: &str) -> Option<Decimal> {
    let text = without_symbols(input);
    let (sign, digits) = text.split_at(usize::from(text.starts_with(['+', '-'])));
    let last = digits.rfind(['.', ',']).and_then(|i| digits[i..].chars().next());
    let plain = match last {
        None => digits.to_owned(),
        Some(last) => {
            let other = if last == '.' { ',' } else { '.' };
            if digits.contains(other) {
                let (whole, decimals) = digits.rsplit_once(last)?;
                format!("{}.{decimals}", ungrouped(whole, other)?)
            } else if digits.matches(last).count() > 1 || last == separators().group {
                match ungrouped(digits, last) {
                    Some(whole) => whole,
                    // No thousands, so it can only separate decimals.
                    None => digits.replace(last, "."),
                }
            } else {
                digits.replace(last, ".")
            }
        }
    };
    format!("{sign}{plain}").parse().ok()
}

fn without_symbols(input: &str) -> String {
    input
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '€' | '$' | '£'))
        .map(|c| if c == '−' { '-' } else { c })
        .collect()
}

/// How an amount was read that would be another one in the other language.
#[derive(Debug, Clone, PartialEq)]
pub enum Unclear {
    /// `15,000` in English. Holds how to type the decimal number.
    Thousands(Decimal, String),
    /// `15.000` in English. Holds how to type the thousands.
    Decimals(Decimal, String),
}

/// `None` if the input is no amount or can only be read one way.
pub fn unclear_amount(input: &str) -> Option<Unclear> {
    let value = parse_amount(input)?;
    let text = without_symbols(input);
    let digits = text.trim_start_matches(['+', '-']);
    let separator = digits.chars().find(|c| matches!(c, '.' | ','))?;
    if digits.matches(separator).count() > 1 {
        return None;
    }
    ungrouped(digits, separator)?;
    let thousand = Decimal::ONE_THOUSAND;
    Some(if separator == separators().group {
        Unclear::Thousands(value, number(value / thousand))
    } else {
        Unclear::Decimals(value, number(value.checked_mul(thousand)?))
    })
}

/// `15.000` or `1.250.000` without the separators, if they can only be
/// thousands separators.
fn ungrouped(digits: &str, separator: char) -> Option<String> {
    let mut parts = digits.split(separator);
    let first = parts.next()?;
    let numeric = |p: &str| p.chars().all(|c| c.is_ascii_digit());
    // `0.125` is a decimal, never a grouped thousand.
    let valid = (1..=3).contains(&first.len())
        && numeric(first)
        && !first.starts_with('0')
        && parts.all(|p| p.len() == 3 && numeric(p));
    valid.then(|| digits.replace(separator, ""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    fn eur(s: &str) -> Money {
        Money::new(d(s), Currency::EUR)
    }

    #[test]
    fn money_is_written_as_usual_in_each_language() {
        let chf = Money::new(d("1234.5"), "CHF".parse().unwrap());
        assert_eq!(money(&eur("-1234.5")), "−€1,234.50");
        assert_eq!(money(&chf), "CHF 1,234.50");
        assert_eq!(short_money(&eur("2500")), "€2,500");
        assert_eq!(short_money(&eur("100.10")), "€100.10");
        assert_eq!(short_totals(&[]), "€0");
        assert_eq!(totals(&[]), "€0.00");
        assert_eq!(percent(&number(d("-2.75"))), "−2.75%");

        Language::German.make_current();
        assert_eq!(money(&eur("-1234.5")), "−1.234,50 €");
        assert_eq!(money(&chf), "1.234,50 CHF");
        assert_eq!(short_money(&eur("2500")), "2.500 €");
        assert_eq!(short_money(&eur("100.10")), "100,10 €");
        assert_eq!(short_totals(&[]), "0 €");
        assert_eq!(totals(&[]), "0,00 €");
        assert_eq!(percent(&number(d("2.75"))), "2,75 %");
    }

    #[test]
    fn dates_leave_no_doubt_about_day_and_month() {
        let day: ferrofolio_types::NaiveDate = "2026-03-04".parse().unwrap();
        let text = || {
            (
                day.format(date_format()).to_string(),
                day.format(day_format()).to_string(),
            )
        };
        assert_eq!(text(), ("4 Mar 2026".into(), "4 Mar".into()));
        Language::German.make_current();
        assert_eq!(text(), ("04.03.2026".into(), "04.03.".into()));
    }

    #[test]
    fn unmistakable_amounts_are_read_in_every_language() {
        for language in Language::ALL {
            language.make_current();
            for (text, value) in [
                ("1.234,56", "1234.56"),
                ("1,234.56", "1234.56"),
                ("1.250.000", "1250000"),
                ("1,250,000", "1250000"),
                ("1.250.000,5", "1250000.5"),
                ("1234.56", "1234.56"),
                ("1234,56", "1234.56"),
                ("12.5", "12.5"),
                ("12,50", "12.5"),
                ("0.125", "0.125"),
                ("0,125", "0.125"),
                ("−50 €", "-50"),
                ("-€1,234.56", "-1234.56"),
                ("+1.234,56", "1234.56"),
                ("+1,250,000", "1250000"),
            ] {
                assert_eq!(parse_amount(text), Some(d(value)), "{language:?}: {text}");
            }
            for text in [
                "abc", "", "1.2.3", "1,2,3", "12.34,5", "1,23,4.5", "+-1", "-+1", "+",
            ] {
                assert_eq!(parse_amount(text), None, "{language:?}: {text}");
            }
        }
    }

    #[test]
    fn thousands_depend_on_the_language() {
        assert_eq!(parse_amount("15,000"), Some(d("15000")));
        assert_eq!(parse_amount("+15,000"), Some(d("15000")));
        assert_eq!(parse_amount("15.000"), Some(d("15")));
        Language::German.make_current();
        assert_eq!(parse_amount("15.000"), Some(d("15000")));
        assert_eq!(parse_amount("+15.000"), Some(d("15000")));
        assert_eq!(parse_amount("15,000"), Some(d("15")));
    }

    #[test]
    fn amounts_with_two_readings_say_how_to_type_the_other() {
        let thousands = |v, other: &str| Some(Unclear::Thousands(d(v), other.to_owned()));
        let decimals = |v, other: &str| Some(Unclear::Decimals(d(v), other.to_owned()));
        Language::English.make_current();
        assert_eq!(unclear_amount("15,000"), thousands("15000", "15"));
        assert_eq!(unclear_amount("€ 1,234"), thousands("1234", "1.234"));
        assert_eq!(unclear_amount("-15.000"), decimals("-15.000", "-15000"));
        Language::German.make_current();
        assert_eq!(unclear_amount("15.000"), thousands("15000", "15"));
        assert_eq!(unclear_amount("1,234"), decimals("1.234", "1234"));
        for language in Language::ALL {
            language.make_current();
            for clear in [
                "",
                "x",
                "15000",
                "12,5",
                "12.50",
                "0.125",
                "0,125",
                "1.234,56",
                "1,234,567",
                "1234.567",
                "1.0e28",
                "1,0e28",
                "1.2e03",
            ] {
                assert_eq!(unclear_amount(clear), None, "{clear}");
            }
        }
    }

    #[test]
    fn values_to_edit_are_read_back_unchanged() {
        for language in Language::ALL {
            language.make_current();
            for v in ["1.125", "0.004", "1234.5", "-7", "1234", "2500"] {
                assert_eq!(parse_amount(&edit_amount(d(v))), Some(d(v)), "{language:?}: {v}");
                assert_eq!(
                    parse_amount(&short_amount(d(v).round_dp(2))),
                    Some(d(v).round_dp(2))
                );
            }
        }
    }
}
