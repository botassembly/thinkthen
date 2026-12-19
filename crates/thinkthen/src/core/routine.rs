//! Pure Tier 1 declarative routine admission: IDs, display safety, disclosure contracts,
//! bounded-window deduplication, and gated step rules.
#![allow(
    clippy::disallowed_types,
    reason = "schema derives construct metadata; routine values remain typed"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use super::ask::is_unsafe_display_char;
use super::diagnostic;
use super::distinct::Distinct;
use super::error::{Error, ErrorKind};
use super::questions::{AnnotatableQuestion, FunctionName, Question, TOOLBOX_LIMIT};
use super::record::Pointer;
use super::results::{AnnotationEntry, Outcome, Status};

/// Maximum number of steps permitted in one Tier 1 routine.
pub const MAX_ROUTINE_STEPS: usize = 8;

/// Maximum Unicode scalar count for a routine description.
pub(crate) const MAX_DESCRIPTION_CHARS: usize = 240;

/// Maximum number of tags on a routine.
pub(crate) const MAX_TAGS: usize = 8;

/// Maximum Unicode scalar count for one routine tag.
pub(crate) const MAX_TAG_CHARS: usize = 32;

/// Maximum ASCII byte length of one routine ID segment (`^[a-z0-9][a-z0-9_-]{0,62}$`).
const MAX_SEGMENT_LEN: usize = 63;

/// Maximum `/`-separated path segments after `<pack>:`.
const MAX_PATH_SEGMENTS: usize = 3;

/// A validated canonical routine identifier of the form `<pack>:<path>`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct RoutineId {
    canonical: String,
    #[serde(skip)]
    #[schemars(skip)]
    colon: usize,
}

impl RoutineId {
    /// Parse and validate a canonical routine identifier `<pack>:<path>`.
    ///
    /// Rejects alias spellings (`std/dq/phi-leak`), path traversal (`.`, `..`), NUL bytes,
    /// control/invisible characters, inline JSON, and Windows drive prefixes before parsing colons.
    ///
    /// # Errors
    /// Returns `usage.name` for any invalid routine identifier.
    pub fn parse(id: &str) -> Result<Self, Error> {
        validate_routine_id(id)
    }

    /// The canonical `<pack>:<path>` identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.canonical
    }

    /// The `<pack>` prefix before `:`.
    #[must_use]
    pub fn pack(&self) -> &str {
        self.canonical.get(..self.colon).unwrap_or_default()
    }

    /// The `<path>` suffix after `:`.
    #[must_use]
    pub fn path(&self) -> &str {
        self.canonical.get(self.colon + 1..).unwrap_or_default()
    }
}

impl std::fmt::Display for RoutineId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.canonical)
    }
}

fn bad_id(reason: &str) -> Error {
    Error::new(
        ErrorKind::Name,
        diagnostic::requirement(
            "id",
            "a canonical routine id <pack>:<path> (1-3 lowercase segments)",
            reason,
        ),
    )
}

fn bad_routine(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::Question, message)
}

fn is_valid_segment(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    let Some((&first, rest)) = bytes.split_first() else {
        return false;
    };
    if bytes.len() > MAX_SEGMENT_LEN {
        return false;
    }
    (first.is_ascii_lowercase() || first.is_ascii_digit())
        && rest
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

/// Validate a routine's relative `<path>` name (1 to 3 `/`-separated lowercase segments).
///
/// # Errors
/// Returns `usage.name` for invalid segment syntax, path traversal, or segment count.
pub fn validate_routine_name(name: &str) -> Result<(), Error> {
    if name.is_empty()
        || name.contains(['\0', '\\', ':'])
        || name.chars().any(is_unsafe_display_char)
    {
        return Err(bad_id("an invalid routine path (contents redacted)"));
    }
    let mut count = 0_usize;
    for segment in name.split('/') {
        count += 1;
        if count > MAX_PATH_SEGMENTS || !is_valid_segment(segment) {
            return Err(bad_id("an invalid routine path (contents redacted)"));
        }
    }
    if count == 0 {
        return Err(bad_id("an empty routine path"));
    }
    Ok(())
}

/// Validate a canonical hierarchical routine identifier `<pack>:<path>`.
///
/// Recognizes Windows drive prefixes (`C:\...`, `C:/...`, `C:...`) before parsing colons,
/// and rejects alias spelling (`std/dq/phi-leak`), `.`, `..`, NUL, and inline paths/JSON.
///
/// # Errors
/// Returns `usage.name` for any non-canonical or unsafe identifier.
pub fn validate_routine_id(id: &str) -> Result<RoutineId, Error> {
    if id.is_empty() {
        return Err(bad_id("an empty routine id"));
    }
    if id.contains('\0') || id.chars().any(is_unsafe_display_char) {
        return Err(bad_id(
            "a string with control or invisible characters (contents redacted)",
        ));
    }
    let bytes = id.as_bytes();
    // Recognize Windows drive prefixes before parsing colons.
    if let (Some(&first), Some(&b':')) = (bytes.first(), bytes.get(1))
        && first.is_ascii_alphabetic()
        && (first.is_ascii_uppercase() || bytes.get(2).is_some_and(|&b| matches!(b, b'\\' | b'/')))
    {
        return Err(bad_id("a Windows drive path (contents redacted)"));
    }
    if id.contains('\\') || id.starts_with(['/', '.', '{']) {
        return Err(bad_id(
            "a filesystem path or inline JSON (contents redacted)",
        ));
    }
    let Some(colon) = id.find(':') else {
        return Err(bad_id(
            "an unqualified or alias spelling without <pack>: (contents redacted)",
        ));
    };
    let pack = id.get(..colon).unwrap_or_default();
    let path = id.get(colon + 1..).unwrap_or_default();
    if path.contains(':') || !is_valid_segment(pack) {
        return Err(bad_id("an invalid pack prefix (contents redacted)"));
    }
    validate_routine_name(path)?;
    Ok(RoutineId {
        canonical: id.to_owned(),
        colon,
    })
}

/// Validate a routine's single-line display-safe description (`1..=240` chars).
pub(crate) fn validate_display_description(description: &str) -> Result<(), Error> {
    if description.trim().is_empty() {
        return Err(bad_routine(diagnostic::requirement(
            "description",
            "a nonblank single-line description",
            "blank text",
        )));
    }
    let count = description.chars().count();
    if count > MAX_DESCRIPTION_CHARS {
        return Err(bad_routine(diagnostic::requirement(
            "description",
            &format!("at most {MAX_DESCRIPTION_CHARS} characters"),
            &format!("{count} characters"),
        )));
    }
    if description
        .chars()
        .any(|ch| matches!(ch, '\n' | '\r') || is_unsafe_display_char(ch))
    {
        return Err(bad_routine(diagnostic::requirement(
            "description",
            "single-line text without control or invisible directional characters",
            "unsafe display characters (contents redacted)",
        )));
    }
    Ok(())
}

/// Validate a routine's display-safe tags (`<= 8` items, each `1..=32` chars, distinct).
pub(crate) fn validate_display_tags(tags: &[String]) -> Result<(), Error> {
    if tags.len() > MAX_TAGS {
        return Err(bad_routine(diagnostic::requirement(
            "tags",
            &format!("at most {MAX_TAGS} tags"),
            &format!("{} tags", tags.len()),
        )));
    }
    let mut seen = BTreeSet::new();
    for tag in tags {
        if tag.trim().is_empty() {
            return Err(bad_routine(diagnostic::requirement(
                "tags",
                "nonblank tags",
                "a blank tag",
            )));
        }
        let count = tag.chars().count();
        if count > MAX_TAG_CHARS {
            return Err(bad_routine(diagnostic::requirement(
                "tags",
                &format!("tags of at most {MAX_TAG_CHARS} characters"),
                &format!("a tag of {count} characters"),
            )));
        }
        if tag
            .chars()
            .any(|ch| matches!(ch, '\n' | '\r') || is_unsafe_display_char(ch))
        {
            return Err(bad_routine(diagnostic::requirement(
                "tags",
                "tags without control, newline, or invisible directional characters",
                "an unsafe tag (contents redacted)",
            )));
        }
        if !seen.insert(tag.as_str()) {
            return Err(bad_routine(diagnostic::requirement(
                "tags",
                "distinct tags",
                "a duplicate tag",
            )));
        }
    }
    Ok(())
}

/// How a routine maps input records to output rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RowCardinality {
    /// One output row per input record in original input order.
    Preserve,
    /// Keeps matching records with original positions and IDs preserved.
    Filter,
    /// Reorders records by rank (optionally truncated to `top`).
    Rank,
}

/// The caller-visible answer shape produced by a routine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RoutineAnswerType {
    /// Boolean yes/no answer (`decide`, `filter`, or `SideRule`).
    Boolean,
    /// Single chosen string label (`choose` or `ChoiceRule`).
    String,
    /// List of assigned labels (`tag`).
    Labels,
    /// Numeric score (`score`).
    Number,
    /// One-based rank position (`rank`).
    Position,
    /// Optional matched text span (`find`).
    Span,
    /// Recognized named spans (`recognize`).
    Names,
    /// Extracted relations between named spans (`relate`).
    Relations,
    /// Map of named step answers (`annotate` or multi-step routine).
    Annotate,
}

impl RoutineAnswerType {
    /// Answer type produced by a ThinkThen function.
    #[must_use]
    pub const fn for_function(function: FunctionName) -> Self {
        match function {
            FunctionName::Decide | FunctionName::Filter => Self::Boolean,
            FunctionName::Choose => Self::String,
            FunctionName::Tag => Self::Labels,
            FunctionName::Score => Self::Number,
            FunctionName::Rank => Self::Position,
            FunctionName::Find => Self::Span,
            FunctionName::Recognize => Self::Names,
            FunctionName::Relate => Self::Relations,
            FunctionName::Annotate => Self::Annotate,
        }
    }
}

/// Declared input fields for a routine; defines exact data disclosure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoutineInput {
    /// Primary text pointer; enables scalar auto-binding when it is the only required field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_field: Option<Pointer>,
    /// Required JSON Pointers that must be present and non-blank on every record.
    #[serde(default)]
    pub required_fields: Vec<Pointer>,
    /// Optional JSON Pointers disclosed when present and cleanly omitted when missing.
    #[serde(default)]
    pub optional_fields: Vec<Pointer>,
}

impl RoutineInput {
    /// Every declared field pointer in deterministic order (required then optional).
    #[must_use]
    pub fn disclosed_fields(&self) -> Vec<Pointer> {
        self.required_fields
            .iter()
            .chain(self.optional_fields.iter())
            .cloned()
            .collect()
    }

    /// The pointer scalar input binds to automatically, when `text_field` is the only required field.
    #[must_use]
    pub fn scalar_text_field(&self) -> Option<&Pointer> {
        let tf = self.text_field.as_ref()?;
        (self.required_fields.len() == 1 && self.required_fields.first() == Some(tf)).then_some(tf)
    }

    pub(crate) fn validate(&self) -> Result<BTreeSet<Pointer>, Error> {
        if self.required_fields.is_empty() && self.optional_fields.is_empty() {
            return Err(bad_routine(diagnostic::requirement(
                "input",
                "at least one declared field in required_fields or optional_fields",
                "no declared fields",
            )));
        }
        let mut declared = BTreeSet::new();
        for (list_name, fields) in [
            ("input.required_fields", &self.required_fields),
            ("input.optional_fields", &self.optional_fields),
        ] {
            for pointer in fields {
                if pointer.is_root() {
                    return Err(bad_routine(diagnostic::requirement(
                        list_name,
                        "non-root JSON Pointers such as /text",
                        "the root pointer",
                    )));
                }
                if !declared.insert(pointer.clone()) {
                    return Err(bad_routine(diagnostic::requirement(
                        list_name,
                        "distinct declared field pointers",
                        &format!("duplicate field {pointer}"),
                    )));
                }
            }
        }
        if let Some(tf) = &self.text_field
            && (tf.is_root() || !declared.contains(tf))
        {
            return Err(bad_routine(diagnostic::requirement(
                "input.text_field",
                "a non-root pointer listed in required_fields or optional_fields",
                tf.as_str(),
            )));
        }
        Ok(declared)
    }
}

/// Pack-level deduplication declaration; always bounded-window (never exact).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RoutineDistinct(pub(crate) Option<Distinct>);

impl<'de> Deserialize<'de> for RoutineDistinct {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = RoutineDistinct;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(
                    "true, false, \"window\", or a positive integer window size (never \"exact\")",
                )
            }

            fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(RoutineDistinct(value.then(Distinct::window)))
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                match value {
                    "window" => Ok(RoutineDistinct(Some(Distinct::window()))),
                    "exact" => Err(E::custom(
                        "pack distinct must use bounded-window mode (true, \"window\", or a positive integer), never \"exact\"",
                    )),
                    _ => Err(E::unknown_variant(value, &["window"])),
                }
            }

            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                let size = usize::try_from(value)
                    .ok()
                    .and_then(NonZeroUsize::new)
                    .ok_or_else(|| {
                        E::invalid_value(
                            serde::de::Unexpected::Unsigned(value),
                            &"a positive integer window size",
                        )
                    })?;
                Ok(RoutineDistinct(Some(Distinct::Window(size))))
            }

            fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
                let Ok(unsigned) = u64::try_from(value) else {
                    return Err(E::invalid_value(
                        serde::de::Unexpected::Signed(value),
                        &"a positive integer window size",
                    ));
                };
                self.visit_u64(unsigned)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// Answer matcher inside a gated step's `when` clause.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum WhenAnswer {
    /// Match a boolean `decide` answer.
    Bool(bool),
    /// Match a string `choose` answer, a `tag` member label, or a `find` span text.
    String(String),
    /// Match an exact `tag` label set or any of several `choose` labels.
    Strings(Vec<String>),
}

/// Gating condition referencing an earlier step in a multi-step routine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StepWhen {
    /// Name of a strictly earlier step in `steps`.
    pub step: String,
    /// Required status of the referenced step (defaults to `answered` when `answer` is present).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    /// Required answer value when the referenced step answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<WhenAnswer>,
}

impl StepWhen {
    /// Evaluate whether `entries` satisfies this gating condition.
    #[must_use]
    pub(crate) fn matches(&self, entries: &BTreeMap<String, AnnotationEntry>) -> bool {
        let Some(entry) = entries.get(&self.step) else {
            return false;
        };
        let entry_status = entry_status(entry);
        let expected_status = self.status.unwrap_or(Status::Answered);
        if entry_status != expected_status {
            return false;
        }
        let Some(expected) = &self.answer else {
            return true;
        };
        match (entry, expected) {
            (AnnotationEntry::Decide(Outcome::Answered { answer, .. }), WhenAnswer::Bool(want)) => {
                answer == want
            }
            (
                AnnotationEntry::Choose(Outcome::Answered { answer, .. }),
                WhenAnswer::String(want),
            ) => answer == want,
            (
                AnnotationEntry::Choose(Outcome::Answered { answer, .. }),
                WhenAnswer::Strings(wants),
            ) => wants.iter().any(|want| want == answer),
            (AnnotationEntry::Tag(Outcome::Answered { answer, .. }), WhenAnswer::String(want)) => {
                answer.iter().any(|label| label == want)
            }
            (
                AnnotationEntry::Tag(Outcome::Answered { answer, .. }),
                WhenAnswer::Strings(wants),
            ) => answer == wants,
            (
                AnnotationEntry::Find(Outcome::Answered {
                    answer: Some(span), ..
                }),
                WhenAnswer::String(want),
            ) => span.text() == want,
            _ => false,
        }
    }
}

fn entry_status(entry: &AnnotationEntry) -> Status {
    match entry {
        AnnotationEntry::Decide(o) => o.status(),
        AnnotationEntry::Choose(o) => o.status(),
        AnnotationEntry::Tag(o) => o.status(),
        AnnotationEntry::Score(o) => o.status(),
        AnnotationEntry::Find(o) => o.status(),
        AnnotationEntry::Recognize(o) => o.status(),
        AnnotationEntry::Relate(o) => o.status(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRoutineSpec {
    schema_version: u32,
    name: String,
    description: String,
    #[serde(default)]
    tags: Vec<String>,
    input: RoutineInput,
    #[serde(default)]
    distinct: Option<RoutineDistinct>,
    #[serde(default)]
    row_cardinality: Option<RowCardinality>,
    #[serde(default)]
    step: Option<RawRoutineStep>,
    #[serde(default)]
    steps: Option<Vec<RawNamedRoutineStep>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRoutineStep {
    #[serde(default)]
    question: Option<Box<RawValue>>,
    #[serde(default)]
    rule: Option<Box<RawValue>>,
    #[serde(default)]
    fields: Option<Vec<Pointer>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNamedRoutineStep {
    name: String,
    #[serde(default)]
    when: Option<StepWhen>,
    #[serde(default)]
    question: Option<Box<RawValue>>,
    #[serde(default)]
    rule: Option<Box<RawValue>>,
    #[serde(default)]
    fields: Option<Vec<Pointer>>,
}

/// One admitted step's pure payload (either a typed `Question` or raw `Rule` JSON for `analysis::Rule`).
#[derive(Debug, Clone)]
pub(crate) enum CoreStepKind {
    Question(Box<Question>),
    RawRule(Box<RawValue>),
}

/// One admitted step in a Tier 1 routine.
#[derive(Debug, Clone)]
pub(crate) struct CoreStep {
    pub(crate) name: Option<String>,
    pub(crate) when: Option<StepWhen>,
    pub(crate) kind: CoreStepKind,
    pub(crate) fields: Option<Vec<Pointer>>,
}

/// Execution shape of a Tier 1 routine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CoreRoutineShape {
    /// Single `step` (question or rule).
    Single,
    /// Multi-step routine emitting an `annotate`-shaped row keyed by step name.
    MultiAnnotate,
    /// Non-gated `filter -> ... -> <fn>` pipeline emitting the final step's row with original positions/IDs.
    FilterPipeline,
}

/// Pure core-admitted Tier 1 routine structure before `analysis::Rule` hydration.
#[derive(Debug, Clone)]
pub(crate) struct CoreRoutine {
    pub(crate) id: RoutineId,
    pub(crate) hash: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) tags: Vec<String>,
    pub(crate) input: RoutineInput,
    pub(crate) distinct: Option<Distinct>,
    pub(crate) row_cardinality: RowCardinality,
    pub(crate) shape: CoreRoutineShape,
    pub(crate) steps: Vec<CoreStep>,
    pub(crate) declared_fields: BTreeSet<Pointer>,
}

/// Collect the exact JSON Pointers read by `question` (with optional step-level `explicit_fields`).
///
/// Refuses root pointers (`""`), empty/duplicate `explicit_fields`, or mixing `explicit_fields`
/// with a non-root `question.field`.
pub(crate) fn question_pointers(
    question: &Question,
    explicit_fields: Option<&[Pointer]>,
) -> Result<Vec<Pointer>, Error> {
    if let Some(fields) = explicit_fields {
        if fields.is_empty() {
            return Err(bad_routine(diagnostic::requirement(
                "step.fields",
                "at least one non-root JSON Pointer",
                "an empty list",
            )));
        }
        let mut seen = BTreeSet::new();
        for pointer in fields {
            if pointer.is_root() {
                return Err(bad_routine(diagnostic::requirement(
                    "step.fields",
                    "non-root JSON Pointers",
                    "the root pointer",
                )));
            }
            if !seen.insert(pointer.clone()) {
                return Err(bad_routine(diagnostic::requirement(
                    "step.fields",
                    "distinct JSON Pointers",
                    &format!("duplicate field {pointer}"),
                )));
            }
        }
        if !question.field_pointer().is_root() {
            return Err(bad_routine(diagnostic::requirement(
                "step.fields",
                "question without an explicit field when step.fields is set",
                "both step.fields and question.field",
            )));
        }
        let mut pointers = fields.to_vec();
        match question {
            Question::Annotate(form) => {
                for entry in form.questions().values() {
                    if entry.field_override().is_some_and(|p| !p.is_root()) {
                        return Err(bad_routine(diagnostic::requirement(
                            "step.fields",
                            "annotate members without explicit field overrides when step.fields is set",
                            "both step.fields and member field overrides",
                        )));
                    }
                    if let AnnotatableQuestion::Choose(choose) = entry
                        && let Some(choices_field) = choose.choices_field()
                    {
                        if choices_field.is_root() {
                            return Err(bad_routine(diagnostic::requirement(
                                "choices_field",
                                "a non-root JSON Pointer",
                                "the root pointer",
                            )));
                        }
                        if seen.insert(choices_field.clone()) {
                            pointers.push(choices_field.clone());
                        }
                    }
                }
            }
            Question::Choose(choose) => {
                if let Some(choices_field) = choose.choices_field() {
                    if choices_field.is_root() {
                        return Err(bad_routine(diagnostic::requirement(
                            "choices_field",
                            "a non-root JSON Pointer",
                            "the root pointer",
                        )));
                    }
                    if seen.insert(choices_field.clone()) {
                        pointers.push(choices_field.clone());
                    }
                }
            }
            _ => {}
        }
        return Ok(pointers);
    }

    let mut pointers = Vec::new();
    match question {
        Question::Annotate(form) => {
            for entry in form.questions().values() {
                let pointer = entry.field_override().unwrap_or(form.field_pointer());
                if pointer.is_root() {
                    return Err(bad_routine(diagnostic::requirement(
                        "step.question",
                        "non-root field pointers on every annotate member (or step.fields)",
                        "an omitted root field",
                    )));
                }
                pointers.push(pointer.clone());
                if let AnnotatableQuestion::Choose(choose) = entry
                    && let Some(choices_field) = choose.choices_field()
                {
                    if choices_field.is_root() {
                        return Err(bad_routine(diagnostic::requirement(
                            "choices_field",
                            "a non-root JSON Pointer",
                            "the root pointer",
                        )));
                    }
                    pointers.push(choices_field.clone());
                }
            }
        }
        Question::Choose(choose) => {
            if choose.field_pointer().is_root() {
                return Err(bad_routine(diagnostic::requirement(
                    "step.question.field",
                    "a non-root JSON Pointer matching input.required_fields or input.optional_fields",
                    "an omitted root field",
                )));
            }
            pointers.push(choose.field_pointer().clone());
            if let Some(choices_field) = choose.choices_field() {
                if choices_field.is_root() {
                    return Err(bad_routine(diagnostic::requirement(
                        "choices_field",
                        "a non-root JSON Pointer",
                        "the root pointer",
                    )));
                }
                pointers.push(choices_field.clone());
            }
        }
        _ => {
            if question.field_pointer().is_root() {
                return Err(bad_routine(diagnostic::requirement(
                    "step.question.field",
                    "a non-root JSON Pointer matching input.required_fields or input.optional_fields",
                    "an omitted root field",
                )));
            }
            pointers.push(question.field_pointer().clone());
        }
    }
    Ok(pointers)
}

/// Enforce the exact disclosure contract (`S6`, `C3`):
/// every pointer used by any step must be declared, and every declared pointer must be used.
pub(crate) fn validate_disclosure_pointers(
    declared: &BTreeSet<Pointer>,
    used: &BTreeSet<Pointer>,
) -> Result<(), Error> {
    for pointer in used {
        if !declared.contains(pointer) {
            return Err(bad_routine(diagnostic::requirement(
                "input",
                "every pointer referenced by any step declared in required_fields or optional_fields",
                &format!("undeclared pointer {pointer}"),
            )));
        }
    }
    for pointer in declared {
        if !used.contains(pointer) {
            return Err(bad_routine(diagnostic::requirement(
                "input",
                "every declared field referenced by at least one step",
                &format!("unused declared field {pointer}"),
            )));
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct QuestionFieldsProbe {
    fields: Option<Box<RawValue>>,
}

fn admit_step_kind(
    question: Option<Box<RawValue>>,
    rule: Option<Box<RawValue>>,
) -> Result<CoreStepKind, Error> {
    match (question, rule) {
        (Some(raw_q), None) => match Question::from_json(raw_q.get()) {
            Ok(q) => Ok(CoreStepKind::Question(Box::new(q))),
            Err(error) => {
                let misplaced_fields = error.to_string().contains("unknown field `fields`")
                    || serde_json::from_str::<QuestionFieldsProbe>(raw_q.get())
                        .is_ok_and(|probe| probe.fields.is_some());
                if misplaced_fields {
                    return Err(bad_routine(diagnostic::requirement(
                        "step.question.fields",
                        "step-level \"fields\": [\"/a\", \"/b\"] on the step object (not inside \"question\"; use single-field \"field\" inside \"question\" for one pointer)",
                        "\"fields\" inside \"question\"",
                    )));
                }
                Err(error)
            }
        },
        (None, Some(raw_r)) => Ok(CoreStepKind::RawRule(raw_r)),
        (Some(_), Some(_)) => Err(bad_routine(diagnostic::requirement(
            "step",
            "either question or rule",
            "both question and rule",
        ))),
        (None, None) => Err(bad_routine(diagnostic::requirement(
            "step",
            "a question or rule",
            "neither question nor rule",
        ))),
    }
}

fn validate_step_name(name: &str) -> Result<(), Error> {
    if !is_valid_segment(name) {
        return Err(bad_routine(diagnostic::requirement(
            "steps[].name",
            "a lowercase step name (^[a-z0-9][a-z0-9_-]{0,62}$)",
            "an invalid step name (contents redacted)",
        )));
    }
    Ok(())
}

fn preview_when_value(value: &str) -> String {
    if value
        .chars()
        .any(|ch| matches!(ch, '\n' | '\r') || is_unsafe_display_char(ch))
    {
        "(contents redacted)".to_owned()
    } else {
        format!("`{}`", diagnostic::preview_name(value))
    }
}

fn validate_dynamic_string_when(
    answer: &WhenAnswer,
    step_name: &str,
    step_kind: &str,
) -> Result<(), Error> {
    match answer {
        WhenAnswer::Bool(_) => Err(bad_routine(diagnostic::requirement(
            "when.answer",
            &format!(
                "a non-empty string or array of strings for prior {step_kind} step `{step_name}`"
            ),
            "a boolean",
        ))),
        WhenAnswer::String(s) => {
            if s.trim().is_empty() {
                Err(bad_routine(diagnostic::requirement(
                    "when.answer",
                    &format!("a non-empty string for prior {step_kind} step `{step_name}`"),
                    "a blank string",
                )))
            } else {
                Ok(())
            }
        }
        WhenAnswer::Strings(list) => {
            if list.is_empty() {
                return Err(bad_routine(diagnostic::requirement(
                    "when.answer",
                    &format!(
                        "a non-empty array of non-empty strings for prior {step_kind} step `{step_name}`"
                    ),
                    "an empty array",
                )));
            }
            if list.iter().any(|s| s.trim().is_empty()) {
                return Err(bad_routine(diagnostic::requirement(
                    "when.answer",
                    &format!("non-empty strings for prior {step_kind} step `{step_name}`"),
                    "a blank string element",
                )));
            }
            Ok(())
        }
    }
}

fn validate_static_choice_when(
    answer: &WhenAnswer,
    step_name: &str,
    step_kind: &str,
    choices: &[&str],
) -> Result<(), Error> {
    let valid: BTreeSet<&str> = choices.iter().copied().collect();
    let choices_list = || {
        choices
            .iter()
            .map(|label| format!("`{label}`"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match answer {
        WhenAnswer::Bool(_) => Err(bad_routine(diagnostic::requirement(
            "when.answer",
            &format!(
                "one of the declared choices for prior {step_kind} step `{step_name}` ({})",
                choices_list()
            ),
            "a boolean",
        ))),
        WhenAnswer::String(s) => {
            if valid.contains(s.as_str()) {
                Ok(())
            } else {
                Err(bad_routine(diagnostic::requirement(
                    "when.answer",
                    &format!(
                        "one of the declared choices for prior {step_kind} step `{step_name}` ({})",
                        choices_list()
                    ),
                    &format!("unknown choice {}", preview_when_value(s)),
                )))
            }
        }
        WhenAnswer::Strings(list) => {
            if list.is_empty() {
                return Err(bad_routine(diagnostic::requirement(
                    "when.answer",
                    &format!(
                        "a non-empty list of declared choices for prior {step_kind} step `{step_name}` ({})",
                        choices_list()
                    ),
                    "an empty array",
                )));
            }
            for s in list {
                if !valid.contains(s.as_str()) {
                    return Err(bad_routine(diagnostic::requirement(
                        "when.answer",
                        &format!(
                            "declared choices for prior {step_kind} step `{step_name}` ({})",
                            choices_list()
                        ),
                        &format!("unknown choice {}", preview_when_value(s)),
                    )));
                }
            }
            Ok(())
        }
    }
}

/// Validate `when.answer` against a prior step's admitted `Question`.
pub(crate) fn validate_when_answer_for_question(
    when: &StepWhen,
    prior: &Question,
) -> Result<(), Error> {
    let Some(answer) = &when.answer else {
        return Ok(());
    };
    let step_name = diagnostic::preview_name(&when.step);
    match prior {
        Question::Decide(_) | Question::Filter(_) => match answer {
            WhenAnswer::Bool(_) => Ok(()),
            WhenAnswer::String(_) => Err(bad_routine(diagnostic::requirement(
                "when.answer",
                &format!("a boolean (true or false) for prior decide step `{step_name}`"),
                "a string",
            ))),
            WhenAnswer::Strings(_) => Err(bad_routine(diagnostic::requirement(
                "when.answer",
                &format!("a boolean (true or false) for prior decide step `{step_name}`"),
                "an array of strings",
            ))),
        },
        Question::Choose(choose) => {
            if let Some(options) = choose.inner.static_options() {
                let labels: Vec<&str> = options.iter().map(|o| o.label()).collect();
                validate_static_choice_when(answer, &step_name, "choose", &labels)
            } else {
                validate_dynamic_string_when(answer, &step_name, "choose")
            }
        }
        Question::Tag(tag) => {
            let valid: BTreeSet<&str> = tag.inner.labels.iter().map(|o| o.label()).collect();
            let labels_list = || {
                tag.inner
                    .labels
                    .iter()
                    .map(|o| format!("`{}`", o.label()))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            match answer {
                WhenAnswer::Bool(_) => Err(bad_routine(diagnostic::requirement(
                    "when.answer",
                    &format!(
                        "a declared label string or array of labels for prior tag step `{step_name}` ({})",
                        labels_list()
                    ),
                    "a boolean",
                ))),
                WhenAnswer::String(s) => {
                    if valid.contains(s.as_str()) {
                        Ok(())
                    } else {
                        Err(bad_routine(diagnostic::requirement(
                            "when.answer",
                            &format!(
                                "one of the declared labels for prior tag step `{step_name}` ({})",
                                labels_list()
                            ),
                            &format!("unknown label {}", preview_when_value(s)),
                        )))
                    }
                }
                WhenAnswer::Strings(list) => {
                    for s in list {
                        if !valid.contains(s.as_str()) {
                            return Err(bad_routine(diagnostic::requirement(
                                "when.answer",
                                &format!(
                                    "declared labels for prior tag step `{step_name}` ({})",
                                    labels_list()
                                ),
                                &format!("unknown label {}", preview_when_value(s)),
                            )));
                        }
                    }
                    Ok(())
                }
            }
        }
        Question::Find(_) => match answer {
            WhenAnswer::String(s) if !s.trim().is_empty() => Ok(()),
            WhenAnswer::String(_) => Err(bad_routine(diagnostic::requirement(
                "when.answer",
                &format!("a non-empty span string for prior find step `{step_name}`"),
                "a blank string",
            ))),
            WhenAnswer::Bool(_) => Err(bad_routine(diagnostic::requirement(
                "when.answer",
                &format!("a non-empty span string for prior find step `{step_name}`"),
                "a boolean",
            ))),
            WhenAnswer::Strings(_) => Err(bad_routine(diagnostic::requirement(
                "when.answer",
                &format!("a non-empty span string for prior find step `{step_name}`"),
                "an array of strings",
            ))),
        },
        Question::Score(_)
        | Question::Recognize(_)
        | Question::Relate(_)
        | Question::Rank(_)
        | Question::Annotate(_) => {
            let fn_name = format!("{:?}", prior.function()).to_lowercase();
            Err(bad_routine(diagnostic::requirement(
                "when.answer",
                &format!(
                    "when.status without when.answer for prior {fn_name} step `{step_name}` (answer matching supports decide, choose, tag, and find)"
                ),
                "an unsupported answer matcher",
            )))
        }
    }
}

/// Validate `when.answer` against a prior step's hydrated `Rule` function and optional static choices.
pub(crate) fn validate_when_answer_for_rule(
    when: &StepWhen,
    rule_function: FunctionName,
    choice_options: Option<&[&str]>,
) -> Result<(), Error> {
    let Some(answer) = &when.answer else {
        return Ok(());
    };
    let step_name = diagnostic::preview_name(&when.step);
    match rule_function {
        FunctionName::Decide => match answer {
            WhenAnswer::Bool(_) => Ok(()),
            WhenAnswer::String(_) => Err(bad_routine(diagnostic::requirement(
                "when.answer",
                &format!("a boolean (true or false) for prior decide rule step `{step_name}`"),
                "a string",
            ))),
            WhenAnswer::Strings(_) => Err(bad_routine(diagnostic::requirement(
                "when.answer",
                &format!("a boolean (true or false) for prior decide rule step `{step_name}`"),
                "an array of strings",
            ))),
        },
        FunctionName::Choose => {
            if let Some(choices) = choice_options {
                validate_static_choice_when(answer, &step_name, "choose rule", choices)
            } else {
                validate_dynamic_string_when(answer, &step_name, "choose rule")
            }
        }
        _ => {
            let fn_name = format!("{rule_function:?}").to_lowercase();
            Err(bad_routine(diagnostic::requirement(
                "when.answer",
                &format!("when.status without when.answer for prior {fn_name} step `{step_name}`"),
                "an unsupported answer matcher",
            )))
        }
    }
}

fn validate_when(
    when: &StepWhen,
    prior_steps: &BTreeMap<String, usize>,
    admitted_steps: &[CoreStep],
) -> Result<(), Error> {
    let Some(&prior_idx) = prior_steps.get(&when.step) else {
        return Err(bad_routine(diagnostic::requirement(
            "when.step",
            "the name of an earlier step in steps",
            &format!(
                "unknown or non-prior step `{}`",
                diagnostic::preview_name(&when.step)
            ),
        )));
    };
    if when.status.is_none() && when.answer.is_none() {
        return Err(bad_routine(diagnostic::requirement(
            "when",
            "at least one of status or answer",
            "an empty condition",
        )));
    }
    if when.answer.is_some() && matches!(when.status, Some(Status::Unsure | Status::Failed)) {
        return Err(bad_routine(diagnostic::requirement(
            "when",
            "status \"answered\" (or omitted) when matching an answer",
            "a non-answered status with an answer",
        )));
    }
    if let Some(CoreStep {
        kind: CoreStepKind::Question(prior_q),
        ..
    }) = admitted_steps.get(prior_idx)
    {
        validate_when_answer_for_question(when, prior_q)?;
    }
    Ok(())
}

/// Admit the pure Tier 1 core structure of a routine from canonical ID and raw JSON bytes.
pub(crate) fn admit_core_routine(id: &str, json: &str) -> Result<CoreRoutine, Error> {
    let routine_id = validate_routine_id(id)?;
    if json.len() > TOOLBOX_LIMIT {
        return Err(bad_routine(diagnostic::requirement(
            "routine",
            "JSON within the routine byte limit",
            "oversized routine JSON",
        )));
    }
    let raw: RawRoutineSpec = serde_json::from_str(json)
        .map_err(|error| bad_routine(diagnostic::context("routine", &error.to_string())))?;
    if raw.schema_version != 1 {
        return Err(bad_routine(diagnostic::requirement(
            "schema_version",
            "1",
            &raw.schema_version.to_string(),
        )));
    }
    validate_routine_name(&raw.name)?;
    if routine_id.path() != raw.name {
        return Err(bad_routine(diagnostic::requirement(
            "name",
            &format!("routine name matching id path `{}`", routine_id.path()),
            &format!("`{}`", raw.name),
        )));
    }
    validate_display_description(&raw.description)?;
    validate_display_tags(&raw.tags)?;
    let declared_fields = raw.input.validate()?;
    let distinct = raw.distinct.and_then(|d| d.0);

    let (shape, steps, inferred_cardinality) = match (raw.step, raw.steps) {
        (Some(step), None) => {
            let kind = admit_step_kind(step.question, step.rule)?;
            let cardinality = match &kind {
                CoreStepKind::Question(q) => match q.function() {
                    FunctionName::Filter => RowCardinality::Filter,
                    FunctionName::Rank => RowCardinality::Rank,
                    _ => RowCardinality::Preserve,
                },
                CoreStepKind::RawRule(_) => RowCardinality::Preserve,
            };
            if distinct.is_some()
                && matches!(&kind, CoreStepKind::Question(q) if matches!(q.as_ref(), Question::Rank(_)))
            {
                return Err(bad_routine(diagnostic::requirement(
                    "distinct",
                    "a per-record routine (not rank)",
                    "rank with distinct",
                )));
            }
            (
                CoreRoutineShape::Single,
                vec![CoreStep {
                    name: None,
                    when: None,
                    kind,
                    fields: step.fields,
                }],
                cardinality,
            )
        }
        (None, Some(raw_steps)) => {
            if raw_steps.is_empty() || raw_steps.len() > MAX_ROUTINE_STEPS {
                return Err(bad_routine(diagnostic::requirement(
                    "steps",
                    &format!("between 1 and {MAX_ROUTINE_STEPS} steps"),
                    &format!("{} steps", raw_steps.len()),
                )));
            }
            let mut prior_steps: BTreeMap<String, usize> = BTreeMap::new();
            let mut admitted_steps = Vec::with_capacity(raw_steps.len());
            let mut has_when = false;
            for step in raw_steps {
                validate_step_name(&step.name)?;
                if prior_steps.contains_key(&step.name) {
                    return Err(bad_routine(diagnostic::requirement(
                        "steps[].name",
                        "distinct step names",
                        &format!("duplicate step `{}`", step.name),
                    )));
                }
                if let Some(when) = &step.when {
                    has_when = true;
                    validate_when(when, &prior_steps, &admitted_steps)?;
                }
                let kind = admit_step_kind(step.question, step.rule)?;
                let idx = admitted_steps.len();
                prior_steps.insert(step.name.clone(), idx);
                admitted_steps.push(CoreStep {
                    name: Some(step.name),
                    when: step.when,
                    kind,
                    fields: step.fields,
                });
            }
            let is_filter_pipeline = !has_when
                && admitted_steps.len() >= 2
                && admitted_steps
                    .get(..admitted_steps.len() - 1)
                    .is_some_and(|prefix| {
                        prefix.iter().all(|s| {
                            matches!(&s.kind, CoreStepKind::Question(q) if matches!(q.as_ref(), Question::Filter(_)))
                        })
                    });
            if is_filter_pipeline {
                if raw.row_cardinality != Some(RowCardinality::Filter) {
                    return Err(bad_routine(diagnostic::requirement(
                        "row_cardinality",
                        "\"filter\" for a non-gated filter pipeline",
                        "absent or non-filter row_cardinality",
                    )));
                }
                if distinct.is_some()
                    && admitted_steps.last().is_some_and(|s| {
                        matches!(&s.kind, CoreStepKind::Question(q) if matches!(q.as_ref(), Question::Rank(_)))
                    })
                {
                    return Err(bad_routine(diagnostic::requirement(
                        "distinct",
                        "a per-record routine (not rank)",
                        "rank with distinct",
                    )));
                }
                (
                    CoreRoutineShape::FilterPipeline,
                    admitted_steps,
                    RowCardinality::Filter,
                )
            } else {
                // Multi-step answering / gated routine returning annotate-shaped rows:
                // strictly forbid annotate, filter, and rank inside steps!
                for step in &admitted_steps {
                    if let CoreStepKind::Question(q) = &step.kind
                        && matches!(
                            q.function(),
                            FunctionName::Annotate | FunctionName::Filter | FunctionName::Rank
                        )
                    {
                        return Err(bad_routine(diagnostic::requirement(
                            "steps",
                            "annotatable functions or rule steps (not annotate, filter, or rank) inside multi-step routines",
                            &format!("{:?}", q.function()).to_lowercase(),
                        )));
                    }
                }
                (
                    CoreRoutineShape::MultiAnnotate,
                    admitted_steps,
                    RowCardinality::Preserve,
                )
            }
        }
        (Some(_), Some(_)) => {
            return Err(bad_routine(diagnostic::requirement(
                "routine",
                "either step or steps",
                "both step and steps",
            )));
        }
        (None, None) => {
            return Err(bad_routine(diagnostic::requirement(
                "routine",
                "a step or steps",
                "neither step nor steps",
            )));
        }
    };

    if let Some(declared_cardinality) = raw.row_cardinality
        && declared_cardinality != inferred_cardinality
    {
        return Err(bad_routine(diagnostic::requirement(
            "row_cardinality",
            &format!("{inferred_cardinality:?}").to_lowercase(),
            &format!("{declared_cardinality:?}").to_lowercase(),
        )));
    }

    let hash = format!("sha256:{:x}", Sha256::digest(json.as_bytes()));
    Ok(CoreRoutine {
        id: routine_id,
        hash,
        name: raw.name,
        description: raw.description,
        tags: raw.tags,
        input: raw.input,
        distinct,
        row_cardinality: inferred_cardinality,
        shape,
        steps,
        declared_fields,
    })
}
