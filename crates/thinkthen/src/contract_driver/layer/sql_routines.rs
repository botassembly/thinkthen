//! Operator-managed SQL routine loading, mandatory lockfile verification, and per-call limits.
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::num::NonZeroUsize;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::SqlCell;
use crate::core::diagnostic;
use crate::core::questions::TOOLBOX_LIMIT;
use crate::core::routine::validate_routine_id;
use crate::{Code, Distinct, Engine, Error, Routine};

/// Process environment variable naming the operator-managed SQL routines directory.
const SQL_ROUTINES_VARIABLE: &str = "THINKTHEN_SQL_ROUTINES";

/// Process environment variable capping requests per individual SQL statement invocation.
const SQL_MAX_REQUESTS_VARIABLE: &str = "THINKTHEN_SQL_MAX_REQUESTS";

/// Mandatory lockfile inside the operator-managed SQL routines directory.
const LOCKFILE_NAME: &str = "thinkthen.lock.json";

/// Read and validate the optional per-SQL-call request limit from `THINKTHEN_SQL_MAX_REQUESTS`.
///
/// # Errors
/// Returns `usage.settings` if the variable is set to anything other than an unsigned integer.
pub fn sql_request_limit(variable: &impl Fn(&str) -> Option<String>) -> Result<Option<u64>, Error> {
    let Some(raw) = variable(SQL_MAX_REQUESTS_VARIABLE) else {
        return Ok(None);
    };
    raw.parse::<u64>().map(Some).map_err(|_| {
        Error::from_contract(
            Code::UsageSettings,
            diagnostic::requirement(
                SQL_MAX_REQUESTS_VARIABLE,
                "an unsigned integer",
                "an invalid per-call request allowance (contents redacted)",
            ),
        )
    })
}

/// Derive a per-statement engine with a fresh request counter initialized to `limit`.
#[must_use]
pub fn sql_call_engine(engine: &Engine, limit: Option<u64>) -> Engine {
    engine.with_fresh_request_limit(limit)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SqlLockFile {
    schema_version: u32,
    #[serde(default)]
    pack: Option<String>,
    routines: BTreeMap<String, SqlLockEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SqlLockEntry {
    path: String,
    sha256: String,
}

fn not_allowed(message: impl Into<String>) -> Error {
    Error::from_contract(Code::UsageNotAllowed, message)
}

fn settings_error(message: impl Into<String>) -> Error {
    Error::from_contract(Code::UsageSettings, message)
}

/// Load and strictly admit one Tier 1 routine from the operator-only SQL routines directory.
///
/// Enforces:
/// - Operator-only directory (`explicit_dir` from PostgreSQL superuser GUC `thinkthen.routines_dir`,
///   or process environment `THINKTHEN_SQL_ROUTINES`), requiring an absolute path.
/// - Directory and file ownership (root or current process effective UID) and non-world-writable
///   permissions on Unix.
/// - Mandatory `thinkthen.lock.json` listing canonical `<pack>:<path>` routine IDs and SHA-256 digests.
/// - Read-once `O_NOFOLLOW` open (Unix) / reparse-point check (Windows), canonical containment inside
///   the operator root, `TOOLBOX_LIMIT` byte bound, and in-memory SHA-256 verification before Tier 1
///   [`Routine::from_json`] admission.
///
/// # Errors
/// Returns `usage.name` for an invalid or unlisted routine ID, `usage.settings` for a relative
/// directory path or malformed lockfile, `usage.not-allowed` for an unconfigured/insecure directory,
/// missing lockfile, symlink escape, or tampered digest, and `usage.question` for Tier 1 admission errors.
pub fn sql_load_routine(
    explicit_dir: Option<&str>,
    routine_id: &str,
    current_uid: Option<u32>,
    variable: &impl Fn(&str) -> Option<String>,
) -> Result<Arc<Routine>, Error> {
    let canonical_id = validate_routine_id(routine_id)?;
    let (source_name, raw_dir) = match explicit_dir {
        Some("") => {
            return Err(not_allowed(
                "routines are disabled because thinkthen.routines_dir is empty",
            ));
        }
        Some(dir) => ("thinkthen.routines_dir", dir.to_owned()),
        None => match variable(SQL_ROUTINES_VARIABLE) {
            Some(dir) if !dir.is_empty() => (SQL_ROUTINES_VARIABLE, dir),
            _ => {
                return Err(not_allowed(
                    "no operator routines directory is configured; set THINKTHEN_SQL_ROUTINES or thinkthen.routines_dir",
                ));
            }
        },
    };
    if !Path::new(&raw_dir).is_absolute() {
        return Err(settings_error(diagnostic::requirement(
            source_name,
            "an absolute path to an operator routines directory",
            "a relative path",
        )));
    }
    let raw_meta = fs::symlink_metadata(&raw_dir).map_err(|_| {
        not_allowed(format!(
            "operator routines directory configured by {source_name} could not be opened"
        ))
    })?;
    if is_symlink_or_reparse(&raw_meta) || !raw_meta.file_type().is_dir() {
        return Err(not_allowed(format!(
            "operator routines directory configured by {source_name} must be a real directory, not a symlink"
        )));
    }
    let root = fs::canonicalize(&raw_dir).map_err(|_| {
        not_allowed(format!(
            "operator routines directory configured by {source_name} could not be opened"
        ))
    })?;
    verify_directory_security(&root, source_name, current_uid)?;

    let lock_path = root.join(LOCKFILE_NAME);
    let lock_bytes = read_verified_file(
        &root,
        &lock_path,
        "mandatory thinkthen.lock.json",
        current_uid,
    )?;
    let lock_text = std::str::from_utf8(&lock_bytes)
        .map_err(|_| settings_error("thinkthen.lock.json is not valid UTF-8"))?;
    let lock: SqlLockFile = serde_json::from_str(lock_text).map_err(|error| {
        settings_error(diagnostic::context(
            "thinkthen.lock.json",
            &error.to_string(),
        ))
    })?;
    if lock.schema_version != 1 {
        return Err(settings_error(diagnostic::requirement(
            "thinkthen.lock.json.schema_version",
            "1",
            &lock.schema_version.to_string(),
        )));
    }
    let entry = if let Some(pack) = lock.pack.as_deref() {
        if !is_valid_pack_alias(pack) {
            return Err(settings_error(diagnostic::requirement(
                "thinkthen.lock.json.pack",
                "a lowercase pack alias",
                "an invalid pack alias (contents redacted)",
            )));
        }
        if canonical_id.pack() == pack {
            lock.routines.get(canonical_id.path())
        } else {
            None
        }
    } else {
        lock.routines.get(canonical_id.as_str())
    }
    .ok_or_else(|| {
        Error::from_contract(
            Code::UsageName,
            diagnostic::requirement(
                "id",
                "a routine identifier listed in thinkthen.lock.json",
                &format!("unknown routine `{}`", canonical_id.as_str()),
            ),
        )
    })?;
    let rel_path = validate_relative_path(&entry.path)?;
    let expected_digest = validate_sha256(&entry.sha256)?;
    let target = walk_and_verify_parents(&root, &rel_path, current_uid)?;
    let routine_bytes = read_verified_file(&root, &target, "routine file", current_uid)?;
    let actual_digest = format!("sha256:{:x}", Sha256::digest(&routine_bytes));
    if actual_digest != expected_digest {
        return Err(not_allowed(format!(
            "routine `{}` failed lockfile SHA-256 verification",
            canonical_id.as_str()
        )));
    }
    let routine_json = std::str::from_utf8(&routine_bytes).map_err(|_| {
        Error::from_contract(Code::UsageQuestion, "routine file is not valid UTF-8")
    })?;
    Ok(Arc::new(Routine::from_json(
        canonical_id.as_str(),
        routine_json,
    )?))
}

/// Encode the bind-time SQL schema description of an admitted routine as JSON.
///
/// # Errors
/// Returns `internal.bug` only if serialization fails.
pub fn sql_routine_describe_json(routine: &Routine) -> Result<String, Error> {
    let mut map = serde_json::Map::new();
    map.insert(
        "id".to_owned(),
        serde_json::Value::String(routine.id().to_owned()),
    );
    map.insert(
        "routine_hash".to_owned(),
        serde_json::Value::String(routine.hash().to_owned()),
    );
    map.insert(
        "answer_type".to_owned(),
        serde_json::to_value(routine.answer_type()).map_err(|_| super::internal_error())?,
    );
    map.insert(
        "row_cardinality".to_owned(),
        serde_json::to_value(routine.row_cardinality()).map_err(|_| super::internal_error())?,
    );
    map.insert(
        "scalar_text".to_owned(),
        serde_json::Value::Bool(routine.input().scalar_text_field().is_some()),
    );
    if let Some(steps) = routine.step_functions() {
        map.insert(
            "step_functions".to_owned(),
            serde_json::to_value(steps).map_err(|_| super::internal_error())?,
        );
    }
    Ok(serde_json::Value::Object(map).to_string())
}

/// SQL `distinct_mode` override for `thinkthen_run` / `thinkthen.run`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlDistinct {
    /// Defer to the routine's own `distinct` declaration.
    Default,
    /// Explicitly disable deduplication even when the routine declares `"distinct": true`.
    Disabled,
    /// Explicitly enable exact or bounded-window deduplication.
    Enabled(Distinct),
}

/// Return a copy of an admitted routine with its default `distinct` declaration cleared.
#[must_use]
pub fn sql_routine_without_distinct(routine: &Routine) -> Arc<Routine> {
    Arc::new(routine.without_distinct())
}

/// Parse an optional SQL `distinct` argument for `thinkthen_run` / `thinkthen.run`.
///
/// # Errors
/// Returns `usage.argument` for an unrecognized distinct value or negative window size.
pub fn sql_routine_distinct(value: &SqlCell) -> Result<SqlDistinct, Error> {
    match value {
        SqlCell::Null => Ok(SqlDistinct::Default),
        SqlCell::Boolean(false) | SqlCell::Integer(0) => Ok(SqlDistinct::Disabled),
        SqlCell::Boolean(true) => Ok(SqlDistinct::Enabled(Distinct::window())),
        SqlCell::Text(text) => match text.as_str() {
            "window" | "true" => Ok(SqlDistinct::Enabled(Distinct::window())),
            "exact" => Ok(SqlDistinct::Enabled(Distinct::Exact)),
            "false" | "0" => Ok(SqlDistinct::Disabled),
            _ => text
                .parse::<usize>()
                .ok()
                .and_then(NonZeroUsize::new)
                .map(|size| SqlDistinct::Enabled(Distinct::Window(size)))
                .ok_or_else(|| {
                    Error::from_contract(
                        Code::UsageArgument,
                        "distinct must be true, false, 'window', 'exact', or a positive integer",
                    )
                }),
        },
        SqlCell::Integer(n) => usize::try_from(*n)
            .ok()
            .and_then(NonZeroUsize::new)
            .map(|size| SqlDistinct::Enabled(Distinct::Window(size)))
            .ok_or_else(|| {
                Error::from_contract(
                    Code::UsageArgument,
                    "distinct must be a positive integer window size, or 0 to disable",
                )
            }),
        _ => Err(Error::from_contract(
            Code::UsageArgument,
            "distinct must be a boolean, 'window', 'exact', or a positive integer",
        )),
    }
}

/// Parse an optional SQL `max_asks_per_record` argument (`0` means unset).
///
/// # Errors
/// Returns `usage.argument` if negative or out of range.
pub fn sql_routine_max_asks(value: i64) -> Result<Option<NonZeroUsize>, Error> {
    if value == 0 {
        return Ok(None);
    }
    usize::try_from(value)
        .ok()
        .and_then(NonZeroUsize::new)
        .map(Some)
        .ok_or_else(|| {
            Error::from_contract(
                Code::UsageArgument,
                "max_asks_per_record must be a positive integer",
            )
        })
}

fn validate_relative_path(raw: &str) -> Result<PathBuf, Error> {
    if raw.is_empty() || raw.contains(['\\', '\0']) {
        return Err(settings_error(
            "thinkthen.lock.json contains an invalid routine path",
        ));
    }
    let path = Path::new(raw);
    let mut normalized = PathBuf::new();
    let mut count = 0_usize;
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                normalized.push(part);
                count += 1;
            }
            _ => {
                return Err(not_allowed(
                    "thinkthen.lock.json routine path must stay relative inside the routines directory",
                ));
            }
        }
    }
    if count == 0 {
        return Err(settings_error(
            "thinkthen.lock.json contains an empty routine path",
        ));
    }
    Ok(normalized)
}

fn validate_sha256(raw: &str) -> Result<String, Error> {
    let hex = raw.strip_prefix("sha256:").unwrap_or(raw);
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(settings_error(
            "thinkthen.lock.json sha256 must be 64 hexadecimal characters",
        ));
    }
    Ok(format!("sha256:{}", hex.to_ascii_lowercase()))
}

fn is_valid_pack_alias(alias: &str) -> bool {
    let bytes = alias.as_bytes();
    let Some((&first, rest)) = bytes.split_first() else {
        return false;
    };
    bytes.len() <= 63
        && (first.is_ascii_lowercase() || first.is_ascii_digit())
        && rest
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn walk_and_verify_parents(
    root: &Path,
    relative: &Path,
    current_uid: Option<u32>,
) -> Result<PathBuf, Error> {
    let mut current = root.to_path_buf();
    let components: Vec<_> = relative.components().collect();
    let Some((last, parents)) = components.split_last() else {
        return Err(settings_error("empty routine path"));
    };
    for component in parents {
        current.push(component);
        let meta = fs::symlink_metadata(&current)
            .map_err(|_| not_allowed("routine directory component is missing or unreadable"))?;
        if is_symlink_or_reparse(&meta) || !meta.file_type().is_dir() {
            return Err(not_allowed(
                "routine path must not traverse symlinks or non-directories",
            ));
        }
        verify_metadata_security(&meta, "routine subdirectory", current_uid)?;
    }
    current.push(last);
    Ok(current)
}

fn verify_directory_security(
    path: &Path,
    label: &str,
    current_uid: Option<u32>,
) -> Result<(), Error> {
    let meta =
        fs::metadata(path).map_err(|_| not_allowed(format!("{label} could not be inspected")))?;
    if !meta.is_dir() {
        return Err(not_allowed(format!("{label} must be a directory")));
    }
    verify_metadata_security(&meta, label, current_uid)
}

#[cfg(unix)]
fn verify_metadata_security(
    meta: &fs::Metadata,
    label: &str,
    current_uid: Option<u32>,
) -> Result<(), Error> {
    use std::os::unix::fs::MetadataExt;
    if meta.mode() & 0o002 != 0 {
        return Err(not_allowed(format!("{label} must not be world-writable")));
    }
    let owner = meta.uid();
    if owner != 0 && current_uid.is_some_and(|current| owner != current) {
        return Err(not_allowed(format!(
            "{label} must be owned by root or the database server user"
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn verify_metadata_security(
    _meta: &fs::Metadata,
    _label: &str,
    _current_uid: Option<u32>,
) -> Result<(), Error> {
    Ok(())
}

#[cfg(unix)]
const fn o_nofollow() -> i32 {
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly",
    ))]
    {
        0x0100
    }
    #[cfg(all(
        any(target_os = "linux", target_os = "android"),
        any(
            target_arch = "aarch64",
            target_arch = "arm",
            target_arch = "m68k",
            target_arch = "powerpc",
            target_arch = "powerpc64",
        )
    ))]
    {
        0o100_000
    }
    #[cfg(all(
        any(target_os = "linux", target_os = "android"),
        not(any(
            target_arch = "aarch64",
            target_arch = "arm",
            target_arch = "m68k",
            target_arch = "powerpc",
            target_arch = "powerpc64",
        ))
    ))]
    {
        0o400_000
    }
}

#[cfg(unix)]
fn open_nofollow(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(o_nofollow())
        .open(path)
}

#[cfg(windows)]
fn open_nofollow(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

fn read_verified_file(
    root: &Path,
    path: &Path,
    label: &str,
    current_uid: Option<u32>,
) -> Result<Vec<u8>, Error> {
    let file = open_nofollow(path)
        .map_err(|_| not_allowed(format!("{label} is missing, a symlink, or unreadable")))?;
    let fmeta = file
        .metadata()
        .map_err(|_| not_allowed(format!("{label} metadata could not be read")))?;
    if is_symlink_or_reparse(&fmeta) || !fmeta.is_file() {
        return Err(not_allowed(format!("{label} must be a regular file")));
    }
    verify_metadata_security(&fmeta, label, current_uid)?;

    let canonical = fs::canonicalize(path)
        .map_err(|_| not_allowed(format!("{label} could not be resolved")))?;
    if !canonical.starts_with(root) {
        return Err(not_allowed(format!(
            "{label} escapes the operator routines directory"
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let lmeta = fs::symlink_metadata(&canonical)
            .map_err(|_| not_allowed(format!("{label} could not be verified")))?;
        if fmeta.dev() != lmeta.dev() || fmeta.ino() != lmeta.ino() {
            return Err(not_allowed(format!("{label} changed during verification")));
        }
    }

    let limit = TOOLBOX_LIMIT as u64;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| not_allowed(format!("{label} could not be read")))?;
    if bytes.len() > TOOLBOX_LIMIT {
        return Err(not_allowed(format!(
            "{label} exceeds the {} byte size limit",
            TOOLBOX_LIMIT
        )));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_ROUTINE: &str = r#"{
        "schema_version": 1,
        "name": "dq/phi-leak",
        "description": "Detect identifying patient data in text.",
        "tags": ["dq"],
        "input": {"text_field": "/text", "required_fields": ["/text"], "optional_fields": []},
        "step": {
            "question": {
                "function": "decide",
                "question": "Contains personal data?",
                "field": "/text"
            }
        }
    }"#;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> std::io::Result<Self> {
            let dir = std::env::temp_dir().join(format!(
                "thinkthen-sql-routines-{}-{tag}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir)?;
            Ok(Self(dir))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn loads_t4b_single_pack_lockfile_and_rejects_mismatched_pack()
    -> Result<(), Box<dyn std::error::Error>> {
        let scratch = TempDir::new("single-pack")?;
        let routine_path = scratch.0.join("dq").join("phi-leak.json");
        if let Some(parent) = routine_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&routine_path, SAMPLE_ROUTINE)?;
        let digest = format!("sha256:{:x}", Sha256::digest(SAMPLE_ROUTINE.as_bytes()));
        let lock = serde_json::json!({
            "schema_version": 1,
            "pack": "std",
            "routines": {
                "dq/phi-leak": {
                    "path": "dq/phi-leak.json",
                    "sha256": digest,
                }
            }
        });
        fs::write(scratch.0.join(LOCKFILE_NAME), lock.to_string())?;
        let root_str = scratch.0.to_string_lossy().into_owned();
        let no_env = |_: &str| None;

        let loaded = sql_load_routine(Some(&root_str), "std:dq/phi-leak", None, &no_env)?;
        assert_eq!(loaded.id(), "std:dq/phi-leak");

        let mismatched = sql_load_routine(Some(&root_str), "other:dq/phi-leak", None, &no_env);
        let Err(err) = mismatched else {
            return Err("expected mismatched pack alias to fail".into());
        };
        assert_eq!(err.code(), Code::UsageName);

        let bad_pack = serde_json::json!({
            "schema_version": 1,
            "pack": "../escape",
            "routines": {}
        });
        fs::write(scratch.0.join(LOCKFILE_NAME), bad_pack.to_string())?;
        let invalid = sql_load_routine(Some(&root_str), "std:dq/phi-leak", None, &no_env);
        let Err(err) = invalid else {
            return Err("expected invalid pack alias in lockfile to fail".into());
        };
        assert_eq!(err.code(), Code::UsageSettings);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn rejects_leaf_symlink_for_operator_root_dir() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::symlink;
        let scratch = TempDir::new("leaf-symlink")?;
        let real_dir = scratch.0.join("real");
        let link_dir = scratch.0.join("link");
        fs::create_dir_all(&real_dir)?;
        symlink(&real_dir, &link_dir)?;
        let link_str = link_dir.to_string_lossy().into_owned();
        let no_env = |_: &str| None;

        let result = sql_load_routine(Some(&link_str), "std:dq/phi-leak", None, &no_env);
        let Err(err) = result else {
            return Err("expected leaf symlink operator directory to be refused".into());
        };
        assert_eq!(err.code(), Code::UsageNotAllowed);
        Ok(())
    }

    #[test]
    fn sql_routine_distinct_maps_default_disable_and_window_modes()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(sql_routine_distinct(&SqlCell::Null)?, SqlDistinct::Default);
        assert_eq!(
            sql_routine_distinct(&SqlCell::Boolean(true))?,
            SqlDistinct::Enabled(Distinct::window())
        );
        assert_eq!(
            sql_routine_distinct(&SqlCell::Boolean(false))?,
            SqlDistinct::Disabled
        );
        assert_eq!(
            sql_routine_distinct(&SqlCell::Integer(0))?,
            SqlDistinct::Disabled
        );
        assert_eq!(
            sql_routine_distinct(&SqlCell::Integer(2))?,
            SqlDistinct::Enabled(Distinct::Window(NonZeroUsize::new(2).ok_or("nonzero")?))
        );
        assert_eq!(
            sql_routine_distinct(&SqlCell::Text("window".to_owned()))?,
            SqlDistinct::Enabled(Distinct::window())
        );
        assert_eq!(
            sql_routine_distinct(&SqlCell::Text("true".to_owned()))?,
            SqlDistinct::Enabled(Distinct::window())
        );
        assert_eq!(
            sql_routine_distinct(&SqlCell::Text("exact".to_owned()))?,
            SqlDistinct::Enabled(Distinct::Exact)
        );
        assert_eq!(
            sql_routine_distinct(&SqlCell::Text("false".to_owned()))?,
            SqlDistinct::Disabled
        );
        assert_eq!(
            sql_routine_distinct(&SqlCell::Text("0".to_owned()))?,
            SqlDistinct::Disabled
        );
        assert_eq!(
            sql_routine_distinct(&SqlCell::Text("5".to_owned()))?,
            SqlDistinct::Enabled(Distinct::Window(NonZeroUsize::new(5).ok_or("nonzero")?))
        );
        for bad in [
            SqlCell::Integer(-1),
            SqlCell::Text("bogus".to_owned()),
            SqlCell::Real(1.5),
        ] {
            let Err(err) = sql_routine_distinct(&bad) else {
                return Err(format!("expected {bad:?} to be rejected").into());
            };
            assert_eq!(err.code(), Code::UsageArgument);
        }

        let with_distinct = SAMPLE_ROUTINE.replace(
            "\"tags\": [\"dq\"],",
            "\"tags\": [\"dq\"], \"distinct\": true,",
        );
        let routine = Routine::from_json("std:dq/phi-leak", &with_distinct)?;
        assert_eq!(
            routine.validate_run_controls(None, None)?.0,
            Some(Distinct::window())
        );
        let disabled = sql_routine_without_distinct(&routine);
        assert_eq!(disabled.id(), routine.id());
        assert_eq!(disabled.hash(), routine.hash());
        assert_eq!(disabled.validate_run_controls(None, None)?.0, None);
        Ok(())
    }
}
