//! Ask typed questions about text and branch on the answer.
//!
//! Build a question and run it on one record with [`Engine::run`], which
//! returns a failed judgement as an error at the call. Take the successful
//! result's answer with [`Row::into_answer`], which refuses "not sure".
//! Bulk rows and form entries also refuse failed answer reads, so neither
//! missing-answer state can quietly become "no".
//!
//! # Setup
//!
//! [`Engine::from_env`] reads `THINKTHEN_BACKEND`, the backend's key variable
//! (such as `THINKTHEN_API_KEY`) and `THINKTHEN_BATCH`, as the command does.
//! [`Settings`] builds an engine from explicit values instead.
//!
//! ```no_run
//! use thinkthen::{Decide, Engine};
//!
//! let engine = Engine::from_env()?;
//! let refund = Decide::new("Does the customer ask for a refund?")?;
//! let is_refund: bool = engine.run(&refund, "Please refund my order.")?.into_answer()?;
//! if is_refund {
//!     println!("send it to the refund queue");
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! In the examples below, `engine` is an [`Engine`] made this way.
//!
//! # One answer per function
//!
//! ```
//! # use thinkthen::{BackendName, Settings};
//! use thinkthen::{Choose, Decide, Find, Recognize, Relate, RelationRule, Score, Tag};
//! # let engine = Settings::default().with_backend(BackendName::Stub).engine(|_| None)?;
//!
//! let refund = Decide::new("Does the customer ask for a refund?")?;
//! let is_refund: bool = engine.run(&refund, "Please refund my order.")?.into_answer()?;
//!
//! let team = Choose::with_strings("Which team owns this?", ["billing", "shipping", "other"])?;
//! let owner: String = engine.run(&team, "My parcel went to the wrong address.")?.into_answer()?;
//! assert!(["billing", "shipping", "other"].contains(&owner.as_str()));
//!
//! let topics = Tag::with_strings("Which topics does it raise?", ["billing", "shipping"])?;
//! let raised: Vec<String> = engine.run(&topics, "Charged twice, still no parcel.")?.into_answer()?;
//!
//! let urgency = Score::with_strings("How urgent is it?", ["low", "medium", "high"])?;
//! let how_urgent: f64 = engine.run(&urgency, "The site is down for everyone.")?.into_answer()?;
//! assert!((0.0..=1.0).contains(&how_urgent));
//!
//! // Spans are UTF-8 byte offsets, so they slice the text directly.
//! let policy = "Café orders ship daily.\nReturns close after 30 days.";
//! let deadline = Find::new("Which line gives the return deadline?")?;
//! if let Some(line) = engine.run(&deadline, policy)?.into_answer()? {
//!     assert_eq!(&policy[line.start()..line.end()], line.text());
//! }
//!
//! let people = Recognize::new(["person", "place"])?;
//! let names = engine.run(&people, "Ada Lovelace lived in London.")?.into_answer()?;
//! for name in &names {
//!     println!("{}: {}", name.kind(), name.text());
//! }
//!
//! let lives_in = Relate::new([RelationRule::new("person", "place", "lives_in")?])?;
//! let relations = engine.run(&lives_in, "Ada Lovelace lived in London.")?.into_answer()?;
//! # let _ = (is_refund, raised, relations);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Not sure
//!
//! A band threshold leaves a middle where the answer is not sure. `into_answer`
//! returns [`NoAnswer::Unsure`] there. A successful scalar result cannot be
//! failed, but the shared [`NoAnswer`] type retains [`NoAnswer::Failed`] for
//! bulk rows and form entries. The static match below therefore names both
//! variants. [`Status`] and [`Outcome`] are closed too.
//!
//! ```
//! # use thinkthen::{BackendName, Settings};
//! use thinkthen::{Decide, NoAnswer, Threshold};
//! # let engine = Settings::default().with_backend(BackendName::Stub).engine(|_| None)?;
//! let refund = Decide::new("Does the customer ask for a refund?")?
//!     .threshold(Threshold::band(0.2, 0.8)?);
//! let next_step = match engine.run(&refund, "I want to send this back.")?.into_answer() {
//!     Ok(true) => "refund queue",
//!     Ok(false) => "no action",
//!     Err(NoAnswer::Unsure { .. }) => "a person reviews it",
//!     Err(NoAnswer::Failed(error)) => return Err(error.into()),
//! };
//! # let _ = next_step;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Many records
//!
//! [`Engine::rows`] takes any owned iterator of records and yields one row per
//! record, in input order; a failed record is a row, and the call goes on.
//! [`Engine::filter`] yields only the kept items, and
//! [`Engine::rows`] with decide yields every state. [`Engine::rank`]
//! yields each item with its row, best first.
//!
//! ```
//! # use thinkthen::{BackendName, Settings};
//! use thinkthen::{AnnotatableQuestion, Annotate, Choose, Decide, Rank};
//! # let engine = Settings::default().with_backend(BackendName::Stub).engine(|_| None)?;
//! let refund = Decide::new("Does the customer ask for a refund?")?;
//! let tickets = vec!["Refund me, please.", "Thanks for the quick help!"];
//! let mut refund_requests = Vec::new();
//! for row in engine.rows(&refund, tickets)? {
//!     let is_refund: bool = row?.into_answer()?;
//!     refund_requests.push(is_refund);
//! }
//! assert_eq!(refund_requests.len(), 2);
//!
//! let severity = Rank::with_strings("How severe is the outage?", ["minor", "major", "total"])?;
//! let outages = ["One page is slow.", "Nothing loads."];
//! for ranked in engine.rank(&severity, outages)? {
//!     let row = ranked?;
//!     println!("{} {}", row.answer()?, row.item());
//! }
//!
//! let team = Choose::with_strings("Which team owns this?", ["billing", "shipping"])?;
//! let form = Annotate::new([
//!     ("refund", AnnotatableQuestion::from(refund)),
//!     ("team", AnnotatableQuestion::from(team)),
//! ])?;
//! let triage = engine.run(&form, "Refund my lost parcel.")?;
//! println!("{triage}");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Async
//!
//! With the `stream` feature, `Rows::into_stream` turns rows into a
//! `futures_core::Stream` that is only a stream, so `StreamExt` helpers apply
//! without clashing with `Iterator`. No async runtime comes with the crate.
//!
//! # The general call
//!
//! [`call`] runs one request written as JSON. The request names an operation,
//! such as `ask`, `route` or `describe`, and [`OperationCall::next_step`]
//! gives each result as JSON. `describe` lists every operation with its
//! schemas. The `thinkthen call` command and the libraries for other languages
//! run the same requests.
//!
//! # Features
//!
//! - `command` (default) builds the `thinkthen` command. Library users turn it
//!   off with `default-features = false`.
//! - `stream` adds async streams.
//! - `layer` exposes what the shared C library and the other language libraries
//!   share beside the general call. It is hidden from these pages and is not a
//!   stable API.
#![cfg_attr(docsrs, feature(doc_cfg))]
extern crate self as thinkthen;
/// The engine package version, shared with its command and bindings.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
#[cfg(feature = "command")]
mod access;
/// Offline evaluation of saved typed answers against caller labels.
mod analysis;
mod backend;
mod batch;
mod config;
mod contract_driver;
mod contract_request;
mod core;
mod descriptions;
mod engine;
mod experiment;
mod operation;
mod retry;
mod routine;
mod settings;
mod traits;
mod transport;
mod usage;
pub(crate) use backend::BackendTable;
pub use backend::Key;
pub use batch::Batch;
pub use config::BackendPrice;
#[cfg(feature = "layer")]
#[doc(hidden)]
pub use contract_driver::layer;
pub use contract_driver::{
    AnyCall, AnyRows, Call, FilterError, Items, Kept, KeptRows, Ranked, RecordRows, RecordSender,
    Rows,
};
#[cfg(feature = "stream")]
pub use contract_driver::{AnyRowStream, ItemStream, KeptStream, RecordRowStream, RowStream};
pub use contract_request::Request;
pub use core::image::Image;
pub use core::routine::{
    MAX_ROUTINE_STEPS, RoutineAnswerType, RoutineId, RoutineInput, RowCardinality, StepWhen,
    WhenAnswer, validate_routine_id, validate_routine_name,
};
#[doc(hidden)]
pub use core::{ABI_VERSION, OffsetUnit};
pub use core::{
    Class, Code, Cut, Distinct, Error, Family, Language, Pointer, Probability, Threshold,
};
pub(crate) use core::{ErrorKind, Hint, Limits};
#[cfg(feature = "command")]
pub(crate) use core::{TOOLBOX_LIMIT, escape_diagnostic};
pub use core::{questions, records, results};
pub use engine::Engine;
#[cfg(feature = "layer")]
#[doc(hidden)]
pub use operation::RowEvent;
pub use operation::{
    Allowed, ErrorReport, LayerSite, OperationCall, Step, call, error_json, layer_error, printed,
    row_text, saved_row_schema,
};
pub use questions::{
    AnnotatableQuestion, Annotate, Choose, Decide, Filter, Find, FindUnit, FunctionName, Question,
    Rank, Recognize, Relate, RelationRule, Score, SimpleQuestion, Tag, Toolbox,
};
pub use records::{Record, RecordId};
pub use results::*;
pub use retry::Cancel;
pub(crate) use retry::RetryPolicy;
pub use routine::{
    Routine, RoutineDescription, RoutineListResponse, RoutineRegistry, RoutineSummary,
};
pub use settings::{BackendName, Retry, Settings};
pub use usage::{TokenUsage, Usage};
#[cfg(feature = "command")]
#[path = "cli/main.rs"]
mod command;
pub(crate) mod files;
mod routing;
pub(crate) mod runs;
/// Entrypoint for the crate's executable, compiled only with command support.
#[cfg(feature = "command")]
#[doc(hidden)]
#[must_use]
pub fn command_main() -> std::process::ExitCode {
    command::main()
}
