//! Every failure: a stable code, a family and one message.

use serde::ser::{Serialize, Serializer};
use std::sync::Arc;

use super::code::Code;
use super::language::Language;
use super::questions::FunctionName;

/// Which part of a call failed. Each family maps to one exit code.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// The caller's arguments or question are wrong.
    Usage,
    /// One input record could not be admitted.
    Record,
    /// An unexpected engine fault stopped the call.
    Internal,
    /// The backend could not be reached, refused, or answered badly.
    Backend,
    /// A local file or stream could not be read or written.
    Local,
}

/// What a caller does about a failure. Every code has exactly one class, and a
/// language layer maps the six classes to its own error types.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// The caller's mistake: fix the question, the arguments or the input.
    Usage,
    /// A set-up problem: the key, the library or the local machine.
    Setup,
    /// The backend failed, refused or answered badly.
    Backend,
    /// One record failed; the others still have results.
    Record,
    /// The caller cancelled the call.
    Cancelled,
    /// A fault in ThinkThen.
    Internal,
}

impl Class {
    /// Every class, in a stable order.
    pub const ALL: &'static [Self] = &[
        Self::Usage,
        Self::Setup,
        Self::Backend,
        Self::Record,
        Self::Cancelled,
        Self::Internal,
    ];

    /// The class's name on the wire.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::Setup => "setup",
            Self::Backend => "backend",
            Self::Record => "record",
            Self::Cancelled => "cancelled",
            Self::Internal => "internal",
        }
    }
}

/// The kind of a failure. Its code never changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ErrorKind {
    /// A threshold is not a valid cut or band.
    Threshold,
    /// A question is blank or malformed.
    Question,
    /// A caller-defined name contains U+0000.
    Name,
    /// Client settings do not match their public grammar.
    Settings,
    /// The selected backend name is unknown.
    Backend,
    /// A batch size is not a whole number of at least 1.
    Batch,
    /// A pointer is not a JSON Pointer.
    Pointer,
    /// A record is not JSON.
    Record,
    /// A record holds nothing where the pointer points.
    Missing,
    /// One record's question is too large for a request on its own.
    BackendLimit,
    /// A backend address is invalid or sends credentials without encryption.
    Url,
    /// No API key is set.
    KeyMissing,
    /// The backend could not be reached.
    Transport,
    /// The backend answered with an error status.
    Status,
    /// The backend's reply does not answer the request.
    Reply,
    /// The caller cancelled the call.
    Cancelled,
    /// A local file or stream could not be read or written.
    Io,
    /// A toolbox cannot be read as valid named questions.
    #[cfg(feature = "command")]
    Toolbox,
}

impl Family {
    /// The canonical host error-family name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::Record => "record",
            Self::Internal => "internal",
            Self::Backend => "backend",
            Self::Local => "local",
        }
    }
}

/// A failure with its kind and its message.
#[non_exhaustive]
#[derive(Debug, Clone, schemars::JsonSchema)]
#[schemars(with = "ErrorWire<'static, Code>")]
pub struct Error {
    message: String,
    code: Code,
    pub(crate) http_status: Option<u16>,
    pub(crate) source: Option<Arc<dyn std::error::Error + Send + Sync>>,
    hint: Option<Hint>,
    ask_cap: bool,
}

/// A message worded for the caller's language, such as one whose last words name its function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hint {
    /// Filter was given a low/high band, which only decide takes.
    Band,
    /// A call that takes one record was given a collection.
    OneRecord(FunctionName),
    /// A client kept to its own backend was given a fitted route.
    Route,
}

impl Hint {
    /// The message in `language`'s names, or in words every caller shares.
    fn message(self, language: Option<Language>) -> String {
        let name = |function: FunctionName| format!("{function:?}").to_lowercase();
        match (self, language) {
            (Self::Band, None) => {
                "filter takes one numeric cut; use decide over the records with a low/high band"
                    .to_owned()
            }
            (Self::Band, Some(language)) => format!(
                "filter takes one numeric cut; for a low/high band, use {}",
                language.many(FunctionName::Decide)
            ),
            (Self::OneRecord(function), None) => format!(
                "{} takes one record; give many records to a call that takes many",
                name(function)
            ),
            (Self::OneRecord(function), Some(language)) => format!(
                "{} takes one record; for many records, use {}",
                name(function),
                language.many(function)
            ),
            (Self::Route, Some(Language::Sql)) => "route: fitted routing is not supported in \
                SQL; run a routing rule from an SDK or the command line"
                .to_owned(),
            (Self::Route, _) => "route: fitted routing asks several backends, and this client \
                asks only its own; run a routing rule from a client that may ask other backends"
                .to_owned(),
        }
    }
}

impl Error {
    pub(crate) fn records_failed(&self, failed: usize, total: u64, position: u64) -> Self {
        let mut error = self.clone();
        error.hint = None;
        error.message = format!(
            "{failed} of {total} records failed; the first, at position {position}, failed with {}: {}",
            self.code.as_str(),
            self.message
        );
        error
    }

    pub(crate) fn from_contract(code: Code, message: impl Into<String>) -> Self {
        Self {
            message: escape_diagnostic(&message.into()),
            code,
            http_status: None,
            source: None,
            hint: None,
            ask_cap: false,
        }
    }

    pub(crate) const fn with_ask_cap(mut self) -> Self {
        self.ask_cap = true;
        self
    }

    pub(crate) const fn is_key_rejection(&self) -> bool {
        matches!(self.http_status, Some(401 | 403))
    }

    pub(crate) const fn is_ask_cap(&self) -> bool {
        self.ask_cap
    }

    /// A failure of `kind` that says `message`.
    #[must_use]
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            message: escape_diagnostic(&message.into()),
            code: kind.contract_code(),
            http_status: None,
            source: None,
            hint: None,
            ask_cap: false,
        }
    }

    /// An error whose message ends with a hint, worded for `language` when known.
    pub(crate) fn hinted(code: Code, hint: Hint, language: Option<Language>) -> Self {
        let mut error = Self::from_contract(code, hint.message(language));
        error.hint = Some(hint);
        error
    }

    /// Word this error's hint, if it has one, in `language`'s names.
    #[must_use]
    pub fn for_language(mut self, language: Language) -> Self {
        if let Some(hint) = self.hint {
            self.message = escape_diagnostic(&hint.message(Some(language)));
        }
        self
    }

    /// The stable typed identity of this error.
    #[must_use]
    pub const fn code(&self) -> Code {
        self.code
    }

    /// What a caller does about this error, from its code.
    #[must_use]
    pub const fn class(&self) -> Class {
        self.code.class()
    }

    /// The library's diagnostic message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The HTTP status when the backend returned one.
    #[must_use]
    pub const fn http_status(&self) -> Option<u16> {
        self.http_status
    }
}

impl Serialize for Error {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ErrorWire {
            code: self.code,
            message: &self.message,
            http_status: self.http_status,
        }
        .serialize(serializer)
    }
}

// Schema derives emit JSON metadata maps in sibling impls, scoped to these values.
#[allow(
    clippy::disallowed_types,
    reason = "schema derivation builds metadata; field remains typed"
)]
mod wire {
    #[derive(serde::Serialize, schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub(crate) struct ErrorWire<'a, C> {
        pub(super) code: C,
        pub(super) message: &'a str,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(with = "u16")]
        pub(super) http_status: Option<u16>,
    }
}
pub(crate) use wire::ErrorWire;

/// Escape actual diagnostic controls once, preserving printable text and literal escapes.
#[must_use]
pub(crate) fn escape_diagnostic(text: &str) -> String {
    text.chars().fold(
        String::with_capacity(text.len()),
        |mut escaped, character| {
            match character {
                '\u{0008}' => escaped.push_str("\\b"),
                '\t' => escaped.push_str("\\t"),
                '\n' => escaped.push_str("\\n"),
                '\u{000c}' => escaped.push_str("\\f"),
                '\r' => escaped.push_str("\\r"),
                value if value.is_control() || matches!(value, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') => {
                    escaped.push_str(&format!("\\u{:04x}", u32::from(value)))
                }
                value => escaped.push(value),
            }
            escaped
        },
    )
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_deref()
            .map(|source| source as &dyn std::error::Error)
    }
}

impl PartialEq for Error {
    fn eq(&self, other: &Self) -> bool {
        self.code == other.code
            && self.message == other.message
            && self.http_status == other.http_status
    }
}
impl Eq for Error {}

impl<'de> serde::Deserialize<'de> for Error {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            code: Code,
            message: String,
            #[serde(default, deserialize_with = "crate::core::results::optional_value")]
            http_status: Option<u16>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            code: wire.code,
            message: escape_diagnostic(&wire.message),
            http_status: wire.http_status,
            source: None,
            hint: None,
            ask_cap: false,
        })
    }
}

// Private worker conveniences map to the single public code registry.
impl ErrorKind {
    const fn contract_code(self) -> Code {
        match self {
            Self::Threshold => Code::UsageThreshold,
            Self::Question => Code::UsageQuestion,
            Self::Name => Code::UsageName,
            Self::Settings => Code::UsageSettings,
            Self::Backend => Code::UsageBackend,
            Self::Batch => Code::UsageBatch,
            Self::Pointer => Code::UsagePointer,
            Self::Record => Code::RecordJson,
            Self::Missing => Code::RecordMissing,
            Self::BackendLimit => Code::RecordTooLarge,
            Self::Url => Code::UsageUrl,
            Self::KeyMissing => Code::UsageKeyMissing,
            Self::Transport => Code::BackendTransport,
            Self::Status => Code::BackendStatus,
            Self::Reply => Code::BackendReply,
            Self::Cancelled => Code::LocalCancelled,
            Self::Io => Code::LocalIo,
            #[cfg(feature = "command")]
            Self::Toolbox => Code::LocalToolbox,
        }
    }
}

pub(crate) fn local(message: &str) -> Error {
    Error::new(ErrorKind::Io, message)
}
