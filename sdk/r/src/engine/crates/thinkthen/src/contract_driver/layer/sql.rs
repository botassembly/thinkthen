//! SQL admission rejects caller credentials before resolving process settings.
use super::SqlCell;
use crate::{BackendTable, Code, Error, Question, Settings};

#[allow(
    clippy::disallowed_types,
    reason = "SQL checks forbidden field presence before typed admission"
)]
/// Admit SQL settings before a host constructs its engine.
/// # Errors
/// Rejects caller addresses and credentials through the canonical admission rules.
pub fn sql_settings(text: &str) -> Result<Settings, Error> {
    let fields: serde_json::Value = serde_json::from_str(text).map_err(|error| {
        Error::from_contract(
            Code::UsageSettings,
            crate::core::diagnostic::context("settings", &error.to_string()),
        )
    })?;
    for field in FORBIDDEN {
        if fields
            .as_object()
            .is_some_and(|fields| fields.contains_key(field))
        {
            return Err(forbidden(field));
        }
    }
    // The table comes first, so a configured backend name resolves against it alone.
    let table = sql_table(&|name| std::env::var(name).ok())?;
    Settings::from_json_with_table(text, table)?.sql_retry_limit()
}

/// The settings a database's caller may not choose: an address, a key, where a key comes
/// from, and a request limit.
const FORBIDDEN: [&str; 4] = ["url", "api_key", "key_source", "max_requests"];

fn forbidden(field: &str) -> Error {
    Error::from_contract(
        Code::UsageSettings,
        crate::core::diagnostic::requirement(
            &format!("settings.{field}"),
            "settings selected by backend name",
            if field == "max_requests" {
                "client-owned state unsupported in SQL settings"
            } else {
                "a forbidden SQL credential or address field"
            },
        ),
    )
}

/// The settings a database gives by name, as `extensions/rules.py` reads them from the
/// client schema: the name, whether it is a retry setting, and whether its value is text
/// rather than a whole number.
const SETTINGS: [(&str, bool, bool); 6] = [
    ("backend", false, true),
    ("model", false, true),
    ("batch", false, false),
    ("max_retries", true, false),
    ("initial_backoff_ms", true, false),
    ("attempt_timeout_ms", true, false),
];

/// Build SQL client settings from a database's own settings, by name, as JSON for
/// [`sql_settings`] or [`sql_settings_with_policy`]. A NULL value leaves its setting out.
/// The same settings give the same text in any order, so a database can compare it to
/// tell when to open a new client.
/// # Errors
/// Returns `usage.settings` for an address, a key, a key source or a request limit, even
/// when NULL; for a name that is not a setting; and for a value of the wrong kind.
pub fn sql_settings_arguments(arguments: &[(&str, SqlCell)]) -> Result<String, Error> {
    let refused = |message: String| Error::from_contract(Code::UsageSettings, message);
    let mut settings = serde_json::Map::new();
    let mut retry = serde_json::Map::new();
    for (name, value) in arguments {
        if FORBIDDEN.contains(name) {
            return Err(forbidden(name));
        }
        let Some((name, retries, text)) = SETTINGS.iter().find(|(known, ..)| known == name) else {
            return Err(refused(format!("{name} is not a setting")));
        };
        let value = match value {
            SqlCell::Null => continue,
            SqlCell::Text(value) if *text => serde_json::Value::from(value.as_str()),
            SqlCell::Integer(value) if !*text => serde_json::Value::from(*value),
            _ if *text => return Err(refused(format!("{name} must be text"))),
            _ => return Err(refused(format!("{name} must be a whole number"))),
        };
        let target = if *retries { &mut retry } else { &mut settings };
        target.insert((*name).to_owned(), value);
    }
    if !retry.is_empty() {
        settings.insert("retry".to_owned(), retry.into());
    }
    Ok(serde_json::Value::Object(settings).to_string())
}

/// Whether a filter keeps this row: answered, and yes.
#[must_use]
pub fn sql_keeps(row: &crate::results::AnyRow) -> bool {
    crate::contract_driver::keeps(row)
}

/// The variable in which a database server's owner names the configuration file its
/// SQL clients read. A database never reads the home configuration file.
const SQL_CONFIG_VARIABLE: &str = "THINKTHEN_SQL_CONFIG";

/// The backend table a SQL client uses: the built-in backends, plus the file the server's
/// owner names in `THINKTHEN_SQL_CONFIG`, which must be an absolute path.
fn sql_table(variable: &impl Fn(&str) -> Option<String>) -> Result<BackendTable, Error> {
    match variable(SQL_CONFIG_VARIABLE) {
        None => Ok(BackendTable::default()),
        Some(path) if std::path::Path::new(&path).is_absolute() => {
            crate::config::load_from(std::path::Path::new(&path))
        }
        Some(_) => Err(Error::from_contract(
            Code::UsageSettings,
            crate::core::diagnostic::requirement(
                SQL_CONFIG_VARIABLE,
                "an absolute path to a configuration file",
                "a relative path",
            ),
        )),
    }
}

/// Admit SQL settings under the administrator backend/model policy.
/// # Errors
/// Rejects forbidden fields and denied selections before resolving credentials.
pub fn sql_settings_with_policy(
    text: &str,
    allowed: Option<&str>,
    variable: impl Fn(&str) -> Option<String>,
) -> Result<Settings, Error> {
    sql_settings(text)?.sql_selection(&variable, |table, backend, model| {
        admit_policy(table, backend, model, allowed)
    })
}

fn admit_policy(
    table: &BackendTable,
    backend: &str,
    model: &str,
    allowed: Option<&str>,
) -> Result<(), Error> {
    let permitted = if let Some(allowed) = allowed {
        let mut permitted = false;
        for entry in allowed
            .split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
        {
            let (name, selected_model) = entry.split_once(':').ok_or_else(|| {
                Error::from_contract(
                    Code::UsageSqlPolicy,
                    crate::core::diagnostic::requirement(
                        "policy",
                        "backend:model entries",
                        "an invalid policy entry (contents redacted)",
                    ),
                )
            })?;
            if table.format(name).is_err()
                || selected_model.is_empty()
                || selected_model.contains(':')
                || (selected_model.contains('*') && selected_model != "*")
            {
                return Err(Error::from_contract(
                    Code::UsageSqlPolicy,
                    crate::core::diagnostic::requirement(
                        "policy",
                        "a supported backend and a nonempty model or wildcard",
                        "an invalid backend or model (contents redacted)",
                    ),
                ));
            }
            permitted |= name == backend && (selected_model == model || selected_model == "*");
        }
        permitted
    } else {
        backend == table.default_name() && model == table.model(backend, None)?
    };
    if !permitted {
        return Err(Error::from_contract(
            Code::UsageSqlSelection,
            crate::core::diagnostic::requirement(
                "settings",
                "a backend and model allowed by the database administrator",
                "a disallowed selection (contents redacted)",
            ),
        ));
    }
    Ok(())
}

/// Convert an unrepresentable PostgreSQL text or JSON value into a record failure.
/// The original row keeps its position, attempted source and representable identifier.
/// # Errors
/// Returns an internal error only if the typed row cannot be encoded.
pub fn sql_postgres_row(row: crate::results::AnyRow) -> Result<crate::results::AnyRow, Error> {
    let value = serde_json::to_value(&row).map_err(|_| super::internal_error())?;
    if !zero(&value) {
        return Ok(row);
    }
    let id = if value.get("id").is_some_and(zero) {
        None
    } else {
        row.id().cloned()
    };
    Ok(row.failure_row(representation_error(), id))
}

/// Refuse text PostgreSQL cannot store in one general result. A row holding a zero byte
/// becomes a failed row with `record.json` that keeps its position, source and a storable
/// id; any other result holding one fails the call.
/// # Errors
/// Returns `record.json` for a result that is not a row and holds a zero byte.
pub fn sql_postgres_result(value: &mut serde_json::Value) -> Result<(), Error> {
    if !zero(value) {
        return Ok(());
    }
    let row = value
        .as_object_mut()
        .filter(|fields| fields.contains_key("position") && fields.contains_key("status"));
    let Some(fields) = row else {
        return Err(representation_error());
    };
    let error = representation_error();
    fields.retain(|key, value| {
        matches!(key.as_str(), "position" | "function" | "source" | "id") && !zero(value)
    });
    fields.insert("status".into(), "failed".into());
    fields.insert(
        "error".into(),
        serde_json::json!({"code": error.code().as_str(), "message": error.message()}),
    );
    Ok(())
}

/// Set SQL's optional threshold parameters through one admission boundary.
/// # Errors
/// Rejects mixed cuts and bands, missing bounds and invalid function thresholds.
pub(super) fn sql_threshold(
    question: &mut super::QuestionBuilder,
    cut: Option<f64>,
    low: Option<f64>,
    high: Option<f64>,
) -> Result<(), Error> {
    match (cut, low, high) {
        (None, None, None) => Ok(()),
        (Some(cut), None, None) => question.set_cut(cut),
        (None, Some(low), Some(high)) => question.set_band_for(low, high, crate::Language::Sql),
        _ => Err(Error::from_contract(
            Code::UsageThreshold,
            crate::core::diagnostic::requirement(
                "threshold",
                "a cut or both low and high bounds",
                "mixed cuts and bounds or an incomplete band",
            ),
        )),
    }
}

fn zero(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::String(text) => text.contains('\0'),
        serde_json::Value::Array(values) => values.iter().any(zero),
        serde_json::Value::Object(values) => values
            .iter()
            .any(|(key, value)| key.contains('\0') || zero(value)),
        _ => false,
    }
}

fn representation_error() -> Error {
    Error::from_contract(
        Code::RecordJson,
        "the record result cannot be represented by PostgreSQL text or jsonb",
    )
}
/// Check an explicitly selected PostgreSQL identifier before native allocation.
/// PostgreSQL numeric output may include nonfinite tokens, which fail only this row.
/// # Errors
/// Rejects a host's invalid JSON as an internal conversion error.
pub fn sql_postgres_id_error(id: &str) -> Result<Option<Error>, Error> {
    if matches!(id, "NaN" | "Infinity" | "-Infinity") {
        return Ok(Some(representation_error()));
    }
    let value: &serde_json::value::RawValue =
        serde_json::from_str(id).map_err(|_| super::internal_error())?;
    Ok(raw_zero(value).then(representation_error))
}

// Inspect strings and keys without ever interpreting a JSON number.
fn raw_zero(value: &serde_json::value::RawValue) -> bool {
    let json = value.get();
    if let Ok(text) = serde_json::from_str::<String>(json) {
        return text.contains('\0');
    }
    if let Ok(items) = serde_json::from_str::<Vec<&serde_json::value::RawValue>>(json) {
        for item in items {
            if raw_zero(item) {
                return true;
            }
        }
    } else {
        struct Fields;
        impl<'de> serde::de::Visitor<'de> for Fields {
            type Value = bool;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a JSON object")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<bool, M::Error> {
                let mut found = false;
                while let Some((key, item)) =
                    map.next_entry::<String, &serde_json::value::RawValue>()?
                {
                    found |= key.contains('\0') || raw_zero(item);
                }
                Ok(found)
            }
        }
        return serde::Deserializer::deserialize_map(
            &mut serde_json::Deserializer::from_str(json),
            Fields,
        )
        .unwrap_or(false);
    }
    false
}

/// Admit PostgreSQL JSON input while rejecting an unrepresentable output identifier.
/// Missing records keep their shared missing semantics and require no request.
#[must_use]
pub fn sql_postgres_record(json: &str) -> crate::Record {
    let record = crate::Record::from_json(json);
    if !matches!(record.id(), Some(crate::RecordId::String(text)) if text.contains('\0')) {
        return record;
    }
    let error = representation_error();
    crate::Record::failed(error.code(), error.message())
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct SqlRule {
    #[serde(deserialize_with = "crate::core::diagnostic::relation")]
    relation: String,
    #[serde(deserialize_with = "crate::core::diagnostic::source")]
    source: String,
    #[serde(deserialize_with = "crate::core::diagnostic::target")]
    target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "crate::core::diagnostic::reads")]
    reads: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "crate::core::diagnostic::either")]
    either: Option<bool>,
}
fn sql_question_value(value: &mut serde_json::Value) -> Result<(), Error> {
    if value
        .get("function")
        .is_some_and(|function| function == "relate")
    {
        if let Some(rules) = value.get_mut("rules") {
            let source: Vec<SqlRule> =
                crate::core::diagnostic::rules(rules.clone()).map_err(|error| {
                    Error::from_contract(
                        Code::UsageQuestion,
                        crate::core::diagnostic::context("question", &error.to_string()),
                    )
                })?;
            *rules = serde_json::to_value(source).map_err(|_| super::internal_error())?;
        }
    } else if value
        .get("function")
        .is_some_and(|function| function == "annotate")
        && let Some(entries) = value
            .get_mut("questions")
            .and_then(serde_json::Value::as_object_mut)
    {
        for entry in entries.values_mut() {
            sql_question_value(entry)?;
        }
    }
    Ok(())
}
/// Admit SQL structured question values with the canonical relation field.
/// # Errors
/// Returns shared question validation errors, including unknown rule fields.
pub fn sql_question(json: &str) -> Result<Question, Error> {
    let mut value: serde_json::Value = serde_json::from_str(json).map_err(|error| {
        Error::from_contract(
            Code::UsageQuestion,
            crate::core::diagnostic::context("question", &error.to_string()),
        )
    })?;
    if !value
        .get("function")
        .is_some_and(|function| function == "relate" || function == "annotate")
    {
        return Question::from_json(json);
    }
    sql_question_value(&mut value)?;
    Question::from_json(&value.to_string())
}
