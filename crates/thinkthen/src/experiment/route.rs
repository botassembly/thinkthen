//! Routing experiments: run or read which candidates answer correctly, ask
//! capability questions, fit a cascade band or a tree, and compare it with
//! each candidate alone and a random mix at the same cost.
use super::spec::{Policy, Route, Spec, read};
use super::store::{Answers, Saved};
use super::{Report, Stage, Step, invalid};
use crate::analysis::{Gold, id_key};
use crate::routing::{self, Candidate, Node, RULE_VERSION, RouteRule};
use crate::{AnyRow, BackendPrice, Cancel, Engine, Error, RecordId, Settings, Status};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// One reviewed record: its answer and, per candidate, whether it was right.
#[derive(Debug)]
struct Case {
    key: String,
    gold: Option<bool>,
    correct: Vec<bool>,
    probability: Option<f64>,
    values: BTreeMap<String, f64>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
struct Score {
    accuracy: f64,
    cost_per_record: f64,
}

/// A routing rule's scores beside each candidate alone and a random mix.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub(crate) struct Fit {
    policy: &'static str,
    training_cases: usize,
    scored_part: &'static str,
    scored_cases: usize,
    rule: Score,
    candidates: BTreeMap<String, Score>,
    random_mix: Mix,
    gain_over_random: f64,
    routes: BTreeMap<String, usize>,
    /// Check-part records the rule sends to a candidate that answers wrong.
    #[serde(skip_serializing_if = "Option::is_none")]
    wrong: Option<Vec<Miss>>,
    rule_definition: RouteRule,
}

/// One scored record the rule routes wrong.
#[derive(Debug, Serialize, schemars::JsonSchema)]
struct Miss {
    id: RecordId,
    gold: Option<bool>,
    routed_to: String,
    /// The candidates that answered it correctly.
    correct: Vec<String>,
    /// The capability questions' yes probabilities.
    capabilities: BTreeMap<String, f64>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
struct Mix {
    accuracy: f64,
    cost_per_record: f64,
    shares: BTreeMap<String, f64>,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
struct Spent {
    dollars: f64,
    records: usize,
}

/// Run one routing experiment step and return its report.
pub(super) fn run(
    spec: &Spec,
    route: &Route,
    step: &Step,
    engine: Option<&Engine>,
    cancel: &Cancel,
) -> Result<Report, Error> {
    if let Some(engine) = engine {
        routing::reachable(engine, route.candidates.iter().map(String::as_str))?;
    }
    let needed = step.needed();
    let table = crate::config::load()?;
    let template = engine.map(|engine| Settings::default().batch(engine.batch_setting()));
    let supplied = route
        .correct
        .as_deref()
        .map(|path| supplied(path, &route.candidates, step))
        .transpose()?;
    let mut totals = Answers {
        rows: Vec::new(),
        asked: 0,
        reused: 0,
        failed: 0,
        questions: BTreeSet::new(),
        whole: true,
        answered: 0,
        stopped: None,
    };
    let mut total_cost = engine.map(|_| 0.0);
    let labels = gold(step)?;
    let mut candidates = Vec::new();
    let mut correct = Vec::new();
    let mut probabilities = BTreeMap::new();
    for name in &route.candidates {
        let (price, configured) = table.priced(name)?;
        let price = price.ok_or_else(|| {
            super::unpriced(&format!(
                "routing needs a configured price for backend {name}"
            ))
        })?;
        if let Some(supplied) = &supplied {
            let BackendPrice::PerCall(per_record) = price else {
                return Err(super::unpriced(
                    "supplied correctness costs each record one call; give each candidate price_per_call",
                ));
            };
            correct.push(
                supplied
                    .iter()
                    .map(|(key, names)| (key.clone(), names.contains(name)))
                    .collect::<BTreeMap<_, _>>(),
            );
            candidates.push((
                Candidate {
                    backend: name.clone(),
                    model: configured.to_owned(),
                },
                per_record,
            ));
            continue;
        }
        let candidate = template
            .as_ref()
            .zip(engine)
            .map(|(template, engine)| routing::candidate(engine, template, name, cancel))
            .transpose()?;
        let stem = format!("candidate-{name}");
        let cost_file = step.work.join(format!("{stem}-cost.json"));
        let mut saved = Saved::read(
            &step.work,
            &stem,
            &route.question,
            spec.records(),
            candidate.as_ref(),
        )?;
        let manifest = spec.manifest(&route.question, saved.backend, saved.model.clone())?;
        let model = saved.model.clone();
        let cost_key = saved.cost_key(&manifest)?;
        let what = format!("backend {name}");
        measure(&cost_file, cost_key.as_deref(), &mut saved, engine, &what)?;
        let before = candidate.as_ref().map(Engine::usage);
        let answers = saved.complete(
            spec.records(),
            &manifest,
            &needed,
            candidate.as_ref(),
            cancel,
        )?;
        let after = candidate.as_ref().map(Engine::settled_usage);
        // A step cut short records what its answered records cost before it
        // returns its error, so the next step asks only the rest.
        let per_record = (answers.asked > 0)
            .then(|| measured(price, before, after, name))
            .transpose()
            .and_then(|dollars| {
                let dollars = dollars.map(|dollars| total(&mut total_cost, dollars));
                spent(&cost_file, cost_key.as_deref(), dollars, &answers)
            });
        let answers = answers.finished()?;
        let per_record = per_record?;
        let mut right = BTreeMap::new();
        for row in &answers.rows {
            let Some(key) = row.id().map(id_key).transpose()? else {
                continue;
            };
            if candidates.is_empty()
                && let Some(p) = row.probability()
            {
                probabilities.insert(key.clone(), p.get());
            }
            let is_right = labels
                .get(&key)
                .is_some_and(|gold| answer(row) == Some(*gold));
            right.insert(key, is_right);
        }
        correct.push(right);
        candidates.push((
            Candidate {
                backend: name.clone(),
                model,
            },
            per_record,
        ));
        add(&mut totals, answers);
    }
    let mut values = BTreeMap::new();
    let mut overhead = 0.0;
    let policy_form = match &route.policy {
        Policy::Tree { form, depth } => {
            let mut saved = Saved::read(&step.work, "capabilities", form, spec.records(), engine)?;
            let manifest = spec.manifest(form, saved.backend, saved.model.clone())?;
            let model = saved.model.clone();
            let cost_key = saved.cost_key(&manifest)?;
            // The rule pays for its whole capability form on every record, so
            // that cost is part of what it is compared at.
            let cost_file = step.work.join("capabilities-cost.json");
            let what = "the capability questions";
            measure(&cost_file, cost_key.as_deref(), &mut saved, engine, what)?;
            let price = engine
                .map(|engine| {
                    engine.backend_price().ok_or_else(|| {
                        super::unpriced(
                            "routing needs a configured price for the capability backend",
                        )
                    })
                })
                .transpose()?;
            let before = engine.map(Engine::usage);
            let answers = saved.complete(spec.records(), &manifest, &needed, engine, cancel)?;
            let cost = price
                .filter(|_| answers.asked > 0)
                .map(|price| {
                    measured(
                        price,
                        before,
                        engine.map(Engine::settled_usage),
                        "capabilities",
                    )
                })
                .transpose()
                .and_then(|dollars| {
                    let dollars = dollars.map(|dollars| total(&mut total_cost, dollars));
                    spent(&cost_file, cost_key.as_deref(), dollars, &answers)
                });
            let answers = answers.finished()?;
            overhead = cost?;
            for row in &answers.rows {
                if let Some(key) = row.id().map(id_key).transpose()? {
                    values.insert(key, routing::probabilities(row));
                }
            }
            add(&mut totals, answers);
            let name = engine
                .map(|engine| engine.backend().name().to_owned())
                .or_else(|| backend_name(&step.work))
                .ok_or_else(|| {
                    super::online("the capability backend is unknown; run online once")
                })?;
            remember(&step.work, &name)?;
            Some((form.clone(), name, model, *depth))
        }
        Policy::Cascade => None,
    };
    let costs = candidates.iter().map(|(_, cost)| *cost).collect::<Vec<_>>();
    let case = |key: &String| Case {
        key: key.clone(),
        gold: labels.get(key).copied(),
        correct: correct
            .iter()
            .map(|right| right.get(key).copied().unwrap_or(false))
            .collect(),
        probability: probabilities.get(key).copied(),
        values: values.get(key).cloned().unwrap_or_default(),
    };
    let part = |groups: &[Vec<String>]| groups.iter().flatten().map(case).collect::<Vec<_>>();
    let training = part(&step.parts.training);
    let (scored_part, scored) = match step.stage {
        Stage::Run => ("check", part(&step.parts.check)),
        Stage::Freeze => ("held_out", part(&step.parts.held_out)),
    };
    let tolerance = route.tolerance;
    let names = candidates
        .iter()
        .map(|(candidate, _)| candidate.backend.clone())
        .collect::<Vec<_>>();
    let policy = match policy_form {
        None => {
            let (low, high) = cascade(&training, &costs, tolerance);
            routing::Policy::Cascade { low, high }
        }
        Some((form, backend, model, depth)) => {
            let all = training.iter().collect::<Vec<_>>();
            let fallback = leaf(&all, &costs, tolerance);
            let complete = training
                .iter()
                .filter(|case| case.values.len() == form_size(&form))
                .collect::<Vec<_>>();
            routing::Policy::Tree {
                tree: grow(&complete, &costs, tolerance, depth, &names),
                fallback: names.get(fallback).cloned().unwrap_or_default(),
                form: Box::new(form),
                backend,
                model,
            }
        }
    };
    let rule = RouteRule {
        version: RULE_VERSION,
        question: route.question.clone(),
        candidates: candidates
            .into_iter()
            .map(|(candidate, _)| candidate)
            .collect(),
        policy,
    };
    let mut report = step.report(&totals);
    report.cost = total_cost;
    if !step.scores(&report) {
        return Ok(report);
    }
    report.rule_file = step.claim(step.stage_rule(&rule)?)?;
    let fit = score(
        &rule,
        training.len(),
        scored_part,
        &scored,
        &costs,
        overhead,
        &names,
    )?;
    report.fit = Some(super::Fit::Route(Box::new(fit)));
    Ok(report)
}

/// Dollars spent between two usage readings of one engine that its attempts
/// priced, and whether they priced every attempt. A retried attempt without a
/// token count leaves the answers' own cost known, so the fit can go on.
fn measured(
    price: BackendPrice,
    before: Option<crate::Usage>,
    after: Option<crate::Usage>,
    name: &str,
) -> Result<(f64, bool), Error> {
    before
        .zip(after)
        .and_then(|(before, after)| price.between(&before, &after))
        .ok_or_else(|| invalid(&format!("the cost of backend {name} could not be measured")))
}

/// Add measured dollars to the run's total, which becomes unknown once any
/// attempt went unpriced, and return the priced dollars.
fn total(total: &mut Option<f64>, (dollars, whole): (f64, bool)) -> f64 {
    *total = total.filter(|_| whole).map(|sum| sum + dollars);
    dollars
}

fn add(totals: &mut Answers, answers: Answers) {
    totals.asked += answers.asked;
    totals.reused += answers.reused;
    totals.failed += answers.failed;
    totals.questions.extend(answers.questions);
}

fn form_size(form: &crate::Question) -> usize {
    match form {
        crate::Question::Annotate(form) => form.questions().len(),
        _ => 0,
    }
}

fn answer(row: &AnyRow) -> Option<bool> {
    match row {
        AnyRow::Decide(row) if row.status() == Status::Answered => row.answer().ok(),
        _ => None,
    }
}

fn gold(step: &Step) -> Result<BTreeMap<String, bool>, Error> {
    let mut labels = BTreeMap::new();
    for label in &step.labels {
        if let Some(Gold::Boolean(gold)) = label.gold {
            labels.insert(id_key(&label.case_id)?, gold);
        }
    }
    Ok(labels)
}

/// Which candidates the agent says answered each record correctly. Every name
/// must be a candidate and every record the step fits or scores must have
/// exactly one line, since any slip would count as a wrong answer.
fn supplied(
    path: &Path,
    candidates: &[String],
    step: &Step,
) -> Result<BTreeMap<String, BTreeSet<String>>, Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Line {
        id: RecordId,
        correct: BTreeSet<String>,
    }
    let mut lines = BTreeMap::new();
    for text in read(path)?.lines().filter(|line| !line.trim().is_empty()) {
        let line: Line = serde_json::from_str(text).map_err(|_| {
            super::in_file(
                path,
                &invalid("each correctness line needs an id and a correct list of backend names"),
            )
        })?;
        if let Some(name) = line.correct.iter().find(|name| !candidates.contains(name)) {
            return Err(super::in_file(
                path,
                &invalid(&format!(
                    "the correctness file names backend {name}, which is not a candidate"
                )),
            ));
        }
        // Two lines for one record, such as two grading files joined, would
        // let their order decide the rule.
        let key = id_key(&line.id)?;
        if lines.insert(key.clone(), line.correct).is_some() {
            return Err(super::in_file(
                path,
                &invalid(&format!(
                    "the correctness file has a second line for record {key}"
                )),
            ));
        }
    }
    let scored = match step.stage {
        Stage::Run => &step.parts.check,
        Stage::Freeze => &step.parts.held_out,
    };
    if let Some(key) = step
        .parts
        .training
        .iter()
        .chain(scored)
        .flatten()
        .find(|key| !lines.contains_key(*key))
    {
        return Err(super::in_file(
            path,
            &invalid(&format!(
                "the correctness file has no line for record {key}"
            )),
        ));
    }
    Ok(lines)
}

/// Routing costs measured so far, by key.
fn costs(path: &Path) -> Result<BTreeMap<String, Spent>, Error> {
    match read(path) {
        Ok(text) => {
            serde_json::from_str(&text).map_err(|_| invalid("a saved candidate cost is not valid"))
        }
        Err(_) if !path.exists() => Ok(BTreeMap::new()),
        Err(error) => Err(error),
    }
}

/// A cost is measured only on steps that ask every question for the records
/// they ask. Until `key` has one, an online step asks the whole question or
/// form again, reusing no saved answer, and an offline step is refused.
fn measure(
    path: &Path,
    key: Option<&str>,
    saved: &mut Saved,
    engine: Option<&Engine>,
    what: &str,
) -> Result<(), Error> {
    let costs = costs(path)?;
    if key
        .and_then(|key| costs.get(key))
        .is_some_and(|spent| spent.records > 0)
    {
        return Ok(());
    }
    if engine.is_none() {
        return Err(super::online(&format!(
            "the cost of {what} has not been measured for this question and service; run the experiment online once to ask it whole"
        )));
    }
    saved.forget();
    Ok(())
}

/// Dollars per record measured on this candidate's runs, kept across steps
/// under `key`, the service, model and question whose answers are in use, so
/// a candidate moved to another service is not averaged with the first.
/// `dollars` are recorded only from a step that asked every question of the
/// records it asked, over the records answered in full, so a partly asked
/// form never counts and a step cut short still leaves its cost.
fn spent(
    path: &Path,
    key: Option<&str>,
    dollars: Option<f64>,
    answers: &Answers,
) -> Result<f64, Error> {
    let mut totals = costs(path)?;
    let mut total = key.and_then(|key| totals.remove(key)).unwrap_or_default();
    let dollars = dollars.filter(|_| answers.whole && answers.answered > 0);
    if let (Some(key), Some(dollars)) = (key, dollars) {
        total.dollars += dollars;
        total.records += answers.answered;
        totals.insert(key.to_owned(), total);
        super::store::replace_json(path, &totals)?;
    }
    if total.records == 0 {
        return Err(super::online(
            "a routing cost has not been measured yet; run the experiment online",
        ));
    }
    Ok(total.dollars / total.records as f64)
}

fn remember(work: &Path, name: &str) -> Result<(), Error> {
    super::store::replace_json(&work.join("capabilities-backend.json"), &name)
}

fn backend_name(work: &Path) -> Option<String> {
    serde_json::from_str(&read(&work.join("capabilities-backend.json")).ok()?).ok()
}

/// The cheapest candidate within `tolerance` of the best accuracy on `cases`.
fn leaf(cases: &[&Case], costs: &[f64], tolerance: f64) -> usize {
    let n = cases.len().max(1) as f64;
    let accuracy = |index: usize| {
        cases
            .iter()
            .filter(|case| case.correct.get(index).copied().unwrap_or(false))
            .count() as f64
            / n
    };
    let best = (0..costs.len()).map(accuracy).fold(0.0, f64::max);
    (0..costs.len())
        .filter(|index| accuracy(*index) >= best - tolerance - 1e-12)
        .min_by(|a, b| {
            let cost = |index: &usize| costs.get(*index).copied().unwrap_or(f64::INFINITY);
            cost(a)
                .total_cmp(&cost(b))
                .then(accuracy(*b).total_cmp(&accuracy(*a)))
        })
        .unwrap_or(0)
}

/// Correct answers and cost if every case goes to its leaf's candidate.
fn value(cases: &[&Case], costs: &[f64], tolerance: f64) -> (usize, f64) {
    let index = leaf(cases, costs, tolerance);
    let correct = cases
        .iter()
        .filter(|case| case.correct.get(index).copied().unwrap_or(false))
        .count();
    (
        correct,
        costs.get(index).copied().unwrap_or(0.0) * cases.len() as f64,
    )
}

/// Grow a tree that splits only when a split answers more cases right, or as
/// many for less.
fn grow(cases: &[&Case], costs: &[f64], tolerance: f64, depth: usize, names: &[String]) -> Node {
    let here = value(cases, costs, tolerance);
    let route = || Node::Leaf {
        route: names
            .get(leaf(cases, costs, tolerance))
            .cloned()
            .unwrap_or_default(),
    };
    if depth == 0 || cases.len() < 2 {
        return route();
    }
    let mut best: Option<(usize, f64, String, f64)> = None;
    let questions = cases
        .first()
        .map(|case| case.values.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    for question in questions {
        let mut points = cases
            .iter()
            .filter_map(|case| case.values.get(&question).copied())
            .collect::<Vec<_>>();
        points.sort_by(f64::total_cmp);
        points.dedup();
        for pair in points.windows(2) {
            let [low, high] = pair else { continue };
            let at = (low + high) / 2.0;
            let (below, above): (Vec<&Case>, Vec<&Case>) = cases
                .iter()
                .copied()
                .partition(|case| case.values.get(&question).is_some_and(|value| *value < at));
            let (left, right) = (
                value(&below, costs, tolerance),
                value(&above, costs, tolerance),
            );
            let (correct, cost) = (left.0 + right.0, left.1 + right.1);
            let better = best
                .as_ref()
                .is_none_or(|(c, k, _, _)| (correct, -cost) > (*c, -k));
            if better {
                best = Some((correct, cost, question.clone(), at));
            }
        }
    }
    match best {
        Some((correct, cost, question, at)) if (correct, -cost) > (here.0, -here.1) => {
            let (below, above): (Vec<&Case>, Vec<&Case>) = cases
                .iter()
                .copied()
                .partition(|case| case.values.get(&question).is_some_and(|value| *value < at));
            Node::Split {
                below: Box::new(grow(&below, costs, tolerance, depth - 1, names)),
                above: Box::new(grow(&above, costs, tolerance, depth - 1, names)),
                question,
                at,
            }
        }
        _ => route(),
    }
}

/// The cheapest band on the first candidate's probability within `tolerance`
/// of the best training accuracy; records in the band go to the second.
fn cascade(cases: &[Case], costs: &[f64], tolerance: f64) -> (f64, f64) {
    let [first, second] = [0, 1].map(|index| costs.get(index).copied().unwrap_or(0.0));
    let n = cases.len().max(1) as f64;
    let bands = (0..=10)
        .flat_map(|low| (10..=20).map(move |high| (f64::from(low) / 20.0, f64::from(high) / 20.0)))
        .map(|(low, high)| {
            let (mut right, mut sent) = (0, 0);
            for case in cases {
                let inside = case.probability.is_none_or(|p| p >= low && p <= high);
                sent += usize::from(inside);
                right += usize::from(
                    case.correct
                        .get(usize::from(inside))
                        .copied()
                        .unwrap_or(false),
                );
            }
            let cost = first + second * sent as f64 / n;
            (low, high, right as f64 / n, cost)
        })
        .collect::<Vec<_>>();
    let best = bands.iter().map(|band| band.2).fold(0.0, f64::max);
    bands
        .into_iter()
        .filter(|band| band.2 >= best - tolerance - 1e-12)
        .min_by(|a, b| {
            a.3.total_cmp(&b.3)
                .then(b.2.total_cmp(&a.2))
                .then((a.1 - a.0).total_cmp(&(b.1 - b.0)))
        })
        .map_or((0.5, 0.5), |(low, high, _, _)| (low, high))
}

fn score(
    rule: &RouteRule,
    training_cases: usize,
    scored_part: &'static str,
    cases: &[Case],
    costs: &[f64],
    overhead: f64,
    names: &[String],
) -> Result<Fit, Error> {
    let n = cases.len().max(1) as f64;
    let choose = |case: &Case| -> Vec<usize> {
        match &rule.policy {
            routing::Policy::Cascade { low, high } => {
                let second = case.probability.is_none_or(|p| p >= *low && p <= *high);
                if second { vec![0, 1] } else { vec![0] }
            }
            routing::Policy::Tree { tree, fallback, .. } => {
                let name = tree.pick(&case.values).unwrap_or(fallback);
                names
                    .iter()
                    .position(|candidate| candidate == name)
                    .into_iter()
                    .collect()
            }
        }
    };
    let mut right = 0;
    let mut wrong = Vec::new();
    let mut spent = 0.0;
    let mut routes = names
        .iter()
        .map(|name| (name.clone(), 0))
        .collect::<BTreeMap<_, _>>();
    for case in cases {
        let path = choose(case);
        let Some(&last) = path.last() else {
            return Err(invalid("the routing rule names an unknown candidate"));
        };
        if case.correct.get(last).copied().unwrap_or(false) {
            right += 1;
        } else {
            wrong.push(Miss {
                id: serde_json::from_str(&case.key)
                    .map_err(|_| invalid("the case identity could not be read"))?,
                gold: case.gold,
                routed_to: names.get(last).cloned().unwrap_or_default(),
                correct: names
                    .iter()
                    .zip(&case.correct)
                    .filter(|(_, right)| **right)
                    .map(|(name, _)| name.clone())
                    .collect(),
                capabilities: case.values.clone(),
            });
        }
        spent += overhead
            + path
                .iter()
                .filter_map(|index| costs.get(*index))
                .sum::<f64>();
        if let Some(count) = names.get(last).and_then(|name| routes.get_mut(name)) {
            *count += 1;
        }
    }
    let alone = (0..names.len())
        .map(|index| {
            let accuracy = cases
                .iter()
                .filter(|case| case.correct.get(index).copied().unwrap_or(false))
                .count() as f64
                / n;
            (accuracy, costs.get(index).copied().unwrap_or(0.0))
        })
        .collect::<Vec<_>>();
    let rule_score = Score {
        accuracy: right as f64 / n,
        cost_per_record: spent / n,
    };
    let random_mix = mix(&alone, rule_score.cost_per_record, names);
    Ok(Fit {
        policy: match rule.policy {
            routing::Policy::Cascade { .. } => "cascade",
            routing::Policy::Tree { .. } => "tree",
        },
        training_cases,
        scored_part,
        scored_cases: cases.len(),
        gain_over_random: rule_score.accuracy - random_mix.accuracy,
        rule: rule_score,
        candidates: names
            .iter()
            .cloned()
            .zip(alone.iter().map(|&(accuracy, cost_per_record)| Score {
                accuracy,
                cost_per_record,
            }))
            .collect(),
        random_mix,
        routes,
        wrong: (scored_part == "check").then_some(wrong),
        rule_definition: rule.clone(),
    })
}

/// The best expected accuracy of a random choice between two candidates that
/// costs at most `budget` per record on average. A mix may spend less, so a
/// rule that costs more than every candidate still meets the best one.
fn mix(alone: &[(f64, f64)], budget: f64, names: &[String]) -> Mix {
    let mut best = Mix {
        accuracy: 0.0,
        cost_per_record: 0.0,
        shares: BTreeMap::new(),
    };
    let mut found = false;
    for (i, &(accuracy_i, cost_i)) in alone.iter().enumerate() {
        if cost_i > budget + 1e-12 {
            continue;
        }
        for (j, &(accuracy_j, cost_j)) in alone.iter().enumerate() {
            // i alone, or i mixed with a dearer j.
            if j != i && cost_j <= cost_i {
                continue;
            }
            // The share of j that spends the budget, or all of i when j alone fits.
            let share = if i == j {
                0.0
            } else {
                ((budget - cost_i) / (cost_j - cost_i)).min(1.0)
            };
            let accuracy = (1.0 - share) * accuracy_i + share * accuracy_j;
            if !found || accuracy > best.accuracy {
                found = true;
                let mut shares = BTreeMap::new();
                for (index, part) in [(i, 1.0 - share), (j, share)] {
                    if let Some(name) = names.get(index).filter(|_| part > 0.0) {
                        *shares.entry(name.clone()).or_insert(0.0) += part;
                    }
                }
                best = Mix {
                    accuracy,
                    cost_per_record: (1.0 - share) * cost_i + share * cost_j,
                    shares,
                };
            }
        }
    }
    best
}
