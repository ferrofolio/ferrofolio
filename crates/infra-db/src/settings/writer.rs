// SPDX-License-Identifier: AGPL-3.0-only

//! The writing half of the settings repository, `SettingsRepository.save` of
//! `ferrofolio/infrastructure/repository/settings/settings_repository.py`: each
//! section as `json.dumps(asdict(section))`, written only when it differs from
//! what is stored, compared as Python compares the parsed JSON with the dict.

use core_app::ports::{ConfigStore, PortError, ReadError};
use core_domain::settings::{
    AiProviderEntry, AutoRefresh, ExternalLabelingConfig, SectionConfig, SettingsSection,
};
use rusqlite::types::ValueRef;
use serde_json::Value;

use crate::Database;
use crate::pyjson::{PyJson, dumps};

/// `SettingsQueries.UPSERT`.
const UPSERT: &str =
    r#"INSERT OR REPLACE INTO settings ("key", value, updated_at) VALUES (?, ?, ?)"#;

/// `SettingsRepository.save`, for one write at `now`.
#[derive(Debug)]
pub struct SettingsWriter<'a> {
    database: &'a Database,
    /// `datetime.now().astimezone().isoformat()`.
    now: String,
}

impl<'a> SettingsWriter<'a> {
    pub fn at(database: &'a Database, now: &str) -> Self {
        SettingsWriter {
            database,
            now: now.to_owned(),
        }
    }

    /// The stored value of a section: `Some(Some(json))` for a value Rust reads,
    /// `Some(None)` for none or one Python fails to read too, `None` for one Rust
    /// leaves to Python.
    fn stored(&self, key: SettingsSection) -> Result<Option<Option<Value>>, ReadError> {
        let failed = |error: rusqlite::Error| ReadError::Failed(PortError(error.to_string()));
        let mut statement = self
            .database
            .connection
            .prepare(r#"SELECT "key", value, updated_at FROM settings WHERE "key" IN (?)"#)
            .map_err(failed)?;
        let mut rows = statement.query([key.value()]).map_err(failed)?;
        // `{row["key"]: ... for row in rows}`: the last row of the key counts.
        let mut found: Option<Option<Value>> = Some(None);
        while let Some(row) = rows.next().map_err(failed)? {
            found = match row.get_ref(1).map_err(failed)? {
                // `json.loads` of a number fails, and the section counts as changed.
                ValueRef::Null | ValueRef::Integer(_) | ValueRef::Real(_) => Some(None),
                ValueRef::Text(bytes) => match serde_json::from_slice::<Value>(bytes) {
                    Ok(value) => Some(Some(value)),
                    // Python's `json` reads some text serde_json does not (`NaN`,
                    // lone surrogates, deep nesting).
                    Err(_) => None,
                },
                // `json.loads` of bytes guesses their encoding.
                ValueRef::Blob(_) => None,
            };
        }
        Ok(found)
    }
}

/// The key of a section.
fn key_of(section: &SectionConfig) -> SettingsSection {
    match section {
        SectionConfig::General(_) => SettingsSection::General,
        SectionConfig::Data(_) => SettingsSection::Data,
        SectionConfig::Importing(_) => SettingsSection::Importing,
        SectionConfig::Assets(_) => SettingsSection::Assets,
        SectionConfig::Labeling(_) => SettingsSection::Labeling,
        SectionConfig::Ai(_) => SettingsSection::Ai,
    }
}

fn provider(entry: &AiProviderEntry) -> PyJson {
    PyJson::object([
        ("provider", PyJson::str(entry.provider.as_str())),
        ("model", PyJson::str(entry.model.as_str())),
        (
            "upstreamProvider",
            PyJson::optional_str(entry.upstream_provider.as_deref()),
        ),
    ])
}

fn providers(entries: &[AiProviderEntry]) -> PyJson {
    PyJson::List(entries.iter().map(provider).collect())
}

fn auto_refresh(value: &AutoRefresh) -> PyJson {
    PyJson::object([
        ("mode", PyJson::str(value.mode.value())),
        ("max_outdated", PyJson::str(value.max_outdated.value())),
        (
            "entities",
            PyJson::List(
                value
                    .entities
                    .iter()
                    .map(|entity| PyJson::object([("id", PyJson::str(entity.id.as_str()))]))
                    .collect(),
            ),
        ),
    ])
}

fn external(value: &ExternalLabelingConfig) -> PyJson {
    PyJson::object([
        ("enabled", PyJson::Bool(value.enabled)),
        ("providers", providers(&value.providers)),
        ("autoRun", PyJson::Bool(value.auto_run)),
        ("minConfidence", PyJson::Int(value.min_confidence)),
        ("maxPerRun", PyJson::Int(value.max_per_run)),
        (
            "examples",
            PyJson::object([
                ("enabled", PyJson::Bool(value.examples.enabled)),
                ("count", PyJson::Int(value.examples.count)),
                (
                    "origins",
                    PyJson::strings(value.examples.origins.iter().map(|origin| origin.value())),
                ),
            ]),
        ),
        (
            "instructions",
            PyJson::optional_str(value.instructions.as_deref()),
        ),
    ])
}

/// `_json_safe(asdict(section))`, with the fields in the order of the dataclass.
pub fn section_json(section: &SectionConfig) -> PyJson {
    match section {
        SectionConfig::General(general) => PyJson::object([
            (
                "defaultCurrency",
                PyJson::str(general.default_currency.as_str()),
            ),
            (
                "defaultCommodityWeightUnit",
                PyJson::str(general.default_commodity_weight_unit.as_str()),
            ),
            ("editMode", PyJson::str(general.edit_mode.value())),
        ]),
        SectionConfig::Data(data) => {
            PyJson::object([("autoRefresh", auto_refresh(&data.auto_refresh))])
        }
        SectionConfig::Importing(importing) => PyJson::object([(
            "ai",
            PyJson::object([
                ("providers", providers(&importing.ai.providers)),
                (
                    "instructions",
                    PyJson::optional_str(importing.ai.instructions.as_deref()),
                ),
            ]),
        )]),
        SectionConfig::Assets(assets) => PyJson::object([
            (
                "crypto",
                PyJson::object([
                    ("stablecoins", PyJson::strings(&assets.crypto.stablecoins)),
                    (
                        "hideUnknownTokens",
                        PyJson::Bool(assets.crypto.hide_unknown_tokens),
                    ),
                ]),
            ),
            (
                "accounts",
                PyJson::object([(
                    "exclusions",
                    PyJson::List(
                        assets
                            .accounts
                            .exclusions
                            .iter()
                            .map(|exclusion| {
                                PyJson::object([
                                    ("type", PyJson::str("IBAN")),
                                    ("value", PyJson::str(exclusion.value())),
                                ])
                            })
                            .collect(),
                    ),
                )]),
            ),
        ]),
        SectionConfig::Labeling(labeling) => {
            PyJson::object([("external", external(&labeling.external))])
        }
        SectionConfig::Ai(ai) => PyJson::object([("providers", providers(&ai.providers))]),
    }
}

/// A number as Python compares it with an `int`: `bool` counts as 0 or 1.
enum Number {
    Int(i128),
    Float(f64),
}

fn number(value: &Value) -> Option<Number> {
    match value {
        Value::Bool(flag) => Some(Number::Int(i128::from(*flag))),
        Value::Number(number) => {
            let text = number.to_string();
            if text.contains(['.', 'e', 'E']) {
                number.as_f64().map(Number::Float)
            } else {
                // An integer beyond 128 bits equals no `int` of a section.
                Some(text.parse().map_or(Number::Float(f64::NAN), Number::Int))
            }
        }
        _ => None,
    }
}

/// `stored == section`, as Python compares the parsed JSON with the dict:
/// booleans, integers and floats by value, dicts regardless of order.
pub fn python_equal(stored: &Value, new: &PyJson) -> bool {
    match new {
        PyJson::Null => stored.is_null(),
        PyJson::Bool(_) | PyJson::Int(_) => {
            let expected = match new {
                PyJson::Bool(flag) => i128::from(*flag),
                PyJson::Int(int) => i128::from(*int),
                _ => return false,
            };
            match number(stored) {
                Some(Number::Int(value)) => value == expected,
                // A float equals an int when it has the same value exactly.
                Some(Number::Float(value)) => {
                    value.fract() == 0.0 && value.abs() < 1.0e30 && value as i128 == expected
                }
                None => false,
            }
        }
        PyJson::Str(text) => stored.as_str() == Some(text.as_str()),
        // The settings hold no numbers written as text; only templates write them.
        PyJson::Number(_) => false,
        PyJson::List(items) => stored.as_array().is_some_and(|stored| {
            stored.len() == items.len()
                && stored
                    .iter()
                    .zip(items)
                    .all(|(stored, item)| python_equal(stored, item))
        }),
        PyJson::Object(fields) => stored.as_object().is_some_and(|stored| {
            stored.len() == fields.len()
                && fields.iter().all(|(key, item)| {
                    stored
                        .get(key)
                        .is_some_and(|stored| python_equal(stored, item))
                })
        }),
    }
}

impl ConfigStore for SettingsWriter<'_> {
    fn save(&self, sections: &[SectionConfig]) -> Result<bool, ReadError> {
        // `settings_to_sections` in the order of `SECTION_TYPES`.
        let mut ordered: Vec<(SettingsSection, PyJson)> = sections
            .iter()
            .map(|section| (key_of(section), section_json(section)))
            .collect();
        ordered.sort_by_key(|(key, _)| *key);
        ordered.dedup_by_key(|(key, _)| *key);
        let mut changed: Vec<(SettingsSection, PyJson)> = Vec::new();
        for (key, section) in ordered {
            match self.stored(key)? {
                None => {
                    return Err(ReadError::Unreadable(
                        "a stored settings section".to_owned(),
                    ));
                }
                Some(Some(stored)) if python_equal(&stored, &section) => {}
                Some(_) => changed.push((key, section)),
            }
        }
        if changed.is_empty() {
            return Ok(false);
        }
        for (key, section) in &changed {
            self.database
                .execute(
                    UPSERT,
                    rusqlite::params![key.value(), dumps(section), self.now],
                )
                .map_err(|error| ReadError::Failed(PortError(error.to_string())))?;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn compares_like_python() {
        let section = PyJson::object([
            ("enabled", PyJson::Bool(true)),
            ("count", PyJson::Int(20)),
            ("name", PyJson::Null),
            ("list", PyJson::strings(["a"])),
        ]);
        assert!(python_equal(
            &json!({"list": ["a"], "count": 20.0, "enabled": 1, "name": null}),
            &section
        ));
        assert!(!python_equal(
            &json!({"list": ["a"], "count": 20, "enabled": true}),
            &section
        ));
        assert!(!python_equal(
            &json!({"list": ["a"], "count": "20", "enabled": true, "name": null}),
            &section
        ));
        assert!(!python_equal(
            &json!({"list": ["a"], "count": 20.5, "enabled": true, "name": null}),
            &section
        ));
    }
}
