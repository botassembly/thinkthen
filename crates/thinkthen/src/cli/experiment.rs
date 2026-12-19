//! Experiment command wiring; the library owns the spec, the split and the report.
use crate::experiment::{self, Request, Stage};
use crate::{Cancel, Error};
use clap::{Arg, ArgAction, ArgMatches, Command};

pub(super) fn command() -> Command {
    Command::new("experiment")
        .about("Ask a spec's side questions, fit or run its eval, and print one JSON report")
        .arg(
            Arg::new("action")
                .required(true)
                .value_name("ACTION")
                .value_parser(["run", "freeze"])
                .help("run scores the check part; freeze scores the held-out part once"),
        )
        .arg(Arg::new("spec").required(true).value_name("SPEC").help(
            "Experiment JSON file; answers are saved in a folder beside it named for \
                     the file without its extension, such as refund.experiment for refund.json",
        ))
        .arg(
            Arg::new("offline")
                .long("offline")
                .action(ArgAction::SetTrue)
                .help("Use only saved answers and make no model call"),
        )
        .arg(
            Arg::new("allow-shell")
                .long("allow-shell")
                .action(ArgAction::SetTrue)
                .help("Allow the spec's eval program to run"),
        )
        .after_help(
            "Reference: https://thinkthen.dev/command-line/guide/#run-a-side-question-experiment",
        )
}

/// Inherited options the experiment command accepts; its help lists only these.
pub(super) const INHERITED: &[&str] = &[
    "backend",
    "model",
    "url",
    "batch",
    "max-requests",
    "timeout",
    "usage",
    "quiet",
    "color",
];

pub(super) fn run(
    args: &ArgMatches,
    cancel: &Cancel,
    account: &crate::usage::Account,
) -> Result<u8, Error> {
    super::audit::offline_options(args, &command(), INHERITED)?;
    let text = |name| {
        args.get_one::<String>(name)
            .ok_or_else(|| super::options::usage(name, "a value", "absent argument"))
    };
    let request = Request {
        action: if text("action")? == "freeze" {
            Stage::Freeze
        } else {
            Stage::Run
        },
        spec: text("spec")?.into(),
        offline: args.get_flag("offline"),
        allow_shell: args.get_flag("allow-shell"),
    };
    let engine = request.engine(|| super::options::client(args, account))?;
    let outcome = experiment::execute(&request, engine.as_ref(), cancel)?;
    super::audit::output(args, cancel, &outcome.report)?;
    Ok(if outcome.failed { 6 } else { 0 })
}
