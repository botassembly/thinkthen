//! One admitted operation owns its snapshot, stream and publication.

use crate::access::AccessList;
use crate::analysis::capture::RunOutput;
use crate::contract_driver::driver::{Driver, Event};
use crate::files::admission::{check_cancel, copy};
use crate::files::{
    FileError, FileFormat, FileJob, FileOutput, FileReceipt, NAMED_FAILURES,
    cells::{self, Cell},
    csv, headers, local, spool, xlsx,
};
use crate::records::Record;
use crate::{Cancel, Code, Engine, Error, ErrorKind, OffsetUnit, Question, Request};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::cell::Cell as SavedPath;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

const COMPLETED: &str = "completed output";
const UNPROVEN: &str = "output, whose contents may be incomplete,";

impl FileJob {
    #[cfg(feature = "command")]
    pub(crate) fn execute_for_command(
        &self,
        request: &Request,
        client: &Engine,
        cancel: &Cancel,
        run_output: Option<RunOutput>,
    ) -> Result<FileReceipt, FileError> {
        execute_with_journal(cancel, |journal, completed_output| {
            self.execute_retained(
                request,
                client,
                cancel,
                journal,
                completed_output,
                run_output,
            )
        })
    }

    fn execute_retained(
        &self,
        request: &Request,
        client: &Engine,
        cancel: &Cancel,
        journal: &mut Option<super::recovery::Journal>,
        completed_output: &SavedPath<Option<PathBuf>>,
        run_output: Option<RunOutput>,
    ) -> Result<FileReceipt, FileError> {
        if request.has_initial_records() {
            return Err(invalid(
                Code::UsageTable,
                "a file operation's request must not contain initial records",
            ));
        }
        let (request, narrowed) = table_request(request, &self.columns)?;
        let request = &request;
        let prepared = request.question();
        let annotation = matches!(prepared, Question::Annotate(_));
        let filter = matches!(prepared, Question::Filter(_));
        let names: Vec<String> = if annotation {
            if self.into.is_some() {
                return Err(invalid(
                    Code::UsageColumn,
                    "annotate uses its question names; omit --into",
                ));
            }
            match prepared {
                Question::Annotate(question) => question.questions().keys().cloned().collect(),
                _ => Vec::new(),
            }
        } else {
            vec![self.into.clone().filter(|s| !s.is_empty()).ok_or_else(|| {
                invalid(Code::UsageColumn, "name the answer column with --into NAME")
            })?]
        };
        let _lock = if matches!(self.output, FileOutput::InPlace) {
            Some(crate::files::lock::SourceLock::acquire(&self.input)?)
        } else {
            None
        };
        let output = destination_path(&self.input, self.format, &self.output)?;
        let parent = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        if matches!(self.output, FileOutput::InPlace) {
            validate_in_place_source(&self.input)?;
        } else if output.try_exists().map_err(local)? {
            return Err(invalid(
                Code::UsageOutput,
                "output already exists; choose a new --output path",
            ));
        }
        let mut temporary_paths = crate::files::cleanup::TemporaryPaths::default();
        let mut snapshot = temporary_paths.temporary(None).map_err(local)?;
        let mut source = File::open(&self.input).map_err(local)?;
        let permissions = source.metadata().map_err(local)?.permissions();
        // The source's access list goes on before any data does, so nothing
        // made from a private source is ever wider than it. A temporary or
        // list that can't be had here stops the run before the call costs anything.
        let access = if matches!(self.output, FileOutput::InPlace) {
            AccessList::read(&source).map_err(local)?
        } else {
            None
        };
        let mut temporary = match self.output {
            FileOutput::InPlace => temporary_paths.temporary(Some(parent)),
            FileOutput::NewFile(_) => temporary_paths.output(parent, &permissions),
        }
        .map_err(local)?;
        if let Some(access) = &access {
            access.apply(snapshot.path()).map_err(local)?;
            access.apply(temporary.path()).map_err(local)?;
        }
        copy(&mut source, &mut snapshot, cancel)?;
        drop(source);
        snapshot.flush().map_err(local)?;
        let digest = hash(snapshot.path(), cancel)?;
        let mut records = spool::Records::new()?;
        let mut input_headers = Vec::new();
        let sheet = if self.format == FileFormat::Xlsx {
            let sheet = xlsx::admit(
                snapshot.path(),
                self.sheet.as_deref(),
                &self.columns,
                cancel,
                |row, values| records.push(row, self.field(values, narrowed)),
            )?;
            input_headers.clone_from(&sheet.headers);
            Some(sheet)
        } else {
            let mut reader = csv::CsvReader::new(
                File::open(snapshot.path()).map_err(local)?,
                self.delimiter(),
                cancel,
            )?;
            let header = reader.next()?.ok_or_else(|| {
                invalid(
                    Code::UsageTable,
                    "input has no header row; add column names",
                )
            })?;
            headers(&header.fields, &self.columns).map_err(|error| match error {
                FileError::Invalid(code, message) => {
                    FileError::Invalid(code, format!("CSV/TSV row 1 {message}"))
                }
                error => error,
            })?;
            let positions = self
                .columns
                .iter()
                .map(|name| {
                    header
                        .fields
                        .iter()
                        .position(|h| h == name)
                        .ok_or_else(|| invalid(Code::UsageColumn, "selected column is missing"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            input_headers = header.fields;
            while let Some(row) = reader.next()? {
                check_cancel(cancel)?;
                if row.fields.len() != input_headers.len() {
                    return Err(FileError::Invalid(
                        Code::UsageTable,
                        crate::core::diagnostic::requirement(
                            &format!("CSV/TSV row {} (line {})", row.number, row.line),
                            &format!("{} fields", input_headers.len()),
                            &format!(
                                "{} fields; quote a field containing a separator or remove the extra separator",
                                row.fields.len()
                            ),
                        ),
                    ));
                }
                let values = positions
                    .iter()
                    .map(|p| row.fields.get(*p).cloned().unwrap_or_default())
                    .collect();
                records.push(row.number, self.field(values, narrowed))?;
            }
            None
        };
        let mut generated = Vec::new();
        for name in &names {
            generated.push(name.clone());
            if self.details {
                for suffix in cells::DETAIL_SUFFIXES {
                    generated.push(format!("{name}{suffix}"));
                }
            }
        }
        if let Question::Annotate(question) = prepared {
            let columns: Vec<_> = input_headers.iter().map(String::as_str).collect();
            let suffixes: &[&str] = if self.details {
                &cells::DETAIL_SUFFIXES
            } else {
                &[]
            };
            question
                .validate_table_columns(&columns, suffixes)
                .map_err(FileError::Engine)?;
        }
        let mut unique: BTreeSet<_> = input_headers.iter().map(String::as_str).collect();
        for name in &generated {
            if !annotation && (name.is_empty() || !unique.insert(name)) {
                return Err(invalid(
                    Code::UsageColumn,
                    &format!(
                        "answer column `{name}` already exists or collides with another generated column; choose a different name"
                    ),
                ));
            }
            if self.format == FileFormat::Xlsx {
                check_text(name)?;
            }
        }
        if let Some(sheet) = &sheet
            && sheet.last_column + generated.len() > xlsx::MAX_COLUMN
        {
            return Err(invalid(
                Code::UsageTable,
                "answer columns exceed Excel's column limit; select a workbook with room to append columns",
            ));
        }
        check_cancel(cancel)?;
        *journal = open_journal(
            &JournalSpec {
                recovery: &self.recovery,
                input: &self.input,
                output: &output,
                parent,
                digest: &digest,
                client,
                operation_key: "request",
                operation_value: serde_json::to_value(request).map_err(local)?,
                columns: &self.columns,
                sheet: self.sheet.as_deref(),
                format: self.format,
                answer_columns: &names,
                details: self.details,
            },
            records.count,
            |position| records.source_row(position),
        )?;
        let mut answers = spool::Answers::new()?;
        let mut inputs = records.reader()?;
        let mut call = Driver::open_finite(
            &client.clone().cancel(cancel.clone()),
            request,
            OffsetUnit::CodePoints,
        )?;
        call.capture_run(run_output, client, request, || {
            format!("cli-table/v1:{:?}", self.columns)
        })?;
        let mut failures: Vec<(usize, Error)> = Vec::new();
        let mut rows = 0_u64;
        let mut unsure = 0_u64;
        let mut failed: Vec<(crate::Family, u64)> = Vec::new();
        loop {
            match call.next_event()? {
                Event::NeedsInput => match inputs.next().transpose()? {
                    Some((_, Value::String(text))) => call.send(Record::text(text))?,
                    Some((_, value)) => call.send(Record::json(value))?,
                    None => call.end_input(),
                },
                Event::Row(row) => {
                    let value = serde_json::to_value(&row).map_err(local)?;
                    if let Some(journal) = journal {
                        journal.append(&super::recovery::Frame::Row {
                            position: row.position(),
                            row: value.clone(),
                        })?;
                    }

                    if rows == 0
                        && !(filter && matches!(self.output, FileOutput::InPlace))
                        && let Some(error) = row.failure()
                        && error.code() == crate::Code::BackendTransport
                    {
                        return Err(FileError::Engine(error.clone()));
                    }
                    rows += 1;
                    let source_row =
                        records.source_row(usize::try_from(row.position()).map_err(local)?)?;
                    unsure += u64::from(row.status() == crate::Status::Unsure);
                    let mut failure = row.failure().cloned();
                    let mut cells = Vec::new();
                    if annotation {
                        for name in &names {
                            let named = value
                                .get("answer")
                                .and_then(|a| a.get(name))
                                .unwrap_or(&value);
                            cells.extend(self.file_outcome(named, &mut failure));
                        }
                    } else {
                        cells.extend(self.file_outcome(&value, &mut failure));
                    }
                    if let Some(error) = &failure {
                        let family = error.code().family();
                        if let Some((_, count)) =
                            failed.iter_mut().find(|(kind, _)| *kind == family)
                        {
                            *count += 1;
                        } else {
                            failed.push((family, 1));
                        }
                    }
                    if let Some(failure) = failure {
                        name_failure(&mut failures, source_row, failure);
                    }
                    answers.put(source_row, &cells)?;
                }
                Event::Finished => break,
            }
        }
        call.save_run(cancel)?;
        check_cancel(cancel)?;
        let mut receipt = FileReceipt {
            output: None,
            backup: None,
            recovery: None,
            failures,
            unsure,
            failed,
        };
        if filter && matches!(self.output, FileOutput::InPlace) && !receipt.failed.is_empty() {
            return Ok(receipt);
        }
        if let Some(sheet) = &sheet {
            xlsx::write(
                snapshot.path(),
                temporary.as_file_mut(),
                sheet,
                &generated,
                &mut answers,
                filter,
                cancel,
            )?;
        } else {
            self.write_delimited(
                snapshot.path(),
                &mut temporary,
                &generated,
                &mut answers,
                filter,
                cancel,
            )?;
        }
        // From here on the output is finished, so a file error must not lose it.
        let backup = TablePublish {
            input: &self.input,
            output_mode: &self.output,
            output: &output,
            parent,
            snapshot: snapshot.path(),
            permissions,
            access: access.as_ref(),
            digest: &digest,
            completed_output,
            cancel,
        }
        .publish(temporary)?;
        receipt.output = Some(output);
        receipt.backup = backup;
        Ok(receipt)
    }

    /// One column's cell is the field text. Several columns form an object,
    /// and a row whose selected cells are all blank is the blank object `{}`
    /// unless a pointer selects one of its columns.
    fn field(&self, values: Vec<String>, narrowed: bool) -> Value {
        if values.len() == 1 {
            return values
                .into_iter()
                .next()
                .map(Value::String)
                .unwrap_or(Value::Null);
        }
        if !narrowed && values.iter().all(|value| value.trim().is_empty()) {
            return Value::Object(Map::new());
        }
        Value::Object(
            self.columns
                .iter()
                .cloned()
                .zip(values.into_iter().map(Value::String))
                .collect::<Map<_, _>>(),
        )
    }

    fn delimiter(&self) -> u8 {
        if self.format == FileFormat::Tsv {
            b'\t'
        } else {
            b','
        }
    }

    fn write_delimited(
        &self,
        source: &Path,
        output: &mut NamedTempFile,
        names: &[String],
        answers: &mut spool::Answers,
        filter: bool,
        cancel: &Cancel,
    ) -> Result<(), FileError> {
        let mut reader =
            csv::CsvReader::new(File::open(source).map_err(local)?, self.delimiter(), cancel)?;
        if reader.bom {
            output.write_all(b"\xef\xbb\xbf").map_err(local)?;
        }
        while let Some(row) = reader.next()? {
            let cells = if row.number == 1 {
                names.iter().cloned().map(Cell::Text).collect()
            } else {
                answers
                    .get(row.number)?
                    .unwrap_or_else(|| vec![Cell::Empty; names.len()])
            };
            // Filter writes only the kept rows, as csvgrep does.
            if filter && row.number != 1 && !cells.first().is_some_and(Cell::kept) {
                continue;
            }
            output.write_all(&row.raw).map_err(local)?;
            for cell in cells {
                output.write_all(&[self.delimiter()]).map_err(local)?;
                output
                    .write_all(&csv::encode(&cell.text(), self.delimiter()))
                    .map_err(local)?;
            }
            output.write_all(&row.ending).map_err(local)?;
        }
        Ok(())
    }
}

impl FileJob {
    fn file_outcome(&self, value: &Value, failure: &mut Option<Error>) -> Vec<Cell> {
        file_outcome_cells(self.format, self.details, value, failure)
    }
}

pub(super) struct JournalSpec<'a> {
    pub(super) recovery: &'a super::Recovery,
    pub(super) input: &'a Path,
    pub(super) output: &'a Path,
    pub(super) parent: &'a Path,
    pub(super) digest: &'a [u8],
    pub(super) client: &'a Engine,
    pub(super) operation_key: &'static str,
    pub(super) operation_value: Value,
    pub(super) columns: &'a [String],
    pub(super) sheet: Option<&'a str>,
    pub(super) format: FileFormat,
    pub(super) answer_columns: &'a [String],
    pub(super) details: bool,
}

pub(super) fn execute_with_journal(
    cancel: &Cancel,
    run: impl FnOnce(
        &mut Option<super::recovery::Journal>,
        &SavedPath<Option<PathBuf>>,
    ) -> Result<FileReceipt, FileError>,
) -> Result<FileReceipt, FileError> {
    let mut journal = None;
    let completed_output = SavedPath::new(None);
    let result = run(&mut journal, &completed_output);
    if let Some(mut journal) = journal {
        let complete = result
            .as_ref()
            .is_ok_and(|receipt| receipt.output.is_some());
        if complete {
            return result.map(|mut receipt| {
                receipt.recovery = Some(journal);
                receipt
            });
        } else {
            journal.close(false, completed_output.take())?;
            let instruction = journal.instruction();
            if cancel.is_cancelled() {
                let _ = writeln!(std::io::stderr().lock(), "thinkthen: {instruction}");
            }
            return match result {
                Err(FileError::Engine(error)) => {
                    Err(FileError::Engine(journal.retained_error(error)))
                }
                Err(FileError::Invalid(code, message)) => Err(FileError::Invalid(
                    code,
                    format!("{message}; {instruction}"),
                )),
                Err(error) => Err(local(format!("{error}; {instruction}"))),
                Ok(receipt) => {
                    let _ = writeln!(std::io::stderr().lock(), "thinkthen: {instruction}");
                    Ok(receipt)
                }
            };
        }
    }
    result
}

pub(super) fn open_journal(
    spec: &JournalSpec<'_>,
    admitted: usize,
    mut source_row: impl FnMut(usize) -> Result<usize, FileError>,
) -> Result<Option<super::recovery::Journal>, FileError> {
    if matches!(spec.recovery, super::Recovery::Disabled) {
        return Ok(None);
    }
    let recovery_parent = match spec.recovery {
        super::Recovery::Path(path) => path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new(".")),
        _ => spec.parent,
    };
    let retained = tempfile::NamedTempFile::new_in(recovery_parent).map_err(local)?;
    if let Some(access) =
        AccessList::read(&File::open(spec.input).map_err(local)?).map_err(local)?
    {
        access.apply(retained.path()).map_err(local)?;
    }
    let path = match spec.recovery {
        super::Recovery::Path(path) => path.clone(),
        _ => spec.output.with_file_name(format!(
            ".recovery-{}",
            retained
                .path()
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        )),
    };
    let settings = super::recovery::settings(spec.client)?;
    let mut metadata = Map::new();
    metadata.insert(
        "source".into(),
        serde_json::to_value(spec.input).map_err(local)?,
    );
    metadata.insert(
        "source_sha256".into(),
        Value::String(
            spec.digest
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        ),
    );
    metadata.insert(spec.operation_key.into(), spec.operation_value.clone());
    metadata.insert("settings".into(), settings);
    metadata.insert(
        "columns".into(),
        serde_json::to_value(spec.columns).map_err(local)?,
    );
    metadata.insert(
        "sheet".into(),
        serde_json::to_value(spec.sheet).map_err(local)?,
    );
    metadata.insert(
        "format".into(),
        Value::String(
            match spec.format {
                FileFormat::Csv => "csv",
                FileFormat::Tsv => "tsv",
                FileFormat::Xlsx => "xlsx",
            }
            .to_owned(),
        ),
    );
    metadata.insert(
        "answer_columns".into(),
        serde_json::to_value(spec.answer_columns).map_err(local)?,
    );
    metadata.insert("details".into(), Value::Bool(spec.details));
    metadata.insert(
        "output".into(),
        serde_json::to_value(spec.output).map_err(local)?,
    );
    metadata.insert(
        "offset_unit".into(),
        serde_json::to_value(crate::OffsetUnit::CodePoints).map_err(local)?,
    );
    let mut retained =
        super::recovery::Journal::create(retained, path, Value::Object(metadata), admitted as u64)?;
    for position in 1..=admitted {
        retained.append(&super::recovery::Frame::Occurrence {
            position: position as u64,
            source: serde_json::json!({"row": source_row(position)?}),
        })?;
    }
    Ok(Some(retained))
}

pub(super) fn destination_path(
    input: &Path,
    format: FileFormat,
    output: &FileOutput,
) -> Result<PathBuf, FileError> {
    let path = match output {
        FileOutput::InPlace => input.to_path_buf(),
        FileOutput::NewFile(Some(path)) => path.clone(),
        FileOutput::NewFile(None) => sibling(input, "thinkthen")?,
    };
    let expected = match format {
        FileFormat::Csv => "csv",
        FileFormat::Tsv => "tsv",
        FileFormat::Xlsx => "xlsx",
    };
    if !path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case(expected))
    {
        return Err(invalid(
            Code::UsageOutput,
            &format!("output must have a .{expected} extension to preserve the selected format"),
        ));
    }
    if !matches!(output, FileOutput::InPlace)
        && path.try_exists().map_err(local)?
        && fs::canonicalize(&path).map_err(local)? == fs::canonicalize(input).map_err(local)?
    {
        return Err(invalid(
            Code::UsageOutput,
            "output names the input; use --in-place to retain a backup first",
        ));
    }
    Ok(path)
}

pub(super) fn validate_in_place_source(input: &Path) -> Result<(), FileError> {
    if fs::symlink_metadata(input)
        .map_err(local)?
        .file_type()
        .is_symlink()
    {
        return Err(invalid(
            Code::UsageOutput,
            "in-place input cannot be a symbolic link; use its real path",
        ));
    }
    check_owner(input)
}

fn create_backup(
    input: &Path,
    snapshot: &Path,
    access: Option<&AccessList>,
    cancel: &Cancel,
) -> Result<crate::files::cleanup::Backup, FileError> {
    for number in 1usize.. {
        check_cancel(cancel)?;
        let suffix = if number == 1 {
            "backup".to_owned()
        } else {
            format!("backup-{number}")
        };
        let path = sibling(input, &suffix)?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut temporary_paths = crate::files::cleanup::TemporaryPaths::default();
        let mut temporary = temporary_paths.temporary(Some(parent)).map_err(local)?;
        if let Some(access) = access {
            access.apply(temporary.path()).map_err(local)?;
        }
        copy(
            &mut File::open(snapshot).map_err(local)?,
            &mut temporary,
            cancel,
        )?;
        temporary.as_file().sync_all().map_err(local)?;
        check_cancel(cancel)?;
        match crate::files::cleanup::Backup::publish(temporary, path.clone(), cancel) {
            Ok(backup) => {
                sync_directory(parent)?;
                return Ok(backup);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(local(error)),
        }
    }
    Err(FileError::Local("no unused backup name remains".into()))
}

/// Safe atomic publication for both `FileJob` and routine table runs: flushes,
/// verifies cancellation and mid-run source integrity, creates non-clobbering
/// backups for `--in-place`, and retains completed output through `Keeper` on error.
pub(super) struct TablePublish<'a> {
    pub(super) input: &'a Path,
    pub(super) output_mode: &'a FileOutput,
    pub(super) output: &'a Path,
    pub(super) parent: &'a Path,
    pub(super) snapshot: &'a Path,
    pub(super) permissions: fs::Permissions,
    pub(super) access: Option<&'a AccessList>,
    pub(super) digest: &'a [u8],
    pub(super) completed_output: &'a SavedPath<Option<PathBuf>>,
    pub(super) cancel: &'a Cancel,
}

impl TablePublish<'_> {
    pub(super) fn publish(
        self,
        mut temporary: NamedTempFile,
    ) -> Result<Option<PathBuf>, FileError> {
        let keeper = Keeper {
            completed_output: self.completed_output,
            cancel: self.cancel,
            output: self.output,
            unchanged: if matches!(self.output_mode, FileOutput::InPlace) {
                "source was not replaced"
            } else {
                "output was not written"
            },
        };
        let flushed = temporary
            .flush()
            .and_then(|()| temporary.as_file().sync_all());
        if let Err(error) = flushed {
            return Err(keeper.keep(UNPROVEN, error, temporary));
        }
        if let Err(error) = check_cancel(self.cancel) {
            return Err(keeper.keep(COMPLETED, error, temporary));
        }
        if matches!(self.output_mode, FileOutput::InPlace) {
            let mut backup =
                match create_backup(self.input, self.snapshot, self.access, self.cancel) {
                    Ok(backup) => backup,
                    Err(error) => return Err(keeper.keep(COMPLETED, error, temporary)),
                };
            if let Err(error) = check_cancel(self.cancel) {
                return Err(keeper.keep(COMPLETED, error, temporary));
            }
            if let Err(error) = temporary
                .as_file()
                .set_permissions(self.permissions.clone())
            {
                return Err(keeper.keep(COMPLETED, error, temporary));
            }
            // Backup creation can be slow. Inspect the live source after it,
            // immediately before replacing the directory entry.
            let conflict = check_owner(self.input).and_then(|()| {
                if hash(self.input, self.cancel)? == self.digest {
                    Ok(())
                } else {
                    Err(local("input changed during the operation"))
                }
            });
            if let Err(error) = check_cancel(self.cancel) {
                return Err(keeper.keep(COMPLETED, error, temporary));
            }
            if let Err(error) = conflict {
                return Err(keeper.keep(COMPLETED, error, temporary));
            }
            let unlocked = match unlock_source(self.input, &self.permissions) {
                Ok(unlocked) => unlocked,
                Err(error) => return Err(keeper.keep(COMPLETED, error, temporary)),
            };
            let replaced = backup.replace(temporary, self.output, |error| {
                keeper.keep(COMPLETED, error.error, error.file)
            });
            let file = match replaced {
                Ok(file) => file,
                Err(error) if unlocked => {
                    return Err(match fs::set_permissions(self.input, self.permissions) {
                        Ok(()) => error,
                        Err(flag) => local(format!(
                            "{error}; the source's read-only flag was not restored: {flag}"
                        )),
                    });
                }
                Err(error) => return Err(error),
            };
            self.completed_output.set(Some(self.output.to_path_buf()));
            finish_swap(
                &file,
                unlocked.then_some(self.permissions),
                self.parent,
                &backup.path,
            )?;
            Ok(Some(backup.path.clone()))
        } else {
            let published = temporary
                .persist_noclobber(self.output)
                .map_err(|error| keeper.keep(COMPLETED, error.error, error.file))?;
            self.completed_output.set(Some(self.output.to_path_buf()));
            published.sync_all().map_err(|error| {
                local(format!(
                    "output was published at {}, but final file sync failed: {error}",
                    self.output.display()
                ))
            })?;
            sync_directory(self.parent).map_err(|error| {
                local(format!(
                    "output was published at {}, but final directory sync failed: {error}",
                    self.output.display()
                ))
            })?;
            Ok(None)
        }
    }
}

pub(super) fn file_outcome_cells(
    format: FileFormat,
    details: bool,
    value: &Value,
    failure: &mut Option<Error>,
) -> Vec<Cell> {
    let cells = cells::outcome(value, details);
    if format == FileFormat::Xlsx
        && let Some(error) = cells.iter().find_map(|cell| check_cell(cell).err())
    {
        let error = Error::new(ErrorKind::Io, error.to_string());
        failure.get_or_insert_with(|| error.clone());
        return cells::outcome(
            &serde_json::json!({"status":"failed", "error": error}),
            details,
        );
    }
    cells
}

/// Keep the first failed rows by source row number.
pub(super) fn name_failure(failures: &mut Vec<(usize, Error)>, row: usize, error: Error) {
    let at = failures.partition_point(|(named, _)| *named < row);
    if at < NAMED_FAILURES {
        failures.insert(at, (row, error));
        failures.truncate(NAMED_FAILURES);
    }
}

/// Table framing selects field with `--column`. One column's cell is the
/// field and replaces every saved pointer. Several columns form an object,
/// and each saved pointer must select one of them. Returns the request and
/// whether any pointer selects a column.
fn table_request(request: &Request, columns: &[String]) -> Result<(Request, bool), FileError> {
    let mut encoded = serde_json::to_value(request).map_err(local)?;
    let question = encoded
        .get_mut("question")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| local("the request question could not be encoded"))?;
    let mut narrowed = select(question, columns)?;
    if let Some(children) = question.get_mut("questions").and_then(Value::as_object_mut) {
        for child in children.values_mut().filter_map(Value::as_object_mut) {
            narrowed |= select(child, columns)?;
        }
    }
    let request = Request::from_json(&encoded.to_string())?;
    Ok((request, narrowed))
}

fn select(question: &mut Map<String, Value>, columns: &[String]) -> Result<bool, FileError> {
    if columns.len() == 1 {
        question.remove("field");
        return Ok(false);
    }
    match question.get("field").and_then(Value::as_str) {
        None | Some("") => Ok(false),
        Some(pointer)
            if columns.iter().any(|column| {
                pointer == format!("/{}", column.replace('~', "~0").replace('/', "~1"))
            }) =>
        {
            Ok(true)
        }
        Some(pointer) => Err(invalid(
            Code::UsageColumn,
            &format!(
                "field pointer `{pointer}` selects none of the --column names; select its column or remove the pointer"
            ),
        )),
    }
}

/// Windows refuses a rename over a read-only file, so the swap needs the flag
/// off. Says whether it was, so the caller can put it back.
#[cfg(windows)]
fn unlock_source(source: &Path, permissions: &fs::Permissions) -> std::io::Result<bool> {
    if !permissions.readonly() {
        return Ok(false);
    }
    let mut writable = permissions.clone();
    writable.set_readonly(false);
    fs::set_permissions(source, writable)?;
    Ok(true)
}

#[cfg(not(windows))]
fn unlock_source(_source: &Path, _permissions: &fs::Permissions) -> std::io::Result<bool> {
    Ok(false)
}

/// Restore the read-only flag, then flush the swapped file and its folder.
/// The source is already replaced, so a failure says so and names the backup
/// that holds the original.
fn finish_swap(
    file: &File,
    read_only: Option<fs::Permissions>,
    parent: &Path,
    backup: &Path,
) -> Result<(), FileError> {
    read_only
        .map_or(Ok(()), |permissions| file.set_permissions(permissions).map_err(local))
        .and_then(|()| file.sync_all().map_err(local))
        .and_then(|()| sync_directory(parent))
        .map_err(|error| {
            local(format!(
                "the source was replaced with the output, but finishing the swap failed: {error}; the original source is kept at {}",
                backup.display()
            ))
        })
}

/// A failed publication must not delete finished, possibly paid-for output.
struct Keeper<'a> {
    completed_output: &'a SavedPath<Option<PathBuf>>,
    cancel: &'a Cancel,
    output: &'a Path,
    unchanged: &'static str,
}

impl Keeper<'_> {
    /// The error for `reason`, naming where `temporary` now is. Cancellation
    /// publishes nothing, so a cancel that lands with the failure reports itself.
    fn keep(
        &self,
        label: &str,
        reason: impl std::fmt::Display,
        temporary: NamedTempFile,
    ) -> FileError {
        let cancelled = check_cancel(self.cancel).err();
        let kept = keep_completed(temporary, self.output, label, self.completed_output);
        let message = format!("{reason}; {}; {kept}", self.unchanged);
        if cancelled.is_some() {
            FileError::Engine(Error::from_contract(Code::LocalCancelled, message))
        } else {
            local(message)
        }
    }
}

/// Move the temporary to a sibling of `output`, where it already sits, and say
/// where it went.
fn keep_completed(
    mut temporary: NamedTempFile,
    output: &Path,
    label: &str,
    completed_output: &SavedPath<Option<PathBuf>>,
) -> String {
    for number in 1usize.. {
        let suffix = if number == 1 {
            "thinkthen".to_owned()
        } else {
            format!("thinkthen-{number}")
        };
        let path = match sibling(output, &suffix) {
            Ok(path) => path,
            Err(error) => return keep_temporary(temporary, label, error, completed_output),
        };
        match temporary.persist_noclobber(&path) {
            Ok(file) => {
                completed_output.set(Some(path.clone()));
                let flushed = file.sync_all().map_err(local).and_then(|()| {
                    sync_directory(
                        path.parent()
                            .filter(|p| !p.as_os_str().is_empty())
                            .unwrap_or(Path::new(".")),
                    )
                });
                let kept = path.display();
                return match flushed {
                    Ok(()) => format!("{label} kept at {kept}"),
                    Err(error) => {
                        format!("{label} kept at {kept}, but it may be incomplete: {error}")
                    }
                };
            }
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                temporary = error.file;
            }
            Err(error) => return keep_temporary(error.file, label, error.error, completed_output),
        }
    }
    keep_temporary(
        temporary,
        label,
        "no unused kept name remains",
        completed_output,
    )
}

/// No sibling name worked, so the temporary stays under its own name.
fn keep_temporary(
    temporary: NamedTempFile,
    label: &str,
    reason: impl std::fmt::Display,
    completed_output: &SavedPath<Option<PathBuf>>,
) -> String {
    match temporary.keep() {
        // On Unix keep succeeds even when the file has gone, so look for it.
        Ok((_, path)) if matches!(path.try_exists(), Ok(true)) => {
            let message = format!(
                "{label} kept under its temporary name {} ({reason})",
                path.display()
            );
            completed_output.set(Some(path));
            message
        }
        Ok(_) => format!("{label} could not be kept: {reason}; its temporary file is gone"),
        Err(error) => format!("{label} could not be kept: {reason}; {error}"),
    }
}

fn sibling(input: &Path, suffix: &str) -> Result<PathBuf, FileError> {
    let stem = input.file_stem().and_then(|s| s.to_str()).ok_or_else(|| {
        invalid(
            Code::UsageOutput,
            "input filename must be UTF-8 and name a file",
        )
    })?;
    let extension = input
        .extension()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid(Code::UsageOutput, "input must have a format extension"))?;
    Ok(input.with_file_name(format!("{stem}.{suffix}.{extension}")))
}
fn check_owner(input: &Path) -> Result<(), FileError> {
    let filename = input
        .file_name()
        .ok_or_else(|| invalid(Code::UsageOutput, "input must name a file"))?
        .to_string_lossy();
    if input
        .with_file_name(format!("~${filename}"))
        .try_exists()
        .map_err(local)?
    {
        return Err(invalid(
            Code::UsageOutput,
            "Excel appears to have the workbook open; close it before using --in-place",
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn sync_directory(path: &Path) -> Result<(), FileError> {
    File::open(path).map_err(local)?.sync_all().map_err(local)
}

#[cfg(windows)]
fn sync_directory(_path: &Path) -> Result<(), FileError> {
    // Windows needs no directory flush. Each caller has already flushed the
    // published file through its handle, after the rename. NTFS keeps the name
    // in that file's own record and journals the rename, so a crash leaves the
    // old name or the new one, never a damaged entry. Unix keeps the name only
    // in the parent, which is why it fsyncs the parent. FlushFileBuffers, the
    // one Windows flush, is documented for files and volumes, not directories.
    Ok(())
}

pub(super) fn hash(path: &Path, cancel: &Cancel) -> Result<Vec<u8>, FileError> {
    let mut file = File::open(path).map_err(local)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 65_536];
    loop {
        check_cancel(cancel)?;
        let n = file.read(&mut buffer).map_err(local)?;
        if n == 0 {
            break;
        }
        hash.update(buffer.get(..n).ok_or_else(|| local("invalid read size"))?);
    }
    Ok(hash.finalize().to_vec())
}
fn check_cell(cell: &Cell) -> Result<(), FileError> {
    check_text(&cell.text())
}
pub(super) fn check_text(text: &str) -> Result<(), FileError> {
    if text.encode_utf16().count() > xlsx::MAX_TEXT_UNITS {
        return Err(invalid(
            Code::UsageOutput,
            "answer exceeds Excel's cell text limit; use CSV or TSV to retain the full answer",
        ));
    }
    if text.chars().any(|c| {
        !matches!(c, '\t' | '\n' | '\r') && (c < ' ' || matches!(c, '\u{fffe}' | '\u{ffff}'))
    }) {
        return Err(invalid(
            Code::UsageOutput,
            "answer contains characters unsupported by Excel XML; use CSV or TSV",
        ));
    }
    Ok(())
}
fn invalid(code: Code, message: &str) -> FileError {
    FileError::Invalid(
        code,
        crate::core::diagnostic::requirement("file", "a valid file operation", message),
    )
}

/// Only Unix flushes the folder, so a missing folder fails the step there.
#[cfg(all(test, unix))]
mod tests {
    use super::{FileError, finish_swap};
    use std::path::Path;

    #[test]
    fn a_failure_after_the_swap_names_the_replaced_source_and_its_backup() {
        let file = tempfile::tempfile().unwrap();
        let folder = Path::new("/nonexistent-thinkthen-folder");
        let backup = Path::new("data.thinkthen-backup.csv");
        let error = finish_swap(&file, None, folder, backup).unwrap_err();
        assert!(matches!(error, FileError::Local(_)));
        assert_eq!(error.code(), "local.io");
        let message = error.to_string();
        assert!(
            message.starts_with(
                "the source was replaced with the output, but finishing the swap failed: "
            ),
            "{message}"
        );
        assert!(
            message.ends_with("; the original source is kept at data.thinkthen-backup.csv"),
            "{message}"
        );
    }
}
