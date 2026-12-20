//! Zero-Git bounded routine pack installer, user-controlled trust store,
//! lockfile verification, read-once `O_NOFOLLOW` loading, and fail-closed resolution.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zip::ZipArchive;

use crate::core::ask::is_unsafe_display_char;
use crate::core::diagnostic;
use crate::core::routine::{
    validate_display_description, validate_routine_id, validate_routine_name,
};
use crate::files::{ReadFailure, new_output, read_limited};
use crate::{Cancel, Code, Error, Routine, RoutineListResponse, TOOLBOX_LIMIT};

/// Built-in official non-redirecting archive URL for the `std` routine pack.
pub(crate) const OFFICIAL_STD_URL: &str = "https://releases.thinkthen.dev/routines/std-0.3.1.zip";

/// Pinned SHA-256 digest of the official `0.3.1` `std` routine pack archive (`dist/std-0.3.1.zip`).
pub(crate) const OFFICIAL_STD_SHA256: &str =
    "sha256:9ffa5f5f87417e44b00cd3215c15687638a965632672e5373fd0563c30691a51";

/// Embedded deterministic `std` routine pack archive for 100% offline Day 1 installation.
const EMBEDDED_STD_ZIP: &[u8] = include_bytes!("std-0.3.1.zip");

/// Origin string recorded in `trust.json` when installing the embedded `std` archive.
const EMBEDDED_STD_ORIGIN: &str = "embedded:std-0.3.1";

/// Hint appended to remote archive transport errors so offline users know their options.
const OFFLINE_INSTALL_HINT: &str = "to install offline, pass a local zip or folder path, or run `thinkthen routine add std` for the built-in standard pack";

/// Maximum compressed download or local archive size (32 MiB).
pub(crate) const MAX_ARCHIVE_COMPRESSED_BYTES: usize = 32 * 1024 * 1024;

/// Maximum total expanded bytes across all entries in a pack (32 MiB).
pub(crate) const MAX_ARCHIVE_EXPANDED_BYTES: usize = 32 * 1024 * 1024;

/// Maximum number of files permitted in one pack.
pub(crate) const MAX_ARCHIVE_FILES: usize = 500;

/// Maximum total ZIP entries (including directories) permitted in one archive.
const MAX_ARCHIVE_ENTRIES: usize = 2_000;

/// Maximum folder nesting depth walked inside a local pack directory.
const MAX_DIR_DEPTH: usize = 16;

/// Optional pack manifest file at pack root.
pub(crate) const PACK_MANIFEST_FILE: &str = "thinkthen-pack.json";

/// Per-pack deterministic routine digest lockfile.
pub(crate) const LOCKFILE_NAME: &str = "thinkthen.lock.json";

/// User-owned trust store inside `$XDG_CONFIG_HOME/thinkthen/`.
const TRUST_FILE_NAME: &str = "trust.json";

/// Advisory lock file serializing updates to `trust.json`.
const TRUST_LOCK_NAME: &str = "trust.lock";

/// Project-scoped requested pack list (zero-trust: refs & revisions only).
const PROJECT_PACKS_REL: &str = ".thinkthen/packs.json";

/// Optional pack manifest metadata (`thinkthen-pack.json`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PackManifest {
    pub(crate) schema_version: u32,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) description: Option<String>,
}

/// One locked routine entry inside `thinkthen.lock.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LockedRoutine {
    pub(crate) path: String,
    pub(crate) sha256: String,
}

/// Deterministic lockfile mapping routine names to relative file paths and SHA-256 digests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Lockfile {
    pub(crate) schema_version: u32,
    pub(crate) pack: String,
    pub(crate) routines: BTreeMap<String, LockedRoutine>,
}

/// One user-approved pack record in `~/.config/thinkthen/trust.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TrustedPack {
    pub(crate) origin: String,
    pub(crate) archive_sha256: String,
    pub(crate) lockfile_sha256: String,
    pub(crate) cache_dir: String,
}

/// User-controlled trust store (`~/.config/thinkthen/trust.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TrustStore {
    pub(crate) schema_version: u32,
    #[serde(default)]
    pub(crate) packs: BTreeMap<String, TrustedPack>,
}

/// One requested pack entry in project `.thinkthen/packs.json` (zero-trust: never backends or approvals).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProjectPackRef {
    #[serde(rename = "ref", default)]
    pub(crate) reference: Option<String>,
    #[serde(default)]
    pub(crate) revision: Option<String>,
    #[serde(default)]
    pub(crate) sha256: Option<String>,
}

/// Project-scoped pack declaration (`.thinkthen/packs.json`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProjectPacks {
    pub(crate) schema_version: u32,
    #[serde(default)]
    pub(crate) packs: BTreeMap<String, ProjectPackRef>,
}

/// One candidate reported in a fail-closed ambiguity error.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AmbiguousCandidate {
    pub(crate) kind: &'static str,
    pub(crate) id: String,
    pub(crate) source: String,
}

/// Fail-closed ambiguity payload carrying both human message and structured JSON.
#[derive(Debug, Clone)]
pub(crate) struct Ambiguity {
    pub(crate) query: String,
    pub(crate) candidates: Vec<AmbiguousCandidate>,
}

impl Ambiguity {
    /// Human-readable diagnostic naming all candidates and actionable next step.
    pub(crate) fn human_message(&self) -> String {
        let listed = self
            .candidates
            .iter()
            .map(|c| format!("{}: {}", c.kind, c.id))
            .collect::<Vec<_>>()
            .join(", ");
        let example = self
            .candidates
            .first()
            .map_or("std:dq/phi-leak", |c| c.id.as_str());
        format!(
            "ambiguous routine `{}` matches multiple sources ({listed}); pass an explicit id or path such as `{example}`",
            crate::escape_diagnostic(&self.query)
        )
    }

    /// Structured JSON error line naming every candidate.
    pub(crate) fn json_line(&self) -> String {
        #[derive(Serialize)]
        struct Payload<'a> {
            code: &'static str,
            error: &'static str,
            query: &'a str,
            candidates: &'a [AmbiguousCandidate],
        }
        serde_json::to_string(&Payload {
            code: Code::UsageName.as_str(),
            error: "ambiguous_routine",
            query: &self.query,
            candidates: &self.candidates,
        })
        .unwrap_or_default()
    }
}

/// One admitted Tier 1 routine paired with its verified raw JSON text (read once).
#[derive(Debug)]
pub(crate) struct ResolvedRoutine {
    pub(crate) routine: Arc<Routine>,
    pub(crate) raw_json: String,
}

/// Outcome of resolving a CLI target as a Tier 1 routine.
#[derive(Debug)]
pub(crate) enum Resolution {
    /// Resolved unambiguously to one admitted Tier 1 routine.
    Routine(ResolvedRoutine),
    /// Multiple trusted sources matched; caller must fail closed with zero requests.
    Ambiguous(Ambiguity),
    /// Target is not a routine reference (fall back to `0.3.0` toolbox lookup for `run`).
    NotRoutine,
}

/// Receipt emitted by `thinkthen routine add`.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct InstallReceipt {
    pub(crate) alias: String,
    pub(crate) origin: String,
    pub(crate) archive_sha256: String,
    pub(crate) lockfile_sha256: String,
    pub(crate) routines: Vec<String>,
}

/// Receipt emitted by `thinkthen routine lock`.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct LockReceipt {
    pub(crate) path: String,
    pub(crate) pack: String,
    pub(crate) lockfile_sha256: String,
    pub(crate) routines: BTreeMap<String, LockedRoutine>,
}

/// One verified routine reported by `thinkthen routine verify`.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct VerifiedRoutine {
    pub(crate) id: String,
    pub(crate) routine_hash: String,
    pub(crate) answer_type: crate::RoutineAnswerType,
    pub(crate) disclosed_fields: Vec<String>,
}

/// Receipt emitted by `thinkthen routine verify`.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct VerifyReceipt {
    pub(crate) target: String,
    pub(crate) verified: usize,
    pub(crate) routines: Vec<VerifiedRoutine>,
}

/// Receipt emitted by `thinkthen routine init`.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct InitReceipt {
    pub(crate) id: String,
    pub(crate) path: String,
    pub(crate) routine_hash: String,
}

/// Compute lowercase `sha256:<hex>` matching `Routine::hash()`.
pub(crate) fn sha256_digest(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

/// Validate and normalize a user-supplied SHA-256 digest (`sha256:<64-hex>` or `<64-hex>`).
pub(crate) fn normalize_sha256(raw: &str) -> Result<String, Error> {
    let hex = raw.trim().strip_prefix("sha256:").unwrap_or(raw.trim());
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::from_contract(
            Code::UsageOption,
            diagnostic::requirement(
                "sha256",
                "a 64-character hex SHA-256 digest (with or without sha256: prefix)",
                "an invalid digest",
            ),
        ));
    }
    Ok(format!("sha256:{}", hex.to_ascii_lowercase()))
}

/// Validate a pack alias segment (`^[a-z0-9][a-z0-9_-]{0,62}$`, single segment).
pub(crate) fn validate_pack_alias(alias: &str) -> Result<(), Error> {
    if alias.contains('/') || validate_routine_name(alias).is_err() {
        return Err(Error::from_contract(
            Code::UsageName,
            diagnostic::requirement(
                "alias",
                "a lowercase pack alias segment (^[a-z0-9][a-z0-9_-]{0,62}$)",
                "an invalid pack alias (contents redacted)",
            ),
        ));
    }
    Ok(())
}

/// Detect Windows drive prefixes (`C:\...`, `C:/...`, `C:...`) before parsing colons.
pub(crate) fn is_windows_drive_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    matches!(
        (bytes.first(), bytes.get(1)),
        (Some(&first), Some(&b':'))
            if first.is_ascii_alphabetic()
                && (first.is_ascii_uppercase()
                    || bytes.get(2).is_some_and(|&b| matches!(b, b'\\' | b'/')))
    )
}

fn looks_like_url(source: &str) -> bool {
    source.contains("://") || source.starts_with("ext::") || source.starts_with("git@")
}

// --- Read-once O_NOFOLLOW / Windows reparse-point file reading ---

#[cfg(unix)]
const O_NOFOLLOW: i32 = {
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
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
        // Octal 0100000 = 0x8000 on Linux ARM/ARM64/m68k/PowerPC (0x10000 is O_DIRECT).
        0o100_000
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
        all(
            any(target_os = "linux", target_os = "android"),
            any(
                target_arch = "aarch64",
                target_arch = "arm",
                target_arch = "m68k",
                target_arch = "powerpc",
                target_arch = "powerpc64",
            )
        ),
    )))]
    {
        // Octal 0400000 = 0x20000 on x86_64, x86, riscv, s390x, mips, sparc, loongarch.
        0o400_000
    }
};

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

/// Open a regular file ONCE without following a leaf symlink or Windows reparse point.
fn open_regular_nofollow(path: &Path) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path is a symlink, reparse point, or non-regular file",
        ));
    }
    Ok(file)
}

/// Validate a relative POSIX path inside a pack root (no leading `/`, `\`, `\0`, `.`, or `..`).
fn validate_relative_pack_path(relative: &str) -> Result<Vec<&str>, Error> {
    if relative.is_empty()
        || relative.starts_with('/')
        || relative.contains(['\\', '\0'])
        || is_windows_drive_path(relative)
    {
        return Err(Error::from_contract(
            Code::LocalToolbox,
            "pack entry path is outside the pack root",
        ));
    }
    let mut parts = Vec::new();
    for part in relative.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(Error::from_contract(
                Code::LocalToolbox,
                "pack entry path contains unsafe traversal segments",
            ));
        }
        parts.push(part);
    }
    Ok(parts)
}

/// Read a file inside `root` ONCE with `O_NOFOLLOW` / Windows reparse checks, verifying
/// every intermediate component is a real directory and the canonical target stays inside `root`.
pub(crate) fn read_contained_nofollow(
    root: &Path,
    relative: &str,
    limit: usize,
) -> Result<Vec<u8>, Error> {
    let parts = validate_relative_pack_path(relative)?;
    let canon_root = fs::canonicalize(root).map_err(|error| {
        Error::from_contract(
            Code::LocalToolbox,
            format!("pack directory could not be resolved: {error}"),
        )
    })?;
    let Some((leaf, dirs)) = parts.split_last() else {
        return Err(Error::from_contract(
            Code::LocalToolbox,
            "empty relative pack path",
        ));
    };
    let mut current = canon_root.clone();
    for dir in dirs {
        current.push(dir);
        let meta = fs::symlink_metadata(&current).map_err(|error| {
            Error::from_contract(
                Code::LocalToolbox,
                format!("pack directory `{relative}` could not be inspected: {error}"),
            )
        })?;
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            return Err(Error::from_contract(
                Code::LocalToolbox,
                format!("pack directory component for `{relative}` is a symlink or not a folder"),
            ));
        }
    }
    current.push(leaf);
    let file = open_regular_nofollow(&current).map_err(|error| {
        Error::from_contract(
            Code::LocalToolbox,
            format!("pack file `{relative}` refused by read-once open: {error}"),
        )
    })?;
    let canon_target = fs::canonicalize(&current).map_err(|error| {
        Error::from_contract(
            Code::LocalToolbox,
            format!("pack file `{relative}` could not be canonicalized: {error}"),
        )
    })?;
    if !canon_target.starts_with(&canon_root) {
        return Err(Error::from_contract(
            Code::LocalToolbox,
            format!("pack file `{relative}` escapes pack root"),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let fmeta = file.metadata().map_err(|error| {
            Error::from_contract(
                Code::LocalToolbox,
                format!("pack file `{relative}` metadata could not be read: {error}"),
            )
        })?;
        let lmeta = fs::symlink_metadata(&canon_target).map_err(|error| {
            Error::from_contract(
                Code::LocalToolbox,
                format!("pack file `{relative}` could not be verified: {error}"),
            )
        })?;
        if fmeta.dev() != lmeta.dev() || fmeta.ino() != lmeta.ino() {
            return Err(Error::from_contract(
                Code::LocalToolbox,
                format!("pack file `{relative}` changed during verification"),
            ));
        }
    }
    read_limited(file, limit).map_err(|failure| match failure {
        ReadFailure::Io(error) => Error::from_contract(
            Code::LocalToolbox,
            format!("pack file `{relative}` could not be read: {error}"),
        ),
        ReadFailure::TooLarge => Error::from_contract(
            Code::LocalToolbox,
            format!("pack file `{relative}` exceeds the {limit}-byte limit"),
        ),
    })
}

fn packs_data_root() -> Result<PathBuf, Error> {
    crate::config::data_directory()
        .map(|dir| dir.join("packs"))
        .ok_or_else(|| crate::core::local("user data directory could not be determined"))
}

fn trust_file_path() -> Result<PathBuf, Error> {
    crate::config::config_directory()
        .map(|dir| dir.join(TRUST_FILE_NAME))
        .ok_or_else(|| crate::core::local("user configuration directory could not be determined"))
}

fn load_trust_store() -> Result<TrustStore, Error> {
    let Some(dir) = crate::config::config_directory() else {
        return Ok(TrustStore {
            schema_version: 1,
            packs: BTreeMap::new(),
        });
    };
    let path = dir.join(TRUST_FILE_NAME);
    let file = match open_regular_nofollow(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(TrustStore {
                schema_version: 1,
                packs: BTreeMap::new(),
            });
        }
        Err(error) => {
            return Err(Error::from_contract(
                Code::LocalToolbox,
                format!("trust.json could not be opened safely: {error}"),
            ));
        }
    };
    let bytes = read_limited(file, TOOLBOX_LIMIT).map_err(|failure| match failure {
        ReadFailure::Io(error) => Error::from_contract(
            Code::LocalToolbox,
            format!("trust.json could not be read: {error}"),
        ),
        ReadFailure::TooLarge => {
            Error::from_contract(Code::LocalToolbox, "trust.json exceeds the size limit")
        }
    })?;
    let store: TrustStore = serde_json::from_slice(&bytes).map_err(|error| {
        Error::from_contract(
            Code::LocalToolbox,
            format!("trust.json is malformed: {error}"),
        )
    })?;
    if store.schema_version != 1 {
        return Err(Error::from_contract(
            Code::LocalToolbox,
            format!(
                "trust.json has unsupported schema_version {}",
                store.schema_version
            ),
        ));
    }
    for (alias, entry) in &store.packs {
        validate_pack_alias(alias)?;
        validate_pack_alias(&entry.cache_dir)?;
        let _ = normalize_sha256(&entry.archive_sha256)?;
        let _ = normalize_sha256(&entry.lockfile_sha256)?;
    }
    Ok(store)
}

fn lock_trust_store(cancel: &Cancel, on_wait: impl FnOnce()) -> Result<File, Error> {
    let trust_path = trust_file_path()?;
    let parent = trust_path.parent().ok_or_else(|| {
        crate::core::local("user configuration directory could not be determined")
    })?;
    if !parent.exists() {
        fs::create_dir_all(parent).map_err(|error| new_output::file_error(parent, &error))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let lock_path = parent.join(TRUST_LOCK_NAME);
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts
        .open(&lock_path)
        .map_err(|error| new_output::file_error(&lock_path, &error))?;
    let meta = file
        .metadata()
        .map_err(|error| new_output::file_error(&lock_path, &error))?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return Err(Error::from_contract(
            Code::LocalToolbox,
            "trust.lock must be a regular file, not a symlink",
        ));
    }
    let mut notice = Some(on_wait);
    loop {
        match file.try_lock() {
            Ok(()) => {
                cancel.complete(Ok(()))?;
                return Ok(file);
            }
            Err(fs::TryLockError::WouldBlock) => {
                if let Some(notify) = notice.take() {
                    notify();
                }
                if cancel.wait(std::time::Duration::from_millis(100)) {
                    return Err(crate::retry::cancelled());
                }
            }
            Err(fs::TryLockError::Error(error)) => {
                return Err(new_output::file_error(&lock_path, &error));
            }
        }
    }
}

fn save_trust_store(store: &TrustStore) -> Result<(), Error> {
    let path = trust_file_path()?;
    if let Some(parent) = path.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent).map_err(|error| new_output::file_error(parent, &error))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let mut bytes = serde_json::to_vec_pretty(store)
        .map_err(|_| crate::core::local("trust.json could not be serialized"))?;
    bytes.push(b'\n');
    new_output::replace(&path, &bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Strictly validate `.thinkthen/packs.json` if present (zero-trust: refs & revisions only).
pub(crate) fn load_project_packs(cwd: &Path) -> Result<Option<ProjectPacks>, Error> {
    let dot_dir = cwd.join(".thinkthen");
    match fs::symlink_metadata(&dot_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(Error::from_contract(
                    Code::UsageSettings,
                    ".thinkthen must be a real directory, not a symlink",
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(Error::from_contract(
                Code::UsageSettings,
                format!(".thinkthen could not be inspected: {error}"),
            ));
        }
    }
    let path = dot_dir.join("packs.json");
    match fs::symlink_metadata(&path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_file() {
                return Err(Error::from_contract(
                    Code::UsageSettings,
                    ".thinkthen/packs.json must be a regular file, not a symlink",
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(Error::from_contract(
                Code::UsageSettings,
                format!(".thinkthen/packs.json could not be inspected: {error}"),
            ));
        }
    }
    let bytes = read_contained_nofollow(cwd, PROJECT_PACKS_REL, TOOLBOX_LIMIT)
        .map_err(|error| Error::from_contract(Code::UsageSettings, error.to_string()))?;
    let packs: ProjectPacks = serde_json::from_slice(&bytes).map_err(|error| {
        Error::from_contract(
            Code::UsageSettings,
            format!(
                ".thinkthen/packs.json may only list schema_version and requested pack refs/revisions (never backends, credentials, prices, or approvals): {error}"
            ),
        )
    })?;
    if packs.schema_version != 1 {
        return Err(Error::from_contract(
            Code::UsageSettings,
            format!(
                ".thinkthen/packs.json has unsupported schema_version {}",
                packs.schema_version
            ),
        ));
    }
    for (alias, entry) in &packs.packs {
        validate_pack_alias(alias)?;
        if let Some(reference) = &entry.reference {
            if reference.trim().is_empty() || reference.contains('\0') {
                return Err(Error::from_contract(
                    Code::UsageSettings,
                    format!(".thinkthen/packs.json: pack `{alias}` ref must be nonblank"),
                ));
            }
            if looks_like_url(reference) {
                let _ = crate::backend::validate_url(reference)?;
            }
        }
        if let Some(revision) = &entry.revision
            && (revision.trim().is_empty() || revision.chars().any(char::is_control))
        {
            return Err(Error::from_contract(
                Code::UsageSettings,
                format!(".thinkthen/packs.json: pack `{alias}` revision must be nonblank text"),
            ));
        }
        if let Some(sha) = &entry.sha256 {
            let _ = normalize_sha256(sha)?;
        }
    }
    Ok(Some(packs))
}

fn check_project_pack_trust(
    project: Option<&ProjectPacks>,
    trust: &TrustStore,
    alias: &str,
) -> Result<(), Error> {
    let Some(project) = project else {
        return Ok(());
    };
    let Some(requested) = project.packs.get(alias) else {
        return Ok(());
    };
    let Some(trusted) = trust.packs.get(alias) else {
        return Err(Error::from_contract(
            Code::UsageNotAllowed,
            format!(
                "project pack `{alias}` in .thinkthen/packs.json is not approved in user trust.json; run `thinkthen routine add {alias} ...` to review and approve it"
            ),
        ));
    };
    if let Some(req_sha) = &requested.sha256 {
        let normalized = normalize_sha256(req_sha)?;
        if normalized != trusted.archive_sha256 {
            return Err(Error::from_contract(
                Code::UsageNotAllowed,
                format!(
                    "project pack `{alias}` requests digest {normalized}, which does not match user-approved digest {} in trust.json",
                    trusted.archive_sha256
                ),
            ));
        }
    }
    Ok(())
}

// --- In-memory validated pack representation ---

#[derive(Debug)]
struct AdmittedPack {
    manifest: Option<Vec<u8>>,
    routines: BTreeMap<String, (String, Vec<u8>, Routine)>,
    archive_sha256: String,
}

fn normalize_zip_rel_path(path: &Path) -> Result<String, Error> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(seg) => {
                let Some(text) = seg.to_str() else {
                    return Err(Error::from_contract(
                        Code::UsageQuestion,
                        "archive contains a non-UTF-8 entry path",
                    ));
                };
                if text.is_empty() || text.contains(['\\', '\0']) {
                    return Err(Error::from_contract(
                        Code::UsageQuestion,
                        "archive contains an unsafe entry path",
                    ));
                }
                parts.push(text);
            }
            _ => {
                return Err(Error::from_contract(
                    Code::UsageQuestion,
                    "archive contains a non-relative or traversal entry path",
                ));
            }
        }
    }
    if parts.is_empty() {
        return Err(Error::from_contract(
            Code::UsageQuestion,
            "archive contains an empty entry path",
        ));
    }
    Ok(parts.join("/"))
}

fn strip_optional_wrapper(files: BTreeMap<String, Vec<u8>>) -> BTreeMap<String, Vec<u8>> {
    if files.contains_key(PACK_MANIFEST_FILE) {
        return files;
    }
    let mut top_dirs = BTreeSet::new();
    for key in files.keys() {
        let Some((first, _)) = key.split_once('/') else {
            return files;
        };
        top_dirs.insert(first.to_owned());
        if top_dirs.len() > 1 {
            return files;
        }
    }
    let Some(prefix) = top_dirs.into_iter().next() else {
        return files;
    };
    let manifest_key = format!("{prefix}/{PACK_MANIFEST_FILE}");
    if !files.contains_key(&manifest_key) {
        return files;
    }
    let prefix_slash = format!("{prefix}/");
    files
        .into_iter()
        .filter_map(|(k, v)| {
            k.strip_prefix(&prefix_slash)
                .map(|rest| (rest.to_owned(), v))
        })
        .collect()
}

fn admit_pack_files(
    alias: &str,
    raw_files: BTreeMap<String, Vec<u8>>,
    archive_sha256: String,
) -> Result<AdmittedPack, Error> {
    let files = strip_optional_wrapper(raw_files);
    // Re-check case-folded uniqueness after optional wrapper stripping.
    let mut folded_seen = BTreeSet::new();
    for path in files.keys() {
        if !folded_seen.insert(path.to_lowercase()) {
            return Err(Error::from_contract(
                Code::UsageQuestion,
                format!(
                    "pack contains case-folded duplicate path `{}`",
                    crate::escape_diagnostic(path)
                ),
            ));
        }
    }

    let mut manifest_bytes = None;
    let mut routines = BTreeMap::new();

    for (rel_path, bytes) in files {
        if rel_path == PACK_MANIFEST_FILE {
            let manifest: PackManifest = serde_json::from_slice(&bytes).map_err(|error| {
                Error::from_contract(
                    Code::UsageQuestion,
                    format!("{PACK_MANIFEST_FILE}: {error}"),
                )
            })?;
            if manifest.schema_version != 1 {
                return Err(Error::from_contract(
                    Code::UsageQuestion,
                    format!(
                        "{PACK_MANIFEST_FILE}: expected schema_version 1, got {}",
                        manifest.schema_version
                    ),
                ));
            }
            validate_pack_alias(&manifest.name)?;
            if let Some(version) = &manifest.version
                && (version.trim().is_empty()
                    || version.chars().count() > 64
                    || version
                        .chars()
                        .any(|ch| matches!(ch, '\n' | '\r') || is_unsafe_display_char(ch)))
            {
                return Err(Error::from_contract(
                    Code::UsageQuestion,
                    format!(
                        "{PACK_MANIFEST_FILE}: version must be nonblank display-safe single-line text"
                    ),
                ));
            }
            if let Some(description) = &manifest.description {
                validate_display_description(description)?;
            }
            manifest_bytes = Some(bytes);
            continue;
        }
        if rel_path == LOCKFILE_NAME {
            // Never trust a bundled lockfile as self-approval; regenerated from admitted bytes.
            continue;
        }
        let Some(stem) = rel_path.strip_suffix(".json") else {
            // Non-JSON docs (e.g. README/LICENSE) were size- and path-checked above and are not published.
            continue;
        };
        validate_routine_name(stem)?;
        let utf8 = std::str::from_utf8(&bytes).map_err(|_| {
            Error::from_contract(
                Code::UsageQuestion,
                format!("routine `{rel_path}` is not valid UTF-8"),
            )
        })?;
        if let Ok(probe) = serde_json::from_str::<serde_json::Value>(utf8)
            && let Some(declared) = probe.get("name").and_then(serde_json::Value::as_str)
            && declared != stem
        {
            return Err(Error::from_contract(
                Code::UsageQuestion,
                format!(
                    "routine `{rel_path}` declares name `{declared}`, which does not match its relative pack path `{stem}` (rename the file or set \"name\" to \"{stem}\")"
                ),
            ));
        }
        let canonical_id = format!("{alias}:{stem}");
        let routine = Routine::from_json(&canonical_id, utf8).map_err(|error| {
            Error::from_contract(
                error.code(),
                format!("routine `{rel_path}` failed Tier 1 admission: {error}"),
            )
        })?;
        if routine.name() != stem {
            return Err(Error::from_contract(
                Code::UsageQuestion,
                format!(
                    "routine `{rel_path}` declares name `{}`, which does not match its relative pack path `{stem}`",
                    routine.name()
                ),
            ));
        }
        routines.insert(stem.to_owned(), (rel_path, bytes, routine));
    }

    if routines.is_empty() {
        return Err(Error::from_contract(
            Code::UsageQuestion,
            "pack contains no valid Tier 1 routines",
        ));
    }

    Ok(AdmittedPack {
        manifest: manifest_bytes,
        routines,
        archive_sha256,
    })
}

fn admit_zip_archive(alias: &str, archive_bytes: &[u8]) -> Result<AdmittedPack, Error> {
    if archive_bytes.len() > MAX_ARCHIVE_COMPRESSED_BYTES {
        return Err(Error::from_contract(
            Code::UsageQuestion,
            format!(
                "pack archive exceeds the {MAX_ARCHIVE_COMPRESSED_BYTES}-byte compressed limit"
            ),
        ));
    }
    let archive_sha256 = sha256_digest(archive_bytes);
    let mut zip = ZipArchive::new(Cursor::new(archive_bytes)).map_err(|error| {
        Error::from_contract(
            Code::UsageQuestion,
            format!("pack archive is not a valid zip file: {error}"),
        )
    })?;
    if zip.len() > MAX_ARCHIVE_ENTRIES {
        return Err(Error::from_contract(
            Code::UsageQuestion,
            format!("pack archive exceeds the {MAX_ARCHIVE_ENTRIES}-entry limit"),
        ));
    }

    let mut seen_folded = BTreeSet::new();
    let mut files = BTreeMap::new();
    let mut file_count = 0_usize;
    let mut total_expanded = 0_usize;

    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(|error| {
            Error::from_contract(
                Code::UsageQuestion,
                format!("pack archive entry could not be opened: {error}"),
            )
        })?;
        if entry.is_symlink() {
            return Err(Error::from_contract(
                Code::UsageQuestion,
                "pack archive contains a symlink entry, which is forbidden",
            ));
        }
        if let Some(mode) = entry.unix_mode() {
            let file_type = mode & 0o170_000;
            if file_type != 0 && file_type != 0o100_000 && file_type != 0o040_000 {
                return Err(Error::from_contract(
                    Code::UsageQuestion,
                    "pack archive contains a non-regular entry, which is forbidden",
                ));
            }
        }
        let raw_name = entry.name().map_err(|error| {
            Error::from_contract(
                Code::UsageQuestion,
                format!("pack archive entry name is invalid: {error}"),
            )
        })?;
        if raw_name.contains(['\\', '\0'])
            || raw_name.starts_with('/')
            || is_windows_drive_path(&raw_name)
        {
            return Err(Error::from_contract(
                Code::UsageQuestion,
                "pack archive contains an unsafe entry path",
            ));
        }
        let Some(enclosed) = entry.enclosed_name() else {
            return Err(Error::from_contract(
                Code::UsageQuestion,
                "pack archive contains a path traversal (zip-slip) entry",
            ));
        };
        if entry.is_dir() {
            continue;
        }
        let rel_path = normalize_zip_rel_path(&enclosed)?;
        if !seen_folded.insert(rel_path.to_lowercase()) {
            return Err(Error::from_contract(
                Code::UsageQuestion,
                format!(
                    "pack archive contains case-folded duplicate path `{}`",
                    crate::escape_diagnostic(&rel_path)
                ),
            ));
        }
        file_count += 1;
        if file_count > MAX_ARCHIVE_FILES {
            return Err(Error::from_contract(
                Code::UsageQuestion,
                format!("pack archive exceeds the {MAX_ARCHIVE_FILES}-file limit"),
            ));
        }

        // Stream-read bounded simultaneously by per-file TOOLBOX_LIMIT and total expanded cap,
        // never trusting the ZIP header's declared uncompressed size.
        let remaining_total = MAX_ARCHIVE_EXPANDED_BYTES.saturating_sub(total_expanded);
        let entry_cap = TOOLBOX_LIMIT.min(remaining_total);
        let mut buf = Vec::new();
        let mut chunk = [0_u8; 16 * 1024];
        let mut limited = (&mut entry).take(entry_cap.saturating_add(1) as u64);
        loop {
            let n = limited.read(&mut chunk).map_err(|error| {
                Error::from_contract(
                    Code::UsageQuestion,
                    format!("pack archive entry `{rel_path}` could not be decompressed: {error}"),
                )
            })?;
            if n == 0 {
                break;
            }
            let Some(slice) = chunk.get(..n) else {
                break;
            };
            buf.extend_from_slice(slice);
            total_expanded = total_expanded.saturating_add(n);
            if buf.len() > TOOLBOX_LIMIT {
                return Err(Error::from_contract(
                    Code::UsageQuestion,
                    format!(
                        "pack archive entry `{rel_path}` exceeds the {TOOLBOX_LIMIT}-byte per-file limit"
                    ),
                ));
            }
            if total_expanded > MAX_ARCHIVE_EXPANDED_BYTES {
                return Err(Error::from_contract(
                    Code::UsageQuestion,
                    format!(
                        "pack archive exceeds the {MAX_ARCHIVE_EXPANDED_BYTES}-byte expanded limit"
                    ),
                ));
            }
        }
        files.insert(rel_path, buf);
    }

    admit_pack_files(alias, files, archive_sha256)
}

fn collect_local_dir_files(
    canon_root: &Path,
    rel_prefix: &str,
    depth: usize,
    files: &mut BTreeMap<String, Vec<u8>>,
    seen_folded: &mut BTreeSet<String>,
    total_bytes: &mut usize,
) -> Result<(), Error> {
    if depth > MAX_DIR_DEPTH {
        return Err(Error::from_contract(
            Code::UsageQuestion,
            format!("local pack exceeds maximum folder nesting depth ({MAX_DIR_DEPTH})"),
        ));
    }
    let dir_path = if rel_prefix.is_empty() {
        canon_root.to_path_buf()
    } else {
        canon_root.join(rel_prefix)
    };
    let mut entries = Vec::new();
    for entry in
        fs::read_dir(&dir_path).map_err(|error| new_output::file_error(&dir_path, &error))?
    {
        entries.push(entry.map_err(|error| new_output::file_error(&dir_path, &error))?);
    }
    entries.sort_by_key(fs::DirEntry::file_name);

    for entry in entries {
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            return Err(Error::from_contract(
                Code::UsageQuestion,
                "local pack contains a non-UTF-8 filename",
            ));
        };
        if name.starts_with('.') {
            continue;
        }
        let child_path = entry.path();
        let meta = fs::symlink_metadata(&child_path)
            .map_err(|error| new_output::file_error(&child_path, &error))?;
        if is_symlink_or_reparse(&meta) {
            return Err(Error::from_contract(
                Code::UsageQuestion,
                format!("local pack entry `{name}` is a symlink, which is forbidden"),
            ));
        }
        let rel_path = if rel_prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{rel_prefix}/{name}")
        };
        if meta.is_dir() {
            collect_local_dir_files(
                canon_root,
                &rel_path,
                depth + 1,
                files,
                seen_folded,
                total_bytes,
            )?;
            continue;
        }
        if !meta.is_file() {
            return Err(Error::from_contract(
                Code::UsageQuestion,
                format!("local pack entry `{rel_path}` is not a regular file"),
            ));
        }
        if !seen_folded.insert(rel_path.to_lowercase()) {
            return Err(Error::from_contract(
                Code::UsageQuestion,
                format!("local pack contains case-folded duplicate path `{rel_path}`"),
            ));
        }
        if files.len() >= MAX_ARCHIVE_FILES {
            return Err(Error::from_contract(
                Code::UsageQuestion,
                format!("local pack exceeds the {MAX_ARCHIVE_FILES}-file limit"),
            ));
        }
        let bytes = read_contained_nofollow(canon_root, &rel_path, TOOLBOX_LIMIT)?;
        *total_bytes = total_bytes.saturating_add(bytes.len());
        if *total_bytes > MAX_ARCHIVE_EXPANDED_BYTES {
            return Err(Error::from_contract(
                Code::UsageQuestion,
                format!("local pack exceeds the {MAX_ARCHIVE_EXPANDED_BYTES}-byte total limit"),
            ));
        }
        files.insert(rel_path, bytes);
    }
    Ok(())
}

fn admit_local_dir(alias: &str, dir: &Path) -> Result<AdmittedPack, Error> {
    let canon_root = fs::canonicalize(dir).map_err(|error| new_output::file_error(dir, &error))?;
    let mut files = BTreeMap::new();
    let mut seen_folded = BTreeSet::new();
    let mut total_bytes = 0_usize;
    collect_local_dir_files(
        &canon_root,
        "",
        0,
        &mut files,
        &mut seen_folded,
        &mut total_bytes,
    )?;
    // Deterministic tree digest across sorted (path, sha256(bytes)).
    let mut hasher = Sha256::new();
    for (path, bytes) in &files {
        hasher.update(path.as_bytes());
        hasher.update(b"\0");
        hasher.update(sha256_digest(bytes).as_bytes());
        hasher.update(b"\n");
    }
    let tree_sha = format!("sha256:{:x}", hasher.finalize());
    admit_pack_files(alias, files, tree_sha)
}

fn make_tree_writable(dir: &Path) {
    let Ok(dir_meta) = fs::symlink_metadata(dir) else {
        return;
    };
    if is_symlink_or_reparse(&dir_meta) {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        let mut perms = dir_meta.permissions();
        perms.set_readonly(false);
        let _ = fs::set_permissions(dir, perms);
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if is_symlink_or_reparse(&meta) {
                continue;
            }
            if meta.is_dir() {
                make_tree_writable(&path);
                continue;
            }
            // On Unix only the parent needs write permission to unlink a file.
            #[cfg(not(unix))]
            {
                let mut perms = meta.permissions();
                perms.set_readonly(false);
                let _ = fs::set_permissions(&path, perms);
            }
        }
    }
}

fn make_tree_readonly(dir: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if is_symlink_or_reparse(&meta) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "staged pack contains a symlink",
            ));
        }
        if meta.is_dir() {
            make_tree_readonly(&path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o500))?;
            }
        } else {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o400))?;
            }
            #[cfg(not(unix))]
            {
                let mut perms = meta.permissions();
                perms.set_readonly(true);
                fs::set_permissions(&path, perms)?;
            }
        }
    }
    Ok(())
}

fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| new_output::file_error(parent, &error))?;
    }
    let mut file = File::create(path).map_err(|error| new_output::file_error(path, &error))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| new_output::file_error(path, &error))
}

fn with_offline_install_hint(error: Error) -> Error {
    if matches!(error.code(), Code::BackendTransport | Code::BackendStatus) {
        Error::from_contract(error.code(), format!("{error}; {OFFLINE_INSTALL_HINT}"))
    } else {
        error
    }
}

fn check_pack_root(meta: &fs::Metadata) -> Result<(), Error> {
    if is_symlink_or_reparse(meta) || !meta.is_dir() {
        return Err(Error::from_contract(
            Code::LocalToolbox,
            "installed pack root is a symlink or not a directory",
        ));
    }
    Ok(())
}

// macOS 15 refuses to rename a directory its owner cannot write, so a pack is writable while it moves.
fn rename_pack(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    let set_mode = |path: &Path, mode| {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    };
    #[cfg(unix)]
    set_mode(from, 0o700);
    let renamed = fs::rename(from, to);
    #[cfg(unix)]
    set_mode(if renamed.is_ok() { to } else { from }, 0o500);
    renamed
}

// Keep the read-only directory under the same parent until trust.json commits.
fn move_pack_aside(dest: &Path, alias: &str) -> Result<Option<PathBuf>, Error> {
    match fs::symlink_metadata(dest) {
        Ok(meta) if is_symlink_or_reparse(&meta) || !meta.is_dir() => {
            return Err(Error::from_contract(
                Code::LocalToolbox,
                format!("installed pack path `{alias}` is a symlink or not a directory"),
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(new_output::file_error(dest, &error)),
    }
    let old = dest.with_file_name(format!(".old-{alias}-{}", std::process::id()));
    // A previous process with the same PID may have left a read-only backup.
    if fs::symlink_metadata(&old).is_ok() {
        make_tree_writable(&old);
        let _ = fs::remove_dir_all(&old);
    }
    rename_pack(dest, &old).map_err(|error| new_output::file_error(dest, &error))?;
    Ok(Some(old))
}

pub(crate) fn remove_pack(
    alias: &str,
    cancel: &Cancel,
    on_wait: impl FnOnce(),
) -> Result<(), Error> {
    validate_pack_alias(alias)?;
    let _trust_lock = lock_trust_store(cancel, on_wait)?;
    let mut store = load_trust_store()?;
    let entry = store.packs.remove(alias).ok_or_else(|| {
        Error::from_contract(Code::UsageName, format!("pack `{alias}` is not installed"))
    })?;
    if entry.cache_dir != alias || store.packs.values().any(|pack| pack.cache_dir == alias) {
        return Err(Error::from_contract(
            Code::LocalToolbox,
            format!(
                "trust.json does not assign the pack folder `{alias}` exclusively to this alias"
            ),
        ));
    }
    let root = packs_data_root()?;
    match fs::symlink_metadata(&root) {
        Ok(meta) => check_pack_root(&meta)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return save_trust_store(&store);
        }
        Err(error) => return Err(new_output::file_error(&root, &error)),
    }
    let dest = root.join(alias);
    let Some(old) = move_pack_aside(&dest, alias)? else {
        return save_trust_store(&store);
    };
    if let Err(error) = save_trust_store(&store) {
        rename_pack(&old, &dest).map_err(|restore| new_output::file_error(&old, &restore))?;
        return Err(error);
    }
    make_tree_writable(&old);
    fs::remove_dir_all(&old).map_err(|error| new_output::file_error(&old, &error))
}

/// Install a routine pack from the embedded official `std` archive (100% offline),
/// an explicit non-redirecting HTTPS/loopback zip URL (with `--sha256`), or a local
/// directory/zip archive.
pub(crate) fn install_pack(
    alias: &str,
    source: Option<&str>,
    expected_sha256: Option<&str>,
    cancel: &Cancel,
    on_wait: impl FnOnce(),
) -> Result<InstallReceipt, Error> {
    validate_pack_alias(alias)?;
    let normalized_expected = expected_sha256.map(normalize_sha256).transpose()?;

    let (origin, admitted) = match source {
        None => {
            if alias != "std" {
                return Err(Error::from_contract(
                    Code::UsageOption,
                    format!(
                        "only the official `std` pack has a built-in archive; supply a source URL (with --sha256) or local path for `{alias}`"
                    ),
                ));
            }
            if let Some(expected) = normalized_expected
                && expected != OFFICIAL_STD_SHA256
            {
                let bytes = crate::transport::download_archive(
                    OFFICIAL_STD_URL,
                    MAX_ARCHIVE_COMPRESSED_BYTES,
                    cancel,
                )
                .map_err(with_offline_install_hint)?;
                let actual = sha256_digest(&bytes);
                if actual != expected {
                    return Err(Error::from_contract(
                        Code::UsageQuestion,
                        format!(
                            "SHA-256 mismatch for `{alias}` archive: expected {expected}, got {actual}"
                        ),
                    ));
                }
                (
                    OFFICIAL_STD_URL.to_owned(),
                    admit_zip_archive(alias, &bytes)?,
                )
            } else {
                let actual = sha256_digest(EMBEDDED_STD_ZIP);
                if actual != OFFICIAL_STD_SHA256 {
                    return Err(Error::from_contract(
                        Code::InternalBug,
                        format!(
                            "embedded `{alias}` archive digest mismatch: expected {OFFICIAL_STD_SHA256}, got {actual}"
                        ),
                    ));
                }
                (
                    EMBEDDED_STD_ORIGIN.to_owned(),
                    admit_zip_archive(alias, EMBEDDED_STD_ZIP)?,
                )
            }
        }
        Some(src) if looks_like_url(src) => {
            let _ = crate::backend::validate_url(src)?;
            let Some(expected) = normalized_expected else {
                return Err(Error::from_contract(
                    Code::UsageOption,
                    "installing a pack from a remote URL requires --sha256 <digest>",
                ));
            };
            let bytes =
                crate::transport::download_archive(src, MAX_ARCHIVE_COMPRESSED_BYTES, cancel)
                    .map_err(with_offline_install_hint)?;
            let actual = sha256_digest(&bytes);
            if actual != expected {
                return Err(Error::from_contract(
                    Code::UsageQuestion,
                    format!(
                        "SHA-256 mismatch for `{alias}` archive: expected {expected}, got {actual}"
                    ),
                ));
            }
            (src.to_owned(), admit_zip_archive(alias, &bytes)?)
        }
        Some(local_src) => {
            let path = Path::new(local_src);
            let meta = fs::symlink_metadata(path).map_err(|error| {
                Error::from_contract(
                    Code::LocalIo,
                    format!("pack source `{local_src}` could not be opened: {error}"),
                )
            })?;
            if is_symlink_or_reparse(&meta) {
                return Err(Error::from_contract(
                    Code::UsageQuestion,
                    "pack source cannot be a symbolic link",
                ));
            }
            let canon =
                fs::canonicalize(path).map_err(|error| new_output::file_error(path, &error))?;
            let origin = format!("local:{}", canon.display());
            let admitted = if meta.is_dir() {
                let pack = admit_local_dir(alias, &canon)?;
                if let Some(expected) = &normalized_expected
                    && &pack.archive_sha256 != expected
                {
                    return Err(Error::from_contract(
                        Code::UsageQuestion,
                        format!(
                            "SHA-256 mismatch for local pack `{alias}`: expected {expected}, got {}",
                            pack.archive_sha256
                        ),
                    ));
                }
                pack
            } else if meta.is_file() {
                let file = open_regular_nofollow(&canon)
                    .map_err(|error| new_output::file_error(&canon, &error))?;
                let bytes = read_limited(file, MAX_ARCHIVE_COMPRESSED_BYTES).map_err(|failure| {
                    match failure {
                        ReadFailure::Io(error) => new_output::file_error(&canon, &error),
                        ReadFailure::TooLarge => Error::from_contract(
                            Code::UsageQuestion,
                            format!(
                                "pack archive exceeds the {MAX_ARCHIVE_COMPRESSED_BYTES}-byte compressed limit"
                            ),
                        ),
                    }
                })?;
                if let Some(expected) = &normalized_expected {
                    let actual = sha256_digest(&bytes);
                    if actual != *expected {
                        return Err(Error::from_contract(
                            Code::UsageQuestion,
                            format!(
                                "SHA-256 mismatch for local archive `{alias}`: expected {expected}, got {actual}"
                            ),
                        ));
                    }
                }
                admit_zip_archive(alias, &bytes)?
            } else {
                return Err(Error::from_contract(
                    Code::UsageQuestion,
                    "pack source must be a local folder or .zip archive",
                ));
            };
            (origin, admitted)
        }
    };

    // Build deterministic lockfile from exact admitted routine bytes.
    let mut locked_map = BTreeMap::new();
    for (name, (rel_path, bytes, routine)) in &admitted.routines {
        let digest = sha256_digest(bytes);
        debug_assert_eq!(digest, routine.hash());
        locked_map.insert(
            name.clone(),
            LockedRoutine {
                path: rel_path.clone(),
                sha256: digest,
            },
        );
    }
    let lockfile = Lockfile {
        schema_version: 1,
        pack: alias.to_owned(),
        routines: locked_map,
    };
    let mut lock_bytes = serde_json::to_vec_pretty(&lockfile)
        .map_err(|_| crate::core::local("thinkthen.lock.json could not be serialized"))?;
    lock_bytes.push(b'\n');
    let lockfile_sha256 = sha256_digest(&lock_bytes);

    // Serialize pack publication and trust.json read-modify-write across concurrent installs.
    let _trust_lock = lock_trust_store(cancel, on_wait)?;
    let mut store = load_trust_store()?;

    // Stage and atomically publish into read-only pack data directory.
    let data_root = packs_data_root()?;
    fs::create_dir_all(&data_root).map_err(|error| new_output::file_error(&data_root, &error))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&data_root, fs::Permissions::from_mode(0o700));
    }

    let stage_dir = tempfile::Builder::new()
        .prefix(&format!(".stage-{alias}-"))
        .tempdir_in(&data_root)
        .map_err(|error| new_output::file_error(&data_root, &error))?;

    if let Some(manifest) = &admitted.manifest {
        write_synced(&stage_dir.path().join(PACK_MANIFEST_FILE), manifest)?;
    }
    for (rel_path, bytes, _) in admitted.routines.values() {
        write_synced(&stage_dir.path().join(rel_path), bytes)?;
    }
    write_synced(&stage_dir.path().join(LOCKFILE_NAME), &lock_bytes)?;
    make_tree_readonly(stage_dir.path())
        .map_err(|error| new_output::file_error(stage_dir.path(), &error))?;

    let dest = data_root.join(alias);
    let backup =
        move_pack_aside(&dest, alias).inspect_err(|_| make_tree_writable(stage_dir.path()))?;
    let stage_path = stage_dir.keep();
    if let Err(error) = rename_pack(&stage_path, &dest) {
        make_tree_writable(&stage_path);
        let _ = fs::remove_dir_all(&stage_path);
        if let Some(old) = backup {
            let _ = rename_pack(&old, &dest);
        }
        return Err(new_output::file_error(&dest, &error));
    }

    // Record user publisher approval in ~/.config/thinkthen/trust.json; roll back cache on failure.
    store.packs.insert(
        alias.to_owned(),
        TrustedPack {
            origin: origin.clone(),
            archive_sha256: admitted.archive_sha256.clone(),
            lockfile_sha256: lockfile_sha256.clone(),
            cache_dir: alias.to_owned(),
        },
    );
    if let Err(error) = save_trust_store(&store) {
        make_tree_writable(&dest);
        let _ = fs::remove_dir_all(&dest);
        if let Some(old) = backup {
            let _ = rename_pack(&old, &dest);
        }
        return Err(error);
    }
    if let Some(old) = backup {
        make_tree_writable(&old);
        let _ = fs::remove_dir_all(&old);
    }

    let routine_ids = admitted
        .routines
        .keys()
        .map(|name| format!("{alias}:{name}"))
        .collect();
    Ok(InstallReceipt {
        alias: alias.to_owned(),
        origin,
        archive_sha256: admitted.archive_sha256,
        lockfile_sha256,
        routines: routine_ids,
    })
}

// --- Read-once verified pack loading ---

fn load_verified_pack_lockfile(
    alias: &str,
    trusted: &TrustedPack,
) -> Result<(PathBuf, Lockfile), Error> {
    let data_root = packs_data_root()?;
    let data_root_meta = fs::symlink_metadata(&data_root).map_err(|error| {
        Error::from_contract(
            Code::LocalToolbox,
            format!("installed pack root could not be inspected: {error}"),
        )
    })?;
    check_pack_root(&data_root_meta)?;
    let canon_data_root = fs::canonicalize(&data_root).map_err(|error| {
        Error::from_contract(
            Code::LocalToolbox,
            format!("installed pack root could not be resolved: {error}"),
        )
    })?;
    let pack_root = canon_data_root.join(&trusted.cache_dir);
    let root_meta = fs::symlink_metadata(&pack_root).map_err(|error| {
        Error::from_contract(
            Code::LocalToolbox,
            format!("installed pack `{alias}` could not be inspected: {error}"),
        )
    })?;
    if is_symlink_or_reparse(&root_meta) || !root_meta.is_dir() {
        return Err(Error::from_contract(
            Code::LocalToolbox,
            format!("installed pack root `{alias}` is a symlink or not a directory"),
        ));
    }
    let canon_pack_root = fs::canonicalize(&pack_root).map_err(|error| {
        Error::from_contract(
            Code::LocalToolbox,
            format!("installed pack `{alias}` could not be canonicalized: {error}"),
        )
    })?;
    if !canon_pack_root.starts_with(&canon_data_root) {
        return Err(Error::from_contract(
            Code::LocalToolbox,
            format!("installed pack root `{alias}` escapes installed packs folder"),
        ));
    }
    let lock_bytes = read_contained_nofollow(&canon_pack_root, LOCKFILE_NAME, TOOLBOX_LIMIT)?;
    let actual_lock_sha = sha256_digest(&lock_bytes);
    if actual_lock_sha != trusted.lockfile_sha256 {
        return Err(Error::from_contract(
            Code::LocalToolbox,
            format!(
                "cached lockfile for pack `{alias}` failed digest verification (expected {}, got {actual_lock_sha})",
                trusted.lockfile_sha256
            ),
        ));
    }
    let lockfile: Lockfile = serde_json::from_slice(&lock_bytes).map_err(|error| {
        Error::from_contract(
            Code::LocalToolbox,
            format!("cached lockfile for pack `{alias}` is malformed: {error}"),
        )
    })?;
    if lockfile.schema_version != 1 {
        return Err(Error::from_contract(
            Code::LocalToolbox,
            format!(
                "cached lockfile for pack `{alias}` has unsupported schema_version {}",
                lockfile.schema_version
            ),
        ));
    }
    verify_lockfile_pack_alias(alias, &lockfile)?;
    Ok((canon_pack_root, lockfile))
}

fn verify_lockfile_pack_alias(alias: &str, lockfile: &Lockfile) -> Result<(), Error> {
    if lockfile.pack != alias {
        return Err(Error::from_contract(
            Code::LocalToolbox,
            format!(
                "cached lockfile pack `{}` does not match trusted alias `{alias}`",
                crate::escape_diagnostic(&lockfile.pack)
            ),
        ));
    }
    Ok(())
}

fn load_verified_routine_from_locked_pack(
    pack_root: &Path,
    alias: &str,
    lockfile: &Lockfile,
    routine_name: &str,
) -> Result<ResolvedRoutine, Error> {
    let Some(locked) = lockfile.routines.get(routine_name) else {
        return Err(Error::from_contract(
            Code::UsageName,
            diagnostic::requirement(
                "id",
                &format!("a routine inside pack `{alias}`"),
                &format!("unknown routine `{alias}:{routine_name}`"),
            ),
        ));
    };
    let bytes = read_contained_nofollow(pack_root, &locked.path, TOOLBOX_LIMIT)?;
    let actual_sha = sha256_digest(&bytes);
    if actual_sha != locked.sha256 {
        return Err(Error::from_contract(
            Code::LocalToolbox,
            format!(
                "installed routine `{alias}:{routine_name}` failed SHA-256 verification against thinkthen.lock.json (expected {}, got {actual_sha})",
                locked.sha256
            ),
        ));
    }
    let utf8 = std::str::from_utf8(&bytes).map_err(|_| {
        Error::from_contract(
            Code::LocalToolbox,
            format!("installed routine `{alias}:{routine_name}` is not valid UTF-8"),
        )
    })?;
    let routine = Routine::from_json(&format!("{alias}:{routine_name}"), utf8)?;
    Ok(ResolvedRoutine {
        routine: Arc::new(routine),
        raw_json: utf8.to_owned(),
    })
}

fn load_verified_routine_from_pack(
    alias: &str,
    trusted: &TrustedPack,
    routine_name: &str,
) -> Result<ResolvedRoutine, Error> {
    let (pack_root, lockfile) = load_verified_pack_lockfile(alias, trusted)?;
    load_verified_routine_from_locked_pack(&pack_root, alias, &lockfile, routine_name)
}

fn parse_local_draft_bytes(bytes: &[u8]) -> Result<Option<ResolvedRoutine>, Error> {
    let Ok(probe) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return Ok(None);
    };
    let Some(obj) = probe.as_object() else {
        return Ok(None);
    };
    if !obj.contains_key("schema_version") {
        return Ok(None);
    }
    let utf8 = std::str::from_utf8(bytes).map_err(|_| {
        Error::from_contract(Code::UsageQuestion, "local routine file is not valid UTF-8")
    })?;
    let name = obj
        .get("name")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            Error::from_contract(
                Code::UsageQuestion,
                diagnostic::requirement("name", "a routine path name", "absent or non-string"),
            )
        })?;
    validate_routine_name(name)?;
    let routine = Routine::from_json(&format!("local:{name}"), utf8)?;
    Ok(Some(ResolvedRoutine {
        routine: Arc::new(routine),
        raw_json: utf8.to_owned(),
    }))
}

fn try_load_local_draft(path: &Path) -> Result<Option<ResolvedRoutine>, Error> {
    let file = match open_regular_nofollow(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(Error::from_contract(
                Code::LocalToolbox,
                format!("local routine file could not be opened safely: {error}"),
            ));
        }
    };
    let bytes = match read_limited(file, TOOLBOX_LIMIT) {
        Ok(bytes) => bytes,
        Err(ReadFailure::Io(_)) | Err(ReadFailure::TooLarge) => return Ok(None),
    };
    parse_local_draft_bytes(&bytes)
}

/// Fail-closed target resolver shared by `thinkthen run` and `thinkthen routine describe`.
pub(crate) fn resolve_target(cwd: &Path, target: &str) -> Result<Resolution, Error> {
    resolve_target_for_run(cwd, target, None)
}

/// Fail-closed target resolver for `thinkthen run` that isolates valid `0.3.0` local
/// toolbox entries from broken `trust.json` / unrelated broken packs while still failing
/// closed on ambiguity whenever a bare name matches both a local toolbox entry and a routine.
pub(crate) fn resolve_target_for_run(
    cwd: &Path,
    target: &str,
    toolbox_candidate: Option<AmbiguousCandidate>,
) -> Result<Resolution, Error> {
    // 1. Detect Windows drive prefixes and explicit local paths before parsing colons.
    if is_windows_drive_path(target)
        || target.starts_with(['/', '.', '\\'])
        || target.ends_with(".json")
        || cwd.join(target).is_dir()
    {
        let candidate = cwd.join(target);
        if candidate.is_file()
            && target.ends_with(".json")
            && let Some(routine) = try_load_local_draft(&candidate)?
        {
            return Ok(Resolution::Routine(routine));
        }
        return Ok(Resolution::NotRoutine);
    }

    // 2. Canonical `<pack>:<path>` identifier.
    if target.contains(':') {
        let project = load_project_packs(cwd)?;
        let trust = load_trust_store()?;
        let id = validate_routine_id(target)?;
        check_project_pack_trust(project.as_ref(), &trust, id.pack())?;
        let Some(trusted) = trust.packs.get(id.pack()) else {
            return Err(Error::from_contract(
                Code::UsageName,
                diagnostic::requirement(
                    "id",
                    "an installed trusted pack",
                    &format!("unknown pack `{}`", id.pack()),
                ),
            ));
        };
        let routine = load_verified_routine_from_pack(id.pack(), trusted, id.path())?;
        return Ok(Resolution::Routine(routine));
    }

    // 2b. When a bare NAME matches a local `./thinkthen.json` or `./thinkthen/` toolbox entry,
    //     check whether any trusted/local routine also matches NAME for fail-closed ambiguity,
    //     WITHOUT letting a broken trust.json or unrelated broken pack abort the toolbox run.
    if let Some(tb_cand) = toolbox_candidate {
        let mut routine_candidates: Vec<AmbiguousCandidate> = Vec::new();
        if validate_routine_name(target).is_ok() {
            let project = load_project_packs(cwd).ok().flatten();
            if let Ok(trust) = load_trust_store() {
                for (alias, trusted) in &trust.packs {
                    if check_project_pack_trust(project.as_ref(), &trust, alias).is_err() {
                        continue;
                    }
                    let Ok((_, lockfile)) = load_verified_pack_lockfile(alias, trusted) else {
                        continue;
                    };
                    if lockfile.routines.contains_key(target) {
                        routine_candidates.push(AmbiguousCandidate {
                            kind: "pack",
                            id: format!("{alias}:{target}"),
                            source: trusted.origin.clone(),
                        });
                    }
                }
            }
            let mut local_seen = BTreeSet::new();
            for (display_prefix, rel_dir) in [("./routines/", "routines"), ("./", "")] {
                if !rel_dir.is_empty() {
                    let Ok(meta) = fs::symlink_metadata(cwd.join(rel_dir)) else {
                        continue;
                    };
                    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                        continue;
                    }
                }
                let rel_path = if rel_dir.is_empty() {
                    format!("{target}.json")
                } else {
                    format!("{rel_dir}/{target}.json")
                };
                let candidate = cwd.join(&rel_path);
                let Ok(meta) = fs::symlink_metadata(&candidate) else {
                    continue;
                };
                if is_symlink_or_reparse(&meta) || !meta.is_file() {
                    continue;
                }
                let Ok(bytes) = read_contained_nofollow(cwd, &rel_path, TOOLBOX_LIMIT) else {
                    continue;
                };
                if let Ok(Some(resolved)) = parse_local_draft_bytes(&bytes)
                    && resolved.routine.name() == target
                    && let Ok(canon) = fs::canonicalize(&candidate)
                    && local_seen.insert(canon.clone())
                {
                    routine_candidates.push(AmbiguousCandidate {
                        kind: "local",
                        id: format!("{display_prefix}{target}.json"),
                        source: canon.display().to_string(),
                    });
                }
            }
        }
        if routine_candidates.is_empty() {
            return Ok(Resolution::NotRoutine);
        }
        let mut candidates = Vec::with_capacity(1 + routine_candidates.len());
        candidates.push(tb_cand);
        candidates.extend(routine_candidates);
        return Ok(Resolution::Ambiguous(Ambiguity {
            query: target.to_owned(),
            candidates,
        }));
    }

    // 3. Reject alias spellings like `std/dq/phi-leak`.
    let project = load_project_packs(cwd)?;
    let trust = load_trust_store()?;
    if let Some((first, rest)) = target.split_once('/')
        && !rest.is_empty()
        && (first == "std"
            || trust.packs.contains_key(first)
            || project
                .as_ref()
                .is_some_and(|p| p.packs.contains_key(first)))
    {
        return Err(Error::from_contract(
            Code::UsageName,
            format!(
                "routine alias spelling `{}` is not allowed; use `{first}:{rest}` instead",
                crate::escape_diagnostic(target)
            ),
        ));
    }

    // 4. Unqualified routine path (e.g. `dq/phi-leak`) — fail closed on ambiguity.
    if validate_routine_name(target).is_err() {
        return Ok(Resolution::NotRoutine);
    }

    enum Found {
        Pack {
            alias: String,
            pack_root: PathBuf,
            lockfile: Lockfile,
        },
        Local(ResolvedRoutine),
    }
    let mut found: Vec<(AmbiguousCandidate, Found)> = Vec::new();

    // Check all trusted installed packs.
    for (alias, trusted) in &trust.packs {
        check_project_pack_trust(project.as_ref(), &trust, alias)?;
        let (pack_root, lockfile) = load_verified_pack_lockfile(alias, trusted)?;
        if lockfile.routines.contains_key(target) {
            let canonical_id = format!("{alias}:{target}");
            found.push((
                AmbiguousCandidate {
                    kind: "pack",
                    id: canonical_id,
                    source: trusted.origin.clone(),
                },
                Found::Pack {
                    alias: alias.clone(),
                    pack_root,
                    lockfile,
                },
            ));
        }
    }

    // Check local project routine folders (`./routines/<target>.json` and `./<target>.json`),
    // strictly contained inside `cwd`, read once with O_NOFOLLOW, matching `routine.name() == target`.
    let mut local_seen = BTreeSet::new();
    for (display_prefix, rel_dir) in [("./routines/", "routines"), ("./", "")] {
        if !rel_dir.is_empty() {
            match fs::symlink_metadata(cwd.join(rel_dir)) {
                Ok(meta) if is_symlink_or_reparse(&meta) => {
                    return Err(Error::from_contract(
                        Code::LocalToolbox,
                        format!("local routine folder `{rel_dir}` cannot be a symlink"),
                    ));
                }
                Ok(meta) if !meta.is_dir() => continue,
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => continue,
            }
        }
        let rel_path = if rel_dir.is_empty() {
            format!("{target}.json")
        } else {
            format!("{rel_dir}/{target}.json")
        };
        let candidate = cwd.join(&rel_path);
        match fs::symlink_metadata(&candidate) {
            Ok(meta) if is_symlink_or_reparse(&meta) => {
                return Err(Error::from_contract(
                    Code::LocalToolbox,
                    format!("local routine `{rel_path}` cannot be a symlink"),
                ));
            }
            Ok(meta) if !meta.is_file() => continue,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => continue,
        }
        let bytes = read_contained_nofollow(cwd, &rel_path, TOOLBOX_LIMIT)?;
        if let Some(resolved) = parse_local_draft_bytes(&bytes)?
            && resolved.routine.name() == target
            && let Ok(canon) = fs::canonicalize(&candidate)
            && local_seen.insert(canon.clone())
        {
            found.push((
                AmbiguousCandidate {
                    kind: "local",
                    id: format!("{display_prefix}{target}.json"),
                    source: canon.display().to_string(),
                },
                Found::Local(resolved),
            ));
        }
    }

    match found.len() {
        0 => Ok(Resolution::NotRoutine),
        1 => {
            let Some((_, only)) = found.into_iter().next() else {
                return Ok(Resolution::NotRoutine);
            };
            match only {
                Found::Pack {
                    alias,
                    pack_root,
                    lockfile,
                } => {
                    let routine = load_verified_routine_from_locked_pack(
                        &pack_root, &alias, &lockfile, target,
                    )?;
                    Ok(Resolution::Routine(routine))
                }
                Found::Local(routine) => Ok(Resolution::Routine(routine)),
            }
        }
        _ => Ok(Resolution::Ambiguous(Ambiguity {
            query: target.to_owned(),
            candidates: found.into_iter().map(|(c, _)| c).collect(),
        })),
    }
}

/// List all admitted routines from trusted installed packs, optionally filtered by exact tag.
pub(crate) fn list_trusted_routines(
    cwd: &Path,
    tag: Option<&str>,
) -> Result<RoutineListResponse, Error> {
    let project = load_project_packs(cwd)?;
    let trust = load_trust_store()?;
    let mut registry = crate::RoutineRegistry::new();
    for (alias, trusted) in &trust.packs {
        check_project_pack_trust(project.as_ref(), &trust, alias)?;
        let (pack_root, lockfile) = load_verified_pack_lockfile(alias, trusted)?;
        for name in lockfile.routines.keys() {
            let resolved =
                load_verified_routine_from_locked_pack(&pack_root, alias, &lockfile, name)?;
            registry.insert(resolved.routine)?;
        }
    }
    Ok(registry.list(tag))
}

/// Scaffold a runnable Tier 1 declarative routine JSON file (`thinkthen routine init`).
pub(crate) fn init_routine(
    cwd: &Path,
    id: &str,
    prompt_file: Option<&str>,
    output: Option<&str>,
    cancel: &Cancel,
) -> Result<InitReceipt, Error> {
    validate_routine_name(id)?;
    let question_text = if let Some(prompt_path) = prompt_file {
        let bytes =
            crate::files::read_file(Path::new(prompt_path), TOOLBOX_LIMIT).map_err(|failure| {
                match failure {
                    ReadFailure::Io(error) => Error::from_contract(
                        Code::LocalIo,
                        format!("prompt file `{prompt_path}` could not be read: {error}"),
                    ),
                    ReadFailure::TooLarge => Error::from_contract(
                        Code::UsageQuestion,
                        "prompt file exceeds the size limit",
                    ),
                }
            })?;
        let text = std::str::from_utf8(&bytes).map_err(|_| {
            Error::from_contract(Code::UsageQuestion, "prompt file must be valid UTF-8")
        })?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(Error::from_contract(
                Code::UsageQuestion,
                "prompt file cannot be blank",
            ));
        }
        trimmed.to_owned()
    } else {
        "Does this text satisfy the check?".to_owned()
    };

    let tags: Vec<String> = id
        .split_once('/')
        .filter(|(folder, _)| folder.chars().count() <= 32)
        .map(|(folder, _)| vec![folder.to_owned()])
        .unwrap_or_default();
    let spec = serde_json::json!({
        "schema_version": 1,
        "name": id,
        "description": format!("Routine for {id}."),
        "tags": tags,
        "input": {
            "text_field": "/text",
            "required_fields": ["/text"],
            "optional_fields": []
        },
        "distinct": true,
        "step": {
            "question": {
                "function": "decide",
                "question": question_text,
                "field": "/text"
            }
        }
    });
    let mut text = serde_json::to_string_pretty(&spec)
        .map_err(|_| crate::core::local("routine scaffold could not be serialized"))?;
    text.push('\n');

    // Admit the scaffolded routine before writing anything to disk.
    let admitted = Routine::from_json(&format!("local:{id}"), &text)?;

    let dest = match output {
        Some(custom) => PathBuf::from(custom),
        None => cwd.join(format!("{id}.json")),
    };
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|error| new_output::file_error(parent, &error))?;
    }
    let mut staged = new_output::NewOutput::open(dest.clone())?;
    staged
        .file()
        .write_all(text.as_bytes())
        .map_err(|error| new_output::file_error(&dest, &error))?;
    staged.publish(cancel)?;

    Ok(InitReceipt {
        id: id.to_owned(),
        path: dest.display().to_string(),
        routine_hash: admitted.hash().to_owned(),
    })
}

/// Generate a deterministic `thinkthen.lock.json` for a local routines folder (`thinkthen routine lock`).
pub(crate) fn lock_directory(
    dir: &Path,
    pack_override: Option<&str>,
) -> Result<LockReceipt, Error> {
    let canon = fs::canonicalize(dir).map_err(|error| new_output::file_error(dir, &error))?;
    if !canon.is_dir() {
        return Err(Error::from_contract(
            Code::UsageOption,
            "routine lock requires a directory path",
        ));
    }
    let manifest_name = {
        let manifest_path = canon.join(PACK_MANIFEST_FILE);
        if manifest_path.is_file() {
            let bytes = read_contained_nofollow(&canon, PACK_MANIFEST_FILE, TOOLBOX_LIMIT)?;
            let manifest: PackManifest = serde_json::from_slice(&bytes).map_err(|error| {
                Error::from_contract(
                    Code::UsageQuestion,
                    format!("{PACK_MANIFEST_FILE}: {error}"),
                )
            })?;
            Some(manifest.name)
        } else {
            None
        }
    };
    let pack = match pack_override {
        Some(name) => {
            validate_pack_alias(name)?;
            name.to_owned()
        }
        None => match manifest_name {
            Some(name) => {
                validate_pack_alias(&name)?;
                name
            }
            None => canon
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .filter(|name| validate_pack_alias(name).is_ok())
                .unwrap_or("local")
                .to_owned(),
        },
    };
    let admitted = admit_local_dir(&pack, &canon)?;
    let mut locked = BTreeMap::new();
    for (name, (rel_path, bytes, _)) in &admitted.routines {
        locked.insert(
            name.clone(),
            LockedRoutine {
                path: rel_path.clone(),
                sha256: sha256_digest(bytes),
            },
        );
    }
    let lockfile = Lockfile {
        schema_version: 1,
        pack: pack.clone(),
        routines: locked.clone(),
    };
    let mut lock_bytes = serde_json::to_vec_pretty(&lockfile)
        .map_err(|_| crate::core::local("thinkthen.lock.json could not be serialized"))?;
    lock_bytes.push(b'\n');
    let lockfile_sha256 = sha256_digest(&lock_bytes);
    let lock_path = canon.join(LOCKFILE_NAME);
    new_output::replace(&lock_path, &lock_bytes)?;
    Ok(LockReceipt {
        path: lock_path.display().to_string(),
        pack,
        lockfile_sha256,
        routines: locked,
    })
}

/// Verify a single routine file, a local directory (and its `thinkthen.lock.json` if present),
/// a trusted installed pack alias, or a canonical `<pack>:<path>` routine ID.
pub(crate) fn verify_target(cwd: &Path, target: &str) -> Result<VerifyReceipt, Error> {
    let as_path = cwd.join(target);
    let mut verified = Vec::new();
    let path_meta = fs::symlink_metadata(&as_path).ok();

    if let Some(meta) = &path_meta
        && is_symlink_or_reparse(meta)
    {
        return Err(Error::from_contract(
            Code::LocalToolbox,
            format!(
                "target `{}` cannot be a symbolic link",
                crate::escape_diagnostic(target)
            ),
        ));
    }

    if path_meta.as_ref().is_some_and(fs::Metadata::is_file) {
        let file = open_regular_nofollow(&as_path).map_err(|error| {
            Error::from_contract(
                Code::LocalToolbox,
                format!("routine file `{target}` could not be opened safely: {error}"),
            )
        })?;
        let bytes = match read_limited(file, TOOLBOX_LIMIT) {
            Ok(bytes) => bytes,
            Err(ReadFailure::Io(error)) => {
                return Err(Error::from_contract(
                    Code::LocalIo,
                    format!("routine file `{target}` could not be read: {error}"),
                ));
            }
            Err(ReadFailure::TooLarge) => {
                return Err(Error::from_contract(
                    Code::UsageQuestion,
                    "routine file exceeds the size limit",
                ));
            }
        };
        let utf8 = std::str::from_utf8(&bytes).map_err(|_| {
            Error::from_contract(Code::UsageQuestion, "routine file is not valid UTF-8")
        })?;
        let probe: serde_json::Value = serde_json::from_str(utf8).map_err(|error| {
            Error::from_contract(
                Code::UsageQuestion,
                format!("invalid routine JSON: {error}"),
            )
        })?;
        let name = probe
            .get("name")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                Error::from_contract(
                    Code::UsageQuestion,
                    diagnostic::requirement("name", "a routine path name", "absent or non-string"),
                )
            })?;
        validate_routine_name(name)?;
        let routine = Routine::from_json(&format!("local:{name}"), utf8)?;
        verified.push(verified_entry(&routine));
    } else if path_meta.as_ref().is_some_and(fs::Metadata::is_dir) {
        let canon =
            fs::canonicalize(&as_path).map_err(|error| new_output::file_error(&as_path, &error))?;
        let lock_path = canon.join(LOCKFILE_NAME);
        let has_lock = match fs::symlink_metadata(&lock_path) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) || !meta.is_file() {
                    return Err(Error::from_contract(
                        Code::LocalToolbox,
                        "thinkthen.lock.json must be a regular file, not a symlink",
                    ));
                }
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => {
                return Err(Error::from_contract(
                    Code::LocalToolbox,
                    format!("thinkthen.lock.json could not be inspected: {error}"),
                ));
            }
        };
        if has_lock {
            let lock_bytes = read_contained_nofollow(&canon, LOCKFILE_NAME, TOOLBOX_LIMIT)?;
            let lockfile: Lockfile = serde_json::from_slice(&lock_bytes).map_err(|error| {
                Error::from_contract(
                    Code::LocalToolbox,
                    format!("thinkthen.lock.json is malformed: {error}"),
                )
            })?;
            if lockfile.schema_version != 1 {
                return Err(Error::from_contract(
                    Code::LocalToolbox,
                    "thinkthen.lock.json has unsupported schema_version",
                ));
            }
            validate_pack_alias(&lockfile.pack)?;
            let admitted = admit_local_dir(&lockfile.pack, &canon)?;
            if admitted.routines.len() != lockfile.routines.len() {
                return Err(Error::from_contract(
                    Code::LocalToolbox,
                    "thinkthen.lock.json routine inventory does not match directory contents",
                ));
            }
            for (name, locked) in &lockfile.routines {
                let Some((rel_path, bytes, routine)) = admitted.routines.get(name) else {
                    return Err(Error::from_contract(
                        Code::LocalToolbox,
                        format!("locked routine `{name}` is missing from directory contents"),
                    ));
                };
                if rel_path != &locked.path {
                    return Err(Error::from_contract(
                        Code::LocalToolbox,
                        format!(
                            "locked routine `{name}` path mismatch (expected {}, got {rel_path})",
                            locked.path
                        ),
                    ));
                }
                let actual = sha256_digest(bytes);
                if actual != locked.sha256 {
                    return Err(Error::from_contract(
                        Code::LocalToolbox,
                        format!(
                            "routine `{name}` digest mismatch against thinkthen.lock.json (expected {}, got {actual})",
                            locked.sha256
                        ),
                    ));
                }
                verified.push(verified_entry(routine));
            }
        } else {
            let admitted = admit_local_dir("local", &canon)?;
            for (stem, (rel_path, _, routine)) in admitted.routines {
                if routine.name() != stem {
                    return Err(Error::from_contract(
                        Code::UsageQuestion,
                        format!(
                            "routine `{rel_path}` declares name `{}`, which does not match its relative pack path `{stem}`",
                            routine.name()
                        ),
                    ));
                }
                verified.push(verified_entry(&routine));
            }
        }
    } else if target.contains(':') && !is_windows_drive_path(target) {
        let id = validate_routine_id(target)?;
        let trust = load_trust_store()?;
        let Some(trusted) = trust.packs.get(id.pack()) else {
            return Err(Error::from_contract(
                Code::UsageName,
                format!("unknown pack `{}`", id.pack()),
            ));
        };
        let resolved = load_verified_routine_from_pack(id.pack(), trusted, id.path())?;
        verified.push(verified_entry(&resolved.routine));
    } else {
        validate_pack_alias(target)?;
        let trust = load_trust_store()?;
        let Some(trusted) = trust.packs.get(target) else {
            return Err(Error::from_contract(
                Code::UsageName,
                format!(
                    "unknown pack or path `{}`",
                    crate::escape_diagnostic(target)
                ),
            ));
        };
        let (pack_root, lockfile) = load_verified_pack_lockfile(target, trusted)?;
        for name in lockfile.routines.keys() {
            let resolved =
                load_verified_routine_from_locked_pack(&pack_root, target, &lockfile, name)?;
            verified.push(verified_entry(&resolved.routine));
        }
    }

    Ok(VerifyReceipt {
        target: target.to_owned(),
        verified: verified.len(),
        routines: verified,
    })
}

fn verified_entry(routine: &Routine) -> VerifiedRoutine {
    let desc = routine.describe();
    VerifiedRoutine {
        id: desc.id,
        routine_hash: desc.routine_hash,
        answer_type: desc.answer_type,
        disclosed_fields: desc.disclosed_fields,
    }
}

// --- Table (CSV / TSV / Excel) helpers reusing crate::files machinery ---

fn table_delimiter(format: super::FileFormat) -> u8 {
    if format == super::FileFormat::Tsv {
        b'\t'
    } else {
        b','
    }
}

/// Read the header row from a CSV, TSV, or Excel table without modifying it.
pub(crate) fn read_table_headers(
    path: &Path,
    format: super::FileFormat,
    sheet: Option<&str>,
    cancel: &Cancel,
) -> Result<Vec<String>, super::FileError> {
    if format == super::FileFormat::Xlsx {
        let sheet = super::xlsx::admit(path, sheet, &[], cancel, |_, _| Ok(()))?;
        Ok(sheet.headers)
    } else {
        let mut reader = super::csv::CsvReader::new(
            File::open(path).map_err(super::local)?,
            table_delimiter(format),
            cancel,
        )?;
        let header = reader.next()?.ok_or_else(|| {
            super::FileError::Invalid(
                Code::UsageTable,
                "input has no header row; add column names".to_owned(),
            )
        })?;
        super::headers(&header.fields, &[])?;
        Ok(header.fields)
    }
}

/// One table row read from CSV, TSV, or Excel: `(1-based source row number, column map)`.
pub(crate) type TableRow = (usize, serde_json::Map<String, serde_json::Value>);

/// Read selected columns from a CSV, TSV, or Excel table as `(source_row_number, JSON object)`.
pub(crate) fn read_table_records(
    path: &Path,
    format: super::FileFormat,
    sheet: Option<&str>,
    columns: &[String],
    cancel: &Cancel,
) -> Result<Vec<TableRow>, super::FileError> {
    let mut rows = Vec::new();
    if format == super::FileFormat::Xlsx {
        let _ = super::xlsx::admit(path, sheet, columns, cancel, |row_num, values| {
            let mut obj = serde_json::Map::new();
            for (col, val) in columns.iter().zip(values) {
                obj.insert(col.clone(), serde_json::Value::String(val));
            }
            rows.push((row_num, obj));
            Ok(())
        })?;
    } else {
        let mut reader = super::csv::CsvReader::new(
            File::open(path).map_err(super::local)?,
            table_delimiter(format),
            cancel,
        )?;
        let header = reader.next()?.ok_or_else(|| {
            super::FileError::Invalid(
                Code::UsageTable,
                "input has no header row; add column names".to_owned(),
            )
        })?;
        super::headers(&header.fields, columns).map_err(|error| match error {
            super::FileError::Invalid(code, message) => {
                super::FileError::Invalid(code, format!("CSV/TSV row 1 {message}"))
            }
            error => error,
        })?;
        let positions: Vec<usize> = columns
            .iter()
            .map(|name| {
                header.fields.iter().position(|h| h == name).ok_or_else(|| {
                    super::FileError::Invalid(
                        Code::UsageColumn,
                        "selected column is missing".to_owned(),
                    )
                })
            })
            .collect::<Result<_, _>>()?;
        let expected_len = header.fields.len();
        while let Some(row) = reader.next()? {
            super::admission::check_cancel(cancel)?;
            if row.fields.len() != expected_len {
                return Err(super::FileError::Invalid(
                    Code::UsageTable,
                    diagnostic::requirement(
                        &format!("CSV/TSV row {} (line {})", row.number, row.line),
                        &format!("{expected_len} fields"),
                        &format!(
                            "{} fields; quote a field containing a separator or remove the extra separator",
                            row.fields.len()
                        ),
                    ),
                ));
            }
            let mut obj = serde_json::Map::new();
            for (col, pos) in columns.iter().zip(&positions) {
                let value = row.fields.get(*pos).cloned().unwrap_or_default();
                obj.insert(col.clone(), serde_json::Value::String(value));
            }
            rows.push((row.number, obj));
        }
    }
    Ok(rows)
}

/// Build a routine `Record` from selected table columns, remapping the chosen scalar text column
/// while preserving any declared optional columns in `obj`.
pub(crate) fn table_row_record(
    obj: &serde_json::Map<String, serde_json::Value>,
    scalar_remap: Option<&(String, crate::Pointer)>,
) -> crate::Record {
    let Some((col, target_ptr)) = scalar_remap else {
        return crate::Record::json(serde_json::Value::Object(obj.clone()));
    };
    let text = obj
        .get(col)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let mut remapped = obj.clone();
    crate::routine::insert_at_pointer(
        &mut remapped,
        target_ptr,
        serde_json::Value::String(text.to_owned()),
    );
    crate::Record::json(serde_json::Value::Object(remapped))
}

/// Parameters for executing any Tier 1 routine over a CSV/TSV/Excel table.
#[derive(Debug)]
pub(crate) struct RoutineTableJob {
    pub(crate) input: PathBuf,
    pub(crate) format: super::FileFormat,
    pub(crate) sheet: Option<String>,
    pub(crate) columns: Vec<String>,
    pub(crate) scalar_remap: Option<(String, crate::Pointer)>,
    pub(crate) annotate_columns: Option<Vec<String>>,
    pub(crate) final_step_is_filter: bool,
    pub(crate) into: Option<String>,
    pub(crate) output: super::FileOutput,
    pub(crate) details: bool,
    pub(crate) recovery: super::Recovery,
}

/// Execute any Tier 1 routine (single-step question, single-step rule, multi-step gated,
/// or filter pipeline) over a CSV, TSV, or Excel table through `RoutineStream`, reusing
/// `crate::files::operation`'s recovery journal, safety, Excel-limit, and publication helpers.
pub(crate) fn execute_routine_table(
    job: &RoutineTableJob,
    routine: Arc<Routine>,
    engine: crate::Engine,
    distinct: Option<crate::Distinct>,
    max_asks: Option<std::num::NonZeroUsize>,
    run_capture: Option<crate::analysis::capture::RunCapture>,
    cancel: &Cancel,
) -> Result<super::FileReceipt, super::FileError> {
    super::operation::execute_with_journal(cancel, |journal, completed_output| {
        execute_routine_table_retained(
            job,
            routine,
            engine,
            distinct,
            max_asks,
            run_capture,
            cancel,
            journal,
            completed_output,
        )
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "shares execute_with_journal wrapper with FileJob while forwarding routine execution controls"
)]
fn execute_routine_table_retained(
    job: &RoutineTableJob,
    routine: Arc<Routine>,
    engine: crate::Engine,
    distinct: Option<crate::Distinct>,
    max_asks: Option<std::num::NonZeroUsize>,
    mut run_capture: Option<crate::analysis::capture::RunCapture>,
    cancel: &Cancel,
    journal: &mut Option<super::recovery::Journal>,
    completed_output: &std::cell::Cell<Option<PathBuf>>,
) -> Result<super::FileReceipt, super::FileError> {
    let is_annotate = routine.answer_type() == crate::RoutineAnswerType::Annotate;
    let is_filter = routine.row_cardinality() == crate::RowCardinality::Filter;
    let is_single_filter = routine.is_single_step_filter();
    let filter_by_cell = is_single_filter || (is_filter && job.final_step_is_filter);
    let filter_by_presence = is_filter && !filter_by_cell;
    let names: Vec<String> = if is_annotate {
        if job.into.is_some() {
            return Err(super::FileError::Invalid(
                Code::UsageColumn,
                "annotate routines use their step or member names; omit --into".to_owned(),
            ));
        }
        let cols: Vec<String> = routine
            .step_functions()
            .map(|steps| steps.into_keys().collect())
            .or_else(|| job.annotate_columns.clone())
            .unwrap_or_default();
        if cols.is_empty() {
            return Err(super::FileError::Invalid(
                Code::UsageColumn,
                "annotate routine has no named answer columns for table framing".to_owned(),
            ));
        }
        cols
    } else {
        vec![job.into.clone().filter(|s| !s.is_empty()).ok_or_else(|| {
            super::FileError::Invalid(
                Code::UsageColumn,
                "name the answer column with --into NAME".to_owned(),
            )
        })?]
    };
    let _lock = if matches!(job.output, super::FileOutput::InPlace) {
        Some(super::lock::SourceLock::acquire(&job.input)?)
    } else {
        None
    };
    let output_path = super::operation::destination_path(&job.input, job.format, &job.output)?;
    let parent = output_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if matches!(job.output, super::FileOutput::InPlace) {
        super::operation::validate_in_place_source(&job.input)?;
    } else if output_path.try_exists().map_err(super::local)? {
        return Err(super::FileError::Invalid(
            Code::UsageOutput,
            "output already exists; choose a new --output path".to_owned(),
        ));
    }
    let mut temp_paths = super::TemporaryPaths::default();
    let mut snapshot = temp_paths.temporary(None).map_err(super::local)?;
    let mut source = File::open(&job.input).map_err(super::local)?;
    let permissions = source.metadata().map_err(super::local)?.permissions();
    let access = if matches!(job.output, super::FileOutput::InPlace) {
        crate::access::AccessList::read(&source).map_err(super::local)?
    } else {
        None
    };
    let mut temporary = match job.output {
        super::FileOutput::InPlace => temp_paths.temporary(Some(parent)),
        super::FileOutput::NewFile(_) => temp_paths.output(parent, &permissions),
    }
    .map_err(super::local)?;
    if let Some(access) = &access {
        access.apply(snapshot.path()).map_err(super::local)?;
        access.apply(temporary.path()).map_err(super::local)?;
    }
    super::admission::copy(&mut source, &mut snapshot, cancel)?;
    drop(source);
    snapshot.flush().map_err(super::local)?;
    let digest = super::operation::hash(snapshot.path(), cancel)?;

    let mut input_headers = Vec::new();
    let mut row_entries: Vec<TableRow> = Vec::new();
    let sheet_meta = if job.format == super::FileFormat::Xlsx {
        let sheet = super::xlsx::admit(
            snapshot.path(),
            job.sheet.as_deref(),
            &job.columns,
            cancel,
            |row_num, values| {
                let mut obj = serde_json::Map::new();
                for (col, val) in job.columns.iter().zip(values) {
                    obj.insert(col.clone(), serde_json::Value::String(val));
                }
                row_entries.push((row_num, obj));
                Ok(())
            },
        )?;
        input_headers.clone_from(&sheet.headers);
        Some(sheet)
    } else {
        input_headers = read_table_headers(snapshot.path(), job.format, None, cancel)?;
        row_entries = read_table_records(snapshot.path(), job.format, None, &job.columns, cancel)?;
        None
    };

    let mut generated = Vec::new();
    for name in &names {
        generated.push(name.clone());
        if job.details {
            for suffix in super::cells::DETAIL_SUFFIXES {
                generated.push(format!("{name}{suffix}"));
            }
        }
    }
    let mut unique: BTreeSet<&str> = input_headers.iter().map(String::as_str).collect();
    for name in &generated {
        if name.is_empty() || !unique.insert(name.as_str()) {
            return Err(super::FileError::Invalid(
                Code::UsageColumn,
                format!(
                    "answer column `{name}` already exists or collides with another generated column; choose a different name"
                ),
            ));
        }
        if job.format == super::FileFormat::Xlsx {
            super::operation::check_text(name)?;
        }
    }
    if let Some(sheet) = &sheet_meta
        && sheet.last_column + generated.len() > super::xlsx::MAX_COLUMN
    {
        return Err(super::FileError::Invalid(
            Code::UsageTable,
            "answer columns exceed Excel's column limit; select a workbook with room to append columns"
                .to_owned(),
        ));
    }
    super::admission::check_cancel(cancel)?;
    *journal = super::operation::open_journal(
        &super::operation::JournalSpec {
            recovery: &job.recovery,
            input: &job.input,
            output: &output_path,
            parent,
            digest: &digest,
            client: &engine,
            operation_key: "routine",
            operation_value: serde_json::json!({
                "id": routine.id(),
                "routine_hash": routine.hash(),
            }),
            columns: &job.columns,
            sheet: job.sheet.as_deref(),
            format: job.format,
            answer_columns: &names,
            details: job.details,
        },
        row_entries.len(),
        |position| {
            row_entries
                .get(position.saturating_sub(1))
                .map(|(row, _)| *row)
                .ok_or_else(|| super::local("out-of-range table row"))
        },
    )?;

    let mut stream = crate::routine::RoutineStream::open(
        routine,
        engine.cancel(cancel.clone()),
        distinct,
        max_asks,
        crate::OffsetUnit::CodePoints,
    )?;
    let mut next_idx = 0_usize;
    let mut answers = super::spool::Answers::new()?;
    let mut failures: Vec<(usize, Error)> = Vec::new();
    let mut rows_seen = 0_u64;
    let mut unsure = 0_u64;
    let mut failed: Vec<(crate::Family, u64)> = Vec::new();
    let step_width = 1 + if job.details {
        super::cells::DETAIL_SUFFIXES.len()
    } else {
        0
    };

    loop {
        super::admission::check_cancel(cancel)?;
        match stream.next_event()? {
            crate::contract_driver::driver::Event::NeedsInput => {
                if let Some((_, obj)) = row_entries.get(next_idx) {
                    next_idx += 1;
                    let mut record = table_row_record(obj, job.scalar_remap.as_ref());
                    if let Some(capture) = &mut run_capture {
                        record = capture.record(record)?;
                    }
                    stream.send(record)?;
                } else {
                    stream.end_input();
                }
            }
            crate::contract_driver::driver::Event::Row(row) => {
                let value = serde_json::to_value(&row).map_err(super::local)?;
                if let Some(journal) = journal {
                    journal.append(&super::recovery::Frame::Row {
                        position: row.position(),
                        row: value.clone(),
                    })?;
                }
                if rows_seen == 0
                    && !(is_filter && matches!(job.output, super::FileOutput::InPlace))
                    && let Some(error) = row.failure()
                    && error.code() == Code::BackendTransport
                {
                    return Err(super::FileError::Engine(error.clone()));
                }
                rows_seen += 1;
                let pos_idx =
                    usize::try_from(row.position().saturating_sub(1)).map_err(super::local)?;
                let source_row = row_entries
                    .get(pos_idx)
                    .map(|(n, _)| *n)
                    .ok_or_else(|| super::local("engine returned an out-of-range row position"))?;
                unsure += u64::from(row.status() == crate::Status::Unsure);
                let mut failure = row.failure().cloned();
                let mut cells = Vec::new();
                if is_annotate {
                    let outer_answered =
                        value.get("status").and_then(serde_json::Value::as_str) == Some("answered");
                    for name in &names {
                        if let Some(named) = value.get("answer").and_then(|a| a.get(name)) {
                            cells.extend(super::operation::file_outcome_cells(
                                job.format,
                                job.details,
                                named,
                                &mut failure,
                            ));
                        } else if outer_answered {
                            // A `when`-gated step was skipped on this row; keep its cells empty.
                            cells
                                .extend(std::iter::repeat_n(super::cells::Cell::Empty, step_width));
                        } else {
                            // Outer row itself failed (e.g. missing/empty input field).
                            cells.extend(super::operation::file_outcome_cells(
                                job.format,
                                job.details,
                                &value,
                                &mut failure,
                            ));
                        }
                    }
                } else {
                    cells.extend(super::operation::file_outcome_cells(
                        job.format,
                        job.details,
                        &value,
                        &mut failure,
                    ));
                }
                if let Some(error) = &failure {
                    let family = error.code().family();
                    if let Some((_, count)) = failed.iter_mut().find(|(k, _)| *k == family) {
                        *count += 1;
                    } else {
                        failed.push((family, 1));
                    }
                }
                if let Some(failure) = failure {
                    super::operation::name_failure(&mut failures, source_row, failure);
                }
                answers.put(source_row, &cells)?;
            }
            crate::contract_driver::driver::Event::Finished => break,
        }
    }
    if let Some(capture) = run_capture.take() {
        capture.finish(cancel)?;
    }
    super::admission::check_cancel(cancel)?;

    let mut receipt = super::FileReceipt {
        output: None,
        backup: None,
        recovery: None,
        failures,
        unsure,
        failed,
    };
    if is_filter && matches!(job.output, super::FileOutput::InPlace) && !receipt.failed.is_empty() {
        return Ok(receipt);
    }

    if let Some(sheet) = &sheet_meta {
        super::xlsx::write(
            snapshot.path(),
            temporary.as_file_mut(),
            sheet,
            &generated,
            &mut answers,
            filter_by_cell,
            cancel,
        )?;
    } else {
        let delim = table_delimiter(job.format);
        let mut reader = super::csv::CsvReader::new(
            File::open(snapshot.path()).map_err(super::local)?,
            delim,
            cancel,
        )?;
        if reader.bom {
            temporary.write_all(b"\xef\xbb\xbf").map_err(super::local)?;
        }
        while let Some(row) = reader.next()? {
            let cells = if row.number == 1 {
                generated
                    .iter()
                    .cloned()
                    .map(super::cells::Cell::Text)
                    .collect()
            } else {
                let stored = answers.get(row.number)?;
                if filter_by_presence && stored.is_none() {
                    continue;
                }
                stored.unwrap_or_else(|| vec![super::cells::Cell::Empty; generated.len()])
            };
            if filter_by_cell
                && row.number != 1
                && !cells.first().is_some_and(super::cells::Cell::kept)
            {
                continue;
            }
            temporary.write_all(&row.raw).map_err(super::local)?;
            for cell in cells {
                temporary.write_all(&[delim]).map_err(super::local)?;
                temporary
                    .write_all(&super::csv::encode(&cell.text(), delim))
                    .map_err(super::local)?;
            }
            temporary.write_all(&row.ending).map_err(super::local)?;
        }
    }

    let backup = super::operation::TablePublish {
        input: &job.input,
        output_mode: &job.output,
        output: &output_path,
        parent,
        snapshot: snapshot.path(),
        permissions,
        access: access.as_ref(),
        digest: &digest,
        completed_output,
        cancel,
    }
    .publish(temporary)?;
    receipt.output = Some(output_path);
    receipt.backup = backup;
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::{
        EMBEDDED_STD_ZIP, Lockfile, OFFICIAL_STD_SHA256, OFFICIAL_STD_URL, admit_zip_archive,
        normalize_sha256, sha256_digest, verify_lockfile_pack_alias,
    };
    use crate::Code;
    use std::collections::BTreeMap;

    #[test]
    fn official_std_archive_digest_is_pinned_and_non_zero() {
        assert!(
            OFFICIAL_STD_URL.starts_with("https://"),
            "official std URL must use HTTPS: {OFFICIAL_STD_URL}"
        );
        let normalized = normalize_sha256(OFFICIAL_STD_SHA256).expect("valid sha256 digest");
        assert_eq!(normalized, OFFICIAL_STD_SHA256);
        let hex = OFFICIAL_STD_SHA256
            .strip_prefix("sha256:")
            .expect("sha256: prefix");
        assert_eq!(hex.len(), 64);
        assert!(
            !hex.bytes().all(|b| b == b'0'),
            "OFFICIAL_STD_SHA256 must not be the all-zeros placeholder"
        );
    }

    #[test]
    fn embedded_std_archive_matches_official_sha256_and_admits_cleanly() {
        assert_eq!(
            sha256_digest(EMBEDDED_STD_ZIP),
            OFFICIAL_STD_SHA256,
            "embedded std-0.3.1.zip SHA-256 must match OFFICIAL_STD_SHA256"
        );
        let admitted =
            admit_zip_archive("std", EMBEDDED_STD_ZIP).expect("embedded std archive must admit");
        assert_eq!(
            admitted.routines.len(),
            18,
            "embedded std archive must contain all 18 Tier 1 routines"
        );
        for required in [
            "dq/phi-leak",
            "dq/hedge-stored-definite",
            "dq/unit-scale-mismatch",
            "dq/diagnosis-specificity",
            "dq/negated-stored-present",
        ] {
            assert!(
                admitted.routines.contains_key(required),
                "embedded std archive missing {required}"
            );
        }
    }

    #[test]
    fn rejects_lockfile_pack_alias_mismatch() {
        let lockfile = Lockfile {
            schema_version: 1,
            pack: "other".to_owned(),
            routines: BTreeMap::new(),
        };
        assert!(verify_lockfile_pack_alias("other", &lockfile).is_ok());
        let err = verify_lockfile_pack_alias("std", &lockfile)
            .expect_err("mismatched lockfile.pack must be rejected");
        assert_eq!(err.code(), Code::LocalToolbox);
    }
}
