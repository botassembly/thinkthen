//! Fit side questions on training cases, select on check cases and score once.
use super::fit::{BandTarget, bar_correct, fit_bar, scores};
use super::paired::paired;
use super::side_rule::{
    FeatureForm, HardStop, RULE_VERSION, linear, probabilities, probability, saved_form, sigmoid,
    validate_hard_stops,
};
use super::split::Groups;
use super::{
    AuditInput, AuditOptions, Cases, Gold, GoldCase, PairedGain, SavedRun, Scores, SideRule, Split,
    ThresholdShape, admit_cases_for, check_fit_model, invalid, reviewed_ids,
};
use crate::results::Outcome;
use crate::{AnnotatableQuestion, Error, Probability, Question, Threshold};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

const FEATURE_FORM: FeatureForm = FeatureForm::LogOdds;
const DEFAULT_NEGLIGIBLE_CUTOFF: f64 = 0.05;

/// Held-out comparison of a combined rule and the main question by itself.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub(crate) struct SideReport {
    /// Number of reviewed training cases.
    pub(crate) training_cases: usize,
    /// Number of training cases with every fitted probability.
    pub(crate) complete_training_cases: usize,
    /// Number of reviewed cases used to choose the L2 strength.
    pub(crate) check_cases: usize,
    /// Number of reviewed cases in the final paired evaluation.
    pub(crate) held_out_cases: usize,
    /// Main-only threshold fitted on the training part.
    pub(crate) main_threshold: Threshold,
    /// Held-out scores for the main question at its fitted bar.
    pub(crate) main: Scores,
    /// Held-out scores using the combined probabilities.
    pub(crate) combined: Scores,
    /// Paired gain over the fitted main question.
    pub(crate) paired_gain: PairedGain,
    /// Whether the combined rule clearly improved held-out balanced accuracy.
    pub(crate) recommendation: &'static str,
    /// Standardized weights before unscaling by feature deviation.
    pub(crate) standardized_weights: BTreeMap<String, f64>,
    /// Raw weights applied to log-odds features.
    pub(crate) raw_weights: BTreeMap<String, f64>,
    /// Questions whose standardized weight is below the cutoff (excluding hard-stop questions).
    pub(crate) negligible_weight: Vec<String>,
    /// The largest standardized weight, in either direction, counted as negligible.
    pub(crate) negligible_cutoff: f64,
    /// Rule with the selected strength and the weight of each question.
    pub(crate) rule: SideRule,
}

/// Which part of a side-question experiment a score is judged on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SidePart {
    /// The check part, scored on every run while the questions are revised.
    Check,
    /// The held-out part, scored once.
    HeldOut,
}

/// Scores on one named part of a side-question experiment.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub(crate) struct SideScore {
    /// Number of reviewed training cases.
    pub(crate) training_cases: usize,
    /// Number of training cases with every fitted probability.
    pub(crate) complete_training_cases: usize,
    /// The part every score and the recommendation below were judged on.
    pub(crate) scored_part: &'static str,
    /// Number of reviewed cases scored in that part.
    pub(crate) scored_cases: usize,
    /// Main-only threshold fitted on the training part.
    pub(crate) main_threshold: Threshold,
    /// Scores for the main question at its fitted bar.
    pub(crate) main: Scores,
    /// Scores using the combined probabilities.
    pub(crate) combined: Scores,
    /// Paired gain over the fitted main question.
    pub(crate) paired_gain: PairedGain,
    /// Whether the combined rule clearly improved balanced accuracy.
    pub(crate) recommendation: &'static str,
    /// Standardized weights before unscaling by feature deviation.
    pub(crate) standardized_weights: BTreeMap<String, f64>,
    /// Raw weights applied to log-odds features.
    pub(crate) raw_weights: BTreeMap<String, f64>,
    /// Questions whose standardized weight is below the cutoff, which add cost and little signal.
    pub(crate) negligible_weight: Vec<String>,
    /// The largest standardized weight, in either direction, counted as negligible.
    pub(crate) negligible_cutoff: f64,
    /// Check-part records the combined rule gets wrong, with their answers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) wrong: Option<Vec<SideMiss>>,
    /// Rule with the selected strength and the weight of each question.
    pub(crate) rule: SideRule,
}

/// One scored record the combined rule gets wrong.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub(crate) struct SideMiss {
    /// The record ID.
    pub(crate) id: crate::RecordId,
    /// The reviewed answer.
    pub(crate) gold: bool,
    /// The combined rule's yes probability, when every question was answered.
    pub(crate) probability: Option<f64>,
    /// Whether the main question alone, at its fitted bar, was right.
    pub(crate) main_correct: bool,
    /// Each question's yes probability, as `rows.jsonl` holds it under `answer`.
    pub(crate) answers: BTreeMap<String, MissAnswer>,
}

/// One question's answer in a [`SideMiss`], in the saved rows' shape.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub(crate) struct MissAnswer {
    /// The question's yes probability.
    pub(crate) probability: Probability,
}

/// Reviewed case keys in each part of a side-question experiment.
#[derive(Debug)]
pub(crate) struct Parts {
    pub(crate) training: Vec<Vec<String>>,
    pub(crate) check: Vec<Vec<String>>,
    pub(crate) held_out: Vec<Vec<String>>,
}

/// Assign reviewed cases to training, check and held-out parts, as side-question fitting does.
pub(crate) fn parts(
    manifest: &super::Manifest,
    gold: Vec<GoldCase>,
    split: &Split,
    options: AuditOptions,
) -> Result<Parts, Error> {
    let input = if manifest.function == crate::FunctionName::Annotate {
        AuditInput::Annotate
    } else {
        AuditInput::Ordinary
    };
    let cases = admit_cases_for(manifest, [], gold, options, input)?;
    partition(&cases, split)
}

pub(super) fn partition(cases: &Cases, split: &Split) -> Result<Parts, Error> {
    fn owned(groups: Groups<'_>) -> Vec<Vec<String>> {
        groups
            .into_iter()
            .map(|group| group.into_iter().map(str::to_owned).collect())
            .collect()
    }
    let (mut training, held) = split.partition(reviewed_ids(cases))?;
    let check = training.split_off(training.len() - training.len().div_ceil(4));
    if training.is_empty() {
        return Err(invalid(
            "side-question fitting needs separate training and check groups",
        ));
    }
    Ok(Parts {
        training: owned(training),
        check: owned(check),
        held_out: owned(held),
    })
}

struct Fitted {
    names: Vec<String>,
    cases: Cases,
    held_out: Vec<Vec<String>>,
    training_cases: usize,
    complete_training_cases: usize,
    check: Vec<Vec<Observation>>,
    main_threshold: Threshold,
    standardized_weights: BTreeMap<String, f64>,
    raw_weights: BTreeMap<String, f64>,
    rule: SideRule,
}

fn fit(
    run: SavedRun,
    gold: Vec<GoldCase>,
    main: &str,
    split: &Split,
    options: AuditOptions,
    band: Option<BandTarget>,
    hard_stops: Vec<HardStop>,
) -> Result<Fitted, Error> {
    check_fit_model(&run.manifest, options)?;
    let Question::Annotate(question) = &run.manifest.question else {
        return Err(invalid("side-question fitting requires an annotate run"));
    };
    let names = question
        .questions()
        .iter()
        .filter(|(_, question)| matches!(question, AnnotatableQuestion::Decide(_)))
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    if !names.iter().any(|name| name == main) || names.len() < 2 {
        return Err(invalid(
            "the form needs a named main decide question and at least one side decide question",
        ));
    }
    let decide_names: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    validate_hard_stops(&hard_stops, &decide_names)?;
    let cases = admit_cases_for(&run.manifest, run.rows, gold, options, AuditInput::Annotate)?;
    let parts = partition(&cases, split)?;
    let training = observations(&cases, &parts.training, main, &names)?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let check = observations(&cases, &parts.check, main, &names)?;
    let baseline = training
        .iter()
        .map(|case| (case.main, case.gold))
        .collect::<Vec<_>>();
    let main_threshold = fit_bar(&baseline, ThresholdShape::Cut)?;
    let complete = training
        .iter()
        .filter_map(|case| case.values.as_deref().map(|values| (values, case.gold)))
        .collect::<Vec<_>>();
    let model = select(&complete, check.iter().flatten(), names.len())?;
    // Fit optional [low, high) band strictly on held-out `check` predictions, never `train`.
    let threshold = match band {
        Some(target) => {
            let check_predictions = check
                .iter()
                .flatten()
                .map(|case| (model.probability_typed(case), case.gold))
                .collect::<Vec<_>>();
            Some(fit_bar(&check_predictions, ThresholdShape::Band(target))?)
        }
        None => None,
    };
    let standardized_weights: BTreeMap<String, f64> = names
        .iter()
        .cloned()
        .zip(model.standardized_weights.iter().copied())
        .collect();
    let raw_weights: BTreeMap<String, f64> = names
        .iter()
        .cloned()
        .zip(model.weights.iter().copied())
        .collect();
    let service_identity = run.manifest.effective_service_identity();
    let rule = SideRule {
        version: RULE_VERSION,
        question_identity: run.manifest.question_identity,
        backend: run.manifest.backend,
        model: run.manifest.model,
        service_identity: Some(service_identity),
        main_question: main.into(),
        feature_form: FEATURE_FORM,
        strength: model.strength,
        intercept: model.intercept,
        weights: raw_weights.clone(),
        threshold,
        hard_stops,
        question: Some(run.manifest.question),
        name: run.manifest.name,
    };
    Ok(Fitted {
        training_cases: training.len(),
        complete_training_cases: complete.len(),
        names,
        cases,
        held_out: parts.held_out,
        check,
        main_threshold,
        standardized_weights,
        raw_weights,
        rule,
    })
}

fn negligible_questions(
    standardized_weights: &BTreeMap<String, f64>,
    hard_stops: &[HardStop],
    cutoff: f64,
) -> Vec<String> {
    let protected: BTreeSet<&str> = hard_stops
        .iter()
        .map(|stop| stop.question.as_str())
        .collect();
    standardized_weights
        .iter()
        .filter(|(name, weight)| !protected.contains(name.as_str()) && weight.abs() < cutoff)
        .map(|(name, _)| name.clone())
        .collect()
}

struct Compared {
    cases: usize,
    main: Scores,
    combined: Scores,
    paired_gain: PairedGain,
}

fn rule_outcome(fitted: &Fitted, case: &Observation) -> Result<(bool, Option<f64>), Error> {
    let form = fitted
        .cases
        .get(&case.id)
        .and_then(|(row, _)| row.as_ref())
        .map(saved_form)
        .transpose()?
        .flatten();
    let evaluated = fitted.rule.evaluate(form)?;
    let correct = matches!(
        evaluated.outcome,
        Outcome::Answered { answer, .. } if answer == case.gold
    );
    let prob = evaluated
        .rule
        .and_then(|meta| meta.combined_probability())
        .map(Probability::get);
    Ok((correct, prob))
}

fn compare(fitted: &Fitted, groups: &[Vec<Observation>], seed: u64) -> Result<Compared, Error> {
    let pairs = groups
        .iter()
        .map(|group| {
            group
                .iter()
                .map(|case| {
                    let (combined_correct, _) = rule_outcome(fitted, case)?;
                    Ok((
                        case.gold,
                        bar_correct(case.main, case.gold, fitted.main_threshold),
                        combined_correct,
                    ))
                })
                .collect::<Result<Vec<_>, Error>>()
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let arm = |pick: fn(&(bool, bool, bool)) -> bool| {
        scores(pairs.iter().flatten().map(|pair| (pair.0, pick(pair))))
    };
    Ok(Compared {
        cases: pairs.iter().map(Vec::len).sum(),
        main: arm(|pair| pair.1),
        combined: arm(|pair| pair.2),
        paired_gain: paired(pairs, seed),
    })
}

pub(super) fn recommendation(gain: PairedGain, split: &Split) -> &'static str {
    gain.recommend(
        split.min_groups,
        "use_side_questions",
        "drop_side_questions",
    )
}

/// Fit a binary logistic rule from saved annotate rows and reviewed main answers.
///
/// # Errors
/// Refuses incompatible forms and keys and splits without enough usable data.
pub(crate) fn fit_side_questions(
    run: SavedRun,
    gold: Vec<GoldCase>,
    main: &str,
    split: &Split,
    options: AuditOptions,
    band: Option<BandTarget>,
    hard_stops: Vec<HardStop>,
) -> Result<SideReport, Error> {
    let fitted = fit(run, gold, main, split, options, band, hard_stops)?;
    let held = observations(&fitted.cases, &fitted.held_out, main, &fitted.names)?;
    let held = compare(&fitted, &held, split.seed)?;
    let negligible_weight = negligible_questions(
        &fitted.standardized_weights,
        &fitted.rule.hard_stops,
        DEFAULT_NEGLIGIBLE_CUTOFF,
    );
    Ok(SideReport {
        training_cases: fitted.training_cases,
        complete_training_cases: fitted.complete_training_cases,
        check_cases: fitted.check.iter().map(Vec::len).sum(),
        held_out_cases: held.cases,
        main_threshold: fitted.main_threshold,
        main: held.main,
        combined: held.combined,
        paired_gain: held.paired_gain,
        recommendation: recommendation(held.paired_gain, split),
        standardized_weights: fitted.standardized_weights,
        raw_weights: fitted.raw_weights,
        negligible_weight,
        negligible_cutoff: DEFAULT_NEGLIGIBLE_CUTOFF,
        rule: fitted.rule,
    })
}

/// A side-question rule fitted on the training part and chosen on the check
/// part, before any case of the part it will be scored on is looked at.
pub(crate) struct SideFit {
    fitted: Fitted,
    main: String,
}

/// Fit as [`fit_side_questions`] does, without scoring any part yet.
///
/// # Errors
/// Refuses incompatible forms and keys and splits without enough usable data.
pub(crate) fn fit_side_rule(
    run: SavedRun,
    gold: Vec<GoldCase>,
    main: &str,
    split: &Split,
    options: AuditOptions,
    hard_stops: Vec<HardStop>,
) -> Result<SideFit, Error> {
    Ok(SideFit {
        fitted: fit(run, gold, main, split, options, None, hard_stops)?,
        main: main.to_owned(),
    })
}

impl SideFit {
    /// The fitted rule.
    pub(crate) const fn rule(&self) -> &SideRule {
        &self.fitted.rule
    }

    /// Score one part. The check part can be scored on every revision; it
    /// lists the records the rule gets wrong.
    ///
    /// # Errors
    /// Refuses a scored case whose answers cannot be read.
    pub(crate) fn score(
        self,
        split: &Split,
        part: SidePart,
        negligible: f64,
    ) -> Result<SideScore, Error> {
        let Self { fitted, main } = self;
        let held;
        let (scored_part, groups) = match part {
            SidePart::Check => ("check", &fitted.check),
            SidePart::HeldOut => {
                held = observations(&fitted.cases, &fitted.held_out, &main, &fitted.names)?;
                ("held_out", &held)
            }
        };
        let scored = compare(&fitted, groups, split.seed)?;
        let wrong = (part == SidePart::Check)
            .then(|| {
                let mut misses = Vec::new();
                for case in groups.iter().flatten() {
                    let (correct, prob) = rule_outcome(&fitted, case)?;
                    if !correct {
                        misses.push(fitted.miss(case, prob)?);
                    }
                }
                Ok::<_, Error>(misses)
            })
            .transpose()?;
        let negligible_weight = negligible_questions(
            &fitted.standardized_weights,
            &fitted.rule.hard_stops,
            negligible,
        );
        Ok(SideScore {
            training_cases: fitted.training_cases,
            complete_training_cases: fitted.complete_training_cases,
            scored_part,
            scored_cases: scored.cases,
            main_threshold: fitted.main_threshold,
            main: scored.main,
            combined: scored.combined,
            paired_gain: scored.paired_gain,
            recommendation: recommendation(scored.paired_gain, split),
            standardized_weights: fitted.standardized_weights,
            raw_weights: fitted.raw_weights,
            negligible_weight,
            negligible_cutoff: negligible,
            wrong,
            rule: fitted.rule,
        })
    }
}

impl Fitted {
    fn miss(&self, case: &Observation, probability: Option<f64>) -> Result<SideMiss, Error> {
        let id = serde_json::from_str(&case.id)
            .map_err(|_| invalid("the case identity could not be read"))?;
        Ok(SideMiss {
            id,
            gold: case.gold,
            probability,
            main_correct: bar_correct(case.main, case.gold, self.main_threshold),
            answers: case
                .answers
                .iter()
                .map(|(name, &probability)| (name.clone(), MissAnswer { probability }))
                .collect(),
        })
    }
}

struct Observation {
    id: String,
    gold: bool,
    answers: BTreeMap<String, Probability>,
    main: Option<Probability>,
    values: Option<Vec<Probability>>,
}

fn observations(
    cases: &Cases,
    groups: &[Vec<String>],
    main: &str,
    names: &[String],
) -> Result<Vec<Vec<Observation>>, Error> {
    groups
        .iter()
        .map(|group| {
            group
                .iter()
                .map(|id| {
                    let Some((row, Some(Gold::Boolean(gold)))) = cases.get(id) else {
                        return Err(invalid(
                            "side-question fitting requires reviewed yes/no answers",
                        ));
                    };
                    let form = row.as_ref().map(saved_form).transpose()?.flatten();
                    let mut answers = BTreeMap::new();
                    for name in names {
                        if let Some(p) = probability(form, name)? {
                            answers.insert(name.clone(), p);
                        }
                    }
                    Ok(Observation {
                        id: id.clone(),
                        gold: *gold,
                        answers,
                        main: probability(form, main)?,
                        values: probabilities(form, names.iter().map(String::as_str))?,
                    })
                })
                .collect()
        })
        .collect()
}

struct Logistic {
    strength: f64,
    intercept: f64,
    standardized_weights: Vec<f64>,
    weights: Vec<f64>,
}

impl Logistic {
    fn score(&self, case: &Observation) -> Option<f64> {
        case.values.as_ref().map(|values| {
            linear(
                self.intercept,
                self.weights.iter().copied(),
                values.iter().map(|&p| FEATURE_FORM.value(p)),
            )
        })
    }

    fn probability_typed(&self, case: &Observation) -> Option<Probability> {
        self.score(case)
            .and_then(|score| Probability::new(sigmoid(score)))
    }

    fn correct(&self, case: &Observation) -> bool {
        self.probability_typed(case)
            .is_some_and(|p| (p >= Probability::HALF) == case.gold)
    }

    // Fold training centering and scaling into the saved log-odds coefficients,
    // preserving standardized weights before dividing by deviation.
    fn unscale(mut self, scales: &[(f64, f64)]) -> Self {
        self.standardized_weights.clone_from(&self.weights);
        for (weight, &(mean, deviation)) in self.weights.iter_mut().zip(scales) {
            *weight /= deviation;
            self.intercept -= *weight * mean;
        }
        self
    }
}

fn select<'a>(
    training: &[(&[Probability], bool)],
    check: impl Iterator<Item = &'a Observation> + Clone,
    dimensions: usize,
) -> Result<Logistic, Error> {
    let positives = training.iter().filter(|(_, gold)| *gold).count();
    if positives == 0
        || positives == training.len()
        || !check.clone().any(|case| case.values.is_some())
    {
        return Err(invalid(
            "side-question fitting needs complete examples of both classes in training and a complete check case",
        ));
    }
    let negative = 0.5 / (training.len() - positives) as f64;
    let positive = 0.5 / positives as f64;
    let mut training = training
        .iter()
        .map(|&(values, gold)| {
            let features = values
                .iter()
                .map(|&p| FEATURE_FORM.value(p))
                .collect::<Vec<_>>();
            (features, gold, if gold { positive } else { negative })
        })
        .collect::<Vec<_>>();
    let scales = standardize(&mut training, dimensions);
    // A quarter of the weighted squared row norms bounds logistic loss curvature.
    // The additional 1 in each norm accounts for the intercept.
    let curvature = 0.25
        * training
            .iter()
            .map(|(values, _, weight)| {
                let norm = 1.0 + values.iter().map(|value| value * value).sum::<f64>();
                weight * norm
            })
            .sum::<f64>();
    let fit = |strength| {
        train(
            &training,
            dimensions,
            strength,
            1.0 / (curvature + strength),
        )
        .unscale(&scales)
    };
    let [strongest, remaining @ ..] = [1.0, 0.1, 0.01, 0.001];
    let quality = |model: &Logistic| {
        let scores = scores(check.clone().map(|case| (case.gold, model.correct(case))));
        (scores.balanced_accuracy, scores.accuracy)
    };
    let mut best = fit(strongest);
    let mut best_quality = quality(&best);
    for strength in remaining {
        let candidate = fit(strength);
        let candidate_quality = quality(&candidate);
        if candidate_quality > best_quality {
            best_quality = candidate_quality;
            best = candidate;
        }
    }
    Ok(best)
}

/// Center and scale each feature on the training cases, returning each
/// feature's mean and deviation.
pub(super) fn standardize<G>(
    cases: &mut [(Vec<f64>, G, f64)],
    dimensions: usize,
) -> Vec<(f64, f64)> {
    let mut scales = vec![(0.0, 0.0); dimensions];
    for (index, (values, _, _)) in cases.iter().enumerate() {
        for ((mean, squared_deviations), &value) in scales.iter_mut().zip(values) {
            let delta = value - *mean;
            *mean += delta / (index + 1) as f64;
            *squared_deviations += delta * (value - *mean);
        }
    }
    for (_, deviation) in &mut scales {
        *deviation = (*deviation / cases.len() as f64).sqrt();
        if *deviation == 0.0 {
            *deviation = 1.0;
        }
    }
    for (values, _, _) in cases {
        for (value, &(mean, deviation)) in values.iter_mut().zip(&scales) {
            *value = (*value - mean) / deviation;
        }
    }
    scales
}

type TrainingCase = (Vec<f64>, bool, f64);

fn train(cases: &[TrainingCase], dimensions: usize, strength: f64, step: f64) -> Logistic {
    let mut model = Logistic {
        strength,
        intercept: 0.0,
        standardized_weights: vec![0.0; dimensions],
        weights: vec![0.0; dimensions],
    };
    let mut gradients = vec![0.0; dimensions];
    for _ in 0..256 {
        let mut intercept_gradient = 0.0;
        for (gradient, weight) in gradients.iter_mut().zip(&model.weights) {
            *gradient = strength * weight;
        }
        for (values, gold, weight) in cases {
            let prediction = sigmoid(linear(
                model.intercept,
                model.weights.iter().copied(),
                values.iter().copied(),
            ));
            let error = (prediction - f64::from(u8::from(*gold))) * weight;
            intercept_gradient += error;
            for (gradient, value) in gradients.iter_mut().zip(values) {
                *gradient += error * value;
            }
        }
        model.intercept -= step * intercept_gradient;
        for (weight, gradient) in model.weights.iter_mut().zip(&gradients) {
            *weight -= step * gradient;
        }
        if intercept_gradient.abs() < 1e-7 && gradients.iter().all(|gradient| gradient.abs() < 1e-7)
        {
            break;
        }
    }
    model
}
