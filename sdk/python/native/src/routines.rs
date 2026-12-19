//! Read-once `O_NOFOLLOW` loading and `trust.json` / `thinkthen.lock.json`
//! verification of Tier 1 declarative routines for Python.

use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value};
use thinkthen::{Code, Family, Language, Routine, RoutineRegistry, validate_routine_name};

/// Maximum routine or lockfile JSON size (`TOOLBOX_LIMIT` = 1 MiB).
const MAX_ROUTINE_BYTES: usize = 1_048_576;

/// Maximum bytes read when enforcing [`MAX_ROUTINE_BYTES`] (`MAX_ROUTINE_BYTES + 1`).
const MAX_ROUTINE_READ_BYTES: u64 = 1_048_577;

/// Maximum routine files scanned per pack directory.
const MAX_PACK_FILES: usize = 500;

/// Maximum directory nesting depth inside a pack (`MAX_PATH_SEGMENTS`).
const MAX_PACK_DEPTH: usize = 3;

/// Metadata files skipped when walking an unlocked explicit routine directory.
const METADATA_FILES: &[&str] = &[
    "thinkthen-pack.json",
    "thinkthen.lock.json",
    "trust.json",
    "packs.json",
];

#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

fn contract_error(code: Code, message: impl Into<String>) -> String {
    let family = match code.family() {
        Family::Usage => "usage",
        Family::Record => "record",
        Family::Internal => "internal",
        Family::Backend => "backend",
        Family::Local => "local",
        _ => "internal",
    };
    serde_json::json!({
        "code": code.as_str(),
        "family": family,
        "class": code.class().as_str(),
        "message": message.into(),
    })
    .to_string()
}

fn core_error(error: thinkthen::Error) -> String {
    let error = error.for_language(Language::Python);
    thinkthen::error_json(&error, std::iter::empty())
}

/// Pure safe FIPS 180-4 SHA-256 digest (`sha256:<hex>`) with zero external dependencies.
fn sha256_prefixed(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.chunks_exact(64) {
        let mut w = [0_u32; 64];
        for (i, chunk) in block.chunks_exact(4).enumerate() {
            if let (Some(slot), Ok(arr)) = (w.get_mut(i), <[u8; 4]>::try_from(chunk)) {
                *slot = u32::from_be_bytes(arr);
            }
        }
        for i in 16..64 {
            let w15 = w.get(i - 15).copied().unwrap_or(0);
            let w2 = w.get(i - 2).copied().unwrap_or(0);
            let w16 = w.get(i - 16).copied().unwrap_or(0);
            let w7 = w.get(i - 7).copied().unwrap_or(0);
            let s0 = w15.rotate_right(7) ^ w15.rotate_right(18) ^ (w15 >> 3);
            let s1 = w2.rotate_right(17) ^ w2.rotate_right(19) ^ (w2 >> 10);
            if let Some(slot) = w.get_mut(i) {
                *slot = w16.wrapping_add(s0).wrapping_add(w7).wrapping_add(s1);
            }
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let ki = K.get(i).copied().unwrap_or(0);
            let wi = w.get(i).copied().unwrap_or(0);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(ki)
                .wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        let next = [a, b, c, d, e, f, g, h];
        for (slot, delta) in state.iter_mut().zip(next) {
            *slot = slot.wrapping_add(delta);
        }
    }

    let mut out = String::from("sha256:");
    for word in state {
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

fn ensure_real_dir(path: &Path, label: &str) -> Result<(), String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|err| contract_error(Code::LocalIo, format!("cannot access {label}: {err}")))?;
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(contract_error(
            Code::LocalIo,
            format!("{label} must be a real non-symlink directory"),
        ));
    }
    Ok(())
}

/// Verify every intermediate component under `root` along relative path `rel` is a
/// real non-symlink directory, and that the leaf itself is not a symlink/reparse point.
fn verify_no_symlink_components(root: &Path, rel: &Path, label: &str) -> Result<PathBuf, String> {
    let mut current = root.to_path_buf();
    let components: Vec<Component<'_>> = rel.components().collect();
    if components.is_empty() {
        return Err(contract_error(
            Code::LocalIo,
            format!("empty relative path for {label}"),
        ));
    }
    let last_idx = components.len() - 1;
    for (idx, component) in components.into_iter().enumerate() {
        let Component::Normal(seg) = component else {
            return Err(contract_error(
                Code::LocalIo,
                format!("invalid relative path component for {label}"),
            ));
        };
        current.push(seg);
        let meta = fs::symlink_metadata(&current).map_err(|err| {
            contract_error(Code::LocalIo, format!("cannot access {label}: {err}"))
        })?;
        if is_symlink_or_reparse(&meta) {
            return Err(contract_error(
                Code::LocalIo,
                format!("refusing symlink or reparse path in {label}"),
            ));
        }
        if idx < last_idx && !meta.is_dir() {
            return Err(contract_error(
                Code::LocalIo,
                format!("non-directory intermediate component in {label}"),
            ));
        }
    }
    Ok(current)
}

#[cfg(unix)]
const fn unix_o_nofollow() -> i32 {
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly"
    ))]
    {
        0x0100
    }

    #[cfg(all(
        target_os = "linux",
        any(
            target_arch = "arm",
            target_arch = "aarch64",
            target_arch = "m68k",
            target_arch = "powerpc",
            target_arch = "powerpc64"
        )
    ))]
    {
        0x8000
    }

    #[cfg(all(
        target_os = "linux",
        any(
            target_arch = "x86",
            target_arch = "x86_64",
            target_arch = "riscv32",
            target_arch = "riscv64",
            target_arch = "s390x",
            target_arch = "loongarch64",
            target_arch = "mips",
            target_arch = "mips64",
            target_arch = "sparc",
            target_arch = "sparc64"
        )
    ))]
    {
        0x20000
    }

    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
        all(
            target_os = "linux",
            any(
                target_arch = "arm",
                target_arch = "aarch64",
                target_arch = "m68k",
                target_arch = "powerpc",
                target_arch = "powerpc64",
                target_arch = "x86",
                target_arch = "x86_64",
                target_arch = "riscv32",
                target_arch = "riscv64",
                target_arch = "s390x",
                target_arch = "loongarch64",
                target_arch = "mips",
                target_arch = "mips64",
                target_arch = "sparc",
                target_arch = "sparc64"
            )
        )
    )))]
    {
        compile_error!("O_NOFOLLOW is not configured for this Unix target");
    }
}

#[cfg(unix)]
fn open_nofollow(path: &Path) -> Result<File, String> {
    use std::os::unix::fs::OpenOptionsExt;

    let meta = fs::symlink_metadata(path).map_err(|err| {
        contract_error(Code::LocalIo, format!("cannot access routine file: {err}"))
    })?;
    if is_symlink_or_reparse(&meta) {
        return Err(contract_error(
            Code::LocalIo,
            "refusing symlink routine path",
        ));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(unix_o_nofollow())
        .open(path)
        .map_err(|err| contract_error(Code::LocalIo, format!("cannot open routine file: {err}")))?;
    let opened_meta = file
        .metadata()
        .map_err(|err| contract_error(Code::LocalIo, format!("cannot stat routine file: {err}")))?;
    if !opened_meta.is_file() {
        return Err(contract_error(
            Code::LocalIo,
            "routine path must refer to a regular file",
        ));
    }
    Ok(file)
}

#[cfg(windows)]
fn open_nofollow(path: &Path) -> Result<File, String> {
    use std::os::windows::fs::OpenOptionsExt;

    let meta = fs::symlink_metadata(path).map_err(|err| {
        contract_error(Code::LocalIo, format!("cannot access routine file: {err}"))
    })?;
    if is_symlink_or_reparse(&meta) {
        return Err(contract_error(
            Code::LocalIo,
            "refusing symlink or reparse routine path",
        ));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|err| contract_error(Code::LocalIo, format!("cannot open routine file: {err}")))?;
    let opened_meta = file
        .metadata()
        .map_err(|err| contract_error(Code::LocalIo, format!("cannot stat routine file: {err}")))?;
    if !opened_meta.is_file() || is_symlink_or_reparse(&opened_meta) {
        return Err(contract_error(
            Code::LocalIo,
            "routine path must refer to a regular file",
        ));
    }
    Ok(file)
}

#[cfg(not(any(unix, windows)))]
fn open_nofollow(path: &Path) -> Result<File, String> {
    let meta = fs::symlink_metadata(path).map_err(|err| {
        contract_error(Code::LocalIo, format!("cannot access routine file: {err}"))
    })?;
    if is_symlink_or_reparse(&meta) {
        return Err(contract_error(
            Code::LocalIo,
            "refusing symlink routine path",
        ));
    }
    let file = File::open(path)
        .map_err(|err| contract_error(Code::LocalIo, format!("cannot open routine file: {err}")))?;
    let opened_meta = file
        .metadata()
        .map_err(|err| contract_error(Code::LocalIo, format!("cannot stat routine file: {err}")))?;
    if !opened_meta.is_file() {
        return Err(contract_error(
            Code::LocalIo,
            "routine path must refer to a regular file",
        ));
    }
    Ok(file)
}

/// Open a regular file once with `O_NOFOLLOW`, read up to `MAX_ROUTINE_BYTES`,
/// and validate UTF-8 in memory.
fn read_once_bounded(path: &Path) -> Result<String, String> {
    let file = open_nofollow(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_ROUTINE_READ_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|err| contract_error(Code::LocalIo, format!("cannot read routine file: {err}")))?;
    if bytes.len() > MAX_ROUTINE_BYTES {
        return Err(contract_error(
            Code::UsageQuestion,
            "routine file exceeds the 1 MiB size limit",
        ));
    }
    String::from_utf8(bytes)
        .map_err(|_| contract_error(Code::UsageQuestion, "routine file is not valid UTF-8"))
}

fn absolute_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn home_dir() -> Option<PathBuf> {
    absolute_env(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
}

fn xdg_config_trust_path() -> Option<PathBuf> {
    let base = absolute_env("XDG_CONFIG_HOME").or_else(|| home_dir().map(|h| h.join(".config")))?;
    Some(base.join("thinkthen").join("trust.json"))
}

fn xdg_packs_root() -> Option<PathBuf> {
    let base = absolute_env("XDG_DATA_HOME").or_else(|| {
        if cfg!(windows) {
            absolute_env("LOCALAPPDATA")
                .or_else(|| home_dir().map(|h| h.join(".local").join("share")))
        } else {
            home_dir().map(|h| h.join(".local").join("share"))
        }
    })?;
    Some(base.join("thinkthen").join("packs"))
}

fn reject_unknown_keys(
    obj: &Map<String, Value>,
    allowed: &[&str],
    context: &str,
) -> Result<(), String> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(contract_error(
                Code::LocalIo,
                format!("unexpected key `{key}` in {context}"),
            ));
        }
    }
    Ok(())
}

fn required_str<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<&'a str, String> {
    obj.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            contract_error(
                Code::LocalIo,
                format!("missing or invalid `{key}` in {context}"),
            )
        })
}

#[derive(Debug)]
struct TrustedPack {
    alias: String,
    lockfile_sha256: String,
    cache_dir: String,
}

fn parse_trust_file(path: &Path) -> Result<Vec<TrustedPack>, String> {
    if let Some(parent) = path.parent() {
        match fs::symlink_metadata(parent) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                    return Err(contract_error(
                        Code::LocalIo,
                        "refusing symlink or non-directory trust.json parent",
                    ));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(contract_error(
                    Code::LocalIo,
                    format!("cannot inspect trust.json directory: {err}"),
                ));
            }
        }
    }
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err(contract_error(Code::LocalIo, "refusing symlink trust.json"));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(contract_error(
                Code::LocalIo,
                format!("cannot inspect trust.json: {err}"),
            ));
        }
    }

    let text = read_once_bounded(path)?;
    let parsed: Value = serde_json::from_str(&text)
        .map_err(|err| contract_error(Code::LocalIo, format!("invalid trust.json: {err}")))?;
    let Some(root) = parsed.as_object() else {
        return Err(contract_error(
            Code::LocalIo,
            "trust.json must be a JSON object",
        ));
    };
    reject_unknown_keys(root, &["schema_version", "packs"], "trust.json")?;
    if root.get("schema_version").and_then(Value::as_u64) != Some(1) {
        return Err(contract_error(
            Code::LocalIo,
            "trust.json schema_version must be 1",
        ));
    }
    let Some(packs_obj) = root.get("packs").and_then(Value::as_object) else {
        return Err(contract_error(
            Code::LocalIo,
            "trust.json must contain a packs object",
        ));
    };
    let mut trusted = Vec::with_capacity(packs_obj.len());
    for (alias, entry) in packs_obj {
        if alias.contains('/') || validate_routine_name(alias).is_err() {
            return Err(contract_error(
                Code::LocalIo,
                format!("invalid pack alias `{alias}` in trust.json"),
            ));
        }
        let Some(entry_obj) = entry.as_object() else {
            return Err(contract_error(
                Code::LocalIo,
                format!("trust.json entry for `{alias}` must be an object"),
            ));
        };
        reject_unknown_keys(
            entry_obj,
            &["origin", "archive_sha256", "lockfile_sha256", "cache_dir"],
            "trust.json pack entry",
        )?;
        let _origin = required_str(entry_obj, "origin", "trust.json pack entry")?;
        let _archive = required_str(entry_obj, "archive_sha256", "trust.json pack entry")?;
        let lockfile_sha256 =
            required_str(entry_obj, "lockfile_sha256", "trust.json pack entry")?.to_owned();
        let cache_dir = required_str(entry_obj, "cache_dir", "trust.json pack entry")?.to_owned();
        if cache_dir.contains(['/', '\\', '\0']) || cache_dir == "." || cache_dir == ".." {
            return Err(contract_error(
                Code::LocalIo,
                format!("invalid cache_dir for `{alias}` in trust.json"),
            ));
        }
        trusted.push(TrustedPack {
            alias: alias.clone(),
            lockfile_sha256,
            cache_dir,
        });
    }
    Ok(trusted)
}

#[derive(Debug)]
struct LockedRoutine {
    name: String,
    rel_path: String,
    sha256: String,
}

fn parse_lockfile_text(text: &str, expected_pack: &str) -> Result<Vec<LockedRoutine>, String> {
    let parsed: Value = serde_json::from_str(text).map_err(|err| {
        contract_error(Code::LocalIo, format!("invalid thinkthen.lock.json: {err}"))
    })?;
    let Some(root) = parsed.as_object() else {
        return Err(contract_error(
            Code::LocalIo,
            "thinkthen.lock.json must be a JSON object",
        ));
    };
    reject_unknown_keys(
        root,
        &["schema_version", "pack", "routines"],
        "thinkthen.lock.json",
    )?;
    if root.get("schema_version").and_then(Value::as_u64) != Some(1) {
        return Err(contract_error(
            Code::LocalIo,
            "thinkthen.lock.json schema_version must be 1",
        ));
    }
    let pack = required_str(root, "pack", "thinkthen.lock.json")?;
    if pack != expected_pack {
        return Err(contract_error(
            Code::LocalIo,
            format!("thinkthen.lock.json pack `{pack}` does not match `{expected_pack}`"),
        ));
    }
    let Some(routines_obj) = root.get("routines").and_then(Value::as_object) else {
        return Err(contract_error(
            Code::LocalIo,
            "thinkthen.lock.json must contain a routines object",
        ));
    };
    if routines_obj.len() > MAX_PACK_FILES {
        return Err(contract_error(
            Code::LocalIo,
            "thinkthen.lock.json exceeds the 500-file limit",
        ));
    }
    let mut locked = Vec::with_capacity(routines_obj.len());
    for (name, entry) in routines_obj {
        validate_routine_name(name).map_err(core_error)?;
        let Some(entry_obj) = entry.as_object() else {
            return Err(contract_error(
                Code::LocalIo,
                format!("thinkthen.lock.json entry `{name}` must be an object"),
            ));
        };
        reject_unknown_keys(
            entry_obj,
            &["path", "sha256"],
            "thinkthen.lock.json routine entry",
        )?;
        let rel_path = required_str(entry_obj, "path", "thinkthen.lock.json routine entry")?;
        if rel_path.contains(['\\', '\0']) || rel_path.strip_suffix(".json") != Some(name.as_str())
        {
            return Err(contract_error(
                Code::LocalIo,
                format!("thinkthen.lock.json path for `{name}` must be `{name}.json`"),
            ));
        }
        let sha256 =
            required_str(entry_obj, "sha256", "thinkthen.lock.json routine entry")?.to_owned();
        locked.push(LockedRoutine {
            name: name.clone(),
            rel_path: rel_path.to_owned(),
            sha256,
        });
    }
    Ok(locked)
}

fn load_locked_pack_dir(
    pack_alias: &str,
    pack_dir: &Path,
    expected_lockfile_sha256: Option<&str>,
    registry: &mut RoutineRegistry,
) -> Result<(), String> {
    ensure_real_dir(pack_dir, "pack directory")?;
    let canonical_root = fs::canonicalize(pack_dir).map_err(|err| {
        contract_error(
            Code::LocalIo,
            format!("cannot resolve pack directory: {err}"),
        )
    })?;
    let lock_path = verify_no_symlink_components(
        pack_dir,
        Path::new("thinkthen.lock.json"),
        "thinkthen.lock.json",
    )?;
    let lock_text = read_once_bounded(&lock_path)?;
    if let Some(expected_lock) = expected_lockfile_sha256 {
        let actual_lock = sha256_prefixed(lock_text.as_bytes());
        if actual_lock != expected_lock {
            return Err(contract_error(
                Code::LocalIo,
                format!("thinkthen.lock.json digest mismatch for pack `{pack_alias}`"),
            ));
        }
    }
    let locked_entries = parse_lockfile_text(&lock_text, pack_alias)?;

    for entry in &locked_entries {
        let file_path =
            verify_no_symlink_components(pack_dir, Path::new(&entry.rel_path), &entry.rel_path)?;
        let canonical_file = fs::canonicalize(&file_path).map_err(|err| {
            contract_error(Code::LocalIo, format!("cannot resolve routine file: {err}"))
        })?;
        if !canonical_file.starts_with(&canonical_root) {
            return Err(contract_error(
                Code::LocalIo,
                "routine file escapes its pack root",
            ));
        }
        let text = read_once_bounded(&file_path)?;
        let actual_digest = sha256_prefixed(text.as_bytes());
        if actual_digest != entry.sha256 {
            return Err(contract_error(
                Code::LocalIo,
                format!(
                    "routine `{pack_alias}:{}` failed thinkthen.lock.json digest verification",
                    entry.name
                ),
            ));
        }
        let id = format!("{pack_alias}:{}", entry.name);
        let routine = Routine::from_json(&id, &text).map_err(core_error)?;
        if routine.hash() != entry.sha256 {
            return Err(contract_error(
                Code::LocalIo,
                format!("routine `{id}` hash mismatch after admission"),
            ));
        }
        registry.insert(Arc::new(routine)).map_err(core_error)?;
    }
    Ok(())
}

fn load_unlocked_explicit_pack_dir(
    pack_name: &str,
    pack_dir: &Path,
    registry: &mut RoutineRegistry,
) -> Result<(), String> {
    ensure_real_dir(pack_dir, "pack directory")?;
    let canonical_root = fs::canonicalize(pack_dir).map_err(|err| {
        contract_error(
            Code::LocalIo,
            format!("cannot resolve pack directory: {err}"),
        )
    })?;
    let mut stack: Vec<(PathBuf, String, usize)> = vec![(pack_dir.to_path_buf(), String::new(), 0)];
    let mut file_count = 0_usize;

    while let Some((dir, prefix, depth)) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|err| {
            contract_error(Code::LocalIo, format!("cannot read pack directory: {err}"))
        })?;
        let mut sorted: Vec<PathBuf> = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| {
                contract_error(Code::LocalIo, format!("cannot read pack entry: {err}"))
            })?;
            sorted.push(entry.path());
        }
        sorted.sort();
        for path in sorted {
            let meta = fs::symlink_metadata(&path).map_err(|err| {
                contract_error(Code::LocalIo, format!("cannot stat pack entry: {err}"))
            })?;
            if is_symlink_or_reparse(&meta) {
                return Err(contract_error(
                    Code::LocalIo,
                    "refusing symlink or reparse entry inside routine pack",
                ));
            }
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if meta.is_dir() {
                if depth + 1 < MAX_PACK_DEPTH {
                    let next_prefix = if prefix.is_empty() {
                        file_name.to_owned()
                    } else {
                        format!("{prefix}/{file_name}")
                    };
                    stack.push((path, next_prefix, depth + 1));
                }
                continue;
            }
            if !meta.is_file() || !file_name.ends_with(".json") {
                continue;
            }
            if depth == 0 && METADATA_FILES.contains(&file_name) {
                continue;
            }
            file_count += 1;
            if file_count > MAX_PACK_FILES {
                return Err(contract_error(
                    Code::LocalIo,
                    "routine pack exceeds the 500-file limit",
                ));
            }
            let canonical_file = fs::canonicalize(&path).map_err(|err| {
                contract_error(Code::LocalIo, format!("cannot resolve routine file: {err}"))
            })?;
            if !canonical_file.starts_with(&canonical_root) {
                return Err(contract_error(
                    Code::LocalIo,
                    "routine file escapes its pack root",
                ));
            }
            let rel_json = if prefix.is_empty() {
                file_name.to_owned()
            } else {
                format!("{prefix}/{file_name}")
            };
            let rel_name = rel_json.strip_suffix(".json").unwrap_or(&rel_json);
            let id = format!("{pack_name}:{rel_name}");
            let text = read_once_bounded(&path)?;
            let routine = Routine::from_json(&id, &text).map_err(core_error)?;
            registry.insert(Arc::new(routine)).map_err(core_error)?;
        }
    }
    Ok(())
}

/// Inspect whether a JSON request targets `"operation": "routine"` (or `"admit"` wrapping one).
pub(crate) fn request_targets_routines(request: &str) -> bool {
    let Ok(parsed) = serde_json::from_str::<Value>(request) else {
        return false;
    };
    match parsed.get("operation").and_then(Value::as_str) {
        Some("routine") => true,
        Some("admit") => {
            parsed
                .get("request")
                .and_then(|inner| inner.get("operation"))
                .and_then(Value::as_str)
                == Some("routine")
        }
        _ => false,
    }
}

/// Extract the routine `"id"` targeted by a `"routine"` request (or `"admit"` wrapping one).
pub(crate) fn request_routine_id(request: &str) -> Option<String> {
    let parsed = serde_json::from_str::<Value>(request).ok()?;
    let target = match parsed.get("operation").and_then(Value::as_str) {
        Some("routine") => &parsed,
        Some("admit") => parsed.get("request")?,
        _ => return None,
    };
    target.get("id").and_then(Value::as_str).map(str::to_owned)
}

/// Build an admitted Tier 1 [`RoutineRegistry`] from explicit local `.json` files,
/// explicit caller `routine_dirs`, or `trust.json`-approved installed packs under
/// `$XDG_DATA_HOME/thinkthen/packs`.
///
/// When `expected_hash` is provided, verifies that the target routine (for `target_id`
/// or the single local file) still matches that exact SHA-256 digest before returning.
pub(crate) fn load_registry(
    routine_files: Option<&[String]>,
    routine_dirs: Option<&[String]>,
    target_id: Option<&str>,
    expected_hash: Option<&str>,
) -> Result<Arc<RoutineRegistry>, String> {
    let mut registry = RoutineRegistry::new();

    if let Some(files) = routine_files {
        for raw_path in files {
            let text = read_once_bounded(Path::new(raw_path))?;
            let id = match serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v.get("name").and_then(Value::as_str).map(str::to_owned))
            {
                Some(name) => format!("local:{name}"),
                None => "local:draft".to_owned(),
            };
            let routine = Routine::from_json(&id, &text).map_err(core_error)?;
            if let Some(pinned) = expected_hash
                && routine.hash() != pinned
            {
                return Err(contract_error(
                    Code::LocalIo,
                    format!("routine `{id}` changed on disk since it was loaded"),
                ));
            }
            registry.insert(Arc::new(routine)).map_err(core_error)?;
        }
        return Ok(Arc::new(registry));
    }

    if let Some(dirs) = routine_dirs {
        for dir in dirs {
            let root = PathBuf::from(dir);
            ensure_real_dir(&root, "routine directory")?;
            let entries = fs::read_dir(&root).map_err(|err| {
                contract_error(Code::LocalIo, format!("cannot read routine root: {err}"))
            })?;
            let mut packs: Vec<PathBuf> = Vec::new();
            for entry in entries {
                let entry = entry.map_err(|err| {
                    contract_error(
                        Code::LocalIo,
                        format!("cannot read routine root entry: {err}"),
                    )
                })?;
                packs.push(entry.path());
            }
            packs.sort();
            for pack_dir in packs {
                let meta = fs::symlink_metadata(&pack_dir).map_err(|err| {
                    contract_error(Code::LocalIo, format!("cannot stat pack directory: {err}"))
                })?;
                if is_symlink_or_reparse(&meta) {
                    return Err(contract_error(
                        Code::LocalIo,
                        "refusing symlink routine pack directory",
                    ));
                }
                if !meta.is_dir() {
                    continue;
                }
                let Some(pack_name) = pack_dir.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if pack_name.contains('/') || validate_routine_name(pack_name).is_err() {
                    continue;
                }
                let lock_path = pack_dir.join("thinkthen.lock.json");
                match fs::symlink_metadata(&lock_path) {
                    Ok(_) => load_locked_pack_dir(pack_name, &pack_dir, None, &mut registry)?,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        load_unlocked_explicit_pack_dir(pack_name, &pack_dir, &mut registry)?;
                    }
                    Err(err) => {
                        return Err(contract_error(
                            Code::LocalIo,
                            format!("cannot inspect thinkthen.lock.json: {err}"),
                        ));
                    }
                }
            }
        }
    } else if let Some(trust_path) = xdg_config_trust_path() {
        let trusted_packs = parse_trust_file(&trust_path)?;
        if !trusted_packs.is_empty() {
            let Some(packs_root) = xdg_packs_root() else {
                return Err(contract_error(
                    Code::LocalIo,
                    "cannot locate XDG_DATA_HOME/thinkthen/packs for trusted routines",
                ));
            };
            ensure_real_dir(&packs_root, "installed packs directory")?;
            let canonical_packs_root = fs::canonicalize(&packs_root).map_err(|err| {
                contract_error(
                    Code::LocalIo,
                    format!("cannot resolve installed packs directory: {err}"),
                )
            })?;
            for pack in trusted_packs {
                let pack_dir = packs_root.join(&pack.cache_dir);
                ensure_real_dir(&pack_dir, &format!("trusted pack `{}`", pack.alias))?;
                let canonical_pack = fs::canonicalize(&pack_dir).map_err(|err| {
                    contract_error(
                        Code::LocalIo,
                        format!("cannot resolve trusted pack `{}`: {err}", pack.alias),
                    )
                })?;
                if !canonical_pack.starts_with(&canonical_packs_root) {
                    return Err(contract_error(
                        Code::LocalIo,
                        format!("trusted pack `{}` escapes installed packs root", pack.alias),
                    ));
                }
                load_locked_pack_dir(
                    &pack.alias,
                    &pack_dir,
                    Some(&pack.lockfile_sha256),
                    &mut registry,
                )?;
            }
        }
    }

    if let (Some(id), Some(pinned)) = (target_id, expected_hash) {
        let routine = registry.get(id).map_err(core_error)?;
        if routine.hash() != pinned {
            return Err(contract_error(
                Code::LocalIo,
                format!("routine `{id}` changed on disk since it was loaded"),
            ));
        }
    }

    Ok(Arc::new(registry))
}
