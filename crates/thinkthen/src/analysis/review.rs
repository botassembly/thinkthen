//! Review sheets carry record and question keys alongside editable answers.
use super::labels::Answer;
use super::{AuditOptions, Gold, GoldCase, Manifest, admit_cases, decode_row, id_key, invalid};
use crate::{AnyRow, Error, FunctionName, RecordId};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::BTreeMap;

const CASE: &str = "case_id";
const QUESTION: &str = "question_identity";
pub(crate) const ANSWER: &str = super::REVIEWED_ANSWER;
pub(crate) const HEADINGS: [&str; 6] = [CASE, QUESTION, "record", "status", "model_answer", ANSWER];
pub(crate) const REVIEW_COLUMNS: [&str; 3] = [CASE, QUESTION, ANSWER];

pub(crate) fn decode(line: &str) -> Result<(AnyRow, String), Error> {
    #[derive(Deserialize)]
    struct Item<'a> {
        #[serde(borrow)]
        item: Option<&'a RawValue>,
    }
    let row = decode_row(line)?;
    let item = serde_json::from_str::<Item<'_>>(line)
        .map_err(|_| invalid("a saved record could not be read"))?;
    Ok((
        row,
        item.item.map_or(String::new(), |value| value.get().into()),
    ))
}

pub(crate) fn export(
    manifest: &Manifest,
    saved: Vec<(AnyRow, String)>,
    options: AuditOptions,
) -> Result<Vec<[String; HEADINGS.len()]>, Error> {
    let mut originals = BTreeMap::new();
    let rows = saved
        .into_iter()
        .map(|(row, text)| {
            if let Some(id) = row.id() {
                originals.insert(id_key(id)?, text);
            }
            Ok(row)
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let cases = admit_cases(manifest, rows, [], options)?;
    let identity = manifest.label_identity()?;
    let mut output = Vec::with_capacity(cases.len());
    for record in &manifest.expected_cases {
        let id = id_key(record)?;
        let mut status = "missing".to_owned();
        let mut answer = String::new();
        if let Some((Some(row), _)) = cases.get(&id) {
            let value = serde_json::to_value(row)
                .map_err(|_| invalid("the model answer could not be encoded"))?;
            status = value
                .get("status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned();
            answer = value
                .get("answer")
                .map_or(String::new(), ToString::to_string);
        }
        output.push([
            format!("id:{id}"),
            format!("q:{identity}"),
            originals.remove(&id).unwrap_or_default(),
            status,
            answer,
            String::new(),
        ]);
    }
    Ok(output)
}

pub(crate) fn import(
    manifest: &Manifest,
    sheet: Vec<[String; REVIEW_COLUMNS.len()]>,
    options: AuditOptions,
) -> Result<Vec<GoldCase>, Error> {
    let mut labels = Vec::with_capacity(sheet.len());
    for [case, question, answer] in sheet {
        let case_id = case
            .strip_prefix("id:")
            .and_then(|id| serde_json::from_str::<RecordId>(id).ok())
            .ok_or_else(|| invalid("a review record ID is invalid"))?;
        let question_identity = question
            .strip_prefix("q:")
            .ok_or_else(|| invalid("a review question identity is invalid"))?
            .to_owned();
        let gold = parse_answer(manifest, &answer)?;
        labels.push(GoldCase {
            case_id,
            question_identity,
            gold,
            candidates: Vec::new(),
        });
    }
    admit_cases(manifest, [], labels.iter().cloned(), options)?;
    labels.retain(|label| label.gold.is_some());
    Ok(labels)
}

/// Answers from one `{"id": ..., "answer": ...}` JSON line per record.
///
/// # Errors
/// Refuses a malformed line.
pub(crate) fn answers(text: &str) -> Result<Vec<Answer>, Error> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line)
                .map_err(|_| invalid("each answer line needs an id and an answer"))
        })
        .collect()
}

fn parse_answer(manifest: &Manifest, text: &str) -> Result<Option<Gold>, Error> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let invalid_answer =
        || invalid("a reviewed answer does not match the question's answer format");
    let answer = match manifest.function {
        FunctionName::Decide | FunctionName::Filter => Gold::Boolean(
            text.trim()
                .to_ascii_lowercase()
                .parse()
                .map_err(|_| invalid_answer())?,
        ),
        FunctionName::Choose => {
            let literal = Gold::Choice(text.to_owned());
            if literal.validate(manifest).is_ok() {
                literal
            } else {
                Gold::Choice(serde_json::from_str(text).map_err(|_| invalid_answer())?)
            }
        }
        FunctionName::Find => serde_json::from_str(text).map_err(|_| invalid_answer())?,
        _ => return Err(invalid_answer()),
    };
    Ok(Some(answer))
}
