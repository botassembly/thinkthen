//! Side-question experiments: one spec file, saved answers, a fit or an
//! agent's eval program, and a held-out part scored once.
mod program;
mod route;
mod spec;
mod store;

use crate::analysis::{self, AuditOptions, SavedRun};
use crate::files::new_output::Staged;
use crate::{Cancel, Code, Engine, Error, Usage};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use spec::Spec;

/// One step of one experiment file: what the `experiment` operation and
/// `thinkthen experiment` both run.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    /// `run` fits on the training part and scores the check part; `freeze`
    /// scores the held-out part once.
    pub(crate) action: Stage,
    /// The experiment JSON file. Answers are saved in a folder beside it named
    /// for the file without its extension, such as `refund.experiment` for
    /// `refund.json`.
    pub(crate) spec: PathBuf,
    /// Use only saved answers and make no model call.
    #[serde(default)]
    pub(crate) offline: bool,
    /// Allow the experiment's eval program to run.
    #[serde(default)]
    pub(crate) allow_shell: bool,
}

impl Request {
    /// The engine the step asks with: none offline, otherwise the client's.
    pub(crate) fn engine(
        &self,
        client: impl FnOnce() -> Result<Engine, Error>,
    ) -> Result<Option<Engine>, Error> {
        if self.offline {
            Ok(None)
        } else {
            client().map(Some)
        }
    }
}

/// Which experiment step to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Stage {
    /// Fit on the training part and score the check part.
    Run,
    /// Score the held-out part once with the current question list.
    Freeze,
}

/// The finished step's report and whether any record failed.
#[derive(Debug)]
pub(crate) struct Outcome {
    pub(crate) report: Report,
    /// Read by `thinkthen experiment` for its exit status; the general call
    /// returns the report alone.
    #[cfg_attr(
        not(feature = "command"),
        expect(dead_code, reason = "only the command reads it")
    )]
    pub(crate) failed: bool,
}

/// The one result of an experiment step.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub(crate) struct Report {
    /// `thinkthen.experiment/1`.
    kind: &'static str,
    /// `run` or `freeze`.
    pub(crate) stage: &'static str,
    pub(crate) parts: PartCounts,
    /// Records asked in this step.
    pub(crate) asked: usize,
    /// The questions asked in this step, when it asked only some of them.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub(crate) asked_questions: std::collections::BTreeSet<String>,
    /// Records answered from saved answers.
    pub(crate) reused: usize,
    /// Records whose answer failed; a step with any scores nothing.
    pub(crate) failed: usize,
    /// The step's own requests and tokens: none of another call's on the client.
    pub(crate) usage: Usage,
    /// Dollars at the configured price; null when none is configured or it
    /// could not price every attempt.
    pub(crate) cost: Option<f64>,
    /// The fitted rule's scores on the check part, or on the held-out part
    /// when frozen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) fit: Option<Fit>,
    /// What the eval program printed, as it printed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) eval: Option<serde_json::Value>,
    /// The frozen rule's file, beside the experiment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) rule_file: Option<PathBuf>,
}

/// Reviewed records in each part of the split.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub(crate) struct PartCounts {
    training: usize,
    check: usize,
    held_out: usize,
}

/// A fitted rule's scores: side questions combined, or a routing rule.
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub(crate) enum Fit {
    /// Side questions combined with the main question.
    Side(Box<analysis::SideScore>),
    /// A routing rule compared with each candidate alone.
    Route(Box<route::Fit>),
    /// Side questions combined with a main question that chooses.
    Choice(Box<analysis::ChoiceScore>),
}

/// The experiment file, or a file it names, is not valid.
pub(crate) fn invalid(message: &str) -> Error {
    Error::from_contract(Code::UsageExperiment, message)
}

/// `error`, found in the file at `path`, with the file named first.
pub(crate) fn in_file(path: &Path, error: &Error) -> Error {
    Error::from_contract(
        error.code(),
        format!("{}: {}", path.display(), error.message()),
    )
}

/// The step needs answers or costs only an online step can make.
pub(crate) fn online(message: &str) -> Error {
    Error::from_contract(Code::UsageSavedAnswers, message)
}

/// A routing candidate's price is needed and not configured.
pub(crate) fn unpriced(message: &str) -> Error {
    Error::from_contract(Code::UsagePrice, message)
}

/// The refusal of a held-out part already claimed, naming where that was
/// recorded and whether the freeze that claimed it finished scoring.
pub(crate) fn spent(record: &Path) -> Error {
    let claimed = std::fs::read(record)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .is_some_and(|value| value.get("scored") == Some(&serde_json::Value::Bool(false)));
    let how = if claimed {
        "a freeze claimed it but did not finish scoring"
    } else {
        "it was already scored"
    };
    Error::from_contract(
        Code::UsageHeldOutSpent,
        format!(
            "the held-out part is spent: {how}, as recorded in {}; a new held-out part needs new reviewed records",
            record.display()
        ),
    )
}

/// Run one experiment step. Without an engine, only saved answers are used.
///
/// # Errors
/// Refuses invalid specs, records carrying reviewed answers, missing saved
/// answers in offline mode, an eval program without permission and a second
/// held-out score for the same split.
pub(crate) fn execute(
    request: &Request,
    engine: Option<&Engine>,
    cancel: &Cancel,
) -> Result<Outcome, Error> {
    let (path, stage) = (request.spec.as_path(), request.action);
    let spec = Spec::read(path)?;
    if let (Some(program), false) = (spec.program(), request.allow_shell) {
        return Err(Error::from_contract(
            Code::UsageShell,
            format!(
                "the eval program runs only when allowed (allow_shell, or --allow-shell on the command line): {program:?}"
            ),
        ));
    }
    let work = spec.work_directory(path)?;
    let step = Step::prepare(&spec, &work, stage)?;
    // The step's usage and cost count only its own requests, and its waits for them to end
    // wait for no other call: not the one running this step, nor another open on the client.
    let engine = engine.map(Engine::for_operation);
    let engine = engine.as_ref();
    let mut report = if let Some(route) = spec.route() {
        route::run(&spec, route, &step, engine, cancel)?
    } else {
        side(&spec, &step, engine, cancel)?
    };
    // Usage is filled in once, so the record of a freeze is the report returned.
    report.usage = engine.map(Engine::settled_usage).unwrap_or_default();
    if stage == Stage::Freeze && report.failed == 0 {
        for lock in &step.frozen {
            store::replace_json(lock, &report)?;
        }
    }
    Ok(Outcome {
        failed: report.failed > 0,
        report,
    })
}

/// The labels, split and parts one step works on, and where a freeze is recorded.
#[derive(Debug)]
pub(crate) struct Step {
    pub(crate) stage: Stage,
    pub(crate) work: PathBuf,
    pub(crate) labels: Vec<analysis::GoldCase>,
    pub(crate) split: analysis::Split,
    pub(crate) parts: analysis::Parts,
    pub(crate) held_key: String,
    /// Where this held-out part is recorded as scored: beside each label file
    /// and in the user's state folder, so neither a copied label file nor a
    /// copied experiment folder can score it again.
    frozen: Vec<PathBuf>,
}

impl Step {
    fn prepare(spec: &Spec, work: &Path, stage: Stage) -> Result<Self, Error> {
        let inventory = spec.manifest(
            spec.question(),
            crate::BackendName::Stub,
            "none".into(),
            None,
        )?;
        let labels = spec.labels(&inventory)?;
        let split = spec.split();
        let parts = analysis::parts(&inventory, labels.clone(), &split, AuditOptions::default())?;
        // Experiments frozen before the record moved kept it beside their answers.
        let earlier = work.join(format!(
            "frozen-{}.json",
            held_key(&parts.held_out, &inventory.label_identity()?)?
        ));
        let held_key = held_key(&parts.held_out, &spec.label_identity()?)?;
        let name = format!("{held_key}.json");
        let frozen = spec
            .label_files()
            .iter()
            .map(|labels| frozen_directory(labels))
            .chain(crate::config::state_directory().map(|state| state.join("frozen")))
            .map(|directory| directory.join(&name))
            .collect::<Vec<_>>();
        if stage == Stage::Freeze
            && let Some(record) = std::iter::once(&earlier)
                .chain(&frozen)
                .find(|record| record.exists())
        {
            return Err(spent(record));
        }
        Ok(Self {
            stage,
            work: work.to_owned(),
            labels,
            split,
            parts,
            held_key,
            frozen,
        })
    }

    /// Reviewed case keys this step may ask about and score.
    pub(crate) fn needed(&self) -> std::collections::BTreeSet<String> {
        let parts = &self.parts;
        parts
            .training
            .iter()
            .chain(&parts.check)
            .chain(
                (self.stage == Stage::Freeze)
                    .then_some(&parts.held_out)
                    .into_iter()
                    .flatten(),
            )
            .flatten()
            .cloned()
            .collect()
    }

    pub(crate) fn report(&self, answers: &store::Answers) -> Report {
        let parts = &self.parts;
        Report {
            kind: "thinkthen.experiment/1",
            stage: match self.stage {
                Stage::Run => "run",
                Stage::Freeze => "freeze",
            },
            parts: PartCounts {
                training: parts.training.iter().map(Vec::len).sum(),
                check: parts.check.iter().map(Vec::len).sum(),
                held_out: parts.held_out.iter().map(Vec::len).sum(),
            },
            asked: answers.asked,
            asked_questions: answers.questions.clone(),
            reused: answers.reused,
            failed: answers.failed,
            usage: Usage::default(),
            cost: None,
            fit: None,
            eval: None,
            rule_file: None,
        }
    }

    /// Whether this step goes on to scoring: a freeze in which a record
    /// failed scores nothing, so a later freeze can ask it again.
    pub(crate) const fn scores(&self, report: &Report) -> bool {
        !matches!(self.stage, Stage::Freeze) || report.failed == 0
    }

    /// Claim the held-out part just before its answers are scored, after
    /// every check that needs none of them, so a failed scoring or a
    /// concurrent freeze cannot take a second look. Only the freeze that wins
    /// the claim publishes its staged rule, and the path it is published at
    /// is returned. Claiming and publishing are one step: if a claim cannot
    /// be recorded everywhere or the rule cannot be put in place, this
    /// freeze's own claims are withdrawn, leaving the part unspent.
    pub(crate) fn claim(&self, rule: Option<Staged>) -> Result<Option<PathBuf>, Error> {
        if self.stage != Stage::Freeze {
            return Ok(None);
        }
        let mut made = Vec::new();
        let placed = self
            .frozen
            .iter()
            .try_for_each(|lock| {
                claim_one(lock)?;
                made.push(lock);
                Ok::<_, Error>(())
            })
            .and_then(|()| rule.map(Staged::publish).transpose());
        if placed.is_err() {
            for lock in made {
                let _ = std::fs::remove_file(lock);
            }
        }
        placed
    }

    /// At freeze, write the rule beside the experiment before the claim, so a
    /// disk error leaves the held-out part unspent. It replaces
    /// `rule-KEY.json`, named for this held-out part, only once claimed.
    pub(crate) fn stage_rule(&self, rule: &impl Serialize) -> Result<Option<Staged>, Error> {
        if self.stage != Stage::Freeze {
            return Ok(None);
        }
        let path = self.work.join(format!("rule-{}.json", self.held_key));
        let mut bytes = serde_json::to_vec(rule).map_err(|_| store::unencoded())?;
        bytes.push(b'\n');
        Staged::write(&path, &bytes).map(Some)
    }
}

/// Record one claim on the held-out part; an existing record refuses it.
fn claim_one(lock: &Path) -> Result<(), Error> {
    if let Some(directory) = lock.parent() {
        std::fs::create_dir_all(directory)
            .map_err(|error| crate::files::new_output::file_error(directory, &error))?;
    }
    store::create(
        lock,
        &serde_json::json!({"stage": "freeze", "scored": false}),
    )
}

fn side(
    spec: &Spec,
    step: &Step,
    engine: Option<&Engine>,
    cancel: &Cancel,
) -> Result<Report, Error> {
    let question = spec.question();
    let saved = store::Saved::read(&step.work, "rows", question, spec.records(), engine)?;
    let manifest = spec.manifest(
        question,
        saved.backend,
        saved.model.clone(),
        saved.service_identity.clone(),
    )?;
    let labels = step.labels.clone();
    let answers = saved
        .complete(spec.records(), &manifest, &step.needed(), engine, cancel)?
        .finished()?;
    let mut report = step.report(&answers);
    report.cost = engine
        .and_then(Engine::backend_price)
        .and_then(|price| price.cost(&engine.map(Engine::settled_usage).unwrap_or_default()));
    let run = SavedRun {
        manifest,
        rows: answers.rows,
    };
    if !step.scores(&report) {
        return Ok(report);
    }
    let freeze = step.stage == Stage::Freeze;
    if let Some(program) = spec.program() {
        let started = program::start(program, spec.directory())?;
        let lines = program::lines(&run, &labels, &step.parts, freeze)?;
        step.claim(None)?;
        report.eval = Some(started.finish(lines, cancel)?);
    } else {
        let part = if freeze {
            analysis::SidePart::HeldOut
        } else {
            analysis::SidePart::Check
        };
        let (main, split, options) = (spec.main(), &step.split, AuditOptions::default());
        let fit = if spec.choice().is_some() {
            let fitted = analysis::fit_choice_rule(run, labels, main, split, options)?;
            report.rule_file = step.claim(step.stage_rule(fitted.rule())?)?;
            Fit::Choice(Box::new(fitted.score(split, part, spec.negligible())?))
        } else {
            let fitted = analysis::fit_side_rule(
                run,
                labels,
                main,
                split,
                options,
                spec.hard_stops().to_vec(),
            )?;
            report.rule_file = step.claim(step.stage_rule(fitted.rule())?)?;
            Fit::Side(Box::new(fitted.score(split, part, spec.negligible())?))
        };
        report.fit = Some(fit);
    }
    Ok(report)
}

pub(crate) fn encode(value: &impl Serialize) -> Result<serde_json::Value, Error> {
    serde_json::to_value(value)
        .map_err(|_| crate::core::local("the experiment report could not be encoded"))
}

/// A short stable name for the held-out cases and the labels that grade them.
fn held_key(held_out: &[Vec<String>], label_identity: &str) -> Result<String, Error> {
    let mut cases = held_out.iter().flatten().collect::<Vec<_>>();
    cases.sort_unstable();
    let key = crate::contract_driver::hash_identity(&(label_identity, cases))?;
    Ok(key.chars().take(16).collect())
}

/// The folder beside the label file that records each scored held-out part,
/// so a copied or renamed experiment file cannot score one again.
fn frozen_directory(labels: &Path) -> PathBuf {
    labels.with_extension("frozen")
}
