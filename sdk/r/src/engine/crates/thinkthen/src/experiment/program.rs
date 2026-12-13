//! An agent's eval program runs like a toolbox shell step: reviewed cases in
//! as JSON Lines, one JSON value of scores out, and no backend key unless listed.
use super::spec::Program;
use crate::analysis::{Gold, GoldCase, Parts, SavedRun, id_key};
use crate::{Cancel, Error};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

const MAX_OUTPUT: u64 = 1024 * 1024;

#[derive(Serialize)]
struct Case<'a> {
    id: &'a crate::RecordId,
    part: &'static str,
    gold: Option<&'a Gold>,
    row: Option<&'a crate::AnyRow>,
}

/// One line per reviewed case in the visible parts, held out only when frozen.
pub(super) fn lines(
    run: &SavedRun,
    labels: &[GoldCase],
    parts: &Parts,
    held_out: bool,
) -> Result<Vec<u8>, Error> {
    let mut rows = BTreeMap::new();
    for row in &run.rows {
        if let Some(id) = row.id() {
            rows.insert(id_key(id)?, row);
        }
    }
    let mut cases = BTreeMap::new();
    for label in labels {
        cases.insert(id_key(&label.case_id)?, label);
    }
    let mut named = vec![("training", &parts.training), ("check", &parts.check)];
    if held_out {
        named.push(("held_out", &parts.held_out));
    }
    let mut bytes = Vec::new();
    for (part, groups) in named {
        for key in groups.iter().flatten() {
            let Some(label) = cases.get(key) else {
                continue;
            };
            let case = Case {
                id: &label.case_id,
                part,
                gold: label.gold.as_ref(),
                row: rows.get(key).copied(),
            };
            serde_json::to_writer(&mut bytes, &case)
                .map_err(|_| crate::core::local("an eval case could not be encoded"))?;
            bytes.push(b'\n');
        }
    }
    Ok(bytes)
}

fn failed(message: &str) -> Error {
    Error::from_contract(
        crate::Code::LocalEval,
        format!("the eval program {message}"),
    )
}

/// An eval program started in the spec's directory, waiting for its input.
pub(super) struct Started {
    child: crate::runs::OwnedChild,
    stdin: ChildStdin,
    stdout: ChildStdout,
    limit: Duration,
}

/// Start the program in the spec's directory, without any key variable it
/// does not list. Every check that needs no reviewed answer happens here, so
/// a freeze makes them before it claims the held-out part.
pub(super) fn start(program: &Program, directory: &Path) -> Result<Started, Error> {
    let (executable, arguments) = program
        .program
        .split_first()
        .filter(|(executable, _)| !executable.is_empty())
        .ok_or_else(|| super::invalid("the eval program needs an executable"))?;
    let mut command = Command::new(executable);
    command
        .args(arguments)
        .current_dir(if directory.as_os_str().is_empty() {
            Path::new(".")
        } else {
            directory
        })
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let table = crate::config::load()?;
    for key in table.key_variables() {
        if !program.env.iter().any(|name| name == key) {
            command.env_remove(key);
        }
    }
    let child = crate::runs::OwnedChild::spawn(&mut command)
        .map_err(|error| failed(&format!("could not be started: {error}")))?;
    let (Some(stdin), Some(stdout)) = child.pipes() else {
        return Err(failed("pipes could not be opened"));
    };
    Ok(Started {
        child,
        stdin,
        stdout,
        limit: Duration::from_millis(program.timeout_ms),
    })
}

impl Started {
    /// Give the program its input and read its single JSON value, stopping it
    /// at its time limit.
    pub(super) fn finish(
        self,
        input: Vec<u8>,
        cancel: &Cancel,
    ) -> Result<serde_json::Value, Error> {
        let Self {
            child,
            mut stdin,
            stdout,
            limit,
        } = self;
        let deadline = Instant::now() + limit;
        // The workers are not joined: a helper that left the program's group
        // can hold a pipe open past the limit, and stopping must not wait on it.
        std::thread::spawn(move || {
            // A program may stop reading early; its exit status reports that.
            let _ = stdin.write_all(&input);
        });
        let reader = std::thread::spawn(move || {
            let mut output = Vec::new();
            stdout
                .take(MAX_OUTPUT + 1)
                .read_to_end(&mut output)
                .map(|_| output)
        });
        let status = loop {
            if cancel.is_cancelled() {
                return Err(crate::retry::cancelled());
            }
            if Instant::now() >= deadline {
                return Err(failed(&format!(
                    "did not finish within {} ms",
                    limit.as_millis()
                )));
            }
            if reader.is_finished() {
                match child.try_wait() {
                    Ok(Some(status)) => break status,
                    Ok(None) => {}
                    Err(_) => return Err(failed("could not be waited for")),
                }
            }
            std::thread::park_timeout(Duration::from_millis(20));
        };
        let output = reader
            .join()
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| failed("output could not be read"))?;
        if !status.success() {
            return Err(failed(&format!("exited with {status}")));
        }
        if output.len() as u64 > MAX_OUTPUT {
            return Err(failed("printed more than 1 MiB"));
        }
        serde_json::from_slice(&output).map_err(|_| failed("must print one JSON value"))
    }
}
