// SPDX-License-Identifier: AGPL-3.0-only

//! The labeling rules: `GET` and `POST /api/v1/labeling/rules`, `PUT` and
//! `DELETE /api/v1/labeling/rules/<rule_id>`, `POST /api/v1/labeling/rules/preview`
//! and `POST /api/v1/labeling/relabel`, ported from the routes of the same names in
//! `ferrofolio/infrastructure/controller/routes` and `mappers/labeling_mapper.py`.
//!
//! Python reads the rules from the database on every request, as Rust does, so a
//! rule either creates, changes or deletes is read by the next request to either.
//! A rule stored in a form Python's writer does not produce goes to Python
//! (`ReadError::Unreadable`), which reads it with its own coercions. A request whose
//! values Python reads with `int()`, `Decimal`, `str()` of other values or `re`
//! goes to Python too (`writes::Unsupported`), and so does a relabel that asks the
//! external labeling, which calls an AI provider.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use core_app::ports::ReadError;
use core_app::services::transaction_labeler::TransactionLabeler;
use core_app::use_cases::get_labeling_rules::GetLabelingRules;
use core_app::use_cases::relabel_transactions::{RelabelRequest, RelabelTransactions};
use core_app::use_cases::write_labeling_rules::{
    CreateLabelingRule, DeleteLabelingRule, PreviewLabelingRule, RulePorts, SavedLabelingRule,
    UpdateLabelingRule,
};
use core_domain::dates::Date;
use core_domain::labeling::{
    LabelingResult, LabelingRule, LabelingRuleConditions, LabelingRuleKind, RelabelResult,
    TextCondition, TextMatchField, TextMatchOperator, normalize_text_values,
};
use core_domain::transactions::{LabelOrigin, TxType, normalize_iban};
use core_domain::{StrEnum, Uuid};
use infra_db::Database;
use infra_db::labeling::LabelRepository;
use infra_db::labeling_rules::LabelingRuleRepository;
use infra_db::transaction_labels::TransactionLabelRepository;
use infra_db::transactions::TransactionRepository;
use jiff::tz::TimeZone;
use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::error::ApiError;
use crate::gateway::forward;
use crate::pycompat;
use crate::routes::database::{self, Access, Prepared, Reply, WriteReply, json_value};
use crate::routes::transactions::account_json;
use crate::routes::writes::{
    Unsupported, amount, invalid_request, json_answer, new_id, no_content, optional_str,
    path_param, python_uuid, refused,
};

pub const PATH: &str = "/api/v1/labeling/rules";
/// The path of one rule.
pub const RULE_PATH: &str = "/api/v1/labeling/rules/<rule_id>";
pub const PREVIEW_PATH: &str = "/api/v1/labeling/rules/preview";
pub const RELABEL_PATH: &str = "/api/v1/labeling/relabel";

/// `GET /api/v1/labeling/rules`: every rule, enabled or not.
pub async fn get_labeling_rules(State(state): State<AppState>, request: Request) -> Response {
    database::serve(&state, request, prepare).await
}

fn prepare(
    _state: &AppState,
    _parts: &Parts,
) -> Result<impl FnOnce(&Database) -> Reply + Send + use<>, ApiError> {
    Ok(|database: &Database| {
        let repository = LabelingRuleRepository::new(database);
        match GetLabelingRules::new(&repository).execute() {
            Ok(rules) => Reply::Answer(respond(&rules)),
            Err(ReadError::Unreadable(reason)) => Reply::PassOn(reason),
            Err(ReadError::Failed(error)) => {
                tracing::error!(%error, "reading the labeling rules failed");
                Reply::Answer(ApiError::Unexpected(error.0).into_response())
            }
        }
    })
}

/// `date.isoformat()`.
fn iso_date(date: Option<Date>) -> Value {
    date.map_or(Value::Null, |date| {
        Value::String(format!(
            "{:04}-{:02}-{:02}",
            date.year(),
            date.month(),
            date.day()
        ))
    })
}

fn text_json(text: &TextCondition) -> Value {
    json!({
        "values": text.values,
        "operator": text.operator.value(),
        "field": text.field.value(),
    })
}

/// A group of conditions as `jsonify` writes the dataclass; amounts are floats.
pub fn conditions_json(conditions: &LabelingRuleConditions) -> Value {
    let amount = |amount: Option<core_domain::Dezimal>| {
        amount.map_or(Value::Null, |amount| json!(amount.to_f64_for_api()))
    };
    json!({
        "types": conditions
            .types
            .as_ref()
            .map(|types| types.iter().map(|tx_type| tx_type.as_str()).collect::<Vec<_>>()),
        "min_amount": amount(conditions.min_amount),
        "max_amount": amount(conditions.max_amount),
        "currency": conditions.currency,
        "from_date": iso_date(conditions.from_date),
        "to_date": iso_date(conditions.to_date),
        "day_from": conditions.day_from,
        "day_to": conditions.day_to,
        "entities": conditions.entities,
        "text": conditions.text.as_ref().map_or(Value::Null, text_json),
        "max_days": conditions.max_days,
        "ibans": conditions.ibans,
    })
}

pub(crate) fn rule_json(rule: &LabelingRule) -> Value {
    json!({
        "id": rule.id,
        "conditions": rule.conditions.iter().map(conditions_json).collect::<Vec<_>>(),
        "label_ids": rule.label_ids,
        "name": rule.name,
        "enabled": rule.enabled,
        "kind": rule.kind.value(),
    })
}

/// `jsonify(LabelingRules(rules=...))`: sorted keys and a newline.
fn respond(rules: &[LabelingRule]) -> Response {
    let body = json!({ "rules": rules.iter().map(rule_json).collect::<Vec<_>>() });
    ([(CONTENT_TYPE, "application/json")], format!("{body}\n")).into_response()
}

/// What a mapper makes of a request: a value, or Python's error message
/// (`400 INVALID_REQUEST`).
type Mapping<T> = Result<Result<T, String>, Unsupported>;

/// Returns Python's error message from the mapper.
macro_rules! check {
    ($mapped:expr) => {
        match $mapped? {
            Ok(value) => value,
            Err(message) => return Ok(Err(message)),
        }
    };
}

/// `Enum(value)` of a string; any other value is left to Python.
fn member<E: StrEnum>(value: &Value) -> Mapping<E> {
    match value {
        Value::String(text) => {
            Ok(E::from_value(text).ok_or_else(|| pycompat::invalid_enum(value, E::NAME)))
        }
        Value::Null => Ok(Err(pycompat::invalid_enum(value, E::NAME))),
        _ => Err(Unsupported::new("an enum value that is not a string")),
    }
}

/// `_optional_date(value)`: `date.fromisoformat(str(value)[:10])`.
fn optional_date(value: Option<&Value>) -> Mapping<Option<Date>> {
    match value {
        Some(value) if pycompat::truthy(value) => match value {
            Value::String(text) => {
                let head: String = text.chars().take(10).collect();
                Ok(pycompat::iso_date(&head).map(Some))
            }
            _ => Err(Unsupported::new("a date that is not a string")),
        },
        _ => Ok(Ok(None)),
    }
}

/// `_optional_int(value)` of an integer; `int()` of anything else is Python's.
fn optional_int(value: Option<&Value>) -> Result<Option<i64>, Unsupported> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(i64::from(*flag))),
        Some(Value::Number(number)) if !number.to_string().contains(['.', 'e', 'E']) => number
            .as_i64()
            .map(Some)
            .ok_or_else(|| Unsupported::new("an integer beyond 64 bits")),
        Some(_) => Err(Unsupported::new("int() of a value that is not an integer")),
    }
}

/// `_optional_dezimal(value)`.
fn optional_amount(value: Option<&Value>) -> Result<Option<core_domain::Dezimal>, Unsupported> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(value) => amount(value).map(Some),
    }
}

/// `_uuid_list(values)`: the ids without repetitions, or `None` for none.
fn uuid_list(values: Option<&Value>) -> Mapping<Option<Vec<Uuid>>> {
    let Some(values) = values.filter(|values| pycompat::truthy(values)) else {
        return Ok(Ok(None));
    };
    let Value::Array(values) = values else {
        return Ok(Err("Expected a list of IDs".to_owned()));
    };
    let mut ids: Vec<Uuid> = Vec::new();
    for value in values {
        let Value::String(text) = value else {
            return Err(Unsupported::new("str() of an id that is not a string"));
        };
        let id = check!(Ok(python_uuid(text)));
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(Ok(Some(ids)))
}

/// `_iban_list(values)`.
fn iban_list(values: Option<&Value>) -> Mapping<Option<Vec<String>>> {
    let Some(values) = values.filter(|values| pycompat::truthy(values)) else {
        return Ok(Ok(None));
    };
    let Value::Array(values) = values else {
        return Ok(Err("Expected a list of IBANs".to_owned()));
    };
    let mut ibans: Vec<String> = Vec::new();
    for value in values {
        let Value::String(text) = value else {
            return Err(Unsupported::new("str() of an IBAN that is not a string"));
        };
        if let Some(iban) = normalize_iban(text)
            && !ibans.contains(&iban)
        {
            ibans.push(iban);
        }
    }
    Ok(Ok((!ibans.is_empty()).then_some(ibans)))
}

/// `map_conditions(body)`.
fn map_conditions(body: &Value) -> Mapping<LabelingRuleConditions> {
    let Value::Object(body) = body else {
        return Ok(Err("Conditions must be a JSON object".to_owned()));
    };
    let text = match body.get("text") {
        Some(text) if pycompat::truthy(text) => {
            let Value::Object(text) = text else {
                return Ok(Err("Text condition must be a JSON object".to_owned()));
            };
            let values = match text.get("values") {
                Some(Value::Array(values)) if values.iter().all(Value::is_string) => values
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_owned))
                    .collect::<Vec<_>>(),
                _ => {
                    return Ok(Err(
                        "Text condition values must be a list of strings".to_owned()
                    ));
                }
            };
            let operator = match text.get("operator") {
                None => TextMatchOperator::Contains,
                Some(value) => check!(enum_of(
                    value,
                    "TextMatchOperator",
                    TextMatchOperator::parse
                )),
            };
            let field = match text.get("field") {
                None => TextMatchField::Any,
                Some(value) => check!(enum_of(value, "TextMatchField", TextMatchField::parse)),
            };
            Some(TextCondition {
                values: normalize_text_values(&values),
                operator,
                field,
            })
        }
        _ => None,
    };
    let currency = optional_str(body.get("currency"))?;
    let types = match body.get("types") {
        Some(types) if pycompat::truthy(types) => {
            let Value::Array(types) = types else {
                return Err(Unsupported::new("types that are not a list"));
            };
            let mut parsed = Vec::new();
            for value in types {
                parsed.push(check!(member::<TxType>(value)));
            }
            Some(parsed)
        }
        _ => None,
    };
    let min_amount = optional_amount(body.get("min_amount"))?;
    let max_amount = optional_amount(body.get("max_amount"))?;
    let from_date = check!(optional_date(body.get("from_date")));
    let to_date = check!(optional_date(body.get("to_date")));
    let day_from = optional_int(body.get("day_from"))?;
    let day_to = optional_int(body.get("day_to"))?;
    let entities = check!(uuid_list(body.get("entities")));
    let max_days = optional_int(body.get("max_days"))?;
    let ibans = check!(iban_list(body.get("ibans")));
    Ok(Ok(LabelingRuleConditions {
        types,
        min_amount,
        max_amount,
        currency: currency.map(|currency| currency.to_uppercase()),
        from_date,
        to_date,
        day_from,
        day_to,
        entities: entities.map(|ids| ids.iter().map(Uuid::to_string).collect()),
        text,
        max_days,
        ibans,
    }))
}

/// An enum of the rules with its own parser: a string, or `None`'s message.
fn enum_of<T>(value: &Value, name: &str, parse: fn(&str) -> Option<T>) -> Mapping<T> {
    match value {
        Value::String(text) => Ok(parse(text).ok_or_else(|| pycompat::invalid_enum(value, name))),
        Value::Null => Ok(Err(pycompat::invalid_enum(value, name))),
        _ => Err(Unsupported::new("an enum value that is not a string")),
    }
}

/// `map_condition_groups(value)`.
fn map_condition_groups(value: Option<&Value>) -> Mapping<Vec<LabelingRuleConditions>> {
    let Some(Value::Array(groups)) = value.filter(|value| pycompat::truthy(value)) else {
        return Ok(Err(
            "Conditions must be a non-empty list of condition groups".to_owned(),
        ));
    };
    let mut mapped = Vec::new();
    for group in groups {
        mapped.push(check!(map_conditions(group)));
    }
    Ok(Ok(mapped))
}

/// `map_rule(body, rule_id)`, with `apply_to_existing`.
fn map_rule(body: Option<&Value>) -> Mapping<(LabelingRule, bool)> {
    let Some(Value::Object(body)) = body else {
        return Ok(Err("Body must be a JSON object".to_owned()));
    };
    let name = optional_str(body.get("name"))?;
    let enabled = body.get("enabled").is_none_or(pycompat::truthy);
    let kind = match body.get("kind") {
        Some(value) if pycompat::truthy(value) => {
            check!(enum_of(value, "LabelingRuleKind", LabelingRuleKind::parse))
        }
        _ => LabelingRuleKind::Match,
    };
    let conditions = check!(map_condition_groups(body.get("conditions")));
    let label_ids = check!(uuid_list(body.get("labels"))).unwrap_or_default();
    let apply = body.get("apply_to_existing").is_some_and(pycompat::truthy);
    Ok(Ok((
        LabelingRule {
            id: String::new(),
            conditions,
            label_ids: label_ids.iter().map(Uuid::to_string).collect(),
            name,
            enabled,
            kind,
        },
        apply,
    )))
}

type Work = Box<dyn FnOnce(&Database, &str) -> WriteReply + Send>;

/// The answer of a mapper's outcome: its value, the `400` of Python's message, or
/// the pass-on.
fn mapped<T>(mapping: Mapping<T>) -> Result<T, Prepared<Work>> {
    match mapping {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(message)) => Err(Prepared::answer(invalid_request(&message))),
        Err(Unsupported(reason)) => Err(Prepared::PassOn(reason)),
    }
}

/// `jsonify(SavedLabelingRule)`.
fn saved_json(saved: &SavedLabelingRule) -> Value {
    json!({"rule": rule_json(&saved.rule), "applied": saved.applied})
}

/// Runs `run` with the ports of the rules, on the database in a write at `now`.
fn with_rule_ports<T>(
    database: &Database,
    now: &str,
    time_zone: &TimeZone,
    run: impl FnOnce(RulePorts<'_>) -> T,
) -> T {
    let rules = LabelingRuleRepository::at(database, now);
    let labels = LabelRepository::at(database, now);
    let tx_labels = TransactionLabelRepository::at(database, now);
    let transactions = TransactionRepository::new(database);
    let labeler = TransactionLabeler::new(&transactions, &tx_labels, &rules, time_zone);
    run(RulePorts {
        rules: &rules,
        labels: &labels,
        tx_labels: &tx_labels,
        labeler,
    })
}

/// `POST /api/v1/labeling/rules`.
pub async fn create_labeling_rule(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Write, |state, parts, body| {
        let work =
            || -> Result<Work, Prepared<Work>> {
                let body = json_value(&parts.headers, body).map_err(Prepared::PassOn)?;
                let (rule, apply) = mapped(map_rule(body.as_ref()))?;
                let id = new_id().map_err(|Unsupported(reason)| Prepared::PassOn(reason))?;
                let time_zone = state.time_zone.clone();
                Ok(Box::new(move |database: &Database, now: &str| {
                    with_rule_ports(database, now, &time_zone, |ports| {
                        match CreateLabelingRule::new(ports).execute(rule, apply, id) {
                            Ok(saved) => WriteReply::Commit(json_answer(
                                StatusCode::CREATED,
                                &saved_json(&saved),
                            )),
                            Err(refusal) => refused(refusal),
                        }
                    })
                }))
            };
        work().map_or_else(|prepared| prepared, Prepared::Work)
    })
    .await
}

/// `PUT /api/v1/labeling/rules/<rule_id>`.
pub async fn update_labeling_rule(State(state): State<AppState>, request: Request) -> Response {
    let Some(raw_id) = path_param(&request, 0) else {
        return forward(State(state), request).await;
    };
    database::serve_body(&state, request, Access::Write, move |state, parts, body| {
        let work =
            || -> Result<Work, Prepared<Work>> {
                let body = json_value(&parts.headers, body).map_err(Prepared::PassOn)?;
                // `map_rule(body, UUID(rule_id))`: the id is read first.
                let id = python_uuid(&raw_id)
                    .map_err(|message| Prepared::answer(invalid_request(&message)))?;
                let (rule, apply) = mapped(map_rule(body.as_ref()))?;
                let time_zone = state.time_zone.clone();
                Ok(Box::new(move |database: &Database, now: &str| {
                    with_rule_ports(database, now, &time_zone, |ports| {
                        match UpdateLabelingRule::new(ports).execute(id, rule, apply) {
                            Ok(saved) => {
                                WriteReply::Commit(json_answer(StatusCode::OK, &saved_json(&saved)))
                            }
                            Err(refusal) => refused(refusal),
                        }
                    })
                }))
            };
        work().map_or_else(|prepared| prepared, Prepared::Work)
    })
    .await
}

/// `DELETE /api/v1/labeling/rules/<rule_id>`.
pub async fn delete_labeling_rule(State(state): State<AppState>, request: Request) -> Response {
    let Some(raw_id) = path_param(&request, 0) else {
        return forward(State(state), request).await;
    };
    database::serve_body(&state, request, Access::Write, move |_, _, _| {
        let Ok(id) = python_uuid(&raw_id) else {
            return Prepared::answer(invalid_request("Invalid UUID format"));
        };
        Prepared::Work(Box::new(move |database: &Database, now: &str| {
            let rules = LabelingRuleRepository::at(database, now);
            let tx_labels = TransactionLabelRepository::at(database, now);
            match DeleteLabelingRule::new(&rules, &tx_labels).execute(id) {
                Ok(()) => WriteReply::Commit(no_content()),
                Err(refusal) => refused(refusal),
            }
        }) as Work)
    })
    .await
}

/// `'<type>' object has no attribute 'get'` of a body that is not a dict.
fn no_get(body: Option<&Value>) -> Option<String> {
    match body {
        Some(Value::Object(_)) => None,
        None => Some("'NoneType' object has no attribute 'get'".to_owned()),
        Some(other) => Some(format!(
            "'{}' object has no attribute 'get'",
            pycompat::type_name(other)
        )),
    }
}

/// `POST /api/v1/labeling/rules/preview`: how many transactions the conditions
/// match, with samples.
pub async fn preview_labeling_rule(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Read, |_, parts, body| {
        let work = || -> Result<Work, Prepared<Work>> {
            let body = json_value(&parts.headers, body).map_err(Prepared::PassOn)?;
            if let Some(message) = no_get(body.as_ref()) {
                return Err(Prepared::answer(invalid_request(&message)));
            }
            let fields = body.as_ref().and_then(Value::as_object);
            let groups = mapped(map_condition_groups(
                fields.and_then(|f| f.get("conditions")),
            ))?;
            let limit = match fields.and_then(|f| f.get("limit")) {
                None => 10,
                Some(value) => optional_int(Some(value))
                    .ok()
                    .flatten()
                    .filter(|_| !value.is_null())
                    .ok_or_else(|| Prepared::PassOn("int() of the limit".to_owned()))?,
            };
            Ok(Box::new(move |database: &Database, _: &str| {
                let transactions = TransactionRepository::new(database);
                match PreviewLabelingRule::new(&transactions).execute(&groups, limit) {
                    Ok(preview) => {
                        let samples: Option<Vec<Value>> =
                            preview.samples.iter().map(account_json).collect();
                        match samples {
                            Some(samples) => WriteReply::Answer(json_answer(
                                StatusCode::OK,
                                &json!({"count": preview.count, "samples": samples}),
                            )),
                            None => WriteReply::PassOn("an amount a float cannot hold".to_owned()),
                        }
                    }
                    Err(refusal) => refused(refusal),
                }
            }))
        };
        work().map_or_else(|prepared| prepared, Prepared::Work)
    })
    .await
}

/// `map_relabel_request(body or {})`; `None` for a request with the external
/// labeling, which Python runs.
fn map_relabel(body: Option<&Value>) -> Mapping<Option<RelabelRequest>> {
    let empty = Map::new();
    let body = match body {
        Some(Value::Object(fields)) => fields,
        Some(value) if pycompat::truthy(value) => {
            return Ok(Err("Body must be a JSON object".to_owned()));
        }
        _ => &empty,
    };
    let truthy = |name: &str| body.get(name).is_some_and(pycompat::truthy);
    let from_date = check!(optional_date(body.get("from_date")));
    let to_date = check!(optional_date(body.get("to_date")));
    let entities = check!(uuid_list(body.get("entities")));
    let with_labels = check!(uuid_list(body.get("with_labels")));
    let without_labels = check!(uuid_list(body.get("without_labels")));
    let origins = match body.get("origins") {
        Some(origins) if pycompat::truthy(origins) => {
            let Value::Array(origins) = origins else {
                return Err(Unsupported::new("origins that are not a list"));
            };
            let mut parsed = Vec::new();
            for value in origins {
                parsed.push(check!(member::<LabelOrigin>(value)));
            }
            Some(parsed)
        }
        _ => None,
    };
    if truthy("include_external") {
        return Ok(Ok(None));
    }
    Ok(Ok(Some(RelabelRequest {
        from_date,
        to_date,
        entities,
        with_labels,
        without_labels,
        unlabeled_only: truthy("unlabeled_only"),
        origins,
        dry_run: truthy("dry_run"),
    })))
}

/// `jsonify(LabelingResult)`.
fn labeling_result_json(result: &LabelingResult) -> Value {
    json!({
        "processed": result.processed,
        "linked": result.linked,
        "paired": result.paired,
        "rule_labeled": result.rule_labeled,
        "external_labeled": result.external_labeled,
        "skipped_locked": result.skipped_locked,
        "skipped_linked": result.skipped_linked,
        "external_error": null,
        "external_error_details": null,
        "external_error_code": null,
        "external_provider": null,
        "external_model": null,
    })
}

/// `jsonify(RelabelResult)`.
fn relabel_json(result: &RelabelResult) -> Value {
    json!({
        "matched": result.matched,
        "result": result.result.as_ref().map(labeling_result_json),
        "external": null,
    })
}

/// `POST /api/v1/labeling/relabel`: labels the selected transactions again by the
/// rules. A request with `include_external` goes to Python, which asks an AI
/// provider.
pub async fn relabel_transactions(State(state): State<AppState>, request: Request) -> Response {
    database::serve_body(&state, request, Access::Write, |state, parts, body| {
        let work = || -> Result<Work, Prepared<Work>> {
            let body = json_value(&parts.headers, body).map_err(Prepared::PassOn)?;
            let request = mapped(map_relabel(body.as_ref()))?
                .ok_or_else(|| Prepared::PassOn("the external labeling".to_owned()))?;
            let time_zone = state.time_zone.clone();
            Ok(Box::new(move |database: &Database, now: &str| {
                let rules = LabelingRuleRepository::at(database, now);
                let tx_labels = TransactionLabelRepository::at(database, now);
                let transactions = TransactionRepository::new(database);
                let labeler =
                    TransactionLabeler::new(&transactions, &tx_labels, &rules, &time_zone);
                match RelabelTransactions::new(&transactions, &tx_labels, labeler).execute(&request)
                {
                    Ok((result, committed)) => {
                        let response = json_answer(StatusCode::OK, &relabel_json(&result));
                        if committed {
                            WriteReply::Commit(response)
                        } else {
                            WriteReply::Answer(response)
                        }
                    }
                    Err(refusal) => refused(refusal),
                }
            }))
        };
        work().map_or_else(|prepared| prepared, Prepared::Work)
    })
    .await
}
