//! Admission preserves the shared typed row contract and exact case identities.
use super::{AuditInput, AuditOptions, invalid};
use crate::{AnyRow, BackendName, Error, FunctionName, OffsetUnit, Question, RecordId};
use serde::{Deserialize, Serialize};

/// One saved run's explicit question and input representation.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    /// Format version. Version two adds a question meaning for reusable labels.
    pub(crate) version: u32,
    /// The complete admitted question, including thresholds and selected fields.
    pub(crate) question: Question,
    /// Optional execution name used by the original run.
    pub(crate) name: Option<String>,
    /// Identity emitted by the engine for this question and name.
    pub(crate) question_identity: String,
    /// Owner-supplied essential ask, shared by equivalent wordings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) question_meaning: Option<String>,
    /// Function discriminator, checked against the admitted question.
    pub(crate) function: FunctionName,
    /// Attempted backend.
    pub(crate) backend: BackendName,
    /// Actual saved model identifier; aliases are not immutable revisions.
    pub(crate) model: String,
    /// Stable, non-secret service identity (adapter path, normalized address digest, model).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) service_identity: Option<crate::results::ServiceIdentity>,
    /// Caller-defined identity for the record/candidate presentation.
    pub(crate) input_representation: String,
    /// Convention used by saved find spans and gold spans.
    pub(crate) offset_unit: OffsetUnit,
    /// Complete expected case inventory, including cases without result rows.
    pub(crate) expected_cases: Vec<RecordId>,
}
/// The offset unit's schema, written here because the core's own sources stay
/// free of the JSON map type a derive would use.
impl schemars::JsonSchema for OffsetUnit {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "OffsetUnit".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "String index convention selected once per call.",
            "oneOf": [
                {
                    "type": "string",
                    "const": "utf8",
                    "description": "Zero-based UTF-8 bytes with an exclusive end."
                },
                {
                    "type": "string",
                    "const": "utf16",
                    "description": "Zero-based UTF-16 units with an exclusive end."
                },
                {
                    "type": "string",
                    "const": "code_points",
                    "description": "Zero-based Unicode scalar values with an exclusive end."
                },
                {
                    "type": "string",
                    "const": "code_points_inclusive",
                    "description": "One-based Unicode scalar values with an inclusive end, as R uses."
                }
            ]
        })
    }
}

impl Manifest {
    /// The manifest of a run of `question` with the name, backend and model
    /// `source` names, as `--save-run` and the `run` operation write it: saved
    /// rows count characters, and labels are keyed by `meaning`, by default the
    /// question's text.
    ///
    /// # Errors
    /// Refuses a blank meaning.
    pub(crate) fn of_run(
        question: Question,
        source: &crate::results::Source,
        meaning: Option<String>,
        input_representation: String,
        expected_cases: Vec<RecordId>,
    ) -> Result<Self, Error> {
        Ok(Self {
            version: 2,
            question_meaning: Some(question_meaning(&question, meaning)?),
            name: source.name().map(str::to_owned),
            question_identity: source.question_identity().to_owned(),
            function: question.function(),
            backend: source.backend(),
            model: source.model().to_owned(),
            service_identity: source.service_identity().cloned(),
            input_representation,
            offset_unit: OffsetUnit::CodePoints,
            expected_cases,
            question,
        })
    }

    /// The run's stable service identity, falling back to the built-in route for older manifests.
    pub(crate) fn effective_service_identity(&self) -> crate::results::ServiceIdentity {
        self.service_identity
            .clone()
            .unwrap_or_else(|| crate::backend::default_service_identity(self.backend, &self.model))
    }

    /// Key used by reviewed labels. Older manifests keep their execution key.
    ///
    /// # Errors
    /// Refuses incompatible versions or a blank essential ask.
    pub(crate) fn label_identity(&self) -> Result<String, Error> {
        match (self.version, self.question_meaning.as_deref()) {
            (1, None) => Ok(self.question_identity.clone()),
            (2, Some(meaning)) if !meaning.trim().is_empty() => {
                let domain = match &self.question {
                    Question::Choose(question) => {
                        let Some(options) = question.inner.static_options() else {
                            return Err(invalid(
                                "audit does not support choose with choices_field",
                            ));
                        };
                        options
                            .iter()
                            .map(|option| option.label())
                            .collect::<std::collections::BTreeSet<_>>()
                    }
                    _ => std::collections::BTreeSet::new(),
                };
                meaning_identity(self.function, meaning, domain)
            }
            _ => Err(invalid(
                "a current run manifest requires a nonblank question meaning",
            )),
        }
    }

    pub(super) fn validate(&self, options: AuditOptions, input: AuditInput) -> Result<(), Error> {
        if self.function != self.question.function() {
            return Err(invalid(
                "audit manifest version or function is incompatible",
            ));
        }
        if let Question::Choose(question) = &self.question
            && question.is_dynamic()
        {
            return Err(invalid("audit does not support choose with choices_field"));
        }
        match input {
            AuditInput::Ordinary
                if !matches!(
                    self.function,
                    FunctionName::Decide
                        | FunctionName::Filter
                        | FunctionName::Choose
                        | FunctionName::Find
                ) =>
            {
                return Err(invalid("audit supports decide, filter, choose and find"));
            }
            AuditInput::Annotate if self.function != FunctionName::Annotate => {
                return Err(invalid("side-question fitting requires an annotate run"));
            }
            _ => {}
        }
        if self.model.trim().is_empty() || self.input_representation.trim().is_empty() {
            return Err(invalid(
                "audit requires model and input representation metadata",
            ));
        }
        if self.expected_cases.len() > options.max_cases.get()
            || options.bins.get() > options.max_cases.get()
        {
            return Err(invalid(
                "audit inventory or bins exceed the configured case limit",
            ));
        }
        if self.question_identity
            != crate::contract_driver::identity(&self.question, self.name.as_deref())?
        {
            return Err(invalid(
                "manifest identity does not match its complete question and name",
            ));
        }
        Ok(())
    }
    pub(super) fn check_row(&self, row: &AnyRow) -> Result<(), Error> {
        let source = row.source();
        if row.function() != self.function
            || source.question_identity() != self.question_identity
            || source.name() != self.name.as_deref()
            || source.backend() != self.backend
            || source.model() != self.model
            || self
                .service_identity
                .as_ref()
                .is_some_and(|expected| source.service_identity() != Some(expected))
        {
            return Err(invalid(
                "saved row belongs to a different question, backend or model group",
            ));
        }
        Ok(())
    }
}
/// The given question meaning, or by default the question's own text.
///
/// # Errors
/// Refuses a blank meaning.
pub(crate) fn question_meaning(
    question: &Question,
    given: Option<String>,
) -> Result<String, Error> {
    match given {
        Some(meaning) if !meaning.trim().is_empty() => Ok(meaning),
        Some(_) => Err(invalid("question meaning must be nonblank")),
        None => {
            let encoded = serde_json::to_value(question.applied())
                .map_err(|_| invalid("the question meaning could not be encoded"))?;
            Ok(encoded
                .get("question")
                .and_then(serde_json::Value::as_str)
                .map_or_else(|| encoded.to_string(), str::to_owned))
        }
    }
}
/// The label key shared by every wording, bar and model of one essential ask.
pub(crate) fn meaning_identity(
    function: FunctionName,
    meaning: &str,
    domain: std::collections::BTreeSet<&str>,
) -> Result<String, Error> {
    crate::contract_driver::hash_identity(&("thinkthen.question/1", function, meaning, domain))
}
/// A label in the admitted domain of the selected function.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum Gold {
    /// A decide/filter truth value (the target for yes probability).
    Boolean(bool),
    /// A choose label.
    Choice(String),
    /// A find span in the manifest's declared units, with an exclusive end
    /// except for the explicitly declared inclusive convention.
    Span {
        /// Beginning of the gold span.
        start: usize,
        /// End of the gold span.
        end: usize,
    },
    /// A find candidate, resolved through this key entry's explicit span map.
    Candidate {
        /// Exact candidate identity; strings and integers remain distinct.
        candidate_id: RecordId,
    },
    /// Explicit JSON null means a labeled find-none case.
    None(()),
}
impl Gold {
    pub(super) fn validate(&self, manifest: &Manifest) -> Result<(), Error> {
        let function = manifest.function;
        if let (Self::Choice(gold), Question::Choose(question)) = (self, &manifest.question) {
            let Some(options) = question.inner.static_options() else {
                return Err(invalid("audit does not support choose with choices_field"));
            };
            if !options.iter().any(|option| option.label() == gold) {
                return Err(invalid(
                    "a gold choice is absent from the admitted question options",
                ));
            }
        }
        if matches!(
            (function, self),
            (
                FunctionName::Decide | FunctionName::Filter | FunctionName::Annotate,
                Self::Boolean(_)
            ) | (
                FunctionName::Choose | FunctionName::Annotate,
                Self::Choice(_)
            ) | (FunctionName::Find, Self::None(()))
        ) || matches!((function,self), (FunctionName::Find, Self::Span { start,end }) if start <= end)
        {
            Ok(())
        } else {
            Err(invalid(
                "a gold label is outside the selected function's domain",
            ))
        }
    }
}
fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Gold>, D::Error> {
    Gold::deserialize(deserializer).map(Some)
}
/// One label joined by exact ID and question identity, never by input position.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GoldCase {
    /// Exact string or integer case identifier.
    pub(crate) case_id: RecordId,
    /// Reviewed question key from the run manifest; independent of setup in version two.
    pub(crate) question_identity: String,
    /// Missing is unlabeled; explicit null is `Some(Gold::None(()))`.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<Gold>")]
    pub(crate) gold: Option<Gold>,
    /// Optional per-case candidate identities and spans for find gold.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) candidates: Vec<CandidateSpan>,
}

/// One candidate's exact identity and span in the manifest's offset unit.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CandidateSpan {
    /// Candidate identifier, unique within its case.
    pub(crate) id: RecordId,
    /// Span beginning.
    pub(crate) start: usize,
    /// Span end, using the manifest's convention.
    pub(crate) end: usize,
}
impl GoldCase {
    pub(super) fn resolve(self, manifest: &Manifest) -> Result<Option<Gold>, Error> {
        let mut candidates = std::collections::BTreeMap::new();
        let mut spans = std::collections::BTreeSet::new();
        for candidate in self.candidates {
            let valid = if manifest.offset_unit == OffsetUnit::CodePointsInclusive {
                candidate.start > 0 && candidate.start <= candidate.end
            } else {
                candidate.start < candidate.end
            };
            if !valid
                || !spans.insert((candidate.start, candidate.end))
                || candidates
                    .insert(
                        super::id_key(&candidate.id)?,
                        (candidate.start, candidate.end),
                    )
                    .is_some()
            {
                return Err(invalid(
                    "find candidate spans require valid spans, unique IDs and unique spans",
                ));
            }
        }
        match self.gold {
            Some(Gold::Candidate { candidate_id }) if manifest.function == FunctionName::Find => {
                let (start, end) = candidates
                    .get(&super::id_key(&candidate_id)?)
                    .copied()
                    .ok_or_else(|| {
                        invalid("gold candidate ID is absent from its explicit span map")
                    })?;
                Ok(Some(Gold::Span { start, end }))
            }
            Some(Gold::Span { start, end }) => {
                let valid = if manifest.offset_unit == OffsetUnit::CodePointsInclusive {
                    start > 0 && start <= end
                } else {
                    start < end
                };
                if !valid {
                    return Err(invalid(
                        "gold span does not match the declared offset convention",
                    ));
                }
                Ok(Some(Gold::Span { start, end }))
            }
            gold => Ok(gold),
        }
    }
}

/// The refusal of a saved row that is not one JSON object with unique members.
pub(super) const NOT_A_ROW: &str = "the saved result must be an object with unique field names";

/// Decode one current typed row, including its optional caller-owned item.
/// # Errors
/// Refuses malformed rows, duplicate fields and unknown extra fields.
pub(crate) fn decode_row(json: &str) -> Result<AnyRow, Error> {
    let mut fields: std::collections::BTreeMap<String, Box<serde_json::value::RawValue>> =
        serde_json::from_str::<Fields>(json)
            .map_err(|_| invalid(NOT_A_ROW))?
            .0;
    // A filter row as a general call gives it says whether it was kept, which
    // the row's own answer decides; a row saved as read keeps that member, and
    // one whose `kept` disagrees with its answer is refused.
    let filter = (fields.get("function")).is_some_and(|function| function.get() == "\"filter\"");
    let kept = match filter.then(|| fields.remove("kept")).flatten() {
        None => None,
        Some(kept) => match kept.get() {
            "true" => Some(true),
            "false" => Some(false),
            _ => {
                return Err(invalid(
                    "a saved filter result's kept must be true or false",
                ));
            }
        },
    };
    let encoded =
        serde_json::to_string(&fields).map_err(|_| invalid("saved row encoding failed"))?;
    let row: AnyRow = serde_json::from_str(&encoded)
        .map_err(|_| invalid("the saved result does not match the current typed row contract"))?;
    if kept.is_some_and(|kept| kept != crate::contract_driver::keeps(&row)) {
        return Err(invalid(
            "a saved filter result's kept disagrees with its answer",
        ));
    }
    Ok(row)
}

struct Fields(std::collections::BTreeMap<String, Box<serde_json::value::RawValue>>);
impl<'de> Deserialize<'de> for Fields {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Fields;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("an object with unique field names")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Fields, A::Error> {
                let mut fields = std::collections::BTreeMap::new();
                while let Some((key, value)) =
                    map.next_entry::<String, Box<serde_json::value::RawValue>>()?
                {
                    if fields.insert(key, value).is_some() {
                        return Err(serde::de::Error::custom("duplicate row field"));
                    }
                }
                Ok(Fields(fields))
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}
