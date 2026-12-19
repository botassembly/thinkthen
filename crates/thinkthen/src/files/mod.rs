//! Read tabular field and append judgments without replacing existing cells.

#[cfg(feature = "command")]
mod admission;
#[cfg(feature = "command")]
mod cells;
mod cleanup;
#[cfg(feature = "command")]
mod csv;
#[cfg(feature = "command")]
mod lock;
pub(crate) mod new_output;
#[cfg(feature = "command")]
mod operation;
#[cfg(feature = "command")]
pub(crate) mod packs;
#[cfg(feature = "command")]
pub(crate) mod recovery;
#[cfg(feature = "command")]
pub(crate) mod review_table;
#[cfg(feature = "command")]
mod spool;
#[cfg(feature = "command")]
mod xlsx;
#[cfg(feature = "command")]
mod xlsx_dates;
#[cfg(feature = "command")]
mod xlsx_formats;

pub(crate) use cleanup::TemporaryPaths;
#[cfg(feature = "command")]
pub(crate) use cleanup::force_cleanup;

#[cfg(feature = "command")]
use crate::core::diagnostic;
#[cfg(feature = "command")]
use crate::{Code, Error, Family};
#[cfg(feature = "command")]
use std::path::PathBuf;

#[cfg(feature = "command")]
pub(crate) const MAX_RECORD_BYTES: usize = 64 * 1024 * 1024;
#[cfg(feature = "command")]
pub(crate) const RECORD_LIMIT_MESSAGE: &str = "record exceeds the 64 MiB limit";
#[cfg(feature = "command")]
pub(crate) fn record_limit() -> FileError {
    FileError::Invalid(Code::UsageTable, RECORD_LIMIT_MESSAGE.into())
}

/// The explicitly selected table encoding.
#[cfg(feature = "command")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileFormat {
    /// UTF-8 comma-separated records.
    Csv,
    /// UTF-8 tab-separated records.
    Tsv,
    /// An Open XML workbook.
    Xlsx,
}

/// Where a completed file operation publishes its output.
#[cfg(feature = "command")]
#[derive(Debug, Clone)]
pub(crate) enum FileOutput {
    /// Create a new file; absence selects the input's `.thinkthen` sibling.
    NewFile(Option<PathBuf>),
    /// Replace the source only after retaining an exclusive backup.
    InPlace,
}

/// A caller's file operation, independent of client routing and credentials.
#[cfg(feature = "command")]
#[derive(Debug)]
pub(crate) struct FileJob {
    input: PathBuf,
    format: FileFormat,
    sheet: Option<String>,
    columns: Vec<String>,
    into: Option<String>,
    output: FileOutput,
    details: bool,
    recovery: Recovery,
}

#[cfg(feature = "command")]
#[derive(Debug, Default)]
pub(crate) enum Recovery {
    #[default]
    Default,
    Disabled,
    Path(PathBuf),
}

/// The most failed rows a receipt names; `failed` counts them all.
#[cfg(feature = "command")]
pub(crate) const NAMED_FAILURES: usize = 20;

/// Table outcomes and the file published when the operation can safely complete.
#[cfg(feature = "command")]
#[derive(Debug)]
pub(crate) struct FileReceipt {
    /// The published file, absent when failed filter rows prevent replacement.
    pub(crate) output: Option<PathBuf>,
    /// The original input retained before in-place publication.
    pub(crate) backup: Option<PathBuf>,
    /// Completed answers remain owned until the command publishes its projection.
    pub(crate) recovery: Option<recovery::Journal>,
    /// The first failed rows in input order, by source row number, at most
    /// [`NAMED_FAILURES`]. A row's failure is its first, including annotations.
    pub(crate) failures: Vec<(usize, Error)>,
    /// Rows whose outcome is not sure.
    pub(crate) unsure: u64,
    /// Failed rows by error family, including nested annotation failures.
    pub(crate) failed: Vec<(Family, u64)>,
}

/// A file operation that could not complete its requested publication.
#[cfg(feature = "command")]
#[derive(Debug, thiserror::Error)]
pub(crate) enum FileError {
    /// The original engine admission or final call error.
    #[error("{0}")]
    Engine(#[from] Error),
    /// A table mistake, with the code naming what the caller must change.
    #[error("{}", crate::escape_diagnostic(.1))]
    Invalid(Code, String),
    /// File access, preservation or publication failed.
    #[error("{}", crate::escape_diagnostic(.0))]
    Local(String),
}

#[cfg(feature = "command")]
impl FileError {
    /// Stable failure code without repeating engine mappings.
    #[must_use]
    pub(crate) fn code(&self) -> &str {
        match self {
            Self::Engine(error) => error.code().as_str(),
            Self::Invalid(code, _) => code.as_str(),
            Self::Local(_) => Code::LocalIo.as_str(),
        }
    }

    /// The existing command error family.
    #[must_use]
    pub(crate) fn family(&self) -> Family {
        match self {
            Self::Engine(error) => error.code().family(),
            Self::Invalid(..) => Family::Usage,
            Self::Local(_) => Family::Local,
        }
    }
}

#[cfg(feature = "command")]
impl FileJob {
    /// Admit a file operation's explicit framing and selected column names.
    ///
    /// # Errors
    /// Returns `usage.table` for an unsupported format, `usage.column` for missing
    /// or repeated column selections and `usage.sheet` for a sheet on CSV or TSV.
    pub(crate) fn new(
        input: PathBuf,
        format: FileFormat,
        sheet: Option<String>,
        columns: Vec<String>,
        into: Option<String>,
        output: FileOutput,
    ) -> Result<Self, FileError> {
        if input
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                extension.eq_ignore_ascii_case("xls") || extension.eq_ignore_ascii_case("ods")
            })
        {
            return Err(FileError::Invalid(
                Code::UsageTable,
                diagnostic::requirement(
                    "input.format",
                    "xlsx, CSV or TSV",
                    "unsupported workbook format; save as .xlsx or CSV before running ThinkThen",
                ),
            ));
        }
        if columns.is_empty() {
            return Err(FileError::Invalid(
                Code::UsageColumn,
                diagnostic::requirement(
                    "columns",
                    "at least one field column with --column",
                    "an empty selection",
                ),
            ));
        }
        let mut unique = std::collections::BTreeSet::new();
        for column in &columns {
            if column.is_empty() || !unique.insert(column) {
                return Err(FileError::Invalid(
                    Code::UsageColumn,
                    diagnostic::requirement(
                        "columns",
                        "nonempty, distinct field column names",
                        "an empty or repeated name",
                    ),
                ));
            }
        }
        if format != FileFormat::Xlsx && sheet.is_some() {
            return Err(FileError::Invalid(
                Code::UsageSheet,
                diagnostic::requirement("sheet", "xlsx framing", "CSV or TSV framing"),
            ));
        }
        Ok(Self {
            input,
            format,
            sheet,
            columns,
            into,
            output,
            details: false,
            recovery: Recovery::Default,
        })
    }

    pub(crate) fn recovery(mut self, recovery: Recovery) -> Self {
        self.recovery = recovery;
        self
    }

    /// Add status, probability, error, detail and source columns after each answer.
    ///
    /// By default each question writes one answer column.
    #[must_use]
    pub(crate) fn details(mut self, details: bool) -> Self {
        self.details = details;
        self
    }
}

#[cfg(feature = "command")]
fn local(error: impl std::fmt::Display) -> FileError {
    FileError::Local(error.to_string())
}

#[cfg(feature = "command")]
fn headers(headers: &[String], selected: &[String]) -> Result<(), FileError> {
    let mut unique = std::collections::BTreeSet::new();
    if headers.is_empty() || headers.iter().any(|h| h.is_empty() || !unique.insert(h)) {
        return Err(FileError::Invalid(
            Code::UsageTable,
            diagnostic::requirement(
                "headers",
                "nonempty, unique column headers",
                "empty or repeated column headers",
            ),
        ));
    }
    for name in selected {
        if !unique.contains(name) {
            return Err(FileError::Invalid(
                Code::UsageColumn,
                diagnostic::unknown(
                    "column",
                    name,
                    &headers.iter().map(String::as_str).collect::<Vec<_>>(),
                ),
            ));
        }
    }
    Ok(())
}

/// Why a whole input could not be read.
#[derive(Debug)]
pub(crate) enum ReadFailure {
    /// The file could not be opened or read.
    Io(std::io::Error),
    /// The input holds more bytes than its limit.
    TooLarge,
}

/// Read a whole input of at most `limit` bytes, reading one byte past the limit
/// at most, so an input of any size costs no more than the limit to refuse.
pub(crate) fn read_limited(
    reader: impl std::io::Read,
    limit: usize,
) -> Result<Vec<u8>, ReadFailure> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    reader
        .take(limit.saturating_add(1) as u64)
        .read_to_end(&mut bytes)
        .map_err(ReadFailure::Io)?;
    if bytes.len() > limit {
        return Err(ReadFailure::TooLarge);
    }
    Ok(bytes)
}

/// Read the whole file at `path`, of at most `limit` bytes.
pub(crate) fn read_file(path: &std::path::Path, limit: usize) -> Result<Vec<u8>, ReadFailure> {
    std::fs::File::open(path)
        .map_err(ReadFailure::Io)
        .and_then(|file| read_limited(file, limit))
}
