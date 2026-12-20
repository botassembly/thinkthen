//! Routine pack management, verification, locking, discovery, and scaffolding CLI.
use super::audit;
use super::options::{self, Output};
use crate::files::packs::{self, Ambiguity, Resolution};
use crate::{Cancel, Code, Error};
use clap::{Arg, ArgMatches, Command};
use std::io::{self, Write};
use std::path::Path;

const ROUTINE_INHERITED: &[&str] = &["json", "format", "quiet", "color"];

pub(super) fn command() -> Command {
    Command::new("routine")
        .about("Install, remove, verify, lock, list, describe, and scaffold Tier 1 routines")
        .subcommand_required(true)
        .subcommand(
            Command::new("add")
                .about("Install a verified Tier 1 routine pack from an archive URL or local path")
                .arg(
                    Arg::new("alias")
                        .required(true)
                        .value_name("ALIAS")
                        .help("Local pack alias (use `std` for the official pack)"),
                )
                .arg(
                    Arg::new("source")
                        .value_name("SOURCE")
                        .help("Non-redirecting HTTPS archive URL or local directory/zip path"),
                )
                .arg(
                    Arg::new("sha256")
                        .long("sha256")
                        .value_name("DIGEST")
                        .help("Expected SHA-256 archive digest (required for remote URLs)"),
                ),
        )
        .subcommand(
            Command::new("remove")
                .about("Remove an installed pack and its trust record")
                .arg(Arg::new("alias").required(true).value_name("ALIAS")),
        )
        .subcommand(
            Command::new("init")
                .about("Scaffold a runnable Tier 1 declarative routine JSON file")
                .arg(
                    Arg::new("id")
                        .required(true)
                        .value_name("ID")
                        .help("Relative routine path name such as dq/my-check"),
                )
                .arg(
                    Arg::new("prompt-file")
                        .long("prompt-file")
                        .value_name("PATH")
                        .help("Read the starter question text from a UTF-8 file"),
                )
                .arg(
                    Arg::new("output")
                        .long("output")
                        .value_name("PATH")
                        .help("Destination JSON file [default: ./<ID>.json]"),
                ),
        )
        .subcommand(
            Command::new("verify")
                .about("Verify Tier 1 admission and lockfile digests for a file, folder, or pack")
                .arg(
                    Arg::new("target")
                        .required(true)
                        .value_name("TARGET")
                        .help("Routine file, local folder, pack alias, or canonical <pack>:<path>"),
                ),
        )
        .subcommand(
            Command::new("lock")
                .about("Generate a deterministic thinkthen.lock.json for a local routines folder")
                .arg(
                    Arg::new("dir")
                        .required(true)
                        .value_name("DIR")
                        .help("Directory containing Tier 1 routine JSON files"),
                )
                .arg(
                    Arg::new("pack")
                        .long("pack")
                        .value_name("NAME")
                        .help("Pack name recorded in thinkthen.lock.json"),
                ),
        )
        .subcommand(
            Command::new("list")
                .about("List admitted routines from trusted installed packs")
                .arg(
                    Arg::new("tag")
                        .long("tag")
                        .value_name("TAG")
                        .help("Show only routines carrying this exact tag"),
                ),
        )
        .subcommand(
            Command::new("describe")
                .about("Inspect the schema, disclosed fields, and digest of one routine")
                .arg(
                    Arg::new("id")
                        .required(true)
                        .value_name("ID")
                        .help("Canonical <pack>:<path>, unambiguous path, or local routine file"),
                ),
        )
}

pub(super) fn report_ambiguity(ambiguity: &Ambiguity) -> u8 {
    let mut stderr = io::stderr().lock();
    let _ = writeln!(
        stderr,
        "thinkthen: {}: {}",
        Code::UsageName.as_str(),
        ambiguity.human_message()
    );
    let _ = writeln!(stderr, "{}", ambiguity.json_line());
    2
}

pub(super) fn run(args: &ArgMatches, cancel: &Cancel) -> Result<u8, Error> {
    let (action, sub) = args
        .subcommand()
        .ok_or_else(|| super::local("a routine action is required"))?;
    let cmd = command();
    let step = cmd
        .find_subcommand(action)
        .ok_or_else(|| super::local("the routine action is invalid"))?;
    audit::offline_options(sub, step, ROUTINE_INHERITED)?;
    let output = Output::resolve(sub)?;
    let cwd = std::env::current_dir()
        .map_err(|_| super::local("the current directory could not be read"))?;

    let on_wait = || {
        if !output.quiet {
            let _ = writeln!(
                io::stderr().lock(),
                "thinkthen: waiting for another pack install or removal to release trust.lock"
            );
        }
    };
    match action {
        "add" => {
            let alias = required(sub, "alias")?;
            let source = sub.get_one::<String>("source").map(String::as_str);
            let sha256 = sub.get_one::<String>("sha256").map(String::as_str);
            let receipt = packs::install_pack(alias, source, sha256, cancel, on_wait)?;
            if output.json {
                write_json(&receipt, output.quiet, cancel)?;
            } else if !output.quiet {
                let mut stdout = io::stdout().lock();
                writeln!(
                    stdout,
                    "installed pack `{}` ({} routines, lockfile {})",
                    receipt.alias,
                    receipt.routines.len(),
                    receipt.lockfile_sha256
                )
                .map_err(|error| super::output_error(error, cancel))?;
            }
            Ok(0)
        }
        "remove" => {
            let alias = required(sub, "alias")?;
            packs::remove_pack(alias, cancel, on_wait)?;
            if output.json {
                write_json(&serde_json::json!({"alias": alias}), output.quiet, cancel)?;
            } else if !output.quiet {
                writeln!(io::stdout().lock(), "removed pack `{alias}`")
                    .map_err(|error| super::output_error(error, cancel))?;
            }
            Ok(0)
        }
        "init" => {
            let id = required(sub, "id")?;
            let prompt_file = sub.get_one::<String>("prompt-file").map(String::as_str);
            let dest = sub.get_one::<String>("output").map(String::as_str);
            let receipt = packs::init_routine(&cwd, id, prompt_file, dest, cancel)?;
            if output.json {
                write_json(&receipt, output.quiet, cancel)?;
            } else if !output.quiet {
                let mut stdout = io::stdout().lock();
                writeln!(
                    stdout,
                    "created {} ({})",
                    receipt.path, receipt.routine_hash
                )
                .map_err(|error| super::output_error(error, cancel))?;
            }
            Ok(0)
        }
        "verify" => {
            let target = required(sub, "target")?;
            let receipt = packs::verify_target(&cwd, target)?;
            if output.json {
                write_json(&receipt, output.quiet, cancel)?;
            } else if !output.quiet {
                let mut stdout = io::stdout().lock();
                writeln!(
                    stdout,
                    "verified {} ({} routines)",
                    receipt.target, receipt.verified
                )
                .map_err(|error| super::output_error(error, cancel))?;
            }
            Ok(0)
        }
        "lock" => {
            let dir = required(sub, "dir")?;
            let pack = sub.get_one::<String>("pack").map(String::as_str);
            let receipt = packs::lock_directory(Path::new(dir), pack)?;
            if output.json {
                write_json(&receipt, output.quiet, cancel)?;
            } else if !output.quiet {
                let mut stdout = io::stdout().lock();
                writeln!(
                    stdout,
                    "wrote {} ({} routines, {})",
                    receipt.path,
                    receipt.routines.len(),
                    receipt.lockfile_sha256
                )
                .map_err(|error| super::output_error(error, cancel))?;
            }
            Ok(0)
        }
        "list" => {
            let tag = sub.get_one::<String>("tag").map(String::as_str);
            let response = packs::list_trusted_routines(&cwd, tag)?;
            if output.json {
                write_json(&response, output.quiet, cancel)?;
            } else if !output.quiet {
                let mut stdout = io::stdout().lock();
                for routine in &response.routines {
                    let answer_type = serde_json::to_value(routine.answer_type)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_default();
                    writeln!(
                        stdout,
                        "{}\t{}\t{}",
                        routine.id, answer_type, routine.description
                    )
                    .map_err(|error| super::output_error(error, cancel))?;
                }
            }
            Ok(0)
        }
        "describe" => {
            let id = required(sub, "id")?;
            match packs::resolve_target(&cwd, id)? {
                Resolution::Routine(resolved) => {
                    let desc = resolved.routine.describe();
                    if output.json {
                        write_json(&desc, output.quiet, cancel)?;
                    } else if !output.quiet {
                        let mut stdout = io::stdout().lock();
                        let answer_type = serde_json::to_value(desc.answer_type)
                            .ok()
                            .and_then(|v| v.as_str().map(str::to_owned))
                            .unwrap_or_default();
                        let cardinality = serde_json::to_value(desc.row_cardinality)
                            .ok()
                            .and_then(|v| v.as_str().map(str::to_owned))
                            .unwrap_or_default();
                        writeln!(stdout, "id: {}", desc.id)
                            .and_then(|()| writeln!(stdout, "hash: {}", desc.routine_hash))
                            .and_then(|()| writeln!(stdout, "description: {}", desc.description))
                            .and_then(|()| writeln!(stdout, "answer_type: {answer_type}"))
                            .and_then(|()| writeln!(stdout, "row_cardinality: {cardinality}"))
                            .and_then(|()| {
                                writeln!(
                                    stdout,
                                    "disclosed_fields: {}",
                                    desc.disclosed_fields.join(", ")
                                )
                            })
                            .and_then(|()| {
                                writeln!(
                                    stdout,
                                    "max_asks_per_record: {}",
                                    desc.max_asks_per_record
                                )
                            })
                            .map_err(|error| super::output_error(error, cancel))?;
                    }
                    Ok(0)
                }
                Resolution::Ambiguous(ambiguity) => Ok(report_ambiguity(&ambiguity)),
                Resolution::NotRoutine => Err(Error::from_contract(
                    Code::UsageName,
                    format!("unknown routine `{}`", crate::escape_diagnostic(id)),
                )),
            }
        }
        _ => Err(super::local("the routine action is invalid")),
    }
}

fn required<'a>(args: &'a ArgMatches, name: &str) -> Result<&'a str, Error> {
    args.get_one::<String>(name)
        .map(String::as_str)
        .ok_or_else(|| options::usage(name, "a value", "absent argument"))
}

fn write_json(value: &impl serde::Serialize, quiet: bool, cancel: &Cancel) -> Result<(), Error> {
    if quiet {
        return Ok(());
    }
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, value)
        .map_err(|_| super::local("routine output could not be encoded"))?;
    writeln!(stdout).map_err(|error| super::output_error(error, cancel))
}
