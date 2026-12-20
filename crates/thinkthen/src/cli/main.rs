//! The command translates shell conventions to the typed library.
mod audit;
mod call;
mod diff;
mod execute;
mod experiment;
mod grammar;
mod help;
mod input;
mod invocation;
mod jsonl;
mod options;
mod question_options;
mod recover;
mod render;
mod review;
mod route;
mod routine;
mod rule;
mod saved_run;
mod syntax;
mod table;

use crate::core::local;
use crate::{Cancel, Code, Error, Family};
use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};

const FORCED_REPORT_LIMIT: std::time::Duration = std::time::Duration::from_secs(1);

pub(super) enum Exit {
    Code(u8),
    #[cfg(windows)]
    Process(i32),
}

pub(crate) fn main() -> ExitCode {
    let cancel = Cancel::default();
    let interrupt_notice = Arc::new(Mutex::new(None));
    let result = run(&cancel, &interrupt_notice);
    let flush = io::stdout()
        .flush()
        .map_err(|error| output_error(error, &cancel));
    let result = result.and_then(|exit| flush.map(|()| exit));
    match result {
        _ if cancel.is_cancelled() => {
            let notice = interrupt_notice
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(notice) = notice {
                let _ = notice.recv_timeout(std::time::Duration::from_secs(1));
            }
            ExitCode::from(130)
        }
        Err(error) if broken_pipe(&error) => ExitCode::from(141),
        Err(error) if error.code() == Code::LocalCancelled => ExitCode::from(130),
        Err(error) => {
            report(&error);
            ExitCode::from(family_code(error.code().family()))
        }
        Ok(Exit::Code(code)) => ExitCode::from(code),
        #[cfg(windows)]
        Ok(Exit::Process(code)) => std::process::exit(code),
    }
}

fn run(
    cancel: &Cancel,
    interrupt_notice: &Arc<Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
) -> Result<Exit, Error> {
    crate::config::warn_ignored();
    let matches = match syntax::parse(cancel)? {
        syntax::Parsed::Matches(matches) => matches,
        syntax::Parsed::Exit(code) => return Ok(Exit::Code(code)),
    };
    let Some((function, args)) = matches.subcommand() else {
        return Ok(Exit::Code(2));
    };
    if function == "completions" {
        let mut bytes = Vec::new();
        if let Some(shell) = args.get_one::<clap_complete::Shell>("shell") {
            clap_complete::generate(*shell, &mut grammar::command(), "thinkthen", &mut bytes);
        }
        io::stdout()
            .write_all(&bytes)
            .map_err(|error| output_error(error, cancel))?;
        return Ok(Exit::Code(0));
    }
    if function == "man" {
        clap_mangen::Man::new(grammar::command())
            .render(&mut io::stdout())
            .map_err(|error| output_error(error, cancel))?;
        return Ok(Exit::Code(0));
    }
    let usage_requested =
        options::boolean("usage", options::explicit(args, "usage"))?.unwrap_or(false);
    let allowance = if matches!(
        function,
        "audit" | "diff" | "recover" | "review" | "routine"
    ) {
        None
    } else {
        options::request_limit(args)?
    };
    let account = crate::usage::Account::new(allowance);
    let signal = cancel.clone();
    let handler_notice = interrupt_notice.clone();
    let result = ctrlc::set_handler(move || {
        if signal.is_cancelled() {
            let mut errors = Vec::new();
            for cleanup in [crate::runs::force_cleanup(), crate::files::force_cleanup()] {
                if let Err(error) = cleanup {
                    errors.push(error);
                }
            }
            if !errors.is_empty() {
                report_bounded(errors, FORCED_REPORT_LIMIT);
            }
            signal_hook::low_level::exit(130);
        }
        // Publish the notice writer before cancellation can finish main. Keep
        // this callback free to handle another interrupt if stderr blocks.
        let mut notice = handler_notice
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        signal.cancel();
        let (finished, completion) = std::sync::mpsc::channel();
        *notice = Some(completion);
        let _ = std::thread::Builder::new().spawn(move || {
            let _ = writeln!(
                io::stderr().lock(),
                "thinkthen: cancelling; press Ctrl-C again to exit"
            );
            let _ = finished.send(());
        });
    })
    .map_err(|_| local("the interrupt handler could not be installed"))
    .and_then(|()| execute::invocation(function, args, cancel, &account));
    account.settle(&crate::Cancel::default());
    if usage_requested && !options::switch(args, "quiet").unwrap_or(false) {
        #[derive(serde::Serialize)]
        struct Summary {
            kind: &'static str,
            status: &'static str,
            usage: crate::Usage,
            #[serde(skip_serializing_if = "Option::is_none")]
            cost: Option<Option<f64>>,
            #[serde(skip_serializing_if = "std::collections::BTreeSet::is_empty")]
            cost_unknown: std::collections::BTreeSet<crate::usage::CostUnknown>,
        }
        let status = if cancel.is_cancelled() {
            "cancelled"
        } else if matches!(&result, Ok(Exit::Code(0 | 1 | 3))) {
            "completed"
        } else {
            "failed"
        };
        let (usage, cost) = account.snapshot_with_cost();
        let summary = Summary {
            kind: "thinkthen.usage/1",
            status,
            usage,
            cost: cost.cost,
            cost_unknown: cost.unknown,
        };
        if let Ok(text) = serde_json::to_string(&summary) {
            let _ = writeln!(io::stderr().lock(), "{text}");
        }
    }
    result
}

fn output_error(error: io::Error, cancel: &Cancel) -> Error {
    if cancel.is_cancelled() {
        return crate::retry::cancelled();
    }
    let mut failure = local("standard output could not be written");
    failure.source = Some(std::sync::Arc::new(error));
    failure
}

fn broken_pipe(error: &Error) -> bool {
    std::error::Error::source(error)
        .and_then(|source| source.downcast_ref::<io::Error>())
        .is_some_and(|source| source.kind() == io::ErrorKind::BrokenPipe)
}

/// A text line's field excludes its line ending, while its original keeps it.
fn field(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

fn report(error: &Error) {
    let _ = writeln!(
        io::stderr().lock(),
        "thinkthen: {}: {error}",
        error.code().as_str()
    );
}

fn report_bounded(errors: Vec<Error>, limit: std::time::Duration) {
    let (finished, completion) = std::sync::mpsc::channel();
    if std::thread::Builder::new()
        .spawn(move || {
            for error in &errors {
                report(error);
            }
            let _ = finished.send(());
        })
        .is_ok()
    {
        let _ = completion.recv_timeout(limit);
    }
}
const fn family_code(family: Family) -> u8 {
    match family {
        Family::Usage => 2,
        Family::Record => 6,
        Family::Backend => 6,
        Family::Local => 5,
        Family::Internal => 5,
    }
}
