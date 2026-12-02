// SPDX-License-Identifier: AGPL-3.0-only

//! `POST /api/v1/templates`, `PUT /api/v1/templates` and
//! `DELETE /api/v1/templates/<template_id>`, ported from
//! `ferrofolio/infrastructure/controller/routes/create_template.py`,
//! `update_template.py`, `delete_template.py` and
//! `infrastructure/controller/mappers/template_mapper.py`.
//!
//! The body is read field by field in the mapper's order, and the first
//! `KeyError`, `ValueError` or `TypeError` answered with Python's message. A value
//! Python reads with messages or coercions of its own (pydantic, `str()` of a list
//! or a number, `UUID()` of a number) passes the request on, as does a default
//! that is a list or a dict, whose keys Python stores in the order of the request.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::Response;
use core_app::use_cases::write_templates::{CreateTemplate, DeleteTemplate, UpdateTemplate};
use core_domain::Uuid;
use core_domain::entity::Feature;
use core_domain::global_position::ProductType;
use core_domain::template::{Template, TemplatedField};
use core_domain::template_fields::all_template_fields;
use core_domain::template_type::TemplateType;
use infra_db::Database;
use infra_db::templates::{TemplateRepository, default_json};
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::pycompat;
use crate::routes::database::{self, Access, Prepared, WriteReply, json_value};
use crate::routes::flow_writes::Stop;
use crate::routes::writes::{RandomIds, json_answer, no_content, path_param, python_uuid, refused};

pub const PATH: &str = "/api/v1/templates";
pub const TEMPLATE_PATH: &str = "/api/v1/templates/<template_id>";

type Work = Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>;

/// `await request.get_json() or {}`: a body that is not JSON, or a falsy one, is
/// an empty object; a truthy value of another type fails with messages Rust
/// leaves to Python.
fn body_object(parts: &Parts, body: &[u8]) -> Result<Map<String, Value>, Stop> {
    match json_value(&parts.headers, body).map_err(Stop::PassOn)? {
        None => Ok(Map::new()),
        Some(Value::Object(object)) => Ok(object),
        Some(value) if !pycompat::truthy(&value) => Ok(Map::new()),
        Some(_) => Err(Stop::PassOn("a body that is not a JSON object".to_owned())),
    }
}

/// `body[key]`.
fn required<'b>(body: &'b Map<String, Value>, key: &str) -> Result<&'b Value, Stop> {
    pycompat::required(body, key).map_err(Stop::Invalid)
}

/// `str(value)` in a message, for a string or `None`; other types pass on.
fn shown(value: &Value) -> Result<String, Stop> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Null => Ok("None".to_owned()),
        _ => Err(Stop::PassOn("str() of a value of another type".to_owned())),
    }
}

/// `Enum(value)`, or the mapper's message with every valid value.
fn member<T: Copy>(
    value: &Value,
    what: &str,
    all: &[T],
    as_str: fn(T) -> &'static str,
    parse: fn(&str) -> Option<T>,
) -> Result<T, Stop> {
    if let Some(member) = value.as_str().and_then(parse) {
        return Ok(member);
    }
    let valid: Vec<&str> = all.iter().map(|member| as_str(*member)).collect();
    Err(Stop::Invalid(format!(
        "Invalid {what} '{}'. Valid values: {}",
        shown(value)?,
        valid.join(", ")
    )))
}

/// Whether `FIELDS_BY_NAME` has the field.
fn is_known_field(name: &str) -> bool {
    all_template_fields()
        .iter()
        .flat_map(|(_, groups)| groups.iter())
        .flat_map(|group| group.fields.iter())
        .any(|field| field.field == name)
}

/// `map_template(body, template_id)`.
fn map_template(body: &Map<String, Value>, id: String) -> Result<Template, Stop> {
    let name = required(body, "name")?;
    let feature = member(
        required(body, "feature")?,
        "feature",
        Feature::ALL,
        Feature::as_str,
        Feature::from_value,
    )?;
    let template_type = member(
        required(body, "type")?,
        "type",
        TemplateType::ALL,
        TemplateType::as_str,
        TemplateType::from_value,
    )?;

    let entries: &[Value] = match body.get("fields") {
        None => &[],
        Some(Value::Array(entries)) => entries,
        Some(Value::Null) => {
            return Err(Stop::Invalid(
                "'NoneType' object is not iterable".to_owned(),
            ));
        }
        Some(_) => return Err(Stop::PassOn("fields that are not a list".to_owned())),
    };
    let mut fields = Vec::with_capacity(entries.len());
    for entry in entries {
        let Value::Object(entry) = entry else {
            return Err(Stop::PassOn("a field that is not an object".to_owned()));
        };
        let field = match entry.get("field") {
            Some(value) if !pycompat::truthy(value) => None,
            None => None,
            Some(Value::String(field)) => Some(field),
            Some(_) => return Err(Stop::PassOn("a field key of another type".to_owned())),
        };
        let Some(field) = field else {
            return Err(Stop::Invalid("Field missing 'field' property".to_owned()));
        };
        if !is_known_field(field) {
            return Err(Stop::Invalid(format!("Unknown field key: {field}")));
        }
        // `TemplatedField(name: Optional[str])` is validated by pydantic.
        let name = match entry.get("custom_name") {
            None | Some(Value::Null) => None,
            Some(Value::String(name)) => Some(name.clone()),
            Some(_) => return Err(Stop::PassOn("a custom name pydantic reads".to_owned())),
        };
        let default_value = match entry.get("default") {
            None | Some(Value::Null) => None,
            Some(value) => {
                if default_json(value).is_none() {
                    return Err(Stop::PassOn(
                        "a default Python stores in its own way".to_owned(),
                    ));
                }
                Some(value.clone())
            }
        };
        fields.push(TemplatedField {
            field: field.clone(),
            name,
            default_value,
        });
    }

    let products = match body.get("products") {
        Some(value) if pycompat::truthy(value) => {
            let Value::Array(values) = value else {
                return Err(Stop::PassOn("products that are not a list".to_owned()));
            };
            let mut products = Vec::with_capacity(values.len());
            for value in values {
                let Value::String(text) = value else {
                    return Err(Stop::PassOn("a product of another type".to_owned()));
                };
                products.push(
                    ProductType::from_value(text)
                        .ok_or_else(|| Stop::Invalid(format!("Invalid product type: {text}")))?,
                );
            }
            Some(products)
        }
        _ => None,
    };

    // `Template(name: str)` is validated by pydantic once everything is read.
    let Value::String(name) = name else {
        return Err(Stop::PassOn("a name pydantic reads".to_owned()));
    };
    Ok(Template {
        id,
        name: name.clone(),
        feature,
        r#type: template_type,
        fields,
        products,
    })
}

/// `POST /api/v1/templates`.
pub async fn create_template(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Write, |_, parts, body| {
        let template =
            match body_object(parts, body).and_then(|body| map_template(&body, String::new())) {
                Ok(template) => template,
                Err(stop) => return stop.prepared(),
            };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let templates = TemplateRepository::at(database, now);
            match (CreateTemplate {
                templates: &templates,
                ids: &RandomIds,
            })
            .execute(template)
            {
                Ok(()) => WriteReply::Commit(no_content()),
                Err(refusal) => refused(refusal),
            }
        }) as Work)
    })
    .await
}

/// `UUID(body["id"])`, then the mapper.
fn update_body(body: &Map<String, Value>) -> Result<(Uuid, Template), Stop> {
    let id = match required(body, "id")? {
        Value::String(text) => python_uuid(text).map_err(Stop::Invalid)?,
        // `UUID()` of another type fails with messages Rust leaves to Python.
        _ => return Err(Stop::PassOn("an id that is not a string".to_owned())),
    };
    Ok((id, map_template(body, id.to_string())?))
}

/// `PUT /api/v1/templates`.
pub async fn update_template(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Write, |_, parts, body| {
        let (id, template) = match body_object(parts, body).and_then(|body| update_body(&body)) {
            Ok(read) => read,
            Err(stop) => return stop.prepared(),
        };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let templates = TemplateRepository::at(database, now);
            match (UpdateTemplate {
                templates: &templates,
            })
            .execute(&template, id)
            {
                Ok(()) => WriteReply::Commit(no_content()),
                Err(refusal) => refused(refusal),
            }
        }) as Work)
    })
    .await
}

/// `DELETE /api/v1/templates/<template_id>`: deletes the template, if there is
/// one, and answers `204` either way.
pub async fn delete_template(State(state): State<AppState>, request: Request) -> Response {
    let template_id = path_param(&request, 0);
    database::serve_body(&state, request, Access::Write, move |_, _, _| {
        let Some(template_id) = template_id else {
            return Prepared::PassOn("a request without its path".to_owned());
        };
        let Ok(id) = python_uuid(&template_id) else {
            return Prepared::answer(json_answer(
                StatusCode::BAD_REQUEST,
                &json!({"code": "INVALID_REQUEST", "message": "Invalid UUID format"}),
            ));
        };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let templates = TemplateRepository::at(database, now);
            match (DeleteTemplate {
                templates: &templates,
            })
            .execute(id)
            {
                Ok(()) => WriteReply::Commit(no_content()),
                Err(refusal) => refused(refusal),
            }
        }) as Work)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(body: Value) -> Result<Template, String> {
        let Value::Object(body) = body else {
            unreachable!()
        };
        map_template(&body, String::new()).map_err(|stop| match stop {
            Stop::Invalid(message) => format!("400 {message}"),
            Stop::PassOn(reason) => format!("pass on: {reason}"),
        })
    }

    #[test]
    fn maps_templates_like_the_python_mapper() {
        let template = read(json!({
            "name": "T", "feature": "POSITION", "type": "IMPORT",
            "fields": [{"field": "type", "custom_name": "Art", "default": "ETF"}],
            "products": ["STOCK_ETF"],
        }))
        .unwrap();
        assert_eq!(template.products, Some(vec![ProductType::StockEtf]));
        assert_eq!(template.fields[0].default_value, Some(json!("ETF")));
        assert_eq!(read(json!({})).unwrap_err(), "400 'name'");
        assert_eq!(
            read(json!({"name": "T", "feature": "X"})).unwrap_err(),
            "400 Invalid feature 'X'. Valid values: POSITION, AUTO_CONTRIBUTIONS, TRANSACTIONS, HISTORIC"
        );
        assert_eq!(
            read(json!({"name": 5, "feature": "POSITION", "type": "IMPORT", "fields": [{"field": ""}]}))
                .unwrap_err(),
            "400 Field missing 'field' property"
        );
        assert_eq!(
            read(json!({"name": 5, "feature": "POSITION", "type": "IMPORT"})).unwrap_err(),
            "pass on: a name pydantic reads"
        );
        assert_eq!(
            read(json!({"name": "T", "feature": "POSITION", "type": "IMPORT", "fields": null}))
                .unwrap_err(),
            "400 'NoneType' object is not iterable"
        );
        assert_eq!(
            read(json!({"name": "T", "feature": "POSITION", "type": "IMPORT", "products": ["X"]}))
                .unwrap_err(),
            "400 Invalid product type: X"
        );
    }
}
