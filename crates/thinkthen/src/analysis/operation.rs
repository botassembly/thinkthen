//! The operations on saved runs, none of which calls a model: `run` saves the
//! rows an `ask` gave as a run; `audit` grades saved answers against reviewed
//! labels, or fits a threshold, compares wordings or fits side questions; and
//! `diff` compares two saved runs, such as two models' answers, or one run
//! with a new bar.
use super::{
    AuditOptions, BandTarget, GoldCase, Manifest, QuestionMapping, SavedRun, Split, ThresholdShape,
    decode_row, id_key, invalid,
};
use crate::{AnyRow, Error, Probability, Question, RecordId, Threshold};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use std::num::NonZeroUsize;

/// What a run saved through the general call names as its input: the
/// records exactly as the call was given them.
const CALL_RECORDS: &str = "call-record/v1";

/// What a `run` request holds: the question an `ask` asked and the rows it
/// gave, which together make the run that `--save-run` saves.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RunRequest {
    /// The question, as the `ask` request gave it.
    #[schemars(with = "Question")]
    question: Box<RawValue>,
    /// The meaning shared across wordings of the question, which labels are
    /// keyed by, as `--question-meaning` sets it; not blank. Absent, the
    /// question text.
    #[serde(default)]
    #[schemars(extend("pattern" = "\\S"))]
    question_meaning: Option<String>,
    /// Every row the `ask` gave, as it gave them, failed rows included. A row
    /// without an `id` gets its position, as `--save-run` gives a record.
    #[schemars(with = "Vec<Value>")]
    rows: Vec<Box<RawValue>>,
}

/// A saved run: its manifest, as `--save-run` writes it, and its rows as
/// saved, counting characters. `audit` takes both members as they are, and
/// a wording candidate and each side of a `diff` are one.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub(crate) struct RunResult {
    /// The question, its name, backend, model and meaning, and every record ID.
    manifest: Manifest,
    /// Each row in its saved form, with its ID.
    rows: Vec<AnyRow>,
}

impl RunRequest {
    /// The saved run of these rows.
    ///
    /// # Errors
    /// Refuses no rows, more rows than an audit joins, duplicate IDs, and rows
    /// that answer another question, or come from another backend or model.
    pub(crate) fn run(self) -> Result<Value, Error> {
        if self.rows.len() > AuditOptions::default().max_cases.get() {
            return Err(invalid("the saved run exceeds the audit case limit"));
        }
        let question = Question::from_json(self.question.get())?;
        let rows = self
            .rows
            .iter()
            .map(|row| saved_row_of_call(row.get()))
            .collect::<Result<Vec<_>, _>>()?;
        let first = rows
            .first()
            .ok_or_else(|| invalid("a saved run needs at least one row"))?;
        let mut seen = std::collections::BTreeSet::new();
        let mut expected_cases = Vec::with_capacity(rows.len());
        for id in rows.iter().filter_map(AnyRow::id) {
            if !seen.insert(id_key(id)?) {
                return Err(invalid("a saved run requires unique record IDs"));
            }
            expected_cases.push(id.clone());
        }
        let manifest = Manifest::of_run(
            question,
            first.source(),
            self.question_meaning,
            CALL_RECORDS.to_owned(),
            expected_cases,
        )?;
        if manifest.question_identity
            != crate::contract_driver::identity(&manifest.question, manifest.name.as_deref())?
        {
            return Err(invalid("the rows answer a different question"));
        }
        for row in &rows {
            manifest.check_row(row)?;
        }
        encode(&RunResult { manifest, rows })
    }
}

/// One row as a general call gave it, in its saved form, with its position
/// as its ID when it has none.
fn saved_row_of_call(row: &str) -> Result<AnyRow, Error> {
    let mut members =
        crate::operation::saved_members(row).ok_or_else(|| invalid(super::admission::NOT_A_ROW))?;
    if members.get("id").is_none_or(|id| id.get() == "null")
        && let Some(position) = members.get("position").cloned()
    {
        members.insert("id".to_owned(), position);
    }
    let json = serde_json::to_string(&members).map_err(|_| invalid("saved row encoding failed"))?;
    decode_row(&json)
}

/// What a `diff` request holds: the saved run to compare, and either another
/// saved run of the same records, such as another model's, or a new bar.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DiffRequest {
    /// The saved run to compare from, as `run` gives it.
    pub(crate) left: Candidate,
    /// The saved run to compare with, such as another model's or another
    /// wording's answers to the same records. Give this or `threshold`.
    #[serde(default)]
    pub(crate) right: Option<Candidate>,
    /// A new cut or band for a decide or filter run, compared on the left
    /// run's saved probabilities, with no model call. Give this or `right`.
    #[serde(default)]
    pub(crate) threshold: Option<Threshold>,
    /// Reviewed labels, joined by record ID and question meaning. Without
    /// them the change in correctness is unavailable.
    #[serde(default)]
    pub(crate) key: Option<Vec<GoldCase>>,
    /// One-to-one pairs of left and right question identities, needed beside
    /// `right` when the two runs asked different questions.
    #[serde(default)]
    pub(crate) question_map: Vec<QuestionMapping>,
}

impl DiffRequest {
    /// Compare the runs, or the run with the new bar, and return the report.
    ///
    /// # Errors
    /// Refuses a request with both or neither of `right` and `threshold`, a
    /// `question_map` without `right`, and runs the comparison cannot join.
    pub(crate) fn run(self) -> Result<Value, Error> {
        let options = AuditOptions::default();
        let left = self.left.saved()?;
        let report = match (self.right, self.threshold) {
            (Some(right), None) => {
                super::compare(left, right.saved()?, self.key, &self.question_map, options)?
            }
            (None, Some(threshold)) if self.question_map.is_empty() => {
                super::compare_threshold(left, threshold, self.key, options)?
            }
            _ => {
                return Err(invalid(
                    "diff compares with either right or threshold, and takes question_map only with right",
                ));
            }
        };
        encode(&report)
    }
}

/// What an `audit` request holds. `thinkthen audit` builds the same request
/// from its files.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AuditRequest {
    /// The saved run's question, backend, model and expected cases.
    pub(crate) manifest: Manifest,
    /// The saved rows, each as the run wrote it.
    #[schemars(with = "Vec<Value>")]
    pub(crate) rows: Vec<Box<RawValue>>,
    /// Reviewed labels, joined by record ID and question meaning.
    pub(crate) key: Vec<GoldCase>,
    /// Equal-width probability bins when grading; 10 by default.
    #[serde(default = "default_bins")]
    pub(crate) bins: NonZeroUsize,
    /// Permit fitting a moving model alias, such as a model ending in `latest`.
    #[serde(default)]
    pub(crate) allow_alias: bool,
    /// What to fit; without it the saved answers are graded.
    #[serde(default)]
    pub(crate) fit: Option<Fit>,
    /// The held-out record IDs of a fit. Otherwise a fifth of the groups are held out.
    #[serde(default)]
    pub(crate) holdout: Option<Vec<RecordId>>,
    /// The seed of a fit's split and paired interval; 0 by default.
    #[serde(default)]
    pub(crate) seed: Option<u64>,
    /// A JSON Pointer to a group field in each saved row; a fit keeps each
    /// group in one part.
    #[serde(default)]
    pub(crate) group_by: Option<String>,
}

fn default_bins() -> NonZeroUsize {
    AuditOptions::default().bins
}

/// What an audit fits on its training part and scores on its held-out part.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Fit {
    /// One cut for yes versus no, or accept versus reject for choose.
    Threshold,
    /// A low/high decide band whose answered training cases are wrong at
    /// most `max_error` of the time.
    BandMaxError {
        /// The largest wrong share among answered training cases, from 0 to 1.
        max_error: f64,
    },
    /// A low/high decide band that answers at least `min_coverage` of the
    /// reviewed training cases.
    BandMinCoverage {
        /// The smallest answered share of reviewed training cases, from 0 to 1.
        min_coverage: f64,
    },
    /// Candidate wordings compared with the current run, in order.
    Wordings {
        /// Each candidate wording's saved run.
        candidates: Vec<Candidate>,
    },
    /// A combined rule for the named main decide question of saved annotate rows.
    SideQuestions {
        /// The main question's name in the annotate form.
        main: String,
        /// Optional maximum wrong share among answered check cases to fit a `[low, high)` band.
        #[serde(default)]
        max_error: Option<f64>,
        /// Optional minimum answered share of reviewed check cases to fit a `[low, high)` band.
        #[serde(default)]
        min_coverage: Option<f64>,
        /// Optional fail-closed safety OR-gates attached to the fitted rule.
        #[serde(default)]
        hard_stops: Vec<super::HardStop>,
    },
}

/// One saved run, as `run` gives it: a candidate wording's, or one side of a `diff`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Candidate {
    /// The run's manifest.
    pub(crate) manifest: Manifest,
    /// The run's saved rows, each as the run wrote it.
    #[schemars(with = "Vec<Value>")]
    pub(crate) rows: Vec<Box<RawValue>>,
}

impl Candidate {
    /// The run with its rows admitted.
    fn saved(self) -> Result<SavedRun, Error> {
        Ok(SavedRun {
            rows: decode(&self.rows)?,
            manifest: self.manifest,
        })
    }
}

impl AuditRequest {
    /// Grade the saved answers or make the fit the request names, and return
    /// its one report: an [`super::AuditReport`], [`super::ThresholdReport`],
    /// [`super::WordingReport`] or [`super::SideReport`].
    ///
    /// # Errors
    /// Refuses rows, labels or runs the audit cannot join, a band target
    /// outside 0 to 1, and fit settings without a fit.
    pub(crate) fn run(self) -> Result<Value, Error> {
        let options = AuditOptions {
            allow_alias: self.allow_alias,
            bins: self.bins,
            ..AuditOptions::default()
        };
        let rows = decode(&self.rows)?;
        let Some(fit) = self.fit else {
            if self.holdout.is_some() || self.seed.is_some() || self.group_by.is_some() {
                return Err(invalid("holdout, seed and group_by apply only to a fit"));
            }
            return encode(&super::audit(&self.manifest, rows, self.key, options)?);
        };
        let split = Split {
            groups: self
                .group_by
                .as_deref()
                .map(|pointer| groups(&rows, &self.rows, pointer))
                .transpose()?,
            held_out: self.holdout,
            seed: self.seed.unwrap_or_default(),
            ..Split::default()
        };
        let band = |limit: f64, target: fn(Probability) -> BandTarget| {
            Probability::new(limit)
                .map(|limit| ThresholdShape::Band(target(limit)))
                .ok_or_else(|| invalid("a band target must be a number from 0 to 1"))
        };
        let shape = match fit {
            Fit::Threshold => ThresholdShape::Cut,
            Fit::BandMaxError { max_error } => band(max_error, BandTarget::MaxError)?,
            Fit::BandMinCoverage { min_coverage } => band(min_coverage, BandTarget::MinCoverage)?,
            Fit::Wordings { candidates } => {
                let alternatives = candidates.into_iter().map(Candidate::saved);
                let current = SavedRun {
                    manifest: self.manifest,
                    rows,
                };
                return encode(&super::compare_wordings(
                    current,
                    alternatives,
                    self.key,
                    &split,
                    options,
                )?);
            }
            Fit::SideQuestions {
                main,
                max_error,
                min_coverage,
                hard_stops,
            } => {
                let target = match (max_error, min_coverage) {
                    (Some(limit), None) => Some(BandTarget::MaxError(
                        Probability::new(limit)
                            .ok_or_else(|| invalid("a band target must be a number from 0 to 1"))?,
                    )),
                    (None, Some(limit)) => Some(BandTarget::MinCoverage(
                        Probability::new(limit)
                            .ok_or_else(|| invalid("a band target must be a number from 0 to 1"))?,
                    )),
                    (None, None) => None,
                    (Some(_), Some(_)) => {
                        return Err(invalid(
                            "specify either max_error or min_coverage for side-question band fitting, not both",
                        ));
                    }
                };
                let run = SavedRun {
                    manifest: self.manifest,
                    rows,
                };
                return encode(&super::fit_side_questions(
                    run, self.key, &main, &split, options, target, hard_stops,
                )?);
            }
        };
        encode(&super::fit_threshold(
            &self.manifest,
            rows,
            self.key,
            &split,
            shape,
            options,
        )?)
    }
}

/// One saved row as its line holds it, for an audit request.
///
/// # Errors
/// Refuses a line that is not one JSON value.
#[cfg(feature = "command")]
pub(crate) fn saved_row(line: &str) -> Result<Box<RawValue>, Error> {
    RawValue::from_string(line.to_owned()).map_err(|_| invalid(super::admission::NOT_A_ROW))
}

/// Saved rows, admitted as the current typed row contract.
fn decode(rows: &[Box<RawValue>]) -> Result<Vec<AnyRow>, Error> {
    rows.iter().map(|row| decode_row(row.get())).collect()
}

/// Each saved row's group value at `pointer`, by record ID.
fn groups(
    rows: &[AnyRow],
    saved: &[Box<RawValue>],
    pointer: &str,
) -> Result<Vec<(RecordId, Value)>, Error> {
    let mut groups = Vec::new();
    for (row, saved) in rows.iter().zip(saved) {
        let value: Value =
            serde_json::from_str(saved.get()).map_err(|_| invalid("invalid saved group field"))?;
        if let (Some(id), Some(group)) = (row.id(), value.pointer(pointer)) {
            groups.push((id.clone(), group.clone()));
        }
    }
    Ok(groups)
}

fn encode(report: &impl serde::Serialize) -> Result<Value, Error> {
    serde_json::to_value(report)
        .map_err(|_| crate::core::local("the analysis report could not be encoded"))
}
