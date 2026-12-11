//! Versioned rules for scoring new annotate results offline.
use super::invalid;
use crate::results::{Annotations, Outcome, Row, Source};
use crate::{AnyRow, BackendName, Code, Decide, Engine, Error, Probability, Question, Request};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(super) const RULE_VERSION: u32 = 1;
/// The smallest probability a feature reads, so a certain answer stays finite.
const MIN_PROBABILITY: f64 = 0.0001;

/// A fitted logistic rule tied to one annotate question, backend and model.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SideRule {
    pub(super) version: u32,
    pub(super) question_identity: String,
    pub(super) backend: BackendName,
    pub(super) model: String,
    pub(super) main_question: String,
    #[serde(default)]
    pub(super) feature_form: FeatureForm,
    pub(super) strength: f64,
    pub(super) intercept: f64,
    pub(super) weights: BTreeMap<String, f64>,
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

#[cfg(feature = "command")]
/// A rule's prediction for one original annotate row.
#[derive(Debug, Serialize)]
pub(crate) struct SidePrediction {
    /// Caller-provided ID, if present in the saved row.
    pub(crate) id: Option<crate::RecordId>,
    /// One-based position in the original annotate run.
    pub(crate) position: u64,
    /// Combined answer, absent when a required probability is missing.
    pub(crate) answer: Option<bool>,
    /// Combined probability, absent when a required probability is missing.
    pub(crate) probability: Option<Probability>,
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
    /// Refuses invalid JSON and rules from another version or without the main question.
    pub(crate) fn from_json(json: &str) -> Result<Self, Error> {
        let rule: Self =
            serde_json::from_str(json).map_err(|_| invalid("invalid side-question rule JSON"))?;
        // A rule that carries its form weighs exactly the form's decide
        // questions; a rule without one is refused when it is served.
        let form_matches = match &rule.question {
            None => true,
            Some(Question::Annotate(form)) => form
                .questions()
                .iter()
                .filter(|(_, question)| matches!(question, crate::AnnotatableQuestion::Decide(_)))
                .map(|(name, _)| name)
                .eq(rule.weights.keys()),
            Some(_) => true,
        };
        if rule.version != RULE_VERSION
            || rule.weights.len() < 2
            || !rule.weights.contains_key(&rule.main_question)
            || !form_matches
        {
            return Err(invalid("incompatible side-question rule"));
        }
        Ok(rule)
    }

    /// The request that asks the rule's questions together on `engine`'s route.
    ///
    /// # Errors
    /// Refuses a rule without its questions, or an engine on another backend or model.
    pub(crate) fn request(&self, engine: &Engine) -> Result<Request, Error> {
        Fitted {
            question: self.question.as_ref(),
            question_identity: &self.question_identity,
            backend: self.backend,
            model: &self.model,
            name: self.name.as_deref(),
        }
        .request(engine)
    }

    /// Combine one answered form from [`SideRule::request`] into a decide row.
    ///
    /// The row's source names the rule by its identity. A form missing a
    /// required probability becomes a failed row carrying the entry's error.
    ///
    /// # Errors
    /// Refuses a row from another function.
    pub(crate) fn decide(&self, row: AnyRow) -> Result<Row<Decide>, Error> {
        combined(row, self.identity()?, |form| {
            Ok(match self.combine(Some(form))? {
                Some((answer, probability)) => Outcome::Answered {
                    answer,
                    probability: Some(probability),
                    detail: None,
                },
                None => Outcome::Failed {
                    error: missing(form, self.weights.keys()),
                },
            })
        })
    }

    /// A stable identity for this exact rule, used as its rows' question identity.
    /// Like a question's identity, it reads the threshold each question applies.
    fn identity(&self) -> Result<String, Error> {
        let rule = Self {
            question: self.question.as_ref().map(Question::applied),
            ..self.clone()
        };
        crate::contract_driver::hash_identity(&("thinkthen.side-rule/1", rule))
    }

    fn combine(&self, form: Option<&Annotations>) -> Result<Option<(bool, Probability)>, Error> {
        let Some(values) = probabilities(form, self.weights.keys().map(String::as_str))? else {
            return Ok(None);
        };
        let score = linear(
            self.intercept,
            self.weights.values().copied(),
            values.into_iter().map(|p| self.feature_form.value(p)),
        );
        let probability = Probability::new(sigmoid(score))
            .ok_or_else(|| invalid("side-question rule produced an invalid probability"))?;
        Ok(Some((score >= 0.0, probability)))
    }

    #[cfg(feature = "command")]
    fn predict(&self, row: &AnyRow) -> Result<SidePrediction, Error> {
        let source = row.source();
        if source.question_identity() != self.question_identity
            || source.backend() != self.backend
            || source.model() != self.model
        {
            return Err(invalid(
                "saved row belongs to a different side-question rule",
            ));
        }
        let combined = self.combine(saved_form(row)?)?;
        Ok(SidePrediction {
            id: row.id().cloned(),
            position: row.position(),
            answer: combined.map(|(answer, _)| answer),
            probability: combined.map(|(_, probability)| probability),
        })
    }
}

/// The log of a probability, kept finite for a certain no.
pub(super) fn log_probability(probability: Probability) -> f64 {
    probability.get().max(MIN_PROBABILITY).ln()
}

/// What serving a fitted rule needs from it: the form it asks and the route it
/// was fitted on.
pub(super) struct Fitted<'a> {
    pub(super) question: Option<&'a Question>,
    pub(super) question_identity: &'a str,
    pub(super) backend: BackendName,
    pub(super) model: &'a str,
    pub(super) name: Option<&'a str>,
}

impl Fitted<'_> {
    /// The request that asks the rule's questions together on `engine`'s route.
    pub(super) fn request(&self, engine: &Engine) -> Result<Request, Error> {
        let question = self
            .question
            .filter(|question| matches!(question, Question::Annotate(_)))
            .ok_or_else(|| {
                invalid("the side-question rule does not carry its questions; refit it")
            })?;
        let source = crate::contract_driver::source(engine, question, self.name)?;
        if source.question_identity() != self.question_identity {
            return Err(invalid(
                "the side-question rule does not match its questions",
            ));
        }
        if source.backend() != self.backend || source.model() != self.model {
            return Err(invalid(&format!(
                "the side-question rule was fitted for backend {} and model {}",
                self.backend.as_str(),
                self.model
            )));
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
    let AnyRow::Annotate(row) = row else {
        return Err(invalid("side-question rules combine annotate rows"));
    };
    let outcome = match row.outcome() {
        Outcome::Answered { answer: form, .. } => combine(form)?,
        Outcome::Unsure { .. } => Outcome::Failed {
            error: Error::from_contract(Code::BackendReply, "the annotate form was not answered"),
        },
        Outcome::Failed { error } => Outcome::Failed {
            error: error.clone(),
        },
    };
    let source = Source {
        name: row.source().name().map(str::to_owned),
        question_identity: identity,
        backend: row.source().backend(),
        model: row.source().model().to_owned(),
    };
    let position =
        std::num::NonZeroU64::new(row.position()).ok_or_else(crate::results::mismatch)?;
    Ok(Row::new(position, row.id().cloned(), source, outcome)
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
