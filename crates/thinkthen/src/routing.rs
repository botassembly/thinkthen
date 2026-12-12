//! Route each record to one configured backend with a rule that
//! `thinkthen experiment` fitted on reviewed answers.
use crate::results::Row;
use crate::{AnyRow, Cancel, Code, Engine, Error, OffsetUnit, Question, Request, Settings};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use std::collections::BTreeMap;

pub(crate) const RULE_VERSION: u32 = 1;

/// What a `route` request holds: a saved routing rule and the records it routes.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RouteRequest {
    /// A routing rule saved by `thinkthen experiment freeze`.
    #[schemars(with = "RouteRule")]
    rule: Box<RawValue>,
    /// The records, each one JSON value. Each answer comes back in their order.
    #[serde(default)]
    records: Vec<Value>,
}

/// An admitted `route` request.
#[derive(Debug)]
pub(crate) struct Routing {
    rule: RouteRule,
    records: Vec<Value>,
}

impl Routing {
    /// Admit a `route` request's members.
    ///
    /// # Errors
    /// Refuses a request or rule that is not valid.
    pub(crate) fn from_request(request: RouteRequest) -> Result<Self, Error> {
        Ok(Self {
            rule: RouteRule::from_json(request.rule.get())?,
            records: request.records,
        })
    }

    /// Route every record. The client's engine gives the batch, the request
    /// limit and the usage account; each candidate is a configured backend.
    ///
    /// # Errors
    /// As [`RouteRule::route`], and `usage.not-allowed`, before any request,
    /// for a rule that names a backend the client may not ask.
    pub(crate) fn run(self, engine: &Engine, cancel: &Cancel) -> Result<Vec<Routed>, Error> {
        reachable(engine, self.rule.backends())?;
        let settings = Settings::default().batch(engine.batch_setting());
        self.rule.route(
            &|name| candidate(engine, &settings, name, cancel),
            self.records,
            cancel,
        )
    }
}

/// A frozen routing rule: the question, the candidate backends and how to pick one.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub(crate) struct RouteRule {
    pub(crate) version: u32,
    pub(crate) question: Question,
    pub(crate) candidates: Vec<Candidate>,
    #[serde(flatten)]
    pub(crate) policy: Policy,
}

/// A named backend and the model the rule was fitted with.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Candidate {
    pub(crate) backend: String,
    pub(crate) model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "policy", rename_all = "snake_case")]
pub(crate) enum Policy {
    /// The first candidate answers; records whose probability is in the band
    /// from `low` to `high` go to the second.
    Cascade { low: f64, high: f64 },
    /// One backend answers the capability form, and the tree picks a candidate.
    Tree {
        form: Box<Question>,
        backend: String,
        model: String,
        tree: Node,
        fallback: String,
    },
}

/// A depth-limited tree over capability probabilities.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub(crate) enum Node {
    Leaf {
        route: String,
    },
    Split {
        question: String,
        at: f64,
        below: Box<Node>,
        above: Box<Node>,
    },
}

impl Node {
    /// The candidate for one record's capability probabilities, if all it reads are present.
    pub(crate) fn pick(&self, values: &BTreeMap<String, f64>) -> Option<&str> {
        match self {
            Self::Leaf { route } => Some(route),
            Self::Split {
                question,
                at,
                below,
                above,
            } => {
                let next = if *values.get(question)? < *at {
                    below
                } else {
                    above
                };
                next.pick(values)
            }
        }
    }
}

/// One routed record: the chosen backend's name and its answer.
#[derive(Debug)]
pub(crate) struct Routed {
    /// The configured backend that answered.
    pub(crate) backend: String,
    /// The answer, at the record's original position.
    pub(crate) row: AnyRow,
}

impl Routed {
    /// The answer as JSON, with `route` naming the backend that gave it.
    pub(crate) fn to_json(&self) -> Result<Value, Error> {
        let mut line = serde_json::to_value(&self.row)
            .map_err(|_| crate::core::local("a routed result could not be encoded"))?;
        if let Some(fields) = line.as_object_mut() {
            fields.insert("route".into(), self.backend.clone().into());
        }
        Ok(line)
    }
}

fn invalid(message: &str) -> Error {
    Error::from_contract(Code::UsageQuestion, message)
}

impl RouteRule {
    /// Read a saved routing rule.
    ///
    /// # Errors
    /// Refuses invalid JSON, another version, routes to unnamed candidates,
    /// a question other than decide and a capability form other than annotate.
    pub(crate) fn from_json(json: &str) -> Result<Self, Error> {
        let rule: Self =
            serde_json::from_str(json).map_err(|_| invalid("invalid routing rule JSON"))?;
        let named = |name: &str| rule.candidates.iter().any(|c| c.backend == name);
        let valid = matches!(rule.question, Question::Decide(_))
            && match &rule.policy {
                Policy::Cascade { low, high } => rule.candidates.len() == 2 && low <= high,
                Policy::Tree {
                    form,
                    tree,
                    fallback,
                    ..
                } => {
                    matches!(**form, Question::Annotate(_))
                        && named(fallback)
                        && leaves(tree, &named)
                }
            };
        if rule.version != RULE_VERSION || rule.candidates.len() < 2 || !valid {
            return Err(invalid("incompatible routing rule"));
        }
        Ok(rule)
    }

    /// Every backend the rule may ask.
    fn backends(&self) -> impl Iterator<Item = &str> {
        let form = match &self.policy {
            Policy::Tree { backend, .. } => Some(backend.as_str()),
            Policy::Cascade { .. } => None,
        };
        self.candidates
            .iter()
            .map(|candidate| candidate.backend.as_str())
            .chain(form)
    }

    /// Pick a backend for each record and ask it the rule's question, with
    /// `open` giving the engine for each backend the rule names, such as
    /// [`named_engine`] for a backend in the local configuration.
    ///
    /// # Errors
    /// Returns setup errors, a candidate whose configured model differs from
    /// the rule's, and call-level failures.
    pub(crate) fn route(
        &self,
        open: &dyn Fn(&str) -> Result<Engine, Error>,
        records: Vec<Value>,
        cancel: &Cancel,
    ) -> Result<Vec<Routed>, Error> {
        let engine = |name: &str, model: &str| {
            let engine = open(name)?;
            if engine.backend().model() != model {
                return Err(invalid(&format!(
                    "the routing rule was fitted with model {model} on backend {name}"
                )));
            }
            Ok(engine)
        };
        let first = self
            .candidates
            .first()
            .ok_or_else(|| invalid("incompatible routing rule"))?;
        let mut answered = vec![None; records.len()];
        let choices = match &self.policy {
            Policy::Cascade { low, high } => {
                let rows = ask(
                    &engine(&first.backend, &first.model)?,
                    &self.question,
                    records.clone(),
                    cancel,
                )?;
                rows.into_iter()
                    .enumerate()
                    .map(|(index, row)| {
                        let p = row.probability().map(crate::Probability::get);
                        if p.is_some_and(|p| p < *low || p > *high) {
                            if let Some(slot) = answered.get_mut(index) {
                                *slot = Some(row);
                            }
                            0
                        } else {
                            1
                        }
                    })
                    .collect::<Vec<_>>()
            }
            Policy::Tree {
                form,
                backend,
                model,
                tree,
                fallback,
            } => {
                let rows = ask(&engine(backend, model)?, form, records.clone(), cancel)?;
                rows.iter()
                    .map(|row| {
                        let name = tree.pick(&probabilities(row)).unwrap_or(fallback);
                        self.candidates
                            .iter()
                            .position(|candidate| candidate.backend == name)
                            .ok_or_else(|| invalid("incompatible routing rule"))
                    })
                    .collect::<Result<Vec<_>, _>>()?
            }
        };
        for (index, candidate) in self.candidates.iter().enumerate() {
            let chosen = choices
                .iter()
                .enumerate()
                .filter(|(at, choice)| {
                    **choice == index && answered.get(*at).is_some_and(Option::is_none)
                })
                .map(|(at, _)| at)
                .collect::<Vec<_>>();
            if chosen.is_empty() {
                continue;
            }
            let sent = chosen
                .iter()
                .filter_map(|at| records.get(*at).cloned())
                .collect();
            let rows = ask(
                &engine(&candidate.backend, &candidate.model)?,
                &self.question,
                sent,
                cancel,
            )?;
            for (at, row) in chosen.into_iter().zip(rows) {
                if let Some(slot) = answered.get_mut(at) {
                    *slot = Some(row);
                }
            }
        }
        answered
            .into_iter()
            .zip(choices)
            .enumerate()
            .map(|(index, (row, choice))| {
                let position = std::num::NonZeroU64::new(index as u64 + 1)
                    .ok_or_else(crate::results::mismatch)?;
                let Some(AnyRow::Decide(row)) = row else {
                    return Err(crate::results::mismatch());
                };
                let backend = self
                    .candidates
                    .get(choice)
                    .map(|candidate| candidate.backend.clone())
                    .ok_or_else(crate::results::mismatch)?;
                Ok(Routed {
                    backend,
                    row: AnyRow::Decide(Row::at_position(row, position)),
                })
            })
            .collect()
    }
}

fn leaves(node: &Node, named: &impl Fn(&str) -> bool) -> bool {
    match node {
        Node::Leaf { route } => named(route),
        Node::Split { below, above, .. } => leaves(below, named) && leaves(above, named),
    }
}

/// Each answered capability question's probability in one form row.
pub(crate) fn probabilities(row: &AnyRow) -> BTreeMap<String, f64> {
    let AnyRow::Annotate(row) = row else {
        return BTreeMap::new();
    };
    let Ok(form) = row.answer() else {
        return BTreeMap::new();
    };
    form.keys()
        .filter_map(|name| {
            let p = form.decide(name).ok()?.probability()?;
            Some((name.to_owned(), p.get()))
        })
        .collect()
}

/// Refuse, before any request, a backend other than its own for a client kept
/// to its own backend.
pub(crate) fn reachable<'a>(
    client: &Engine,
    names: impl IntoIterator<Item = &'a str>,
) -> Result<(), Error> {
    let own = client.backend().name();
    match names.into_iter().find(|name| *name != own) {
        Some(name) if client.own_backend_only => Err(crate::operation::not_allowed(
            crate::core::diagnostic::requirement(
                "backend",
                &format!("only {own}, the backend this client was opened with"),
                name,
            ),
        )),
        _ => Ok(()),
    }
}

/// An engine for configured backend `name` that shares `client`'s accounting
/// and `settings`' batch. A client kept to its own backend gives itself, and
/// no other backend's settings or key is read.
pub(crate) fn candidate(
    client: &Engine,
    settings: &Settings,
    name: &str,
    cancel: &Cancel,
) -> Result<Engine, Error> {
    if client.own_backend_only {
        reachable(client, [name])?;
        return Ok(client.clone().cancel(cancel.clone()));
    }
    named_engine(settings, name, client, cancel)
}

/// An engine for one configured backend that shares the client's accounting
/// and reads its key from the client's key source. Only [`candidate`] calls
/// it, after a limited client's backend check.
fn named_engine(
    settings: &Settings,
    name: &str,
    client: &Engine,
    cancel: &Cancel,
) -> Result<Engine, Error> {
    let variables = std::sync::Arc::clone(&client.variables);
    let mut engine = settings
        .clone()
        .with_backend_name(name)?
        .engine(move |key| variables(key))?;
    engine.account = client.account.clone();
    client.account.set_price(engine.backend_price());
    Ok(engine.cancel(cancel.clone()))
}

/// Ask one question about JSON records through `engine`, in input order.
pub(crate) fn ask(
    engine: &Engine,
    question: &Question,
    records: Vec<Value>,
    cancel: &Cancel,
) -> Result<Vec<AnyRow>, Error> {
    let request = Request::new(question.clone()).with_records(records);
    engine
        .clone()
        .cancel(cancel.clone())
        .open_request(&request, OffsetUnit::CodePoints)?
        .rows()
        .collect()
}
