//! Offline review command wiring.
use super::audit;
use crate::analysis::{AuditOptions, labels, review};
use crate::files::{new_output::NewOutput, review_table};
use crate::{Cancel, Error};
use clap::{Arg, ArgMatches, Command};
use std::io::Write;
use std::path::Path;

pub(super) fn command() -> Command {
    let step = |name, input, about| {
        Command::new(name)
            .about(about)
            .arg(Arg::new("input").required(true).value_name(input))
            .arg(
                Arg::new("manifest")
                    .long("manifest")
                    .required(true)
                    .value_name("RUN.json"),
            )
            .arg(
                Arg::new("output")
                    .long("output")
                    .required(true)
                    .value_name("FILE"),
            )
    };
    Command::new("review")
        .about("Export review spreadsheets and import labels without a model call")
        .subcommand_required(true)
        .subcommand(step(
            "export",
            "ROWS",
            "Write saved records and answers to a CSV or XLSX review sheet",
        ))
        .subcommand(step(
            "import",
            "SHEET",
            "Read completed answers from a review sheet into a JSON Lines label file",
        ))
        .subcommand(
            Command::new("labels")
                .about("Write a JSON Lines label file from one {\"id\": ..., \"answer\": ...} line per record")
                .arg(Arg::new("input").required(true).value_name("ANSWERS.jsonl")
                    .help("Answers as JSON Lines; - reads standard input"))
                .arg(Arg::new("question").long("question").required(true).value_name("JSON")
                    .help("The question the answers grade, as a JSON object such as {\"function\": \"decide\", \"question\": \"...\"}"))
                .arg(Arg::new("question-meaning").long("question-meaning").value_name("TEXT")
                    .help("Label meaning shared across wordings [default: the question text]"))
                .arg(Arg::new("output").long("output").required(true).value_name("FILE")),
        )
}

pub(super) fn run(args: &ArgMatches, cancel: &Cancel) -> Result<u8, Error> {
    let (action, args) = args
        .subcommand()
        .ok_or_else(|| super::local("a review action is required"))?;
    let command = command();
    let step = command
        .find_subcommand(action)
        .ok_or_else(|| super::local("the review action is invalid"))?;
    audit::offline_options(args, step, audit::OFFLINE_INHERITED)?;
    let argument = |name| {
        args.get_one::<String>(name)
            .map(String::as_str)
            .ok_or_else(|| super::options::usage(name, "a file path", "absent path"))
    };
    let options = AuditOptions::default();
    let input = argument("input")?;
    let path = Path::new(argument("output")?);
    if action == "labels" {
        let answers = audit::read(input, options.max_input_bytes.get(), cancel)?;
        let labels = labels::lines(
            crate::Question::from_json(argument("question")?)?,
            args.get_one::<String>("question-meaning").cloned(),
            review::answers(&answers)?,
            options,
        )?;
        let mut output = NewOutput::open(path.to_owned())?;
        write_labels(output.file(), labels, cancel)?;
        output.publish(cancel)?;
        return Ok(0);
    }
    let manifest = audit::read_manifest(argument("manifest")?, options, cancel)?;
    let mut output = NewOutput::open(path.to_owned())?;
    if action == "export" {
        let saved = audit::read(input, options.max_input_bytes.get(), cancel)?;
        let saved = audit::lines(&saved, options.max_cases.get(), review::decode)?;
        let rows = review::export(&manifest, saved, options)?;
        review_table::write(path, output.file(), &rows, cancel)?;
    } else {
        let sheet = review_table::read(Path::new(input), options, cancel)?;
        let labels = review::import(&manifest, sheet, options)?;
        write_labels(output.file(), labels, cancel)?;
    }
    output.publish(cancel)?;
    Ok(0)
}

fn write_labels(
    file: &mut std::fs::File,
    labels: Vec<crate::analysis::GoldCase>,
    cancel: &Cancel,
) -> Result<(), Error> {
    let mut file = std::io::BufWriter::new(file);
    for label in labels {
        if cancel.is_cancelled() {
            return Err(crate::retry::cancelled());
        }
        serde_json::to_writer(&mut file, &label)
            .map_err(|_| super::local("a reviewed label could not be written"))?;
        writeln!(file).map_err(|_| super::local("a reviewed label could not be written"))?;
    }
    file.flush()
        .map_err(|_| super::local("the reviewed labels could not be written"))
}
