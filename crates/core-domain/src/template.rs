// SPDX-License-Identifier: AGPL-3.0-only

//! Import and export templates, `ferrofolio/domain/template.py`: the stored
//! templates, the effective field each named field becomes for the products the
//! template covers, and the validation of the defaults a template sets.

use serde_json::Value;

use crate::currency_symbols::CURRENCY_CODES;
use crate::dezimal::Dezimal;
use crate::entity::Feature;
use crate::global_position::ProductType;
use crate::pyrepr::{PyInt, py_int, repr_float};
use crate::template_fields::{
    FieldDefault, TemplateField, TemplateFieldType, template_field_matrix,
};
use crate::template_type::TemplateType;

/// The default of a field as a template stores it, untyped JSON that the
/// template's writer took from a request, or the default of the field table.
#[derive(Debug, Clone, PartialEq)]
pub enum TemplateDefault {
    /// A value of the stored template, as `json.loads` gives it.
    Stored(serde_json::Value),
    /// The default of the field table.
    Field(FieldDefault),
}

/// `TemplatedField`: a field of a stored template, with its custom name and
/// default.
#[derive(Debug, Clone, PartialEq)]
pub struct TemplatedField {
    pub field: String,
    pub name: Option<String>,
    pub default_value: Option<serde_json::Value>,
}

/// `EffectiveTemplatedField`: a field of a template as the products it covers
/// define it.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectiveTemplatedField {
    pub field: String,
    pub r#type: TemplateFieldType,
    pub name: Option<String>,
    pub required: bool,
    pub values: Option<Vec<&'static str>>,
    pub default_value: Option<TemplateDefault>,
    pub or_requires: Option<Vec<&'static str>>,
}

/// `Template` as it is read, with the fields it stores.
#[derive(Debug, Clone, PartialEq)]
pub struct Template {
    /// `str(UUID)` of the stored id.
    pub id: String,
    pub name: String,
    pub feature: Feature,
    pub r#type: TemplateType,
    pub fields: Vec<TemplatedField>,
    pub products: Option<Vec<ProductType>>,
}

/// Python's truth value of untyped JSON.
pub fn json_truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(flag) => *flag,
        // `json.loads` reads a number with a fraction or an exponent as a float,
        // which may underflow to zero, and any other as an exact integer.
        serde_json::Value::Number(number) => {
            let text = number.to_string();
            if text.contains(['.', 'e', 'E']) {
                !text.parse::<f64>().is_ok_and(|float| float == 0.0)
            } else {
                text.trim_start_matches('-')
                    .bytes()
                    .any(|digit| digit != b'0')
            }
        }
        serde_json::Value::String(text) => !text.is_empty(),
        serde_json::Value::Array(items) => !items.is_empty(),
        serde_json::Value::Object(fields) => !fields.is_empty(),
    }
}

/// The order of `EffectiveTemplatedField` types `get_effective_field` tries.
const TYPE_PRECEDENCE: [TemplateFieldType; 7] = [
    TemplateFieldType::Text,
    TemplateFieldType::Enum,
    TemplateFieldType::Currency,
    TemplateFieldType::Decimal,
    TemplateFieldType::Integer,
    TemplateFieldType::Datetime,
    TemplateFieldType::Date,
];

/// `tuple(dict.fromkeys(req.field for f in fields if f.or_requires for req in
/// f.or_requires))` for the fields in the given order.
fn or_requires_in(fields: &[&TemplateField]) -> Vec<&'static str> {
    let mut names: Vec<&'static str> = Vec::new();
    for field in fields {
        for required in field.or_requires.iter().flatten() {
            if !names.contains(&required.field) {
                names.push(required.field);
            }
        }
    }
    names
}

/// `get_effective_field(field, custom_name, default, template)`.
///
/// The candidates are the distinct definitions of the field in the products the
/// template covers, in the order of `TEMPLATE_FIELD_MATRIX` (the order in which
/// the field table lists the products); where they differ, the first decides the
/// default and the order of the alternatives, as in Python.
pub fn get_effective_field(
    field: &str,
    custom_name: Option<&str>,
    default: Option<&serde_json::Value>,
    template: &Template,
) -> Option<EffectiveTemplatedField> {
    // Distinct fields, compared by every attribute, in the matrix's order.
    let mut fields: Vec<&'static TemplateField> = Vec::new();
    for (product, product_fields) in template_field_matrix(template.feature) {
        let covered = match (product, &template.products) {
            (None, _) | (_, None) => true,
            (Some(product), Some(products)) => products.is_empty() || products.contains(&product),
        };
        if !covered {
            continue;
        }
        for specific in product_fields {
            if specific.field == field && !fields.contains(&specific) {
                fields.push(specific);
            }
        }
    }
    if fields.is_empty() {
        return None;
    }

    let effective_type = TYPE_PRECEDENCE
        .into_iter()
        .find(|field_type| {
            fields
                .iter()
                .any(|candidate| candidate.r#type == *field_type)
        })
        .unwrap_or(TemplateFieldType::Boolean);

    let values = (effective_type == TemplateFieldType::Enum).then(|| {
        let mut values: Vec<&'static str> = Vec::new();
        for candidate in &fields {
            if candidate.r#type == TemplateFieldType::Enum
                && let Some(field_enum) = candidate.r#enum
            {
                for value in field_enum.values() {
                    if !values.contains(&value) {
                        values.push(value);
                    }
                }
            }
        }
        values.sort_unstable();
        values
    });

    let default_value = match default {
        Some(default) if json_truthy(default) => Some(TemplateDefault::Stored(default.clone())),
        _ => fields
            .iter()
            .find_map(|candidate| candidate.default_value.clone())
            .map(TemplateDefault::Field),
    };

    let required = fields.iter().any(|candidate| candidate.required);
    let or_requires = or_requires_in(&fields);

    Some(EffectiveTemplatedField {
        field: field.to_owned(),
        r#type: effective_type,
        name: custom_name.map(str::to_owned),
        required,
        values,
        default_value,
        or_requires: (!or_requires.is_empty()).then_some(or_requires),
    })
}

/// Why `validate_template_default_values` refuses a template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DefaultValueError {
    /// `InvalidTemplateDefaultValue`: its message.
    Invalid(String),
    /// A default Python reads with a library whose answer Rust does not reproduce
    /// here, such as `str()` of a list or `Decimal()` of a text Rust's `Dezimal`
    /// does not hold.
    NeedsPython(&'static str),
}

/// `str(value)` of the Python object a JSON default is read into.
fn python_str(value: &Value) -> Result<String, DefaultValueError> {
    match value {
        Value::Null => Ok("None".to_owned()),
        Value::Bool(true) => Ok("True".to_owned()),
        Value::Bool(false) => Ok("False".to_owned()),
        Value::String(text) => Ok(text.clone()),
        Value::Number(number) => {
            let token = number.to_string();
            if !token.contains(['.', 'e', 'E']) {
                // An exact `int`, which has no negative zero.
                return Ok(if token == "-0" { "0".to_owned() } else { token });
            }
            match number.as_f64() {
                Some(float) if float.is_finite() => Ok(repr_float(float)),
                _ => Err(DefaultValueError::NeedsPython("a float beyond its range")),
            }
        }
        Value::Array(_) | Value::Object(_) => {
            Err(DefaultValueError::NeedsPython("str() of a list or a dict"))
        }
    }
}

/// Whether a JSON number is a float in Python, read with a fraction or exponent.
fn is_float(value: &Value) -> bool {
    matches!(value, Value::Number(number) if number.to_string().contains(['.', 'e', 'E']))
}

/// The reason a default of the effective field's type is invalid, `None` for a
/// valid one.
fn default_problem(
    field: &EffectiveTemplatedField,
    value: &Value,
) -> Result<Option<String>, DefaultValueError> {
    let shown = || python_str(value);
    match field.r#type {
        TemplateFieldType::Date | TemplateFieldType::Datetime => Ok(Some(
            "Default values for DATE and DATETIME types are not supported".to_owned(),
        )),
        TemplateFieldType::Boolean => Ok((!value.is_boolean())
            .then(|| shown().map(|shown| format!("Value '{shown}' is not a valid boolean")))
            .transpose()?),
        TemplateFieldType::Enum => {
            let Some(values) = &field.values else {
                return Ok(Some("ENUM field has no valid values defined".to_owned()));
            };
            let shown = shown()?;
            Ok((!values.contains(&shown.as_str())).then(|| {
                format!(
                    "Value '{shown}' is not in allowed values: {}",
                    values.join(", ")
                )
            }))
        }
        TemplateFieldType::Integer => {
            let valid = match value {
                Value::Bool(_) => false,
                Value::String(text) => match py_int(text) {
                    PyInt::Value(_) => true,
                    PyInt::Invalid => false,
                    // Exact in Python up to 4300 digits, refused beyond.
                    PyInt::OutOfRange => {
                        return Err(DefaultValueError::NeedsPython("a long integer text"));
                    }
                },
                Value::Number(number) if is_float(value) => match number.as_f64() {
                    // `int(float)` must not lose a fractional part.
                    Some(float) if float.is_finite() => float.fract() == 0.0,
                    // `int(inf)` raises `OverflowError`, which is not caught.
                    _ => return Err(DefaultValueError::NeedsPython("int() of infinity")),
                },
                Value::Number(_) => true,
                Value::Null | Value::Array(_) | Value::Object(_) => false,
            };
            Ok((!valid)
                .then(|| shown().map(|shown| format!("Value '{shown}' is not a valid integer")))
                .transpose()?)
        }
        TemplateFieldType::Decimal => {
            let valid = match value {
                Value::Bool(_) => false,
                // `Dezimal(str(float))` accepts every float, infinities too.
                Value::Number(_) => true,
                // `Decimal(text)` also reads `NaN` and infinities, and more digits
                // than Rust's `Dezimal` holds.
                Value::String(text) => {
                    if Dezimal::from_python_str(text).is_err() {
                        return Err(DefaultValueError::NeedsPython("a decimal text"));
                    }
                    true
                }
                Value::Null | Value::Array(_) | Value::Object(_) => false,
            };
            Ok((!valid)
                .then(|| shown().map(|shown| format!("Value '{shown}' is not a valid decimal")))
                .transpose()?)
        }
        TemplateFieldType::Currency => {
            let shown = shown()?;
            // `str.upper()` follows Python's Unicode tables beyond ASCII.
            if !shown.is_ascii() {
                return Err(DefaultValueError::NeedsPython("a currency beyond ASCII"));
            }
            let upper = shown.to_ascii_uppercase();
            Ok((!CURRENCY_CODES.contains(&upper.as_str()))
                .then(|| format!("Value '{shown}' is not a valid ISO currency code")))
        }
        TemplateFieldType::Text => Ok(None),
    }
}

/// `validate_template_default_values(template)`: every default the template sets
/// must suit the effective type of its field; the first that does not refuses the
/// template with `InvalidTemplateDefaultValue`.
pub fn validate_template_default_values(template: &Template) -> Result<(), DefaultValueError> {
    for templated in &template.fields {
        let Some(default) = templated
            .default_value
            .as_ref()
            .filter(|value| !value.is_null())
        else {
            continue;
        };
        let Some(effective) = get_effective_field(
            &templated.field,
            templated.name.as_deref(),
            Some(default),
            template,
        ) else {
            continue;
        };
        if let Some(reason) = default_problem(&effective, default)? {
            let name = templated
                .name
                .as_deref()
                .filter(|name| !name.is_empty())
                .unwrap_or(&templated.field);
            return Err(DefaultValueError::Invalid(format!(
                "Invalid default value for field '{name}' of type {}: {reason}",
                effective.r#type.as_str()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn template(feature: Feature, products: Option<Vec<ProductType>>) -> Template {
        Template {
            id: String::new(),
            name: String::new(),
            feature,
            r#type: TemplateType::Import,
            fields: Vec::new(),
            products,
        }
    }

    #[test]
    fn effective_fields_follow_python() {
        let accounts = template(Feature::Position, Some(vec![ProductType::Account]));
        let field = get_effective_field("type", None, None, &accounts).unwrap();
        assert_eq!(field.r#type, TemplateFieldType::Enum);
        assert_eq!(
            field.default_value,
            Some(TemplateDefault::Field(FieldDefault::Member("CHECKING")))
        );
        assert!(get_effective_field("nothing", None, None, &accounts).is_none());

        // Several products define a default for `type`: the first product of the
        // matrix, the account, gives it.
        let every = template(Feature::Position, None);
        let field = get_effective_field("type", None, None, &every).unwrap();
        assert_eq!(
            field.default_value,
            Some(TemplateDefault::Field(FieldDefault::Member("CHECKING")))
        );
        // The template's own order of products does not matter.
        let funds_first = template(
            Feature::Position,
            Some(vec![ProductType::Fund, ProductType::StockEtf]),
        );
        let field = get_effective_field("type", None, None, &funds_first).unwrap();
        assert_eq!(
            field.default_value,
            Some(TemplateDefault::Field(FieldDefault::Member("STOCK")))
        );
        let chosen = serde_json::json!("ETF");
        let field = get_effective_field("type", Some("Art"), Some(&chosen), &every).unwrap();
        assert_eq!(field.r#type, TemplateFieldType::Text);
        assert_eq!(field.default_value, Some(TemplateDefault::Stored(chosen)));

        let stocks = template(
            Feature::Transactions,
            Some(vec![ProductType::StockEtf, ProductType::Fund]),
        );
        let name = get_effective_field("name", None, None, &stocks).unwrap();
        assert_eq!(name.or_requires, Some(vec!["isin", "ticker"]));
        assert!(!name.required);
    }
}
