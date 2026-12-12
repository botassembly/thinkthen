//! Stage an output next to its destination, then publish it: as a new file
//! that replaces nothing, or as a whole-file replacement made in one step.
use super::TemporaryPaths;
use crate::{Cancel, Code, Error};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

#[derive(Debug)]
pub(crate) struct NewOutput {
    file: NamedTempFile,
    path: PathBuf,
    _paths: TemporaryPaths,
}

impl NewOutput {
    pub(crate) fn open(path: PathBuf) -> Result<Self, Error> {
        if path == Path::new("-") {
            return Err(Error::from_contract(
                Code::UsageOutput,
                "supply a named output file",
            ));
        }
        if path
            .try_exists()
            .map_err(|error| file_error(&path, &error))?
        {
            return Err(Error::from_contract(
                Code::UsageOutput,
                "output already exists; choose a new file",
            ));
        }
        let (file, paths) = stage(&path)?;
        Ok(Self {
            file,
            path,
            _paths: paths,
        })
    }

    pub(crate) fn file(&mut self) -> &mut File {
        self.file.as_file_mut()
    }

    pub(crate) fn publish(mut self, cancel: &Cancel) -> Result<(), Error> {
        self.file
            .flush()
            .and_then(|()| self.file.as_file().sync_all())
            .map_err(|error| file_error(&self.path, &error))?;
        if cancel.is_cancelled() {
            return Err(crate::retry::cancelled());
        }
        let path = self.path;
        self.file
            .persist_noclobber(&path)
            .map_err(|error| file_error(&path, &error.error))?;
        Ok(())
    }
}

/// Replace the file at `path` with `bytes` in one step, so a reader sees either
/// the old file or the new one, never part of it.
pub(crate) fn replace(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    Staged::write(path, bytes)?.publish().map(drop)
}

/// A whole replacement for one file, written beside it and removed unless it
/// is published.
#[derive(Debug)]
pub(crate) struct Staged {
    file: NamedTempFile,
    path: PathBuf,
    _paths: TemporaryPaths,
}

impl Staged {
    pub(crate) fn write(path: &Path, bytes: &[u8]) -> Result<Self, Error> {
        let (mut file, paths) = stage(path)?;
        file.write_all(bytes)
            .and_then(|()| file.as_file().sync_all())
            .map_err(|error| file_error(path, &error))?;
        Ok(Self {
            file,
            path: path.to_owned(),
            _paths: paths,
        })
    }

    /// Replace the file in one step, and return its path.
    pub(crate) fn publish(self) -> Result<PathBuf, Error> {
        self.file
            .persist(&self.path)
            .map_err(|error| file_error(&self.path, &error.error))?;
        Ok(self.path)
    }
}

/// A temporary file beside `path`, removed if the process is stopped first.
fn stage(path: &Path) -> Result<(NamedTempFile, TemporaryPaths), Error> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut paths = TemporaryPaths::default();
    let file = paths
        .temporary(Some(parent))
        .map_err(|error| file_error(path, &error))?;
    Ok((file, paths))
}

/// A file that could not be read or written, named with its path.
pub(crate) fn file_error(path: &Path, error: &std::io::Error) -> Error {
    crate::core::local(&format!("{}: {error}", path.display()))
}

#[cfg(feature = "command")]
pub(super) fn io_error(error: std::io::Error) -> Error {
    crate::core::local(&error.to_string())
}
