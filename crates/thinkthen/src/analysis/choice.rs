//! Fit side questions for a main question that chooses among options: a
//! softmax rule on the log of each option's probability and each side
//! question's log odds, compared with the main question's own choice.
use super::choice_rule::{ChoiceRule, ChoiceWeights, best, features, softmax};
use super::fit::scores;
use super::paired::paired;
use super::side::{SidePart, partition, recommendation, standardize};
use super::side_rule::{RULE_VERSION, linear, saved_form};
use super::{
    AuditInput, AuditOptions, Cases, Gold, GoldCase, PairedGain, SavedRun, Scores, Split,
    admit_cases_for, check_fit_model, invalid,
};
use crate::{AnnotatableQuestion, Error, Question};
use serde::Serialize;
use std::collections::BTreeMap;

/// Scores on one part of a side-question experiment whose main question chooses.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub(crate) struct ChoiceScore {
    /// Number of reviewed training cases.
    training_cases: usize,
    /// Number of training cases with every fitted probability.
    complete_training_cases: usize,
    /// The part every score and the recommendation below were judged on.
    scored_part: &'static str,
    /// Number of reviewed cases scored in that part.
    scored_cases: usize,
    /// Scores for the main question's own choice: the option it rates highest.
    main: Scores,
    /// Scores for the rule's choice.
    combined: Scores,
    /// Paired gain over the main question's own choice.
    paired_gain: PairedGain,
    /// Whether the rule clearly improved balanced accuracy.
    recommendation: &'static str,
    /// Side questions whose weight for every option is below the cutoff,
    /// which add cost and little signal.
    negligible_weight: Vec<String>,
    /// The largest weight, in either direction, counted as negligible.
    negligible_cutoff: f64,
    /// Check-part records the rule gets wrong.
    #[serde(skip_serializing_if = "Option::is_none")]
    wrong: Option<Vec<ChoiceMiss>>,
    /// Rule with the selected strength and each option's weights.
    rule: ChoiceRule,
}

/// One scored record the rule gets wrong.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub(crate) struct ChoiceMiss {
    /// The record ID.
    id: crate::RecordId,
    /// The reviewed answer.
    gold: String,
    /// The rule's choice, when every question was answered.
    answer: Option<String>,
    /// The main question's own choice, when it was answered.
    main_answer: Option<String>,
}

struct Observation {
    id: String,
    gold: usize,
    values: Option<Vec<f64>>,
    plain: Option<usize>,
}

/// A choice rule fitted on the training part and chosen on the check part,
/// before any case of the part it will be scored on is looked at.
pub(crate) struct ChoiceFit {
    rule: ChoiceRule,
    standardized_side_weights: BTreeMap<String, Vec<f64>>,
    options: Vec<String>,
    sides: Vec<String>,
    cases: Cases,
    held_out: Vec<Vec<String>>,
    check: Vec<Vec<Observation>>,
    training_cases: usize,
    complete_training_cases: usize,
}

/// Fit a choice rule from saved annotate rows and reviewed choices.
///
/// # Errors
/// Refuses incompatible forms and labels and splits without enough usable data.
pub(crate) fn fit_choice_rule(
    run: SavedRun,
    gold: Vec<GoldCase>,
    main: &str,
    split: &Split,
    options: AuditOptions,
) -> Result<ChoiceFit, Error> {
    check_fit_model(&run.manifest, options)?;
    let Question::Annotate(form) = &run.manifest.question else {
        return Err(invalid("side-question fitting requires an annotate run"));
    };
    let Some(AnnotatableQuestion::Choose(question)) = form.questions().get(main) else {
        return Err(invalid("the form needs a named main choose question"));
    };
    let Some(static_choices) = question.inner.static_options() else {
        return Err(invalid("audit does not support choose with choices_field"));
    };
    let mut choices = static_choices
        .iter()
        .map(|option| option.label().to_owned())
        .collect::<Vec<_>>();
    choices.sort_unstable();
    let sides = form
        .questions()
        .iter()
        .filter(|(name, question)| {
            *name != main && matches!(question, AnnotatableQuestion::Decide(_))
        })
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    let cases = admit_cases_for(&run.manifest, run.rows, gold, options, AuditInput::Annotate)?;
    let parts = partition(&cases, split)?;
    let read = |groups| observations(&cases, groups, main, &choices, &sides);
    let training = read(&parts.training)?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let check = read(&parts.check)?;
    let service_identity = run.manifest.effective_service_identity();
    let template = ChoiceRule {
        version: RULE_VERSION,
        question_identity: run.manifest.question_identity,
        backend: run.manifest.backend,
        model: run.manifest.model,
        service_identity: Some(service_identity),
        main_question: main.to_owned(),
        strength: 0.0,
        choices: BTreeMap::new(),
        question: run.manifest.question,
        name: run.manifest.name,
    };
    let (rule, standardized_side_weights) = select(
        &training,
        check.iter().flatten(),
        template,
        &choices,
        &sides,
    )?;
    Ok(ChoiceFit {
        training_cases: training.len(),
        complete_training_cases: training.iter().filter(|case| case.values.is_some()).count(),
        rule,
        standardized_side_weights,
        options: choices,
        sides,
        held_out: parts.held_out,
        cases,
        check,
    })
}

fn observations(
    cases: &Cases,
    groups: &[Vec<String>],
    main: &str,
    options: &[String],
    sides: &[String],
) -> Result<Vec<Vec<Observation>>, Error> {
    groups
        .iter()
        .map(|group| {
            group
                .iter()
                .map(|id| {
                    let gold = match cases.get(id) {
                        Some((row, Some(Gold::Choice(gold)))) => options
                            .iter()
                            .position(|option| option == gold)
                            .map(|gold| (row, gold)),
                        _ => None,
                    };
                    let Some((row, gold)) = gold else {
                        return Err(invalid(
                            "side-question fitting requires reviewed answers among the main question's choices",
                        ));
                    };
                    let form = row.as_ref().map(saved_form).transpose()?.flatten();
                    let read = features(form, main, options, sides)?;
                    Ok(Observation {
                        id: id.clone(),
                        gold,
                        plain: read.as_ref().map(|(_, plain)| *plain),
                        values: read.map(|(values, _)| values),
                    })
                })
                .collect()
        })
        .collect()
}

fn chosen(rule: &ChoiceRule, case: &Observation) -> Option<usize> {
    case.values
        .as_deref()
        .map(|values| best(&rule.scores(values)))
}

fn correct(rule: &ChoiceRule, case: &Observation) -> bool {
    chosen(rule, case) == Some(case.gold)
}

/// A case's features, its reviewed option and its weight.
type TrainingCase = (Vec<f64>, usize, f64);

fn select<'a>(
    training: &[Observation],
    check: impl Iterator<Item = &'a Observation> + Clone,
    template: ChoiceRule,
    options: &[String],
    sides: &[String],
) -> Result<(ChoiceRule, BTreeMap<String, Vec<f64>>), Error> {
    let mut counts = vec![0_usize; options.len()];
    for case in training.iter().filter(|case| case.values.is_some()) {
        if let Some(count) = counts.get_mut(case.gold) {
            *count += 1;
        }
    }
    let present = counts.iter().filter(|&&count| count > 0).count();
    if present < 2 || !check.clone().any(|case| case.values.is_some()) {
        return Err(invalid(
            "side-question fitting needs complete examples of two or more choices in training and a complete check case",
        ));
    }
    // Each reviewed choice weighs the same in total, however often it occurs.
    let mut cases = training
        .iter()
        .filter_map(|case| {
            let values = case.values.clone()?;
            let count = counts.get(case.gold).copied().unwrap_or(1);
            Some((values, case.gold, 1.0 / (present * count) as f64))
        })
        .collect::<Vec<TrainingCase>>();
    let dimensions = options.len() + sides.len();
    let scales = standardize(&mut cases, dimensions);
    // Half the weighted squared row norms bounds softmax loss curvature.
    // The additional 1 in each norm accounts for the intercept.
    let curvature = 0.5
        * cases
            .iter()
            .map(|(values, _, weight)| {
                weight * (1.0 + values.iter().map(|value| value * value).sum::<f64>())
            })
            .sum::<f64>();
    let fit = |strength: f64| {
        let (intercepts, weights) = train(
            &cases,
            options.len(),
            strength,
            1.0 / (curvature + strength),
        );
        let mut rule = template.clone();
        rule.strength = strength;
        let mut standardized_sides: BTreeMap<String, Vec<f64>> = sides
            .iter()
            .map(|side| (side.clone(), Vec::with_capacity(options.len())))
            .collect();
        rule.choices = options
            .iter()
            .zip(intercepts.into_iter().zip(weights))
            .map(|(option, (mut intercept, mut weights))| {
                for (side, &std_weight) in sides.iter().zip(weights.iter().skip(options.len())) {
                    if let Some(list) = standardized_sides.get_mut(side) {
                        list.push(std_weight);
                    }
                }
                // Fold training centering and scaling into the saved weights.
                for (weight, &(mean, deviation)) in weights.iter_mut().zip(&scales) {
                    *weight /= deviation;
                    intercept -= *weight * mean;
                }
                let weights = ChoiceWeights {
                    intercept,
                    main: options
                        .iter()
                        .cloned()
                        .zip(weights.iter().copied())
                        .collect(),
                    side: sides
                        .iter()
                        .cloned()
                        .zip(weights.iter().skip(options.len()).copied())
                        .collect(),
                };
                (option.clone(), weights)
            })
            .collect();
        (rule, standardized_sides)
    };
    let quality = |rule: &ChoiceRule| {
        let scores = scores(check.clone().map(|case| (case.gold, correct(rule, case))));
        (scores.balanced_accuracy, scores.accuracy)
    };
    let [strongest, remaining @ ..] = [1.0, 0.1, 0.01, 0.001];
    let mut best_fit = fit(strongest);
    let mut best_quality = quality(&best_fit.0);
    for strength in remaining {
        let candidate = fit(strength);
        let candidate_quality = quality(&candidate.0);
        if candidate_quality > best_quality {
            best_quality = candidate_quality;
            best_fit = candidate;
        }
    }
    Ok(best_fit)
}

/// Gradient descent on class-weighted softmax loss with an L2 penalty of
/// `strength` on the weights, giving each option's intercept and weights.
fn train(
    cases: &[TrainingCase],
    classes: usize,
    strength: f64,
    step: f64,
) -> (Vec<f64>, Vec<Vec<f64>>) {
    let dimensions = cases.first().map_or(0, |(values, _, _)| values.len());
    let mut intercepts = vec![0.0; classes];
    let mut weights = vec![vec![0.0; dimensions]; classes];
    for _ in 0..512 {
        let mut intercept_gradients = vec![0.0; classes];
        let mut gradients = weights
            .iter()
            .map(|row| {
                row.iter()
                    .map(|weight| strength * weight)
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        for (values, gold, weight) in cases {
            let scores = intercepts
                .iter()
                .zip(&weights)
                .map(|(&intercept, row)| {
                    linear(intercept, row.iter().copied(), values.iter().copied())
                })
                .collect::<Vec<_>>();
            for (class, ((share, intercept_gradient), gradient)) in softmax(&scores)
                .into_iter()
                .zip(&mut intercept_gradients)
                .zip(&mut gradients)
                .enumerate()
            {
                let error = (share - f64::from(u8::from(class == *gold))) * weight;
                *intercept_gradient += error;
                for (gradient, value) in gradient.iter_mut().zip(values) {
                    *gradient += error * value;
                }
            }
        }
        for (intercept, gradient) in intercepts.iter_mut().zip(&intercept_gradients) {
            *intercept -= step * gradient;
        }
        for (row, gradient) in weights.iter_mut().zip(&gradients) {
            for (weight, gradient) in row.iter_mut().zip(gradient) {
                *weight -= step * gradient;
            }
        }
        if intercept_gradients
            .iter()
            .chain(gradients.iter().flatten())
            .all(|gradient| gradient.abs() < 1e-7)
        {
            break;
        }
    }
    (intercepts, weights)
}

struct Compared {
    cases: usize,
    main: Scores,
    combined: Scores,
    paired_gain: PairedGain,
}

fn compare(rule: &ChoiceRule, groups: &[Vec<Observation>], seed: u64) -> Compared {
    let pairs = groups
        .iter()
        .map(|group| {
            group
                .iter()
                .map(|case| {
                    (
                        case.gold,
                        case.plain == Some(case.gold),
                        correct(rule, case),
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let arm = |pick: fn(&(usize, bool, bool)) -> bool| {
        scores(pairs.iter().flatten().map(|pair| (pair.0, pick(pair))))
    };
    Compared {
        cases: pairs.iter().map(Vec::len).sum(),
        main: arm(|pair| pair.1),
        combined: arm(|pair| pair.2),
        paired_gain: paired(pairs, seed),
    }
}

impl ChoiceFit {
    /// The fitted rule.
    pub(crate) const fn rule(&self) -> &ChoiceRule {
        &self.rule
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
    ) -> Result<ChoiceScore, Error> {
        let held;
        let (scored_part, groups) = match part {
            SidePart::Check => ("check", &self.check),
            SidePart::HeldOut => {
                held = observations(
                    &self.cases,
                    &self.held_out,
                    &self.rule.main_question,
                    &self.options,
                    &self.sides,
                )?;
                ("held_out", &held)
            }
        };
        let scored = compare(&self.rule, groups, split.seed);
        let label = |index: Option<usize>| index.and_then(|index| self.options.get(index).cloned());
        let wrong = (part == SidePart::Check)
            .then(|| {
                groups
                    .iter()
                    .flatten()
                    .filter(|case| !correct(&self.rule, case))
                    .map(|case| {
                        Ok(ChoiceMiss {
                            id: serde_json::from_str(&case.id)
                                .map_err(|_| invalid("the case identity could not be read"))?,
                            gold: label(Some(case.gold)).unwrap_or_default(),
                            answer: label(chosen(&self.rule, case)),
                            main_answer: label(case.plain),
                        })
                    })
                    .collect::<Result<Vec<_>, Error>>()
            })
            .transpose()?;
        let negligible_weight = self
            .sides
            .iter()
            .filter(|side| {
                self.standardized_side_weights
                    .get(*side)
                    .is_none_or(|weights| weights.iter().all(|weight| weight.abs() < negligible))
            })
            .cloned()
            .collect();
        Ok(ChoiceScore {
            training_cases: self.training_cases,
            complete_training_cases: self.complete_training_cases,
            scored_part,
            scored_cases: scored.cases,
            main: scored.main,
            combined: scored.combined,
            paired_gain: scored.paired_gain,
            recommendation: recommendation(scored.paired_gain, split),
            negligible_weight,
            negligible_cutoff: negligible,
            wrong,
            rule: self.rule,
        })
    }
}
