//! The `audit` operation: grade saved answers against reviewed labels, or fit
//! a threshold, compare wordings or fit side questions, with no model call.
use super::{
    AuditOptions, BandTarget, GoldCase, Manifest, SavedRun, Split, ThresholdShape, decode_row,
    invalid,
};
use crate::{AnyRow, Error, Probability, RecordId};
use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;
use std::num::NonZeroUsize;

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
    },
}

/// One candidate wording's saved run.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Candidate {
    /// The candidate run's manifest.
    pub(crate) manifest: Manifest,
    /// The candidate run's saved rows, each as the run wrote it.
    #[schemars(with = "Vec<Value>")]
    pub(crate) rows: Vec<Box<RawValue>>,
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
                let alternatives = candidates.into_iter().map(|candidate| -> Result<_, Error> {
                    Ok(SavedRun {
                        rows: decode(&candidate.rows)?,
                        manifest: candidate.manifest,
                    })
                });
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
            Fit::SideQuestions { main } => {
                let run = SavedRun {
                    manifest: self.manifest,
                    rows,
                };
                return encode(&super::fit_side_questions(
                    run, self.key, &main, &split, options,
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
