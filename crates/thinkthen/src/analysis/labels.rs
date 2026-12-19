//! Label lines for a question's reviewed answers, keyed as an experiment and
//! audit read them.
use super::{AuditOptions, Gold, GoldCase, Manifest, admit_cases, invalid};
use crate::{Error, Question, RecordId};
use serde::Deserialize;

/// One record's reviewed answer, as a label file is written from.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Answer {
    /// The record's ID.
    id: RecordId,
    /// The answer, in the forms a review sheet takes.
    answer: Gold,
}

/// The label lines for `question`'s answers, keyed as `review import` keys
/// them: what `thinkthen review labels` writes and the `labels` operation gives.
///
/// # Errors
/// Refuses a blank meaning, more answers than the case limit, a repeated ID
/// and an answer outside the question's answer format.
pub(crate) fn lines(
    question: Question,
    meaning: Option<String>,
    answers: Vec<Answer>,
    options: AuditOptions,
) -> Result<Vec<GoldCase>, Error> {
    if answers.len() > options.max_cases.get() {
        return Err(invalid("the answer list exceeds the case limit"));
    }
    let manifest = Manifest {
        version: 2,
        question_identity: crate::contract_driver::identity(&question, None)?,
        question_meaning: Some(super::question_meaning(&question, meaning)?),
        function: question.function(),
        question,
        name: None,
        backend: crate::BackendName::Stub,
        model: "none".into(),
        service_identity: None,
        input_representation: "review-labels/v1".into(),
        offset_unit: crate::OffsetUnit::CodePoints,
        expected_cases: answers.iter().map(|line| line.id.clone()).collect(),
    };
    let identity = manifest.label_identity()?;
    let labels = answers
        .into_iter()
        .map(|line| GoldCase {
            case_id: line.id,
            question_identity: identity.clone(),
            gold: Some(line.answer),
            candidates: Vec::new(),
        })
        .collect::<Vec<_>>();
    admit_cases(&manifest, [], labels.iter().cloned(), options)?;
    Ok(labels)
}
