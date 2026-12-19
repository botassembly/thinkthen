#![cfg(test)]
//! Helpers the command's tests share.

#[cfg(unix)]
#[allow(dead_code, reason = "Only child cleanup tests observe process IDs.")]
pub(crate) mod process;

#[cfg(unix)]
use std::net::Shutdown;
#[cfg(unix)]
use std::os::fd::OwnedFd;
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::process::Stdio;
use std::process::{Command, Output};

/// A command with isolated settings and credentials that retains coverage output.
#[allow(
    dead_code,
    reason = "Library tests isolate their own test binary instead."
)]
pub(crate) fn command() -> Command {
    isolated(env!("CARGO_BIN_EXE_thinkthen"))
}

/// A process with isolated settings and credentials that retains coverage output.
pub(crate) fn isolated(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    command.env_clear();
    for name in [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "PATHEXT",
        "COMSPEC",
        "TEMP",
        "TMP",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    if let Some(profile) = std::env::var_os("LLVM_PROFILE_FILE") {
        command.env("LLVM_PROFILE_FILE", profile);
    }
    command
}

/// Check one result against the output schema `describe` lists for `operation`.
#[allow(
    dead_code,
    reason = "Only the operation tests check their results against describe."
)]
pub(crate) fn assert_described(operation: &str, result: &serde_json::Value) {
    let mut call = thinkthen::call(
        r#"{"operation": "describe"}"#,
        || panic!("describe needs no client"),
        thinkthen::Language::Rust,
        thinkthen::OffsetUnit::Utf8,
    )
    .unwrap();
    let Ok(thinkthen::Step::Result(description)) = call.next_step() else {
        panic!("describe gives one report");
    };
    let described = description["operations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|described| described["name"] == operation)
        .unwrap();
    let validator = jsonschema::validator_for(&described["output"]).unwrap();
    let errors: Vec<String> = validator
        .iter_errors(result)
        .map(|error| error.to_string())
        .collect();
    assert!(
        errors.is_empty(),
        "{operation} result fails its schema: {errors:?}\n{result}"
    );
}

/// The error code the command reported on standard error, or "" when none.
#[allow(
    dead_code,
    reason = "Some command tests only inspect successful output."
)]
pub(crate) fn reported(output: &Output) -> String {
    let stderr = String::from_utf8(output.stderr.clone()).unwrap();
    let rest = stderr.strip_prefix("thinkthen: ").unwrap_or_default();
    rest.split(": ").next().unwrap_or_default().to_owned()
}

/// A failed output stream and a duplicate peer to hold until the command exits.
#[allow(
    dead_code,
    reason = "Only command tests for output failures use this fixture."
)]
#[cfg(unix)]
pub(crate) fn closed_output() -> (Stdio, UnixStream) {
    let (reader, writer) = UnixStream::pair().unwrap();
    // Keep a duplicate alive to model a reader inherited by another child.
    let inherited_reader = reader.try_clone().unwrap();
    drop(reader);
    // Closing the write direction forces EPIPE even while that reader is open.
    writer.shutdown(Shutdown::Write).unwrap();
    (Stdio::from(OwnedFd::from(writer)), inherited_reader)
}

/// Reap a stuck owned command instead of leaving a blocking pipe wait unbounded.
#[cfg(unix)]
#[allow(
    dead_code,
    reason = "only interruption tests need a whole-command deadline"
)]
pub(crate) struct Deadline {
    done: Option<std::sync::mpsc::Sender<()>>,
    watcher: Option<std::thread::JoinHandle<bool>>,
}
#[cfg(unix)]
impl Drop for Deadline {
    fn drop(&mut self) {
        let _ = self.done.take().unwrap().send(());
        let expired = self.watcher.take().unwrap().join().unwrap();
        if !std::thread::panicking() {
            assert!(!expired, "command exceeded its blocking-wait deadline");
        }
    }
}
#[cfg(unix)]
#[allow(
    dead_code,
    reason = "only interruption tests need a whole-command deadline"
)]
pub(crate) fn deadline(pid: u32) -> Deadline {
    let (done, received) = std::sync::mpsc::channel();
    let watcher = std::thread::spawn(move || {
        if received
            .recv_timeout(std::time::Duration::from_secs(30))
            .is_ok()
        {
            return false;
        }
        let _ = Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status();
        true
    });
    Deadline {
        done: Some(done),
        watcher: Some(watcher),
    }
}

/// A record failure always prints its row or its readable code and message.
#[allow(dead_code, reason = "Only command failure cases inspect this output.")]
pub(crate) fn failed_stdout(output: &Output) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.is_empty(),
        "a failed result disappeared: {output:?}"
    );
    if stdout.trim_start().starts_with('{') {
        for line in stdout.lines() {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(row["status"], "failed");
            assert!(row["error"]["code"].as_str().unwrap().contains('.'));
            assert!(!row["error"]["message"].as_str().unwrap().is_empty());
        }
    } else {
        assert!(
            stdout.contains(&format!("failed: {}: ", reported(output))),
            "{stdout}"
        );
    }
}

/// Restore owner write permissions on a temporary test tree without following symlinks,
/// so `TempDir::drop` can remove read-only installed pack folders even after a panic.
#[allow(
    dead_code,
    reason = "Only tests that install read-only routine packs restore tree write bits."
)]
pub(crate) fn make_tree_writable(dir: &std::path::Path) {
    let Ok(dir_meta) = std::fs::symlink_metadata(dir) else {
        return;
    };
    if dir_meta.file_type().is_symlink() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        let mut perms = dir_meta.permissions();
        perms.set_readonly(false);
        let _ = std::fs::set_permissions(dir, perms);
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                make_tree_writable(&path);
            } else {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
                }
                #[cfg(not(unix))]
                {
                    let mut perms = meta.permissions();
                    perms.set_readonly(false);
                    let _ = std::fs::set_permissions(&path, perms);
                }
            }
        }
    }
}
