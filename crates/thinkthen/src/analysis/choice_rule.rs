//! A fitted rule that chooses among the main question's options from the
//! main question's probabilities and the side questions' answers.
use super::invalid;
use super::side_rule::{
    FeatureForm, Fitted, RULE_VERSION, SideRule, combined, log_probability, missing, probability,
    validate_service_identity,
};
use crate::results::{Annotations, LabelDetail, Outcome, Row, ServiceIdentity};
use crate::{
    AnnotatableQuestion, AnyRow, BackendName, Choose, Engine, Error, FunctionName, Probability,
    Question,
};
use crate::{Request, contract_driver};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A fitted multi-class rule tied to one annotate form, backend and model.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChoiceRule {
    #[serde(alias = "rule_version")]
    pub(super) version: u32,
    pub(super) question_identity: String,
    pub(super) backend: BackendName,
    pub(super) model: String,
    /// Stable, non-secret service identity (adapter path, normalized address digest, model).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) service_identity: Option<ServiceIdentity>,
    /// The form question whose options the rule chooses among.
    pub(super) main_question: String,
    pub(super) strength: f64,
    /// Each option's score: an intercept, a weight on the log of each option's
    /// probability in the main question's answer, and a weight on each side
    /// question's log odds. The option with the highest score is chosen.
    pub(super) choices: BTreeMap<String, ChoiceWeights>,
    /// The annotate form the rule combines.
    pub(super) question: Question,
    /// The execution name of the fitted run, part of its question identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) name: Option<String>,
}

/// One option's weights in a [`ChoiceRule`].
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChoiceWeights {
    pub(super) intercept: f64,
    /// By option of the main question.
    pub(super) main: BTreeMap<String, f64>,
    /// By side question.
    pub(super) side: BTreeMap<String, f64>,
}

/// The features a choice rule reads from one answered form: the log of each
/// main option's probability, in option order, then each side question's log
/// odds, in name order; with the plain choice, the option the main question
/// rates highest. `None` when any of them is missing.
pub(super) fn features(
    form: Option<&Annotations>,
    main: &str,
    options: &[String],
    sides: &[String],
) -> Result<Option<(Vec<f64>, usize)>, Error> {
    let Some(form) = form else {
        return Ok(None);
    };
    let entry = form.choose::<String>(main)?;
    let Some(LabelDetail { labels }) = entry.detail() else {
        return Ok(None);
    };
    let mut values = Vec::with_capacity(options.len() + sides.len());
    let mut plain = (0, f64::NEG_INFINITY);
    for (index, option) in options.iter().enumerate() {
        let Some(p) = labels.get(option) else {
            return Err(crate::Error::from_contract(
                crate::Code::BackendReply,
                format!("the main question `{main}` gave no probability for the choice `{option}`"),
            ));
        };
        if p.get() > plain.1 {
            plain = (index, p.get());
        }
        values.push(log_probability(*p));
    }
    for side in sides {
        let Some(p) = probability(Some(form), side)? else {
            return Ok(None);
        };
        values.push(FeatureForm::LogOdds.value(p));
    }
    Ok(Some((values, plain.0)))
}

/// Each option's probability from its score, highest first wins.
pub(super) fn softmax(scores: &[f64]) -> Vec<f64> {
    let top = scores.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let exponents = scores
        .iter()
        .map(|score| (score - top).exp())
        .collect::<Vec<_>>();
    let total = exponents.iter().sum::<f64>();
    exponents.into_iter().map(|value| value / total).collect()
}

/// The index of the highest value; the first of equal values.
pub(super) fn best(values: &[f64]) -> usize {
    values
        .iter()
        .enumerate()
        .fold((0, f64::NEG_INFINITY), |best, (index, &value)| {
            if value > best.1 { (index, value) } else { best }
        })
        .0
}

impl ChoiceRule {
    /// The rule's options, in name order.
    pub(super) fn options(&self) -> Vec<String> {
        self.choices.keys().cloned().collect()
    }

    /// The rule's side questions, in name order.
    pub(super) fn sides(&self) -> Vec<String> {
        self.choices
            .values()
            .next()
            .map(|weights| weights.side.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Each option's score for one case's features, in option order.
    pub(super) fn scores(&self, values: &[f64]) -> Vec<f64> {
        self.choices
            .values()
            .map(|weights| {
                super::side_rule::linear(
                    weights.intercept,
                    weights.main.values().chain(weights.side.values()).copied(),
                    values.iter().copied(),
                )
            })
            .collect()
    }

    /// A rule whose choices and side questions are exactly its saved
    /// question's: the main question's options and every other question,
    /// each a decide question.
    fn checked(self) -> Result<Self, Error> {
        if self.version < RULE_VERSION {
            return Err(invalid(
                "choice rule version 1 is no longer supported; refit this rule",
            ));
        }
        if self.version != RULE_VERSION {
            return Err(invalid("incompatible side-question rule"));
        }
        validate_service_identity(self.service_identity.as_ref(), &self.model, "choice rule")?;
        let options = self.choices.keys().collect::<Vec<_>>();
        let sides = self.sides();
        let Question::Annotate(form) = &self.question else {
            return Err(invalid("incompatible side-question rule"));
        };
        let main = match form.questions().get(&self.main_question) {
            Some(AnnotatableQuestion::Choose(main)) => {
                let Some(options) = main.inner.static_options() else {
                    return Err(invalid("incompatible side-question rule"));
                };
                options
                    .iter()
                    .map(|option| option.label())
                    .collect::<std::collections::BTreeSet<_>>()
            }
            _ => return Err(invalid("incompatible side-question rule")),
        };
        let others = form
            .questions()
            .iter()
            .filter(|(name, _)| **name != self.main_question)
            .collect::<Vec<_>>();
        if options.len() < 2
            || !main
                .iter()
                .copied()
                .eq(options.iter().map(|option| option.as_str()))
            || !others
                .iter()
                .all(|(_, question)| matches!(question, AnnotatableQuestion::Decide(_)))
            || !others.iter().map(|(name, _)| *name).eq(sides.iter())
            || !self.choices.values().all(|weights| {
                weights.main.keys().eq(options.iter().copied())
                    && weights.side.keys().eq(sides.iter())
            })
        {
            return Err(invalid("incompatible side-question rule"));
        }
        Ok(self)
    }

    /// Like a question's identity, it reads the threshold each question applies.
    fn identity(&self) -> Result<String, Error> {
        let rule = Self {
            question: self.question.applied(),
            ..self.clone()
        };
        contract_driver::hash_identity(&("thinkthen.choice-rule/2", rule))
    }

    fn choose(&self, row: AnyRow) -> Result<Row<Choose>, Error> {
        let (options, sides) = (self.options(), self.sides());
        combined(row, self.identity()?, |form| {
            let values = match features(Some(form), &self.main_question, &options, &sides) {
                Ok(Some((values, _))) => values,
                Ok(None) => {
                    let names = std::iter::once(&self.main_question).chain(&sides);
                    return Ok(Outcome::Failed {
                        error: missing(form, names),
                    });
                }
                Err(error) => return Ok(Outcome::Failed { error }),
            };
            let shares = softmax(&self.scores(&values));
            let labels = options
                .iter()
                .zip(&shares)
                .map(|(option, &share)| Ok((option.clone(), probability_of(share)?)))
                .collect::<Result<BTreeMap<_, _>, Error>>()?;
            let chosen = best(&shares);
            let answer = options
                .get(chosen)
                .cloned()
                .ok_or_else(crate::results::mismatch)?;
            Ok(Outcome::Answered {
                probability: labels.get(&answer).copied(),
                answer,
                detail: Some(LabelDetail { labels }),
            })
        })
    }
}

fn probability_of(value: f64) -> Result<Probability, Error> {
    Probability::new(value).ok_or_else(|| invalid("the rule produced an invalid probability"))
}

/// A saved side-question rule: yes or no for a decide main question, or one
/// option for a choose main question.
#[derive(Debug)]
pub(crate) enum Rule {
    /// Answers like `decide`.
    YesNo(SideRule),
    /// Answers like `choose`.
    Choice(ChoiceRule),
}

impl Rule {
    /// Read a saved rule of either kind.
    pub(crate) fn from_json(json: &str) -> Result<Self, Error> {
        match serde_json::from_str::<ChoiceRule>(json) {
            Ok(rule) => rule.checked().map(Self::Choice),
            Err(_) => SideRule::from_json(json).map(Self::YesNo),
        }
    }

    /// Refuse the rule with `usage.option` unless its rows are `function`'s:
    /// a yes/no rule answers like `decide`, a choice rule like `choose`.
    pub(crate) fn expect(&self, function: FunctionName) -> Result<(), Error> {
        let given = match self {
            Self::YesNo(_) => FunctionName::Decide,
            Self::Choice(_) => FunctionName::Choose,
        };
        if given == function {
            return Ok(());
        }
        let name = |function: FunctionName| format!("{function:?}").to_lowercase();
        Err(Error::from_contract(
            crate::Code::UsageOption,
            crate::core::diagnostic::requirement(
                "rule",
                &format!("a rule that answers like {}", name(function)),
                &format!("a rule that answers like {}", name(given)),
            ),
        ))
    }

    /// The request that asks the rule's questions together on `engine`'s route.
    pub(crate) fn request(
        &self,
        engine: &Engine,
        allow_model_mismatch: bool,
    ) -> Result<Request, Error> {
        match self {
            Self::YesNo(rule) => rule.request(engine, allow_model_mismatch),
            Self::Choice(rule) => {
                let service_identity = validate_service_identity(
                    rule.service_identity.as_ref(),
                    &rule.model,
                    "choice rule",
                )?;
                Fitted {
                    question: Some(&rule.question),
                    question_identity: &rule.question_identity,
                    service_identity,
                    name: rule.name.as_deref(),
                }
                .request(engine, allow_model_mismatch)
            }
        }
    }

    /// The function this rule answers like (`decide` or `choose`).
    #[must_use]
    pub(crate) const fn function(&self) -> FunctionName {
        match self {
            Self::YesNo(_) => FunctionName::Decide,
            Self::Choice(_) => FunctionName::Choose,
        }
    }

    /// Declared static choice names when this rule answers like `choose`.
    #[must_use]
    pub(crate) fn choice_options(&self) -> Option<Vec<&str>> {
        match self {
            Self::YesNo(_) => None,
            Self::Choice(rule) => Some(rule.choices.keys().map(String::as_str).collect()),
        }
    }

    /// The underlying annotate question this rule asks, if carried by the rule.
    #[must_use]
    pub(crate) fn question(&self) -> Option<&Question> {
        match self {
            Self::YesNo(rule) => rule.question.as_ref(),
            Self::Choice(rule) => Some(&rule.question),
        }
    }

    /// The stable service identity this rule is verified against.
    #[must_use]
    pub(crate) fn service_identity(&self) -> Option<&ServiceIdentity> {
        match self {
            Self::YesNo(rule) => rule.service_identity.as_ref(),
            Self::Choice(rule) => rule.service_identity.as_ref(),
        }
    }

    /// Combine one answered form from [`Rule::request`] into the rule's row.
    pub(crate) fn apply(&self, row: AnyRow) -> Result<AnyRow, Error> {
        match self {
            Self::YesNo(rule) => rule.decide(row).map(AnyRow::Decide),
            Self::Choice(rule) => rule.choose(row).map(AnyRow::Choose),
        }
    }
}
