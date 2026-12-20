//! Tier 1 Pure Declarative Routines: registry, exact data-disclosure projection,
//! `list`/`describe` contracts, and sequential execution on `Engine`'s kept threads.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::num::{NonZeroU64, NonZeroUsize};
use std::sync::Arc;
use std::time::Duration;
#[cfg(any(feature = "layer", feature = "command"))]
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::analysis::Rule;
use crate::contract_driver::driver::{Driver, Event};
use crate::core::routine::{
    CoreRoutineShape, CoreStepKind, RoutineAnswerType, RoutineId, RoutineInput, RowCardinality,
    StepWhen, admit_core_routine, question_pointers, validate_disclosure_pointers,
    validate_routine_id, validate_when_answer_for_rule,
};
use crate::core::{
    diagnostic, governed_max_asks,
    limits::{GOVERNED_MAX_ASKS_PER_RECORD, Limits},
};
use crate::records::{Record, RecordId, RecordKind};
use crate::results::{
    AnnotationEntry, Annotations, AnyRow, Outcome, Row, RuleMetadata, ServiceIdentity, Source,
};
use crate::{
    Cancel, Code, Distinct, Engine, Error, FunctionName, OffsetUnit, Pointer, Question, Request,
};

/// One admitted step inside a [`Routine`].
#[derive(Debug, Clone)]
pub(crate) enum AdmittedStepKind {
    Question(Box<Question>),
    Rule(Arc<Rule>),
}

/// One admitted step in a Tier 1 routine.
#[derive(Debug, Clone)]
pub(crate) struct AdmittedStep {
    pub(crate) name: Option<String>,
    pub(crate) when: Option<StepWhen>,
    pub(crate) kind: AdmittedStepKind,
    pub(crate) fields: Option<Vec<Pointer>>,
}

/// An admitted 100% Tier 1 pure declarative routine with its canonical ID and content digest.
#[derive(Debug)]
pub struct Routine {
    id: RoutineId,
    hash: String,
    name: String,
    description: String,
    tags: Vec<String>,
    input: RoutineInput,
    distinct: Option<Distinct>,
    row_cardinality: RowCardinality,
    shape: CoreRoutineShape,
    steps: Vec<AdmittedStep>,
    answer_type: RoutineAnswerType,
    supports_unsure: bool,
    max_asks_per_record: NonZeroUsize,
    service_identity: Option<ServiceIdentity>,
}

impl Routine {
    /// Parse and strictly admit one Tier 1 pure declarative routine from its canonical
    /// `<pack>:<path>` identifier and raw JSON text.
    ///
    /// # Errors
    /// Returns `usage.name` for an invalid routine ID or `usage.question` for any schema,
    /// security, disclosure, display-safety, or rule admission failure.
    pub fn from_json(id: &str, json: &str) -> Result<Self, Error> {
        let core = admit_core_routine(id, json)?;
        let mut steps = Vec::with_capacity(core.steps.len());
        let mut used_pointers = BTreeSet::new();
        let mut max_cap = GOVERNED_MAX_ASKS_PER_RECORD;
        let mut service_identity: Option<ServiceIdentity> = None;

        for step in core.steps {
            let (kind, projected_fields) = match step.kind {
                CoreStepKind::Question(q) => {
                    let pointers = question_pointers(&q, step.fields.as_deref())?;
                    for pointer in &pointers {
                        used_pointers.insert(pointer.clone());
                    }
                    max_cap = max_cap.max(governed_max_asks(&q).get());
                    // When step.fields is set, retain any dynamic choices_field pointers too so
                    // Driver can read candidate lists from root JSON without leaking undeclared fields.
                    let projected_fields = step.fields.map(|_| pointers);
                    (AdmittedStepKind::Question(q), projected_fields)
                }
                CoreStepKind::RawRule(raw) => {
                    let rule = Rule::from_json(raw.get())?;
                    let question = rule.question().ok_or_else(|| {
                        Error::from_contract(
                            Code::UsageQuestion,
                            "a routine rule step must carry its annotate question; refit this rule",
                        )
                    })?;
                    let pointers = question_pointers(question, step.fields.as_deref())?;
                    for pointer in &pointers {
                        used_pointers.insert(pointer.clone());
                    }
                    if let Some(identity) = rule.service_identity() {
                        if let Some(existing) = &service_identity
                            && existing != identity
                        {
                            return Err(Error::from_contract(
                                Code::UsageQuestion,
                                "routine rule steps must share one service_identity",
                            ));
                        }
                        service_identity = Some(identity.clone());
                    }
                    let projected_fields = step.fields.map(|_| pointers);
                    (AdmittedStepKind::Rule(Arc::new(rule)), projected_fields)
                }
            };
            steps.push(AdmittedStep {
                name: step.name,
                when: step.when,
                kind,
                fields: projected_fields,
            });
        }

        validate_disclosure_pointers(&core.declared_fields, &used_pointers)?;

        // Validate `when.answer` against hydrated Rule steps (`admit_core_routine` already
        // validated all prior Question steps).
        let mut prior_by_name: BTreeMap<&str, &AdmittedStep> = BTreeMap::new();
        for step in &steps {
            if let Some(when) = &step.when
                && let Some(prior) = prior_by_name.get(when.step.as_str())
                && let AdmittedStepKind::Rule(rule) = &prior.kind
            {
                let choice_options = rule.choice_options();
                validate_when_answer_for_rule(when, rule.function(), choice_options.as_deref())?;
            }
            if let Some(name) = &step.name {
                prior_by_name.insert(name.as_str(), step);
            }
        }

        let answer_type = match core.shape {
            CoreRoutineShape::MultiAnnotate => RoutineAnswerType::Annotate,
            CoreRoutineShape::Single | CoreRoutineShape::FilterPipeline => {
                let last_fn = steps
                    .last()
                    .map(|step| match &step.kind {
                        AdmittedStepKind::Question(q) => q.function(),
                        AdmittedStepKind::Rule(rule) => rule.function(),
                    })
                    .unwrap_or(FunctionName::Decide);
                RoutineAnswerType::for_function(last_fn)
            }
        };

        let supports_unsure = steps.iter().any(|step| match &step.kind {
            AdmittedStepKind::Question(q) => matches!(
                q.function(),
                FunctionName::Decide | FunctionName::Choose | FunctionName::Find
            ) || matches!(q.as_ref(), Question::Annotate(form) if form.questions().values().any(|entry| matches!(
                entry.as_question().function(),
                FunctionName::Decide | FunctionName::Choose | FunctionName::Find
            ))),
            AdmittedStepKind::Rule(rule) => matches!(rule.as_ref(), Rule::YesNo(_)),
        });

        let max_asks_per_record = NonZeroUsize::new(max_cap).unwrap_or(NonZeroUsize::MIN);

        Ok(Self {
            id: core.id,
            hash: core.hash,
            name: core.name,
            description: core.description,
            tags: core.tags,
            input: core.input,
            distinct: core.distinct,
            row_cardinality: core.row_cardinality,
            shape: core.shape,
            steps,
            answer_type,
            supports_unsure,
            max_asks_per_record,
            service_identity,
        })
    }

    /// Canonical `<pack>:<path>` identifier.
    #[must_use]
    pub fn id(&self) -> &str {
        self.id.as_str()
    }

    /// Content SHA-256 digest (`sha256:...`).
    #[must_use]
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// Relative `<path>` name inside its pack.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Single-line display-safe description.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Display-safe tags.
    #[must_use]
    pub fn tags(&self) -> &[String] {
        &self.tags
    }

    /// Declared input contract.
    #[must_use]
    pub const fn input(&self) -> &RoutineInput {
        &self.input
    }

    /// Output row cardinality.
    #[must_use]
    pub const fn row_cardinality(&self) -> RowCardinality {
        self.row_cardinality
    }

    /// Output answer type.
    #[must_use]
    pub const fn answer_type(&self) -> RoutineAnswerType {
        self.answer_type
    }

    /// Whether this routine may emit `unsure` outcomes.
    #[must_use]
    pub const fn supports_unsure(&self) -> bool {
        self.supports_unsure
    }

    /// Governed per-record ask cap enforced for this routine.
    #[must_use]
    pub const fn max_asks_per_record(&self) -> NonZeroUsize {
        self.max_asks_per_record
    }

    /// Whether this routine consists of a single step (streamed directly through `Driver`).
    #[must_use]
    pub(crate) const fn is_single_step(&self) -> bool {
        matches!(self.shape, CoreRoutineShape::Single)
    }

    /// Whether this routine is a single-step filter whose declined/failed rows must be dropped.
    #[must_use]
    pub fn is_single_step_filter(&self) -> bool {
        matches!(self.shape, CoreRoutineShape::Single)
            && self.row_cardinality == RowCardinality::Filter
    }

    /// Named step or annotation-member functions for typed SQL `STRUCT` schema binding.
    #[must_use]
    pub fn step_functions(&self) -> Option<BTreeMap<String, FunctionName>> {
        match self.shape {
            CoreRoutineShape::MultiAnnotate => Some(
                self.steps
                    .iter()
                    .filter_map(|step| {
                        let name = step.name.as_ref()?;
                        let function = match &step.kind {
                            AdmittedStepKind::Question(q) => q.function(),
                            AdmittedStepKind::Rule(rule) => rule.function(),
                        };
                        Some((name.clone(), function))
                    })
                    .collect(),
            ),
            CoreRoutineShape::Single => {
                let step = self.steps.first()?;
                let AdmittedStepKind::Question(q) = &step.kind else {
                    return None;
                };
                let Question::Annotate(form) = q.as_ref() else {
                    return None;
                };
                Some(
                    form.questions()
                        .iter()
                        .map(|(name, entry)| (name.clone(), entry.as_question().function()))
                        .collect(),
                )
            }
            CoreRoutineShape::FilterPipeline => None,
        }
    }

    /// Clone this routine with its default `distinct` declaration cleared, used when
    /// a SQL caller explicitly disables deduplication (`distinct_mode = false` / `0`).
    #[cfg(feature = "layer")]
    pub(crate) fn without_distinct(&self) -> Self {
        Self {
            id: self.id.clone(),
            hash: self.hash.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            tags: self.tags.clone(),
            input: self.input.clone(),
            distinct: None,
            row_cardinality: self.row_cardinality,
            shape: self.shape,
            steps: self.steps.clone(),
            answer_type: self.answer_type,
            supports_unsure: self.supports_unsure,
            max_asks_per_record: self.max_asks_per_record,
            service_identity: self.service_identity.clone(),
        }
    }

    /// Required service identity if the routine contains a fitted `rule` step.
    #[must_use]
    pub const fn service_identity(&self) -> Option<&ServiceIdentity> {
        self.service_identity.as_ref()
    }

    /// Compact summary returned by `"operation": "routine", "action": "list"`.
    #[must_use]
    pub fn summary(&self) -> RoutineSummary {
        RoutineSummary {
            id: self.id.as_str().to_owned(),
            routine_hash: self.hash.clone(),
            description: self.description.clone(),
            tags: self.tags.clone(),
            answer_type: self.answer_type,
            row_cardinality: self.row_cardinality,
        }
    }

    /// Full agent/SQL contract returned by `"operation": "routine", "action": "describe"`.
    #[must_use]
    pub fn describe(&self) -> RoutineDescription {
        RoutineDescription {
            id: self.id.as_str().to_owned(),
            routine_hash: self.hash.clone(),
            description: self.description.clone(),
            input_schema: build_input_schema(&self.input),
            disclosed_fields: self
                .input
                .disclosed_fields()
                .into_iter()
                .map(|p| p.as_str().to_owned())
                .collect(),
            answer_type: self.answer_type,
            supports_unsure: self.supports_unsure,
            row_cardinality: self.row_cardinality,
            max_asks_per_record: self.max_asks_per_record.get(),
            service_identity: self.service_identity.clone(),
        }
    }

    /// Validate caller-supplied `distinct` and `max_asks_per_record` overrides for `"action": "run"`.
    pub(crate) fn validate_run_controls(
        &self,
        distinct: Option<Distinct>,
        max_asks: Option<NonZeroUsize>,
    ) -> Result<(Option<Distinct>, NonZeroUsize), Error> {
        let effective_distinct = distinct.or(self.distinct);
        if effective_distinct.is_some()
            && self.steps.last().is_some_and(|step| {
                matches!(&step.kind, AdmittedStepKind::Question(q) if matches!(q.as_ref(), Question::Rank(_)))
            })
        {
            return Err(Error::from_contract(
                Code::UsageQuestion,
                diagnostic::requirement(
                    "distinct",
                    "a per-record routine (not rank)",
                    "rank with distinct",
                ),
            ));
        }
        if let Some(requested) = max_asks
            && requested > self.max_asks_per_record
        {
            return Err(crate::operation::not_allowed(diagnostic::requirement(
                "max_asks_per_record",
                &format!(
                    "at most {} for governed routine {}",
                    self.max_asks_per_record.get(),
                    self.id
                ),
                &requested.get().to_string(),
            )));
        }
        let effective_cap = max_asks.unwrap_or(self.max_asks_per_record);
        Ok((effective_distinct, effective_cap))
    }

    /// Project an incoming record to ONLY declared fields (`required_fields` + present `optional_fields`),
    /// enforcing scalar auto-binding, `record.missing`, and `record.empty`.
    ///
    /// Never leaks any undeclared column. Preserves `id` in metadata namespace only.
    pub(crate) fn project_value(
        &self,
        record: &Record,
    ) -> Result<(Option<RecordId>, Map<String, Value>), Error> {
        let id = record.id().cloned();
        if let Some(error) = record.admission_error() {
            return Err(error.clone());
        }
        if record.image_evidence().is_some() {
            return Err(Error::from_contract(
                Code::RecordInvalid,
                "routines require JSON or scalar text records, not image evidence",
            ));
        }
        let (kind, bytes) = record.original();
        match kind {
            RecordKind::Missing => Err(Error::from_contract(
                Code::RecordMissing,
                "the record is missing",
            )),
            RecordKind::Invalid => Err(Error::from_contract(
                Code::RecordInvalid,
                "the record cannot be converted without loss",
            )),
            RecordKind::Text => {
                let text = std::str::from_utf8(bytes).map_err(|_| {
                    Error::from_contract(Code::RecordInvalid, "the record is not valid UTF-8")
                })?;
                let map = self.project_scalar(text)?;
                Ok((id, map))
            }
            RecordKind::Json => {
                let value: Value = serde_json::from_slice(bytes).map_err(|_| {
                    Error::from_contract(Code::RecordJson, "the record is not JSON")
                })?;
                match value {
                    Value::Null => Err(Error::from_contract(
                        Code::RecordMissing,
                        "the record is missing",
                    )),
                    Value::String(text) => {
                        let map = self.project_scalar(&text)?;
                        Ok((id, map))
                    }
                    other => {
                        let mut projected = Map::new();
                        for pointer in &self.input.required_fields {
                            let Some(found) = other.pointer(pointer.as_str()) else {
                                return Err(Error::from_contract(
                                    Code::RecordMissing,
                                    format!("the record holds nothing at {pointer}"),
                                ));
                            };
                            if found.is_null() {
                                return Err(Error::from_contract(
                                    Code::RecordMissing,
                                    format!("the record holds null at {pointer}"),
                                ));
                            }
                            if is_blank_json(found) {
                                return Err(Error::from_contract(
                                    Code::RecordEmpty,
                                    format!("the record is empty at {pointer}"),
                                ));
                            }
                            insert_at_pointer(&mut projected, pointer, found.clone());
                        }
                        for pointer in &self.input.optional_fields {
                            if let Some(found) = other.pointer(pointer.as_str())
                                && !found.is_null()
                            {
                                insert_at_pointer(&mut projected, pointer, found.clone());
                            }
                        }
                        Ok((id, projected))
                    }
                }
            }
        }
    }

    fn project_scalar(&self, text: &str) -> Result<Map<String, Value>, Error> {
        let Some(tf) = self.input.scalar_text_field() else {
            return Err(Error::from_contract(
                Code::RecordMissing,
                "scalar input requires a routine whose text_field is its only required field",
            ));
        };
        if text.trim().is_empty() {
            return Err(Error::from_contract(
                Code::RecordEmpty,
                "the record is empty",
            ));
        }
        let mut projected = Map::new();
        insert_at_pointer(&mut projected, tf, Value::String(text.to_owned()));
        Ok(projected)
    }

    /// Build a step-scoped [`Record`] from an already projected input object, stripping
    /// any declared fields not listed in `step_fields`.
    pub(crate) fn record_for_step(
        id: Option<&RecordId>,
        projected: &Map<String, Value>,
        step_fields: Option<&[Pointer]>,
    ) -> Record {
        let value = match step_fields {
            None => Value::Object(projected.clone()),
            Some(fields) => {
                let source = Value::Object(projected.clone());
                let mut narrowed = Map::new();
                for pointer in fields {
                    if let Some(found) = source.pointer(pointer.as_str()) {
                        insert_at_pointer(&mut narrowed, pointer, found.clone());
                    }
                }
                Value::Object(narrowed)
            }
        };
        let mut record = match serde_json::to_string(&value) {
            Ok(json) => Record::from_json(&json),
            Err(_) => Record::invalid(),
        };
        if let Some(id) = id {
            record = record.with_id(id.clone());
        }
        record
    }

    /// Project a raw caller [`Record`] directly into a step-ready [`Record`] (converting
    /// projection errors into record-level failures with original ID preserved).
    pub(crate) fn project_single_record(
        &self,
        record: &Record,
        step_fields: Option<&[Pointer]>,
    ) -> Record {
        match self.project_value(record) {
            Ok((id, map)) => Self::record_for_step(id.as_ref(), &map, step_fields),
            Err(error) => {
                let mut failed = Record::failed(error.code(), error.message());
                if let Some(id) = record.id() {
                    failed = failed.with_id(id.clone());
                }
                failed
            }
        }
    }
}

pub(crate) fn is_blank_json(value: &Value) -> bool {
    match value {
        Value::String(s) => s.trim().is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(entries) => entries.is_empty(),
        _ => false,
    }
}

pub(crate) fn insert_at_pointer(root: &mut Map<String, Value>, pointer: &Pointer, value: Value) {
    let tokens = pointer.tokens();
    let Some((last, parents)) = tokens.split_last() else {
        return;
    };
    let mut current = root;
    for token in parents {
        let entry = current
            .entry(token.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        if let Some(map) = entry.as_object_mut() {
            current = map;
        } else {
            return;
        }
    }
    current.insert(last.clone(), value);
}

fn build_input_schema(input: &RoutineInput) -> Value {
    let mut root = Map::new();
    root.insert("type".to_owned(), Value::String("object".to_owned()));
    root.insert("properties".to_owned(), Value::Object(Map::new()));
    root.insert("additionalProperties".to_owned(), Value::Bool(true));

    for pointer in &input.required_fields {
        insert_schema_pointer(&mut root, pointer, true);
    }
    for pointer in &input.optional_fields {
        insert_schema_pointer(&mut root, pointer, false);
    }
    if let Some(tf) = &input.text_field {
        root.insert(
            "x-text-field".to_owned(),
            Value::String(tf.as_str().to_owned()),
        );
    }
    Value::Object(root)
}

fn insert_schema_pointer(schema: &mut Map<String, Value>, pointer: &Pointer, required: bool) {
    let tokens = pointer.tokens();
    let Some((last, parents)) = tokens.split_last() else {
        return;
    };
    let mut current = schema;
    for token in parents {
        if required {
            push_required(current, token);
        }
        let props = current
            .entry("properties".to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(props_map) = props.as_object_mut() else {
            return;
        };
        let child = props_map.entry(token.clone()).or_insert_with(|| {
            let mut obj = Map::new();
            obj.insert("type".to_owned(), Value::String("object".to_owned()));
            obj.insert("properties".to_owned(), Value::Object(Map::new()));
            Value::Object(obj)
        });
        let Some(child_map) = child.as_object_mut() else {
            return;
        };
        current = child_map;
    }
    if required {
        push_required(current, last);
    }
    let props = current
        .entry("properties".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(props_map) = props.as_object_mut() {
        props_map
            .entry(last.clone())
            .or_insert_with(|| serde_json::json!({}));
    }
}

fn push_required(schema: &mut Map<String, Value>, key: &str) {
    let req = schema
        .entry("required".to_owned())
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Some(arr) = req.as_array_mut()
        && !arr.iter().any(|item| item.as_str() == Some(key))
    {
        arr.push(Value::String(key.to_owned()));
    }
}

/// An immutable registry of admitted Tier 1 routines exposed to `"operation": "routine"`.
#[derive(Debug, Clone, Default)]
pub struct RoutineRegistry {
    routines: BTreeMap<String, Arc<Routine>>,
}

impl RoutineRegistry {
    /// Create an empty routine registry.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            routines: BTreeMap::new(),
        }
    }

    /// Admit and register a Tier 1 routine under its canonical `<pack>:<path>` ID.
    ///
    /// # Errors
    /// Returns `usage.name` for an invalid ID, or `usage.question` for duplicate IDs or
    /// any Tier 1 admission failure.
    pub fn register(&mut self, id: &str, routine_json: &str) -> Result<Arc<Routine>, Error> {
        let routine = Arc::new(Routine::from_json(id, routine_json)?);
        self.insert(routine.clone())?;
        Ok(routine)
    }

    /// Insert an already admitted [`Routine`], refusing duplicate IDs.
    ///
    /// # Errors
    /// Returns `usage.question` if a routine with the same ID is already registered.
    pub fn insert(&mut self, routine: Arc<Routine>) -> Result<(), Error> {
        let key = routine.id().to_owned();
        if self.routines.contains_key(&key) {
            return Err(Error::from_contract(
                Code::UsageQuestion,
                diagnostic::requirement(
                    "id",
                    "distinct routine identifiers in the registry",
                    &format!("duplicate routine `{key}`"),
                ),
            ));
        }
        self.routines.insert(key, routine);
        Ok(())
    }

    /// Look up one registered routine by canonical `<pack>:<path>` ID.
    ///
    /// # Errors
    /// Returns `usage.name` if `id` is not a canonical routine ID or is not registered.
    pub fn get(&self, id: &str) -> Result<&Arc<Routine>, Error> {
        let canonical = validate_routine_id(id)?;
        self.routines.get(canonical.as_str()).ok_or_else(|| {
            Error::from_contract(
                Code::UsageName,
                diagnostic::requirement(
                    "id",
                    "a registered routine identifier",
                    &format!("unknown routine `{}`", canonical.as_str()),
                ),
            )
        })
    }

    /// List registered routines, optionally filtered by exact tag.
    #[must_use]
    pub fn list(&self, tag: Option<&str>) -> RoutineListResponse {
        let routines = self
            .routines
            .values()
            .filter(|routine| tag.is_none_or(|t| routine.tags().iter().any(|rt| rt == t)))
            .map(|routine| routine.summary())
            .collect();
        RoutineListResponse { routines }
    }

    /// Number of registered routines.
    #[must_use]
    pub fn len(&self) -> usize {
        self.routines.len()
    }

    /// Whether the registry holds no routines.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.routines.is_empty()
    }
}

/// Compact summary of one routine returned by `"action": "list"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoutineSummary {
    /// Canonical `<pack>:<path>` identifier.
    pub id: String,
    /// SHA-256 content digest (`sha256:...`).
    pub routine_hash: String,
    /// Single-line display-safe description.
    pub description: String,
    /// Display-safe tags.
    pub tags: Vec<String>,
    /// Caller-visible answer type.
    pub answer_type: RoutineAnswerType,
    /// Row mapping cardinality (`preserve`, `filter`, or `rank`).
    pub row_cardinality: RowCardinality,
}

/// Response for `"operation": "routine", "action": "list"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoutineListResponse {
    /// Matching admitted routines in canonical ID order.
    pub routines: Vec<RoutineSummary>,
}

/// Full routine contract returned by `"operation": "routine", "action": "describe"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoutineDescription {
    /// Canonical `<pack>:<path>` identifier.
    pub id: String,
    /// SHA-256 content digest (`sha256:...`).
    pub routine_hash: String,
    /// Single-line display-safe description.
    pub description: String,
    /// JSON Schema describing the declared input fields.
    pub input_schema: Value,
    /// Exact ordered list of JSON Pointers disclosed to the model.
    pub disclosed_fields: Vec<String>,
    /// Caller-visible answer type.
    pub answer_type: RoutineAnswerType,
    /// Whether this routine may emit `unsure` outcomes.
    pub supports_unsure: bool,
    /// Row mapping cardinality (`preserve`, `filter`, or `rank`).
    pub row_cardinality: RowCardinality,
    /// Governed per-record ask cap enforced for this routine.
    pub max_asks_per_record: usize,
    /// Required service identity when the routine contains a fitted `rule` step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_identity: Option<ServiceIdentity>,
}

// --- Operation request schemas (`action: list | describe | run`) ---

#[derive(Debug, Clone, Copy, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
enum ListTag {
    List,
}

#[derive(Debug, Clone, Copy, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
enum DescribeTag {
    Describe,
}

#[derive(Debug, Clone, Copy, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
enum RunTag {
    Run,
}

/// Request members for `"operation": "routine", "action": "list"`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListRequest {
    #[allow(
        dead_code,
        reason = "action tag discriminates routine request variants"
    )]
    action: ListTag,
    /// Optional tag filter; only routines carrying this tag are returned.
    #[serde(default)]
    pub(crate) tag: Option<String>,
}

/// Request members for `"operation": "routine", "action": "describe"`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DescribeRequest {
    #[allow(
        dead_code,
        reason = "action tag discriminates routine request variants"
    )]
    action: DescribeTag,
    /// Canonical routine identifier `<pack>:<path>`.
    pub(crate) id: String,
}

/// Request members for `"operation": "routine", "action": "run"`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RunRequest {
    #[allow(
        dead_code,
        reason = "action tag discriminates routine request variants"
    )]
    action: RunTag,
    /// Canonical routine identifier `<pack>:<path>`.
    pub(crate) id: String,
    /// Initial JSON records in input order.
    #[serde(default)]
    pub(crate) records: Vec<Value>,
    /// Optional stateless deduplication override (`"exact"`, `"window"`, or positive integer).
    #[serde(default)]
    pub(crate) distinct: Option<Distinct>,
    /// Optional per-record ask cap (cannot exceed the routine's governed cap).
    #[serde(default)]
    pub(crate) max_asks_per_record: Option<NonZeroUsize>,
}

/// Admitted `"operation": "routine"` request before opening.
#[derive(Debug)]
pub(crate) enum RoutineAction {
    List {
        tag: Option<String>,
    },
    Describe {
        id: String,
    },
    Run {
        id: String,
        records: Vec<Value>,
        distinct: Option<Distinct>,
        max_asks_per_record: Option<NonZeroUsize>,
    },
}

// --- Sequential zero-thread execution on `Engine`'s kept threads ---

/// Opened single-step routine streaming directly through `Driver` on `Engine`'s kept threads.
#[derive(Debug)]
pub(crate) struct RoutineSingle {
    routine: Arc<Routine>,
    driver: Driver,
    rule: Option<Arc<Rule>>,
    step_fields: Option<Vec<Pointer>>,
    settled: u64,
}

impl RoutineSingle {
    pub(crate) fn open(
        routine: Arc<Routine>,
        engine: &Engine,
        records: &[Value],
        distinct: Option<Distinct>,
        max_asks_per_record: NonZeroUsize,
        offsets: OffsetUnit,
    ) -> Result<Self, Error> {
        let Some(step) = routine.steps.first() else {
            return Err(Error::from_contract(
                Code::InternalBug,
                "single-step routine has no step",
            ));
        };
        let (mut request, rule) = build_step_request(step, engine, distinct, max_asks_per_record)?;
        // Project initial records cleanly before passing them to Driver.
        let projected_records: Vec<Record> = records
            .iter()
            .map(|value| {
                let raw = Record::json(value);
                routine.project_single_record(&raw, step.fields.as_deref())
            })
            .collect();
        // Inline records open finite via Driver::open_records (preserving projection
        // failures); empty inline records open for streamed send/end_input.
        let driver = if projected_records.is_empty() {
            Driver::open(engine, &request, offsets)?
        } else {
            request = request.with_records(Vec::new());
            Driver::open_records(engine, &request, projected_records, offsets)?
        };
        Ok(Self {
            step_fields: step.fields.clone(),
            routine,
            driver,
            rule,
            settled: 0,
        })
    }

    pub(crate) fn cancellation(&self) -> Cancel {
        self.driver.cancellation()
    }

    pub(crate) const fn settled(&self) -> u64 {
        self.settled
    }

    pub(crate) fn send(&mut self, record: Record) -> Result<(), Error> {
        let projected = self
            .routine
            .project_single_record(&record, self.step_fields.as_deref());
        self.driver.send(projected)
    }

    pub(crate) fn end_input(&mut self) {
        self.driver.end_input();
    }

    pub(crate) fn next_row(&mut self, within: Option<Duration>) -> Result<Option<Event>, Error> {
        if self.driver.cancelled() {
            return Err(crate::retry::cancelled());
        }
        let event = match within {
            None => self.driver.next_event()?,
            #[cfg(any(feature = "layer", feature = "command"))]
            Some(timeout) => match self.driver.poll(timeout)? {
                Some(event) => event,
                None => return Ok(None),
            },
            #[cfg(not(any(feature = "layer", feature = "command")))]
            Some(_) => self.driver.next_event()?,
        };
        match event {
            Event::Row(row) => {
                let mut row = match &self.rule {
                    Some(rule) => rule.apply(row)?,
                    None => row,
                };
                row.stamp_routine(self.routine.id(), self.routine.hash());
                if !matches!(row, AnyRow::Rank(_)) {
                    self.settled = row.position();
                }
                Ok(Some(Event::Row(row)))
            }
            Event::NeedsInput => Ok(Some(Event::NeedsInput)),
            Event::Finished => Ok(Some(Event::Finished)),
        }
    }
}

fn build_step_request(
    step: &AdmittedStep,
    engine: &Engine,
    distinct: Option<Distinct>,
    max_asks_per_record: NonZeroUsize,
) -> Result<(Request, Option<Arc<Rule>>), Error> {
    let (mut request, rule) = match &step.kind {
        AdmittedStepKind::Question(q) => (Request::new((**q).clone()), None),
        AdmittedStepKind::Rule(rule) => (rule.request(engine, false)?, Some(rule.clone())),
    };
    if let Some(mode) = distinct
        && !matches!(request.question(), Question::Rank(_))
    {
        request = request.with_distinct(mode)?;
    }
    let step_cap = max_asks_per_record.min(governed_max_asks(request.question()));
    request = request.with_max_asks_per_record(step_cap);
    Ok((request, rule))
}

fn step_function(step: &AdmittedStep) -> FunctionName {
    match &step.kind {
        AdmittedStepKind::Question(q) => q.function(),
        AdmittedStepKind::Rule(rule) => rule.function(),
    }
}

fn lookup_in_map<'a>(map: &'a Map<String, Value>, pointer: &Pointer) -> Option<&'a Value> {
    let tokens = pointer.tokens();
    let (first, rest) = tokens.split_first()?;
    let mut current = map.get(first)?;
    for token in rest {
        current = match current {
            Value::Object(obj) => obj.get(token)?,
            Value::Array(arr) => arr.get(token.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

fn step_is_zero_ask(step: &AdmittedStep, projected: &Map<String, Value>) -> bool {
    match &step.kind {
        AdmittedStepKind::Question(q) => match q.as_ref() {
            Question::Choose(choose) => {
                choose.none_of_the_above_option().is_some()
                    && choose.choices_field().is_some_and(|pointer| {
                        matches!(
                            lookup_in_map(projected, pointer),
                            Some(Value::Array(items)) if items.is_empty()
                        )
                    })
            }
            _ => false,
        },
        AdmittedStepKind::Rule(_) => false,
    }
}

fn is_presend_failure(error: &Error) -> bool {
    matches!(
        error.code(),
        Code::RecordMissing | Code::RecordEmpty | Code::RecordInvalid
    ) || (error.code() == Code::RecordTooLarge && error.is_ask_cap())
}

fn rule_question_asks(question: &Question) -> usize {
    match question {
        Question::Annotate(form) => form
            .questions()
            .values()
            .map(|entry| match entry {
                crate::core::questions::AnnotatableQuestion::Tag(tag) => tag.inner.labels.len(),
                _ => 1,
            })
            .sum(),
        Question::Tag(tag) => tag.inner.labels.len(),
        _ => 1,
    }
}

fn step_text(step: &AdmittedStep, pointer: &Pointer, projected: &Map<String, Value>) -> String {
    if let Some(fields) = &step.fields {
        let source = Value::Object(projected.clone());
        let mut narrowed = Map::new();
        for p in fields {
            if let Some(found) = source.pointer(p.as_str()) {
                insert_at_pointer(&mut narrowed, p, found.clone());
            }
        }
        return serde_json::to_string(&Value::Object(narrowed)).unwrap_or_default();
    }
    match lookup_in_map(projected, pointer) {
        Some(Value::String(s)) => s.clone(),
        Some(other) => serde_json::to_string(other).unwrap_or_default(),
        None => String::new(),
    }
}

fn asks_spent_by_row(
    step: &AdmittedStep,
    row: &AnyRow,
    projected: Option<&Map<String, Value>>,
    limits: Limits,
    step_budget: NonZeroUsize,
) -> usize {
    if let AdmittedStepKind::Rule(rule) = &step.kind {
        let presend = match row {
            AnyRow::Decide(r) => {
                matches!(r.outcome(), Outcome::Failed { error } if is_presend_failure(error))
            }
            AnyRow::Choose(r) => {
                matches!(r.outcome(), Outcome::Failed { error } if is_presend_failure(error))
            }
            _ => false,
        };
        if presend {
            return 0;
        }
        return rule.question().map_or(1, rule_question_asks);
    }
    match row {
        AnyRow::Decide(r) => match r.outcome() {
            Outcome::Failed { error } if is_presend_failure(error) => 0,
            _ => 1,
        },
        AnyRow::Filter(r) => match r.outcome() {
            Outcome::Failed { error } if is_presend_failure(error) => 0,
            _ => 1,
        },
        AnyRow::Score(r) => match r.outcome() {
            Outcome::Failed { error } if is_presend_failure(error) => 0,
            _ => 1,
        },
        AnyRow::Choose(r) => match r.outcome() {
            Outcome::Failed { error } if is_presend_failure(error) => 0,
            _ if projected.is_some_and(|map| step_is_zero_ask(step, map)) => 0,
            _ => 1,
        },
        AnyRow::Tag(r) => match r.outcome() {
            Outcome::Failed { error } if is_presend_failure(error) => 0,
            _ => match &step.kind {
                AdmittedStepKind::Question(q) => match q.as_ref() {
                    Question::Tag(tag) => tag.inner.labels.len(),
                    _ => 1,
                },
                AdmittedStepKind::Rule(_) => 1,
            },
        },
        AnyRow::Find(r) => match r.outcome() {
            Outcome::Failed { error }
                if matches!(
                    error.code(),
                    Code::RecordMissing | Code::RecordEmpty | Code::RecordInvalid
                ) =>
            {
                0
            }
            Outcome::Answered {
                answer: None,
                probability: None,
                ..
            } => 0,
            outcome => {
                let answered_none = matches!(outcome, Outcome::Answered { answer: None, .. });
                let failed_ask_cap =
                    matches!(outcome, Outcome::Failed { error } if error.is_ask_cap());
                match (&step.kind, projected) {
                    (AdmittedStepKind::Question(q), Some(map)) => match q.as_ref() {
                        Question::Find(find) => {
                            let text = step_text(step, find.field_pointer(), map);
                            find.inner.asks_spent(
                                &text,
                                limits,
                                step_budget.get(),
                                answered_none,
                                failed_ask_cap,
                            )
                        }
                        _ => 1,
                    },
                    _ => 1,
                }
            }
        },
        AnyRow::Recognize(r) => match r.outcome() {
            Outcome::Answered {
                detail: Some(detail),
                ..
            } => detail.pieces.len().saturating_add(detail.names.len()),
            Outcome::Failed { error } if is_presend_failure(error) => 0,
            _ => 1,
        },
        AnyRow::Relate(r) => match r.outcome() {
            Outcome::Answered {
                detail: Some(detail),
                ..
            } => {
                let pieces = match (&step.kind, projected) {
                    (AdmittedStepKind::Question(q), Some(map)) => match q.as_ref() {
                        Question::Relate(relate) => {
                            let text = step_text(step, relate.field_pointer(), map);
                            relate.inner.piece_count(&text)
                        }
                        _ => 0,
                    },
                    _ => 0,
                };
                pieces
                    .saturating_add(detail.names.len())
                    .saturating_add(detail.pairs.len())
            }
            Outcome::Failed { error } if is_presend_failure(error) => 0,
            _ => 1,
        },
        AnyRow::Annotate(_) | AnyRow::Rank(_) => 1,
    }
}

/// Per-record state while stepping sequentially through a multi-step Tier 1 routine.
#[derive(Debug)]
struct RecordState {
    position: NonZeroU64,
    id: Option<RecordId>,
    projected: Result<Map<String, Value>, Error>,
    entries: BTreeMap<String, AnnotationEntry>,
    rule_meta: Option<RuleMetadata>,
    alive: bool,
    filter_error: Option<Error>,
    asks_used: usize,
    step_pending: bool,
}

/// Currently running step group inside [`RoutineMulti`].
#[derive(Debug)]
struct ActiveStep {
    driver: Driver,
    record_indices: Vec<usize>,
    rule: Option<Arc<Rule>>,
    step_name: String,
    is_filter_stage: bool,
    is_final_filter_pipeline: bool,
    budget: NonZeroUsize,
}

#[derive(Debug)]
enum MultiPhase {
    CollectingInput,
    Running {
        records: Vec<RecordState>,
        step_index: usize,
        step_prepared: bool,
        received_answer: bool,
        pending_groups: VecDeque<(NonZeroUsize, Vec<usize>)>,
        collected_final: Vec<AnyRow>,
        active: Option<Box<ActiveStep>>,
    },
    Emitting {
        rows: VecDeque<AnyRow>,
        terminal_error: Option<Error>,
    },
    Failed(Error),
    Done,
}

/// Multi-step Tier 1 routine executing strictly sequentially on `Engine`'s kept threads
/// (zero ad-hoc OS threads, safe for PostgreSQL and all C/SDK hosts).
#[derive(Debug)]
pub(crate) struct RoutineMulti {
    routine: Arc<Routine>,
    engine: Engine,
    distinct: Option<Distinct>,
    max_asks_per_record: NonZeroUsize,
    offsets: OffsetUnit,
    source: Source,
    has_single_rule_step: bool,
    pending_input: Vec<Record>,
    input_ended: bool,
    phase: MultiPhase,
    settled: u64,
}

impl RoutineMulti {
    pub(crate) fn open(
        routine: Arc<Routine>,
        engine: Engine,
        records: &[Value],
        distinct: Option<Distinct>,
        max_asks_per_record: NonZeroUsize,
        offsets: OffsetUnit,
    ) -> Result<Self, Error> {
        // Verify every rule step's service_identity fail-closed BEFORE accepting or sending any work!
        let mut rule_count = 0_usize;
        for step in &routine.steps {
            if let AdmittedStepKind::Rule(rule) = &step.kind {
                let _ = rule.request(&engine, false)?;
                rule_count += 1;
            }
        }
        let source = Source {
            name: Some(routine.name().to_owned()),
            question_identity: routine
                .hash()
                .strip_prefix("sha256:")
                .unwrap_or(routine.hash())
                .to_owned(),
            backend: engine.backend().backend_name(),
            model: engine.backend().model().to_owned(),
            service_identity: Some(engine.backend().service_identity()),
            routine_id: Some(routine.id().to_owned()),
            routine_hash: Some(routine.hash().to_owned()),
        };
        let pending_input: Vec<Record> = records.iter().map(Record::json).collect();
        let input_ended = !pending_input.is_empty();
        Ok(Self {
            routine,
            engine,
            distinct,
            max_asks_per_record,
            offsets,
            source,
            has_single_rule_step: rule_count == 1,
            pending_input,
            input_ended,
            phase: MultiPhase::CollectingInput,
            settled: 0,
        })
    }

    pub(crate) fn cancellation(&self) -> Cancel {
        self.engine.cancel.clone()
    }

    pub(crate) const fn settled(&self) -> u64 {
        self.settled
    }

    pub(crate) fn send(&mut self, record: Record) -> Result<(), Error> {
        if self.input_ended || !matches!(self.phase, MultiPhase::CollectingInput) {
            return Err(crate::contract_driver::abi_error());
        }
        self.pending_input.push(record);
        Ok(())
    }

    pub(crate) fn end_input(&mut self) {
        self.input_ended = true;
    }

    pub(crate) fn next_row(&mut self, within: Option<Duration>) -> Result<Option<Event>, Error> {
        #[cfg(any(feature = "layer", feature = "command"))]
        let deadline = within.and_then(|timeout| Instant::now().checked_add(timeout));
        loop {
            if !matches!(self.phase, MultiPhase::Failed(_) | MultiPhase::Done)
                && self.engine.cancel.is_cancelled()
            {
                return Err(crate::retry::cancelled());
            }
            match &mut self.phase {
                MultiPhase::CollectingInput => {
                    if !self.input_ended {
                        return Ok(Some(Event::NeedsInput));
                    }
                    let raw_records = std::mem::take(&mut self.pending_input);
                    let mut states = Vec::with_capacity(raw_records.len());
                    for (index, raw) in raw_records.into_iter().enumerate() {
                        let position =
                            NonZeroU64::new((index + 1) as u64).unwrap_or(NonZeroU64::MIN);
                        let id = raw.id().cloned();
                        let projected = self.routine.project_value(&raw).map(|(_, map)| map);
                        let alive = projected.is_ok();
                        states.push(RecordState {
                            position,
                            id,
                            projected,
                            entries: BTreeMap::new(),
                            rule_meta: None,
                            alive,
                            filter_error: None,
                            asks_used: 0,
                            step_pending: false,
                        });
                    }
                    self.phase = MultiPhase::Running {
                        records: states,
                        step_index: 0,
                        step_prepared: false,
                        received_answer: false,
                        pending_groups: VecDeque::new(),
                        collected_final: Vec::new(),
                        active: None,
                    };
                }
                MultiPhase::Running {
                    records,
                    step_index,
                    step_prepared,
                    received_answer,
                    pending_groups,
                    collected_final,
                    active,
                } => {
                    if active.is_none() {
                        if *step_index >= self.routine.steps.len() {
                            let rows = finalize_rows(
                                &self.routine,
                                &self.source,
                                std::mem::take(records),
                                None,
                            );
                            self.phase = MultiPhase::Emitting {
                                rows,
                                terminal_error: None,
                            };
                            continue;
                        }
                        let Some(step) = self.routine.steps.get(*step_index) else {
                            return Err(Error::from_contract(
                                Code::InternalBug,
                                "routine step index out of range",
                            ));
                        };
                        let is_last = *step_index + 1 == self.routine.steps.len();
                        let is_filter_stage =
                            self.routine.shape == CoreRoutineShape::FilterPipeline && !is_last;
                        let is_final_filter_pipeline =
                            self.routine.shape == CoreRoutineShape::FilterPipeline && is_last;

                        if !*step_prepared {
                            let cap = self.max_asks_per_record.get();
                            let mut by_budget: BTreeMap<NonZeroUsize, Vec<usize>> = BTreeMap::new();
                            let step_fn = step_function(step);
                            let step_name = step.name.clone().unwrap_or_default();
                            for (idx, state) in records.iter_mut().enumerate() {
                                if !state.alive {
                                    continue;
                                }
                                let Ok(map) = &state.projected else {
                                    continue;
                                };
                                if let Some(when) = &step.when
                                    && !when.matches(&state.entries)
                                {
                                    continue;
                                }
                                let remaining = cap.saturating_sub(state.asks_used);
                                if remaining == 0 && !step_is_zero_ask(step, map) {
                                    let error = Limits::asks_exceeded(cap);
                                    if is_filter_stage {
                                        state.alive = false;
                                        state.filter_error = Some(error);
                                    } else if is_final_filter_pipeline {
                                        let mut failed = AnyRow::failed_row_for(
                                            step_fn,
                                            state.position,
                                            state.id.clone(),
                                            self.source.clone(),
                                            error,
                                        );
                                        failed
                                            .stamp_routine(self.routine.id(), self.routine.hash());
                                        collected_final.push(failed);
                                    } else {
                                        let failed = AnyRow::failed_row_for(
                                            step_fn,
                                            state.position,
                                            state.id.clone(),
                                            self.source.clone(),
                                            error,
                                        );
                                        let (entry, _) = failed.into_annotation_entry()?;
                                        state.entries.insert(step_name.clone(), entry);
                                    }
                                    continue;
                                }
                                let budget =
                                    NonZeroUsize::new(remaining).unwrap_or(NonZeroUsize::MIN);
                                state.step_pending = true;
                                by_budget.entry(budget).or_default().push(idx);
                            }
                            // Rank compares all surviving records together, so keep one group.
                            if matches!(
                                &step.kind,
                                AdmittedStepKind::Question(q) if matches!(q.as_ref(), Question::Rank(_))
                            ) && by_budget.len() > 1
                            {
                                let min_budget = by_budget
                                    .keys()
                                    .next()
                                    .copied()
                                    .unwrap_or(NonZeroUsize::MIN);
                                let mut all_indices: Vec<usize> =
                                    by_budget.into_values().flatten().collect();
                                all_indices.sort_unstable();
                                pending_groups.push_back((min_budget, all_indices));
                            } else {
                                pending_groups.extend(by_budget);
                            }
                            *step_prepared = true;
                        }

                        if let Some((budget, indices)) = pending_groups.pop_front() {
                            let mut step_records = Vec::with_capacity(indices.len());
                            for &idx in &indices {
                                if let Some(state) = records.get(idx)
                                    && let Ok(map) = &state.projected
                                {
                                    step_records.push(Routine::record_for_step(
                                        state.id.as_ref(),
                                        map,
                                        step.fields.as_deref(),
                                    ));
                                }
                            }
                            let step_engine = if *step_index > 0 {
                                self.engine.for_later_step()
                            } else {
                                self.engine.clone()
                            };
                            let (request, rule) =
                                build_step_request(step, &step_engine, self.distinct, budget)?;
                            let driver = Driver::open_records(
                                &step_engine,
                                &request,
                                step_records,
                                self.offsets,
                            )?;
                            *active = Some(Box::new(ActiveStep {
                                driver,
                                record_indices: indices,
                                rule,
                                step_name: step.name.clone().unwrap_or_default(),
                                is_filter_stage,
                                is_final_filter_pipeline,
                                budget,
                            }));
                        } else {
                            *step_index += 1;
                            *step_prepared = false;
                            if is_final_filter_pipeline {
                                let rows = finalize_rows(
                                    &self.routine,
                                    &self.source,
                                    std::mem::take(records),
                                    Some(std::mem::take(collected_final)),
                                );
                                self.phase = MultiPhase::Emitting {
                                    rows,
                                    terminal_error: None,
                                };
                            }
                            continue;
                        }
                    }

                    let Some(running) = active.as_mut() else {
                        continue;
                    };
                    let event_result = match within {
                        None => running.driver.next_event(),
                        #[cfg(any(feature = "layer", feature = "command"))]
                        Some(timeout) => {
                            let left = deadline
                                .map_or(timeout, |dl| dl.saturating_duration_since(Instant::now()));
                            match running.driver.poll(left) {
                                Ok(Some(event)) => Ok(event),
                                Ok(None) => return Ok(None),
                                Err(error) => Err(error),
                            }
                        }
                        #[cfg(not(any(feature = "layer", feature = "command")))]
                        Some(_) => running.driver.next_event(),
                    };
                    let event = match event_result {
                        Ok(event) => event,
                        Err(error)
                            if error.code() == Code::LocalRequestLimit
                                || (*step_index > 0 && error.code() != Code::LocalCancelled)
                                || (*received_answer && error.is_key_rejection()) =>
                        {
                            let finished: Vec<RecordState> = std::mem::take(records)
                                .into_iter()
                                .filter(|state| {
                                    record_is_finished(&self.routine, *step_index, state)
                                })
                                .collect();
                            let final_rows = (self.routine.shape
                                == CoreRoutineShape::FilterPipeline)
                                .then(|| std::mem::take(collected_final));
                            let rows =
                                finalize_rows(&self.routine, &self.source, finished, final_rows);
                            self.phase = MultiPhase::Emitting {
                                rows,
                                terminal_error: Some(error),
                            };
                            continue;
                        }
                        Err(error) => {
                            self.phase = MultiPhase::Failed(error.clone());
                            return Err(error);
                        }
                    };
                    match event {
                        Event::Row(row) => {
                            if row
                                .error()
                                .is_some_and(|error| error.code() == Code::LocalRequestLimit)
                            {
                                continue;
                            }
                            let row = match &running.rule {
                                Some(rule) => rule.apply(row)?,
                                None => row,
                            };
                            let step_pos = usize::try_from(row.position().saturating_sub(1))
                                .unwrap_or(usize::MAX);
                            let Some(&orig_idx) = running.record_indices.get(step_pos) else {
                                return Err(Error::from_contract(
                                    Code::InternalBug,
                                    "routine step returned an out-of-range row position",
                                ));
                            };
                            let Some(state) = records.get_mut(orig_idx) else {
                                return Err(Error::from_contract(
                                    Code::InternalBug,
                                    "routine record state missing",
                                ));
                            };
                            state.step_pending = false;
                            if let Some(step) = self.routine.steps.get(*step_index) {
                                let spent = asks_spent_by_row(
                                    step,
                                    &row,
                                    state.projected.as_ref().ok(),
                                    self.engine.backend().limits(),
                                    running.budget,
                                );
                                *received_answer |= spent > 0 && row.error().is_none();
                                state.asks_used = state.asks_used.saturating_add(spent);
                            }
                            if running.is_filter_stage {
                                match &row {
                                    AnyRow::Filter(filter_row) => match filter_row.outcome() {
                                        Outcome::Answered { answer: true, .. } => {}
                                        Outcome::Answered { answer: false, .. }
                                        | Outcome::Unsure { .. } => {
                                            state.alive = false;
                                        }
                                        Outcome::Failed { error } => {
                                            state.alive = false;
                                            state.filter_error = Some(error.clone());
                                        }
                                    },
                                    _ => {
                                        return Err(Error::from_contract(
                                            Code::InternalBug,
                                            "filter stage emitted a non-filter row",
                                        ));
                                    }
                                }
                            } else if running.is_final_filter_pipeline {
                                let mut remapped = row
                                    .at_position(state.position)
                                    .with_record_id(state.id.clone());
                                remapped.stamp_routine(self.routine.id(), self.routine.hash());
                                collected_final.push(remapped);
                            } else {
                                let (entry, rule_meta) = row.into_annotation_entry()?;
                                state.entries.insert(running.step_name.clone(), entry);
                                if self.has_single_rule_step && rule_meta.is_some() {
                                    state.rule_meta = rule_meta;
                                }
                            }
                        }
                        Event::NeedsInput => {
                            running.driver.end_input();
                        }
                        Event::Finished => {
                            let _ = active.take();
                        }
                    }
                }
                MultiPhase::Emitting {
                    rows,
                    terminal_error,
                } => {
                    if let Some(row) = rows.pop_front() {
                        if !matches!(row, AnyRow::Rank(_)) {
                            self.settled = row.position();
                        }
                        return Ok(Some(Event::Row(row)));
                    }
                    if let Some(error) = terminal_error.take() {
                        self.phase = MultiPhase::Failed(error.clone());
                        return Err(error);
                    }
                    self.phase = MultiPhase::Done;
                    return Ok(Some(Event::Finished));
                }
                MultiPhase::Failed(error) => return Err(error.clone()),
                MultiPhase::Done => return Ok(Some(Event::Finished)),
            }
        }
    }
}

/// Unified sequential stream runner for single-step and multi-step Tier 1 routines.
#[cfg(feature = "command")]
#[derive(Debug)]
pub(crate) enum RoutineStream {
    Single(RoutineSingle),
    Multi(Box<RoutineMulti>),
}

#[cfg(feature = "command")]
impl RoutineStream {
    pub(crate) fn open(
        routine: Arc<Routine>,
        engine: Engine,
        distinct: Option<Distinct>,
        max_asks_per_record: Option<NonZeroUsize>,
        offsets: OffsetUnit,
    ) -> Result<Self, Error> {
        let (effective_distinct, effective_cap) =
            routine.validate_run_controls(distinct, max_asks_per_record)?;
        if routine.is_single_step() {
            Ok(Self::Single(RoutineSingle::open(
                routine,
                &engine,
                &[],
                effective_distinct,
                effective_cap,
                offsets,
            )?))
        } else {
            Ok(Self::Multi(Box::new(RoutineMulti::open(
                routine,
                engine,
                &[],
                effective_distinct,
                effective_cap,
                offsets,
            )?)))
        }
    }

    pub(crate) fn send(&mut self, record: Record) -> Result<(), Error> {
        match self {
            Self::Single(single) => single.send(record),
            Self::Multi(multi) => multi.send(record),
        }
    }

    pub(crate) fn end_input(&mut self) {
        match self {
            Self::Single(single) => single.end_input(),
            Self::Multi(multi) => multi.end_input(),
        }
    }

    pub(crate) fn next_event(&mut self) -> Result<Event, Error> {
        let next = match self {
            Self::Single(single) => single.next_row(None)?,
            Self::Multi(multi) => multi.next_row(None)?,
        };
        Ok(next.unwrap_or(Event::Finished))
    }
}

fn record_is_finished(routine: &Routine, step_index: usize, state: &RecordState) -> bool {
    if state.projected.is_err() {
        return true;
    }
    if state.step_pending {
        return false;
    }
    if routine.shape == CoreRoutineShape::FilterPipeline {
        return !state.alive || step_index + 1 >= routine.steps.len();
    }
    !routine
        .steps
        .get(step_index + 1..)
        .unwrap_or_default()
        .iter()
        .any(|step| {
            step.when
                .as_ref()
                .is_none_or(|when| when.matches(&state.entries))
        })
}

fn finalize_rows(
    routine: &Routine,
    source: &Source,
    records: Vec<RecordState>,
    final_pipeline_rows: Option<Vec<AnyRow>>,
) -> VecDeque<AnyRow> {
    if routine.shape == CoreRoutineShape::FilterPipeline {
        let final_fn = routine
            .steps
            .last()
            .map(|step| match &step.kind {
                AdmittedStepKind::Question(q) => q.function(),
                AdmittedStepKind::Rule(rule) => rule.function(),
            })
            .unwrap_or(FunctionName::Decide);
        let mut by_position: BTreeMap<u64, AnyRow> = BTreeMap::new();
        let mut ranked_rows = Vec::new();
        let is_rank = final_fn == FunctionName::Rank;
        if let Some(rows) = final_pipeline_rows {
            for row in rows {
                if is_rank {
                    ranked_rows.push(row);
                } else {
                    by_position.insert(row.position(), row);
                }
            }
        }
        let mut failed_rows = Vec::new();
        for state in records {
            let error = match (state.projected, state.filter_error) {
                (Err(err), _) => Some(err),
                (Ok(_), Some(err)) => Some(err),
                _ => None,
            };
            if let Some(error) = error {
                let failed = AnyRow::failed_row_for(
                    final_fn,
                    state.position,
                    state.id,
                    source.clone(),
                    error,
                );
                if is_rank {
                    failed_rows.push(failed);
                } else {
                    by_position.insert(state.position.get(), failed);
                }
            }
        }
        if is_rank {
            ranked_rows.extend(failed_rows);
            return ranked_rows.into();
        }
        return by_position.into_values().collect();
    }

    let mut out = VecDeque::with_capacity(records.len());
    for state in records {
        let row = match state.projected {
            Ok(_) => AnyRow::Annotate(
                Row::new(
                    state.position,
                    state.id,
                    source.clone(),
                    Outcome::Answered {
                        answer: Annotations::from(state.entries),
                        probability: None,
                        detail: None,
                    },
                )
                .with_rule(state.rule_meta),
            ),
            Err(error) => AnyRow::Annotate(Row::new(
                state.position,
                state.id,
                source.clone(),
                Outcome::Failed { error },
            )),
        };
        out.push_back(row);
    }
    out
}
