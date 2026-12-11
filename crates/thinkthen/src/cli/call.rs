//! The general call from the shell: one request in, one JSON result per line.
use crate::{Cancel, Error, Step};
use clap::{Arg, ArgMatches, Command};
use std::io::Write;

pub(super) fn command() -> Command {
    Command::new("call")
        .about("Run one JSON request, such as an ask, route, experiment, audit or describe operation; prints JSON Lines")
        .arg(
            Arg::new("request")
                .value_name("FILE")
                .help("Request JSON; default: standard input"),
        )
}

/// The call takes the client options experiments take; its help lists only these.
pub(super) use super::experiment::INHERITED;

pub(super) fn run(
    args: &ArgMatches,
    cancel: &Cancel,
    account: &crate::usage::Account,
) -> Result<u8, Error> {
    super::audit::offline_options(args, &command(), INHERITED)?;
    let path = args
        .get_one::<String>("request")
        .map_or("-", String::as_str);
    // Stop reading one byte past the core's limit, and refuse as the core does.
    let allowed = crate::Allowed::default();
    let request = super::audit::read_bounded(path, allowed.request_bytes(), cancel, move || {
        allowed.oversized(&format!("more than {} bytes", allowed.request_bytes()))
    })?;
    let client =
        || super::options::client(args, account).map(|engine| engine.cancel(cancel.clone()));
    let mut call = crate::call(
        &request,
        client,
        crate::Language::Command,
        crate::OffsetUnit::CodePoints,
    )?;
    // The request carries every record, so input ends before the first read.
    call.end_input();
    let quiet = super::options::switch(args, "quiet")?;
    let mut failed = false;
    loop {
        match call.next_step()? {
            Step::Result(result) => {
                // A failed row, or an experiment step that counts failed records.
                failed |= result.get("status").and_then(serde_json::Value::as_str)
                    == Some("failed")
                    || (result.get("kind").and_then(serde_json::Value::as_str)
                        == Some("thinkthen.experiment/1")
                        && result
                            .get("failed")
                            .and_then(serde_json::Value::as_u64)
                            .is_some_and(|failed| failed > 0));
                if !quiet {
                    writeln!(std::io::stdout().lock(), "{result}")
                        .map_err(|error| super::output_error(error, cancel))?;
                }
            }
            Step::NeedsInput => call.end_input(),
            Step::Finished => return Ok(if failed { 6 } else { 0 }),
        }
    }
}
