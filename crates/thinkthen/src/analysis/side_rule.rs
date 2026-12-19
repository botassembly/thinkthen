//! Versioned rules for scoring annotate results offline and live.
use super::invalid;
#[cfg(feature = "command")]
use crate::Status;
use crate::core::Verdict;
use crate::results::{
    Annotations, Entry, NoDetail, Outcome, Row, RuleMetadata, ServiceIdentity, Source,
};
use crate::{
    AnyRow, BackendName, Code, Cut, Decide, Engine, Error, Probability, Question, Request,
    Threshold,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(super) const RULE_VERSION: u32 = 2;
/// The smallest probability a feature reads, so a certain answer stays finite.
const MIN_PROBABILITY: f64 = 0.0001;

/// Which side of a decide question activates a hard stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum StopPolarity {
    /// Evaluates `p = P(yes)`.
    Yes,
    /// Evaluates `p = 1.0 - P(yes)`.
    No,
}

/// Marker for an `"unsure"` hard-stop outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum UnsureTag {
    /// Emit an unsure result using the combined linear probability.
    Unsure,
}

/// The decision emitted when a hard stop triggers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub(crate) enum StopOutcome {
    /// Emit an answered boolean verdict without a row probability.
    Boolean(bool),
    /// Emit an unsure verdict using the combined linear probability.
    Unsure(UnsureTag),
}

/// Behavior when a hard-stop side question fails.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub(crate) enum StopOnFailure {
    /// Fail closed: return a failed row.
    #[default]
    Fail,
    /// Trigger the hard stop (admitted only for boolean true/false outcomes).
    Trigger,
}

/// Behavior when a hard-stop side question returns unsure.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub(crate) enum StopOnUnsure {
    /// Fail closed: force an unsure outcome using the combined probability.
    #[default]
    Unsure,
    /// Trigger the hard stop.
    Trigger,
    /// Treat the unsure stop as non-triggered and continue normal evaluation.
    Pass,
}

/// One safety OR-gate attached to a fitted side-question rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct HardStop {
    /// Name of the decide question in the rule's annotate form.
    pub(crate) question: String,
    /// Whether `P(yes)` or `1 - P(yes)` is compared with `min_probability`.
    pub(crate) polarity: StopPolarity,
    /// Finite minimum probability in `(0.0, 1.0]` required to trigger.
    pub(crate) min_probability: Cut,
    /// Outcome emitted when triggered (`true`, `false`, or `"unsure"`).
    pub(crate) outcome: StopOutcome,
    /// Behavior when the stop question fails (`"fail"` default, or `"trigger"`).
    #[serde(default)]
    pub(crate) on_failure: StopOnFailure,
    /// Behavior when the stop question is unsure (`"unsure"` default, `"trigger"`, or `"pass"`).
    #[serde(default)]
    pub(crate) on_unsure: StopOnUnsure,
    /// Human-readable reason identifier recorded when triggered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
}

impl HardStop {
    fn label(&self) -> String {
        self.reason.clone().unwrap_or_else(|| self.question.clone())
    }
}

/// Validate a list of hard stops against the admitted decide question names.
pub(crate) fn validate_hard_stops(
    stops: &[HardStop],
    decide_questions: &std::collections::BTreeSet<&str>,
) -> Result<(), Error> {
    if let Some(first) = stops.first()
        && stops.iter().any(|stop| stop.outcome != first.outcome)
    {
        return Err(invalid(
            "hard_stops in one rule must all declare the same outcome",
        ));
    }
    for stop in stops {
        if !decide_questions.contains(stop.question.as_str()) {
            return Err(invalid(&format!(
                "hard_stop question `{}` is not a decide question in the rule's annotate form",
                stop.question
            )));
        }
        if stop.on_failure == StopOnFailure::Trigger
            && !matches!(stop.outcome, StopOutcome::Boolean(_))
        {
            return Err(invalid(
                "hard_stops with on_failure \"trigger\" require a boolean true or false outcome",
            ));
        }
        if stop
            .reason
            .as_deref()
            .is_some_and(|reason| reason.trim().is_empty())
        {
            return Err(invalid("hard_stop reason must be nonblank when provided"));
        }
    }
    Ok(())
}

/// Validate a v2 rule's service identity.
pub(super) fn validate_service_identity<'a>(
    service_identity: Option<&'a ServiceIdentity>,
    model: &str,
    kind: &str,
) -> Result<&'a ServiceIdentity, Error> {
    let Some(identity) = service_identity else {
        return Err(invalid(&format!(
            "{kind} lacks service_identity; refit this rule"
        )));
    };
    if identity.adapter_path().trim().is_empty()
        || identity.address_digest().trim().is_empty()
        || identity.model().trim().is_empty()
        || identity.model() != model
    {
        return Err(invalid(&format!("{kind} has an invalid service_identity")));
    }
    Ok(identity)
}

/// A fitted logistic rule tied to one annotate question and service identity.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SideRule {
    #[serde(alias = "rule_version")]
    pub(super) version: u32,
    pub(super) question_identity: String,
    pub(super) backend: BackendName,
    pub(super) model: String,
    /// Stable, non-secret service identity (adapter path, normalized address digest, model).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) service_identity: Option<ServiceIdentity>,
    pub(super) main_question: String,
    #[serde(default)]
    pub(super) feature_form: FeatureForm,
    pub(super) strength: f64,
    pub(super) intercept: f64,
    pub(super) weights: BTreeMap<String, f64>,
    /// Optional cut or `[low, high)` band evaluated over `sigmoid(score)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) threshold: Option<Threshold>,
    /// Optional fail-closed safety OR-gates evaluated before linear scoring.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) hard_stops: Vec<HardStop>,
    /// The annotate form the rule combines; older rules lack it and serve only offline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) question: Option<Question>,
    /// The execution name of the fitted run, part of its question identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) name: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum FeatureForm {
    #[default]
    CenteredProbability,
    LogOdds,
}

impl FeatureForm {
    pub(super) fn value(self, probability: Probability) -> f64 {
        match self {
            Self::CenteredProbability => probability.get() - Probability::HALF.get(),
            Self::LogOdds => {
                let p = probability
                    .get()
                    .clamp(MIN_PROBABILITY, 1.0 - MIN_PROBABILITY);
                p.ln() - (-p).ln_1p()
            }
        }
    }
}

/// The unified result of evaluating a [`SideRule`] on one answered annotate form.
#[derive(Debug)]
pub(super) struct EvaluatedSide {
    pub(super) outcome: Outcome<bool, NoDetail>,
    pub(super) rule: Option<RuleMetadata>,
}

#[cfg(feature = "command")]
/// A rule's prediction for one original annotate row.
#[derive(Debug, Serialize)]
pub(crate) struct SidePrediction {
    /// Caller-provided ID, if present in the saved row.
    pub(crate) id: Option<crate::RecordId>,
    /// One-based position in the original annotate run.
    pub(crate) position: u64,
    /// Unified status (`answered`, `unsure`, or `failed`).
    pub(crate) status: Status,
    /// Combined answer, absent when unsure or failed.
    pub(crate) answer: Option<bool>,
    /// Combined probability, absent on boolean hard-stop overrides or failed rows.
    pub(crate) probability: Option<Probability>,
    /// Side-rule execution metadata, when available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) rule: Option<RuleMetadata>,
}

#[cfg(feature = "command")]
/// Apply a saved rule without making a model call.
///
/// # Errors
/// Refuses incompatible rule metadata and rows from a different annotate run.
pub(crate) fn apply_side_rule(rule: &str, rows: Vec<AnyRow>) -> Result<Vec<SidePrediction>, Error> {
    if serde_json::from_str::<super::choice_rule::ChoiceRule>(rule).is_ok() {
        return Err(invalid(
            "a choice rule cannot be applied to saved answers yet; serve it with choose --rule",
        ));
    }
    let rule = SideRule::from_json(rule)?;
    rows.into_iter().map(|row| rule.predict(&row)).collect()
}

impl SideRule {
    /// Read a saved rule.
    ///
    /// # Errors
    /// Refuses invalid JSON, v1 rules, missing service identity, invalid hard stops,
    /// or rules without the main question.
    pub(crate) fn from_json(json: &str) -> Result<Self, Error> {
        let rule: Self =
            serde_json::from_str(json).map_err(|_| invalid("invalid side-question rule JSON"))?;
        rule.checked()
    }

    pub(super) fn checked(self) -> Result<Self, Error> {
        if self.version < RULE_VERSION {
            return Err(invalid(
                "side-question rule version 1 is no longer supported; refit this rule",
            ));
        }
        if self.version != RULE_VERSION {
            return Err(invalid("incompatible side-question rule"));
        }
        validate_service_identity(
            self.service_identity.as_ref(),
            &self.model,
            "side-question rule",
        )?;
        // A rule that carries its form weighs exactly the form's decide
        // questions; a rule without one is refused when it is served.
        let form_matches = match &self.question {
            None => true,
            Some(Question::Annotate(form)) => form
                .questions()
                .iter()
                .filter(|(_, question)| matches!(question, crate::AnnotatableQuestion::Decide(_)))
                .map(|(name, _)| name)
                .eq(self.weights.keys()),
            Some(_) => false,
        };
        if self.weights.len() < 2
            || !self.weights.contains_key(&self.main_question)
            || !form_matches
        {
            return Err(invalid("incompatible side-question rule"));
        }
        let decide_names: std::collections::BTreeSet<&str> =
            self.weights.keys().map(String::as_str).collect();
        validate_hard_stops(&self.hard_stops, &decide_names)?;
        Ok(self)
    }

    /// The request that asks the rule's questions together on `engine`'s route.
    ///
    /// # Errors
    /// Refuses a rule without its questions, or an engine on another service or model
    /// unless `allow_model_mismatch` is explicitly enabled.
    pub(crate) fn request(
        &self,
        engine: &Engine,
        allow_model_mismatch: bool,
    ) -> Result<Request, Error> {
        let service_identity = validate_service_identity(
            self.service_identity.as_ref(),
            &self.model,
            "side-question rule",
        )?;
        Fitted {
            question: self.question.as_ref(),
            question_identity: &self.question_identity,
            service_identity,
            name: self.name.as_deref(),
        }
        .request(engine, allow_model_mismatch)
    }

    /// Combine one answered form from [`SideRule::request`] into a decide row.
    ///
    /// The row's source names the rule by its identity. Emits side-rule execution
    /// metadata in the optional top-level `rule` field (never inside `detail`).
    ///
    /// # Errors
    /// Refuses a row from another function.
    pub(crate) fn decide(&self, row: AnyRow) -> Result<Row<Decide>, Error> {
        combined_with_rule(row, self.identity()?, |form| {
            let evaluated = self.evaluate(Some(form))?;
            Ok((evaluated.outcome, evaluated.rule))
        })
    }

    /// A stable identity for this exact rule, used as its rows' question identity.
    /// Like a question's identity, it reads the threshold each question applies.
    fn identity(&self) -> Result<String, Error> {
        let rule = Self {
            question: self.question.as_ref().map(Question::applied),
            ..self.clone()
        };
        crate::contract_driver::hash_identity(&("thinkthen.side-rule/2", rule))
    }

    /// Single unified deterministic evaluator shared by live serving, offline
    /// `--apply-side-rule`, and offline `audit` / `experiment` evaluation.
    pub(super) fn evaluate(&self, form: Option<&Annotations>) -> Result<EvaluatedSide, Error> {
        let Some(form) = form else {
            return Ok(EvaluatedSide {
                outcome: Outcome::Failed {
                    error: Error::from_contract(
                        Code::BackendReply,
                        "the annotate form was not answered",
                    ),
                },
                rule: None,
            });
        };

        let mut entries: BTreeMap<&str, Entry<Decide>> = BTreeMap::new();
        for name in self.weights.keys() {
            entries.insert(name.as_str(), form.decide(name)?);
        }

        let main_prob = entries
            .get(self.main_question.as_str())
            .and_then(Entry::probability);
        let sides: BTreeMap<String, Probability> = entries
            .iter()
            .filter(|(name, _)| **name != self.main_question)
            .filter_map(|(name, entry)| entry.probability().map(|p| ((*name).to_owned(), p)))
            .collect();

        // Compute sigmoid(score) whenever every weighted question produced a probability.
        let combined_probability = {
            let maybe_values: Option<Vec<Probability>> = self
                .weights
                .keys()
                .map(|name| entries.get(name.as_str()).and_then(Entry::probability))
                .collect();
            match maybe_values {
                Some(values) => {
                    let score = linear(
                        self.intercept,
                        self.weights.values().copied(),
                        values.into_iter().map(|p| self.feature_form.value(p)),
                    );
                    let prob = Probability::new(sigmoid(score)).ok_or_else(|| {
                        invalid("side-question rule produced an invalid probability")
                    })?;
                    Some(prob)
                }
                None => None,
            }
        };

        let mut triggered_hard_stops = Vec::new();
        let mut force_unsure = false;

        // Step 1: check failed hard-stop questions first (fail-closed).
        for stop in &self.hard_stops {
            let entry = entries.get(stop.question.as_str());
            if entry.is_none_or(Entry::is_failed) {
                match stop.on_failure {
                    StopOnFailure::Fail => {
                        let error = entry
                            .and_then(Entry::error)
                            .cloned()
                            .unwrap_or_else(|| missing(form, std::iter::once(&stop.question)));
                        return Ok(EvaluatedSide {
                            outcome: Outcome::Failed { error },
                            rule: None,
                        });
                    }
                    StopOnFailure::Trigger => {
                        triggered_hard_stops.push(stop.label());
                    }
                }
            }
        }

        // Step 2: evaluate answered and unsure hard-stop questions.
        for stop in &self.hard_stops {
            let Some(entry) = entries.get(stop.question.as_str()) else {
                continue;
            };
            if entry.is_failed() {
                continue;
            }
            let Some(raw_p) = entry.probability() else {
                continue;
            };
            let p = match stop.polarity {
                StopPolarity::Yes => raw_p.get(),
                StopPolarity::No => 1.0 - raw_p.get(),
            };
            let triggered = p >= stop.min_probability.get()
                || (entry.is_unsure() && stop.on_unsure == StopOnUnsure::Trigger);
            if triggered {
                triggered_hard_stops.push(stop.label());
            } else if entry.is_unsure() && stop.on_unsure == StopOnUnsure::Unsure {
                force_unsure = true;
            }
        }

        if let Some(stop_outcome) = self.hard_stops.first().map(|stop| stop.outcome) {
            if !triggered_hard_stops.is_empty()
                && let StopOutcome::Boolean(answer) = stop_outcome
            {
                return Ok(EvaluatedSide {
                    outcome: Outcome::Answered {
                        answer,
                        probability: None,
                        detail: None,
                    },
                    rule: Some(RuleMetadata {
                        main: main_prob,
                        sides,
                        combined_probability,
                        triggered_hard_stops,
                    }),
                });
            }
            if (!triggered_hard_stops.is_empty() && matches!(stop_outcome, StopOutcome::Unsure(_)))
                || force_unsure
            {
                return match combined_probability {
                    Some(probability) => Ok(EvaluatedSide {
                        outcome: Outcome::Unsure {
                            probability,
                            detail: None,
                        },
                        rule: Some(RuleMetadata {
                            main: main_prob,
                            sides,
                            combined_probability: Some(probability),
                            triggered_hard_stops,
                        }),
                    }),
                    None => Ok(EvaluatedSide {
                        outcome: Outcome::Failed {
                            error: missing(form, self.weights.keys()),
                        },
                        rule: None,
                    }),
                };
            }
        }

        // Step 3: normal linear evaluation against optional [low, high) band or cut over sigmoid(score).
        let Some(probability) = combined_probability else {
            return Ok(EvaluatedSide {
                outcome: Outcome::Failed {
                    error: missing(form, self.weights.keys()),
                },
                rule: None,
            });
        };
        let threshold = self.threshold.unwrap_or_default();
        let outcome = match threshold.verdict(probability) {
            Verdict::Yes => Outcome::Answered {
                answer: true,
                probability: Some(probability),
                detail: None,
            },
            Verdict::No => Outcome::Answered {
                answer: false,
                probability: Some(probability),
                detail: None,
            },
            Verdict::Unsure => Outcome::Unsure {
                probability,
                detail: None,
            },
        };
        Ok(EvaluatedSide {
            outcome,
            rule: Some(RuleMetadata {
                main: main_prob,
                sides,
                combined_probability: Some(probability),
                triggered_hard_stops: Vec::new(),
            }),
        })
    }

    #[cfg(feature = "command")]
    fn predict(&self, row: &AnyRow) -> Result<SidePrediction, Error> {
        let source = row.source();
        let expected_service = validate_service_identity(
            self.service_identity.as_ref(),
            &self.model,
            "side-question rule",
        )?;
        let service_matches = match source.service_identity() {
            Some(actual) => actual == expected_service,
            None => {
                crate::backend::default_service_identity(source.backend(), source.model())
                    == *expected_service
            }
        };
        if source.question_identity() != self.question_identity || !service_matches {
            return Err(invalid(
                "saved row belongs to a different side-question rule",
            ));
        }
        let evaluated = self.evaluate(saved_form(row)?)?;
        let status = evaluated.outcome.status();
        let (answer, probability) = match evaluated.outcome {
            Outcome::Answered {
                answer,
                probability,
                ..
            } => (Some(answer), probability),
            Outcome::Unsure { probability, .. } => (None, Some(probability)),
            Outcome::Failed { .. } => (None, None),
        };
        Ok(SidePrediction {
            id: row.id().cloned(),
            position: row.position(),
            status,
            answer,
            probability,
            rule: evaluated.rule,
        })
    }
}

/// The log of a probability, kept finite for a certain no.
pub(super) fn log_probability(probability: Probability) -> f64 {
    probability.get().max(MIN_PROBABILITY).ln()
}

/// What serving a fitted rule needs from it: the form it asks and the service
/// identity it was fitted on.
pub(super) struct Fitted<'a> {
    pub(super) question: Option<&'a Question>,
    pub(super) question_identity: &'a str,
    pub(super) service_identity: &'a ServiceIdentity,
    pub(super) name: Option<&'a str>,
}

impl Fitted<'_> {
    /// The request that asks the rule's questions together on `engine`'s route.
    pub(super) fn request(
        &self,
        engine: &Engine,
        allow_model_mismatch: bool,
    ) -> Result<Request, Error> {
        let question = self
            .question
            .filter(|question| matches!(question, Question::Annotate(_)))
            .ok_or_else(|| {
                invalid("the side-question rule does not carry its questions; refit this rule")
            })?;
        let source = crate::contract_driver::source(engine, question, self.name)?;
        if source.question_identity() != self.question_identity {
            return Err(invalid(
                "the side-question rule does not match its questions",
            ));
        }
        if !allow_model_mismatch {
            let actual = source.service_identity().ok_or_else(|| {
                invalid("the backend provides no service identity for rule verification")
            })?;
            if actual != self.service_identity {
                return Err(invalid(&format!(
                    "the side-question rule was fitted for service ({}, {}, {}) and does not match ({}, {}, {}); refit this rule or pass --allow-model-mismatch",
                    self.service_identity.adapter_path(),
                    self.service_identity.address_digest(),
                    self.service_identity.model(),
                    actual.adapter_path(),
                    actual.address_digest(),
                    actual.model(),
                )));
            }
        }
        let request = Request::new(question.clone());
        match self.name {
            Some(name) => request.named(name.to_owned()),
            None => Ok(request),
        }
    }
}

/// One answered form combined by a rule into a row of the rule's function,
/// whose source names the rule by `identity`. A form that was not answered
/// becomes a failed row.
pub(super) fn combined<F: crate::results::Function>(
    row: AnyRow,
    identity: String,
    combine: impl FnOnce(&Annotations) -> Result<Outcome<F::Answer, F::Detail>, Error>,
) -> Result<Row<F>, Error> {
    combined_with_rule(row, identity, |form| Ok((combine(form)?, None)))
}

fn combined_with_rule<F: crate::results::Function>(
    row: AnyRow,
    identity: String,
    combine: impl FnOnce(
        &Annotations,
    ) -> Result<(Outcome<F::Answer, F::Detail>, Option<RuleMetadata>), Error>,
) -> Result<Row<F>, Error> {
    let AnyRow::Annotate(row) = row else {
        return Err(invalid("side-question rules combine annotate rows"));
    };
    let (outcome, rule) = match row.outcome() {
        Outcome::Answered { answer: form, .. } => combine(form)?,
        Outcome::Unsure { .. } => (
            Outcome::Failed {
                error: Error::from_contract(
                    Code::BackendReply,
                    "the annotate form was not answered",
                ),
            },
            None,
        ),
        Outcome::Failed { error } => (
            Outcome::Failed {
                error: error.clone(),
            },
            None,
        ),
    };
    let source = Source {
        name: row.source().name().map(str::to_owned),
        question_identity: identity,
        backend: row.source().backend(),
        model: row.source().model().to_owned(),
        service_identity: row.source().service_identity().cloned(),
        routine_id: row.source().routine_id().map(str::to_owned),
        routine_hash: row.source().routine_hash().map(str::to_owned),
    };
    let position =
        std::num::NonZeroU64::new(row.position()).ok_or_else(crate::results::mismatch)?;
    Ok(Row::new(position, row.id().cloned(), source, outcome)
        .with_rule(rule)
        .with_original(row.original_record().cloned()))
}

/// The error of the first named question the form could not answer.
pub(super) fn missing<'a>(
    form: &Annotations,
    names: impl IntoIterator<Item = &'a String>,
) -> Error {
    names
        .into_iter()
        .find_map(|name| form.get(name)?.error().cloned())
        .unwrap_or_else(|| {
            Error::from_contract(Code::BackendReply, "a side question has no probability")
        })
}

pub(super) fn saved_form(row: &AnyRow) -> Result<Option<&Annotations>, Error> {
    match row {
        AnyRow::Annotate(row) => Ok(row.answer().ok()),
        _ => Err(invalid("side-question rules require saved annotate rows")),
    }
}

pub(super) fn probability(
    form: Option<&Annotations>,
    name: &str,
) -> Result<Option<Probability>, Error> {
    form.map(|form| form.decide(name).map(|entry| entry.probability()))
        .transpose()
        .map(Option::flatten)
}

pub(super) fn probabilities<'a>(
    form: Option<&Annotations>,
    names: impl Iterator<Item = &'a str>,
) -> Result<Option<Vec<Probability>>, Error> {
    names
        .map(|name| probability(form, name))
        .collect::<Result<Option<_>, _>>()
}

pub(super) fn linear(
    intercept: f64,
    weights: impl Iterator<Item = f64>,
    values: impl Iterator<Item = f64>,
) -> f64 {
    intercept
        + weights
            .zip(values)
            .map(|(weight, value)| weight * value)
            .sum::<f64>()
}

pub(super) fn sigmoid(value: f64) -> f64 {
    1.0 / (1.0 + (-value).exp())
}
