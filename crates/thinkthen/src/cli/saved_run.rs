//! Translate saved entries and Tier 1 routines through the same framing and rendering as commands.
use super::{
    execute::{Completion, record_key, report_failure},
    input::{Format, Input, InputEvent},
    options::{self, Output, usage},
};
use crate::analysis::capture::{RunCapture, RunOutput};
use crate::contract_driver::driver::Event;
use crate::files::packs::{
    AmbiguousCandidate, Resolution, ResolvedRoutine, RoutineTableJob, execute_routine_table,
    is_windows_drive_path, read_table_headers, read_table_records, resolve_target_for_run,
    table_row_record,
};
use crate::files::{FileError, FileFormat, FileOutput, TemporaryPaths};
use crate::routine::RoutineStream;
use crate::runs::{RunCompletion, execute, load, names_entry};
use crate::{
    BackendPrice, Cancel, Code, Distinct, Error, FunctionName, Pointer, Question, Request, Routine,
    RoutineAnswerType, RowCardinality, TOOLBOX_LIMIT,
};
use clap::ArgMatches;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, IsTerminal, Read, Write};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::Arc;

/// The toolbox and entry a run names.
pub(super) struct Target {
    directory: std::path::PathBuf,
    toolbox: String,
    entry: Option<String>,
}

/// Read `run TOOLBOX [NAME] [FILE...]`, returning the target and its input files.
///
/// After a toolbox file or folder, the next word is the entry name when
/// `names_entry` says so; `--entry NAME` is the same and leaves every word as input.
pub(super) fn target(args: &ArgMatches) -> Result<(Target, Vec<String>), Error> {
    let directory = std::env::current_dir()
        .map_err(|_| super::local("the current directory could not be read"))?;
    let toolbox = args
        .get_one::<String>("question")
        .ok_or_else(|| usage("toolbox", "a toolbox", "absent argument"))?
        .clone();
    let mut files = super::input::files(args);
    let mut entry = options::explicit(args, "entry");
    if entry.is_none()
        && files
            .first()
            .is_some_and(|word| names_entry(&directory, &toolbox, word))
    {
        entry = Some(files.remove(0));
    }
    Ok((
        Target {
            directory,
            toolbox,
            entry,
        },
        files,
    ))
}

/// Inspect whether a bare `NAME` matches an entry in `./thinkthen.json` or `./thinkthen/`.
fn local_toolbox_candidate(directory: &Path, name: &str) -> Option<AmbiguousCandidate> {
    if name.contains(':')
        || is_windows_drive_path(name)
        || name.starts_with(['/', '.', '\\'])
        || name.ends_with(".json")
        || directory.join(name).is_dir()
    {
        return None;
    }
    let file = directory.join("thinkthen.json");
    let folder = directory.join("thinkthen");
    let has_file = file.is_file();
    let has_folder = folder.is_dir();
    if has_file && !has_folder {
        let bytes = crate::files::read_file(&file, TOOLBOX_LIMIT).ok()?;
        let probe: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        let has_entry = probe
            .get("entries")
            .and_then(serde_json::Value::as_object)
            .is_some_and(|entries| entries.contains_key(name));
        if has_entry {
            let source = std::fs::canonicalize(&file)
                .unwrap_or(file)
                .display()
                .to_string();
            return Some(AmbiguousCandidate {
                kind: "toolbox",
                id: format!("./thinkthen.json --entry {name}"),
                source,
            });
        }
    } else if !has_file && has_folder && !name.contains(['/', '\\', '\0']) {
        let entry_file = folder.join(format!("{name}.json"));
        if entry_file.is_file() {
            let source = std::fs::canonicalize(&entry_file)
                .unwrap_or(entry_file)
                .display()
                .to_string();
            return Some(AmbiguousCandidate {
                kind: "toolbox",
                id: format!("./thinkthen --entry {name}"),
                source,
            });
        }
    }
    None
}

pub(super) fn run(
    args: &ArgMatches,
    target: &Target,
    mut input: Input,
    output: &Output,
    cancel: &Cancel,
    account: &crate::usage::Account,
) -> Result<super::Exit, Error> {
    if target.entry.is_none() {
        let toolbox_candidate = local_toolbox_candidate(&target.directory, &target.toolbox);
        match resolve_target_for_run(&target.directory, &target.toolbox, toolbox_candidate)? {
            Resolution::Routine(resolved) => {
                return run_routine(args, resolved, input, output, cancel, account)
                    .map(super::Exit::Code);
            }
            Resolution::Ambiguous(ambiguity) => {
                return Ok(super::Exit::Code(super::routine::report_ambiguity(
                    &ambiguity,
                )));
            }
            Resolution::NotRoutine => {}
        }
    }
    if args.get_flag("dry-run") {
        return Err(usage("dry-run", "a Tier 1 routine", "a toolbox entry"));
    }
    super::table::validate(&input, args, output.json)?;
    if !input.table() && options::explicit(args, "into").is_some() {
        return Err(usage("into", "a direct function call", "saved run"));
    }
    let entry = load(&target.directory, &target.toolbox, target.entry.as_deref())?
        .map_requests(|request| super::invocation::overrides(request, args))?;
    if let Some(function) = entry.final_function() {
        output.validate_function(function)?;
    }
    if output.check {
        let Some(function) = entry.final_function().filter(|_| entry.request().is_some()) else {
            return Err(usage(
                "check",
                "a single-function decide, filter, choose or find entry",
                "a mixed-step or shell run",
            ));
        };
        if !matches!(
            function,
            FunctionName::Decide | FunctionName::Filter | FunctionName::Choose | FunctionName::Find
        ) {
            return Err(usage(
                "check",
                "a decide, filter, choose or find entry",
                "another function",
            ));
        }
        let check_name = if function == FunctionName::Filter {
            "filter"
        } else {
            "decide"
        };
        input.check(check_name)?;
    }
    let shells: Vec<_> = entry.shell_steps().collect();
    if !shells.is_empty() && !args.get_flag("allow-shell") {
        let commands = shells
            .iter()
            .map(|(args, _)| format!("{args:?}"))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(Error::new(
            crate::ErrorKind::Toolbox,
            format!("shell steps require --allow-shell: {commands}"),
        ));
    }
    if input.table() && entry.request().is_none() {
        return Err(usage(
            "entry",
            "a single-function entry for file framing",
            "a mixed-step run",
        ));
    }
    let run_output = super::execute::run_output(args);
    if run_output.is_some() && entry.request().is_none() {
        return Err(usage(
            "save-run",
            "a single-function entry",
            "a mixed-step run",
        ));
    }
    let engine = options::client(args, account)?;
    for (_, env) in shells {
        let mut passed: Vec<_> = engine
            .table
            .key_variables()
            .filter(|key| env.iter().any(|name| name == key) && std::env::var_os(key).is_some())
            .collect();
        if !passed.is_empty() {
            passed.sort_unstable();
            passed.dedup();
            writeln!(
                io::stderr().lock(),
                "thinkthen: shell passes backend key variables: {}",
                passed.join(", ")
            )
            .map_err(|_| super::local("the shell notice could not be written"))?;
        }
    }
    if let Some(request) = entry.request() {
        let request = request.clone();
        return if input.table() {
            super::table::run(&input, args, &request, &engine, cancel, output.quiet)
                .map(super::Exit::Code)
        } else {
            super::execute::stream(input, output, &request, &engine, cancel, run_output, None)
                .map(super::Exit::Code)
        };
    }
    if input.table() {
        return Err(usage(
            "entry",
            "a single-function entry for file framing",
            "a mixed-step run",
        ));
    }
    let read_cancel = cancel.clone();
    let receiver = super::input::spawn(
        move || {
            let Some((_, bytes, start)) = input.next(&read_cancel)? else {
                return Ok(None);
            };
            let text = std::str::from_utf8(super::input::source_body(&bytes, start))
                .map_err(|_| super::local("input could not be read as UTF-8"))?;
            // Each step reads exactly one JSON value per line.
            let value = if input.format == super::input::Format::Jsonl {
                super::field(text).to_owned()
            } else {
                serde_json::to_string(super::field(text))
                    .map_err(|_| super::local("input could not be encoded"))?
            };
            Ok(Some(value))
        },
        cancel.clone(),
    )?;
    let final_shell = entry.final_shell();
    let result = execute(&entry, &engine, cancel.clone(), receiver, |line| {
        if output.quiet {
            return Ok(());
        }
        // The last shell step's output belongs to the caller, unchanged.
        if final_shell {
            return io::stdout()
                .lock()
                .write_all(line.as_bytes())
                .map_err(|error| super::output_error(error, cancel));
        }
        // An item is any JSON the pipeline admitted, so only the row's own fields are typed.
        let undecoded = |_| super::local("the run output could not be decoded");
        let mut fields: std::collections::BTreeMap<String, Box<serde_json::value::RawValue>> =
            serde_json::from_str(line).map_err(undecoded)?;
        let item = fields.remove("item");
        let row = serde_json::to_string(&fields).map_err(undecoded)?;
        let row = serde_json::from_str::<crate::results::AnyRow>(&row);
        if output.json {
            if let (Ok(row @ crate::results::AnyRow::Filter(_)), Some(item)) = (&row, &item) {
                return super::render::item_row(row, item, cancel);
            }
            return writeln!(io::stdout().lock(), "{line}")
                .map_err(|error| super::output_error(error, cancel));
        }
        if let Ok(row @ crate::results::AnyRow::Filter(_)) = &row {
            if super::render::keeps(row) {
                let item = item
                    .as_ref()
                    .ok_or_else(|| super::local("a kept record has no original item"))?;
                let text = serde_json::from_str::<String>(item.get())
                    .unwrap_or_else(|_| item.get().to_owned());
                writeln!(io::stdout().lock(), "{text}")
                    .map_err(|error| super::output_error(error, cancel))?;
            }
            return Ok(());
        }
        if let Ok(row) = row {
            super::render::row(&row, output.json, cancel)
        } else {
            writeln!(io::stdout().lock(), "{line}")
                .map_err(|error| super::output_error(error, cancel))
        }
    });
    match result {
        RunCompletion::Success => Ok(super::Exit::Code(0)),
        RunCompletion::Failure(error) => Err(error),
        RunCompletion::RecordFailure(error) => {
            super::report(&error);
            Ok(super::Exit::Code(6))
        }
        RunCompletion::Cancelled => Ok(super::Exit::Code(130)),
        RunCompletion::ChildExit { step, status } => {
            super::report(&super::local(&format!(
                "run step {step} exited with {status}"
            )));
            Ok(exit_status(status))
        }
    }
}

enum RoutineKind {
    SingleQuestion(Box<Question>),
    SingleRule,
    MultiStep,
}

fn classify_routine(routine: &Routine, raw_json: &str) -> Result<RoutineKind, Error> {
    if !routine.is_single_step() {
        return Ok(RoutineKind::MultiStep);
    }
    let spec: serde_json::Value = serde_json::from_str(raw_json)
        .map_err(|_| super::local("admitted routine JSON could not be parsed"))?;
    if let Some(raw_q) = spec.get("step").and_then(|step| step.get("question")) {
        let question = Question::from_json(&raw_q.to_string())?;
        Ok(RoutineKind::SingleQuestion(Box::new(question)))
    } else {
        Ok(RoutineKind::SingleRule)
    }
}

fn table_final_step_metadata(raw_json: &str) -> (Option<Vec<String>>, bool) {
    let Ok(spec) = serde_json::from_str::<serde_json::Value>(raw_json) else {
        return (None, false);
    };
    let final_question_json = spec
        .get("step")
        .and_then(|step| step.get("question"))
        .or_else(|| {
            spec.get("steps")
                .and_then(serde_json::Value::as_array)
                .and_then(|steps| steps.last())
                .and_then(|step| step.get("question"))
        });
    let Some(raw_q) = final_question_json else {
        return (None, false);
    };
    let Ok(question) = Question::from_json(&raw_q.to_string()) else {
        return (None, false);
    };
    match question {
        Question::Annotate(form) => (Some(form.questions().keys().cloned().collect()), false),
        Question::Filter(_) => (None, true),
        _ => (None, false),
    }
}

fn build_routine_request(
    question: Question,
    distinct: Option<Distinct>,
    max_asks: NonZeroUsize,
) -> Result<Request, Error> {
    let mut request = Request::new(question);
    if let Some(mode) = distinct
        && !matches!(request.question(), Question::Rank(_))
    {
        request = request.with_distinct(mode)?;
    }
    let step_cap = max_asks.min(crate::core::governed_max_asks(request.question()));
    Ok(request.with_max_asks_per_record(step_cap))
}

fn pointer_top_level_column(pointer: &Pointer, field_name: &str) -> Result<String, Error> {
    if pointer.is_root() {
        return Err(usage(
            field_name,
            "a top-level column pointer such as /note",
            "root pointer",
        ));
    }
    let tokens = pointer.tokens();
    if tokens.len() != 1 {
        return Err(usage(
            field_name,
            "top-level column pointers for a table",
            "nested pointer",
        ));
    }
    tokens
        .first()
        .cloned()
        .ok_or_else(|| usage(field_name, "a top-level column pointer", "empty pointer"))
}

struct TableColumns {
    columns: Vec<String>,
    scalar_remap: Option<(String, Pointer)>,
}

fn resolve_routine_table_columns(
    routine: &Routine,
    args: &ArgMatches,
    selection: &[Pointer],
    headers: &[String],
) -> Result<TableColumns, Error> {
    let explicit_columns: Vec<String> = args
        .get_many::<String>("column")
        .map(|values| values.cloned().collect())
        .unwrap_or_default();
    let explicit_field = args.get_many::<String>("field").is_some();
    if !explicit_columns.is_empty() && explicit_field {
        return Err(usage(
            "field",
            "use --column or --field, not both",
            "both forms",
        ));
    }

    let selected_cols: Vec<String> = if !explicit_columns.is_empty() {
        explicit_columns
    } else if !selection.is_empty() {
        selection
            .iter()
            .map(|ptr| pointer_top_level_column(ptr, "field"))
            .collect::<Result<Vec<_>, _>>()?
    } else {
        Vec::new()
    };

    if let Some(target_ptr) = routine.input().scalar_text_field() {
        if selected_cols.len() > 1 {
            return Err(usage(
                "column",
                "a single column for a scalar-text routine",
                "multiple columns",
            ));
        }
        let primary_col = if let Some(col) = selected_cols.into_iter().next() {
            col
        } else {
            pointer_top_level_column(target_ptr, "files")?
        };
        if !headers.iter().any(|h| h == &primary_col) {
            return Err(Error::from_contract(
                Code::UsageColumn,
                crate::core::diagnostic::unknown(
                    "column",
                    &primary_col,
                    &headers.iter().map(String::as_str).collect::<Vec<_>>(),
                ),
            ));
        }
        let mut columns = vec![primary_col.clone()];
        for opt_ptr in &routine.input().optional_fields {
            if let Ok(opt_col) = pointer_top_level_column(opt_ptr, "files")
                && headers.iter().any(|h| h == &opt_col)
                && !columns.contains(&opt_col)
            {
                columns.push(opt_col);
            }
        }
        let same_as_target = pointer_top_level_column(target_ptr, "files")
            .ok()
            .as_deref()
            == Some(primary_col.as_str());
        let scalar_remap = (!same_as_target).then(|| (primary_col, target_ptr.clone()));
        return Ok(TableColumns {
            columns,
            scalar_remap,
        });
    }

    // Multi-field routine: match CSV/TSV/Excel headers against required_fields + optional_fields.
    let required_cols: Vec<String> = routine
        .input()
        .required_fields
        .iter()
        .map(|ptr| pointer_top_level_column(ptr, "files"))
        .collect::<Result<Vec<_>, _>>()?;
    let optional_cols: Vec<String> = routine
        .input()
        .optional_fields
        .iter()
        .filter_map(|ptr| pointer_top_level_column(ptr, "files").ok())
        .collect();

    if !selected_cols.is_empty() {
        let mut seen = BTreeSet::new();
        for col in &selected_cols {
            if !seen.insert(col.as_str()) {
                return Err(usage(
                    "column",
                    "distinct column names",
                    &format!("repeated column `{col}`"),
                ));
            }
            if !required_cols.contains(col) && !optional_cols.contains(col) {
                let mut accepted: Vec<&str> = required_cols.iter().map(String::as_str).collect();
                accepted.extend(optional_cols.iter().map(String::as_str));
                return Err(Error::from_contract(
                    Code::UsageColumn,
                    crate::core::diagnostic::unknown("column", col, &accepted),
                ));
            }
            if !headers.iter().any(|h| h == col) {
                return Err(Error::from_contract(
                    Code::UsageColumn,
                    crate::core::diagnostic::unknown(
                        "column",
                        col,
                        &headers.iter().map(String::as_str).collect::<Vec<_>>(),
                    ),
                ));
            }
        }
        for req in &required_cols {
            if !selected_cols.contains(req) {
                return Err(Error::from_contract(
                    Code::UsageColumn,
                    crate::core::diagnostic::requirement(
                        "column",
                        &format!("required routine column `{req}`"),
                        "missing required column",
                    ),
                ));
            }
        }
        return Ok(TableColumns {
            columns: selected_cols,
            scalar_remap: None,
        });
    }

    let mut columns = Vec::new();
    for req in &required_cols {
        if !headers.iter().any(|h| h == req) {
            return Err(Error::from_contract(
                Code::UsageColumn,
                crate::core::diagnostic::unknown(
                    "column",
                    req,
                    &headers.iter().map(String::as_str).collect::<Vec<_>>(),
                ),
            ));
        }
        columns.push(req.clone());
    }
    for opt in &optional_cols {
        if headers.iter().any(|h| h == opt) && !columns.contains(opt) {
            columns.push(opt.clone());
        }
    }
    Ok(TableColumns {
        columns,
        scalar_remap: None,
    })
}

fn prepare_table_source(
    input: &Input,
    args: &ArgMatches,
    cancel: &Cancel,
) -> Result<
    (
        PathBuf,
        FileFormat,
        bool,
        TemporaryPaths,
        Option<tempfile::NamedTempFile>,
    ),
    Error,
> {
    let (path, format) = input
        .sources
        .first()
        .ok_or_else(|| usage("files", "a table source", "absent source"))?;
    let file_format = match format {
        Format::Csv => FileFormat::Csv,
        Format::Tsv => FileFormat::Tsv,
        _ => FileFormat::Xlsx,
    };
    let in_place =
        options::boolean("in-place", options::explicit(args, "in-place"))?.unwrap_or(false);
    if path == "-" && (file_format == FileFormat::Xlsx || in_place) {
        return Err(usage(
            "files",
            "a source path for xlsx or in-place",
            "stdin",
        ));
    }
    if file_format != FileFormat::Xlsx && options::explicit(args, "sheet").is_some() {
        return Err(Error::from_contract(
            Code::UsageSheet,
            crate::core::diagnostic::requirement("sheet", "xlsx framing", "CSV or TSV framing"),
        ));
    }
    let mut paths = TemporaryPaths::default();
    let stdin = path == "-";
    let mut source_guard = if stdin {
        let mut source = paths
            .temporary(None)
            .map_err(|_| super::local("stdin table could not be retained"))?;
        let mut stdin_reader = io::stdin();
        let reader = super::input::spawn(
            move || {
                let mut bytes = vec![0; 64 * 1024];
                let count = stdin_reader
                    .read(&mut bytes)
                    .map_err(|_| super::local("stdin table could not be read"))?;
                bytes.truncate(count);
                Ok((count != 0).then_some(bytes))
            },
            cancel.clone(),
        )?;
        while let Some(bytes) = super::input::receive(&reader, cancel)? {
            source
                .write_all(&bytes)
                .map_err(|_| super::local("stdin table could not be retained"))?;
        }
        Some(source)
    } else {
        None
    };
    let input_path = source_guard
        .as_mut()
        .map_or_else(|| PathBuf::from(path), |file| file.path().to_path_buf());
    Ok((input_path, file_format, stdin, paths, source_guard))
}

fn validate_stream_field_remap(
    routine: &Routine,
    args: &ArgMatches,
    selection: &[Pointer],
) -> Result<Option<(Pointer, Pointer)>, Error> {
    match selection {
        [] => Ok(None),
        _ if args.get_one::<String>("text").is_some() => Err(usage(
            "field",
            "JSON input without --text for a Tier 1 routine",
            "--field with --text",
        )),
        [source] => {
            if source.is_root() {
                return Err(usage(
                    "field",
                    "a non-root JSON Pointer such as /clinical_note",
                    "root pointer",
                ));
            }
            let Some(target) = routine.input().scalar_text_field() else {
                return Err(usage(
                    "field",
                    "a routine whose text_field is its only required field",
                    "a routine without a single scalar text_field",
                ));
            };
            Ok(Some((source.clone(), target.clone())))
        }
        _ => Err(usage(
            "field",
            "a single field pointer for a Tier 1 routine",
            "repeated --field",
        )),
    }
}

fn estimate_question_asks(question: &serde_json::Value, cap: usize) -> usize {
    match question.get("function").and_then(serde_json::Value::as_str) {
        Some("decide" | "filter" | "score") => 1,
        Some("choose") => {
            if question.get("choices_field").is_some() {
                cap.min(1)
            } else {
                1
            }
        }
        Some("tag") => question
            .get("labels")
            .and_then(serde_json::Value::as_array)
            .map_or(1, |labels| labels.len().max(1))
            .min(cap),
        Some("annotate") => question
            .get("questions")
            .and_then(serde_json::Value::as_object)
            .map_or(1, |members| {
                members
                    .values()
                    .map(|q| estimate_question_asks(q, cap))
                    .sum::<usize>()
                    .max(1)
            })
            .min(cap),
        _ => cap,
    }
}

fn estimate_routine_asks_per_item(raw_json: &str, cap: usize) -> usize {
    let Ok(spec) = serde_json::from_str::<serde_json::Value>(raw_json) else {
        return cap;
    };
    let step_asks = |step: &serde_json::Value| -> usize {
        if let Some(q) = step.get("question") {
            estimate_question_asks(q, cap)
        } else if let Some(rule_q) = step.get("rule").and_then(|r| r.get("question")) {
            estimate_question_asks(rule_q, cap)
        } else {
            cap
        }
    };
    let sum = if let Some(step) = spec.get("step") {
        step_asks(step)
    } else if let Some(steps) = spec.get("steps").and_then(serde_json::Value::as_array) {
        steps.iter().map(step_asks).sum::<usize>().max(1)
    } else {
        cap
    };
    sum.min(cap)
}

#[derive(Default)]
struct DistinctTracker {
    limit: Option<usize>,
    seen: BTreeSet<String>,
    order: VecDeque<String>,
    distinct_count: u64,
}

impl DistinctTracker {
    fn new(mode: Distinct) -> Self {
        let limit = match mode {
            Distinct::Exact => None,
            Distinct::Window(n) => Some(n.get()),
        };
        Self {
            limit,
            seen: BTreeSet::new(),
            order: VecDeque::new(),
            distinct_count: 0,
        }
    }

    fn observe(&mut self, key: String) -> bool {
        if self.seen.contains(&key) {
            return false;
        }
        if let Some(cap) = self.limit {
            while self.order.len() >= cap {
                if let Some(oldest) = self.order.pop_front() {
                    self.seen.remove(&oldest);
                }
            }
            self.order.push_back(key.clone());
        }
        self.seen.insert(key);
        self.distinct_count += 1;
        true
    }
}

fn run_routine_dry_run(
    args: &ArgMatches,
    resolved: &ResolvedRoutine,
    mut input: Input,
    output: &Output,
    cancel: &Cancel,
    effective_distinct: Option<Distinct>,
    effective_cap: NonZeroUsize,
) -> Result<u8, Error> {
    let routine = &resolved.routine;
    if !input.table() {
        super::table::validate(&input, args, false)?;
        if options::explicit(args, "into").is_some() {
            return Err(usage("into", "table framing", "stream framing"));
        }
    }
    let max_requests = options::request_limit(args)?;
    let table = crate::config::load()?;
    let backend_name =
        options::value(args, "backend").unwrap_or_else(|| table.default_name().to_owned());
    let model_override = options::value(args, "model");
    let url_override = options::explicit(args, "url");
    let backend = table.resolve_route(
        &backend_name,
        url_override.as_deref(),
        model_override.as_deref(),
        |key| std::env::var(key).ok(),
    )?;

    let mut total_items = 0_u64;
    let mut valid_items = 0_u64;
    let mut invalid_items = 0_u64;
    let mut distinct_tracker = effective_distinct.map(DistinctTracker::new);
    let mut asked_input_bytes = 0_u64;

    let mut observe_record = |record: crate::records::Record| {
        total_items += 1;
        match routine.project_value(&record) {
            Ok((_, projected)) => {
                valid_items += 1;
                let encoded = serde_json::to_string(&projected).unwrap_or_default();
                let will_ask = match &mut distinct_tracker {
                    Some(tracker) => tracker.observe(encoded.clone()),
                    None => true,
                };
                if will_ask {
                    asked_input_bytes = asked_input_bytes.saturating_add(encoded.len() as u64);
                }
            }
            Err(_) => {
                invalid_items += 1;
            }
        }
    };

    if input.table() {
        let (input_path, file_format, _stdin, _paths, _source_guard) =
            prepare_table_source(&input, args, cancel)?;
        let sheet = options::explicit(args, "sheet");
        let headers = read_table_headers(&input_path, file_format, sheet.as_deref(), cancel)
            .map_err(file_error_to_engine)?;
        let table_cols = resolve_routine_table_columns(routine, args, &input.selection, &headers)?;
        let rows = read_table_records(
            &input_path,
            file_format,
            sheet.as_deref(),
            &table_cols.columns,
            cancel,
        )
        .map_err(file_error_to_engine)?;
        for (_, obj) in rows {
            if cancel.is_cancelled() {
                return Err(crate::retry::cancelled());
            }
            let record = table_row_record(&obj, table_cols.scalar_remap.as_ref());
            observe_record(record);
        }
    } else {
        let field_remap = validate_stream_field_remap(routine, args, &input.selection)?;
        while let Some((record, _, _)) = input.next(cancel)? {
            if cancel.is_cancelled() {
                return Err(crate::retry::cancelled());
            }
            let record = match &field_remap {
                Some((source, target)) => remap_routine_record(record, source, target),
                None => record,
            };
            observe_record(record);
        }
    }

    let distinct_items = distinct_tracker
        .as_ref()
        .map_or(valid_items, |tracker| tracker.distinct_count);
    let ask_items = if effective_distinct.is_some() {
        distinct_items
    } else {
        valid_items
    };
    let worst_case_asks_per_item =
        estimate_routine_asks_per_item(&resolved.raw_json, effective_cap.get());
    let worst_case_asks = ask_items.saturating_mul(worst_case_asks_per_item as u64);

    let (pricing, estimated_cost_usd) = match backend.price() {
        None => ("unpriced", None),
        Some(BackendPrice::PerCall(per_call)) => {
            ("per_call", Some(per_call * worst_case_asks as f64))
        }
        Some(BackendPrice::PerToken {
            input: in_price,
            output: out_price,
        }) => {
            let item_tokens = asked_input_bytes.div_ceil(4);
            let question_overhead = (resolved.raw_json.len() as u64).div_ceil(4);
            let per_ask_overhead = question_overhead
                .saturating_add(backend.limits().request_tokens.unwrap_or(0) as u64);
            let est_input_tokens = item_tokens
                .saturating_mul(worst_case_asks_per_item as u64)
                .saturating_add(per_ask_overhead.saturating_mul(worst_case_asks));
            let est_output_tokens = worst_case_asks.saturating_mul(4);
            (
                "per_token",
                Some(in_price * est_input_tokens as f64 + out_price * est_output_tokens as f64),
            )
        }
    };

    if output.quiet {
        return Ok(0);
    }
    if output.json {
        #[derive(serde::Serialize)]
        struct DryRunReport<'a> {
            dry_run: bool,
            routine_id: &'a str,
            routine_hash: &'a str,
            backend: &'a str,
            model: &'a str,
            items: u64,
            valid_items: u64,
            invalid_items: u64,
            distinct: bool,
            distinct_items: u64,
            max_asks_per_record: usize,
            worst_case_asks_per_item: usize,
            worst_case_asks: u64,
            max_requests: Option<u64>,
            pricing: &'static str,
            estimated_cost_usd: Option<f64>,
        }
        let report = DryRunReport {
            dry_run: true,
            routine_id: routine.id(),
            routine_hash: routine.hash(),
            backend: backend.name(),
            model: backend.model(),
            items: total_items,
            valid_items,
            invalid_items,
            distinct: effective_distinct.is_some(),
            distinct_items,
            max_asks_per_record: effective_cap.get(),
            worst_case_asks_per_item,
            worst_case_asks,
            max_requests,
            pricing,
            estimated_cost_usd,
        };
        let mut stdout = io::stdout().lock();
        serde_json::to_writer(&mut stdout, &report)
            .map_err(|_| super::local("dry-run report could not be encoded"))?;
        writeln!(stdout).map_err(|error| super::output_error(error, cancel))?;
    } else {
        let mut stdout = io::stdout().lock();
        let cost_display = match estimated_cost_usd {
            Some(usd) => format!("${usd:.6} ({pricing})"),
            None => "unpriced".to_owned(),
        };
        let items_detail = if effective_distinct.is_some() {
            format!("valid: {valid_items}, invalid: {invalid_items}, distinct: {distinct_items}")
        } else {
            format!("valid: {valid_items}, invalid: {invalid_items}")
        };
        writeln!(
            stdout,
            "dry-run: {} (backend: {}, model: {})",
            routine.id(),
            backend.name(),
            backend.model()
        )
        .and_then(|()| writeln!(stdout, "items: {total_items} ({items_detail})"))
        .and_then(|()| {
            writeln!(
                stdout,
                "worst-case asks: {worst_case_asks} ({worst_case_asks_per_item} per item, cap: {})",
                effective_cap.get()
            )
        })
        .and_then(|()| {
            if let Some(limit) = max_requests {
                writeln!(stdout, "max-requests: {limit}")?;
            }
            writeln!(stdout, "rough high cost estimate: {cost_display}")
        })
        .map_err(|error| super::output_error(error, cancel))?;
    }
    Ok(0)
}

fn file_error_to_engine(error: FileError) -> Error {
    match error {
        FileError::Engine(error) => error,
        FileError::Invalid(code, message) => Error::from_contract(code, message),
        FileError::Local(message) => super::local(&message),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "routine table execution coordinates CLI args, routine kind, table input, output flags, controls, and accounting"
)]
fn run_routine_table(
    args: &ArgMatches,
    routine: Arc<Routine>,
    raw_json: &str,
    routine_kind: RoutineKind,
    input: Input,
    output: &Output,
    cancel: &Cancel,
    account: &crate::usage::Account,
    effective_distinct: Option<Distinct>,
    effective_cap: NonZeroUsize,
) -> Result<u8, Error> {
    if output.check {
        return Err(usage("check", "stream framing", "table framing"));
    }
    let (input_path, file_format, stdin, mut paths, source_guard) =
        prepare_table_source(&input, args, cancel)?;
    let sheet = options::explicit(args, "sheet");
    let headers = read_table_headers(&input_path, file_format, sheet.as_deref(), cancel)
        .map_err(file_error_to_engine)?;
    let table_cols = resolve_routine_table_columns(&routine, args, &input.selection, &headers)?;

    if output.json {
        for flag in [
            "into",
            "output",
            "in-place",
            "details",
            "recovery",
            "no-recovery",
        ] {
            if options::explicit(args, flag).is_some() {
                return Err(usage(
                    flag,
                    "table file output without --json",
                    "table option with --json",
                ));
            }
        }
        let is_plain_filter = routine.is_single_step()
            && routine.row_cardinality() == RowCardinality::Filter
            && routine.answer_type() == RoutineAnswerType::Boolean;
        if is_plain_filter {
            return Err(usage(
                "json",
                "a decide routine with --json for every record",
                "filter --json",
            ));
        }
        let run_output = super::execute::run_output(args);
        let single_request = match (&run_output, &routine_kind) {
            (Some(_), RoutineKind::SingleQuestion(question)) => Some(build_routine_request(
                (**question).clone(),
                effective_distinct,
                effective_cap,
            )?),
            (Some(_), RoutineKind::SingleRule) => {
                return Err(usage(
                    "save-run",
                    "a single-step question routine",
                    "a fitted-rule routine",
                ));
            }
            (Some(_), RoutineKind::MultiStep) => {
                return Err(usage(
                    "save-run",
                    "a single-step question routine",
                    "a multi-step routine",
                ));
            }
            (None, _) => None,
        };
        let rows = read_table_records(
            &input_path,
            file_format,
            sheet.as_deref(),
            &table_cols.columns,
            cancel,
        )
        .map_err(file_error_to_engine)?;
        drop(source_guard);
        let engine = options::client(args, account)?.cancel(cancel.clone());
        let mut run_capture: Option<RunCapture> = match (run_output, single_request) {
            (Some(out), Some(req)) => {
                let rep = format!(
                    "cli-routine-table/v1:{}:{}:{:?}",
                    routine.id(),
                    routine.hash(),
                    table_cols.columns
                );
                Some(out.start(&engine, &req, rep)?)
            }
            _ => None,
        };
        let mut stream = RoutineStream::open(
            routine,
            engine,
            effective_distinct,
            Some(effective_cap),
            crate::OffsetUnit::CodePoints,
        )?;
        let mut next_idx = 0_usize;
        let mut raw_items: BTreeMap<u64, Box<serde_json::value::RawValue>> = BTreeMap::new();
        let mut completion = Completion::default();
        let origin = input
            .sources
            .first()
            .map_or("stdin", |(path, _)| path.as_str())
            .to_owned();

        loop {
            if cancel.is_cancelled() {
                return Err(crate::retry::cancelled());
            }
            match stream.next_event()? {
                Event::NeedsInput => {
                    if let Some((_, obj)) = rows.get(next_idx) {
                        next_idx += 1;
                        let pos = next_idx as u64;
                        if !output.quiet {
                            let raw_val = serde_json::value::to_raw_value(obj)
                                .map_err(|_| super::local("the table item could not be encoded"))?;
                            raw_items.insert(pos, raw_val);
                        }
                        let mut record = table_row_record(obj, table_cols.scalar_remap.as_ref());
                        if let Some(capture) = &mut run_capture {
                            record = capture.record(record)?;
                        }
                        stream.send(record)?;
                    } else {
                        stream.end_input();
                    }
                }
                Event::Row(row) => {
                    completion.row(&row);
                    report_failure(&row, &origin);
                    if output.quiet {
                        continue;
                    }
                    let item = match raw_items.remove(&row.position()) {
                        Some(raw) => raw,
                        None => super::render::item(&row)?,
                    };
                    super::render::item_row(&row, &item, cancel)?;
                }
                Event::Finished => break,
            }
        }
        if let Some(capture) = run_capture.take() {
            capture.finish(cancel)?;
        }
        return Ok(completion.code(false));
    }

    // Table file output (CSV / TSV / Excel).
    let into = options::explicit(args, "into");
    let out_arg = options::explicit(args, "output").map(PathBuf::from);
    let in_place =
        options::boolean("in-place", options::explicit(args, "in-place"))?.unwrap_or(false);
    let details = options::boolean("details", options::explicit(args, "details"))?.unwrap_or(false);
    if in_place && out_arg.is_some() {
        return Err(usage("output", "output or in-place", "both forms"));
    }
    let stdout = stdin && out_arg.is_none();
    let output_guard = if stdout {
        Some(
            paths
                .temporary_with_suffix(
                    None,
                    if file_format == FileFormat::Csv {
                        ".csv"
                    } else {
                        ".tsv"
                    },
                )
                .map_err(|_| super::local("table output could not be retained"))?,
        )
    } else {
        None
    };
    let output_path = output_guard.as_ref().map(|file| file.path().to_path_buf());
    if let Some(path) = &output_path {
        std::fs::remove_file(path)
            .map_err(|_| super::local("table output could not be prepared"))?;
    }
    let destination = if in_place {
        FileOutput::InPlace
    } else {
        FileOutput::NewFile(out_arg.or(output_path))
    };
    let recovery = super::table::recovery(args, stdin)?;

    let run_output = super::execute::run_output(args);
    let single_request = match (&run_output, &routine_kind) {
        (Some(_), RoutineKind::SingleQuestion(question)) => Some(build_routine_request(
            (**question).clone(),
            effective_distinct,
            effective_cap,
        )?),
        (Some(_), RoutineKind::SingleRule) => {
            return Err(usage(
                "save-run",
                "a single-step question routine",
                "a fitted-rule routine",
            ));
        }
        (Some(_), RoutineKind::MultiStep) => {
            return Err(usage(
                "save-run",
                "a single-step question routine",
                "a multi-step routine",
            ));
        }
        (None, _) => None,
    };
    let (annotate_columns, final_step_is_filter) = table_final_step_metadata(raw_json);
    let engine = options::client(args, account)?;
    let run_capture = match (run_output, single_request) {
        (Some(out), Some(req)) => {
            let rep = format!(
                "cli-routine-table/v1:{}:{}:{:?}",
                routine.id(),
                routine.hash(),
                table_cols.columns
            );
            Some(out.start(&engine, &req, rep)?)
        }
        _ => None,
    };
    let job = RoutineTableJob {
        input: input_path,
        format: file_format,
        sheet,
        columns: table_cols.columns,
        scalar_remap: table_cols.scalar_remap,
        annotate_columns,
        final_step_is_filter,
        into,
        output: destination,
        details,
        recovery,
    };
    let result = execute_routine_table(
        &job,
        routine,
        engine,
        effective_distinct,
        Some(effective_cap),
        run_capture,
        cancel,
    );
    super::table::finish(
        result,
        stdout,
        cancel,
        output.quiet,
        paths,
        source_guard,
        output_guard,
    )
}

fn run_routine(
    args: &ArgMatches,
    resolved: ResolvedRoutine,
    input: Input,
    output: &Output,
    cancel: &Cancel,
    account: &crate::usage::Account,
) -> Result<u8, Error> {
    let (distinct, max_asks) = super::invocation::execution_controls(args)?;
    let (effective_distinct, effective_cap) =
        resolved.routine.validate_run_controls(distinct, max_asks)?;

    if args.get_flag("dry-run") {
        return run_routine_dry_run(
            args,
            &resolved,
            input,
            output,
            cancel,
            effective_distinct,
            effective_cap,
        );
    }

    let routine_kind = classify_routine(&resolved.routine, &resolved.raw_json)?;
    let routine = resolved.routine;
    let raw_json = resolved.raw_json;

    if input.table() {
        return run_routine_table(
            args,
            routine,
            &raw_json,
            routine_kind,
            input,
            output,
            cancel,
            account,
            effective_distinct,
            effective_cap,
        );
    }

    super::table::validate(&input, args, output.json)?;
    if options::explicit(args, "into").is_some() {
        return Err(usage("into", "table framing", "stream framing"));
    }

    let run_output: Option<RunOutput> = super::execute::run_output(args);
    let save_run_request = match (&run_output, &routine_kind) {
        (Some(_), RoutineKind::SingleQuestion(question)) => Some(build_routine_request(
            (**question).clone(),
            effective_distinct,
            effective_cap,
        )?),
        (Some(_), RoutineKind::SingleRule) => {
            return Err(usage(
                "save-run",
                "a single-step question routine",
                "a fitted-rule routine",
            ));
        }
        (Some(_), RoutineKind::MultiStep) => {
            return Err(usage(
                "save-run",
                "a single-step question routine",
                "a multi-step routine",
            ));
        }
        (None, _) => None,
    };

    let is_plain_filter = routine.is_single_step()
        && routine.row_cardinality() == RowCardinality::Filter
        && routine.answer_type() == RoutineAnswerType::Boolean;
    if is_plain_filter && output.json {
        return Err(usage(
            "json",
            "a decide routine with --json for every record",
            "filter --json",
        ));
    }
    if output.check {
        if !matches!(
            routine.answer_type(),
            RoutineAnswerType::Boolean | RoutineAnswerType::String | RoutineAnswerType::Span
        ) {
            return Err(usage(
                "check",
                "a decide, filter, choose or find routine",
                "another routine answer type",
            ));
        }
        let check_name = if routine.row_cardinality() == RowCardinality::Filter {
            "filter"
        } else {
            "decide"
        };
        input.check(check_name)?;
    }
    let field_remap = validate_stream_field_remap(&routine, args, &input.selection)?;

    let originals = !output.quiet
        && !output.json
        && (is_plain_filter || routine.row_cardinality() == RowCardinality::Rank);
    let mut originals = originals.then(super::render::Originals::new).transpose()?;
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
    let items = !output.quiet && output.json && (keyed || run_output.is_some());

    let engine = options::client(args, account)?.cancel(cancel.clone());
    let mut run_capture: Option<RunCapture> = match (run_output, save_run_request) {
        (Some(out), Some(req)) => {
            let fields: Vec<String> = input.selection.iter().map(ToString::to_string).collect();
            let rep = format!(
                "cli-routine/v1:{}:{}:{fields:?}",
                routine.id(),
                routine.hash()
            );
            Some(out.start(&engine, &req, rep)?)
        }
        _ => None,
    };
    let mut stream = RoutineStream::open(
        routine,
        engine,
        distinct,
        max_asks,
        crate::OffsetUnit::CodePoints,
    )?;
    let mut stream_input = super::input::StreamInput::new(input, cancel.clone())?;
    let mut raw_items: BTreeMap<u64, (crate::records::RecordKind, Vec<u8>)> = BTreeMap::new();
    let mut sent_count = 0_u64;
    let mut completion = Completion::default();
    let start = std::time::Instant::now();

    loop {
        if cancel.is_cancelled() {
            return Err(crate::retry::cancelled());
        }
        match stream.next_event()? {
            Event::NeedsInput => match stream_input.poll()? {
                InputEvent::Record(record, bytes) => {
                    sent_count += 1;
                    if let Some(originals) = &mut originals {
                        originals.push(&bytes)?;
                    }
                    if items {
                        let (kind, orig) = record.original();
                        raw_items.insert(sent_count, (kind, orig.to_vec()));
                    }
                    let record = match &field_remap {
                        Some((source, target)) => remap_routine_record(record, source, target),
                        None => record,
                    };
                    let record = match &mut run_capture {
                        Some(capture) => capture.record(record)?,
                        None => record,
                    };
                    stream.send(record)?;
                }
                InputEvent::Finished => stream.end_input(),
                InputEvent::Pending => {}
            },
            Event::Row(row) => {
                if !output.quiet && io::stderr().is_terminal() {
                    let _ = write!(io::stderr().lock(), "\r\x1b[2K");
                }
                if single_text
                    && row
                        .failure()
                        .is_some_and(|error| error.code() == Code::RecordEmpty)
                {
                    if let Some(error) = row.failure() {
                        super::report(error);
                    }
                    return Ok(2);
                }
                completion.row(&row);
                report_failure(&row, stream_input.origin(row.position()));
                if output.quiet {
                    continue;
                }
                if items {
                    let item = match raw_items.remove(&row.position()) {
                        Some((kind, bytes)) => encode_raw_item(kind, &bytes)?,
                        None => super::render::item(&row)?,
                    };
                    super::render::item_row(&row, &item, cancel)?;
                } else if let Some(originals) = &mut originals {
                    if super::render::keeps(&row) {
                        originals.write(row.position(), cancel)?;
                    }
                } else {
                    let key = keyed.then(|| {
                        if multiple_text {
                            stream_input.origin(row.position()).to_owned()
                        } else {
                            row.id()
                                .map(record_key)
                                .unwrap_or_else(|| row.position().to_string())
                        }
                    });
                    super::render::keyed_row(&row, output.json, key.as_deref(), cancel)?;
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
            completion.rows(),
            completion.failed(),
            start.elapsed().as_secs_f64()
        );
    }
    if let Some(capture) = run_capture.take() {
        capture.finish(cancel)?;
    }
    Ok(completion.code(output.check))
}

fn remap_routine_record(
    record: crate::records::Record,
    source: &crate::Pointer,
    target: &crate::Pointer,
) -> crate::records::Record {
    if source == target || record.admission_error().is_some() {
        return record;
    }
    let (kind, orig_bytes) = record.original();
    if kind != crate::records::RecordKind::Json {
        return record;
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(orig_bytes) else {
        return record;
    };
    match value {
        serde_json::Value::Null | serde_json::Value::String(_) => record,
        other => {
            let id = record.id().cloned();
            let with_id = |mut rec: crate::records::Record| {
                if let Some(id) = id.clone() {
                    rec = rec.with_id(id);
                }
                rec
            };
            let Some(found) = other.pointer(source.as_str()) else {
                return with_id(crate::records::Record::failed(
                    Code::RecordMissing,
                    &format!("the record holds nothing at {source}"),
                ));
            };
            if found.is_null() {
                return with_id(crate::records::Record::failed(
                    Code::RecordMissing,
                    &format!("the record holds null at {source}"),
                ));
            }
            if crate::routine::is_blank_json(found) {
                return with_id(crate::records::Record::failed(
                    Code::RecordEmpty,
                    &format!("the record is empty at {source}"),
                ));
            }
            let extracted = found.clone();
            let mut map = match other {
                serde_json::Value::Object(map) => map,
                _ => serde_json::Map::new(),
            };
            crate::routine::insert_at_pointer(&mut map, target, extracted);
            let remapped = match serde_json::to_string(&serde_json::Value::Object(map)) {
                Ok(json) => crate::records::Record::from_json(&json),
                Err(_) => crate::records::Record::invalid(),
            };
            with_id(remapped)
        }
    }
}

fn encode_raw_item(
    kind: crate::records::RecordKind,
    bytes: &[u8],
) -> Result<Box<serde_json::value::RawValue>, Error> {
    if kind == crate::records::RecordKind::Json
        && let Ok(value) = serde_json::from_slice(bytes)
    {
        return Ok(value);
    }
    let text = std::str::from_utf8(bytes).ok().map(super::field);
    let text = if matches!(
        kind,
        crate::records::RecordKind::Text | crate::records::RecordKind::Json
    ) {
        text
    } else {
        None
    };
    serde_json::value::to_raw_value(&text)
        .map_err(|_| super::local("the original item could not be encoded"))
}

fn exit_status(status: ExitStatus) -> super::Exit {
    #[cfg(windows)]
    {
        let code = status.code().unwrap_or(5);
        u8::try_from(code).map_or(super::Exit::Process(code), super::Exit::Code)
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        super::Exit::Code(
            status
                .code()
                .and_then(|code| u8::try_from(code).ok())
                .unwrap_or_else(|| {
                    status
                        .signal()
                        .and_then(|signal| u8::try_from(128 + signal).ok())
                        .unwrap_or(5)
                }),
        )
    }
    #[cfg(not(any(unix, windows)))]
    {
        super::Exit::Code(
            status
                .code()
                .and_then(|code| u8::try_from(code).ok())
                .unwrap_or(5),
        )
    }
}
