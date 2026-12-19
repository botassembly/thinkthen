//! Offline command input/output; scoring and row admission belong to the library.
use crate::analysis::{self, AuditFit, AuditOptions, AuditRequest, GoldCase, Manifest, RawRun};
use crate::files::new_output::{self, NewOutput};
use crate::{Cancel, Code, Error};
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command, parser::ValueSource};
use std::io::{self, Write};

pub(super) fn command() -> Command {
    Command::new("audit")
        .about("Grade saved answers against labels without a key or model call")
        .arg(Arg::new("rows").required(true).value_name("ROWS")
            .help("Saved typed JSON Lines; - reads standard input"))
        .arg(Arg::new("manifest").long("manifest").required_unless_present("apply-side-rule").value_name("RUN.json")
            .help("Versioned question, route and expected case inventory"))
        .arg(Arg::new("key").long("key").required_unless_present("apply-side-rule").value_name("GOLD.jsonl")
            .help("Reviewed labels joined by record ID and question meaning"))
        .arg(Arg::new("bins").long("bins").default_value("10").value_name("N")
            .value_parser(clap::value_parser!(std::num::NonZeroUsize))
            .help("Equal-width probability bins"))
        .arg(Arg::new("fit-threshold").long("fit-threshold").action(ArgAction::SetTrue)
            .help("Fit a cut on reviewed training cases and score it on held-out cases"))
        .arg(Arg::new("fit-band").long("fit-band").action(ArgAction::SetTrue)
            .requires_all(["fitting", "band-target"]).conflicts_with("compare-wording")
            .help("Fit a low/high decide band instead of a cut"))
        .arg(Arg::new("max-error").long("max-error").requires("fit-band").value_name("RATE")
            .value_parser(clap::value_parser!(f64)).help("Maximum wrong share among answered training cases (0 to 1)"))
        .arg(Arg::new("min-coverage").long("min-coverage").requires("fit-band").value_name("SHARE")
            .value_parser(clap::value_parser!(f64)).help("Minimum answered share of reviewed training cases (0 to 1)"))
        .group(ArgGroup::new("band-target").args(["max-error", "min-coverage"]))
        .arg(Arg::new("allow-alias").long("allow-alias").action(ArgAction::SetTrue)
            .requires("fitting").help("Permit fitting a moving model alias"))
        .arg(Arg::new("compare-wording").long("compare-wording").action(ArgAction::Append)
            .num_args(2).value_names(["ROWS", "RUN.json"])
            .help("Compare a candidate wording with the current run; repeat for more wordings"))
        .arg(Arg::new("fit-side-questions").long("fit-side-questions").value_name("MAIN")
            .requires("save-rule").help("Fit a combined rule for the named main decide question in saved annotate rows"))
        .arg(Arg::new("save-rule").long("save-rule").value_name("RULE.json")
            .requires("fit-side-questions").help("Save the fitted side-question rule to a new JSON file"))
        .arg(Arg::new("apply-side-rule").long("apply-side-rule").value_name("RULE.json")
            .conflicts_with_all(["manifest", "key", "fitting"])
            .help("Apply a fitted side-question rule and print one JSON prediction per annotate row"))
        .group(ArgGroup::new("fitting").args(["fit-threshold", "compare-wording", "fit-side-questions"]))
        .arg(Arg::new("holdout").long("holdout").value_name("IDS.json").conflicts_with("apply-side-rule")
            .help("JSON array of held-out case IDs; only with a fit"))
        .arg(Arg::new("seed").long("seed").value_name("N").conflicts_with("apply-side-rule")
            .value_parser(clap::value_parser!(u64))
            .help("Seed for the split and paired interval (default 0); only with a fit"))
        .arg(Arg::new("group-by").long("group-by").value_name("POINTER").conflicts_with("apply-side-rule")
            .help("JSON Pointer to a group field in each saved row; only with a fit"))
        .after_help("Prints one JSON report, or JSON Lines with --apply-side-rule. Failed, unsure, unlabeled and missing cases remain visible. Poor accuracy is a successful audit, not a command error. Each input is limited to 64 MiB and 100,000 cases.")
}

/// Inherited options an offline command accepts.
pub(super) const OFFLINE_INHERITED: &[&str] = &["quiet", "color"];

pub(super) fn run(args: &ArgMatches, cancel: &Cancel) -> Result<u8, Error> {
    offline_options(args, &command(), OFFLINE_INHERITED)?;
    let options = AuditOptions::default();
    let path = |name| {
        args.get_one::<String>(name)
            .map(String::as_str)
            .ok_or_else(|| super::options::usage(name, "a file path", "absent path"))
    };
    if let Some(rule) = args.get_one::<String>("apply-side-rule") {
        apply_side_rule(args, path("rows")?, rule, options, cancel)?;
        return Ok(0);
    }
    if path("manifest")? == "-" || path("key")? == "-" {
        return Err(super::options::usage(
            "manifest/key",
            "named files; only ROWS may read stdin",
            "standard input",
        ));
    }
    let maximum = options.max_input_bytes.get();
    let request = AuditRequest {
        manifest: read_manifest(path("manifest")?, options, cancel)?,
        rows: saved_rows(path("rows")?, options, cancel)?,
        key: lines(
            &read(path("key")?, maximum, cancel)?,
            options.max_cases.get(),
            |line| {
                serde_json::from_str::<GoldCase>(line).map_err(|_| {
                    Error::from_contract(
                        Code::UsageQuestion,
                        "a key entry is not a current typed gold label",
                    )
                })
            },
        )?,
        bins: args
            .get_one::<std::num::NonZeroUsize>("bins")
            .copied()
            .unwrap_or(options.bins),
        allow_alias: args.get_flag("allow-alias"),
        fit: fit(args, options, cancel)?,
        holdout: holdout(args, maximum, cancel)?,
        seed: args.get_one::<u64>("seed").copied(),
        group_by: args.get_one::<String>("group-by").cloned(),
    };
    if cancel.is_cancelled() {
        return Err(crate::retry::cancelled());
    }
    let report = request.run()?;
    if let Some(path) = args.get_one::<String>("save-rule") {
        let rule = report
            .get("rule")
            .ok_or_else(|| crate::core::local("the side-question fit gave no rule"))?;
        save_rule(path, rule, cancel)?;
    }
    output(args, cancel, &report)?;
    Ok(0)
}

/// What the options ask to fit, if anything.
fn fit(
    args: &ArgMatches,
    options: AuditOptions,
    cancel: &Cancel,
) -> Result<Option<AuditFit>, Error> {
    if args.get_flag("fit-threshold") {
        return Ok(Some(
            if let Some(&max_error) = args.get_one::<f64>("max-error") {
                AuditFit::BandMaxError { max_error }
            } else if let Some(&min_coverage) = args.get_one::<f64>("min-coverage") {
                AuditFit::BandMinCoverage { min_coverage }
            } else {
                AuditFit::Threshold
            },
        ));
    }
    if let Some(candidates) = args.get_occurrences::<String>("compare-wording") {
        let candidates = candidates
            .map(|mut paths| {
                let (rows, manifest) = paths.next().zip(paths.next()).ok_or_else(|| {
                    super::options::usage(
                        "compare-wording",
                        "rows and manifest files",
                        "absent path",
                    )
                })?;
                read_candidate(rows, manifest, options, cancel)
            })
            .collect::<Result<_, Error>>()?;
        return Ok(Some(AuditFit::Wordings { candidates }));
    }
    Ok(args
        .get_one::<String>("fit-side-questions")
        .map(|main| AuditFit::SideQuestions {
            main: main.clone(),
            max_error: args.get_one::<f64>("max-error").copied(),
            min_coverage: args.get_one::<f64>("min-coverage").copied(),
            hard_stops: Vec::new(),
        }))
}

fn apply_side_rule(
    args: &ArgMatches,
    rows: &str,
    rule: &str,
    options: AuditOptions,
    cancel: &Cancel,
) -> Result<(), Error> {
    if rule == "-" {
        return Err(super::options::usage(
            "apply-side-rule",
            "a named rule file",
            "standard input",
        ));
    }
    let rule = read(rule, options.max_input_bytes.get(), cancel)?;
    let rows = lines(
        &read(rows, options.max_input_bytes.get(), cancel)?,
        options.max_cases.get(),
        analysis::decode_row,
    )?;
    for prediction in analysis::apply_side_rule(&rule, rows)? {
        output(args, cancel, &prediction)?;
    }
    Ok(())
}

/// Save a fitted side-question rule to a new file.
fn save_rule(path: &str, rule: &serde_json::Value, cancel: &Cancel) -> Result<(), Error> {
    let mut bytes = serde_json::to_vec(rule)
        .map_err(|_| crate::core::local("could not write the side-question rule"))?;
    bytes.push(b'\n');
    let mut output = NewOutput::open(path.into())?;
    output
        .file()
        .write_all(&bytes)
        .map_err(|error| new_output::file_error(std::path::Path::new(path), &error))?;
    output.publish(cancel)
}

pub(super) fn read_manifest(
    path: &str,
    options: AuditOptions,
    cancel: &Cancel,
) -> Result<Manifest, Error> {
    serde_json::from_str(&read(path, options.max_input_bytes.get(), cancel)?).map_err(|_| {
        Error::from_contract(
            Code::UsageQuestion,
            "the audit manifest is not valid current JSON metadata",
        )
    })
}

fn read_candidate(
    rows: &str,
    manifest: &str,
    options: AuditOptions,
    cancel: &Cancel,
) -> Result<RawRun, Error> {
    if rows == "-" || manifest == "-" {
        return Err(super::options::usage(
            "compare-wording",
            "named rows and manifest files",
            "standard input",
        ));
    }
    Ok(RawRun {
        manifest: read_manifest(manifest, options, cancel)?,
        rows: saved_rows(rows, options, cancel)?,
    })
}

/// A saved rows file's lines, each kept as written.
fn saved_rows(
    path: &str,
    options: AuditOptions,
    cancel: &Cancel,
) -> Result<Vec<Box<serde_json::value::RawValue>>, Error> {
    lines(
        &read(path, options.max_input_bytes.get(), cancel)?,
        options.max_cases.get(),
        analysis::saved_row,
    )
}

/// The held-out IDs file, if one is named.
fn holdout(
    args: &ArgMatches,
    maximum: usize,
    cancel: &Cancel,
) -> Result<Option<Vec<crate::RecordId>>, Error> {
    args.get_one::<String>("holdout")
        .map(|path| {
            if path == "-" {
                return Err(super::options::usage(
                    "holdout",
                    "a named ID file",
                    "standard input",
                ));
            }
            serde_json::from_str(&read(path, maximum, cancel)?).map_err(|_| {
                Error::from_contract(
                    Code::UsageQuestion,
                    "holdout must be a JSON array of case IDs",
                )
            })
        })
        .transpose()
}

pub(super) fn read(path: &str, maximum: usize, cancel: &Cancel) -> Result<String, Error> {
    let name = path.to_owned();
    read_bounded(path, maximum, cancel, move || {
        crate::core::local(&format!(
            "{name}: an audit input holds more than its limit of {maximum} bytes"
        ))
    })
}
/// Read a document of at most `maximum` bytes, reading one byte past it at
/// most, and fail with `too_large` for a larger one.
pub(super) fn read_bounded(
    path: &str,
    maximum: usize,
    cancel: &Cancel,
    too_large: impl Fn() -> Error + Send + 'static,
) -> Result<String, Error> {
    let mut path = Some(path.to_owned());
    let receiver = super::input::spawn(
        move || {
            path.take()
                .map(|path| read_document(&path, maximum, &too_large))
                .transpose()
        },
        cancel.clone(),
    )?;
    super::input::receive(&receiver, cancel)?
        .ok_or_else(|| crate::core::local("the audit input reader ended without a document"))
}
fn read_document(
    path: &str,
    maximum: usize,
    too_large: &dyn Fn() -> Error,
) -> Result<String, Error> {
    let bytes = if path == "-" {
        crate::files::read_limited(io::stdin(), maximum)
    } else {
        crate::files::read_file(std::path::Path::new(path), maximum)
    }
    .map_err(|failure| match failure {
        crate::files::ReadFailure::Io(error) => {
            crate::files::new_output::file_error(std::path::Path::new(path), &error)
        }
        crate::files::ReadFailure::TooLarge => too_large(),
    })?;
    String::from_utf8(bytes)
        .map_err(|_| Error::from_contract(Code::UsageQuestion, "audit inputs must be UTF-8"))
}
pub(super) fn lines<T>(
    text: &str,
    maximum: usize,
    mut parse: impl FnMut(&str) -> Result<T, Error>,
) -> Result<Vec<T>, Error> {
    let mut values = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        if values.len() == maximum {
            return Err(Error::from_contract(
                Code::UsageQuestion,
                "audit input exceeds its configured case limit",
            ));
        }
        values.push(parse(line)?);
    }
    Ok(values)
}

pub(super) fn offline_options(
    args: &ArgMatches,
    command: &Command,
    inherited: &[&str],
) -> Result<(), Error> {
    for id in args.ids() {
        if args.value_source(id.as_str()) == Some(ValueSource::CommandLine)
            && !command
                .get_arguments()
                .any(|argument| argument.get_id() == id)
            && !command.get_groups().any(|group| group.get_id() == id)
            && !inherited.contains(&id.as_str())
        {
            return Err(super::options::usage(
                id.as_str(),
                "offline analysis options",
                "inference or incompatible output option",
            ));
        }
    }
    Ok(())
}

pub(super) fn output(
    args: &ArgMatches,
    cancel: &Cancel,
    report: &impl serde::Serialize,
) -> Result<(), Error> {
    if !super::options::switch(args, "quiet")? {
        let mut output = io::stdout().lock();
        let encoded = serde_json::to_vec(report)
            .map_err(|_| crate::core::local("the analysis report could not be encoded"))?;
        output
            .write_all(&encoded)
            .map_err(|error| super::output_error(error, cancel))?;
        output
            .write_all(b"\n")
            .map_err(|error| super::output_error(error, cancel))?;
    }
    Ok(())
}
