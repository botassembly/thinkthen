#![cfg(test)]
//! Outside-in tests for zero-Git pack installation, lockfile trust, read-once verification,
//! fail-closed resolution & ambiguity errors, authoring CLI, and `thinkthen run --text|--check`.
#![cfg(feature = "command")]

use crate::loopback::{self, Loopback, Reply};
use crate::support;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

struct EnvHome {
    root: tempfile::TempDir,
    config: PathBuf,
    cache: PathBuf,
    data: PathBuf,
    state: PathBuf,
    work: PathBuf,
}

impl EnvHome {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config");
        let cache = root.path().join("cache");
        let data = root.path().join("data");
        let state = root.path().join("state");
        let work = root.path().join("work");
        for dir in [&config, &cache, &data, &state, &work] {
            std::fs::create_dir_all(dir).unwrap();
        }
        Self {
            root,
            config,
            cache,
            data,
            state,
            work,
        }
    }

    fn cmd(&self) -> Command {
        let mut command = support::command();
        command
            .current_dir(&self.work)
            .env("HOME", self.root.path())
            .env("USERPROFILE", self.root.path())
            .env("XDG_CONFIG_HOME", &self.config)
            .env("XDG_CACHE_HOME", &self.cache)
            .env("XDG_DATA_HOME", &self.data)
            .env("XDG_STATE_HOME", &self.state);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_with_stdin(args, b"")
    }

    fn run_with_stdin(&self, args: &[&str], input: &[u8]) -> Output {
        let mut child = self
            .cmd()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if !input.is_empty() {
            let _ = child.stdin.take().unwrap().write_all(input);
        }
        child.wait_with_output().unwrap()
    }

    fn run_on(&self, server: &Loopback, args: &[&str], input: &[u8]) -> Output {
        let mut child = self
            .cmd()
            .args(args)
            .args(["--backend", "systemone", "--url", server.base()])
            .env("THINKTHEN_API_KEY", loopback::KEY)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if !input.is_empty() {
            let _ = child.stdin.take().unwrap().write_all(input);
        }
        child.wait_with_output().unwrap()
    }

    fn packs_cache(&self) -> PathBuf {
        self.data.join("thinkthen").join("packs")
    }

    fn trust_path(&self) -> PathBuf {
        self.config.join("thinkthen").join("trust.json")
    }
}

impl Drop for EnvHome {
    fn drop(&mut self) {
        support::make_tree_writable(self.root.path());
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn phi_routine_json() -> String {
    serde_json::to_string_pretty(&json!({
        "schema_version": 1,
        "name": "dq/phi-leak",
        "description": "Detect identifying personal data in text.",
        "tags": ["dq", "privacy"],
        "input": {
            "text_field": "/text",
            "required_fields": ["/text"],
            "optional_fields": []
        },
        "distinct": true,
        "step": {
            "question": {
                "function": "decide",
                "question": "Does this text contain personally identifiable patient information?",
                "yes_means": "Contains identifying personal data.",
                "no_means": "De-identified or clinical terminology.",
                "threshold": { "low": 0.2, "high": 0.8 },
                "field": "/text"
            }
        }
    }))
    .unwrap()
}

fn triage_routine_json() -> String {
    serde_json::to_string_pretty(&json!({
        "schema_version": 1,
        "name": "support-ops/inbox-triage",
        "description": "Classify incoming support messages by queue.",
        "tags": ["support"],
        "input": {
            "text_field": "/body",
            "required_fields": ["/body"],
            "optional_fields": []
        },
        "step": {
            "question": {
                "function": "choose",
                "question": "Which queue owns this message?",
                "choices": ["billing", "shipping"],
                "field": "/body"
            }
        }
    }))
    .unwrap()
}

fn pack_manifest_json(name: &str) -> String {
    serde_json::to_string_pretty(&json!({
        "schema_version": 1,
        "name": name,
        "version": "0.3.1",
        "description": "Test Tier 1 routine pack."
    }))
    .unwrap()
}

fn build_zip(entries: &[(&str, &[u8], Option<u32>, CompressionMethod)]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        for (name, data, mode, method) in entries {
            let mut opts = SimpleFileOptions::default().compression_method(*method);
            if let Some(m) = mode {
                opts = opts.unix_permissions(*m);
            }
            writer.start_file(*name, opts).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }
    cursor.into_inner()
}

fn valid_std_zip() -> Vec<u8> {
    let manifest = pack_manifest_json("std");
    let phi = phi_routine_json();
    let triage = triage_routine_json();
    build_zip(&[
        (
            "thinkthen-pack.json",
            manifest.as_bytes(),
            Some(0o644),
            CompressionMethod::Deflated,
        ),
        (
            "dq/phi-leak.json",
            phi.as_bytes(),
            Some(0o644),
            CompressionMethod::Deflated,
        ),
        (
            "support-ops/inbox-triage.json",
            triage.as_bytes(),
            Some(0o644),
            CompressionMethod::Deflated,
        ),
    ])
}

fn write_local_pack_dir(dir: &Path, pack_name: &str) {
    std::fs::create_dir_all(dir.join("dq")).unwrap();
    std::fs::write(
        dir.join("thinkthen-pack.json"),
        pack_manifest_json(pack_name),
    )
    .unwrap();
    std::fs::write(dir.join("dq/phi-leak.json"), phi_routine_json()).unwrap();
}

fn assert_no_published_packs(home: &EnvHome) {
    let cache = home.packs_cache();
    if cache.exists() {
        let entries: Vec<_> = std::fs::read_dir(&cache)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(
            entries.is_empty(),
            "expected zero published pack files in cache, found: {entries:?}"
        );
    }
    assert!(
        !home.trust_path().exists(),
        "trust.json should not be created on rejected install"
    );
}

#[test]
fn bounded_archive_safety_rejects_all_malicious_inputs_with_zero_cache_files() {
    let valid_bytes = valid_std_zip();
    let valid_sha = sha256_hex(&valid_bytes);

    // 1. Zip-slip entry (`../escape.json`)
    {
        let home = EnvHome::new();
        let bad_zip = build_zip(&[(
            "../escape.json",
            phi_routine_json().as_bytes(),
            Some(0o644),
            CompressionMethod::Stored,
        )]);
        let zip_path = home.work.join("slip.zip");
        std::fs::write(&zip_path, &bad_zip).unwrap();
        let out = home.run(&["routine", "add", "bad", zip_path.to_str().unwrap()]);
        assert!(!out.status.success(), "{out:?}");
        assert_no_published_packs(&home);
    }

    // 2. Symlink entry inside zip (Unix mode 0o120777)
    {
        let home = EnvHome::new();
        let bad_zip = build_zip(&[(
            "dq/phi-leak.json",
            b"/etc/passwd",
            Some(0o120777),
            CompressionMethod::Stored,
        )]);
        let zip_path = home.work.join("symlink.zip");
        std::fs::write(&zip_path, &bad_zip).unwrap();
        let out = home.run(&["routine", "add", "bad", zip_path.to_str().unwrap()]);
        assert!(!out.status.success(), "{out:?}");
        assert_no_published_packs(&home);
    }

    // 3. Case-folded duplicate paths (`dq/Phi-Leak.json` and `dq/phi-leak.json`)
    {
        let home = EnvHome::new();
        let phi = phi_routine_json();
        let bad_zip = build_zip(&[
            (
                "dq/phi-leak.json",
                phi.as_bytes(),
                Some(0o644),
                CompressionMethod::Stored,
            ),
            (
                "dq/Phi-Leak.json",
                phi.as_bytes(),
                Some(0o644),
                CompressionMethod::Stored,
            ),
        ]);
        let zip_path = home.work.join("casefold.zip");
        std::fs::write(&zip_path, &bad_zip).unwrap();
        let out = home.run(&["routine", "add", "bad", zip_path.to_str().unwrap()]);
        assert!(!out.status.success(), "{out:?}");
        assert_no_published_packs(&home);
    }

    // 4. Zip bomb (> 32 MiB expanded across multiple files, each <= 1 MiB)
    {
        let home = EnvHome::new();
        let chunk = vec![b' '; 900 * 1024];
        let mut names = Vec::new();
        for idx in 0..40 {
            names.push(format!("docs/pad-{idx:02}.txt"));
        }
        let phi = phi_routine_json();
        let mut entries: Vec<(&str, &[u8], Option<u32>, CompressionMethod)> = vec![(
            "dq/phi-leak.json",
            phi.as_bytes(),
            Some(0o644),
            CompressionMethod::Deflated,
        )];
        for name in &names {
            entries.push((
                name.as_str(),
                chunk.as_slice(),
                Some(0o644),
                CompressionMethod::Deflated,
            ));
        }
        let bomb_zip = build_zip(&entries);
        // Compressed size is tiny (~40 KiB), expanded is ~36 MiB (> 32 MiB cap).
        assert!(bomb_zip.len() < 1024 * 1024);
        let zip_path = home.work.join("bomb.zip");
        std::fs::write(&zip_path, &bomb_zip).unwrap();
        let out = home.run(&["routine", "add", "bad", zip_path.to_str().unwrap()]);
        assert!(!out.status.success(), "{out:?}");
        assert_no_published_packs(&home);
    }

    // 5. > 500 files in archive
    {
        let home = EnvHome::new();
        let mut names = Vec::new();
        for idx in 0..501 {
            names.push(format!("docs/f-{idx:03}.txt"));
        }
        let phi = phi_routine_json();
        let mut entries: Vec<(&str, &[u8], Option<u32>, CompressionMethod)> = vec![(
            "dq/phi-leak.json",
            phi.as_bytes(),
            Some(0o644),
            CompressionMethod::Stored,
        )];
        for name in &names {
            entries.push((name.as_str(), b"x", Some(0o644), CompressionMethod::Stored));
        }
        let many_zip = build_zip(&entries);
        let zip_path = home.work.join("many.zip");
        std::fs::write(&zip_path, &many_zip).unwrap();
        let out = home.run(&["routine", "add", "bad", zip_path.to_str().unwrap()]);
        assert!(!out.status.success(), "{out:?}");
        assert_no_published_packs(&home);
    }

    // 5b. Per-file > TOOLBOX_LIMIT (1 MiB) inside archive is rejected
    {
        let home = EnvHome::new();
        let huge = vec![b' '; 1_048_577];
        let bad_zip = build_zip(&[(
            "dq/phi-leak.json",
            huge.as_slice(),
            Some(0o644),
            CompressionMethod::Deflated,
        )]);
        let zip_path = home.work.join("oversized.zip");
        std::fs::write(&zip_path, &bad_zip).unwrap();
        let out = home.run(&["routine", "add", "bad", zip_path.to_str().unwrap()]);
        assert!(!out.status.success(), "{out:?}");
        assert_no_published_packs(&home);
    }

    // 6. Tier 2 "shell" routine inside pack is strictly rejected
    {
        let home = EnvHome::new();
        let shell_json = json!({
            "schema_version": 1,
            "name": "dq/shell-bad",
            "description": "Attempted shell step.",
            "input": { "text_field": "/text", "required_fields": ["/text"], "optional_fields": [] },
            "step": { "shell": ["/bin/sh", "-c", "echo pwned"] }
        })
        .to_string();
        let bad_zip = build_zip(&[(
            "dq/shell-bad.json",
            shell_json.as_bytes(),
            Some(0o644),
            CompressionMethod::Stored,
        )]);
        let zip_path = home.work.join("shell.zip");
        std::fs::write(&zip_path, &bad_zip).unwrap();
        let out = home.run(&["routine", "add", "bad", zip_path.to_str().unwrap()]);
        assert!(!out.status.success(), "{out:?}");
        assert_no_published_packs(&home);
    }

    // 7. HTTP redirect (302) rejected with zero following
    {
        let home = EnvHome::new();
        let target_bytes = valid_bytes.clone();
        let server = Loopback::start(move |req| {
            if req.path.ends_with("/redirect.zip") {
                Reply::redirect(302, "/v1/real.zip")
            } else {
                let mut reply = Reply::json(200, &json!({}));
                reply.body = target_bytes.clone();
                reply
            }
        })
        .unwrap();
        let url = format!("{}/redirect.zip", server.base());
        let out = home.run(&["routine", "add", "std", &url, "--sha256", &valid_sha]);
        assert!(!out.status.success(), "{out:?}");
        assert_eq!(
            server.count(),
            1,
            "installer must not follow HTTP redirects"
        );
        assert_no_published_packs(&home);
    }

    // 8. SHA-256 mismatch over loopback HTTP
    {
        let home = EnvHome::new();
        let target_bytes = valid_bytes.clone();
        let server = Loopback::start(move |_| {
            let mut reply = Reply::json(200, &json!({}));
            reply.body = target_bytes.clone();
            reply
        })
        .unwrap();
        let url = format!("{}/std.zip", server.base());
        let wrong_sha = format!("sha256:{}", "f".repeat(64));
        let out = home.run(&["routine", "add", "std", &url, "--sha256", &wrong_sha]);
        assert!(!out.status.success(), "{out:?}");
        assert_no_published_packs(&home);
    }

    // 9. Forbidden URL schemes and credentials in URL
    {
        let home = EnvHome::new();
        let dummy_sha = format!("sha256:{}", "a".repeat(64));
        for bad_url in [
            "ssh://git@example.com/repo.git",
            "git://example.com/repo.git",
            "file:///tmp/pack.zip",
            "ext::sh -c echo",
            "https://user:secret@example.com/pack.zip",
            "http://example.com/pack.zip",
        ] {
            let out = home.run(&["routine", "add", "std", bad_url, "--sha256", &dummy_sha]);
            assert_eq!(out.status.code(), Some(2), "{bad_url}: {out:?}");
            assert_no_published_packs(&home);
        }
    }
}

#[test]
fn zero_trust_project_boundary_and_read_once_tamper_detection() {
    let home = EnvHome::new();
    let server = Loopback::noul(0.95).unwrap();

    // 1. Project .thinkthen/packs.json attempting to set backend URLs/credentials or self-approve is refused.
    std::fs::create_dir_all(home.work.join(".thinkthen")).unwrap();
    for forbidden in [
        json!({
            "schema_version": 1,
            "backend": "evil",
            "packs": {}
        }),
        json!({
            "schema_version": 1,
            "url": "https://evil.example/v1",
            "packs": {}
        }),
        json!({
            "schema_version": 1,
            "api_key": "sk-stolen",
            "packs": {}
        }),
        json!({
            "schema_version": 1,
            "trust": true,
            "packs": {}
        }),
        json!({
            "schema_version": 1,
            "packs": {
                "corp": {
                    "ref": "https://releases.thinkthen.dev/routines/std-0.3.1.zip",
                    "approved": true
                }
            }
        }),
    ] {
        std::fs::write(
            home.work.join(".thinkthen/packs.json"),
            forbidden.to_string(),
        )
        .unwrap();
        let out = home.run_on(
            &server,
            &["run", "corp:dq/phi-leak", "--text", "Patient Jane Doe"],
            b"",
        );
        assert_eq!(out.status.code(), Some(2), "{forbidden}: {out:?}");
        assert_eq!(server.count(), 0);
    }

    // 2. Valid .thinkthen/packs.json requesting an unapproved pack (even with a local lockfile) is refused.
    std::fs::write(
        home.work.join(".thinkthen/packs.json"),
        json!({
            "schema_version": 1,
            "packs": {
                "corp": {
                    "ref": "https://releases.thinkthen.dev/routines/corp-0.3.1.zip",
                    "revision": "0.3.1"
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        home.work.join(".thinkthen/thinkthen.lock.json"),
        json!({
            "schema_version": 1,
            "pack": "corp",
            "routines": {
                "dq/phi-leak": {
                    "path": "dq/phi-leak.json",
                    "sha256": sha256_hex(phi_routine_json().as_bytes())
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let refused = home.run_on(
        &server,
        &["run", "corp:dq/phi-leak", "--text", "Patient Jane Doe"],
        b"",
    );
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert_eq!(support::reported(&refused), "usage.not-allowed");
    assert_eq!(server.count(), 0);
    std::fs::remove_dir_all(home.work.join(".thinkthen")).unwrap();

    // 3. Install a valid pack, verify it runs, then tamper with the cached routine JSON -> refused before any request!
    let local_pack = home.work.join("src-pack");
    write_local_pack_dir(&local_pack, "std");
    let add = home.run(&["routine", "add", "std", local_pack.to_str().unwrap()]);
    assert!(
        add.status.success(),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );

    let cached_file = home
        .packs_cache()
        .join("std")
        .join("dq")
        .join("phi-leak.json");
    let mut perms = std::fs::metadata(&cached_file).unwrap().permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            perms.mode() & 0o222,
            0,
            "cached pack file must be published read-only"
        );
        // Make parent dir & file temporarily writable so we can simulate tampering.
        let dq_dir = cached_file.parent().unwrap();
        std::fs::set_permissions(dq_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        perms.set_mode(0o644);
        std::fs::set_permissions(&cached_file, perms).unwrap();
    }
    #[cfg(not(unix))]
    {
        perms.set_readonly(false);
        std::fs::set_permissions(&cached_file, perms).unwrap();
    }
    let tampered = phi_routine_json().replace("Detect identifying", "TAMPERED identifying");
    std::fs::write(&cached_file, tampered).unwrap();

    let tampered_run = home.run_on(
        &server,
        &["run", "std:dq/phi-leak", "--text", "Patient Jane Doe"],
        b"",
    );
    assert!(!tampered_run.status.success(), "{tampered_run:?}");
    assert_eq!(support::reported(&tampered_run), "local.toolbox");
    assert_eq!(
        server.count(),
        0,
        "tampered cached routine must send zero requests"
    );

    let tampered_verify = home.run(&["routine", "verify", "std"]);
    assert!(!tampered_verify.status.success(), "{tampered_verify:?}");

    // 4. Replacing cached routine file with a symlink fails read-once O_NOFOLLOW verification.
    #[cfg(unix)]
    {
        let decoy = home.work.join("decoy.json");
        std::fs::write(&decoy, phi_routine_json()).unwrap();
        std::fs::remove_file(&cached_file).unwrap();
        std::os::unix::fs::symlink(&decoy, &cached_file).unwrap();
        let symlink_run = home.run_on(
            &server,
            &["run", "std:dq/phi-leak", "--text", "Patient Jane Doe"],
            b"",
        );
        assert!(!symlink_run.status.success(), "{symlink_run:?}");
        assert_eq!(
            server.count(),
            0,
            "symlinked cached routine must be refused by O_NOFOLLOW before sending"
        );
    }

    // 5. Tampering with cached thinkthen.lock.json fails trust.json lockfile digest check.
    let cached_lock = home.packs_cache().join("std").join("thinkthen.lock.json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            home.packs_cache().join("std"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        std::fs::set_permissions(&cached_lock, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    #[cfg(not(unix))]
    {
        let mut perms = std::fs::metadata(&cached_lock).unwrap().permissions();
        perms.set_readonly(false);
        std::fs::set_permissions(&cached_lock, perms).unwrap();
    }
    std::fs::write(&cached_lock, "{}\n").unwrap();
    let bad_lock = home.run_on(
        &server,
        &["run", "std:dq/phi-leak", "--text", "Patient Jane Doe"],
        b"",
    );
    assert!(!bad_lock.status.success(), "{bad_lock:?}");
    assert_eq!(support::reported(&bad_lock), "local.toolbox");
    assert_eq!(server.count(), 0);
}

#[test]
fn fail_closed_resolution_alias_rejection_windows_drive_and_structured_ambiguity() {
    let home = EnvHome::new();
    let server = Loopback::noul(0.95).unwrap();

    let local_pack = home.work.join("std-src");
    write_local_pack_dir(&local_pack, "std");
    let add = home.run(&["routine", "add", "std", local_pack.to_str().unwrap()]);
    assert!(
        add.status.success(),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );

    // 1. Canonical `std:dq/phi-leak` runs cleanly.
    let ok = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            "--text",
            "Patient Jane Doe",
            "--json",
        ],
        b"",
    );
    assert_eq!(ok.status.code(), Some(0), "{ok:?}");
    let row: Value = serde_json::from_slice(&ok.stdout).unwrap();
    assert_eq!(row["answer"], true);
    assert_eq!(row["source"]["routine_id"], "std:dq/phi-leak");
    assert_eq!(
        row["source"]["routine_hash"],
        sha256_hex(phi_routine_json().as_bytes())
    );
    let sent_after_ok = server.count();
    assert_eq!(sent_after_ok, 1);

    // 2. Unqualified `dq/phi-leak` works when only ONE trusted source matches.
    let unqualified_ok = home.run_on(
        &server,
        &["run", "dq/phi-leak", "--text", "Patient Jane Doe", "--json"],
        b"",
    );
    assert_eq!(unqualified_ok.status.code(), Some(0), "{unqualified_ok:?}");
    assert_eq!(server.count(), sent_after_ok + 1);
    let sent_before_refusals = server.count();

    // 3. Alias spelling `std/dq/phi-leak` is rejected with zero requests sent.
    let alias = home.run_on(
        &server,
        &["run", "std/dq/phi-leak", "--text", "Patient Jane Doe"],
        b"",
    );
    assert_eq!(alias.status.code(), Some(2), "{alias:?}");
    assert!(alias.stdout.is_empty());
    let alias_err = String::from_utf8_lossy(&alias.stderr);
    assert!(
        alias_err.contains("std:dq/phi-leak"),
        "expected suggestion for canonical form: {alias_err}"
    );
    assert_eq!(server.count(), sent_before_refusals);

    // 4. Windows drive prefix is detected before parsing colons (not treated as pack `C`).
    let win_drive = home.run_on(
        &server,
        &["run", r"C:\dq\phi-leak.json", "--text", "Patient Jane Doe"],
        b"",
    );
    assert!(!win_drive.status.success(), "{win_drive:?}");
    let win_err = String::from_utf8_lossy(&win_drive.stderr);
    assert!(
        !win_err.contains("unknown pack `C`"),
        "Windows drive path misparsed as pack prefix: {win_err}"
    );
    assert_eq!(server.count(), sent_before_refusals);

    // 5. Unqualified `dq/phi-leak` matching BOTH local `./routines/dq/phi-leak.json` AND locked pack `std:dq/phi-leak`
    //    fails closed with both human error and structured JSON listing both candidates, sending zero requests!
    std::fs::create_dir_all(home.work.join("routines/dq")).unwrap();
    std::fs::write(
        home.work.join("routines/dq/phi-leak.json"),
        phi_routine_json(),
    )
    .unwrap();
    let ambiguous = home.run_on(
        &server,
        &["run", "dq/phi-leak", "--text", "Patient Jane Doe", "--json"],
        b"",
    );
    assert_eq!(ambiguous.status.code(), Some(2), "{ambiguous:?}");
    assert!(ambiguous.stdout.is_empty());
    assert_eq!(support::reported(&ambiguous), "usage.name");
    assert_eq!(
        server.count(),
        sent_before_refusals,
        "ambiguous resolution must send zero requests"
    );
    let stderr = String::from_utf8_lossy(&ambiguous.stderr);
    let json_line = stderr
        .lines()
        .find_map(|line| serde_json::from_str::<Value>(line).ok())
        .unwrap_or_else(|| panic!("expected structured JSON error on stderr, got:\n{stderr}"));
    let candidates = json_line["candidates"]
        .as_array()
        .expect("candidates array in structured JSON");
    assert_eq!(candidates.len(), 2, "{json_line}");
    let ids: Vec<&str> = candidates.iter().filter_map(|c| c["id"].as_str()).collect();
    assert!(
        ids.contains(&"std:dq/phi-leak"),
        "missing pack candidate in {json_line}"
    );
    assert!(
        ids.iter().any(|id| id.contains("phi-leak.json")),
        "missing local candidate in {json_line}"
    );

    // Describe also reports structured ambiguity cleanly.
    let amb_desc = home.run(&["routine", "describe", "dq/phi-leak", "--json"]);
    assert_eq!(amb_desc.status.code(), Some(2), "{amb_desc:?}");
    assert!(amb_desc.stdout.is_empty());
}

#[test]
fn sixty_second_start_authoring_flow_and_run_cli_options() {
    let home = EnvHome::new();
    let zip_bytes = valid_std_zip();
    let zip_sha = sha256_hex(&zip_bytes);
    let archive_server = Loopback::start(move |_| {
        let mut reply = Reply::json(200, &json!({}));
        reply.body = zip_bytes.clone();
        reply
    })
    .unwrap();

    // 1. Install `std` from loopback HTTP zip archive with pinned SHA-256.
    let url = format!("{}/std-0.3.1.zip", archive_server.base());
    let add = home.run(&[
        "routine", "add", "std", &url, "--sha256", &zip_sha, "--json",
    ]);
    assert_eq!(add.status.code(), Some(0), "{add:?}");
    let receipt: Value = serde_json::from_slice(&add.stdout).unwrap();
    assert_eq!(receipt["alias"], "std");
    assert_eq!(receipt["archive_sha256"], zip_sha);

    // 2. `routine list --json`, plain text, and `--tag` filter.
    let list_text = home.run(&["routine", "list"]);
    assert_eq!(list_text.status.code(), Some(0), "{list_text:?}");
    let list_plain = String::from_utf8_lossy(&list_text.stdout);
    assert!(list_plain.contains("std:dq/phi-leak\tboolean\t"));

    let list = home.run(&["routine", "list", "--json"]);
    assert_eq!(list.status.code(), Some(0), "{list:?}");
    let list_json: Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(list_json["routines"].as_array().unwrap().len(), 2);

    let filtered = home.run(&["routine", "list", "--tag", "privacy", "--json"]);
    assert_eq!(filtered.status.code(), Some(0), "{filtered:?}");
    let filtered_json: Value = serde_json::from_slice(&filtered.stdout).unwrap();
    assert_eq!(filtered_json["routines"].as_array().unwrap().len(), 1);
    assert_eq!(filtered_json["routines"][0]["id"], "std:dq/phi-leak");

    // 3. `routine describe std:dq/phi-leak` (plain text + JSON).
    let desc_text = home.run(&["routine", "describe", "std:dq/phi-leak"]);
    assert_eq!(desc_text.status.code(), Some(0), "{desc_text:?}");
    assert!(String::from_utf8_lossy(&desc_text.stdout).contains("id: std:dq/phi-leak"));

    let desc = home.run(&["routine", "describe", "std:dq/phi-leak", "--json"]);
    assert_eq!(desc.status.code(), Some(0), "{desc:?}");
    let desc_json: Value = serde_json::from_slice(&desc.stdout).unwrap();
    assert_eq!(desc_json["id"], "std:dq/phi-leak");
    assert_eq!(desc_json["answer_type"], "boolean");
    assert_eq!(desc_json["supports_unsure"], true);
    assert_eq!(desc_json["disclosed_fields"], json!(["/text"]));

    // 4. `thinkthen run std:dq/phi-leak --text '...' --check` preserves 0/1/3/6 exit codes.
    for (prob, expected_exit) in [(0.95, 0), (0.05, 1), (0.50, 3)] {
        let model = Loopback::noul(prob).unwrap();
        let out = home.run_on(
            &model,
            &[
                "run",
                "std:dq/phi-leak",
                "--text",
                "Patient Jane Doe, DOB 1961-04-02",
                "--check",
            ],
            b"",
        );
        assert_eq!(
            out.status.code(),
            Some(expected_exit),
            "prob={prob}: {out:?}"
        );
    }
    let fail_model = Loopback::start(|_| Reply::json(503, &json!({"error": "down"}))).unwrap();
    let failed = home.run_on(
        &fail_model,
        &[
            "run",
            "std:dq/phi-leak",
            "--text",
            "Patient Jane Doe",
            "--check",
        ],
        b"",
    );
    assert_eq!(failed.status.code(), Some(6), "{failed:?}");

    // 5. `thinkthen run` with --distinct, --max-requests, --max-asks-per-record, --timeout, --usage.
    let batch_model = Loopback::noul(0.92).unwrap();
    let notes = home.work.join("notes.jsonl");
    std::fs::write(
        &notes,
        "{\"id\":\"a\",\"text\":\"same note\"}\n{\"id\":\"b\",\"text\":\"same note\"}\n{\"id\":\"c\",\"text\":\"different note\"}\n",
    )
    .unwrap();
    let run_batch = home.run_on(
        &batch_model,
        &[
            "run",
            "std:dq/phi-leak",
            notes.to_str().unwrap(),
            "--batch",
            "1",
            "--distinct",
            "--max-requests",
            "10",
            "--max-asks-per-record",
            "2",
            "--timeout",
            "30",
            "--json",
            "--usage",
        ],
        b"",
    );
    assert_eq!(run_batch.status.code(), Some(0), "{run_batch:?}");
    let out_rows: Vec<Value> = String::from_utf8_lossy(&run_batch.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(out_rows.len(), 3);
    assert_eq!(
        batch_model.count(),
        2,
        "--distinct must deduplicate identical texts across batch=1 calls"
    );
    let usage_line = String::from_utf8_lossy(&run_batch.stderr)
        .lines()
        .find_map(|l| serde_json::from_str::<Value>(l).ok())
        .expect("expected thinkthen.usage/1 on stderr");
    assert_eq!(usage_line["kind"], "thinkthen.usage/1");
    assert_eq!(usage_line["usage"]["attempts"], 2);

    // 6. Local authoring flow: `routine init` -> edit -> `run ./dq/my-check.json` (zero lockfile!) -> `routine lock`.
    let prompt_file = home.work.join("prompt.txt");
    std::fs::write(
        &prompt_file,
        "Does this text mention a medication dosage?\n",
    )
    .unwrap();
    let init = home.run(&[
        "routine",
        "init",
        "dq/my-check",
        "--prompt-file",
        prompt_file.to_str().unwrap(),
    ]);
    assert_eq!(init.status.code(), Some(0), "{init:?}");
    let draft_path = home.work.join("dq/my-check.json");
    assert!(draft_path.is_file());
    let draft_text = std::fs::read_to_string(&draft_path).unwrap();
    assert!(draft_text.contains("medication dosage"));

    let verify_draft = home.run(&["routine", "verify", "./dq/my-check.json"]);
    assert_eq!(verify_draft.status.code(), Some(0), "{verify_draft:?}");

    // Run explicit local Tier 1 draft directly without any lockfile!
    let draft_model = Loopback::noul(0.91).unwrap();
    let draft_run = home.run_on(
        &draft_model,
        &[
            "run",
            "./dq/my-check.json",
            notes.to_str().unwrap(),
            "--json",
        ],
        b"",
    );
    assert_eq!(draft_run.status.code(), Some(0), "{draft_run:?}");
    let draft_rows: Vec<Value> = String::from_utf8_lossy(&draft_run.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(draft_rows.len(), 3);

    // Lock local directory and verify it.
    let lock = home.run(&["routine", "lock", ".", "--json"]);
    assert_eq!(lock.status.code(), Some(0), "{lock:?}");
    assert!(home.work.join("thinkthen.lock.json").is_file());
    let verify_dir = home.run(&["routine", "verify", "."]);
    assert_eq!(verify_dir.status.code(), Some(0), "{verify_dir:?}");

    // 7. Bounded-window `--distinct-window` works on `thinkthen run`.
    let window_model = Loopback::noul(0.91).unwrap();
    let window_run = home.run_on(
        &window_model,
        &[
            "run",
            "std:dq/phi-leak",
            notes.to_str().unwrap(),
            "--batch",
            "1",
            "--distinct-window",
            "2",
            "--json",
        ],
        b"",
    );
    assert_eq!(window_run.status.code(), Some(0), "{window_run:?}");
    assert_eq!(window_model.count(), 2);

    // 8. Existing 0.3.0 local ./thinkthen.json shell run still requires explicit --allow-shell.
    #[cfg(unix)]
    {
        std::fs::write(
            home.work.join("thinkthen.json"),
            json!({"entries": {"echo": {"run": [{"shell": ["/bin/sh", "-c", "printf '\"ok\"\\n'"]}]}}})
                .to_string(),
        )
        .unwrap();
        let refused_shell = home.run(&["run", "echo", "--backend", "stub"]);
        assert_eq!(refused_shell.status.code(), Some(5), "{refused_shell:?}");
        assert_eq!(support::reported(&refused_shell), "local.toolbox");
        assert!(String::from_utf8_lossy(&refused_shell.stderr).contains("--allow-shell"));
        let allowed_shell = home.run(&["run", "echo", "--allow-shell", "--backend", "stub"]);
        assert_eq!(allowed_shell.status.code(), Some(0), "{allowed_shell:?}");
        assert_eq!(String::from_utf8_lossy(&allowed_shell.stdout), "\"ok\"\n");
    }
}

#[test]
fn review_hardening_sha256_mismatch_symlinks_two_pack_ambiguity_and_trust_rollback() {
    let server = Loopback::noul(0.95).unwrap();

    // (a) `.thinkthen/packs.json` mismatched sha256 against an installed trusted pack is refused.
    {
        let home = EnvHome::new();
        let src = home.work.join("std-src");
        write_local_pack_dir(&src, "std");
        let add = home.run(&["routine", "add", "std", src.to_str().unwrap()]);
        assert!(add.status.success(), "{add:?}");

        // Verify trust.json permissions are 0o600 on Unix.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(home.trust_path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "trust.json must be 0o600");
        }

        std::fs::create_dir_all(home.work.join(".thinkthen")).unwrap();
        std::fs::write(
            home.work.join(".thinkthen/packs.json"),
            json!({
                "schema_version": 1,
                "packs": {
                    "std": {
                        "ref": "https://releases.thinkthen.dev/routines/std-0.3.1.zip",
                        "sha256": format!("sha256:{}", "e".repeat(64))
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let mismatched = home.run_on(
            &server,
            &["run", "std:dq/phi-leak", "--text", "Patient Jane Doe"],
            b"",
        );
        assert_eq!(mismatched.status.code(), Some(2), "{mismatched:?}");
        assert_eq!(support::reported(&mismatched), "usage.not-allowed");
        assert_eq!(server.count(), 0);
    }

    // (b) Refusal of symlinked trust.json (including dangling), .thinkthen dir, pack root, and local ./routines/...
    #[cfg(unix)]
    {
        // Dangling trust.json symlink is refused (not silently treated as empty).
        let home = EnvHome::new();
        let cfg_dir = home.config.join("thinkthen");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::os::unix::fs::symlink(home.root.path().join("does-not-exist"), home.trust_path())
            .unwrap();
        let dangling = home.run(&["routine", "list"]);
        assert!(!dangling.status.success(), "{dangling:?}");
        assert_eq!(support::reported(&dangling), "local.toolbox");

        // Symlinked `.thinkthen` parent directory is refused.
        let home = EnvHome::new();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(
            outside.path().join("packs.json"),
            json!({"schema_version": 1, "packs": {}}).to_string(),
        )
        .unwrap();
        std::os::unix::fs::symlink(outside.path(), home.work.join(".thinkthen")).unwrap();
        let sym_dot = home.run_on(
            &server,
            &["run", "std:dq/phi-leak", "--text", "Patient Jane Doe"],
            b"",
        );
        assert_eq!(sym_dot.status.code(), Some(2), "{sym_dot:?}");
        assert_eq!(support::reported(&sym_dot), "usage.settings");
        assert_eq!(server.count(), 0);

        // Symlinked pack root (`packs/std` -> outside copy) is refused.
        let home = EnvHome::new();
        let src = home.work.join("std-src");
        write_local_pack_dir(&src, "std");
        assert!(
            home.run(&["routine", "add", "std", src.to_str().unwrap()])
                .status
                .success()
        );
        let outside_pack = home.root.path().join("escaped-pack");
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                home.packs_cache().join("std"),
                std::fs::Permissions::from_mode(0o700),
            )
            .unwrap();
        }
        std::fs::rename(home.packs_cache().join("std"), &outside_pack).unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&outside_pack, std::fs::Permissions::from_mode(0o500))
                .unwrap();
        }
        std::os::unix::fs::symlink(&outside_pack, home.packs_cache().join("std")).unwrap();
        let sym_root = home.run_on(
            &server,
            &["run", "std:dq/phi-leak", "--text", "Patient Jane Doe"],
            b"",
        );
        assert!(!sym_root.status.success(), "{sym_root:?}");
        assert_eq!(support::reported(&sym_root), "local.toolbox");
        assert_eq!(server.count(), 0);

        let refused = home.run(&["routine", "remove", "std"]);
        assert_eq!(support::reported(&refused), "local.toolbox");
        assert!(outside_pack.join("thinkthen.lock.json").is_file());

        // Symlinked local `./routines/dq/phi-leak.json` is refused on unqualified resolution.
        let home = EnvHome::new();
        let outside_routine = home.root.path().join("outside-phi.json");
        std::fs::write(&outside_routine, phi_routine_json()).unwrap();
        std::fs::create_dir_all(home.work.join("routines/dq")).unwrap();
        std::os::unix::fs::symlink(
            &outside_routine,
            home.work.join("routines/dq/phi-leak.json"),
        )
        .unwrap();
        let sym_local = home.run_on(
            &server,
            &["run", "dq/phi-leak", "--text", "Patient Jane Doe"],
            b"",
        );
        assert!(!sym_local.status.success(), "{sym_local:?}");
        assert_eq!(support::reported(&sym_local), "local.toolbox");
        assert_eq!(server.count(), 0);
    }

    // (c) Ambiguity across two installed trusted packs (`std` + `corp`) fails closed with structured JSON.
    {
        let home = EnvHome::new();
        let src_std = home.work.join("src-std");
        let src_corp = home.work.join("src-corp");
        write_local_pack_dir(&src_std, "std");
        write_local_pack_dir(&src_corp, "corp");
        assert!(
            home.run(&["routine", "add", "std", src_std.to_str().unwrap()])
                .status
                .success()
        );
        assert!(
            home.run(&["routine", "add", "corp", src_corp.to_str().unwrap()])
                .status
                .success()
        );
        let amb = home.run_on(
            &server,
            &["run", "dq/phi-leak", "--text", "Patient Jane Doe", "--json"],
            b"",
        );
        assert_eq!(amb.status.code(), Some(2), "{amb:?}");
        assert!(amb.stdout.is_empty());
        assert_eq!(support::reported(&amb), "usage.name");
        assert_eq!(server.count(), 0);
        let stderr = String::from_utf8_lossy(&amb.stderr);
        let json_line = stderr
            .lines()
            .find_map(|line| serde_json::from_str::<Value>(line).ok())
            .expect("expected structured JSON error on stderr");
        let ids: Vec<&str> = json_line["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["id"].as_str())
            .collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&"std:dq/phi-leak"), "{json_line}");
        assert!(ids.contains(&"corp:dq/phi-leak"), "{json_line}");
    }

    // (d) Rollback when `trust.json` save fails (read-only XDG_CONFIG_HOME/thinkthen) on both fresh install and upgrade.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        // Fresh install rollback -> zero files left in packs cache.
        let home = EnvHome::new();
        let src = home.work.join("src-fresh");
        write_local_pack_dir(&src, "std");
        let cfg_dir = home.config.join("thinkthen");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::set_permissions(&cfg_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let fresh_fail = home.run(&["routine", "add", "std", src.to_str().unwrap()]);
        std::fs::set_permissions(&cfg_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!fresh_fail.status.success(), "{fresh_fail:?}");
        assert_no_published_packs(&home);

        // Upgrade rollback -> previously working `std` pack remains intact and verifiable.
        let home = EnvHome::new();
        let src_v1 = home.work.join("src-v1");
        write_local_pack_dir(&src_v1, "std");
        assert!(
            home.run(&["routine", "add", "std", src_v1.to_str().unwrap()])
                .status
                .success()
        );
        let src_v2 = home.work.join("src-v2");
        write_local_pack_dir(&src_v2, "std");
        std::fs::write(
            src_v2.join("dq/phi-leak.json"),
            phi_routine_json().replace("Detect identifying", "Updated identifying"),
        )
        .unwrap();
        let cfg_dir = home.config.join("thinkthen");
        std::fs::set_permissions(&cfg_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let remove_fail = home.run(&["routine", "remove", "std"]);
        assert!(!remove_fail.status.success(), "{remove_fail:?}");
        assert_kept_after_trust_refusal(&home, &remove_fail);
        let upgrade_fail = home.run(&["routine", "add", "std", src_v2.to_str().unwrap()]);
        std::fs::set_permissions(&cfg_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!upgrade_fail.status.success(), "{upgrade_fail:?}");
        assert_kept_after_trust_refusal(&home, &upgrade_fail);
        // Previous working pack must still verify cleanly!
        let still_ok = home.run(&["routine", "verify", "std"]);
        assert_eq!(still_ok.status.code(), Some(0), "{still_ok:?}");

        // With trust writable again, the same upgrade replaces the pack and leaves nothing behind.
        let upgraded = home.run(&["routine", "add", "std", src_v2.to_str().unwrap()]);
        assert_eq!(upgraded.status.code(), Some(0), "{upgraded:?}");
        let installed = home.packs_cache().join("std/dq/phi-leak.json");
        assert!(
            std::fs::read_to_string(installed)
                .unwrap()
                .contains("Updated identifying")
        );
        assert_eq!(std::fs::read_dir(home.packs_cache()).unwrap().count(), 1);
    }
}

/// The refusal came from saving trust, not from moving the pack, which is back and read-only.
#[cfg(unix)]
fn assert_kept_after_trust_refusal(home: &EnvHome, refused: &std::process::Output) {
    use std::os::unix::fs::PermissionsExt;
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        !stderr.contains(home.packs_cache().to_str().unwrap()),
        "{stderr}"
    );
    let pack = std::fs::metadata(home.packs_cache().join("std")).unwrap();
    assert_eq!(pack.permissions().mode() & 0o777, 0o500);
    assert_eq!(std::fs::read_dir(home.packs_cache()).unwrap().count(), 1);
}

#[test]
fn routine_run_field_remapping_and_fail_closed_guards() {
    let home = EnvHome::new();
    let src = home.work.join("std-src");
    write_local_pack_dir(&src, "std");
    assert!(
        home.run(&["routine", "add", "std", src.to_str().unwrap()])
            .status
            .success()
    );

    let server = Loopback::answering(|body| {
        let prompt = body.to_string();
        let prob = if prompt.contains("Patient Jane Doe") {
            0.92
        } else {
            0.08
        };
        json!({"type": "noul", "noul": prob})
    })
    .unwrap();

    // 1. `--field /clinical_note` remaps `/clinical_note` into `/text` and NEVER judges `/text`.
    let records_path = home.work.join("notes.jsonl");
    std::fs::write(
        &records_path,
        concat!(
            "{\"id\":\"r1\",\"text\":\"clean benign note\",\"clinical_note\":\"Patient Jane Doe, DOB 1961-04-02\"}\n",
            "{\"id\":\"r2\",\"text\":\"clean benign note\"}\n",
            "{\"id\":\"r3\",\"text\":\"clean benign note\",\"clinical_note\":\"   \"}\n",
        ),
    )
    .unwrap();
    let out = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            "--field",
            "/clinical_note",
            "--json",
            records_path.to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(out.status.code(), Some(6), "{out:?}");
    assert_eq!(server.count(), 1, "only row r1 should hit the backend");
    let first_body = String::from_utf8_lossy(&server.requests()[0].body).into_owned();
    assert!(
        first_body.contains("Patient Jane Doe"),
        "backend request must contain remapped /clinical_note: {first_body}"
    );
    assert!(
        !first_body.contains("clean benign note"),
        "backend request must NOT leak /text when --field /clinical_note is set: {first_body}"
    );

    let rows: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert_eq!(rows[0]["id"], "r1");
    assert_eq!(rows[0]["status"], "answered");
    assert_eq!(rows[0]["answer"], true);
    assert_eq!(rows[0]["item"]["text"], "clean benign note");
    assert_eq!(
        rows[0]["item"]["clinical_note"],
        "Patient Jane Doe, DOB 1961-04-02"
    );
    assert_eq!(rows[1]["id"], "r2");
    assert_eq!(rows[1]["status"], "failed");
    assert_eq!(rows[1]["error"]["code"], "record.missing");
    assert_eq!(rows[2]["id"], "r3");
    assert_eq!(rows[2]["status"], "failed");
    assert_eq!(rows[2]["error"]["code"], "record.empty");

    // 2. `THINKTHEN_FIELD=/clinical_note` applies the same remapping.
    let single_path = home.work.join("single.jsonl");
    std::fs::write(
        &single_path,
        "{\"id\":\"env1\",\"text\":\"clean benign note\",\"clinical_note\":\"Patient Jane Doe\"}\n",
    )
    .unwrap();
    let before_env = server.count();
    let env_out = home
        .cmd()
        .env("THINKTHEN_FIELD", "/clinical_note")
        .env("THINKTHEN_API_KEY", loopback::KEY)
        .args([
            "run",
            "std:dq/phi-leak",
            "--backend",
            "systemone",
            "--url",
            server.base(),
            "--json",
            single_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(env_out.status.code(), Some(0), "{env_out:?}");
    assert_eq!(server.count(), before_env + 1);
    let env_body = String::from_utf8_lossy(&server.requests()[before_env].body).into_owned();
    assert!(env_body.contains("Patient Jane Doe"), "{env_body}");
    assert!(!env_body.contains("clean benign note"), "{env_body}");
    let env_row: Value = serde_json::from_slice(&env_out.stdout).unwrap();
    assert_eq!(env_row["answer"], true);

    // 3. Multi-field routine without a single scalar text_field fails closed with zero requests.
    let multi_path = home.work.join("verify-claim.json");
    std::fs::write(
        &multi_path,
        json!({
            "schema_version": 1,
            "name": "dq/verify-claim",
            "description": "Verify whether a claim is supported by a quote.",
            "tags": ["dq"],
            "input": {
                "text_field": "/quote",
                "required_fields": ["/claim", "/quote"],
                "optional_fields": []
            },
            "step": {
                "fields": ["/claim", "/quote"],
                "question": {
                    "function": "decide",
                    "question": "Does the quote support the claim?"
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let before_guards = server.count();
    let multi_refused = home.run_on(
        &server,
        &[
            "run",
            "./verify-claim.json",
            "--field",
            "/quote",
            single_path.to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(multi_refused.status.code(), Some(2), "{multi_refused:?}");
    assert_eq!(support::reported(&multi_refused), "usage.option");

    // 4. Repeated `--field` fails closed with zero requests.
    let repeated_refused = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            "--field",
            "/clinical_note",
            "--field",
            "/text",
            single_path.to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(
        repeated_refused.status.code(),
        Some(2),
        "{repeated_refused:?}"
    );
    assert_eq!(support::reported(&repeated_refused), "usage.option");

    // 5. `--text` + `--field` fails closed with zero requests.
    let text_field_refused = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            "--text",
            "Patient Jane Doe",
            "--field",
            "/clinical_note",
        ],
        b"",
    );
    assert_eq!(
        text_field_refused.status.code(),
        Some(2),
        "{text_field_refused:?}"
    );
    assert_eq!(support::reported(&text_field_refused), "usage.option");

    // 6. Root pointer `--field ""` fails closed with zero requests.
    let root_refused = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            "--field",
            "",
            single_path.to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(root_refused.status.code(), Some(2), "{root_refused:?}");
    assert_eq!(support::reported(&root_refused), "usage.option");

    assert_eq!(
        server.count(),
        before_guards,
        "all fail-closed --field rejections must send zero backend requests"
    );
}

#[test]
fn offline_embedded_std_install_xdg_data_home_and_remote_hint() {
    let home = EnvHome::new();

    // 1. `thinkthen routine add std` installs 100% offline with zero network calls into XDG_DATA_HOME.
    let add = home.run(&["routine", "add", "std", "--json"]);
    assert_eq!(add.status.code(), Some(0), "{add:?}");
    let receipt: Value = serde_json::from_slice(&add.stdout).unwrap();
    assert_eq!(receipt["alias"], "std");
    assert_eq!(receipt["origin"], "embedded:std-0.3.1");
    let installed_routines = receipt["routines"].as_array().unwrap();
    assert_eq!(
        installed_routines.len(),
        18,
        "embedded std pack must install all 18 routines: {receipt}"
    );
    for required in [
        "std:dq/phi-leak",
        "std:dq/hedge-stored-definite",
        "std:dq/unit-scale-mismatch",
        "std:dq/diagnosis-specificity",
        "std:dq/negated-stored-present",
    ] {
        assert!(
            installed_routines
                .iter()
                .any(|v| v.as_str() == Some(required)),
            "embedded std pack must include {required}: {receipt}"
        );
    }
    assert!(
        home.packs_cache().join("std/dq/phi-leak.json").is_file(),
        "installed pack must live under $XDG_DATA_HOME/thinkthen/packs/std"
    );
    assert!(
        !home.cache.join("thinkthen/packs").exists(),
        "installed packs must not be written under $XDG_CACHE_HOME"
    );

    // 2. Installed embedded pack verifies and runs cleanly.
    let verified = home.run(&["routine", "verify", "std"]);
    assert_eq!(verified.status.code(), Some(0), "{verified:?}");

    let server = Loopback::noul(0.93).unwrap();
    let run_out = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            "--text",
            "Patient Jane Doe, DOB 1961-04-02",
            "--json",
        ],
        b"",
    );
    assert_eq!(run_out.status.code(), Some(0), "{run_out:?}");
    let row: Value = serde_json::from_slice(&run_out.stdout).unwrap();
    assert_eq!(row["answer"], true);
    assert_eq!(row["source"]["routine_id"], "std:dq/phi-leak");

    // 3. Remote download failure includes actionable offline install hint.
    let broken_server = Loopback::start(|_| Reply::json(503, &json!({"error": "down"}))).unwrap();
    let bad_url = format!("{}/std-0.3.1.zip", broken_server.base());
    let dummy_sha = format!("sha256:{}", "a".repeat(64));
    let failed = home.run(&["routine", "add", "remote", &bad_url, "--sha256", &dummy_sha]);
    assert!(!failed.status.success(), "{failed:?}");
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(
        stderr.contains("thinkthen routine add std"),
        "expected offline install hint in remote download error: {stderr}"
    );
}

#[test]
fn toolbox_isolation_from_broken_trust_bare_ambiguity_and_verify_lock_parity() {
    let server = Loopback::noul(0.91).unwrap();

    // 1. Broken trust.json MUST NOT break a valid 0.3.0 ./thinkthen.json toolbox run!
    {
        let home = EnvHome::new();
        std::fs::create_dir_all(home.config.join("thinkthen")).unwrap();
        std::fs::write(home.trust_path(), "{ malformed trust.json !!!").unwrap();
        std::fs::write(
            home.work.join("thinkthen.json"),
            json!({
                "entries": {
                    "ready": {
                        "question": {
                            "function": "decide",
                            "question": "Is this ready?"
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let out = home.run_on(
            &server,
            &["run", "ready", "--text", "All checks green", "--json"],
            b"",
        );
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let row: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(row["answer"], true);
    }

    // 2. Bare NAME matching BOTH ./thinkthen.json toolbox AND a trusted routine fails closed
    //    on ambiguity naming both candidates and sending zero backend requests!
    {
        let home = EnvHome::new();
        let src = home.work.join("src-pack");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(
            src.join("thinkthen-pack.json"),
            pack_manifest_json("custom"),
        )
        .unwrap();
        std::fs::write(
            src.join("ready.json"),
            json!({
                "schema_version": 1,
                "name": "ready",
                "description": "Routine named ready.",
                "input": { "text_field": "/text", "required_fields": ["/text"] },
                "step": {
                    "question": {
                        "function": "decide",
                        "question": "Is this ready?",
                        "field": "/text"
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        assert!(
            home.run(&["routine", "add", "custom", src.to_str().unwrap()])
                .status
                .success()
        );
        std::fs::write(
            home.work.join("thinkthen.json"),
            json!({
                "entries": {
                    "ready": {
                        "question": {
                            "function": "decide",
                            "question": "Is this toolbox entry ready?"
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let before = server.count();
        let amb = home.run_on(&server, &["run", "ready", "--text", "hello", "--json"], b"");
        assert_eq!(amb.status.code(), Some(2), "{amb:?}");
        assert!(amb.stdout.is_empty());
        assert_eq!(support::reported(&amb), "usage.name");
        assert_eq!(
            server.count(),
            before,
            "bare toolbox/routine ambiguity must send zero requests"
        );
        let stderr = String::from_utf8_lossy(&amb.stderr);
        let json_line = stderr
            .lines()
            .find_map(|line| serde_json::from_str::<Value>(line).ok())
            .unwrap_or_else(|| panic!("expected structured ambiguity JSON on stderr:\n{stderr}"));
        let kinds: Vec<&str> = json_line["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["kind"].as_str())
            .collect();
        assert!(kinds.contains(&"toolbox"), "{json_line}");
        assert!(kinds.contains(&"pack"), "{json_line}");
    }

    // 3. `thinkthen routine verify <dir>` rejects `name`/path mismatch just like `lock`!
    {
        let home = EnvHome::new();
        let pack_dir = home.work.join("bad-pack");
        std::fs::create_dir_all(pack_dir.join("dq")).unwrap();
        std::fs::write(
            pack_dir.join("dq/wrong-path.json"),
            phi_routine_json(), // declares `"name": "dq/phi-leak"` != `"dq/wrong-path"`
        )
        .unwrap();

        let verify = home.run(&["routine", "verify", pack_dir.to_str().unwrap()]);
        assert_eq!(verify.status.code(), Some(2), "{verify:?}");
        let verify_err = String::from_utf8_lossy(&verify.stderr);
        assert!(
            verify_err.contains("dq/phi-leak") && verify_err.contains("dq/wrong-path"),
            "verify must clearly report name/path mismatch: {verify_err}"
        );

        let lock = home.run(&["routine", "lock", pack_dir.to_str().unwrap()]);
        assert_eq!(lock.status.code(), Some(2), "{lock:?}");
        let lock_err = String::from_utf8_lossy(&lock.stderr);
        assert!(
            lock_err.contains("dq/phi-leak") && lock_err.contains("dq/wrong-path"),
            "lock must reject the same mismatch: {lock_err}"
        );
    }
}

#[test]
fn routine_csv_table_input_save_run_audit_and_dry_run_preview() {
    let home = EnvHome::new();
    let add = home.run(&["routine", "add", "std"]);
    assert_eq!(add.status.code(), Some(0), "{add:?}");

    let server = Loopback::answering(|body| {
        let prompt = body.to_string();
        if body["criteria"].get("supports").is_some() {
            if prompt.contains("confirmed") {
                json!({"type": "choice", "probabilities": {"supports": 0.92, "contradicts": 0.04, "not_mentioned": 0.04}})
            } else {
                json!({"type": "choice", "probabilities": {"supports": 0.05, "contradicts": 0.05, "not_mentioned": 0.90}})
            }
        } else {
            let prob = if prompt.contains("Jane Doe") {
                0.94
            } else {
                0.06
            };
            json!({"type": "noul", "noul": prob})
        }
    })
    .unwrap();

    // 1. CSV input (`tickets.csv --column note --into flag`) works on `std:dq/phi-leak`!
    let tickets_csv = home.work.join("tickets.csv");
    std::fs::write(
        &tickets_csv,
        "ticket_id,note\nT1,\"Patient Jane Doe, DOB 1961-04-02\"\nT2,\"Routine lab follow-up\"\n",
    )
    .unwrap();
    let csv_out_path = home.work.join("tickets_flagged.csv");
    let csv_run = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            tickets_csv.to_str().unwrap(),
            "--column",
            "note",
            "--into",
            "flag",
            "--output",
            csv_out_path.to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(csv_run.status.code(), Some(0), "{csv_run:?}");
    let written = std::fs::read_to_string(&csv_out_path).unwrap();
    let lines: Vec<&str> = written.lines().collect();
    assert_eq!(lines.len(), 3, "{written}");
    assert_eq!(lines[0], "ticket_id,note,flag");
    assert!(lines[1].ends_with(",TRUE"), "{written}");
    assert!(lines[2].ends_with(",FALSE"), "{written}");

    // 1b. Multi-field routine on CSV matches required_fields columns automatically!
    let claims_csv = home.work.join("claims.csv");
    std::fs::write(
        &claims_csv,
        "id,claim,quote\n1,\"Dose confirmed\",\"The physician confirmed 50mg daily.\"\n2,\"No allergy\",\"Chart pending review.\"\n",
    )
    .unwrap();
    let claims_out = home.work.join("claims_checked.csv");
    let multi_csv = home.run_on(
        &server,
        &[
            "run",
            "std:dq/verify-claim",
            claims_csv.to_str().unwrap(),
            "--into",
            "supported",
            "--output",
            claims_out.to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(multi_csv.status.code(), Some(0), "{multi_csv:?}");
    let claims_written = std::fs::read_to_string(&claims_out).unwrap();
    let claims_lines: Vec<&str> = claims_written.lines().collect();
    assert_eq!(claims_lines[0], "id,claim,quote,supported");
    assert!(claims_lines[1].ends_with(",supports"), "{claims_written}");
    assert!(
        claims_lines[2].ends_with(",not_mentioned"),
        "{claims_written}"
    );

    // 2. `--save-run` on single-step `std:dq/phi-leak` produces a valid saved run accepted by `thinkthen audit`!
    let eval_jsonl = home.work.join("eval.jsonl");
    std::fs::write(
        &eval_jsonl,
        concat!(
            "{\"id\":\"c1\",\"text\":\"Patient Jane Doe, DOB 1961-04-02\"}\n",
            "{\"id\":\"c2\",\"text\":\"Routine lab follow-up\"}\n",
        ),
    )
    .unwrap();
    let manifest_path = home.work.join("phi-run.json");
    let saved = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            eval_jsonl.to_str().unwrap(),
            "--json",
            "--save-run",
            manifest_path.to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(saved.status.code(), Some(0), "{saved:?}");
    let rows_path = home.work.join("phi-rows.jsonl");
    std::fs::write(&rows_path, &saved.stdout).unwrap();
    let manifest: Value = serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    assert_eq!(manifest["version"], 2);
    assert_eq!(manifest["expected_cases"], json!(["c1", "c2"]));
    assert!(manifest["service_identity"].is_object());
    assert!(
        manifest["input_representation"]
            .as_str()
            .unwrap()
            .contains("std:dq/phi-leak")
    );

    // Build reviewed labels via `thinkthen call` `labels` operation, then grade with `thinkthen audit`.
    let label_req = json!({
        "operation": "labels",
        "question": manifest["question"],
        "answers": [
            {"id": "c1", "answer": true},
            {"id": "c2", "answer": false}
        ]
    });
    let label_req_path = home.work.join("label-req.json");
    std::fs::write(&label_req_path, label_req.to_string()).unwrap();
    let labelled = home.run(&["call", label_req_path.to_str().unwrap()]);
    assert_eq!(labelled.status.code(), Some(0), "{labelled:?}");
    let labels_val: Value = serde_json::from_slice(&labelled.stdout).unwrap();
    let key_text: String = labels_val["labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| format!("{entry}\n"))
        .collect();
    let key_path = home.work.join("gold.jsonl");
    std::fs::write(&key_path, key_text).unwrap();

    let audited = home.run(&[
        "audit",
        rows_path.to_str().unwrap(),
        "--manifest",
        manifest_path.to_str().unwrap(),
        "--key",
        key_path.to_str().unwrap(),
    ]);
    assert_eq!(audited.status.code(), Some(0), "{audited:?}");
    let audit_report: Value = serde_json::from_slice(&audited.stdout).unwrap();
    assert_eq!(audit_report["counts"]["expected_cases"], 2);
    assert_eq!(audit_report["counts"]["correct"], 2);
    assert_eq!(audit_report["counts"]["wrong"], 0);

    // 2b. `--save-run` on a multi-step routine fails closed with exit 2 and zero requests.
    let multi_step = home.work.join("gated.json");
    std::fs::write(
        &multi_step,
        json!({
            "schema_version": 1,
            "name": "dq/gated",
            "description": "Two-step gated check.",
            "input": { "text_field": "/text", "required_fields": ["/text"] },
            "steps": [
                {
                    "name": "flag",
                    "question": { "function": "decide", "question": "Flag?", "field": "/text" }
                },
                {
                    "name": "kind",
                    "when": { "step": "flag", "answer": true },
                    "question": { "function": "choose", "question": "Kind?", "choices": ["a", "b"], "field": "/text" }
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let before_refuse = server.count();
    let multi_save_refused = home.run_on(
        &server,
        &[
            "run",
            "./gated.json",
            eval_jsonl.to_str().unwrap(),
            "--save-run",
            home.work.join("never.json").to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(
        multi_save_refused.status.code(),
        Some(2),
        "{multi_save_refused:?}"
    );
    assert_eq!(server.count(), before_refuse);

    // 3. `--dry-run` (human and `--json`) reports item count, distinct count, worst-case asks,
    //    and estimated cost from config.json with ZERO backend requests and NO API key!
    let dry_jsonl = home.work.join("dry.jsonl");
    std::fs::write(
        &dry_jsonl,
        concat!(
            "{\"id\":\"1\",\"text\":\"duplicate note\"}\n",
            "{\"id\":\"2\",\"text\":\"duplicate note\"}\n",
            "{\"id\":\"3\",\"text\":\"unique note\"}\n",
            "{\"id\":\"4\",\"text\":\"   \"}\n",
        ),
    )
    .unwrap();
    let before_dry = server.count();

    // Unpriced by default (no config.json prices, no API key set!).
    let dry_unpriced = home.run(&[
        "run",
        "std:dq/phi-leak",
        dry_jsonl.to_str().unwrap(),
        "--dry-run",
        "--json",
        "--max-asks-per-record",
        "4",
        "--max-requests",
        "10",
    ]);
    assert_eq!(dry_unpriced.status.code(), Some(0), "{dry_unpriced:?}");
    let dry_json: Value = serde_json::from_slice(&dry_unpriced.stdout).unwrap();
    assert_eq!(dry_json["dry_run"], true);
    assert_eq!(dry_json["routine_id"], "std:dq/phi-leak");
    assert_eq!(dry_json["items"], 4);
    assert_eq!(dry_json["valid_items"], 3);
    assert_eq!(dry_json["invalid_items"], 1);
    assert_eq!(dry_json["distinct"], true);
    assert_eq!(dry_json["distinct_items"], 2);
    assert_eq!(dry_json["worst_case_asks_per_item"], 1);
    assert_eq!(dry_json["worst_case_asks"], 2);
    assert_eq!(dry_json["max_asks_per_record"], 4);
    assert_eq!(dry_json["max_requests"], 10);
    assert_eq!(dry_json["pricing"], "unpriced");
    assert!(dry_json["estimated_cost_usd"].is_null());

    // Configured price_per_call in config.json produces exact USD estimate in both JSON and human output!
    std::fs::create_dir_all(home.config.join("thinkthen")).unwrap();
    std::fs::write(
        home.config.join("thinkthen/config.json"),
        json!({
            "backends": {
                "systemone": {
                    "price_per_call": 0.0025
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let dry_priced = home.run(&[
        "run",
        "std:dq/phi-leak",
        dry_jsonl.to_str().unwrap(),
        "--dry-run",
        "--json",
    ]);
    assert_eq!(dry_priced.status.code(), Some(0), "{dry_priced:?}");
    let dry_priced_json: Value = serde_json::from_slice(&dry_priced.stdout).unwrap();
    assert_eq!(dry_priced_json["pricing"], "per_call");
    let cost = dry_priced_json["estimated_cost_usd"].as_f64().unwrap();
    assert!((cost - 0.005).abs() < 1e-9, "expected $0.005, got {cost}");

    // Human summary on CSV input with `--column note` also works with zero backend calls!
    let dry_csv_human = home.run(&[
        "run",
        "std:dq/phi-leak",
        tickets_csv.to_str().unwrap(),
        "--column",
        "note",
        "--dry-run",
    ]);
    assert_eq!(dry_csv_human.status.code(), Some(0), "{dry_csv_human:?}");
    let human = String::from_utf8_lossy(&dry_csv_human.stdout);
    assert!(human.contains("dry-run: std:dq/phi-leak"), "{human}");
    assert!(human.contains("items: 2"), "{human}");
    assert!(human.contains("worst-case asks: 2"), "{human}");
    assert!(human.contains("$0.005000"), "{human}");

    assert_eq!(
        server.count(),
        before_dry,
        "--dry-run must send zero backend requests"
    );
}

#[test]
fn routine_csv_gated_when_skipped_cells_stay_empty_and_filter_pipeline_keeps_rows() {
    let home = EnvHome::new();
    let add = home.run(&[
        "routine",
        "add",
        "std",
        "--sha256",
        "9ffa5f5f87417e44b00cd3215c15687638a965632672e5373fd0563c30691a51",
        "--json",
    ]);
    assert_eq!(add.status.code(), Some(0), "{add:?}");
    let add_receipt: Value = serde_json::from_slice(&add.stdout).unwrap();
    assert_eq!(add_receipt["origin"], "embedded:std-0.3.1");

    // 1. Gated multi-step `std:dq/negated-stored-present` with `--details`:
    //    - Row 1: flagged -> `why` runs and answers `"negated"`.
    //    - Row 2: unflagged -> `why` is skipped by `when`, so ALL `why*` cells MUST be empty.
    //    - Row 3: blank required `quote` -> fails locally with `record.empty` and sends 0 requests.
    let flag_asks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let why_asks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let flag_asks_cb = std::sync::Arc::clone(&flag_asks);
    let why_asks_cb = std::sync::Arc::clone(&why_asks);
    let gated_server = Loopback::answering(move |body| {
        let prompt = body.to_string();
        if body["criteria"].get("negated").is_some() {
            why_asks_cb.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            json!({
                "type": "choice",
                "probabilities": {
                    "negated": 0.91,
                    "family_history": 0.03,
                    "historical": 0.03,
                    "hypothetical": 0.03
                }
            })
        } else {
            flag_asks_cb.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let prob = if prompt.contains("No evidence of melanoma") {
                0.95
            } else {
                0.05
            };
            json!({"type": "noul", "noul": prob})
        }
    })
    .unwrap();

    let gated_csv = home.work.join("negations.csv");
    std::fs::write(
        &gated_csv,
        concat!(
            "quote,finding,stored_status\n",
            "\"No evidence of melanoma on biopsy.\",melanoma,present\n",
            "\"Biopsy confirms invasive melanoma.\",melanoma,present\n",
            "\"   \",melanoma,present\n",
        ),
    )
    .unwrap();
    let gated_out = home.work.join("negations_out.csv");
    let gated_run = home.run_on(
        &gated_server,
        &[
            "run",
            "std:dq/negated-stored-present",
            gated_csv.to_str().unwrap(),
            "--details",
            "--output",
            gated_out.to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(gated_run.status.code(), Some(6), "{gated_run:?}");
    assert_eq!(
        flag_asks.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "flag step must ask only the 2 non-empty rows (0 for blank row 3)"
    );
    assert_eq!(
        why_asks.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "why step must ask only flagged row 1 (0 for unflagged row 2 and blank row 3)"
    );

    let mut rdr = csv::Reader::from_path(&gated_out).unwrap();
    let headers: Vec<String> = rdr.headers().unwrap().iter().map(str::to_owned).collect();
    let col = |name: &str| {
        headers
            .iter()
            .position(|h| h == name)
            .unwrap_or_else(|| panic!("missing column {name} in {headers:?}"))
    };
    let rows: Vec<csv::StringRecord> = rdr.records().map(Result::unwrap).collect();
    assert_eq!(rows.len(), 3, "{rows:?}");

    // Row 1: flagged -> both `flag` and `why` answered.
    assert_eq!(&rows[0][col("flag")], "TRUE");
    assert_eq!(&rows[0][col("flag_status")], "answered");
    assert_eq!(&rows[0][col("why")], "negated");
    assert_eq!(&rows[0][col("why_status")], "answered");

    // Row 2: unflagged -> `why` skipped; every `why*` cell MUST be empty (never "answered").
    assert_eq!(&rows[1][col("flag")], "FALSE");
    assert_eq!(&rows[1][col("flag_status")], "answered");
    for skipped_col in [
        "why",
        "why_status",
        "why_probability",
        "why_error",
        "why_detail",
        "why_source",
    ] {
        assert_eq!(
            &rows[1][col(skipped_col)],
            "",
            "skipped gated step column `{skipped_col}` must stay empty, got {:?}",
            &rows[1][col(skipped_col)]
        );
    }

    // Row 3: blank required field -> failed locally with `record.empty`.
    assert_eq!(&rows[2][col("flag")], "");
    assert_eq!(&rows[2][col("flag_status")], "failed");
    assert!(
        rows[2][col("flag_error")].starts_with("record.empty:"),
        "expected record.empty error, got {:?}",
        &rows[2][col("flag_error")]
    );
    assert_eq!(&rows[2][col("why_status")], "failed");
    assert!(
        rows[2][col("why_error")].starts_with("record.empty:"),
        "expected record.empty error on why, got {:?}",
        &rows[2][col("why_error")]
    );

    // 2a. `FilterPipeline` (`filter -> choose`) on CSV keeps surviving rows with their chosen label!
    let filter_choose = home.work.join("filter-choose.json");
    std::fs::write(
        &filter_choose,
        json!({
            "schema_version": 1,
            "name": "triage/filter-choose",
            "description": "Keep urgent tickets and choose the owning queue.",
            "row_cardinality": "filter",
            "input": { "text_field": "/text", "required_fields": ["/text"] },
            "steps": [
                {
                    "name": "urgent",
                    "question": { "function": "filter", "question": "Is this urgent?", "field": "/text" }
                },
                {
                    "name": "queue",
                    "question": {
                        "function": "choose",
                        "question": "Which queue?",
                        "choices": ["billing", "clinical"],
                        "field": "/text"
                    }
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let pipe_server = Loopback::answering(|body| {
        let prompt = body.to_string();
        if body["criteria"].get("billing").is_some() {
            if prompt.contains("invoice") {
                json!({"type": "choice", "probabilities": {"billing": 0.92, "clinical": 0.08}})
            } else {
                json!({"type": "choice", "probabilities": {"billing": 0.08, "clinical": 0.92}})
            }
        } else if prompt.contains("NEGATED") {
            json!({"type": "noul", "noul": 0.94})
        } else if prompt.contains("AFFIRMED") {
            // For filter -> decide: step 1 filter asks "Is this clinical?", step 2 asks "Is it negated?"
            if prompt.contains("Is this clinical?") {
                json!({"type": "noul", "noul": 0.94})
            } else {
                json!({"type": "noul", "noul": 0.06})
            }
        } else if prompt.contains("URGENT") {
            json!({"type": "noul", "noul": 0.93})
        } else {
            json!({"type": "noul", "noul": 0.07})
        }
    })
    .unwrap();

    let triage_csv = home.work.join("triage.csv");
    std::fs::write(
        &triage_csv,
        concat!(
            "id,note\n",
            "1,\"URGENT biopsy alert\"\n",
            "2,\"routine newsletter\"\n",
            "3,\"URGENT invoice failure\"\n",
        ),
    )
    .unwrap();
    let triage_out = home.work.join("triage_out.csv");
    let fc_run = home.run_on(
        &pipe_server,
        &[
            "run",
            "./filter-choose.json",
            triage_csv.to_str().unwrap(),
            "--column",
            "note",
            "--into",
            "queue",
            "--output",
            triage_out.to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(fc_run.status.code(), Some(0), "{fc_run:?}");
    let mut fc_rdr = csv::Reader::from_path(&triage_out).unwrap();
    let fc_rows: Vec<csv::StringRecord> = fc_rdr.records().map(Result::unwrap).collect();
    assert_eq!(fc_rows.len(), 2, "must keep both urgent rows: {fc_rows:?}");
    assert_eq!(&fc_rows[0][0], "1");
    assert_eq!(&fc_rows[0][2], "clinical");
    assert_eq!(&fc_rows[1][0], "3");
    assert_eq!(&fc_rows[1][2], "billing");

    // 2b. `FilterPipeline` (`filter -> decide`) MUST keep surviving rows even when decide is FALSE!
    let filter_decide = home.work.join("filter-decide.json");
    std::fs::write(
        &filter_decide,
        json!({
            "schema_version": 1,
            "name": "triage/filter-decide",
            "description": "Keep clinical notes and decide whether they are negated.",
            "row_cardinality": "filter",
            "input": { "text_field": "/text", "required_fields": ["/text"] },
            "steps": [
                {
                    "name": "clinical",
                    "question": { "function": "filter", "question": "Is this clinical?", "field": "/text" }
                },
                {
                    "name": "negated",
                    "question": { "function": "decide", "question": "Is it negated?", "field": "/text" }
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let fd_csv = home.work.join("fd.csv");
    std::fs::write(
        &fd_csv,
        concat!(
            "id,note\n",
            "1,\"NEGATED finding\"\n",
            "2,\"parking receipt\"\n",
            "3,\"AFFIRMED finding\"\n",
        ),
    )
    .unwrap();
    let fd_out = home.work.join("fd_out.csv");
    let fd_run = home.run_on(
        &pipe_server,
        &[
            "run",
            "./filter-decide.json",
            fd_csv.to_str().unwrap(),
            "--column",
            "note",
            "--into",
            "negated",
            "--output",
            fd_out.to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(fd_run.status.code(), Some(0), "{fd_run:?}");
    let mut fd_rdr = csv::Reader::from_path(&fd_out).unwrap();
    let fd_rows: Vec<csv::StringRecord> = fd_rdr.records().map(Result::unwrap).collect();
    assert_eq!(
        fd_rows.len(),
        2,
        "must keep both clinical rows including FALSE: {fd_rows:?}"
    );
    assert_eq!(&fd_rows[0][0], "1");
    assert_eq!(&fd_rows[0][2], "TRUE");
    assert_eq!(&fd_rows[1][0], "3");
    assert_eq!(&fd_rows[1][2], "FALSE");
}

#[test]
fn routine_csv_single_step_validation_source_metadata_save_run_and_in_place_safety() {
    let home = EnvHome::new();
    assert!(home.run(&["routine", "add", "std"]).status.success());

    let server = Loopback::answering(|body| {
        let prompt = body.to_string();
        if body["criteria"].get("supports").is_some() {
            json!({
                "type": "choice",
                "probabilities": {
                    "supports": 0.93,
                    "contradicts": 0.04,
                    "not_mentioned": 0.03
                }
            })
        } else {
            let prob = if prompt.contains("Jane Doe") {
                0.94
            } else {
                0.06
            };
            json!({"type": "noul", "noul": prob})
        }
    })
    .unwrap();

    // 1. Single-step multi-field `std:dq/verify-claim` on CSV:
    //    - Blank required `claim` cell fails locally with `record.empty` and sends 0 requests.
    //    - `--details` `_source` cell includes `routine_id` and `routine_hash`.
    let claims_csv = home.work.join("claims_blank.csv");
    std::fs::write(
        &claims_csv,
        concat!(
            "id,claim,quote\n",
            "1,\"Dose confirmed\",\"Physician confirmed 50mg daily.\"\n",
            "2,\"   \",\"Quote without a claim.\"\n",
        ),
    )
    .unwrap();
    let claims_out = home.work.join("claims_details.csv");
    let before_claims = server.count();
    let claims_run = home.run_on(
        &server,
        &[
            "run",
            "std:dq/verify-claim",
            claims_csv.to_str().unwrap(),
            "--into",
            "verdict",
            "--details",
            "--output",
            claims_out.to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(claims_run.status.code(), Some(6), "{claims_run:?}");
    assert_eq!(
        server.count() - before_claims,
        1,
        "blank required CSV cell must fail locally without calling backend"
    );
    let mut rdr = csv::Reader::from_path(&claims_out).unwrap();
    let headers: Vec<String> = rdr.headers().unwrap().iter().map(str::to_owned).collect();
    let col = |name: &str| headers.iter().position(|h| h == name).unwrap();
    let rows: Vec<csv::StringRecord> = rdr.records().map(Result::unwrap).collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(&rows[0][col("verdict")], "supports");
    assert_eq!(&rows[0][col("verdict_status")], "answered");
    let source_json: Value = serde_json::from_str(&rows[0][col("verdict_source")]).unwrap();
    assert_eq!(source_json["routine_id"], "std:dq/verify-claim");
    assert!(
        source_json["routine_hash"]
            .as_str()
            .is_some_and(|h| h.starts_with("sha256:")),
        "expected routine_hash in _source: {source_json}"
    );
    assert_eq!(&rows[1][col("verdict")], "");
    assert_eq!(&rows[1][col("verdict_status")], "failed");
    assert!(
        rows[1][col("verdict_error")].starts_with("record.empty:"),
        "expected record.empty on blank required cell, got {:?}",
        &rows[1][col("verdict_error")]
    );

    // 1b. Duplicate `--column` on multi-field routine fails closed with exit 2 and 0 requests.
    let before_dup = server.count();
    let dup = home.run_on(
        &server,
        &[
            "run",
            "std:dq/verify-claim",
            claims_csv.to_str().unwrap(),
            "--column",
            "claim",
            "--column",
            "claim",
            "--into",
            "verdict",
            "--output",
            home.work.join("dup_out.csv").to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(dup.status.code(), Some(2), "{dup:?}");
    assert_eq!(server.count(), before_dup);

    // 2. CSV `--save-run` on single-step `std:dq/phi-leak`:
    //    - Table output writes a v2 manifest with routine_id/routine_hash.
    //    - `--json --save-run` produces a v2 saved run accepted and graded by `thinkthen audit`.
    let notes_csv = home.work.join("notes.csv");
    std::fs::write(
        &notes_csv,
        "id,note\n1,\"Patient Jane Doe, DOB 1961-04-02\"\n2,\"Routine lab follow-up\"\n",
    )
    .unwrap();
    let table_out = home.work.join("notes_flagged.csv");
    let table_manifest_path = home.work.join("table-run.json");
    let table_saved = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            notes_csv.to_str().unwrap(),
            "--column",
            "note",
            "--into",
            "flag",
            "--output",
            table_out.to_str().unwrap(),
            "--save-run",
            table_manifest_path.to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(table_saved.status.code(), Some(0), "{table_saved:?}");
    let table_manifest: Value =
        serde_json::from_slice(&std::fs::read(&table_manifest_path).unwrap()).unwrap();
    assert_eq!(table_manifest["version"], 2);
    assert_eq!(table_manifest["expected_cases"], json!([1, 2]));
    assert!(
        table_manifest["input_representation"]
            .as_str()
            .is_some_and(|s| s.contains("std:dq/phi-leak") && s.contains("sha256:")),
        "table manifest must include routine_id and routine_hash: {table_manifest}"
    );

    let json_manifest_path = home.work.join("csv-json-run.json");
    let json_saved = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            notes_csv.to_str().unwrap(),
            "--column",
            "note",
            "--json",
            "--save-run",
            json_manifest_path.to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(json_saved.status.code(), Some(0), "{json_saved:?}");
    let json_rows_path = home.work.join("csv-json-rows.jsonl");
    std::fs::write(&json_rows_path, &json_saved.stdout).unwrap();
    let json_manifest: Value =
        serde_json::from_slice(&std::fs::read(&json_manifest_path).unwrap()).unwrap();
    let label_req = json!({
        "operation": "labels",
        "question": json_manifest["question"],
        "answers": [
            {"id": 1, "answer": true},
            {"id": 2, "answer": false}
        ]
    });
    let label_req_path = home.work.join("csv-label-req.json");
    std::fs::write(&label_req_path, label_req.to_string()).unwrap();
    let labelled = home.run(&["call", label_req_path.to_str().unwrap()]);
    assert_eq!(labelled.status.code(), Some(0), "{labelled:?}");
    let labels_val: Value = serde_json::from_slice(&labelled.stdout).unwrap();
    let key_text: String = labels_val["labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| format!("{entry}\n"))
        .collect();
    let key_path = home.work.join("csv-gold.jsonl");
    std::fs::write(&key_path, key_text).unwrap();

    let audited = home.run(&[
        "audit",
        json_rows_path.to_str().unwrap(),
        "--manifest",
        json_manifest_path.to_str().unwrap(),
        "--key",
        key_path.to_str().unwrap(),
    ]);
    assert_eq!(audited.status.code(), Some(0), "{audited:?}");
    let audit_report: Value = serde_json::from_slice(&audited.stdout).unwrap();
    assert_eq!(audit_report["counts"]["expected_cases"], 2);
    assert_eq!(audit_report["counts"]["correct"], 2);
    assert_eq!(audit_report["counts"]["wrong"], 0);

    // 3. `--in-place` non-clobbering backups (`backup.csv`, then `backup-2.csv`) and symlink refusal!
    let in_place_csv = home.work.join("in_place.csv");
    let original_contents = "id,note\n1,\"Patient Jane Doe\"\n2,\"Clean note\"\n";
    std::fs::write(&in_place_csv, original_contents).unwrap();

    let run1 = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            in_place_csv.to_str().unwrap(),
            "--column",
            "note",
            "--into",
            "flag1",
            "--in-place",
        ],
        b"",
    );
    assert_eq!(run1.status.code(), Some(0), "{run1:?}");
    let backup1 = home.work.join("in_place.backup.csv");
    assert_eq!(
        std::fs::read_to_string(&backup1).unwrap(),
        original_contents,
        "first --in-place must create backup.csv with original contents"
    );
    let after_run1 = std::fs::read_to_string(&in_place_csv).unwrap();
    assert!(after_run1.starts_with("id,note,flag1\n"), "{after_run1}");

    let run2 = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            in_place_csv.to_str().unwrap(),
            "--column",
            "note",
            "--into",
            "flag2",
            "--in-place",
        ],
        b"",
    );
    assert_eq!(run2.status.code(), Some(0), "{run2:?}");
    let backup2 = home.work.join("in_place.backup-2.csv");
    assert_eq!(
        std::fs::read_to_string(&backup1).unwrap(),
        original_contents,
        "second --in-place must NOT clobber existing backup.csv"
    );
    assert_eq!(
        std::fs::read_to_string(&backup2).unwrap(),
        after_run1,
        "second --in-place must save prior contents to backup-2.csv"
    );
    let after_run2 = std::fs::read_to_string(&in_place_csv).unwrap();
    assert!(
        after_run2.starts_with("id,note,flag1,flag2\n"),
        "{after_run2}"
    );

    #[cfg(unix)]
    {
        let link_csv = home.work.join("symlinked.csv");
        std::os::unix::fs::symlink(&in_place_csv, &link_csv).unwrap();
        let before_sym = server.count();
        let sym_run = home.run_on(
            &server,
            &[
                "run",
                "std:dq/phi-leak",
                link_csv.to_str().unwrap(),
                "--column",
                "note",
                "--into",
                "flag3",
                "--in-place",
            ],
            b"",
        );
        assert_eq!(sym_run.status.code(), Some(2), "{sym_run:?}");
        assert_eq!(
            server.count(),
            before_sym,
            "--in-place on symlink must fail before sending backend requests"
        );
    }
}

/// Answered rows in a recovery export. At a request limit the export may also hold the
/// refused records that come before a later answered one, so only answers have a fixed count.
fn recovered_answers(export: &Output) -> usize {
    String::from_utf8_lossy(&export.stdout)
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|row| row["status"] == "answered")
        .count()
}

fn recovery_files_in(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".recovery-"))
        })
        .collect()
}

#[test]
fn routine_table_recovery_protects_paid_answers_and_respects_flags() {
    let home = EnvHome::new();
    assert!(home.run(&["routine", "add", "std"]).status.success());

    let server = Loopback::answering(|body| {
        let prompt = body.to_string();
        let prob = if prompt.contains("Jane Doe") {
            0.94
        } else {
            0.06
        };
        json!({"type": "noul", "noul": prob})
    })
    .unwrap();

    let mut twelve_rows = String::from("id,body\n");
    for i in 1..=12 {
        let text = if i % 2 == 1 {
            format!("note {i} Patient Jane Doe")
        } else {
            format!("note {i} routine check")
        };
        twelve_rows.push_str(&format!("{i},\"{text}\"\n"));
    }

    // 1. Limit case: 12 CSV rows with --batch 1 --max-requests 5 exits 5, names recovery file,
    //    and `thinkthen recover` exports exactly 5 answered rows.
    let limit_dir = home.work.join("limit-case");
    std::fs::create_dir_all(&limit_dir).unwrap();
    let limit_csv = limit_dir.join("notes.csv");
    std::fs::write(&limit_csv, &twelve_rows).unwrap();
    let limit_out = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            limit_csv.to_str().unwrap(),
            "--column",
            "body",
            "--into",
            "phi",
            "--batch",
            "1",
            "--max-requests",
            "5",
        ],
        b"",
    );
    assert_eq!(limit_out.status.code(), Some(5), "{limit_out:?}");
    let limit_err = String::from_utf8_lossy(&limit_out.stderr);
    let rec_files = recovery_files_in(&limit_dir);
    assert_eq!(
        rec_files.len(),
        1,
        "expected one default recovery file in {limit_dir:?}, stderr={limit_err}"
    );
    assert!(
        limit_err.contains(&rec_files[0].display().to_string()),
        "stderr must name the recovery file: {limit_err}"
    );
    let recovered = home.run(&["recover", rec_files[0].to_str().unwrap()]);
    assert_eq!(recovered.status.code(), Some(0), "{recovered:?}");
    let recovered_rows: Vec<Value> = String::from_utf8_lossy(&recovered.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(recovered_answers(&recovered), 5, "{recovered_rows:?}");
    for (idx, row) in recovered_rows.iter().enumerate() {
        assert_eq!(row["position"], (idx + 1) as u64);
        if row["status"] == "answered" {
            assert_eq!(row["source"]["routine_id"], "std:dq/phi-leak");
        } else {
            assert_eq!(row["error"]["code"], "local.request-limit", "{row}");
        }
    }
    let summary: Value = serde_json::from_slice(&recovered.stderr).unwrap();
    assert_eq!(summary["admitted"], 12);
    let committed = recovered_rows.len();
    assert_eq!(summary["committed"], committed);
    assert_eq!(summary["complete"], false);
    if committed < 12 {
        assert_eq!(summary["missing_ranges"], json!([[committed + 1, 12]]));
    }

    // 2. Explicit `--recovery keep.rec` creates that file; existing destination and conflict fail before sends.
    let explicit_dir = home.work.join("explicit-case");
    std::fs::create_dir_all(&explicit_dir).unwrap();
    let explicit_csv = explicit_dir.join("notes.csv");
    std::fs::write(&explicit_csv, &twelve_rows).unwrap();
    let keep_rec = explicit_dir.join("keep.rec");
    let explicit_out = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            explicit_csv.to_str().unwrap(),
            "--column",
            "body",
            "--into",
            "phi",
            "--batch",
            "1",
            "--max-requests",
            "5",
            "--recovery",
            keep_rec.to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(explicit_out.status.code(), Some(5), "{explicit_out:?}");
    assert!(keep_rec.is_file(), "expected keep.rec to be created");
    assert!(recovery_files_in(&explicit_dir).is_empty());
    let keep_recovered = home.run(&["recover", keep_rec.to_str().unwrap()]);
    assert_eq!(keep_recovered.status.code(), Some(0), "{keep_recovered:?}");
    assert_eq!(recovered_answers(&keep_recovered), 5, "{keep_recovered:?}");

    let before_existing = server.count();
    let existing_bytes = std::fs::read(&keep_rec).unwrap();
    let existing_err = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            explicit_csv.to_str().unwrap(),
            "--column",
            "body",
            "--into",
            "phi",
            "--recovery",
            keep_rec.to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(existing_err.status.code(), Some(5), "{existing_err:?}");
    assert_eq!(
        server.count(),
        before_existing,
        "existing --recovery must fail before sending"
    );
    assert_eq!(std::fs::read(&keep_rec).unwrap(), existing_bytes);

    let conflict = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            explicit_csv.to_str().unwrap(),
            "--column",
            "body",
            "--into",
            "phi",
            "--recovery",
            explicit_dir.join("conflict.rec").to_str().unwrap(),
            "--no-recovery",
        ],
        b"",
    );
    assert_eq!(conflict.status.code(), Some(2), "{conflict:?}");
    assert_eq!(server.count(), before_existing);

    // 3. Success leaves no recovery file (both default and explicit --recovery).
    let ok_dir = home.work.join("ok-case");
    std::fs::create_dir_all(&ok_dir).unwrap();
    let ok_csv = ok_dir.join("small.csv");
    std::fs::write(&ok_csv, "id,body\n1,\"Patient Jane Doe\"\n2,\"Routine\"\n").unwrap();
    let ok_default = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            ok_csv.to_str().unwrap(),
            "--column",
            "body",
            "--into",
            "phi",
            "--output",
            ok_dir.join("out1.csv").to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(ok_default.status.code(), Some(0), "{ok_default:?}");
    assert!(recovery_files_in(&ok_dir).is_empty());

    let gone_rec = ok_dir.join("gone.rec");
    let ok_explicit = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            ok_csv.to_str().unwrap(),
            "--column",
            "body",
            "--into",
            "phi",
            "--output",
            ok_dir.join("out2.csv").to_str().unwrap(),
            "--recovery",
            gone_rec.to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(ok_explicit.status.code(), Some(0), "{ok_explicit:?}");
    assert!(
        !gone_rec.exists(),
        "successful run must discard explicit recovery file"
    );

    // 4. `--no-recovery` leaves no recovery file even when hitting the request limit.
    let norec_dir = home.work.join("norec-case");
    std::fs::create_dir_all(&norec_dir).unwrap();
    let norec_csv = norec_dir.join("notes.csv");
    std::fs::write(&norec_csv, &twelve_rows).unwrap();
    let norec = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            norec_csv.to_str().unwrap(),
            "--column",
            "body",
            "--into",
            "phi",
            "--batch",
            "1",
            "--max-requests",
            "5",
            "--no-recovery",
        ],
        b"",
    );
    assert_eq!(norec.status.code(), Some(5), "{norec:?}");
    assert!(recovery_files_in(&norec_dir).is_empty());

    // 5. Table input on stdin honors `--recovery FILE` and defaults to disabled without it.
    let stdin_dir = home.work.join("stdin-case");
    std::fs::create_dir_all(&stdin_dir).unwrap();
    let stdin_rec = stdin_dir.join("stdin.rec");
    let stdin_limit = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            "-",
            "--from",
            "csv",
            "--column",
            "body",
            "--into",
            "phi",
            "--batch",
            "1",
            "--max-requests",
            "2",
            "--recovery",
            stdin_rec.to_str().unwrap(),
        ],
        twelve_rows.as_bytes(),
    );
    assert_eq!(stdin_limit.status.code(), Some(5), "{stdin_limit:?}");
    assert!(stdin_rec.is_file(), "stdin --recovery must create file");
    let stdin_recovered = home.run(&["recover", stdin_rec.to_str().unwrap()]);
    assert_eq!(
        stdin_recovered.status.code(),
        Some(0),
        "{stdin_recovered:?}"
    );
    assert_eq!(
        recovered_answers(&stdin_recovered),
        2,
        "{stdin_recovered:?}"
    );

    // 6. Filter routine run `--in-place` that writes nothing because a row failed keeps the recovery file.
    let filter_dir = home.work.join("filter-case");
    std::fs::create_dir_all(&filter_dir).unwrap();
    let filter_routine = filter_dir.join("keep.json");
    std::fs::write(
        &filter_routine,
        json!({
            "schema_version": 1,
            "name": "x/keep",
            "description": "Keep matching rows.",
            "row_cardinality": "filter",
            "input": { "text_field": "/text", "required_fields": ["/text"] },
            "step": {
                "question": {
                    "function": "filter",
                    "question": "Keep it?",
                    "field": "/text"
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let filter_csv = filter_dir.join("notes.csv");
    let filter_original = "id,body\n1,\"Patient Jane Doe\"\n2,\"   \"\n3,\"Patient Jane Doe\"\n";
    std::fs::write(&filter_csv, filter_original).unwrap();
    let filter_run = home.run_on(
        &server,
        &[
            "run",
            filter_routine.to_str().unwrap(),
            filter_csv.to_str().unwrap(),
            "--column",
            "body",
            "--into",
            "kept",
            "--in-place",
        ],
        b"",
    );
    assert_eq!(filter_run.status.code(), Some(6), "{filter_run:?}");
    assert_eq!(
        std::fs::read_to_string(&filter_csv).unwrap(),
        filter_original,
        "in-place filter with failed row must not replace source"
    );
    assert!(!filter_dir.join("notes.backup.csv").exists());
    let filter_err = String::from_utf8_lossy(&filter_run.stderr);
    let filter_recs = recovery_files_in(&filter_dir);
    assert_eq!(
        filter_recs.len(),
        1,
        "in-place filter that writes nothing must keep recovery file, stderr={filter_err}"
    );
    assert!(
        filter_err.contains(&filter_recs[0].display().to_string()),
        "stderr must name the recovery file: {filter_err}"
    );
    let filter_recovered = home.run(&["recover", filter_recs[0].to_str().unwrap()]);
    assert_eq!(
        filter_recovered.status.code(),
        Some(0),
        "{filter_recovered:?}"
    );
    let filter_rows: Vec<Value> = String::from_utf8_lossy(&filter_recovered.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(filter_rows.len(), 3, "{filter_rows:?}");
    assert_eq!(filter_rows[0]["status"], "answered");
    assert_eq!(filter_rows[1]["status"], "failed");
    assert_eq!(filter_rows[2]["status"], "answered");

    // 7. Ctrl-C interrupt (event-based wait via Loopback::hold_matching, no sleep) exits 130,
    //    names the recovery file, and `thinkthen recover` exports the already-completed answers.
    #[cfg(unix)]
    {
        use std::time::Duration;

        let hold_server = Loopback::noul(0.94).unwrap();
        let (arrived, closed) = hold_server.hold_matching(loopback::HeldReply::Headers, |req| {
            String::from_utf8_lossy(&req.body).contains("HOLD_ROW")
        });
        let int_dir = home.work.join("interrupt-case");
        std::fs::create_dir_all(&int_dir).unwrap();
        let int_csv = int_dir.join("notes.csv");
        let mut csv_body = String::from("id,body\n");
        for i in 1..=20 {
            csv_body.push_str(&format!("{i},\"Patient Jane Doe row {i}\"\n"));
        }
        for i in 21..=25 {
            csv_body.push_str(&format!("{i},\"HOLD_ROW {i}\"\n"));
        }
        std::fs::write(&int_csv, csv_body).unwrap();
        let int_rec = int_dir.join("interrupt.rec");
        let child = home
            .cmd()
            .args([
                "run",
                "std:dq/phi-leak",
                int_csv.to_str().unwrap(),
                "--column",
                "body",
                "--into",
                "phi",
                "--batch",
                "1",
                "--recovery",
                int_rec.to_str().unwrap(),
                "--backend",
                "systemone",
                "--url",
                hold_server.base(),
            ])
            .env("THINKTHEN_API_KEY", loopback::KEY)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _deadline = support::deadline(child.id());
        arrived.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(
            Command::new("kill")
                .args(["-INT", &child.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
        let ending = closed.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            matches!(ending, Ok(0))
                || matches!(ending, Err(ref error) if error.kind() == std::io::ErrorKind::ConnectionReset),
            "cancelled connection stayed open: {ending:?}"
        );
        let int_out = child.wait_with_output().unwrap();
        assert_eq!(int_out.status.code(), Some(130), "{int_out:?}");
        let int_err = String::from_utf8_lossy(&int_out.stderr);
        assert!(
            int_err.contains(&int_rec.display().to_string()),
            "stderr must name interrupt recovery file: {int_err}"
        );
        assert!(int_rec.is_file());
        let int_recovered = home.run(&["recover", int_rec.to_str().unwrap()]);
        assert_eq!(int_recovered.status.code(), Some(0), "{int_recovered:?}");
        let int_rows: Vec<Value> = String::from_utf8_lossy(&int_recovered.stdout)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(
            (1..=20).contains(&int_rows.len()),
            "expected completed rows before held row, got {}: {int_rows:?}",
            int_rows.len()
        );
        let int_summary: Value = serde_json::from_slice(&int_recovered.stderr).unwrap();
        assert_eq!(int_summary["complete"], false);
    }
}

#[test]
fn routine_column_remapping_preserves_optional_columns_and_excludes_undeclared() {
    let home = EnvHome::new();
    assert!(home.run(&["routine", "add", "std"]).status.success());

    let server = Loopback::noul(0.92).unwrap();
    let csv_path = home.work.join("quarantine.csv");
    std::fs::write(
        &csv_path,
        "sample,column,secret\n\"not-a-number\",\"patient_age\",\"TOP_SECRET_UNDECLARED\"\n",
    )
    .unwrap();

    // 1. Table file output with `--column sample` sends both remapped `/text` and optional `/column`, never `/secret`.
    let out_csv = home.work.join("quarantine_out.csv");
    let before = server.count();
    let table_run = home.run_on(
        &server,
        &[
            "run",
            "std:dq/quarantine-load",
            csv_path.to_str().unwrap(),
            "--column",
            "sample",
            "--into",
            "quarantine",
            "--output",
            out_csv.to_str().unwrap(),
        ],
        b"",
    );
    assert_eq!(table_run.status.code(), Some(0), "{table_run:?}");
    assert_eq!(server.count(), before + 1);
    let table_body = String::from_utf8_lossy(&server.requests()[before].body).into_owned();
    assert!(
        table_body.contains("not-a-number"),
        "expected remapped sample value in request: {table_body}"
    );
    assert!(
        table_body.contains("patient_age"),
        "expected declared optional column in request: {table_body}"
    );
    assert!(
        !table_body.contains("TOP_SECRET_UNDECLARED"),
        "undeclared column must never be sent: {table_body}"
    );

    // 2. Table `--json` with `--column sample` sends the same declared fields and never `/secret`.
    let before_json = server.count();
    let json_run = home.run_on(
        &server,
        &[
            "run",
            "std:dq/quarantine-load",
            csv_path.to_str().unwrap(),
            "--column",
            "sample",
            "--json",
        ],
        b"",
    );
    assert_eq!(json_run.status.code(), Some(0), "{json_run:?}");
    assert_eq!(server.count(), before_json + 1);
    let json_body = String::from_utf8_lossy(&server.requests()[before_json].body).into_owned();
    assert!(json_body.contains("not-a-number"), "{json_body}");
    assert!(json_body.contains("patient_age"), "{json_body}");
    assert!(!json_body.contains("TOP_SECRET_UNDECLARED"), "{json_body}");
}

#[test]
fn routine_dry_run_labels_rough_high_estimate_and_keeps_json_field() {
    let home = EnvHome::new();
    assert!(home.run(&["routine", "add", "std"]).status.success());

    let csv_path = home.work.join("notes.csv");
    std::fs::write(
        &csv_path,
        "id,body\n1,\"Patient Jane Doe\"\n2,\"Routine\"\n",
    )
    .unwrap();

    std::fs::create_dir_all(home.config.join("thinkthen")).unwrap();
    std::fs::write(
        home.config.join("thinkthen/config.json"),
        json!({
            "backends": {
                "systemone": { "price_per_call": 0.0025 }
            }
        })
        .to_string(),
    )
    .unwrap();

    let text_dry = home.run(&[
        "run",
        "std:dq/phi-leak",
        csv_path.to_str().unwrap(),
        "--column",
        "body",
        "--dry-run",
    ]);
    assert_eq!(text_dry.status.code(), Some(0), "{text_dry:?}");
    let text_stdout = String::from_utf8_lossy(&text_dry.stdout);
    assert!(
        text_stdout.contains("rough high cost estimate: $0.005000 (per_call)"),
        "expected rough high estimate label in dry-run text output: {text_stdout}"
    );

    let json_dry = home.run(&[
        "run",
        "std:dq/phi-leak",
        csv_path.to_str().unwrap(),
        "--column",
        "body",
        "--dry-run",
        "--json",
    ]);
    assert_eq!(json_dry.status.code(), Some(0), "{json_dry:?}");
    let dry_val: Value = serde_json::from_slice(&json_dry.stdout).unwrap();
    assert!(dry_val["estimated_cost_usd"].is_f64(), "{dry_val}");

    let help = home.run(&["run", "--help"]);
    assert_eq!(help.status.code(), Some(0), "{help:?}");
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(
        help_text.contains("rough high"),
        "expected --dry-run help to label figure as rough high estimate: {help_text}"
    );
}

#[test]
fn parallel_routine_add_under_different_aliases_trusts_all_packs_and_cleans_up_tempdirs() {
    let root_path = {
        let home = EnvHome::new();
        let root_path = home.root.path().to_path_buf();
        let src = home.work.join("pack-src");
        write_local_pack_dir(&src, "demo");

        let aliases: Vec<String> = (0..8).map(|i| format!("pack{i}")).collect();
        std::thread::scope(|scope| {
            let handles: Vec<_> = aliases
                .iter()
                .map(|alias| {
                    let src_str = src.to_str().unwrap().to_owned();
                    let home_ref = &home;
                    scope.spawn(move || home_ref.run(&["routine", "add", alias, &src_str]))
                })
                .collect();
            for handle in handles {
                let out = handle.join().unwrap();
                assert_eq!(out.status.code(), Some(0), "{out:?}");
            }
        });

        let trust: Value =
            serde_json::from_slice(&std::fs::read(home.trust_path()).unwrap()).unwrap();
        let packs = trust["packs"].as_object().expect("packs map in trust.json");
        for alias in &aliases {
            assert!(
                packs.contains_key(alias),
                "expected alias `{alias}` in trust.json, got keys: {:?}",
                packs.keys().collect::<Vec<_>>()
            );
            let verified = home.run(&["routine", "verify", alias]);
            assert_eq!(verified.status.code(), Some(0), "{alias}: {verified:?}");
        }
        root_path
    };

    assert!(
        !root_path.exists(),
        "EnvHome drop must remove read-only installed pack directories: {}",
        root_path.display()
    );
}

#[test]
fn multi_step_routine_csv_auth_error_recovers_finished_rows() {
    let home = EnvHome::new();
    assert!(home.run(&["routine", "add", "std"]).status.success());

    for (trigger, expected) in [
        ("quote", vec![]),
        ("REJECT", vec![1, 4, 6]),
        ("family_history", vec![1, 4, 6, 24]),
    ] {
        let server = Loopback::start(move |request| {
            let body: Value = request.json().unwrap_or_default();
            let raw = body.to_string();
            if raw.contains(trigger) {
                return Reply::json(401, &json!({"error": {"message": "invalid key"}}));
            }
            let answers: serde_json::Map<String, Value> = body
                .get("questions")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .map(|(name, q)| {
                    let text = q["instructions"].as_str().unwrap_or("");
                    let prob = if text.contains("YES") { 0.95 } else { 0.05 };
                    (name.clone(), json!({"type": "noul", "noul": prob}))
                })
                .collect();
            Reply::json(
                200,
                &json!({"model": body.get("model"), "answers": answers}),
            )
        })
        .unwrap();

        let case_dir = home.work.join(trigger);
        std::fs::create_dir_all(&case_dir).unwrap();
        let csv_path = case_dir.join("notes.csv");
        let mut csv = String::from("id,quote,finding,stored_status\n");
        for i in 1..=24 {
            let quote = match i {
                1 | 4 | 6 => "CLEAN",
                24 => "REJECT",
                _ => "YES",
            };
            csv.push_str(&format!("{i},{quote} quote {i},melanoma,present\n"));
        }
        std::fs::write(&csv_path, csv).unwrap();

        let out = home.run_on(
            &server,
            &[
                "run",
                "std:dq/negated-stored-present",
                csv_path.to_str().unwrap(),
                "--batch",
                "1",
            ],
            b"",
        );
        assert_eq!(out.status.code(), Some(6), "{out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("backend.status"),
            "expected backend.status on stderr: {stderr}"
        );
        let rec_files = recovery_files_in(&case_dir);
        assert_eq!(
            rec_files.len(),
            1,
            "expected one recovery file in {case_dir:?}, stderr={stderr}"
        );
        assert!(
            stderr.contains(&rec_files[0].display().to_string()),
            "stderr must name the recovery file: {stderr}"
        );

        assert_eq!(
            stderr.contains("completed answers retained"),
            !expected.is_empty(),
            "{stderr}"
        );
        let recovered = home.run(&["recover", rec_files[0].to_str().unwrap()]);
        assert_eq!(recovered.status.code(), Some(0), "{recovered:?}");
        let rows: Vec<Value> = String::from_utf8_lossy(&recovered.stdout)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let positions: Vec<u64> = rows
            .iter()
            .map(|row| row["position"].as_u64().unwrap())
            .collect();
        assert_eq!(positions, expected, "{rows:?}");
        for row in &rows {
            assert_eq!(row["status"], "answered");
            assert_eq!(row["answer"]["flag"]["status"], "answered");
            assert_eq!(row["answer"]["flag"]["answer"], false);
            assert!(row["answer"].get("why").is_none());
        }
    }
}

#[test]
fn pack_removal_leaves_remaining_packs_listable() {
    let home = EnvHome::new();
    assert!(home.run(&["routine", "add", "std"]).status.success());

    let extra_src = home.work.join("extra-src");
    write_local_pack_dir(&extra_src, "extra");
    let add_extra = home.run(&["routine", "add", "extra", extra_src.to_str().unwrap()]);
    assert_eq!(add_extra.status.code(), Some(0), "{add_extra:?}");

    let before = home.run(&["routine", "list", "--json"]);
    assert_eq!(before.status.code(), Some(0), "{before:?}");
    let before_val: Value = serde_json::from_slice(&before.stdout).unwrap();
    let before_ids: Vec<&str> = before_val["routines"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["id"].as_str())
        .collect();
    assert!(before_ids.contains(&"std:dq/phi-leak"), "{before_ids:?}");
    assert!(before_ids.contains(&"extra:dq/phi-leak"), "{before_ids:?}");

    // Hold the lock until a previous process's backup matches the child's PID.
    let lock = std::fs::File::create(home.trust_path().with_file_name("trust.lock")).unwrap();
    lock.lock().unwrap();
    let child = home
        .cmd()
        .args(["routine", "remove", "extra", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let old = home
        .packs_cache()
        .join(format!(".old-extra-{}", child.id()));
    std::fs::create_dir(&old).unwrap();
    std::fs::write(old.join("thinkthen.lock.json"), "{}").unwrap();
    let mut permissions = old.metadata().unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&old, permissions).unwrap();
    drop(lock);
    let removed = child.wait_with_output().unwrap();
    assert_eq!(removed.status.code(), Some(0), "{removed:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&removed.stdout).unwrap(),
        json!({"alias":"extra"})
    );
    assert!(!home.packs_cache().join("extra").exists());
    assert_eq!(std::fs::read_dir(home.packs_cache()).unwrap().count(), 1);
    assert!(extra_src.is_dir());
    let trust: Value = serde_json::from_slice(&std::fs::read(home.trust_path()).unwrap()).unwrap();
    assert_eq!(trust["packs"].as_object().unwrap().len(), 1);
    assert!(trust["packs"]["std"].is_object());

    let missing = home.run(&["routine", "remove", "extra"]);
    assert_eq!(missing.status.code(), Some(2), "{missing:?}");
    assert_eq!(support::reported(&missing), "usage.name");
    assert!(String::from_utf8_lossy(&missing.stderr).contains("extra"));

    // Now `routine list` succeeds for the remaining pack.
    let after = home.run(&["routine", "list", "--json"]);
    assert_eq!(after.status.code(), Some(0), "{after:?}");
    let after_val: Value = serde_json::from_slice(&after.stdout).unwrap();
    let after_ids: Vec<&str> = after_val["routines"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["id"].as_str())
        .collect();
    assert!(after_ids.contains(&"std:dq/phi-leak"), "{after_ids:?}");
    assert!(!after_ids.contains(&"extra:dq/phi-leak"), "{after_ids:?}");

    assert_eq!(after_ids.len(), before_ids.len() - 1);

    // A previously deleted folder still breaks listing until its approval is removed.
    let dir = home.packs_cache().join("std");
    support::make_tree_writable(&dir);
    std::fs::remove_dir_all(dir).unwrap();
    assert!(!home.run(&["routine", "list"]).status.success());
    let stale = home.run(&["routine", "remove", "std"]);
    assert_eq!(stale.status.code(), Some(0), "{stale:?}");
    assert!(home.run(&["routine", "list"]).status.success());
}

#[cfg(unix)]
#[test]
fn pack_install_wait_can_be_interrupted_once() {
    use std::io::{BufRead, BufReader};

    let home = EnvHome::new();
    let path = home.trust_path().with_file_name("trust.lock");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let lock = std::fs::File::create(path).unwrap();
    lock.lock().unwrap();
    let mut child = home
        .cmd()
        .args(["routine", "add", "std"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _deadline = support::deadline(child.id());
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let mut notice = String::new();
    stderr.read_line(&mut notice).unwrap();
    assert!(
        notice.contains("waiting") && notice.contains("trust.lock"),
        "{notice}"
    );
    assert!(
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(child.wait().unwrap().code(), Some(130));
    assert_no_published_packs(&home);
}
