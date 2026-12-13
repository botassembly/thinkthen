//! Fit a decision rule on reviewed training cases and score it on held-out cases.
use super::PairedGain;
use super::paired::paired;
use super::{
    AuditOptions, Cases, Gold, GoldCase, Manifest, Split, admit_cases, check_fit_model, invalid,
};
use crate::core::Verdict;
use crate::{AnyRow, Error, Probability, Question, Threshold};
use serde::Serialize;
use std::collections::BTreeMap;

/// Accuracy over reviewed cases and the mean accuracy across reviewed classes.
#[derive(Debug, Clone, Copy, Serialize, schemars::JsonSchema)]
pub(crate) struct Scores {
    /// Fraction of reviewed cases scored correctly.
    pub(crate) accuracy: f64,
    /// Mean per-class accuracy over classes present in the reviewed part.
    pub(crate) balanced_accuracy: f64,
}

pub(super) fn scores<K: Ord>(cases: impl Iterator<Item = (K, bool)>) -> Scores {
    let mut by_class = BTreeMap::<_, (i64, usize)>::new();
    for (class, correct) in cases {
        let counts = by_class.entry(class).or_default();
        counts.0 += i64::from(correct);
        counts.1 += 1;
    }
    score_counts(by_class.into_values())
}

pub(super) fn score_counts(counts: impl Iterator<Item = (i64, usize)>) -> Scores {
    let (correct, total, recall_sum, classes) = counts.filter(|&(_, count)| count > 0).fold(
        (0, 0, 0.0, 0),
        |(correct, total, recall, classes), (n, count)| {
            (
                correct + n,
                total + count,
                recall + n as f64 / count as f64,
                classes + 1,
            )
        },
    );
    Scores {
        accuracy: correct as f64 / total as f64,
        balanced_accuracy: recall_sum / f64::from(classes),
    }
}

/// Before-and-after scores on the same reviewed held-out cases.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub(crate) struct ThresholdReport<'a> {
    /// Model in the admitted saved run.
    pub(crate) model: &'a str,
    /// Question identity in the admitted saved run.
    pub(crate) question_identity: &'a str,
    /// Number of training cases used for fitting.
    pub(crate) training_cases: usize,
    /// Number of held-out cases used for both scores.
    pub(crate) held_out_cases: usize,
    /// Reviewed cases excluded because the saved choice winner is unavailable.
    pub(crate) excluded_cases: usize,
    /// Threshold used for new questions by default.
    pub(crate) default_threshold: Threshold,
    /// Threshold in the saved run's manifest.
    pub(crate) current_threshold: Threshold,
    /// Threshold selected on the training part.
    pub(crate) fitted_threshold: Threshold,
    /// Held-out scores at the saved threshold.
    pub(crate) current: Scores,
    /// Held-out scores at the default threshold.
    pub(crate) default: Scores,
    /// Held-out scores at the fitted threshold.
    pub(crate) fitted: Scores,
    /// Paired held-out gain over the current threshold.
    pub(crate) paired_gain: PairedGain,
    /// Whether the fitted threshold improved on the saved threshold.
    pub(crate) recommendation: &'static str,
}

/// The shape of the decision rule to fit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ThresholdShape {
    /// One cut for yes versus no, or accept versus reject for choose.
    Cut,
    /// Separate low and high cuts for a decide not-sure range.
    Band(BandTarget),
}

/// Training constraint for a decide band.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum BandTarget {
    /// Maximum fraction of answered cases that can be wrong.
    MaxError(Probability),
    /// Minimum fraction of reviewed cases that must be answered.
    MinCoverage(Probability),
}

/// Fit a cut, or optionally a decide band, against reviewed training answers.
///
/// # Errors
/// Refuses unsupported functions, incompatible runs and empty partitions.
pub(crate) fn fit_threshold<'a>(
    manifest: &'a Manifest,
    rows: Vec<AnyRow>,
    gold: Vec<GoldCase>,
    split: &Split,
    shape: ThresholdShape,
    options: AuditOptions,
) -> Result<ThresholdReport<'a>, Error> {
    check_fit_model(manifest, options)?;
    let current_threshold = match &manifest.question {
        Question::Decide(question) => question.inner.threshold,
        Question::Filter(question) if shape == ThresholdShape::Cut => question.inner.threshold,
        Question::Choose(question) if shape == ThresholdShape::Cut => question.inner.threshold,
        _ => {
            return Err(invalid(
                "fit a cut for decide, filter or choose, or a band for decide",
            ));
        }
    };
    let cases = admit_cases(manifest, rows, gold, options)?;
    let observations = observations(&cases);
    let (train, held) = split.partition(super::reviewed_ids(&cases))?;
    let part = |groups: super::split::Groups<'_>| {
        groups
            .into_iter()
            .map(|group| {
                group
                    .into_iter()
                    .filter_map(|id| observations.get(id).copied())
                    .collect::<Vec<_>>()
            })
            .filter(|group| !group.is_empty())
            .collect::<Vec<_>>()
    };
    let train = part(train).into_iter().flatten().collect::<Vec<_>>();
    let held_groups = part(held);
    let held = held_groups.iter().flatten().copied().collect::<Vec<_>>();
    if train.is_empty() || held.is_empty() {
        return Err(invalid(
            "each part needs reviewed cases with a recoverable choice winner",
        ));
    }
    let default_threshold = Threshold::default();
    let fitted_threshold = fit_bar(&train, shape)?;
    let current = evaluate_bar(&held, current_threshold);
    let fitted = evaluate_bar(&held, fitted_threshold);
    let paired_gain = paired(
        held_groups
            .into_iter()
            .map(|group| {
                group
                    .into_iter()
                    .map(|(p, gold)| {
                        (
                            gold,
                            bar_correct(p, gold, current_threshold),
                            bar_correct(p, gold, fitted_threshold),
                        )
                    })
                    .collect()
            })
            .collect(),
        split.seed,
    );
    Ok(ThresholdReport {
        model: &manifest.model,
        question_identity: &manifest.question_identity,
        training_cases: train.len(),
        held_out_cases: held.len(),
        excluded_cases: super::reviewed_ids(&cases).count() - train.len() - held.len(),
        default_threshold,
        current_threshold,
        fitted_threshold,
        current,
        default: evaluate_bar(&held, default_threshold),
        fitted,
        paired_gain,
        recommendation: paired_gain.recommend(split.min_groups, "use_fitted", "keep_current"),
    })
}

// A choice confidence cut predicts whether the saved winner is correct.
// The saved contract omits the winner on unsure rows.
fn observations(cases: &Cases) -> BTreeMap<&str, (Option<Probability>, bool)> {
    cases
        .iter()
        .filter_map(|(id, (row, gold))| {
            let observation = match (row.as_ref(), gold.as_ref()?) {
                (row, Gold::Boolean(gold)) => (row.and_then(AnyRow::probability), *gold),
                (Some(AnyRow::Choose(row)), Gold::Choice(gold)) => {
                    (row.probability(), row.answer().ok()? == gold)
                }
                _ => return None,
            };
            Some((id.as_str(), observation))
        })
        .collect()
}

pub(super) fn evaluate_bar(cases: &[(Option<Probability>, bool)], bar: Threshold) -> Scores {
    scores(
        cases
            .iter()
            .map(|&(p, gold)| (gold, bar_correct(p, gold, bar))),
    )
}

pub(super) fn bar_correct(p: Option<Probability>, gold: bool, bar: Threshold) -> bool {
    p.is_some_and(|p| bar.verdict(p) == if gold { Verdict::Yes } else { Verdict::No })
}

pub(super) fn fit_bar(
    cases: &[(Option<Probability>, bool)],
    shape: ThresholdShape,
) -> Result<Threshold, Error> {
    // Each cut stores correct and total answers below and at/above the cut.
    let mut cuts = (1..=100)
        .map(|step| (f64::from(step) / 100.0, [[0, 0]; 2]))
        .collect::<Vec<_>>();
    let positives = cases.iter().filter(|(_, label)| *label).count();
    let negatives = cases.len() - positives;
    for &(probability, label) in cases {
        if let Some(p) = probability {
            for (cut, [below, above]) in &mut cuts {
                let (counts, correct) = if p.get() < *cut {
                    (below, !label)
                } else {
                    (above, label)
                };
                let [right, total] = counts;
                *right += usize::from(correct);
                *total += 1;
            }
        }
    }
    let default = Probability::HALF.get();
    let mut best = None;
    for cut @ (low, [[no, below], _]) in &cuts {
        let highs = match shape {
            ThresholdShape::Cut => std::slice::from_ref(cut),
            ThresholdShape::Band(_) => cuts.as_slice(),
        };
        for (high, [_, [yes, above]]) in highs {
            let correct = *no + *yes;
            let distance = -((low - default).abs() + (high - default).abs());
            let quality = match shape {
                ThresholdShape::Cut => (
                    *no as f64 / negatives.max(1) as f64 + *yes as f64 / positives.max(1) as f64,
                    correct,
                    distance,
                ),
                ThresholdShape::Band(target) => {
                    let answered = *below + *above;
                    if low >= high || !target.accepts(answered, correct, cases.len()) {
                        continue;
                    }
                    match target {
                        BandTarget::MaxError(_) => (answered as f64, correct, distance),
                        BandTarget::MinCoverage(_) => {
                            (correct as f64 / answered.max(1) as f64, answered, distance)
                        }
                    }
                }
            };
            if best.is_none_or(|(previous, _, _)| quality > previous) {
                best = Some((quality, *low, *high));
            }
        }
    }
    let (_, low, high) = best.ok_or_else(|| invalid("no decide band meets the training target"))?;
    match shape {
        ThresholdShape::Cut => Threshold::cut(low),
        ThresholdShape::Band(_) => Threshold::band(low, high),
    }
}

impl BandTarget {
    fn accepts(self, answered: usize, correct: usize, total: usize) -> bool {
        match self {
            Self::MaxError(limit) => {
                answered > 0 && (answered - correct) as f64 / answered as f64 <= limit.get()
            }
            Self::MinCoverage(limit) => answered as f64 / total as f64 >= limit.get(),
        }
    }
}
