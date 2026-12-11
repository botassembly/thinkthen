//! Name the build in `--version`: a release or published crate reports its
//! version, and a build from a source checkout adds its commit, such as
//! `X.Y.Z+1a2b3c4d5e6f`, so it can't be mistaken for the release.

use std::io::Write;
use std::path::Path;
use std::process::Command;

fn git(arguments: &[&str]) -> Option<String> {
    let output = Command::new("git").args(arguments).output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    let text = text.trim();
    (output.status.success() && !text.is_empty()).then(|| text.to_owned())
}

fn main() {
    let mut out = std::io::stdout().lock();
    let version = env!("CARGO_PKG_VERSION");
    let _ = writeln!(out, "cargo:rerun-if-env-changed=THINKTHEN_RELEASE");
    // A crate unpacked from a registry carries Cargo.toml.orig and no checkout.
    // Only the command prints the build, so a library build skips the commit and
    // isn't rebuilt by every new commit.
    let release = std::env::var_os("THINKTHEN_RELEASE").is_some_and(|value| value == "1")
        || Path::new("Cargo.toml.orig").exists()
        || std::env::var_os("CARGO_FEATURE_COMMAND").is_none();
    let build = if release {
        version.to_owned()
    } else {
        // Run again when the checkout moves to another commit.
        for path in ["HEAD", "packed-refs"]
            .into_iter()
            .map(str::to_owned)
            .chain(git(&["symbolic-ref", "-q", "HEAD"]))
            .filter_map(|name| git(&["rev-parse", "--git-path", &name]))
            .filter(|path| Path::new(path).exists())
        {
            let _ = writeln!(out, "cargo:rerun-if-changed={path}");
        }
        let commit = git(&["rev-parse", "--short=12", "HEAD"]).unwrap_or_else(|| "dev".into());
        format!("{version}+{commit}")
    };
    let _ = writeln!(out, "cargo:rustc-env=THINKTHEN_BUILD_VERSION={build}");
}
