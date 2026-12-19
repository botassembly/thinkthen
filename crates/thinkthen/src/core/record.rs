//! Records: the field a question judges, and the id its row carries.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::ser::{Serialize, Serializer};
use serde_json::value::RawValue;

use crate::core::{
    Code,
    error::{Error, ErrorKind},
};

/// A JSON Pointer, as RFC 6901 defines it. It names the field inside each record.
///
/// The empty pointer, the default, names the whole record.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pointer {
    text: String,
    tokens: Vec<String>,
}

pub(crate) static ROOT_POINTER: Pointer = Pointer {
    text: String::new(),
    tokens: Vec::new(),
};

impl FromStr for Pointer {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let refused = || {
            Error::new(
                ErrorKind::Pointer,
                crate::core::diagnostic::requirement(
                    "field",
                    "a JSON Pointer as RFC 6901 defines it, such as /body",
                    "a string (contents redacted)",
                ),
            )
        };
        let tokens = match text.strip_prefix('/') {
            None if text.is_empty() => Vec::new(),
            None => return Err(refused()),
            Some(rest) => rest
                .split('/')
                .map(|token| unescape(token).ok_or_else(refused))
                .collect::<Result<_, _>>()?,
        };
        Ok(Self {
            text: text.to_owned(),
            tokens,
        })
    }
}

impl Pointer {
    pub(crate) fn is_root(&self) -> bool {
        self.tokens.is_empty()
    }
    pub(crate) fn leaf(&self) -> Option<&str> {
        self.tokens.last().map(String::as_str)
    }
    pub(crate) fn tokens(&self) -> &[String] {
        &self.tokens
    }
    pub(crate) fn as_str(&self) -> &str {
        &self.text
    }
}

impl fmt::Display for Pointer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.text)
    }
}

/// `token` with `~1` read as `/` and `~0` as `~`, or `None` when another `~` appears.
fn unescape(token: &str) -> Option<String> {
    let mut plain = String::with_capacity(token.len());
    let mut chars = token.chars();
    while let Some(next) = chars.next() {
        if next == '~' {
            match chars.next() {
                Some('0') => plain.push('~'),
                Some('1') => plain.push('/'),
                _ => return None,
            }
        } else {
            plain.push(next);
        }
    }
    Some(plain)
}

/// The member or item `token` names inside `value`, if any.
fn step<'a>(value: &'a RawValue, token: &str) -> Option<&'a RawValue> {
    if let Ok(members) = serde_json::from_str::<BTreeMap<String, &'a RawValue>>(value.get()) {
        return members.get(token).copied();
    }
    let items = serde_json::from_str::<Vec<&'a RawValue>>(value.get()).ok()?;
    let canonical = token == "0" || !token.starts_with('0');
    if !canonical || !token.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    items.get(token.parse::<usize>().ok()?).copied()
}

/// The text of a JSON string, or the JSON spelling of any other value.
fn text_of(value: &RawValue) -> Result<String, Error> {
    if value.get() == "null" {
        return Err(Error::from_contract(
            Code::RecordMissing,
            "the record is missing",
        ));
    }
    Ok(serde_json::from_str::<String>(value.get()).unwrap_or_else(|_| value.get().to_owned()))
}

/// The id a row carries: the record's own `id`, or its position from 1.
#[derive(Debug, Clone)]
pub(crate) struct Id(IdKind);

#[derive(Debug, Clone)]
enum IdKind {
    Position(usize),
    Given(Box<RawValue>),
}

impl schemars::JsonSchema for Id {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Id".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        true.into()
    }
}

impl Id {
    pub(crate) const fn position(position: usize) -> Self {
        Self(IdKind::Position(position))
    }
}

impl Serialize for Id {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.0 {
            IdKind::Position(position) => position.serialize(serializer),
            IdKind::Given(id) => id.serialize(serializer),
        }
    }
}

/// One record: the field its question judges, and its id when it names one.
#[derive(Debug, Clone)]
pub(crate) struct Record {
    pub(crate) id: Option<Id>,
    pub(crate) field: Result<String, Error>,
    structured: Option<Box<RawValue>>,
    root: Option<Box<RawValue>>,
    pub(crate) image: Option<super::image::Image>,
}

impl Record {
    pub(crate) fn image(image: super::image::Image) -> Self {
        Self {
            id: None,
            field: Ok(image.reference().to_owned()),
            structured: None,
            root: None,
            image: Some(image),
        }
    }

    pub(crate) fn failed(error: Error) -> Self {
        Self {
            id: None,
            field: Err(error),
            structured: None,
            root: None,
            image: None,
        }
    }

    /// A record whose field is `text`.
    #[must_use]
    pub(crate) fn text(text: impl Into<String>) -> Self {
        Self {
            id: None,
            field: Ok(text.into()),
            structured: None,
            root: None,
            image: None,
        }
    }

    /// A record read from the JSON `line`. Its `id` member, unless missing or
    /// null, becomes the row's id, and `on` names its field. A string is judged as its text and
    /// any other value as its JSON spelling. A field selects a member of an object; a string
    /// holds none, so it ignores `on` and is judged as its text, as a text record is.
    ///
    /// A line that is not JSON fails with `record.json`, and a pointer that finds
    /// nothing fails with `record.missing`. Either fails only this record's row.
    #[must_use]
    pub(crate) fn json(line: &str, on: &Pointer) -> Self {
        let Ok(record) = serde_json::from_str::<&RawValue>(line) else {
            return Self {
                id: None,
                field: Err(Error::new(ErrorKind::Record, "the record is not JSON")),
                structured: None,
                root: None,
                image: None,
            };
        };
        let on = if record.get().starts_with('"') {
            &ROOT_POINTER
        } else {
            on
        };
        let selected = select(record, on);
        let field = selected
            .map(|value| {
                if on.tokens.is_empty()
                    && let Ok(mut members) =
                        serde_json::from_str::<BTreeMap<String, Box<RawValue>>>(value.get())
                {
                    members.remove("id");
                    return serde_json::to_string(&members)
                        .map_err(|_| Error::new(ErrorKind::Record, "the record is not JSON"));
                }
                text_of(value)
            })
            .unwrap_or_else(|| Err(missing(Some(record), on)));
        let structured = selected
            .filter(|value| value.get().starts_with(['{', '[']))
            .map(RawValue::to_owned);
        Self {
            id: step(record, "id")
                .filter(|id| id.get() != "null")
                .map(|id| Id(IdKind::Given(id.to_owned()))),
            field,
            structured,
            root: None,
            image: None,
        }
    }

    /// Like [`Self::json`], while retaining the full root JSON document for
    /// secondary pointers such as dynamic `choices_field`.
    #[must_use]
    pub(crate) fn json_with_root(line: &str, on: &Pointer) -> Self {
        let mut record = Self::json(line, on);
        record.root = serde_json::from_str::<Box<RawValue>>(line).ok();
        record
    }

    /// Like [`Self::json_fields`], while retaining the full root JSON document.
    #[must_use]
    pub(crate) fn json_fields_with_root(line: &str, pointers: &[Pointer]) -> Self {
        let mut record = Self::json_fields(line, pointers);
        record.root = serde_json::from_str::<Box<RawValue>>(line).ok();
        record
    }

    /// Build named field with the same pointer admission as one selection.
    pub(crate) fn json_fields(line: &str, pointers: &[Pointer]) -> Self {
        let mut record = Self::json(line, &ROOT_POINTER);
        let Ok(raw) = serde_json::from_str::<&RawValue>(line) else {
            return record;
        };
        // A string holds no members, so it is judged as its text.
        if raw.get().starts_with('"') {
            return record;
        }
        let mut fields = BTreeMap::new();
        for pointer in pointers {
            let selected = Self::json(line, pointer);
            if let Err(error) = selected.field {
                record.field = Err(error);
                return record;
            }
            let Some(value) = select(raw, pointer) else {
                record.field = Err(missing(Some(raw), pointer));
                return record;
            };
            let Some(name) = pointer.leaf() else {
                record.field = Err(Error::new(
                    ErrorKind::Pointer,
                    "repeated field requires named fields",
                ));
                return record;
            };
            fields.insert(name, value);
        }
        match serde_json::to_string(&fields) {
            Ok(json) => {
                record.structured = serde_json::from_str(&json).ok();
                record.field = Ok(json);
            }
            Err(_) => record.field = Err(Error::new(ErrorKind::Record, "the record is not JSON")),
        }
        record
    }

    /// Read a pointer within this record's selected field. Text stays text.
    ///
    /// # Errors
    /// Returns the record's admission error, or `record.missing` for an absent member.
    pub(crate) fn field_at(&self, on: &Pointer) -> Result<String, Error> {
        let text = self.field.as_ref().map_err(Clone::clone)?;
        if on.tokens.is_empty() {
            return Ok(text.clone());
        }
        let selected = self
            .structured
            .as_deref()
            .and_then(|record| select(record, on))
            .ok_or_else(|| missing(self.structured.as_deref(), on))?;
        let text = text_of(selected)?;
        validate_field(&text, selected.get().starts_with(['{', '[']))?;
        Ok(text)
    }

    /// Borrow the retained root JSON document, falling back to a root-level
    /// structured field (such as in `annotate`).
    #[must_use]
    pub(crate) fn root_json(&self) -> Option<&RawValue> {
        self.root.as_deref().or(self.structured.as_deref())
    }

    /// Select a raw JSON value at `on` within this record's root JSON document.
    ///
    /// # Errors
    /// Returns `record.missing` when the record has no JSON root, the pointer
    /// finds nothing, or the selected value is JSON `null`.
    pub(crate) fn raw_at(&self, on: &Pointer) -> Result<&RawValue, Error> {
        let root = self.root_json();
        let selected = root
            .and_then(|record| select(record, on))
            .ok_or_else(|| missing(root, on))?;
        if selected.get() == "null" {
            return Err(Error::from_contract(
                Code::RecordMissing,
                format!("the record holds null at {on}"),
            ));
        }
        Ok(selected)
    }
}

fn validate_field(text: &str, structured: bool) -> Result<(), Error> {
    let empty_container = structured
        && match text.chars().next() {
            Some('{') => serde_json::from_str::<BTreeMap<String, &RawValue>>(text)
                .is_ok_and(|values| values.is_empty()),
            Some('[') => {
                serde_json::from_str::<Vec<&RawValue>>(text).is_ok_and(|values| values.is_empty())
            }
            _ => false,
        };
    if text.trim().is_empty() || empty_container {
        return Err(Error::from_contract(
            Code::RecordEmpty,
            "the record is empty",
        ));
    }
    Ok(())
}

fn missing(record: Option<&RawValue>, on: &Pointer) -> Error {
    let object_field = on.tokens.first().is_some_and(|token| {
        token != "-" && (token.is_empty() || !token.bytes().all(|byte| byte.is_ascii_digit()))
    });
    let values =
        record.and_then(|record| serde_json::from_str::<Vec<&RawValue>>(record.get()).ok());
    let message = match values {
        Some(values) if object_field => format!(
            "the record is an array of {} values and holds nothing at {on}. Use the stream form of the call to judge each value",
            values.len()
        ),
        _ => format!("the record holds nothing at {on}"),
    };
    Error::new(ErrorKind::Missing, message)
}

fn select<'a>(record: &'a RawValue, on: &Pointer) -> Option<&'a RawValue> {
    on.tokens
        .iter()
        .try_fold(record, |value, token| step(value, token))
}

/// A record whose selected field passed admission.
#[derive(Debug, Clone)]
pub(crate) struct AdmittedRecord(Record);

impl AdmittedRecord {
    /// Admit a record before preparing any question about it.
    ///
    /// # Errors
    /// Returns the record's parse or field-selection error.
    pub(crate) fn new(record: Record) -> Result<Self, Error> {
        let field = record.field.as_ref().map_err(Clone::clone)?;
        validate_field(field, record.structured.is_some())?;
        Ok(Self(record))
    }

    /// The admitted field.
    #[must_use]
    #[expect(
        clippy::expect_used,
        reason = "admission rejects every record without field"
    )]
    pub(crate) fn field(&self) -> &str {
        self.0.field.as_deref().expect("admitted field")
    }

    /// The original record, including its selected JSON type.
    #[must_use]
    pub(crate) const fn record(&self) -> &Record {
        &self.0
    }

    pub(crate) fn text(text: impl Into<String>) -> Self {
        Self(Record::text(text))
    }

    /// An admitted text field that retains a copy of its enclosing JSON root
    /// so member functions (such as dynamic `choose`) can read sibling pointers.
    pub(crate) fn with_text_and_root(text: impl Into<String>, root: Option<Box<RawValue>>) -> Self {
        let mut record = Record::text(text);
        record.root = root;
        Self(record)
    }
}

impl serde::Serialize for Pointer {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.text)
    }
}
impl<'de> serde::Deserialize<'de> for Pointer {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <String as serde::Deserialize>::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}
impl schemars::JsonSchema for Pointer {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Pointer".into()
    }
    #[allow(
        clippy::disallowed_types,
        reason = "schema metadata describes a typed JSON Pointer"
    )]
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({"type":"string", "format":"json-pointer"})
    }
}
