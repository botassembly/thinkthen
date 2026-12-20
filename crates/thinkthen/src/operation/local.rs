//! Operations that ask no backend and give one result: `usage`, the client's
//! running totals; `toolbox`, a saved question set read from its JSON text or
//! written to it; `question`, one question as the library admits it; and
//! `labels`, the label lines for a question's reviewed answers.
use super::{Fields, Kind, members};
use crate::analysis::{AuditOptions, GoldCase, labels::Answer};
use crate::{Code, Engine, Error, FunctionName, Question, SimpleQuestion, Toolbox, Usage};
use serde_json::Value;
use serde_json::value::RawValue;
use std::collections::{BTreeMap, BTreeSet};

/// An admitted local operation.
#[derive(Debug)]
pub(super) enum Local {
    /// The client's totals, read when the call opens.
    Usage,
    /// The client's totals once its calls have ended, read on the call's
    /// worker so a timed wait returns on time.
    Settled,
    /// A result the request alone made.
    Ready(Value),
}

/// The client's totals now.
pub(super) fn totals(engine: &Engine) -> Result<Value, Error> {
    let (usage, cost) = engine.account.snapshot_with_cost();
    encoded(&Totals {
        usage,
        cost: cost.cost,
        cost_unknown: cost.unknown,
    })
}

/// The members of a `usage` request.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct UsageRequest {
    /// Wait first for every call the client opened to finish, as a closing
    /// client does once it has stopped them.
    #[serde(default)]
    settled: bool,
}

/// A client's running totals since it opened: the same totals for every copy
/// of the client, and never a complete invoice.
#[derive(serde::Serialize, schemars::JsonSchema)]
struct Totals {
    #[serde(flatten)]
    usage: Usage,
    /// Dollars so far across every backend the client sent to, each attempt
    /// priced at the backend that served it, or null when an attempt could not
    /// be priced or the total overflowed. Absent when no backend has a price.
    #[serde(skip_serializing_if = "Option::is_none")]
    cost: Option<Option<f64>>,
    /// Why `cost` is null: `unknown_price` when an attempt went to an unpriced
    /// backend, `unknown_tokens` when a per-token attempt lacked token counts,
    /// or `overflow` when the total exceeded finite range. Absent when `cost`
    /// is absent or known.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    cost_unknown: BTreeSet<crate::usage::CostUnknown>,
}

/// Read a question set from its saved JSON text.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReadToolbox {
    /// The saved JSON text, as a toolbox result's `saved` holds it.
    saved: String,
    #[serde(default)]
    select: Option<Selection>,
}

/// One question to take from the set as one function. The result then holds
/// only that question, and no saved text. A language's typed toolbox lookup
/// asks this, so every language refuses a missing name, another function or
/// another enum in the same words.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Selection {
    /// The question's name in the set.
    name: String,
    /// The function the caller expects the question to ask. Without it, the
    /// question of any function is selected.
    #[serde(default)]
    function: Option<FunctionName>,
    /// The caller's enum words, in order: the question's saved choices,
    /// labels or levels must be exactly these.
    #[serde(default)]
    labels: Option<Vec<String>>,
}

/// Write named questions as one saved question set.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct WriteToolbox {
    /// Each question by name. An annotate question cannot be saved in a set.
    #[schemars(with = "BTreeMap<String, SimpleQuestion>")]
    #[schemars(extend("minProperties" = 1))]
    questions: Box<RawValue>,
    /// Write the saved JSON text too. Without it the set is only admitted, so
    /// names a saved file cannot hold, or a set over the saved size limit,
    /// are refused only when the set is written.
    #[serde(default = "yes")]
    save: bool,
    #[serde(default)]
    select: Option<Selection>,
}

fn yes() -> bool {
    true
}

/// A question set: each question as the library admitted it, and the JSON
/// text that saves them all, unless a write asked not to save.
#[derive(serde::Serialize, schemars::JsonSchema)]
struct SavedToolbox<'a> {
    questions: BTreeMap<&'a str, &'a SimpleQuestion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    saved: Option<String>,
}

/// One question to admit, with the columns a table of its results holds.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct AdmitQuestion {
    #[schemars(with = "Question")]
    question: Box<RawValue>,
    /// Columns a table of results already holds. An annotate question is
    /// refused when one of its names, alone or with one of `suffixes`, would
    /// repeat a column.
    #[serde(default)]
    columns: Vec<String>,
    /// Endings joined to each annotation name to make its other columns.
    #[serde(default)]
    suffixes: Vec<String>,
}

/// A question and the reviewed answers to key for it.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct LabelAnswers {
    /// The question the answers grade: for an experiment, the plain decide
    /// or choose question its `main` names.
    #[schemars(with = "Question")]
    question: Box<RawValue>,
    /// The meaning shared across wordings of the question, as a run's
    /// `--question-meaning` or an experiment file's `question_meaning` sets
    /// it; not blank. Absent, the question text.
    #[serde(default)]
    #[schemars(extend("pattern" = "\\S"))]
    question_meaning: Option<String>,
    /// One answer per record, in the forms a review sheet takes: `true` or
    /// `false` for decide and filter, the choice for choose, a span or `null`
    /// for find.
    #[schemars(length(max = crate::analysis::MAX_CASES))]
    answers: Vec<Answer>,
}

/// The label lines, in the order of the answers: what `thinkthen review
/// labels` writes, one per line.
#[derive(serde::Serialize, schemars::JsonSchema)]
struct LabelLines {
    labels: Vec<GoldCase>,
}

/// `usage` takes only whether to wait for calls in flight.
pub(super) fn admit_usage(fields: Fields) -> Result<Kind, Error> {
    let request: UsageRequest = members(&fields)?;
    Ok(Kind::Local(if request.settled {
        Local::Settled
    } else {
        Local::Usage
    }))
}

/// `toolbox` reads `saved` text, or writes `questions`; either gives both,
/// unless a write says not to save, or the request selects one question.
pub(super) fn admit_toolbox(fields: Fields) -> Result<Kind, Error> {
    let (toolbox, save) = if fields.iter().any(|(key, _)| key == "questions") {
        let write: WriteToolbox = members(&fields)?;
        if let Some(select) = write.select {
            return selected(
                &select,
                narrowed(write.questions.get(), &select.name, None)?,
            );
        }
        (
            Toolbox::from_definitions_json(write.questions.get())?,
            write.save,
        )
    } else {
        let read: ReadToolbox = members(&fields)?;
        if let Some(select) = read.select {
            return selected(
                &select,
                narrowed(&read.saved, &select.name, Some("entries"))?,
            );
        }
        (Toolbox::from_json(&read.saved)?, true)
    };
    let saved = SavedToolbox {
        saved: save.then(|| toolbox.to_json()).transpose()?,
        questions: toolbox.iter().collect(),
    };
    encoded(&saved).map(|value| Kind::Local(Local::Ready(value)))
}

/// The set narrowed to the selected question, so a missing name is refused
/// first, an empty set included, and an unrelated entry the set holds cannot
/// break the lookup. `wrapper` is the member that holds the questions in saved
/// text. Text whose questions cannot be read by name is admitted whole, for
/// the set's own refusal.
fn narrowed(text: &str, name: &str, wrapper: Option<&str>) -> Result<Toolbox, Error> {
    let whole = || match wrapper {
        Some(_) => Toolbox::from_json(text),
        None => Toolbox::from_definitions_json(text),
    };
    let entries: Option<BTreeMap<String, Box<RawValue>>> = match wrapper {
        Some(member) => serde_json::from_str::<BTreeMap<String, Box<RawValue>>>(text)
            .ok()
            .and_then(|mut members| members.remove(member))
            .and_then(|entries| serde_json::from_str(entries.get()).ok()),
        None => serde_json::from_str(text).ok(),
    };
    let Some(mut entries) = entries else {
        return whole();
    };
    let Some(entry) = entries.remove(name) else {
        return Err(crate::questions::missing_question(name));
    };
    let one = BTreeMap::from([(name, entry)]);
    let one = match wrapper {
        Some(member) => serde_json::to_string(&BTreeMap::from([(member, one)])),
        None => serde_json::to_string(&one),
    }
    .map_err(|_| Error::from_contract(Code::InternalBug, "the selection could not be encoded"))?;
    match wrapper {
        Some(_) => Toolbox::from_json(&one),
        None => Toolbox::from_definitions_json(&one),
    }
}

/// The selected question as the library admitted it, and no saved text.
fn selected(select: &Selection, toolbox: Toolbox) -> Result<Kind, Error> {
    let labels: Option<Vec<&str>> = select
        .labels
        .as_ref()
        .map(|labels| labels.iter().map(String::as_str).collect());
    let question = crate::questions::select_as(
        toolbox.get(&select.name),
        &select.name,
        select.function,
        labels.as_deref(),
    )?;
    let selected = SavedToolbox {
        questions: BTreeMap::from([(select.name.as_str(), question)]),
        saved: None,
    };
    encoded(&selected).map(|value| Kind::Local(Local::Ready(value)))
}

/// `question` admits one question and gives it as the library writes it.
pub(super) fn admit_question(fields: Fields) -> Result<Kind, Error> {
    let request: AdmitQuestion = members(&fields)?;
    let question = Question::from_json(request.question.get())?;
    if let Question::Annotate(annotate) = &question {
        let columns: Vec<&str> = request.columns.iter().map(String::as_str).collect();
        let suffixes: Vec<&str> = request.suffixes.iter().map(String::as_str).collect();
        annotate.validate_table_columns(&columns, &suffixes)?;
    }
    encoded(&question).map(|value| Kind::Local(Local::Ready(value)))
}

/// `labels` keys a question's answers as an experiment and audit read them.
pub(super) fn admit_labels(fields: Fields) -> Result<Kind, Error> {
    let request: LabelAnswers = members(&fields)?;
    let labels = crate::analysis::labels::lines(
        Question::from_json(request.question.get())?,
        request.question_meaning,
        request.answers,
        AuditOptions::default(),
    )?;
    encoded(&LabelLines { labels }).map(|value| Kind::Local(Local::Ready(value)))
}

pub(super) fn usage_input() -> Value {
    schemars::schema_for!(UsageRequest).to_value()
}

pub(super) fn usage_output() -> Value {
    schemars::schema_for!(Totals).to_value()
}

pub(super) fn toolbox_input() -> Value {
    super::any_of([
        schemars::schema_for!(ReadToolbox).to_value(),
        schemars::schema_for!(WriteToolbox).to_value(),
    ])
}

pub(super) fn toolbox_output() -> Value {
    schemars::schema_for!(SavedToolbox<'static>).to_value()
}

pub(super) fn question_input() -> Value {
    schemars::schema_for!(AdmitQuestion).to_value()
}

pub(super) fn question_output() -> Value {
    schemars::schema_for!(Question).to_value()
}

pub(super) fn labels_input() -> Value {
    schemars::schema_for!(LabelAnswers).to_value()
}

pub(super) fn labels_output() -> Value {
    schemars::schema_for!(LabelLines).to_value()
}

fn encoded(value: &impl serde::Serialize) -> Result<Value, Error> {
    serde_json::to_value(value)
        .map_err(|_| Error::from_contract(Code::InternalBug, "the result could not be encoded"))
}
