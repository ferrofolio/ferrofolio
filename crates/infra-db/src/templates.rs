// SPDX-License-Identifier: AGPL-3.0-only

//! The template repository, a port of
//! `ferrofolio/infrastructure/repository/templates/template_repository.py`.
//!
//! The fields and products are JSON, which Python reads leniently: text that is
//! not JSON, or products that are not a list, read as none, and an unknown product
//! is skipped. Rust reads them the same way where serde_json reads the text as
//! Python's `json` module does, and leaves the rest to Python, including a field
//! entry pydantic would coerce or reject.

use core_app::ports::{ReadError, TemplatePort, TemplateStore};
use core_domain::Uuid;
use core_domain::global_position::ProductType;
use core_domain::pyrepr::repr_float;
use core_domain::template::{Template, TemplatedField, json_truthy};
use core_domain::template_type::TemplateType;
use rusqlite::ToSql;
use serde_json::Value as Json;

use crate::Database;
use crate::columns::{Columns, sqlite, unreadable};
use crate::position::python_json;
use crate::pyjson::{PyJson, dumps};

/// `TemplateQueries.GET_BY_TYPE`.
const GET_BY_TYPE: &str = "SELECT * FROM templates WHERE type = ?";
/// `TemplateQueries.GET_BY_ID`.
const GET_BY_ID: &str = "SELECT * FROM templates WHERE id = ?";
/// `TemplateQueries.GET_BY_NAME_AND_TYPE`.
const GET_BY_NAME_AND_TYPE: &str = "SELECT * FROM templates WHERE name = ? AND type = ?";
/// `TemplateQueries.INSERT`.
const INSERT: &str = "
        INSERT INTO templates (id, name, feature, type, fields, products, created_at, updated_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?)
    ";
/// `TemplateQueries.UPDATE`.
const UPDATE: &str = "
        UPDATE templates
        SET name = ?, feature = ?, type = ?, fields = ?, products = ?, updated_at = ?
        WHERE id = ?
    ";
/// `TemplateQueries.DELETE_BY_ID`.
const DELETE_BY_ID: &str = "DELETE FROM templates WHERE id = ?";

/// `TemplateRepository`, for one request on the database a login opened.
#[derive(Debug)]
pub struct TemplateRepository<'a> {
    database: &'a Database,
    now: String,
}

impl<'a> TemplateRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        TemplateRepository {
            database,
            now: String::new(),
        }
    }

    /// The repository for a write at `now`, `datetime.now(tzlocal()).isoformat()`.
    pub fn at(database: &'a Database, now: &str) -> Self {
        TemplateRepository {
            database,
            now: now.to_owned(),
        }
    }

    /// The templates the query selects, each as `_map_row` reads it; with
    /// `first`, only the first row, as `fetchone()` reads it.
    fn select(
        &self,
        sql: &str,
        params: &[&dyn ToSql],
        first: bool,
    ) -> Result<Vec<Template>, ReadError> {
        let mut statement = self.database.connection.prepare(sql).map_err(sqlite)?;
        let mut rows = statement.query(params).map_err(sqlite)?;
        let mut templates = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            templates.push(map_row(Columns::new(row))?);
            if first {
                break;
            }
        }
        Ok(templates)
    }
}

/// `_map_row(row)`.
fn map_row(columns: Columns<'_, '_>) -> Result<Template, ReadError> {
    Ok(Template {
        id: columns.uuid("id")?.to_string(),
        name: columns.required_string("name")?,
        feature: columns.enumeration("feature")?,
        r#type: columns.enumeration("type")?,
        fields: fields(columns.text("fields")?)?,
        products: products(columns.text("products")?)?,
    })
}

/// `json.dumps(value)` of a default a request gave: `None` for a value Python
/// writes in a way Rust leaves to it, a float beyond its range (`Infinity`) or a
/// list or dict, whose keys Python keeps in the order of the request.
pub fn default_json(value: &Json) -> Option<PyJson> {
    Some(match value {
        Json::Null => PyJson::Null,
        Json::Bool(flag) => PyJson::Bool(*flag),
        Json::String(text) => PyJson::Str(text.clone()),
        Json::Number(number) => {
            let token = number.to_string();
            if token.contains(['.', 'e', 'E']) {
                let float = number.as_f64().filter(|float| float.is_finite())?;
                PyJson::Number(repr_float(float))
            } else if token == "-0" {
                PyJson::Number("0".to_owned())
            } else {
                PyJson::Number(token)
            }
        }
        Json::Array(_) | Json::Object(_) => return None,
    })
}

/// `_serialize_fields(fields)`: each field with its name and default when they
/// are truthy.
fn serialize_fields(fields: &[TemplatedField]) -> Result<String, ReadError> {
    let mut payload = Vec::with_capacity(fields.len());
    for field in fields {
        let mut entry = vec![("field", PyJson::str(&field.field))];
        if let Some(name) = field.name.as_deref().filter(|name| !name.is_empty()) {
            entry.push(("name", PyJson::str(name)));
        }
        if let Some(default) = field
            .default_value
            .as_ref()
            .filter(|value| json_truthy(value))
        {
            entry.push((
                "default",
                default_json(default).ok_or_else(|| unreadable("a default"))?,
            ));
        }
        payload.push(PyJson::object(entry));
    }
    Ok(dumps(&PyJson::List(payload)))
}

/// `_serialize_products(products)`.
fn serialize_products(products: Option<&[ProductType]>) -> Option<String> {
    let products = products.filter(|products| !products.is_empty())?;
    Some(dumps(&PyJson::strings(
        products.iter().map(|product| product.as_str()),
    )))
}

/// `json.loads(text)`, `None` for text that is not JSON. Python also reads `NaN`,
/// `Infinity` and lone surrogates, and serde_json limits the nesting, so text
/// serde_json rejects counts as not JSON only when it has no letter `N` or `I`,
/// no string and no array or object; any other is left to Python.
fn parse_json(text: &str) -> Result<Option<Json>, ()> {
    match serde_json::from_str::<Json>(text) {
        Ok(value) => Ok(Some(value)),
        Err(error)
            if (error.is_syntax() || error.is_eof())
                && !text.contains(['N', 'I', '"', '[', '{']) =>
        {
            Ok(None)
        }
        Err(_) => Err(()),
    }
}

/// `_deserialize_fields(raw)`.
fn fields(raw: Option<&str>) -> Result<Vec<TemplatedField>, ReadError> {
    let Some(raw) = raw.filter(|raw| !raw.is_empty()) else {
        return Ok(Vec::new());
    };
    // Text that is not JSON reads as no fields.
    let Some(data) = parse_json(raw).map_err(|()| unreadable("fields"))? else {
        return Ok(Vec::new());
    };
    let Json::Array(entries) = data else {
        return Err(unreadable("fields"));
    };
    let mut templated = Vec::new();
    for entry in entries {
        let Json::Object(mut entry) = entry else {
            return Err(unreadable("fields"));
        };
        let field = match entry.remove("field") {
            None | Some(Json::Null) => continue,
            Some(Json::String(field)) => field,
            Some(_) => return Err(unreadable("fields")),
        };
        let name = match entry.remove("name") {
            None | Some(Json::Null) => None,
            Some(Json::String(name)) => Some(name),
            Some(_) => return Err(unreadable("fields")),
        };
        let default_value = match entry.remove("default") {
            None | Some(Json::Null) => None,
            Some(value) => Some(python_json(value).ok_or_else(|| unreadable("fields"))?),
        };
        templated.push(TemplatedField {
            field,
            name,
            default_value,
        });
    }
    Ok(templated)
}

/// `_deserialize_products(raw)`.
fn products(raw: Option<&str>) -> Result<Option<Vec<ProductType>>, ReadError> {
    let Some(raw) = raw.filter(|raw| !raw.is_empty()) else {
        return Ok(None);
    };
    let Some(Json::Array(values)) = parse_json(raw).map_err(|()| unreadable("products"))? else {
        return Ok(None);
    };
    let products: Vec<ProductType> = values
        .iter()
        .filter_map(|value| value.as_str().and_then(ProductType::from_value))
        .collect();
    Ok((!products.is_empty()).then_some(products))
}

impl TemplatePort for TemplateRepository<'_> {
    fn get_by_type(&self, template_type: TemplateType) -> Result<Vec<Template>, ReadError> {
        self.select(GET_BY_TYPE, &[&template_type.as_str()], false)
    }
}

impl TemplateStore for TemplateRepository<'_> {
    fn get_by_id(&self, template_id: Uuid) -> Result<Option<Template>, ReadError> {
        let id = template_id.to_string();
        Ok(self.select(GET_BY_ID, &[&id], true)?.into_iter().next())
    }

    fn get_by_name_and_type(
        &self,
        name: &str,
        template_type: TemplateType,
    ) -> Result<Option<Template>, ReadError> {
        Ok(self
            .select(
                GET_BY_NAME_AND_TYPE,
                &[&name, &template_type.as_str()],
                true,
            )?
            .into_iter()
            .next())
    }

    fn save(&self, template: &Template) -> Result<(), ReadError> {
        self.database
            .execute(
                INSERT,
                rusqlite::params![
                    template.id,
                    template.name,
                    template.feature.as_str(),
                    template.r#type.as_str(),
                    serialize_fields(&template.fields)?,
                    serialize_products(template.products.as_deref()),
                    self.now,
                    self.now,
                ],
            )
            .map_err(crate::write::failed)?;
        Ok(())
    }

    fn update(&self, template: &Template) -> Result<(), ReadError> {
        self.database
            .execute(
                UPDATE,
                rusqlite::params![
                    template.name,
                    template.feature.as_str(),
                    template.r#type.as_str(),
                    serialize_fields(&template.fields)?,
                    serialize_products(template.products.as_deref()),
                    self.now,
                    template.id,
                ],
            )
            .map_err(crate::write::failed)?;
        Ok(())
    }

    fn delete(&self, template_id: Uuid) -> Result<(), ReadError> {
        self.database
            .execute(DELETE_BY_ID, [template_id.to_string()])
            .map_err(crate::write::failed)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_fields_and_products_like_python() {
        assert!(fields(None).unwrap().is_empty());
        assert!(fields(Some("not json")).unwrap().is_empty());
        assert!(fields(Some(r#"[{"field": 5}]"#)).is_err());
        let read = fields(Some(r#"[{"name": "x"}, {"field": "a", "default": 1.50}]"#)).unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].default_value, Some(serde_json::json!(1.5)));
        assert_eq!(products(Some("not json")).unwrap(), None);
        assert_eq!(products(Some(r#""ACCOUNT""#)).unwrap(), None);
        assert_eq!(products(Some("[]")).unwrap(), None);
        assert_eq!(
            products(Some(r#"["CARD", 1, "X", "CARD"]"#)).unwrap(),
            Some(vec![ProductType::Card, ProductType::Card])
        );
    }

    #[test]
    fn writes_fields_like_json_dumps() {
        let field = |name: Option<&str>, default: Option<Json>| TemplatedField {
            field: "type".to_owned(),
            name: name.map(str::to_owned),
            default_value: default,
        };
        let written = serialize_fields(&[
            field(Some(""), Some(serde_json::json!(0))),
            field(Some("Art \u{e9}"), Some(serde_json::json!("ETF"))),
            field(None, Some(serde_json::from_str("1.50").unwrap())),
            field(None, Some(serde_json::from_str("1e16").unwrap())),
            field(None, Some(serde_json::from_str("-0").unwrap())),
            field(None, Some(serde_json::json!(true))),
        ])
        .unwrap();
        assert_eq!(
            written,
            r#"[{"field": "type"}, {"field": "type", "name": "Art \u00e9", "default": "ETF"}, {"field": "type", "default": 1.5}, {"field": "type", "default": 1e+16}, {"field": "type"}, {"field": "type", "default": true}]"#
        );
        assert!(serialize_fields(&[field(None, Some(serde_json::json!([1])))]).is_err());
        assert_eq!(serialize_products(Some(&[])), None);
        assert_eq!(
            serialize_products(Some(&[ProductType::Card])).as_deref(),
            Some(r#"["CARD"]"#)
        );
    }
}
