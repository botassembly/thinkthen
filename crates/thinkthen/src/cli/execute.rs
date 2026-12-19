//! Shared stream execution, progress and command completion reduction.
use super::{
    input::{Input, InputEvent},
    options::{self, Output},
};
use crate::analysis::capture::RunOutput;
use crate::contract_driver::driver::{Driver, Event};
use crate::results::{AnyRow, Outcome};
use crate::{Cancel, Engine, Error, Request, Status};
use clap::ArgMatches;
use std::io::{self, IsTerminal, Write};

pub(super) fn invocation(
    function: &str,
    args: &ArgMatches,
    cancel: &Cancel,
    account: &crate::usage::Account,
) -> Result<super::Exit, Error> {
    if function == "audit" {
        return super::audit::run(args, cancel).map(super::Exit::Code);
    }
    if function == "diff" {
        return super::diff::run(args, cancel).map(super::Exit::Code);
    }
    if function == "call" {
        return super::call::run(args, cancel, account).map(super::Exit::Code);
    }
    if function == "experiment" {
        return super::experiment::run(args, cancel, account).map(super::Exit::Code);
    }
    if function == "route" {
        return super::route::run(args, cancel, account).map(super::Exit::Code);
    }
    if function == "routine" {
        return super::routine::run(args, cancel).map(super::Exit::Code);
    }
    if function == "review" {
        return super::review::run(args, cancel).map(super::Exit::Code);
    }
    if function == "recover" {
        return super::recover::run(args).map(super::Exit::Code);
    }
    let output = Output::resolve(args)?;
    let verbose_account;
    let account = if output.verbose {
        verbose_account = account.with_transport_diagnostic(|number, elapsed, error| {
            let _ = writeln!(
                io::stderr().lock(),
                "thinkthen: attempt {number} after {} ms: {}: {error}",
                elapsed.as_millis(),
                error.code().as_str()
            );
        });
        &verbose_account
    } else {
        account
    };
    if let Some(rule) = args
        .try_get_one::<String>("rule")
        .ok()
        .flatten()
        .filter(|_| matches!(function, "decide" | "choose"))
    {
        return super::rule::run(args, function, rule, &output, cancel, account)
            .map(super::Exit::Code);
    }
    let (input, target) = if function == "run" {
        let (target, files) = super::saved_run::target(args)?;
        let input = if args.get_one::<String>("text").is_some() {
            Input::resolve(function, args)?
        } else {
            Input::from_files(function, args, files)?
        };
        (input, Some(target))
    } else {
        (Input::resolve(function, args)?, None)
    };
    if output.check && function != "run" {
        input.check(function)?;
    }
    if target.is_none() {
        super::table::validate(&input, args, output.json)?;
    }
    if !output.quiet
        && input.sources.iter().any(|(path, _)| path == "-")
        && io::stdin().is_terminal()
    {
        let _ = writeln!(
            io::stderr().lock(),
            "reading standard input; press Ctrl-D to end"
        );
    }
    if let Some(target) = target {
        return super::saved_run::run(args, &target, input, &output, cancel, account);
    }
    let request = super::invocation::request(function, args)?;
    output.validate_function(request.question().function())?;
    if input.images() {
        request.question().check_image()?;
    }
    if !input.table() && options::explicit(args, "into").is_some() {
        return super::jsonl::run(input, args, &request, &output, cancel, account)
            .map(super::Exit::Code);
    }
    let engine = options::client(args, account)?;
    if input.images() {
        engine.backend().check_image()?;
    }
    if input.table() {
        super::table::run(&input, args, &request, &engine, cancel, output.quiet)
            .map(super::Exit::Code)
    } else {
        stream(
            input,
            &output,
            &request,
            &engine,
            cancel,
            run_output(args),
            None,
        )
        .map(super::Exit::Code)
    }
}

pub(super) fn run_output(args: &ArgMatches) -> Option<RunOutput> {
    args.get_one::<String>("save-run").map(|path| RunOutput {
        path: path.into(),
        meaning: options::explicit(args, "question-meaning"),
    })
}

pub(super) fn stream_representation(selection: &[crate::Pointer]) -> String {
    let fields = selection
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    format!("cli-record/v1:{fields:?}")
}

pub(super) fn stream(
    input: Input,
    output: &Output,
    request: &Request,
    engine: &Engine,
    cancel: &Cancel,
    run_output: Option<RunOutput>,
    rule: Option<&crate::analysis::Rule>,
) -> Result<u8, Error> {
    let originals = !output.quiet
        && !output.json
        && matches!(
            request.question(),
            crate::Question::Filter(_) | crate::Question::Rank(_)
        );
    let mut originals = originals.then(super::render::Originals::new).transpose()?;
    let single_image = input.images() && input.sources.len() == 1;
    let single_text = input.sources.len() == 1
        && input
            .sources
            .iter()
            .all(|(_, format)| *format == super::input::Format::Text);
    let multiple_text = input.sources.len() > 1
        && input
            .sources
            .iter()
            .all(|(_, format)| *format == super::input::Format::Text);
    let keyed = input.sources.len() > 1
        || input
            .sources
            .iter()
            .any(|(_, format)| *format != super::input::Format::Text);
    let keyed = keyed && !single_image;
    let items = !output.quiet && output.json && !input.images() && (keyed || run_output.is_some());
    let representation = run_output
        .as_ref()
        .map(|_| stream_representation(&input.selection));
    let mut input = super::input::StreamInput::new(input, cancel.clone())?;
    let engine = engine.clone().cancel(cancel.clone());
    // Rank reads as it asks, so with --top it holds only the best rows, and a
    // finite call sends full batches because no answer prints before the end.
    let mut call = if matches!(request.question(), crate::Question::Rank(_)) {
        Driver::open_finite(&engine, request, crate::OffsetUnit::CodePoints)?
    } else {
        Driver::open(&engine, request, crate::OffsetUnit::CodePoints)?
    };
    call.capture_run(run_output, &engine, request, || {
        representation.unwrap_or_default()
    })?;
    let mut completion = Completion::default();
    let start = std::time::Instant::now();
    loop {
        if cancel.is_cancelled() {
            return Err(crate::retry::cancelled());
        }
        match call.next_event()? {
            Event::NeedsInput => match input.poll()? {
                InputEvent::Record(record, bytes) => {
                    if let Some(originals) = &mut originals {
                        originals.push(&bytes)?;
                    }
                    call.send(record)?;
                }
                InputEvent::Finished => call.end_input(),
                InputEvent::Pending => {}
            },
            Event::Row(row) => {
                let row = match rule {
                    Some(rule) => rule.apply(row)?,
                    None => row,
                };
                if !output.quiet && io::stderr().is_terminal() {
                    let _ = write!(io::stderr().lock(), "\r\x1b[2K");
                }
                if single_text
                    && row
                        .failure()
                        .is_some_and(|error| error.code() == crate::Code::RecordEmpty)
                {
                    if let Some(error) = row.failure() {
                        super::report(error);
                    }
                    return Ok(2);
                }
                completion.row(&row);
                report_failure(&row, input.origin(row.position()));
                if output.quiet {
                    continue;
                }
                if items {
                    let item = super::render::item(&row)?;
                    super::render::item_row(&row, &item, cancel)?;
                } else if let Some(originals) = &mut originals {
                    if super::render::keeps(&row) {
                        originals.write(row.position(), cancel)?;
                    }
                } else {
                    let key = keyed.then(|| {
                        if multiple_text {
                            input.origin(row.position()).to_owned()
                        } else {
                            row.id()
                                .map(record_key)
                                .unwrap_or_else(|| row.position().to_string())
                        }
                    });
                    super::render::keyed_row(&row, output.json, key.as_deref(), cancel)?;
                }
                if !output.quiet && io::stderr().is_terminal() {
                    let _ = write!(
                        io::stderr().lock(),
                        "\rthinkthen: {} rows, {} failed",
                        completion.rows,
                        completion.failed
                    );
                }
            }
            Event::Finished => break,
        }
    }
    if !output.quiet && io::stderr().is_terminal() {
        let _ = write!(io::stderr().lock(), "\r\x1b[2K");
    }
    if output.verbose {
        let _ = writeln!(
            io::stderr().lock(),
            "thinkthen: {} rows, {} failed, {:.3}s",
            completion.rows,
            completion.failed,
            start.elapsed().as_secs_f64()
        );
    }
    call.save_run(cancel)?;
    Ok(completion.code(output.check))
}

#[derive(Default)]
pub(super) struct Completion {
    rows: u64,
    failed: u64,
    yes: bool,
    unsure: u64,
}
impl Completion {
    pub(super) fn row(&mut self, row: &AnyRow) {
        self.rows += 1;
        if row.failure().is_some() {
            self.failed += 1;
        }
        self.unsure += u64::from(row.status() == Status::Unsure);
        self.yes |= match row {
            AnyRow::Decide(r) => matches!(r.outcome(), Outcome::Answered { answer: true, .. }),
            AnyRow::Filter(r) => matches!(r.outcome(), Outcome::Answered { answer: true, .. }),
            AnyRow::Choose(r) => matches!(r.outcome(), Outcome::Answered { .. }),
            AnyRow::Find(r) => matches!(
                r.outcome(),
                Outcome::Answered {
                    answer: Some(_),
                    ..
                }
            ),
            _ => false,
        };
    }
    pub(super) const fn rows(&self) -> u64 {
        self.rows
    }
    pub(super) const fn failed(&self) -> u64 {
        self.failed
    }
    pub(super) fn summarize(&self, quiet: bool) {
        super::table::report_counts(self.unsure, self.failed, quiet);
    }
    pub(super) const fn code(&self, check: bool) -> u8 {
        if self.failed > 0 {
            6
        } else if !check || self.yes {
            0
        } else if self.unsure > 0 {
            3
        } else {
            1
        }
    }
}

pub(super) fn report_failure(row: &AnyRow, origin: &str) {
    if let Some(error) = row.failure() {
        let id = row.id().map(record_key).unwrap_or_else(|| "none".into());
        let _ = writeln!(
            io::stderr().lock(),
            "thinkthen: {}: position {} id {} file {}: {error}",
            error.code().as_str(),
            row.position(),
            crate::escape_diagnostic(&id),
            crate::escape_diagnostic(origin)
        );
    }
}

pub(super) fn record_key(id: &crate::RecordId) -> String {
    match id {
        crate::RecordId::Integer(value) => value.to_string(),
        crate::RecordId::Unsigned(value) => value.to_string(),
        crate::RecordId::String(value) => value.clone(),
    }
}
