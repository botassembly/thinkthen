//! Strict requests carry an admitted question separately from client settings.
use crate::{Distinct, Error, ErrorKind, Image, Question, Record};
use serde_json::Value;
use std::num::NonZeroUsize;

/// Per-call execution controls attached to a request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ExecutionOptions {
    pub(crate) distinct: Option<Distinct>,
    pub(crate) max_asks_per_record: Option<NonZeroUsize>,
}

/// A canonical question and its initial input records.
#[non_exhaustive]
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(try_from = "Input")]
#[schemars(with = "Input")]
pub struct Request {
    question: Question,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default)]
    records: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    image_records: Vec<Image>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    distinct: Option<Distinct>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_asks_per_record: Option<NonZeroUsize>,
}
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    #[serde(deserialize_with = "crate::core::diagnostic::question")]
    question: crate::core::questions::RawQuestion,
    #[serde(default)]
    #[serde(deserialize_with = "crate::core::diagnostic::name")]
    name: Option<String>,
    #[serde(default)]
    #[serde(deserialize_with = "crate::core::diagnostic::records")]
    records: Vec<Value>,
    /// PNG or JPEG file bytes as padded standard base64. These follow any JSON records.
    #[serde(default)]
    image_records: Vec<Image>,
    /// Whole-call stateless deduplication: "exact", "window", or a positive integer window size.
    #[serde(default)]
    #[serde(deserialize_with = "crate::core::diagnostic::distinct")]
    distinct: Option<Distinct>,
    /// Maximum asks allowed per record across all rounds.
    #[serde(default)]
    #[serde(deserialize_with = "crate::core::diagnostic::max_asks_per_record")]
    max_asks_per_record: Option<NonZeroUsize>,
}
impl Request {
    /// Start a request with a typed question and no initial records.
    #[must_use]
    pub fn new(question: impl Into<Question>) -> Self {
        Self {
            question: question.into(),
            name: None,
            records: Vec::new(),
            image_records: Vec::new(),
            distinct: None,
            max_asks_per_record: None,
        }
    }
    /// Parse and admit a request without reading files, settings or credentials.
    /// # Errors
    /// Returns the shared question, domain, field or name admission error.
    pub fn from_json(json: &str) -> Result<Self, Error> {
        serde_json::from_str::<Input>(json)
            .map_err(|error| {
                Error::new(
                    ErrorKind::Question,
                    crate::core::diagnostic::context("request", &error.to_string()),
                )
            })?
            .try_into()
    }
    /// Set a validated execution name without resolving a reference.
    /// # Errors
    /// Returns a name error for invalid text.
    pub fn named(mut self, name: impl Into<String>) -> Result<Self, Error> {
        self.name = Some(admit_name(name.into())?);
        Ok(self)
    }
    /// Supply initial JSON records; record admission belongs to execution.
    #[must_use]
    pub fn with_records(mut self, records: impl IntoIterator<Item = Value>) -> Self {
        self.records = records.into_iter().collect();
        self
    }
    /// Supply initial image evidence. These records follow the initial JSON records.
    #[must_use]
    pub fn with_image_records(mut self, images: impl IntoIterator<Item = Image>) -> Self {
        self.image_records = images.into_iter().collect();
        self
    }
    /// Configure stateless whole-call deduplication for this request.
    /// # Errors
    /// Refuses `rank`, which compares records across the collection.
    pub fn with_distinct(mut self, distinct: Distinct) -> Result<Self, Error> {
        if matches!(self.question, Question::Rank(_)) {
            return Err(Error::new(
                ErrorKind::Question,
                crate::core::diagnostic::requirement(
                    "distinct",
                    "a per-record function (not rank)",
                    "rank with distinct",
                ),
            ));
        }
        self.distinct = Some(distinct);
        Ok(self)
    }
    /// Cap the total number of asks prepared for any single record across all rounds.
    #[must_use]
    pub const fn with_max_asks_per_record(mut self, limit: NonZeroUsize) -> Self {
        self.max_asks_per_record = Some(limit);
        self
    }

    pub(crate) fn initial_records(&self) -> Vec<Record> {
        self.records
            .iter()
            .map(Record::json)
            .chain(self.image_records.iter().cloned().map(Record::image))
            .collect()
    }

    pub(crate) fn has_initial_records(&self) -> bool {
        !(self.records.is_empty() && self.image_records.is_empty())
    }

    /// The admitted function and its options.
    #[must_use]
    pub const fn question(&self) -> &Question {
        &self.question
    }
    /// The optional execution name.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }
    /// Initial JSON records in input order.
    #[must_use]
    pub fn records(&self) -> &[Value] {
        &self.records
    }
    /// The configured stateless deduplication mode, if any.
    #[must_use]
    pub const fn distinct(&self) -> Option<Distinct> {
        self.distinct
    }
    /// The configured per-record ask cap, if any.
    #[must_use]
    pub const fn max_asks_per_record(&self) -> Option<NonZeroUsize> {
        self.max_asks_per_record
    }
    pub(crate) const fn execution_options(&self) -> ExecutionOptions {
        ExecutionOptions {
            distinct: self.distinct,
            max_asks_per_record: self.max_asks_per_record,
        }
    }
}
impl TryFrom<Input> for Request {
    type Error = Error;
    fn try_from(value: Input) -> Result<Self, Error> {
        let mut request = Self::new(Question::try_from(value.question)?)
            .with_records(value.records)
            .with_image_records(value.image_records);
        if let Some(distinct) = value.distinct {
            request = request.with_distinct(distinct)?;
        }
        if let Some(limit) = value.max_asks_per_record {
            request = request.with_max_asks_per_record(limit);
        }
        match value.name {
            Some(name) => request.named(name),
            None => Ok(request),
        }
    }
}

/// Admit an execution name: nonblank text without control characters.
pub(crate) fn admit_name(name: String) -> Result<String, Error> {
    crate::core::ask::admit_name(&name)?;
    if name.trim().is_empty() {
        return Err(Error::new(
            ErrorKind::Name,
            crate::core::diagnostic::requirement("name", "a nonblank execution name", "blank text"),
        ));
    }
    Ok(name)
}
