//! Finished SQL values: a database reads each column as a scalar or as JSON text it stores
//! in its own JSON type, and passes its SQL arguments here to build the question.
use super::QuestionBuilder;
use crate::{Code, Error};
use serde_json::{Map, Value, value::RawValue};
use std::borrow::Cow;

/// A span as the library writes it, and as SQL does, since `end` is a SQL keyword.
const SPAN: [&str; 2] = ["start", "end"];
const SQL_SPAN: [&str; 2] = ["start_offset", "end_offset"];

/// One finished SQL value. A list or object is JSON text whose spans already say
/// `start_offset` and `end_offset`, since `end` is a SQL keyword.
#[derive(Debug, Clone, PartialEq)]
pub enum SqlCell {
    /// SQL NULL.
    Null,
    /// Text.
    Text(String),
    /// A signed 64-bit integer.
    Integer(i64),
    /// A double.
    Real(f64),
    /// A boolean.
    Boolean(bool),
    /// JSON text for a list or an object.
    Json(String),
}

/// The SQL columns in the order the interface rules fix, then the id as JSON for the
/// databases whose id column has one type, then the optional rule metadata as JSON.
pub const SQL_COLUMNS: [&str; 12] = [
    "position",
    "id",
    "answer",
    "probability",
    "status",
    "error_code",
    "error_message",
    "error_http_status",
    "source",
    "detail",
    "id_json",
    "rule",
];

/// Spell every span in a value as SQL does: an object with integer `start` and `end` says
/// `start_offset` and `end_offset`, since `end` is a SQL keyword. A general request's results
/// change in no other way, so they are the general call's JSON.
pub fn sql_spans(value: &mut Value) {
    rename(value, false);
}

/// Spell a value as every SQL surface's types do, everywhere in it: its spans as
/// [`sql_spans`] does, and a relation always has `either`, false unless it holds both ways. A
/// database then casts the JSON to its own types field by field.
fn rename(value: &mut Value, typed: bool) {
    match value {
        Value::Array(items) => {
            for item in items {
                // A relation is only ever an item of a list, as relate's answer and its
                // detail's pairs are; labels and a form's questions are an object's members,
                // so names a caller chose keep their keys.
                if let Some(fields) = item.as_object_mut().filter(|_| typed)
                    && ["source", "target", "relation"]
                        .iter()
                        .all(|key| fields.contains_key(*key))
                {
                    fields.entry("either").or_insert(Value::Bool(false));
                }
                rename(item, typed);
            }
        }
        Value::Object(fields) => {
            respan(fields, SPAN, SQL_SPAN);
            fields.values_mut().for_each(|item| rename(item, typed));
        }
        _ => {}
    }
}

/// Spell an object's span the other way, from `from` to `to`, when both its `from` fields
/// are integers and it has no `to` field; says whether it did.
fn respan(fields: &mut Map<String, Value>, from: [&str; 2], to: [&str; 2]) -> bool {
    let span = from
        .iter()
        .all(|key| fields.get(*key).is_some_and(Value::is_u64))
        && !to.iter().any(|key| fields.contains_key(*key));
    if span {
        for (old, new) in from.into_iter().zip(to) {
            if let Some(value) = fields.remove(old) {
                fields.insert(new.to_owned(), value);
            }
        }
    }
    span
}

/// Read every span in a value as the library writes it; says whether one was renamed.
fn unspan(value: &mut Value) -> bool {
    // Every item is read, so no renaming stops at the first.
    let mut renamed = false;
    match value {
        Value::Array(items) => {
            for item in items {
                renamed |= unspan(item);
            }
        }
        Value::Object(fields) => {
            renamed = respan(fields, SQL_SPAN, SPAN);
            for item in fields.values_mut() {
                renamed |= unspan(item);
            }
        }
        _ => {}
    }
    renamed
}

/// Read a general request as SQL writes one, the other way from [`sql_spans`]: in a member
/// that brings results back, as rows to `run` and `audit`, labels to `audit` and `diff`,
/// saved runs to `diff` and answers to `labels`, a span saying `start_offset` and
/// `end_offset` is read as `start` and `end`. Every other member, such as the question and
/// the records, is read as written; the request `admit` checks is read as this one is, so it
/// is admitted as opening it would be. A request that is not a JSON object, repeats a member,
/// or has no such span, comes back unchanged, for the general call to read or refuse.
#[must_use]
pub fn sql_request(request: &str) -> Cow<'_, str> {
    const RESULTS: [&str; 5] = ["rows", "key", "left", "right", "answers"];
    if !request.contains(SQL_SPAN[0]) {
        return Cow::Borrowed(request);
    }
    let Ok(crate::operation::Members(mut members)) =
        serde_json::from_str::<crate::operation::Members>(request)
    else {
        return Cow::Borrowed(request);
    };
    let mut changed = false;
    for (name, raw) in &mut members {
        let respelled = if name.as_str() == "request" {
            match sql_request(raw.get()) {
                Cow::Owned(respelled) => Some(respelled),
                Cow::Borrowed(_) => None,
            }
        } else if RESULTS.contains(&name.as_str()) {
            serde_json::from_str::<Value>(raw.get())
                .ok()
                .and_then(|mut value| unspan(&mut value).then(|| value.to_string()))
        } else {
            None
        };
        if let Some(Ok(respelled)) = respelled.map(RawValue::from_string) {
            *raw = respelled;
            changed = true;
        }
    }
    if changed {
        Cow::Owned(crate::operation::rejoin(&members))
    } else {
        Cow::Borrowed(request)
    }
}

fn json(mut value: Value) -> SqlCell {
    rename(&mut value, true);
    SqlCell::Json(value.to_string())
}

/// The source column, as every SQL surface's source type has it: with `name`, null when the
/// question has none. Only this column is a source, so a form's question names stay as asked.
fn source(mut value: Value) -> SqlCell {
    if let Some(fields) = value.as_object_mut() {
        fields.entry("name").or_insert(Value::Null);
        fields.entry("service_identity").or_insert(Value::Null);
        fields.entry("routine_id").or_insert(Value::Null);
        fields.entry("routine_hash").or_insert(Value::Null);
    }
    json(value)
}

fn scalar(value: Option<&Value>) -> SqlCell {
    match value {
        None | Some(Value::Null) => SqlCell::Null,
        Some(Value::Bool(value)) => SqlCell::Boolean(*value),
        Some(Value::String(text)) => SqlCell::Text(text.clone()),
        Some(Value::Number(number)) => number.as_i64().map_or_else(
            // An integer beyond the signed range keeps its digits as text.
            || {
                if number.is_u64() {
                    SqlCell::Text(number.to_string())
                } else {
                    number.as_f64().map_or(SqlCell::Null, SqlCell::Real)
                }
            },
            SqlCell::Integer,
        ),
        Some(other) => json(other.clone()),
    }
}

fn real(value: Option<&Value>) -> SqlCell {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
        .map_or(SqlCell::Null, SqlCell::Real)
}

/// Each question's bare answer by name, NULL unless that question was answered.
fn bare_answers(outcomes: &Map<String, Value>) -> Value {
    Value::Object(
        outcomes
            .iter()
            .map(|(name, outcome)| {
                let answered = outcome.get("status").and_then(Value::as_str) == Some("answered");
                let answer = outcome.get("answer").filter(|_| answered);
                (name.clone(), answer.cloned().unwrap_or(Value::Null))
            })
            .collect(),
    )
}

/// Finish a row's SQL columns, in [`SQL_COLUMNS`] order, from its host JSON. `id`
/// is the JSON text a database selected as the row's id, when it gave one.
/// # Errors
/// Returns the shared internal error if the row is not an object or `id` is not JSON.
pub fn sql_cells(row: &Value, id: Option<&str>) -> Result<Vec<SqlCell>, Error> {
    let fields = row.as_object().ok_or_else(super::internal_error)?;
    let selected: Option<Value> = id
        .map(serde_json::from_str)
        .transpose()
        .map_err(|_| super::internal_error())?;
    let id = selected.as_ref().or_else(|| fields.get("id"));
    let answered = fields.get("status").and_then(Value::as_str) == Some("answered");
    let annotate = fields.get("function").and_then(Value::as_str) == Some("annotate");
    let answer = fields.get("answer").filter(|_| answered);
    let answer = match answer {
        None | Some(Value::Null) => SqlCell::Null,
        Some(Value::Object(outcomes)) if annotate => json(bare_answers(outcomes)),
        Some(value @ (Value::Array(_) | Value::Object(_))) => json(value.clone()),
        Some(value) => scalar(Some(value)),
    };
    // Annotate's detail holds each question's full outcome.
    let detail = if annotate {
        fields.get("answer").filter(|_| answered)
    } else {
        fields.get("detail")
    };
    let error = fields.get("error");
    let part = |name: &str| error.and_then(|error| error.get(name));
    Ok(vec![
        scalar(fields.get("position")),
        scalar(id),
        answer,
        real(fields.get("probability")),
        scalar(fields.get("status")),
        scalar(part("code")),
        scalar(part("message")),
        scalar(part("http_status")),
        fields.get("source").cloned().map_or(SqlCell::Null, source),
        detail
            .filter(|detail| !detail.is_null())
            .cloned()
            .map_or(SqlCell::Null, json),
        id.map_or(SqlCell::Null, |id| SqlCell::Json(id.to_string())),
        fields
            .get("rule")
            .filter(|rule| !rule.is_null())
            .cloned()
            .map_or(SqlCell::Null, json),
    ])
}

/// The error for reading a database call that runs a general request as question rows.
#[must_use]
pub fn sql_general_call_error() -> Error {
    Error::from_contract(
        Code::UsageFunction,
        "this database call runs a general request; read it with thinkthen_sql_call_poll_json",
    )
}

/// The error for reading a database call that asks one question as a general request's
/// results.
#[must_use]
pub fn sql_question_call_error() -> Error {
    Error::from_contract(
        Code::UsageFunction,
        "this database call asks a question; read its rows with thinkthen_sql_call_poll",
    )
}

fn argument_error(message: &str) -> Error {
    Error::from_contract(Code::UsageArgument, message)
}

fn text(name: &str, value: &SqlCell) -> Result<String, Error> {
    match value {
        SqlCell::Text(text) => Ok(text.clone()),
        _ => Err(argument_error(&format!("{name} must be text"))),
    }
}

fn number(name: &str, value: &SqlCell) -> Result<f64, Error> {
    match value {
        SqlCell::Real(number) => Ok(*number),
        #[allow(
            clippy::cast_precision_loss,
            reason = "a SQL threshold is a probability, exact at any size it can take"
        )]
        SqlCell::Integer(number) => Ok(*number as f64),
        _ => Err(argument_error(&format!("{name} must be a number"))),
    }
}

/// A JSON argument, given as JSON or as text that holds JSON, as SQLite gives it.
fn structured(name: &str, value: &SqlCell) -> Result<Value, Error> {
    match value {
        SqlCell::Json(text) | SqlCell::Text(text) => {
            serde_json::from_str(text).map_err(|_| argument_error(&format!("{name} must be JSON")))
        }
        _ => Err(argument_error(&format!("{name} must be JSON"))),
    }
}

fn words(name: &str, value: &SqlCell) -> Result<Vec<String>, Error> {
    let list = structured(name, value).ok();
    list.as_ref()
        .and_then(Value::as_array)
        .and_then(|items| {
            items
                .iter()
                .map(|item| item.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
        })
        .ok_or_else(|| {
            argument_error(&format!(
                "{name} must be a JSON array of text, such as '[\"first\",\"second\"]'"
            ))
        })
}

/// The SQL arguments each function takes, as `extensions/rules.py` reads them from the
/// request schema, plus `descriptions` for a function whose answers have names.
#[must_use]
pub fn sql_argument_names(function: crate::FunctionName) -> &'static [&'static str] {
    use crate::FunctionName::{
        Annotate, Choose, Decide, Filter, Find, Rank, Recognize, Relate, Score, Tag,
    };
    match function {
        Decide | Filter => &[
            "question",
            "threshold",
            "low",
            "high",
            "field",
            "yes_means",
            "no_means",
        ],
        Choose => &[
            "question",
            "choices",
            "choices_field",
            "none_of_the_above",
            "descriptions",
            "threshold",
            "field",
        ],
        Tag => &["question", "labels", "descriptions", "threshold", "field"],
        Score => &["question", "levels", "descriptions", "field"],
        Rank => &["question", "levels", "descriptions", "field", "top"],
        Find => &["question", "unit", "threshold", "field"],
        Recognize => &["kinds", "threshold", "field"],
        Relate => &["rules", "threshold", "field"],
        Annotate => &["questions", "field"],
    }
}

/// The SQL arguments of one database function call, by name, as
/// [`sql_question_arguments`] reads them.
#[derive(Debug, Default)]
struct Arguments {
    question: Option<String>,
    lists: Vec<(crate::FunctionName, &'static str, Vec<String>)>,
    structured: Option<Value>,
    descriptions: Option<Value>,
    yes_means: Option<String>,
    no_means: Option<String>,
    cut: Option<f64>,
    low: Option<f64>,
    high: Option<f64>,
    field: Option<String>,
    choices_field: Option<String>,
    none_of_the_above: Option<String>,
    unit: Option<String>,
    top: Option<i64>,
}

impl Arguments {
    fn read(function: crate::FunctionName, arguments: &[(&str, SqlCell)]) -> Result<Self, Error> {
        use crate::FunctionName::{Choose, Recognize, Score, Tag};
        let taken = sql_argument_names(function);
        let mut read = Self::default();
        for (name, value) in arguments {
            if *value == SqlCell::Null {
                continue;
            }
            if !taken.contains(name) {
                let function = serde_json::to_value(function)
                    .ok()
                    .and_then(|value| value.as_str().map(str::to_owned))
                    .unwrap_or_default();
                return Err(argument_error(&format!(
                    "{name} is not an argument of {function}"
                )));
            }
            match *name {
                "question" => read.question = Some(text(name, value)?),
                "yes_means" => read.yes_means = Some(text(name, value)?),
                "no_means" => read.no_means = Some(text(name, value)?),
                "choices" => read.lists.push((Choose, "choices", words(name, value)?)),
                "labels" => read.lists.push((Tag, "labels", words(name, value)?)),
                "levels" => read.lists.push((Score, "levels", words(name, value)?)),
                "kinds" => read.lists.push((Recognize, "kinds", words(name, value)?)),
                "rules" | "questions" => read.structured = Some(structured(name, value)?),
                "descriptions" => read.descriptions = Some(structured(name, value)?),
                "threshold" => read.cut = Some(number(name, value)?),
                "low" => read.low = Some(number(name, value)?),
                "high" => read.high = Some(number(name, value)?),
                "field" => read.field = Some(text(name, value)?),
                "choices_field" => read.choices_field = Some(text(name, value)?),
                "none_of_the_above" => read.none_of_the_above = Some(text(name, value)?),
                "unit" => read.unit = Some(text(name, value)?),
                "top" => match value {
                    SqlCell::Integer(count) => read.top = Some(*count),
                    _ => return Err(argument_error("top must be an integer")),
                },
                other => {
                    return Err(argument_error(&format!(
                        "{other} is not an argument of this function"
                    )));
                }
            }
        }
        Ok(read)
    }
}

/// Build the question a database function's SQL arguments ask, by argument name, as the
/// SQLite extension has: a NULL argument is left out, and `name` and `raise_if_failed`
/// belong to the call, not the question.
/// # Errors
/// Returns `usage.argument` for an unknown name, a value of the wrong kind, or descriptions
/// that name no answer, and the shared question or threshold error for a question that is
/// not valid.
pub fn sql_question_arguments(
    function: crate::FunctionName,
    arguments: &[(&str, SqlCell)],
) -> Result<QuestionBuilder, Error> {
    let read = Arguments::read(function, arguments)?;
    let mut builder = QuestionBuilder::new(function, read.question.as_deref().unwrap_or(""))?;
    for (domain, _, words) in &read.lists {
        for word in words {
            builder.add_item(*domain, word)?;
        }
    }
    super::sql_threshold(&mut builder, read.cut, read.low, read.high)?;
    if let Some(field) = &read.field {
        builder.set_field(field)?;
    }
    if let Some(top) = read.top {
        let top = usize::try_from(top)
            .ok()
            .filter(|top| *top >= 1)
            .ok_or_else(|| argument_error("top must be a count of at least 1"))?;
        builder.set_top(top)?;
    }
    if read.yes_means.is_some()
        || read.no_means.is_some()
        || read.descriptions.is_some()
        || read.choices_field.is_some()
        || read.none_of_the_above.is_some()
        || read.unit.is_some()
    {
        let mut definition = if read.choices_field.is_some() {
            let mut map = Map::new();
            map.insert("function".into(), Value::String("choose".into()));
            map.insert(
                "question".into(),
                Value::String(read.question.clone().unwrap_or_default()),
            );
            if let Some(choices) = read.lists.first().map(|(_, _, words)| words) {
                map.insert(
                    "choices".into(),
                    Value::Array(choices.iter().cloned().map(Value::String).collect()),
                );
            }
            if let Some(field) = &read.field {
                map.insert("field".into(), Value::String(field.clone()));
            }
            if let Some(cut) = read.cut {
                map.insert("threshold".into(), serde_json::json!(cut));
            }
            Value::Object(map)
        } else {
            serde_json::to_value(builder.build()?).map_err(|_| super::internal_error())?
        };
        let fields = definition
            .as_object_mut()
            .ok_or_else(super::internal_error)?;
        for (key, value) in [
            ("yes_means", &read.yes_means),
            ("no_means", &read.no_means),
            ("choices_field", &read.choices_field),
            ("none_of_the_above", &read.none_of_the_above),
            ("unit", &read.unit),
        ] {
            if let Some(value) = value {
                fields.insert(key.into(), Value::String(value.clone()));
            }
        }
        if let Some(descriptions) = &read.descriptions {
            describe(fields, descriptions)?;
        }
        builder = QuestionBuilder::snapshot(&super::sql_question(&definition.to_string())?);
    }
    // Annotate's questions and relate's rules go through the shared question contract whole.
    if matches!(
        function,
        crate::FunctionName::Annotate | crate::FunctionName::Relate
    ) {
        let mut definition = Map::new();
        definition.insert(
            "function".into(),
            serde_json::to_value(function).map_err(|_| super::internal_error())?,
        );
        if let Some(field) = read.field {
            definition.insert("field".into(), field.into());
        }
        if let Some(cut) = read.cut {
            definition.insert("threshold".into(), cut.into());
        }
        let key = if function == crate::FunctionName::Annotate {
            "questions"
        } else {
            "rules"
        };
        if let Some(value) = read.structured {
            definition.insert(key.into(), value);
        }
        builder = QuestionBuilder::snapshot(&super::sql_question(
            &Value::Object(definition).to_string(),
        )?);
    }
    // A question missing what its function needs is refused here, not when the call opens.
    builder.build()?;
    Ok(builder)
}

/// Give each named answer its description, refusing descriptions that name no answer.
fn describe(definition: &mut Map<String, Value>, descriptions: &Value) -> Result<(), Error> {
    let found = ["choices", "labels", "levels"]
        .into_iter()
        .find(|domain| definition.contains_key(*domain));
    let domain = found.unwrap_or("answer");
    let (Some(given), Some(Value::Array(names))) = (
        descriptions.as_object(),
        found.and_then(|domain| definition.get_mut(domain)),
    ) else {
        return Err(argument_error(&format!(
            "descriptions must be a JSON object that maps each {domain} to its description"
        )));
    };
    for (key, value) in given {
        if !value.is_string() {
            return Err(argument_error(&format!(
                "descriptions gives '{key}' a value that is not text"
            )));
        }
        let place = names.iter_mut().find(|item| {
            let item: &Value = item;
            item.get("name").unwrap_or(item).as_str() == Some(key.as_str())
        });
        let Some(place) = place else {
            return Err(argument_error(&format!(
                "descriptions names '{key}', which is not one of the {domain}"
            )));
        };
        *place = serde_json::json!({"name": key, "description": value});
    }
    Ok(())
}
