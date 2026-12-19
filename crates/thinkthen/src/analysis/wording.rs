//! Compare saved wordings on the same reviewed records.
use super::fit::scores;
use super::paired::paired;
use super::split::Groups;
use super::{
    AuditOptions, Cases, Gold, GoldCase, PairedGain, SavedRun, Scores, Split, admit_cases,
    check_fit_model, correctness, invalid, reviewed_ids,
};
use crate::{Error, Question, Threshold};
use serde::Serialize;
use std::collections::BTreeSet;

/// One wording's scores and its paired gain over the current wording.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub(crate) struct WordingScores {
    /// Full identity of the saved question.
    pub(crate) question_identity: String,
    /// The question text in the manifest.
    pub(crate) wording: String,
    /// Scores on reviewed held-out cases, when this wording was confirmed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) scores: Option<Scores>,
    /// Scores on the check part when comparing multiple candidates.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) check_scores: Option<Scores>,
    /// Paired gain over the current wording, absent for the current wording.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) paired_gain: Option<PairedGain>,
}

/// Held-out comparison of the current wording and one or more candidates.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub(crate) struct WordingReport {
    /// Model shared by the compared runs.
    pub(crate) model: String,
    /// Number of reviewed cases compared across all wordings.
    pub(crate) held_out_cases: usize,
    /// Current wording first, followed by candidates in supplied order.
    pub(crate) wordings: Vec<WordingScores>,
    /// Whether a candidate clearly beats the current wording.
    pub(crate) recommendation: &'static str,
    /// Zero-based index into `wordings`, with zero denoting the current wording.
    pub(crate) recommended_wording: usize,
}

const KEEP: &str = "keep_current";
const SWITCH: &str = "switch_wording";

/// Choose among alternate wordings on check cases and confirm once on held-out cases.
///
/// Supplying an alternative asserts that the same reviewed answer applies to both.
///
/// # Errors
/// Refuses incompatible runs, repeated wordings, invalid gold or an empty split.
pub(crate) fn compare_wordings(
    current: SavedRun,
    alternatives: impl IntoIterator<Item = Result<SavedRun, Error>>,
    gold: Vec<GoldCase>,
    split: &Split,
    options: AuditOptions,
) -> Result<WordingReport, Error> {
    check_fit_model(&current.manifest, options)?;
    let mut alternatives = alternatives.into_iter();
    let first = alternatives
        .next()
        .ok_or_else(|| invalid("wording comparison requires at least one candidate run"))?;
    let mut rest = alternatives.peekable();
    let multiple = rest.peek().is_some();
    let current_identity = current.manifest.label_identity()?;
    let settings = wording_settings(&current.manifest.question)?;
    let field = current.manifest.question.field_pointer().to_string();
    let current_cases = admit_cases(&current.manifest, current.rows, gold.clone(), options)?;
    let (check, held) = split.partition(reviewed_ids(&current_cases))?;
    let baseline = predictions(&current_cases, &held)?;
    let held_out_cases = held.iter().map(Vec::len).sum();
    let mut identities = BTreeSet::from([current.manifest.question_identity.clone()]);
    let check_score = |cases: &Cases| {
        multiple
            .then(|| predictions(cases, &check).map(|p| measure(&p)))
            .transpose()
    };
    let current_check = check_score(&current_cases)?;
    let mut wordings = vec![WordingScores {
        question_identity: current.manifest.question_identity.clone(),
        wording: settings.text.into(),
        scores: Some(measure(&baseline)),
        check_scores: current_check,
        paired_gain: None,
    }];
    let mut selected = None;
    let quality = |scores: Option<Scores>| scores.map(|s| (s.balanced_accuracy, s.accuracy));
    let mut best = quality(current_check);
    for alternative in std::iter::once(first).chain(rest) {
        let SavedRun { manifest, rows } = alternative?;
        check_fit_model(&manifest, options)?;
        let variant = wording_settings(&manifest.question)?;
        if current.manifest.function != manifest.function
            || current.manifest.backend != manifest.backend
            || current.manifest.model != manifest.model
            || current.manifest.input_representation != manifest.input_representation
            || field != manifest.question.field_pointer().to_string()
            || settings.threshold != variant.threshold
            || settings.labels != variant.labels
        {
            return Err(invalid(
                "wording runs must use the same function, model, input and decision settings",
            ));
        }
        if !identities.insert(manifest.question_identity.clone()) {
            return Err(invalid(
                "wording comparison requires distinct question identities",
            ));
        }
        let execution_keys = current.manifest.version == 1 && manifest.version == 1;
        if !execution_keys && manifest.label_identity()? != current_identity {
            return Err(invalid("wording runs must share the same question meaning"));
        }
        let labels = gold.iter().cloned().map(|mut label| {
            if execution_keys {
                label
                    .question_identity
                    .clone_from(&manifest.question_identity);
            }
            label
        });
        let cases = admit_cases(&manifest, rows, labels, options)?;
        if cases.keys().ne(current_cases.keys()) {
            return Err(invalid("wording runs must name the same expected case IDs"));
        }
        let check_scores = check_score(&cases)?;
        if !multiple || quality(check_scores) > best {
            best = quality(check_scores);
            selected = Some((wordings.len(), cases));
        }
        wordings.push(WordingScores {
            wording: variant.text.into(),
            question_identity: manifest.question_identity,
            scores: None,
            check_scores,
            paired_gain: None,
        });
    }
    let (mut recommendation, mut recommended_wording) = (KEEP, 0);
    if let Some((winner, cases)) = selected
        && let Some(wording) = wordings.get_mut(winner)
    {
        let predictions = predictions(&cases, &held)?;
        let gain = confirmation(&baseline, &predictions, split.seed);
        wording.scores = Some(measure(&predictions));
        wording.paired_gain = Some(gain);
        recommendation = gain.recommend(split.min_groups, SWITCH, KEEP);
        if recommendation == SWITCH {
            recommended_wording = winner;
        }
    }
    Ok(WordingReport {
        model: current.manifest.model,
        held_out_cases,
        wordings,
        recommendation,
        recommended_wording,
    })
}

struct Settings<'a> {
    text: &'a str,
    threshold: Threshold,
    labels: BTreeSet<&'a str>,
}

fn wording_settings(question: &Question) -> Result<Settings<'_>, Error> {
    let (text, threshold, labels) = match question {
        Question::Decide(question) => (
            &question.inner.text,
            question.inner.threshold,
            BTreeSet::new(),
        ),
        Question::Filter(question) => (
            &question.inner.text,
            question.inner.threshold,
            BTreeSet::new(),
        ),
        Question::Choose(question) => {
            let Some(options) = question.inner.static_options() else {
                return Err(invalid(
                    "wording comparison does not support choose with choices_field",
                ));
            };
            (
                &question.inner.text,
                question.inner.threshold,
                options.iter().map(|option| option.label()).collect(),
            )
        }
        _ => {
            return Err(invalid(
                "wording comparison supports decide, filter and choose",
            ));
        }
    };
    Ok(Settings {
        text,
        threshold,
        labels,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Class<'a> {
    Boolean(bool),
    Choice(&'a str),
}

type Predictions<'a> = Vec<Vec<(Class<'a>, bool)>>;

fn predictions<'a>(cases: &'a Cases, groups: &Groups<'_>) -> Result<Predictions<'a>, Error> {
    groups
        .iter()
        .map(|group| {
            group
                .iter()
                .map(|id| {
                    let (row, label) = cases
                        .get(*id)
                        .ok_or_else(|| invalid("reviewed case is missing"))?;
                    let class = match label {
                        Some(Gold::Boolean(label)) => Class::Boolean(*label),
                        Some(Gold::Choice(label)) => Class::Choice(label),
                        _ => {
                            return Err(invalid(
                                "wording comparison requires boolean or choice labels",
                            ));
                        }
                    };
                    let correct = match (row, label) {
                        (Some(row), Some(label)) => correctness(row, label)?.unwrap_or(false),
                        _ => false,
                    };
                    Ok((class, correct))
                })
                .collect()
        })
        .collect()
}

fn confirmation(baseline: &Predictions<'_>, candidate: &Predictions<'_>, seed: u64) -> PairedGain {
    paired(
        baseline
            .iter()
            .zip(candidate)
            .map(|(current, candidate)| {
                current
                    .iter()
                    .zip(candidate)
                    .map(|(&(class, before), &(_, after))| (class, before, after))
                    .collect()
            })
            .collect(),
        seed,
    )
}

fn measure(predictions: &Predictions<'_>) -> Scores {
    scores(predictions.iter().flatten().copied())
}
