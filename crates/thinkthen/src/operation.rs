//! The general call: one request names an operation, and every result is JSON.
//!
//! ```
//! use thinkthen::{BackendName, Language, OffsetUnit, Settings, Step};
//!
//! let request = r#"{"operation": "ask", "question": {"function": "decide", "question": "Ready?"},
//!     "records": ["Ready to ship."]}"#;
//! let client = || Settings::default().with_backend(BackendName::Stub).engine(|_| None);
//! let mut call = thinkthen::call(request, client, Language::Rust, OffsetUnit::Utf8)?;
//! call.end_input();
//! let mut results = Vec::new();
//! while let Step::Result(result) = call.next_step()? {
//!     results.push(result);
//! }
//! assert_eq!(results.len(), 1);
//! assert_eq!(results[0]["function"], "decide");
//! # Ok::<(), thinkthen::Error>(())
//! ```
use crate::analysis::{AuditRequest, DiffRequest, Rule, RunRequest};
use crate::contract_driver::driver::{Driver, Event};
use crate::contract_driver::{KeptRows, keeps};
use crate::core::diagnostic;
use crate::experiment;
use crate::results::{AnnotationEntry, AnyRow};
use crate::retry::CancelWake;
use crate::routing::{RouteRequest, Routing};
use crate::usage::{Account, ActiveCall};
use crate::{
    Cancel, Code, Engine, Error, ErrorKind, FunctionName, Hint, Image, Language, OffsetUnit,
    Question, Record, Request,
};
use serde_json::Value;
use serde_json::value::RawValue;
use std::collections::VecDeque;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

mod allowed;
mod local;
pub use allowed::Allowed;
pub(crate) use allowed::not_allowed;

/// What a call that streams rows gives next; a failed record is still a row.
#[cfg(feature = "layer")]
#[non_exhaustive]
#[derive(Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "the 208-byte row crosses a bounded queue without a per-row allocation"
)]
pub enum RowEvent {
    /// An independently owned canonical row.
    Row(AnyRow),
    /// An input slot is reserved until send or end_input.
    NeedsInput,
    /// Completion, including after record failures.
    Finished,
}
#[cfg(feature = "layer")]
impl From<crate::contract_driver::driver::Event> for RowEvent {
    fn from(event: crate::contract_driver::driver::Event) -> Self {
        match event {
            crate::contract_driver::driver::Event::Row(row) => Self::Row(row),
            crate::contract_driver::driver::Event::NeedsInput => Self::NeedsInput,
            crate::contract_driver::driver::Event::Finished => Self::Finished,
        }
    }
}

/// Open any operation from a request: an object whose `operation` member names
/// what to run. `ask` takes a question request, or a fitted side-question `rule`
/// with `records`, whose rows answer like `decide` or `choose`; `route` takes a saved routing rule with `records`;
/// `experiment` runs one step of an experiment file; `audit` grades saved
/// answers or fits a threshold, wordings or side questions; `run` saves the
/// rows an `ask` gave as a run; `diff` compares two saved runs, or one with a
/// new bar; `usage` reads the
/// client's running totals; `toolbox` reads or writes a saved question set;
/// `question` admits one question; `labels` gives the label lines for a
/// question's reviewed answers; `describe` takes nothing else and lists them
/// all with their schemas.
///
/// `client` is asked for an engine only when the operation needs a backend, so
/// `describe`, `audit`, `run`, `diff`, `toolbox`, `question`, `labels` and an
/// offline `experiment` need no key. `route`,
/// `experiment`, `audit`, `diff` and a settled `usage` start on the first read and
/// run on a thread of their own, so a timed wait returns on time; each gives
/// one result, except `route`, which gives one row per record. `language` names the caller's language, so hints in
/// errors name its functions. `offsets` is the unit spans count in:
/// [`OffsetUnit::Utf8`] for Rust text.
///
/// An `ask` with a filter question and `"kept_only": true` gives only the kept
/// rows, then, if any record failed, one error naming the failures; read the
/// failed rows with [`OperationCall::failed`], and give a layer both with
/// [`error_json`]. A kept row after failed records carries `failed_before`,
/// their positions since the kept row before it; every other position below a
/// kept row was declined, so a layer holding sent records can free those.
/// With `"kept_and_failed": true` instead, the filter gives each failed row too,
/// where it falls in input order, then the same error. Every record below a
/// result's position then had its own row or was declined, so a layer frees
/// every record it holds below that position, and no row carries `failed_before`.
/// # Errors
/// Returns the request's admission error, the client's setup error, a rule that
/// does not match the client's backend and model, or a cancellation that came
/// before the call.
///
/// This runs every operation, as a program's own client should; a host that
/// runs other people's requests opens its calls with [`Allowed::call`].
pub fn call(
    request: &str,
    client: impl FnOnce() -> Result<Engine, Error>,
    language: Language,
    offsets: OffsetUnit,
) -> Result<OperationCall, Error> {
    Allowed::default().call(request, client, language, offsets)
}

/// A request's members other than `operation`, each as written.
type Fields = Vec<(String, Box<RawValue>)>;

/// What an operation may do beyond asking the client's backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// Read files the request, or a file it names, points to, and write
    /// beside them and in the state folder.
    Files,
    /// Start a program, when the request sets `allow_shell`.
    Program,
    /// Ask configured backends other than the client's own, as every fitted
    /// route does, since the fitter keeps two or more.
    Backends,
    /// Execute or inspect Tier 1 declarative routines, requiring explicit opt-in.
    Routines,
}

/// One operation the general call runs: its name, what it may do, how its
/// request is admitted, and the schemas `describe` lists for its whole request
/// and for each result. Adding an operation is one entry in [`OPERATIONS`] and
/// one arm in [`Admitted::open`].
struct Operation {
    name: &'static str,
    /// Everything the operation may do beyond asking the client's backend.
    /// [`Allowed::serving`] leaves out any operation that touches files or
    /// starts a program.
    reach: &'static [Reach],
    /// Admit the request's members other than `operation`, each as written.
    admit: fn(Fields) -> Result<Kind, Error>,
    /// The request's schema without `operation`, which `describe` adds.
    input: fn() -> Value,
    output: fn() -> Value,
}

/// Every operation the general call runs, in the order `describe` lists them.
const OPERATIONS: &[Operation] = &[
    Operation {
        name: "ask",
        reach: &[],
        admit: admit_ask,
        input: ask_input,
        output: row_output,
    },
    Operation {
        name: "routine",
        reach: &[Reach::Routines],
        admit: admit_routine,
        input: routine_input,
        output: routine_output,
    },
    Operation {
        name: "route",
        reach: &[Reach::Backends],
        admit: admit_route,
        input: route_input,
        output: routed_output,
    },
    Operation {
        name: "experiment",
        reach: &[Reach::Files, Reach::Program],
        admit: admit_experiment,
        input: experiment_input,
        output: experiment_output,
    },
    Operation {
        name: "audit",
        reach: &[],
        admit: admit_audit,
        input: audit_input,
        output: audit_output,
    },
    Operation {
        name: "run",
        reach: &[],
        admit: admit_run,
        input: run_input,
        output: run_output,
    },
    Operation {
        name: "diff",
        reach: &[],
        admit: admit_diff,
        input: diff_input,
        output: diff_output,
    },
    Operation {
        name: "usage",
        reach: &[],
        admit: local::admit_usage,
        input: local::usage_input,
        output: local::usage_output,
    },
    Operation {
        name: "toolbox",
        reach: &[],
        admit: local::admit_toolbox,
        input: local::toolbox_input,
        output: local::toolbox_output,
    },
    Operation {
        name: "question",
        reach: &[],
        admit: local::admit_question,
        input: local::question_input,
        output: local::question_output,
    },
    Operation {
        name: "labels",
        reach: &[],
        admit: local::admit_labels,
        input: local::labels_input,
        output: local::labels_output,
    },
    Operation {
        name: "admit",
        reach: &[],
        admit: admit_check,
        input: admit_input,
        output: admit_output,
    },
    Operation {
        name: "describe",
        reach: &[],
        admit: admit_describe,
        input: no_members,
        output: description_output,
    },
];

/// An admitted request for the general call, with its operation's name.
#[derive(Debug)]
struct Admitted(Kind, &'static str);

#[derive(Debug)]
enum Kind {
    /// The request, and the kept view when it asks for one.
    Ask(Request, Option<KeptView>),
    Rule(Box<Rule>, RuleRecords),
    Routine(Box<crate::routine::RoutineAction>),
    Route(Box<Routing>),
    Experiment(Box<experiment::Request>),
    Audit(Box<AuditRequest>),
    Diff(Box<DiffRequest>),
    Local(local::Local),
    /// `admit`'s request, not yet checked: [`Admitted::from_json`] checks it.
    Check(Box<RawValue>),
    /// `admit`'s request, checked as opening it would, naming its operation.
    Admit(&'static str),
    Describe,
}

/// The members beside `rule` in an `ask` request that serves a fitted rule.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct RuleAsk {
    /// A side-question rule saved by `thinkthen experiment freeze` or audit:
    /// rows answer like `decide`, or like `choose` when the main question chooses.
    #[schemars(with = "Value")]
    rule: Box<RawValue>,
    /// The function whose rows the caller expects, such as `choose`; a rule
    /// that answers otherwise is refused with `usage.option`. Absent, the rule
    /// answers as it was fitted. Only beside `rule`: a question names its own.
    #[serde(default)]
    function: Option<FunctionName>,
    /// Explicitly permit running a fitted rule against a different service or model
    /// than it was fitted on. Refused in governed serving hosts.
    #[serde(default)]
    allow_model_mismatch: bool,
    #[serde(default)]
    records: Vec<Value>,
    /// PNG or JPEG file bytes as padded standard base64. These follow any JSON records.
    #[serde(default)]
    image_records: Vec<Image>,
    /// Whole-call stateless deduplication: "exact", "window", or a positive integer window size.
    #[serde(default)]
    distinct: Option<crate::Distinct>,
    /// Maximum asks allowed per record across all rounds.
    #[serde(default)]
    max_asks_per_record: Option<std::num::NonZeroUsize>,
}

#[derive(Debug)]
pub(super) struct RuleRecords {
    pub(super) allow_model_mismatch: bool,
    pub(super) distinct: Option<crate::Distinct>,
    pub(super) max_asks_per_record: Option<std::num::NonZeroUsize>,
    records: Vec<Value>,
    image_records: Vec<Image>,
}

impl Admitted {
    /// Admit `json` within `allowed`. `language` is where a request opened with
    /// no client names the caller's language; with a client, or inside `admit`,
    /// it is `None` and a `language` member is refused.
    fn from_json(
        json: &str,
        allowed: &Allowed,
        language: Option<&mut Language>,
    ) -> Result<Self, Error> {
        let Members(mut fields) =
            serde_json::from_str(json).map_err(|error| request_error(&error))?;
        if let Some(index) = fields.iter().position(|(key, _)| key == "language") {
            let named = fields.remove(index).1;
            let Some(language) = language else {
                return Err(invalid(diagnostic::requirement(
                    "language",
                    "no language, which only a request opened with no client names",
                    "a language",
                )));
            };
            *language = serde_json::from_str(named.get()).map_err(|error| request_error(&error))?;
        }
        let operation = fields.iter().position(|(key, _)| key == "operation");
        let name = match operation.map(|index| fields.remove(index).1) {
            Some(raw) if raw.get().starts_with('"') => {
                serde_json::from_str::<String>(raw.get()).map_err(|error| request_error(&error))?
            }
            Some(_) => {
                return Err(invalid(diagnostic::requirement(
                    "operation",
                    "an operation name",
                    "a value that is not a string",
                )));
            }
            None => {
                return Err(invalid(diagnostic::requirement(
                    "operation",
                    "an operation name",
                    "no operation member",
                )));
            }
        };
        let operation = OPERATIONS
            .iter()
            .find(|operation| operation.name == name)
            .ok_or_else(|| {
                invalid(diagnostic::unknown_option_value(
                    "operation",
                    &name,
                    &allowed.names(),
                ))
            })?;
        allowed.admit(operation)?;
        let kind = (operation.admit)(fields)?;
        allowed.admit_request(&kind)?;
        if let Kind::Check(request) = kind {
            let Self(_, checked) = Self::from_json(request.get(), allowed, None)?;
            return Ok(Self(Kind::Admit(checked), operation.name));
        }
        Ok(Self(kind, operation.name))
    }

    fn open(
        self,
        allowed: &Allowed,
        client: impl FnOnce() -> Result<Engine, Error>,
        language: Language,
        offsets: OffsetUnit,
    ) -> Result<OperationCall, Error> {
        let client = || client().map(|engine| allowed.engine(engine));
        let state = match self.0 {
            Kind::Ask(request, kept) => {
                ask_rows(Driver::open(&client()?, &request, offsets)?, kept)
            }
            Kind::Rule(rule, records) => {
                let engine = client()?;
                let mut request = rule
                    .request(&engine, records.allow_model_mismatch)?
                    .with_records(records.records)
                    .with_image_records(records.image_records);
                if let Some(distinct) = records.distinct {
                    request = request.with_distinct(distinct)?;
                }
                if let Some(limit) = records.max_asks_per_record {
                    request = request.with_max_asks_per_record(limit);
                }
                State::Rows(Box::new(Rows {
                    driver: Driver::open(&engine, &request, offsets)?,
                    rule: Some(rule),
                    kept: None,
                    settled: 0,
                }))
            }
            Kind::Routine(action) => match *action {
                crate::routine::RoutineAction::List { tag } => {
                    let list = allowed.registry().map_or_else(
                        || crate::routine::RoutineListResponse {
                            routines: Vec::new(),
                        },
                        |registry| registry.list(tag.as_deref()),
                    );
                    let encoded = serde_json::to_value(list).map_err(|_| {
                        Error::from_contract(
                            Code::InternalBug,
                            "the routine list could not be encoded",
                        )
                    })?;
                    State::Report(VecDeque::from([encoded]))
                }
                crate::routine::RoutineAction::Describe { id } => {
                    let registry = allowed.registry().ok_or_else(|| {
                        Error::from_contract(
                            Code::UsageName,
                            diagnostic::requirement(
                                "id",
                                "a registered routine identifier",
                                &format!("unknown routine `{id}`"),
                            ),
                        )
                    })?;
                    let routine = registry.get(&id)?;
                    let encoded = serde_json::to_value(routine.describe()).map_err(|_| {
                        Error::from_contract(
                            Code::InternalBug,
                            "the routine description could not be encoded",
                        )
                    })?;
                    State::Report(VecDeque::from([encoded]))
                }
                crate::routine::RoutineAction::Run {
                    id,
                    records,
                    distinct,
                    max_asks_per_record,
                } => {
                    let registry = allowed.registry().ok_or_else(|| {
                        Error::from_contract(
                            Code::UsageName,
                            diagnostic::requirement(
                                "id",
                                "a registered routine identifier",
                                &format!("unknown routine `{id}`"),
                            ),
                        )
                    })?;
                    let routine = registry.get(&id)?.clone();
                    let (effective_distinct, effective_cap) =
                        routine.validate_run_controls(distinct, max_asks_per_record)?;
                    let mut engine = client()?;
                    engine.governed = true;
                    if routine.is_single_step() {
                        State::RoutineSingle(Box::new(crate::routine::RoutineSingle::open(
                            routine,
                            &engine,
                            &records,
                            effective_distinct,
                            effective_cap,
                            offsets,
                        )?))
                    } else {
                        State::RoutineMulti(Box::new(crate::routine::RoutineMulti::open(
                            routine,
                            engine.for_call(),
                            &records,
                            effective_distinct,
                            effective_cap,
                            offsets,
                        )?))
                    }
                }
            },
            Kind::Route(routing) => {
                let engine = Box::new(client()?.for_call());
                State::Later(Some(Box::new(Later::Route(routing, engine))))
            }
            Kind::Experiment(request) => {
                let engine = request
                    .engine(client)?
                    .map(|engine| Box::new(engine.for_call()));
                State::Later(Some(Box::new(Later::Experiment(request, engine))))
            }
            Kind::Audit(request) => State::Later(Some(Box::new(Later::Audit(request)))),
            Kind::Diff(request) => State::Later(Some(Box::new(Later::Diff(request)))),
            Kind::Local(local::Local::Settled) => State::Later(Some(Box::new(Later::Settled(
                Box::new(client()?.for_call()),
            )))),
            Kind::Local(local::Local::Usage) => {
                State::Report(VecDeque::from([local::totals(&client()?)?]))
            }
            Kind::Local(local::Local::Ready(value)) => State::Report(VecDeque::from([value])),
            Kind::Admit(operation) => State::Report(VecDeque::from([
                serde_json::json!({"operation": operation}),
            ])),
            Kind::Check(_) => {
                return Err(Error::from_contract(
                    Code::InternalBug,
                    "an admit request was opened before it was checked",
                ));
            }
            Kind::Describe => State::Report(VecDeque::from([describe(allowed)?])),
        };
        Ok(OperationCall::new(state, language))
    }
}

/// The rows of an `ask` over an opened driver. The JSON entry and
/// [`OperationCall::ask`] both read an `ask` through here.
fn ask_rows(driver: Driver, kept: Option<KeptView>) -> State {
    State::Rows(Box::new(Rows {
        driver,
        rule: None,
        kept: kept.map(|view| match view {
            KeptView::Only => KeptRows::default(),
            KeptView::AndFailed => KeptRows::and_failed(),
        }),
        settled: 0,
    }))
}

/// One step of an open call.
#[non_exhaustive]
#[derive(Debug)]
pub enum Step {
    /// One result: a row for `ask` and `route`, or the whole report for
    /// `experiment`, `audit` and `describe`.
    Result(Value),
    /// The call has room for one record; send it or end input.
    NeedsInput,
    /// Every result has been read.
    Finished,
}

/// An open general call. Read [`OperationCall::next_step`] until [`Step::Finished`].
#[derive(Debug)]
pub struct OperationCall {
    state: State,
    language: Language,
    cancel: Cancel,
    /// The client that counts the call's own thread and keeps it once the call is dropped.
    owner: Option<Account>,
}

#[derive(Debug)]
enum State {
    Rows(Box<Rows>),
    RoutineSingle(Box<crate::routine::RoutineSingle>),
    RoutineMulti(Box<crate::routine::RoutineMulti>),
    /// Results already made, read one at a time.
    Report(VecDeque<Value>),
    /// An operation that starts on the first read, then gives its results.
    Later(Option<Box<Later>>),
    /// That operation, running on its own thread.
    Running(Running),
    /// The error such an operation ended with, given on every read.
    Failed(Error),
}

/// An admitted operation that runs whole once the first read starts it, so
/// another thread can cancel it while it runs.
#[derive(Debug)]
enum Later {
    Route(Box<Routing>, Box<Engine>),
    Experiment(Box<experiment::Request>, Option<Box<Engine>>),
    Audit(Box<AuditRequest>),
    Diff(Box<DiffRequest>),
    /// `usage` once every call the client opened has ended.
    Settled(Box<Engine>),
}

impl Later {
    /// The signal that stops this operation: its engine's, when it has one.
    fn cancellation(&self) -> Cancel {
        match self {
            Self::Route(_, engine) | Self::Experiment(_, Some(engine)) | Self::Settled(engine) => {
                engine.cancel.clone()
            }
            Self::Experiment(_, None) | Self::Audit(_) | Self::Diff(_) => Cancel::default(),
        }
    }

    fn run(self, cancel: &Cancel) -> Result<Vec<Value>, Error> {
        match self {
            Self::Route(routing, engine) => routing
                .run(&engine, cancel)?
                .iter()
                .map(crate::routing::Routed::to_json)
                .collect(),
            Self::Experiment(request, engine) => {
                let outcome = experiment::execute(&request, engine.as_deref(), cancel)?;
                Ok(vec![experiment::encode(&outcome.report)?])
            }
            Self::Audit(request) => Ok(vec![request.run()?]),
            Self::Diff(request) => Ok(vec![request.run()?]),
            Self::Settled(engine) => {
                engine.account.settle(cancel);
                cancel.complete(Ok(()))?;
                Ok(vec![local::totals(&engine)?])
            }
        }
    }
}

type Ran = Result<Vec<Value>, Error>;

/// A [`Later`] operation running on its own thread, which gives its results
/// once. A cancel ends a wait for them at once. Dropping it before they arrive
/// stops the run and returns at once: the thread owns everything it uses, and
/// the owner's client waits for it.
#[derive(Debug)]
struct Running {
    /// Also listens for the cancel, which ends a wait.
    results: Arc<Outcome>,
    worker: Option<JoinHandle<()>>,
    cancel: Cancel,
    owner: Option<Account>,
    /// The flag of the owner's active call the thread holds until it ends, if it counts.
    held: Option<Arc<AtomicBool>>,
}

/// The results a worker gives once, waited for on a condition variable. A
/// channel's wait parks the thread, and on macOS parking sleeps on a semaphore
/// a forked child does not inherit, so a child that waited there would trap.
#[derive(Debug, Default)]
struct Outcome {
    state: Mutex<Given>,
    given: Condvar,
}

#[derive(Debug, Default)]
struct Given {
    ran: Option<Ran>,
    /// The call was cancelled, so a wait ends without the results.
    woken: bool,
}

/// What a wait for the results found.
#[derive(Debug)]
enum Taken {
    Ran(Ran),
    Woken,
    NotYet,
}

impl CancelWake for Outcome {
    fn wake_cancel(&self) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .woken = true;
        self.given.notify_all();
    }
}

impl Outcome {
    fn give(&self, ran: Ran) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .ran = Some(ran);
        self.given.notify_all();
    }

    /// The results, a cancel's wake, or neither when `within` passes first.
    fn take(&self, within: Option<Duration>) -> Taken {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let waiting = |state: &mut Given| state.ran.is_none() && !state.woken;
        let mut state = match within {
            None => self
                .given
                .wait_while(state, waiting)
                .unwrap_or_else(PoisonError::into_inner),
            Some(timeout) => {
                self.given
                    .wait_timeout_while(state, timeout, waiting)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
        };
        match state.ran.take() {
            Some(ran) => Taken::Ran(ran),
            None if state.woken => Taken::Woken,
            None => Taken::NotYet,
        }
    }
}

impl Running {
    fn start(later: Later, cancel: &Cancel, owner: Option<&Account>) -> Result<Self, Error> {
        let results = Arc::new(Outcome::default());
        let give = results.clone();
        let stop = cancel.clone();
        let active = match (&later, owner) {
            // A settled usage waits for every other call, so it does not count itself.
            (Later::Settled(_), _) | (_, None) => None,
            (_, Some(owner)) => Some(owner.open_call()?),
        };
        let held = active.as_ref().map(ActiveCall::held);
        let worker = std::thread::Builder::new()
            .name("thinkthen-operation".to_owned())
            .spawn(move || {
                let finished =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| later.run(&stop)))
                        .unwrap_or_else(|_| Err(worker_failed()));
                give.give(finished);
                drop(active);
            })
            .map_err(|cause| {
                let mut error =
                    Error::from_contract(Code::LocalIo, "the call worker could not start");
                error.source = Some(Arc::new(cause));
                error
            })?;
        cancel.listen(results.clone());
        Ok(Self {
            results,
            worker: Some(worker),
            cancel: cancel.clone(),
            owner: owner.cloned(),
            held,
        })
    }

    /// The results, or `None` when `within` passes first.
    fn wait(&mut self, within: Option<Duration>) -> Option<Ran> {
        let finished = match self.results.take(within) {
            Taken::Ran(finished) => finished,
            // The run goes on; dropping this hands its thread to the owner.
            Taken::Woken => return Some(Err(crate::retry::cancelled())),
            Taken::NotYet => return None,
        };
        // The thread has given its last value, so it ends at once.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        Some(finished)
    }
}

/// Stops the run and returns at once. The owner's client keeps the thread and waits for it
/// when it is freed; a call opened without a client has no owner, so nothing ever waits for
/// its thread, which ends on its own.
impl Drop for Running {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.cancel.cancel();
            if let Some(owner) = &self.owner {
                owner.keep_dropped(worker, self.held.take());
            }
        }
    }
}

fn worker_failed() -> Error {
    Error::from_contract(Code::InternalBug, "the call worker failed")
}

#[derive(Debug)]
struct Rows {
    driver: Driver,
    rule: Option<Box<Rule>>,
    kept: Option<KeptRows>,
    /// How many records, from the start, are decided with no row still to give.
    settled: u64,
}

/// A row as the caller reads it: spans count in the unit the call was opened with.
///
/// When that unit gives any span other numbers than characters do, the row also
/// carries `saved`, the same row with character positions, and each annotation
/// entry whose spans moved carries its own `saved`. A layer saves that form as it
/// is, so a saved row counts characters whichever library wrote it.
fn encode(mut row: AnyRow) -> Result<Value, Error> {
    let encoded = |row: &AnyRow| {
        serde_json::to_value(row)
            .map_err(|_| Error::from_contract(Code::InternalBug, "the row could not be encoded"))
    };
    if !crate::core::results::offsets::moved(&mut row) {
        return encoded(&row);
    }
    let saved = encoded(&row)?;
    crate::core::results::offsets::host(&mut row);
    let mut value = encoded(&row)?;
    if matches!(row, AnyRow::Annotate(_))
        && let (Some(Value::Object(entries)), Some(Value::Object(kept))) =
            (value.get_mut("answer"), saved.get("answer"))
    {
        for (name, entry) in entries.iter_mut() {
            if let (Some(kept), Some(read)) = (kept.get(name), entry.as_object_mut())
                && kept.as_object() != Some(read)
            {
                read.insert("saved".to_owned(), kept.clone());
            }
        }
    }
    if let Value::Object(object) = &mut value {
        object.insert("saved".to_owned(), saved);
    }
    Ok(value)
}

/// A row's or an annotate entry's text form as every language shows it: what it
/// prints, with a NUL character written as `\0` so a C string can carry it.
#[doc(hidden)]
#[must_use]
pub fn printed(value: &impl std::fmt::Display) -> String {
    value.to_string().replace('\0', "\\0")
}

/// The text form of a row, from the row's JSON as a general call gave it: the
/// answer, `unsure`, or `failed: ` and the error's code and message. A language
/// layer prints a row with this, so every language prints the same text.
///
/// One entry of an annotate row's answer prints the same way from its own
/// JSON, which has no position: a layer that shows an entry holds only that.
///
/// The row may be in any offset unit, since [`encode`] keeps the character
/// form in `saved`; the text counts characters, as the command's does.
/// # Errors
/// Returns `usage.argument` for text that is not a row's or an entry's JSON.
pub fn row_text(row: &str) -> Result<String, Error> {
    let read = |row: &str| -> Option<String> {
        let members = saved_members(row)?;
        let json = serde_json::to_string(&members).ok()?;
        Some(if members.contains_key("position") {
            printed(&serde_json::from_str::<AnyRow>(&json).ok()?)
        } else {
            printed(&serde_json::from_str::<AnnotationEntry>(&json).ok()?)
        })
    };
    read(row).ok_or_else(|| {
        Error::from_contract(Code::UsageArgument, "the text is not a result row's JSON")
    })
}

/// A row's or an entry's members as a layer saves them, from its JSON as a
/// general call gave it: its `saved` form when it has one, without what
/// `Rows::next_step` adds to a filter's row. `None` for text that is not a
/// JSON object.
pub(crate) fn saved_members(
    row: &str,
) -> Option<std::collections::BTreeMap<String, Box<RawValue>>> {
    let mut members: std::collections::BTreeMap<String, Box<RawValue>> =
        serde_json::from_str(row).ok()?;
    if let Some(saved) = members.remove("saved") {
        members = serde_json::from_str(saved.get()).ok()?;
    }
    members.remove("kept");
    members.remove("failed_before");
    Some(members)
}

impl Rows {
    /// The next step with its row as written for the caller, or `None` when
    /// `within` passes first.
    fn next_step(&mut self, within: Option<Duration>) -> Result<Option<Step>, Error> {
        Ok(match self.next_row(within)? {
            None => None,
            Some(Event::Row(row)) => {
                let kept = matches!(row, AnyRow::Filter(_)).then(|| keeps(&row));
                let mut value = encode(row)?;
                if let (Some(kept), Value::Object(object)) = (kept, &mut value) {
                    object.insert("kept".to_owned(), kept.into());
                }
                let failed = self.kept.as_ref().map(KeptRows::failed_before);
                if let (Some(failed), Value::Object(object)) = (failed, &mut value)
                    && !failed.is_empty()
                {
                    object.insert("failed_before".to_owned(), failed.into());
                }
                Some(Step::Result(value))
            }
            Some(Event::NeedsInput) => Some(Step::NeedsInput),
            Some(Event::Finished) => Some(Step::Finished),
        })
    }

    /// The next step with its row still typed, or `None` when `within` passes
    /// first. Rows a kept-only filter drops do not restart the wait: every poll
    /// gets only what is left.
    fn next_row(&mut self, within: Option<Duration>) -> Result<Option<Event>, Error> {
        #[cfg(feature = "layer")]
        let deadline =
            within.map(|timeout| (timeout, std::time::Instant::now().checked_add(timeout)));
        loop {
            // A row already waiting does not outrun the caller's cancel.
            if self.driver.cancelled() {
                return Err(crate::retry::cancelled());
            }
            #[cfg(feature = "layer")]
            let left = deadline.map(|(timeout, deadline)| {
                deadline.map_or(timeout, |deadline| {
                    deadline.saturating_duration_since(std::time::Instant::now())
                })
            });
            #[cfg(not(feature = "layer"))]
            let left = within;
            let event = match left {
                None => self.driver.next_event()?,
                #[cfg(feature = "layer")]
                Some(timeout) => match self.driver.poll(timeout)? {
                    Some(event) => event,
                    None => return Ok(None),
                },
                #[cfg(not(feature = "layer"))]
                Some(_) => self.driver.next_event()?,
            };
            let row = match event {
                Event::Row(row) => row,
                Event::NeedsInput => return Ok(Some(Event::NeedsInput)),
                Event::Finished => {
                    if let Some(kept) = &mut self.kept {
                        kept.finish()?;
                    }
                    return Ok(Some(Event::Finished));
                }
            };
            let row = match &self.rule {
                Some(rule) => rule.apply(row)?,
                None => row,
            };
            // Rank alone gives its rows best first, so none of them settles a record.
            let position = (!matches!(row, AnyRow::Rank(_))).then(|| row.position());
            let row = match &mut self.kept {
                Some(kept) => kept.accept(row),
                None => Some(row),
            };
            // Other rows come in input order, and this one is given back now or was
            // declined, so every record up to it is settled; a failed row held
            // for the error is still to come, and stops the count below it.
            if let Some(position) = position
                && self.kept.as_ref().is_none_or(KeptRows::holds_no_row_back)
            {
                self.settled = position;
            }
            if let Some(row) = row {
                return Ok(Some(Event::Row(row)));
            }
        }
    }
}

impl OperationCall {
    fn new(state: State, language: Language) -> Self {
        let cancel = match &state {
            State::Rows(rows) => rows.driver.cancellation(),
            State::RoutineSingle(routine) => routine.cancellation(),
            State::RoutineMulti(routine) => routine.cancellation(),
            State::Later(Some(later)) => later.cancellation(),
            State::Later(None) | State::Running(_) | State::Report(_) | State::Failed(_) => {
                Cancel::default()
            }
        };
        Self {
            state,
            language,
            cancel,
            owner: None,
        }
    }

    /// Open `ask` for a request a typed caller built; the JSON entry reads its
    /// rows the same way. With `records`, the call holds every record from the
    /// start, so its batches are never split, and they may include records only
    /// a typed caller can give, such as [`Record::invalid`]; without, send each
    /// one.
    /// # Errors
    /// Returns the client's setup error.
    #[cfg(feature = "layer")]
    pub fn ask(
        engine: &Engine,
        request: &Request,
        records: Option<Vec<Record>>,
        language: Language,
        offsets: OffsetUnit,
    ) -> Result<Self, Error> {
        match records {
            None => Driver::open(engine, request, offsets),
            Some(records) => Driver::open_records(engine, request, records, offsets),
        }
        .map(|driver| Self::new(ask_rows(driver, None), language))
        .map_err(|error| error.for_language(language))
    }

    /// Wait for the next row of an `ask` call, still typed, with the record it
    /// answers, as [`OperationCall::next_step`] would give it before writing it
    /// as JSON; or room for a record, or the end.
    /// # Errors
    /// Returns the call's own error, and the same error on every later read;
    /// `usage.abi` for a call that gives a report rather than rows.
    #[cfg(feature = "layer")]
    pub fn next_row(&mut self) -> Result<RowEvent, Error> {
        self.row(None)
            .map(|event| event.unwrap_or(RowEvent::Finished))
    }

    /// As [`OperationCall::next_row`], waiting at most `timeout`, so the caller's
    /// thread can look up between waits. `None` means nothing came in time; ask
    /// again.
    /// # Errors
    /// As [`OperationCall::next_row`].
    #[cfg(feature = "layer")]
    pub fn next_row_within(&mut self, timeout: Duration) -> Result<Option<RowEvent>, Error> {
        self.row(Some(timeout))
    }

    #[cfg(feature = "layer")]
    fn row(&mut self, within: Option<Duration>) -> Result<Option<RowEvent>, Error> {
        match &mut self.state {
            State::Rows(rows) => rows
                .next_row(within)
                .map(|event| event.map(Into::into))
                .map_err(|error| error.for_language(self.language)),
            State::RoutineSingle(routine) => routine
                .next_row(within)
                .map(|event| event.map(Into::into))
                .map_err(|error| error.for_language(self.language)),
            State::RoutineMulti(routine) => routine
                .next_row(within)
                .map(|event| event.map(Into::into))
                .map_err(|error| error.for_language(self.language)),
            State::Report(_) | State::Later(_) | State::Running(_) | State::Failed(_) => {
                Err(crate::contract_driver::abi_error())
            }
        }
    }

    /// Wait for the next result, room for a record, or the end.
    ///
    /// A failed record is a result with status `failed`, and the call goes on.
    /// # Errors
    /// Returns the call's own error, and the same error on every later read.
    pub fn next_step(&mut self) -> Result<Step, Error> {
        self.step(None).map(|step| step.unwrap_or(Step::Finished))
    }

    /// Wait at most `timeout` for the next step, so the caller's thread can
    /// look up between waits, as a host checks for an interrupt. `None` means
    /// nothing came in time; ask again.
    /// # Errors
    /// Returns the call's own error, and the same error on every later read.
    #[cfg(feature = "layer")]
    pub fn next_step_within(&mut self, timeout: Duration) -> Result<Option<Step>, Error> {
        self.step(Some(timeout))
    }

    fn step(&mut self, within: Option<Duration>) -> Result<Option<Step>, Error> {
        if let State::Later(later) = &mut self.state
            && !self.cancel.is_cancelled()
        {
            self.state = match later
                .take()
                .map(|later| Running::start(*later, &self.cancel, self.owner.as_ref()))
            {
                Some(Ok(running)) => State::Running(running),
                Some(Err(error)) => State::Failed(error.for_language(self.language)),
                None => State::Report(VecDeque::new()),
            };
        }
        if let State::Running(running) = &mut self.state
            && !self.cancel.is_cancelled()
        {
            self.state = match running.wait(within) {
                None => return Ok(None),
                Some(Ok(results)) => State::Report(results.into()),
                Some(Err(error)) => State::Failed(error.for_language(self.language)),
            };
        }
        match &mut self.state {
            State::Rows(rows) => rows
                .next_step(within)
                .map_err(|error| error.for_language(self.language)),
            State::RoutineSingle(routine) => encode_routine_event(routine.next_row(within))
                .map_err(|error| error.for_language(self.language)),
            State::RoutineMulti(routine) => encode_routine_event(routine.next_row(within))
                .map_err(|error| error.for_language(self.language)),
            State::Failed(error) => Err(error.clone()),
            State::Report(_) if self.cancel.is_cancelled() => Err(crate::retry::cancelled()),
            State::Report(results) => Ok(Some(
                results.pop_front().map_or(Step::Finished, Step::Result),
            )),
            // Neither is left uncancelled above.
            State::Later(_) | State::Running(_) => Err(crate::retry::cancelled()),
        }
    }

    /// How many of an `ask`'s input records, from the start, are settled: each
    /// is decided, and its row was already returned by a read or will never
    /// come. A row the call holds ready but has not returned keeps the count
    /// below its position, however far the backend has got, so a caller that
    /// holds a copy of each record it sent frees, after every read, each one
    /// at a position at or below this count. A rank gives its rows best first,
    /// so its count stays 0. Another operation gives 0.
    #[must_use]
    pub fn settled(&self) -> u64 {
        match &self.state {
            State::Rows(rows) => rows.settled,
            State::RoutineSingle(routine) => routine.settled(),
            State::RoutineMulti(routine) => routine.settled(),
            State::Report(_) | State::Later(_) | State::Running(_) | State::Failed(_) => 0,
        }
    }

    /// The failed rows of a kept-only filter, in input order, once its error is read.
    pub fn failed(&self) -> impl Iterator<Item = &AnyRow> {
        let kept = match &self.state {
            State::Rows(rows) => rows.kept.as_ref(),
            State::RoutineSingle(_)
            | State::RoutineMulti(_)
            | State::Report(_)
            | State::Later(_)
            | State::Running(_)
            | State::Failed(_) => None,
        };
        kept.into_iter().flat_map(KeptRows::failed)
    }

    /// Send one record after [`Step::NeedsInput`].
    /// # Errors
    /// Returns `usage.abi` when no record was asked for.
    pub fn send(&mut self, record: Record) -> Result<(), Error> {
        match &mut self.state {
            State::Rows(rows) => rows.driver.send(record),
            State::RoutineSingle(routine) => routine.send(record),
            State::RoutineMulti(routine) => routine.send(record),
            State::Report(_) | State::Later(_) | State::Running(_) | State::Failed(_) => {
                Err(crate::contract_driver::abi_error())
            }
        }
    }

    /// Say that no more records follow.
    pub fn end_input(&mut self) {
        match &mut self.state {
            State::Rows(rows) => rows.driver.end_input(),
            State::RoutineSingle(routine) => routine.end_input(),
            State::RoutineMulti(routine) => routine.end_input(),
            State::Report(_) | State::Later(_) | State::Running(_) | State::Failed(_) => {}
        }
    }

    /// Stop the call; the next read returns `local.cancelled`.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Count this call among `client`'s running calls while its own thread runs, as a
    /// `route`, `experiment`, `audit` or `diff` does; a settled `usage` is not counted, since it waits
    /// for the others. The call counts until its work has stopped, which can be a moment after
    /// its last result or error; a settled `usage` waits for that. Dropping a call stops it and
    /// returns at once, and that thread ends on its own; [`Engine::join_dropped_calls`] waits
    /// for it.
    #[must_use]
    pub fn count_for(mut self, client: &Engine) -> Self {
        self.owner = Some(client.account.clone());
        self
    }

    /// The call's cancellation token, for another thread to stop the call
    /// while one thread reads it.
    #[must_use]
    pub fn cancellation(&self) -> Cancel {
        self.cancel.clone()
    }
}

/// An error as a language layer receives it: its code, family, class and
/// message, the backend's HTTP status when there is one, and the failed rows of
/// a kept-only filter.
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
pub struct ErrorReport<'a> {
    code: Code,
    family: &'static str,
    class: &'static str,
    message: &'a str,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    http_status: Option<u16>,
    /// The failed rows, in input order, when a kept-only filter ends in this
    /// error. Each is a row as `row.schema.json` describes it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    failed: Vec<Value>,
}

/// `error` as JSON for a language layer, with `failed`, the failed rows of a
/// kept-only filter, from [`OperationCall::failed`].
#[must_use]
pub fn error_json<'a>(error: &'a Error, failed: impl Iterator<Item = &'a AnyRow>) -> String {
    let report = ErrorReport {
        code: error.code(),
        family: error.code().family().as_str(),
        class: error.class().as_str(),
        message: error.message(),
        http_status: error.http_status(),
        failed: failed.filter_map(|row| encode(row.clone()).ok()).collect(),
    };
    serde_json::to_string(&report).unwrap_or_else(|_| {
        let bug = Code::InternalBug;
        format!(
            r#"{{"code":"{}","family":"{}","class":"{}","message":"the error could not be encoded"}}"#,
            bug.as_str(),
            bug.family().as_str(),
            bug.class().as_str()
        )
    })
}

/// The operations with their schemas, the error codes, and the interface version.
#[derive(serde::Serialize, schemars::JsonSchema)]
struct Description {
    interface: Interface,
    /// The backend names a client of this build can be opened with, such as
    /// `"openai"`. A configuration file's own named backends, which `route`
    /// and a client's settings may name, are separate.
    backends: Vec<&'static str>,
    operations: Vec<Described>,
    codes: Vec<Coded>,
    /// The cases a language layer refuses itself and the core words, each
    /// with its code: a layer names the site to `thinkthen_general_error`.
    layer_sites: Vec<Sited>,
}
#[derive(serde::Serialize, schemars::JsonSchema)]
struct Interface {
    major: u32,
    minor: u32,
}
#[derive(serde::Serialize, schemars::JsonSchema)]
struct Described {
    name: &'static str,
    /// The schema of the whole request, `operation` included.
    input: Value,
    /// The schema of each result.
    output: Value,
}
#[derive(serde::Serialize, schemars::JsonSchema)]
struct Sited {
    site: LayerSite,
    code: Code,
    /// Whether the layer gives the entry's `name`.
    named: bool,
}
#[derive(serde::Serialize, schemars::JsonSchema)]
struct Coded {
    code: Code,
    family: &'static str,
    class: &'static str,
}

/// `ask` takes a question request, or a fitted side-question `rule` with `records`.
fn admit_ask(mut fields: Fields) -> Result<Kind, Error> {
    if fields.iter().any(|(key, _)| key == "rule") {
        let ask: RuleAsk =
            serde_json::from_str(&rejoin(&fields)).map_err(|error| request_error(&error))?;
        let rule = Rule::from_json(ask.rule.get())?;
        if let Some(function) = ask.function {
            rule.expect(function)?;
        }
        return Ok(Kind::Rule(
            Box::new(rule),
            RuleRecords {
                allow_model_mismatch: ask.allow_model_mismatch,
                distinct: ask.distinct,
                max_asks_per_record: ask.max_asks_per_record,
                records: ask.records,
                image_records: ask.image_records,
            },
        ));
    }
    let mut kept = None;
    for (member, view) in KEPT_VIEWS {
        let Some(index) = fields.iter().position(|(key, _)| key == member) else {
            continue;
        };
        match fields.remove(index).1.get() {
            "false" => {}
            "true" if kept.is_none() => kept = Some((member, view)),
            "true" => {
                return Err(invalid(diagnostic::requirement(
                    member,
                    "a request without kept_only",
                    "both",
                )));
            }
            _ => {
                return Err(invalid(diagnostic::requirement(
                    member,
                    "true or false",
                    "a value that is not a boolean",
                )));
            }
        }
    }
    let request = Request::from_json(&rejoin(&fields))?;
    let kept = match kept {
        Some((member, _)) if !matches!(request.question(), Question::Filter(_)) => {
            return Err(invalid(diagnostic::requirement(
                member,
                "a filter question",
                "another function",
            )));
        }
        kept => kept.map(|(_, view)| view),
    };
    Ok(Kind::Ask(request, kept))
}

/// Which of a filter's rows an `ask` gives before the one error for its failed records.
#[derive(Debug, Clone, Copy)]
enum KeptView {
    /// The kept rows.
    Only,
    /// The kept rows and the failed rows.
    AndFailed,
}

/// The members of `ask` that ask for a filter's kept view, and the view each gives.
const KEPT_VIEWS: [(&str, KeptView); 2] = [
    ("kept_only", KeptView::Only),
    ("kept_and_failed", KeptView::AndFailed),
];

/// `routine` lists, describes, or runs an admitted Tier 1 routine by canonical ID.
fn admit_routine(fields: Fields) -> Result<Kind, Error> {
    let action_raw = fields
        .iter()
        .find(|(key, _)| key == "action")
        .map(|(_, value)| value.get());
    let action = match action_raw {
        Some(raw) if raw.starts_with('"') => {
            serde_json::from_str::<String>(raw).map_err(|error| request_error(&error))?
        }
        Some(_) => {
            return Err(invalid(diagnostic::requirement(
                "action",
                "\"list\", \"describe\", or \"run\"",
                "a value that is not a string",
            )));
        }
        None => {
            return Err(invalid(diagnostic::requirement(
                "action",
                "\"list\", \"describe\", or \"run\"",
                "no action member",
            )));
        }
    };
    let parsed = match action.as_str() {
        "list" => {
            let req: crate::routine::ListRequest = members(&fields)?;
            crate::routine::RoutineAction::List { tag: req.tag }
        }
        "describe" => {
            let req: crate::routine::DescribeRequest = members(&fields)?;
            let _ = crate::core::routine::validate_routine_id(&req.id)?;
            crate::routine::RoutineAction::Describe { id: req.id }
        }
        "run" => {
            let req: crate::routine::RunRequest = members(&fields)?;
            let _ = crate::core::routine::validate_routine_id(&req.id)?;
            crate::routine::RoutineAction::Run {
                id: req.id,
                records: req.records,
                distinct: req.distinct,
                max_asks_per_record: req.max_asks_per_record,
            }
        }
        other => {
            return Err(invalid(diagnostic::unknown_option_value(
                "action",
                other,
                &["list", "describe", "run"],
            )));
        }
    };
    Ok(Kind::Routine(Box::new(parsed)))
}

fn routine_input() -> Value {
    any_of([
        schemars::schema_for!(crate::routine::ListRequest).to_value(),
        schemars::schema_for!(crate::routine::DescribeRequest).to_value(),
        schemars::schema_for!(crate::routine::RunRequest).to_value(),
    ])
}

fn routine_output() -> Value {
    any_of([
        schemars::schema_for!(crate::routine::RoutineListResponse).to_value(),
        schemars::schema_for!(crate::routine::RoutineDescription).to_value(),
        row_output(),
    ])
}

fn encode_routine_event(event: Result<Option<Event>, Error>) -> Result<Option<Step>, Error> {
    match event? {
        None => Ok(None),
        Some(Event::Row(row)) => {
            let kept = matches!(row, AnyRow::Filter(_)).then(|| keeps(&row));
            let mut value = encode(row)?;
            if let (Some(kept), Value::Object(object)) = (kept, &mut value) {
                object.insert("kept".to_owned(), kept.into());
            }
            Ok(Some(Step::Result(value)))
        }
        Some(Event::NeedsInput) => Ok(Some(Step::NeedsInput)),
        Some(Event::Finished) => Ok(Some(Step::Finished)),
    }
}

/// `route` takes a saved routing rule and the records it routes.
fn admit_route(fields: Fields) -> Result<Kind, Error> {
    let request: RouteRequest = members(&fields)?;
    Ok(Kind::Route(Box::new(Routing::from_request(request)?)))
}

/// `experiment` names an experiment file and the step to run.
fn admit_experiment(fields: Fields) -> Result<Kind, Error> {
    members(&fields).map(|request| Kind::Experiment(Box::new(request)))
}

/// `audit` carries a saved run, its labels and what to fit.
fn admit_audit(fields: Fields) -> Result<Kind, Error> {
    members(&fields).map(|request| Kind::Audit(Box::new(request)))
}

/// `run` saves the rows it holds as a run when it is admitted, as `labels`
/// keys its answers.
fn admit_run(fields: Fields) -> Result<Kind, Error> {
    let request: RunRequest = members(&fields)?;
    request
        .run()
        .map(|run| Kind::Local(local::Local::Ready(run)))
}

fn admit_diff(fields: Fields) -> Result<Kind, Error> {
    members(&fields).map(|request| Kind::Diff(Box::new(request)))
}

/// The members beside `operation` as one typed request.
fn members<T: serde::de::DeserializeOwned>(fields: &[(String, Box<RawValue>)]) -> Result<T, Error> {
    serde_json::from_str(&rejoin(fields)).map_err(|error| request_error(&error))
}

fn route_input() -> Value {
    schemars::schema_for!(RouteRequest).to_value()
}

/// A row, with `route` naming the configured backend that answered it. Each
/// row kind refuses members it does not list, so `route` joins every kind.
fn routed_output() -> Value {
    let mut row = row_output();
    let kinds: Vec<String> = row
        .get("oneOf")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|branch| branch.get("$ref").and_then(Value::as_str))
        .filter_map(|reference| reference.strip_prefix("#/$defs/"))
        .map(str::to_owned)
        .collect();
    let route = serde_json::json!({"type": "string", "description": "The configured backend that answered."});
    if let Some(definitions) = row.get_mut("$defs").and_then(Value::as_object_mut) {
        for kind in &kinds {
            if let Some(definition) = definitions.get_mut(kind) {
                member(definition, "route", route.clone());
            }
        }
    }
    if let Some(object) = row.as_object_mut() {
        object.insert("required".to_owned(), serde_json::json!(["route"]));
    }
    row
}

fn experiment_input() -> Value {
    schemars::schema_for!(experiment::Request).to_value()
}

fn experiment_output() -> Value {
    schemars::schema_for!(experiment::Report).to_value()
}

fn audit_input() -> Value {
    schemars::schema_for!(AuditRequest).to_value()
}

/// A graded run, or a fitted threshold, wording comparison or side-question rule.
fn audit_output() -> Value {
    any_of([
        schemars::schema_for!(crate::analysis::AuditReport).to_value(),
        schemars::schema_for!(crate::analysis::ThresholdReport<'static>).to_value(),
        schemars::schema_for!(crate::analysis::WordingReport).to_value(),
        schemars::schema_for!(crate::analysis::SideReport).to_value(),
    ])
}

fn run_input() -> Value {
    schemars::schema_for!(RunRequest).to_value()
}

fn run_output() -> Value {
    schemars::schema_for!(crate::analysis::RunResult).to_value()
}

fn diff_input() -> Value {
    schemars::schema_for!(DiffRequest).to_value()
}

fn diff_output() -> Value {
    schemars::schema_for!(crate::analysis::DiffReport).to_value()
}

/// `admit` holds the request to check, which the call admits as opening it
/// would, running nothing.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct AdmitRequest {
    /// The request to check, such as `{"operation": "ask", ...}`. It may not
    /// name a `language`: the `admit` request names it, when it has no client.
    #[schemars(with = "serde_json::Map<String, Value>")]
    request: Box<RawValue>,
}

fn admit_check(fields: Fields) -> Result<Kind, Error> {
    #[derive(serde::Deserialize)]
    struct Named {
        operation: Option<String>,
    }
    let admit = members::<AdmitRequest>(&fields)?;
    let named = serde_json::from_str::<Named>(admit.request.get()).ok();
    if named.and_then(|named| named.operation).as_deref() == Some("admit") {
        return Err(invalid(diagnostic::requirement(
            "request",
            "a request to check",
            "another admit",
        )));
    }
    Ok(Kind::Check(admit.request))
}

fn admit_input() -> Value {
    schemars::schema_for!(AdmitRequest).to_value()
}

/// `admit` gives one result naming the checked request's operation, or the
/// error opening that request gives, without reading a file, starting a thread
/// or program, or asking a backend.
fn admit_output() -> Value {
    serde_json::json!({"type": "object", "additionalProperties": false,
        "required": ["operation"], "description": "The request was admitted; it ran nothing.",
        "properties": {"operation": {"type": "string",
            "description": "The admitted request's operation."}}})
}

/// `describe` takes nothing beside `operation`.
fn admit_describe(fields: Fields) -> Result<Kind, Error> {
    match fields.first().map(|(key, _)| key) {
        Some(field) => Err(invalid(diagnostic::unknown(
            "request",
            field,
            &["operation"],
        ))),
        None => Ok(Kind::Describe),
    }
}

fn ask_input() -> Value {
    let mut question = schemars::schema_for!(Request).to_value();
    member(
        &mut question,
        "kept_only",
        serde_json::json!({"type": "boolean", "default": false,
            "description": "A filter gives only its kept rows, in input order, then one error naming any failed records. A kept row after failed records carries \"failed_before\", their positions since the kept row before it; every other position below a kept row was declined."}),
    );
    member(
        &mut question,
        "kept_and_failed",
        serde_json::json!({"type": "boolean", "default": false,
            "description": "A filter gives its kept rows and its failed rows, in input order, then one error naming any failed records. Every record below a row's position had its own row or was declined, so a caller holding the records it sent frees every one below that position. Not with \"kept_only\"."}),
    );
    any_of([question, schemars::schema_for!(RuleAsk).to_value()])
}

fn no_members() -> Value {
    serde_json::json!({"type": "object", "additionalProperties": false})
}

/// Each row kind's members in a schema of [`AnyRow`], with the function the
/// kind answers, such as `"filter"`.
fn each_row(
    schema: &mut Value,
    mut each: impl FnMut(Option<&str>, &mut serde_json::Map<String, Value>),
) {
    let Some(Value::Object(definitions)) = schema.get_mut("$defs") else {
        return;
    };
    // Each function's name, by the reference a row's `function` member makes to it.
    let functions: std::collections::BTreeMap<String, String> = (definitions.iter())
        .filter_map(|(name, value)| {
            Some((
                format!("#/$defs/{name}"),
                value.get("const")?.as_str()?.to_owned(),
            ))
        })
        .collect();
    for properties in (definitions.values_mut())
        .filter_map(|row| row.get_mut("properties")?.as_object_mut())
        .filter(|properties| properties.contains_key("position"))
    {
        let function = (properties.get("function"))
            .and_then(|function| function.get("$ref")?.as_str())
            .and_then(|reference| functions.get(reference))
            .cloned();
        each(function.as_deref(), properties);
    }
}

/// `kept`, which every filter row `ask` gives carries, and which a saved filter
/// row may keep.
fn kept_schema() -> Value {
    serde_json::json!({"type": "boolean", "description": "Filter rows only: whether the \
        filter keeps the record, an answered yes. Every filter row `ask` gives carries it; a \
        saved row may keep it, and one that disagrees with its answer is refused."})
}

/// The saved row schema, `row.schema.json`: a row as a layer saves it, which may
/// keep a filter row's `kept`.
#[doc(hidden)]
#[must_use]
pub fn saved_row_schema() -> Value {
    let mut schema = schemars::schema_for!(AnyRow).to_value();
    each_row(&mut schema, |function, properties| {
        if function == Some("filter") {
            properties.insert("kept".to_owned(), kept_schema());
        }
    });
    schema
}

/// The row schema with the members [`Rows::next_step`] and [`encode`] add to a row
/// as the caller reads it: `saved` on any row or annotate entry, `kept` on a
/// filter's row, and `failed_before` on a kept-only filter's row. The saved row
/// schema has `kept` alone of these.
fn row_output() -> Value {
    let mut schema = schemars::schema_for!(AnyRow).to_value();
    let saved = serde_json::json!({"type": "object", "description": "The same row or entry \
        with every span in characters, when the client's unit moves a span."});
    let failed_before = serde_json::json!({"type": "array", "minItems": 1, "uniqueItems": true,
        "items": {"type": "integer", "minimum": 1}, "description": "Kept-only filter rows \
        only: the positions of the records that failed since the kept row before this one."});
    if let Some(entries) =
        (schema.pointer_mut("/$defs/AnnotationEntry/oneOf")).and_then(Value::as_array_mut)
    {
        for properties in
            (entries.iter_mut()).filter_map(|entry| entry.get_mut("properties")?.as_object_mut())
        {
            properties.insert("saved".to_owned(), saved.clone());
        }
    }
    each_row(&mut schema, |function, properties| {
        properties.insert("saved".to_owned(), saved.clone());
        if function == Some("filter") {
            properties.insert("kept".to_owned(), kept_schema());
            properties.insert("failed_before".to_owned(), failed_before.clone());
        }
    });
    if let Value::Object(members) = &mut schema {
        members.insert("description".to_owned(), ROW_UNITS.into());
    }
    schema
}

/// How a row read in another unit than characters carries both, as [`encode`] writes it.
const ROW_UNITS: &str = "One row per record. Its spans count in the unit the client was opened \
    with, such as UTF-8 bytes or UTF-16 units. When that unit gives any span other numbers than \
    characters do, the row also carries \"saved\": the same row with every span in characters, \
    and each annotate entry whose spans moved carries its own \"saved\" too. Read the row's \
    spans for positions in the caller's text; save \"saved\", which counts characters whichever \
    library reads it. A row whose spans do not move has no \"saved\".";

fn description_output() -> Value {
    schemars::schema_for!(Description).to_value()
}

fn describe(allowed: &Allowed) -> Result<Value, Error> {
    let operations = OPERATIONS
        .iter()
        .filter(|operation| allowed.runs(operation))
        .map(|operation| {
            let mut input = (operation.input)();
            match input.get_mut("anyOf").and_then(Value::as_array_mut) {
                Some(branches) => {
                    for branch in branches {
                        operation_member(branch, operation.name);
                    }
                }
                None => operation_member(&mut input, operation.name),
            }
            Described {
                name: operation.name,
                input,
                output: (operation.output)(),
            }
        })
        .collect();
    let description = Description {
        interface: Interface {
            major: crate::ABI_VERSION >> 16,
            minor: crate::ABI_VERSION & 0xffff,
        },
        backends: (crate::BackendName::ALL.iter())
            .map(|backend| backend.as_str())
            .collect(),
        operations,
        codes: Code::ALL
            .iter()
            .map(|&code| Coded {
                code,
                family: code.family().as_str(),
                class: code.class().as_str(),
            })
            .collect(),
        layer_sites: LayerSite::ALL
            .iter()
            .map(|&site| Sited {
                site,
                code: site.code(),
                named: site.named(),
            })
            .collect(),
    };
    serde_json::to_value(description).map_err(|_| {
        Error::from_contract(Code::InternalBug, "the description could not be encoded")
    })
}

/// A schema that admits what any of the schemas admits. Each schema's
/// definitions move to the top, where their references point.
fn any_of(schemas: impl IntoIterator<Item = Value>) -> Value {
    let mut definitions = serde_json::Map::new();
    let branches: Vec<Value> = schemas
        .into_iter()
        .map(|mut branch| {
            if let Some(object) = branch.as_object_mut() {
                object.remove("$schema");
                if let Some(Value::Object(defined)) = object.remove("$defs") {
                    definitions.extend(defined);
                }
            }
            branch
        })
        .collect();
    serde_json::json!({"anyOf": branches, "$defs": definitions})
}

/// Add `name` to an object schema's properties.
fn member(schema: &mut Value, name: &str, property: Value) {
    if let Some(object) = schema.as_object_mut() {
        let properties = object
            .entry("properties")
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if let Some(properties) = properties.as_object_mut() {
            properties.insert(name.to_owned(), property);
        }
    }
}

/// Add the required `operation` member that names `operation` to an input schema.
fn operation_member(schema: &mut Value, operation: &str) {
    member(
        schema,
        "operation",
        serde_json::json!({"const": operation, "description": "The operation to run."}),
    );
    if let Some(object) = schema.as_object_mut() {
        let required = object
            .entry("required")
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(required) = required.as_array_mut() {
            required.insert(0, Value::from("operation"));
        }
    }
}

/// The members back as one object, each as written, so the operation's own
/// admission still refuses a repeated member inside them.
pub(crate) fn rejoin(fields: &[(String, Box<RawValue>)]) -> String {
    format!(
        "{{{}}}",
        fields
            .iter()
            .map(|(key, value)| format!("{}:{}", Value::String(key.clone()), value.get()))
            .collect::<Vec<_>>()
            .join(",")
    )
}

/// A request's top-level members in order, each kept as written. A repeated
/// member is refused, as the operation's own admission refuses one inside it.
#[derive(Debug)]
pub(crate) struct Members(pub(crate) Vec<(String, Box<RawValue>)>);

impl<'de> serde::Deserialize<'de> for Members {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Debug)]
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Members;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a map")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Members, A::Error> {
                let mut seen = std::collections::HashSet::new();
                let mut members = Vec::new();
                while let Some(key) = map.next_key::<String>()? {
                    if !seen.insert(key.clone()) {
                        return Err(serde::de::Error::custom(format_args!(
                            "duplicate field `{key}`"
                        )));
                    }
                    members.push((key, map.next_value()?));
                }
                Ok(Members(members))
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

fn invalid(message: String) -> Error {
    Error::new(ErrorKind::Question, message)
}

fn request_error(error: &serde_json::Error) -> Error {
    invalid(diagnostic::context("request", &error.to_string()))
}

/// The error a language layer raises itself, worded by the core: a closed
/// client (`usage.closed`), a host value that cannot become settings, a question
/// or a record (`usage.settings`, `usage.question`, `record.invalid`), a cancelled
/// call (`local.cancelled`), a collection given to `function` where one record
/// belongs (`usage.record-kind`), or a library built for another interface major
/// version (`usage.abi`). Any other code words an unsupported argument.
#[must_use]
pub fn layer_error(code: Code, function: Option<FunctionName>, language: Language) -> Error {
    let conversion = |field, what| {
        Error::from_contract(
            code,
            diagnostic::requirement(
                field,
                what,
                "an incompatible host value (contents redacted)",
            ),
        )
    };
    match (code, function) {
        (Code::UsageClosed, _) => Error::from_contract(
            code,
            diagnostic::requirement("client", "an open client", "a closed client"),
        ),
        (Code::UsageSettings, _) => conversion("settings", "a JSON-representable settings object"),
        (Code::UsageQuestion, _) => conversion("question", "a JSON-representable question object"),
        (Code::RecordInvalid, _) => {
            Error::from_contract(code, "the host value cannot be represented as a record")
        }
        (Code::LocalCancelled, _) => crate::retry::cancelled(),
        (Code::UsageAbi, _) => crate::contract_driver::abi_error(),
        (Code::UsageRecordKind, Some(function)) => {
            Error::hinted(code, Hint::OneRecord(function), Some(language))
        }
        _ => argument_error(code),
    }
}

/// A refusal a language layer makes about a value it holds, in a case the
/// core also refuses. The layer names the site, and the core words it as its
/// own check does, so every language gives one code and one message.
#[non_exhaustive]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum LayerSite {
    /// A form's answer has no entry of the name (`usage.name`).
    FormName,
    /// A form entry asks another function than the one read (`usage.function`).
    FormFunction,
    /// An answer word is not a member of the caller's enum (`usage.question`).
    AnswerLabel,
    /// A saved question's choices, labels or levels are not the caller's enum,
    /// in order (`usage.question`).
    SavedDomain,
    /// A threshold JSON cannot carry, such as an infinite cut (`usage.threshold`).
    NonfiniteThreshold,
}

impl LayerSite {
    /// Every site, in the order `describe` lists them.
    pub const ALL: &'static [Self] = &[
        Self::FormName,
        Self::FormFunction,
        Self::AnswerLabel,
        Self::SavedDomain,
        Self::NonfiniteThreshold,
    ];

    /// The site's name, as `describe` lists it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FormName => "form_name",
            Self::FormFunction => "form_function",
            Self::AnswerLabel => "answer_label",
            Self::SavedDomain => "saved_domain",
            Self::NonfiniteThreshold => "nonfinite_threshold",
        }
    }

    /// The code the core gives this case.
    #[must_use]
    pub const fn code(self) -> Code {
        match self {
            Self::FormName => Code::UsageName,
            Self::FormFunction => Code::UsageFunction,
            Self::AnswerLabel | Self::SavedDomain => Code::UsageQuestion,
            Self::NonfiniteThreshold => Code::UsageThreshold,
        }
    }

    /// Whether the core's words name the entry.
    #[must_use]
    pub const fn named(self) -> bool {
        matches!(self, Self::FormName | Self::FormFunction)
    }

    /// The core's refusal for this case. A form site needs the entry's
    /// `name`; the others take none.
    /// # Errors
    /// Refuses a name missing for a form site, or given for another, with
    /// `usage.argument`.
    pub fn error(self, name: Option<&str>) -> Result<Error, Error> {
        Ok(match (self, name) {
            (Self::FormName, Some(name)) => crate::results::missing_entry(name),
            (Self::FormFunction, Some(name)) => crate::results::entry_function(name),
            (Self::AnswerLabel, None) => crate::questions::__choice::unknown_label(),
            (Self::SavedDomain, None) => crate::questions::domain_mismatch(),
            (Self::NonfiniteThreshold, None) => crate::core::invalid_threshold(),
            _ => {
                return Err(Error::from_contract(
                    Code::UsageArgument,
                    diagnostic::requirement(
                        "name",
                        if self.named() {
                            "the form entry's name"
                        } else {
                            "no name for this site"
                        },
                        if self.named() { "none" } else { "a name" },
                    ),
                ));
            }
        })
    }
}

/// An unsupported argument value, worded for its code.
pub(crate) fn argument_error(code: Code) -> Error {
    let (field, expected) = match code {
        Code::UsageBackend => ("backend", "a known backend"),
        Code::UsageFunction => ("function", "a known function"),
        Code::UsageRecordKind => ("record kind", "a known record kind"),
        Code::UsageOffsets => ("offsets", "a known string offset unit"),
        Code::UsageName => ("name", "the name of an existing question"),
        _ => ("argument", "a supported argument value"),
    };
    Error::from_contract(
        code,
        diagnostic::requirement(field, expected, "an unsupported value"),
    )
}
