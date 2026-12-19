//! What the language layers and the database hosts share beside the general call:
//! interface version checks, the errors a layer reports itself, question and toolbox
//! builders, SQL settings and value conversion, and row projections. Calls run through
//! [`crate::OperationCall`].
mod builders;
mod sql;
mod sql_routines;
mod sql_values;
use super::*;
use crate::Code;
pub use builders::{QuestionBuilder, ToolboxBuilder};
use sql::sql_threshold;
pub use sql::{
    sql_keeps, sql_postgres_id_error, sql_postgres_record, sql_postgres_result, sql_postgres_row,
    sql_question, sql_settings, sql_settings_arguments, sql_settings_with_policy,
};
pub use sql_routines::{
    SqlDistinct, sql_call_engine, sql_load_routine, sql_request_limit, sql_routine_describe_json,
    sql_routine_distinct, sql_routine_max_asks, sql_routine_without_distinct,
};
pub use sql_values::{
    SQL_COLUMNS, SqlCell, sql_argument_names, sql_cells, sql_general_call_error,
    sql_question_arguments, sql_question_call_error, sql_request, sql_spans,
};
/// Reject incompatible native versions before any row or client operation.
/// # Errors
/// Requires equal majors and an engine minor at least the required minor.
pub fn check_version(required: u32, actual: u32) -> Result<(), Error> {
    if required >> 16 != actual >> 16 || (actual & 0xffff) < (required & 0xffff) {
        Err(abi_error())
    } else {
        Ok(())
    }
}
/// Construct the shared error for an invalid native layout or protocol.
#[must_use]
pub fn abi_error() -> Error {
    super::abi_error()
}
/// Explain how a C caller initializes an empty row output without changing its ABI error code.
#[must_use]
pub fn uninitialized_row_error() -> Error {
    Error::from_contract(
        Code::UsageAbi,
        "row.struct_size is 0; initialize it with THINKTHEN_ROW_INIT",
    )
}
/// Map a caught native-boundary panic without unwinding through a host.
#[must_use]
pub fn internal_error() -> Error {
    Error::from_contract(Code::InternalBug, "the native operation could not complete")
}

/// Summarize failed records with the engine's shared message and first failure code.
#[must_use]
pub fn records_failed(first: &Error, failed: usize, total: u64, position: u64) -> Error {
    first.records_failed(failed, total, position)
}

/// Admit an explicit native settings URL without resolving any credentials.
/// # Errors
/// Returns the shared URL policy error.
pub fn validate_url(text: &str) -> Result<(), Error> {
    crate::backend::validate_url(text).map(|_| ())
}
/// Report host settings that cannot enter the canonical representation.
#[must_use]
pub fn settings_conversion_error() -> Error {
    crate::layer_error(Code::UsageSettings, None, crate::Language::C)
}
/// Report a host question that cannot enter the canonical representation.
#[must_use]
pub fn question_conversion_error() -> Error {
    crate::layer_error(Code::UsageQuestion, None, crate::Language::C)
}

/// Report a wrong native argument value using the engine's stable code and message.
#[must_use]
pub fn argument_error(code: Code) -> Error {
    crate::operation::argument_error(code)
}

/// Admit settings for a native constructor explicitly documented as from-environment.
/// # Errors
/// Returns the shared settings error for an invalid request allowance.
pub fn environment_settings(
    variable: impl Fn(&str) -> Option<String>,
) -> Result<crate::Settings, crate::Error> {
    crate::Settings::default().environment_request_limit(variable("THINKTHEN_MAX_REQUESTS"))
}

/// How a language layer opens a client for the general call.
#[non_exhaustive]
#[derive(Debug)]
pub struct Opening {
    /// The caller's settings, or the environment's when it gave none.
    pub settings: crate::Settings,
    /// The caller's language, so hints name its functions.
    pub language: crate::Language,
    /// The unit the caller's text positions count in.
    pub offsets: OffsetUnit,
    /// What the client's general calls may do.
    pub allowed: crate::Allowed,
}

/// Admit `{"settings": {...}, "language": "go", "offsets": "utf8"}`. Without
/// `settings`, the environment chooses them, as for a client opened with none.
///
/// Three optional members limit the client's general calls, as
/// [`crate::Allowed`] says: `operations`, the names of the operations its
/// calls may run; `allow_shell`, true to allow a request that asks to start
/// a program (defaults to false); and `other_backends`, false to keep calls to
/// the backend the client was opened with. Null for any of them is
/// refused, never read as no limit. They limit only the general calls of the
/// client, not the older typed C functions given the same client. A fourth,
/// `max_request_bytes`, lowers or raises the most bytes a request may hold,
/// 64 MiB unless set.
/// # Errors
/// Returns `usage.settings` for options that are not valid, or the settings' own error.
pub fn opening(json: &str, variable: impl Fn(&str) -> Option<String>) -> Result<Opening, Error> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Wire {
        #[serde(default)]
        settings: Option<Box<serde_json::value::RawValue>>,
        language: crate::Language,
        offsets: OffsetUnit,
        // Absent is every operation; null is refused, never read as no limit.
        #[serde(default, deserialize_with = "present")]
        operations: Option<Vec<String>>,
        // A bool refuses null itself; shell execution defaults to false.
        #[serde(default)]
        allow_shell: bool,
        #[serde(default = "yes")]
        other_backends: bool,
        #[serde(default, deserialize_with = "present")]
        max_request_bytes: Option<std::num::NonZeroUsize>,
    }
    const fn yes() -> bool {
        true
    }
    fn present<'de, D: serde::Deserializer<'de>, T: serde::Deserialize<'de>>(
        deserializer: D,
    ) -> Result<Option<T>, D::Error> {
        T::deserialize(deserializer).map(Some)
    }
    let wire: Wire = serde_json::from_str(json).map_err(|error| {
        Error::from_contract(
            Code::UsageSettings,
            crate::core::diagnostic::context("client", &error.to_string()),
        )
    })?;
    let mut allowed = crate::Allowed::default()
        .shell(wire.allow_shell)
        .other_backends(wire.other_backends);
    if let Some(operations) = &wire.operations {
        allowed = allowed.operations(operations.iter().map(String::as_str))?;
    }
    if let Some(bytes) = wire.max_request_bytes {
        allowed = allowed.max_request_bytes(bytes);
    }
    let settings = match wire.settings {
        Some(settings) => crate::Settings::from_json(settings.get())?,
        None => environment_settings(variable)?,
    };
    Ok(Opening {
        settings,
        language: wire.language,
        offsets: wire.offsets,
        allowed,
    })
}

/// The error a layer raises itself, from `{"code": "usage.closed", "language":
/// "go"}` with an optional `"function"`, worded as [`crate::layer_error`] words it.
/// With a `"site"` from [`crate::LayerSite`], and the entry's `"name"` for a form
/// site, the core words the case as its own check does; the code must be the
/// site's. A request that is not valid, such as an unknown site, gives
/// `usage.argument`.
#[must_use]
pub fn layer_error_json(json: &str) -> Error {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Wire {
        code: Code,
        language: crate::Language,
        #[serde(default)]
        function: Option<crate::FunctionName>,
        #[serde(default)]
        site: Option<crate::LayerSite>,
        #[serde(default)]
        name: Option<String>,
    }
    let invalid = |message: String| {
        Error::from_contract(
            Code::UsageArgument,
            crate::core::diagnostic::context("error", &message),
        )
    };
    match serde_json::from_str::<Wire>(json) {
        Ok(Wire {
            site: Some(site),
            code,
            name,
            ..
        }) => {
            if site.code() != code {
                return invalid(format!(
                    "site `{}` gives `{}`, not `{}`",
                    site.as_str(),
                    site.code().as_str(),
                    code.as_str()
                ));
            }
            site.error(name.as_deref())
                .unwrap_or_else(|refusal| refusal)
        }
        Ok(Wire { name: Some(_), .. }) => invalid("a name needs a site".to_owned()),
        Ok(wire) => crate::layer_error(wire.code, wire.function, wire.language),
        Err(error) => invalid(error.to_string()),
    }
}

/// Encode native answer buffers in the selected host string units.
/// # Errors
/// Returns the shared internal error if a typed row cannot be encoded.
pub fn host_row_json(row: &AnyRow) -> Result<serde_json::Value, Error> {
    let mut projection = row.clone();
    crate::core::results::offsets::host(&mut projection);
    serde_json::to_value(projection).map_err(|_| internal_error())
}
/// Detach an admitted form outcome with its actual parent row metadata.
/// The resulting row retains neither the other entries nor the original record.
#[doc(hidden)]
#[must_use]
pub fn entry_row(
    parent: &crate::results::Row<crate::questions::Annotate>,
    entry: crate::results::AnnotationEntry,
) -> AnyRow {
    entry.into_row(parent)
}

/// Borrow an admitted question's ordered domain for native enum projection.
#[doc(hidden)]
#[must_use]
pub fn question_words(question: &crate::Question) -> Vec<String> {
    match question {
        crate::Question::Choose(q) => q
            .inner
            .static_options()
            .map(|options| options.iter().map(|v| v.label().to_owned()).collect())
            .unwrap_or_default(),
        crate::Question::Tag(q) => q
            .inner
            .labels
            .iter()
            .map(|v| v.label().to_owned())
            .collect(),
        crate::Question::Score(q) => q
            .inner
            .levels
            .iter()
            .map(|v| v.label().to_owned())
            .collect(),
        crate::Question::Rank(q) => q
            .inner
            .levels
            .iter()
            .map(|v| v.label().to_owned())
            .collect(),
        _ => Vec::new(),
    }
}
/// Retain row identity while replacing an unrepresentable host outcome.
#[doc(hidden)]
#[must_use]
pub fn row_failed(row: AnyRow, error: Error) -> AnyRow {
    row.failure_row(error, None)
}

/// Replace the admitted identifier for an explicit SQL selected identifier.
/// SQL-only JSON classes have no typed identifier; their exact bytes remain adapter metadata.
#[doc(hidden)]
#[must_use]
pub fn row_selected_id(mut row: AnyRow, id: &str) -> AnyRow {
    row.replace_id(serde_json::from_str(id).ok());
    row
}
