// SPDX-License-Identifier: AGPL-3.0-only

//! `GET /api/v1/templates` and `GET /api/v1/templates/fields`, ported from
//! `ferrofolio/infrastructure/controller/routes/get_templates.py` and
//! `get_template_fields_route.py`.
//!
//! The templates of a type, each stored field as the products of the template
//! define it, and the static table of every field a template can name. A
//! template stored in a form Python's writer does not produce is passed on.

use axum::extract::{Request, State};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use core_app::ports::ReadError;
use core_app::use_cases::get_templates::{EffectiveTemplate, GetTemplates};
use core_domain::template::{EffectiveTemplatedField, TemplateDefault};
use core_domain::template_fields::{
    FieldDefault, TemplateField, TemplateFieldType, all_template_fields,
};
use core_domain::template_type::TemplateType;
use infra_db::Database;
use infra_db::templates::TemplateRepository;
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::pycompat;
use crate::routes::database::{self, Reply};
use crate::routes::pyjson::{amount, respond};

pub const PATH: &str = "/api/v1/templates";
pub const FIELDS_PATH: &str = "/api/v1/templates/fields";

/// `GET /api/v1/templates`: the templates of a type.
pub async fn get_templates(State(state): State<AppState>, request: Request) -> Response {
    database::serve(&state, request, prepare).await
}

/// `GET /api/v1/templates/fields`: every field of every feature and product.
pub async fn get_template_fields(State(state): State<AppState>, request: Request) -> Response {
    database::serve(&state, request, |_, _| {
        Ok(|_: &Database| match fields_json() {
            Some(body) => Reply::Answer(respond(&body)),
            None => Reply::PassOn("a default a float cannot hold".to_owned()),
        })
    })
    .await
}

/// The route's reading of `type`: required, and a member of `TemplateType`.
fn template_type(query: &str) -> Result<TemplateType, ApiError> {
    let raw = pycompat::query_values(query, "type")
        .into_iter()
        .next()
        .filter(|raw| !raw.is_empty())
        .ok_or_else(|| ApiError::InvalidRequest("Missing type parameter".to_owned()))?;
    TemplateType::from_value(&raw)
        .ok_or_else(|| ApiError::InvalidRequest("Invalid template type".to_owned()))
}

fn prepare(
    _state: &AppState,
    parts: &Parts,
) -> Result<impl FnOnce(&Database) -> Reply + Send + use<>, ApiError> {
    let template_type = template_type(parts.uri.query().unwrap_or_default())?;
    Ok(move |database: &Database| {
        let repository = TemplateRepository::new(database);
        match GetTemplates::new(&repository).execute(template_type) {
            Ok(templates) => match templates
                .iter()
                .map(template_json)
                .collect::<Option<Vec<_>>>()
            {
                Some(body) => Reply::Answer(respond(&Value::Array(body))),
                None => Reply::PassOn("a default a float cannot hold".to_owned()),
            },
            Err(ReadError::Unreadable(reason)) => Reply::PassOn(reason),
            Err(ReadError::Failed(error)) => {
                tracing::error!(%error, "reading the templates failed");
                Reply::Answer(ApiError::Unexpected(error.0).into_response())
            }
        }
    })
}

/// A default of the field table as `jsonify` writes it.
fn field_default_json(value: &FieldDefault) -> Option<Value> {
    match value {
        FieldDefault::Member(member) => Some(Value::String((*member).to_owned())),
        FieldDefault::Decimal(number) => amount(*number),
        FieldDefault::Bool(flag) => Some(Value::Bool(*flag)),
    }
}

/// `_serialize_field(field)` of the templates route.
fn effective_field_json(field: &EffectiveTemplatedField) -> Option<Value> {
    let mut data = Map::new();
    data.insert("field".to_owned(), json!(field.field));
    data.insert("name".to_owned(), json!(field.name));
    data.insert("type".to_owned(), json!(field.r#type.as_str()));
    if field.r#type == TemplateFieldType::Enum
        && let Some(values) = &field.values
    {
        data.insert("enum_values".to_owned(), json!(values));
    }
    if let Some(default) = &field.default_value {
        let value = match default {
            TemplateDefault::Stored(value) => value.clone(),
            TemplateDefault::Field(value) => field_default_json(value)?,
        };
        data.insert("default".to_owned(), value);
    }
    Some(Value::Object(data))
}

fn template_json(effective: &EffectiveTemplate) -> Option<Value> {
    let template = &effective.template;
    Some(json!({
        "id": template.id,
        "name": template.name,
        "feature": template.feature.as_str(),
        "type": template.r#type.as_str(),
        "fields": effective.fields.iter().map(effective_field_json).collect::<Option<Vec<_>>>()?,
        "products": template.products.as_ref().filter(|products| !products.is_empty()).map(
            |products| products.iter().map(|product| product.as_str()).collect::<Vec<_>>()
        ),
    }))
}

/// `_serialize_template_field(field)` of the fields route.
fn template_field_json(field: &TemplateField) -> Option<Value> {
    let mut data = Map::new();
    data.insert("key".to_owned(), json!(field.key));
    data.insert("field".to_owned(), json!(field.field));
    data.insert("type".to_owned(), json!(field.r#type.as_str()));
    data.insert("required".to_owned(), json!(field.required));
    data.insert("disabled_default".to_owned(), json!(field.disabled_default));
    if field.r#type == TemplateFieldType::Enum
        && let Some(field_enum) = field.r#enum
    {
        data.insert("enum_values".to_owned(), json!(field_enum.values()));
    }
    if let Some(alternatives) = field.or_requires.as_ref().filter(|list| !list.is_empty()) {
        data.insert(
            "or_requires".to_owned(),
            json!(
                alternatives
                    .iter()
                    .map(|alternative| alternative.field)
                    .collect::<Vec<_>>()
            ),
        );
    }
    if let Some(template_type) = field.template_type {
        data.insert("template_type".to_owned(), json!(template_type.as_str()));
    }
    if let Some(default) = field
        .default_value
        .as_ref()
        .filter(|value| value.is_truthy())
    {
        data.insert("default".to_owned(), field_default_json(default)?);
    }
    Some(Value::Object(data))
}

/// The answer of the fields route: the groups of each feature by its value.
fn fields_json() -> Option<Value> {
    let mut result = Map::new();
    for (feature, groups) in all_template_fields() {
        let groups = groups
            .iter()
            .map(|group| {
                Some(json!({
                    "feature": group.feature.as_str(),
                    "product": group.product.map(|product| product.as_str()),
                    "fields": group.fields.iter().map(template_field_json).collect::<Option<Vec<_>>>()?,
                    "template_type": group.template_type.map(|template_type| template_type.as_str()),
                }))
            })
            .collect::<Option<Vec<_>>>()?;
        result.insert(feature.as_str().to_owned(), Value::Array(groups));
    }
    Some(Value::Object(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_type_like_the_python_route() {
        let error = |query: &str| match template_type(query) {
            Err(ApiError::InvalidRequest(message)) => message,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            template_type("type=IMPORT&type=x"),
            Ok(TemplateType::Import)
        );
        assert_eq!(error(""), "Missing type parameter");
        assert_eq!(error("type="), "Missing type parameter");
        assert_eq!(error("type=export"), "Invalid template type");
    }
}
