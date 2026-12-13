#![cfg(test)]
//! Native consumers share one isolated process boundary.
use std::process::Command;
#[allow(
    dead_code,
    reason = "feature-disabled native test crates have no process to start"
)]
pub(crate) fn command(binary: &str) -> Command {
    let test = std::env::current_exe().unwrap();
    let executable = test
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("{binary}{}", std::env::consts::EXE_SUFFIX));
    let mut command = Command::new(executable);
    command.env_clear();
    // Keep OS process requirements and coverage, while omitting home, config and credentials.
    for name in [
        "SystemRoot",
        "COMSPEC",
        "PATHEXT",
        "PATH",
        "TMP",
        "TEMP",
        "LLVM_PROFILE_FILE",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
}

/// An audit of 100,000 saved answers, which cannot stop part way, as a general request.
#[allow(dead_code, reason = "only the general call tests run an audit")]
pub(crate) fn busy_audit() -> String {
    use serde_json::{Value, json};
    let documents: Vec<Value> =
        serde_json::from_str(include_str!("../../../../construction/audit-example.json")).unwrap();
    let count = 100_000;
    let mut manifest = documents[0].clone();
    manifest["expected_cases"] = (1..=count).collect();
    let rows: Vec<Value> = (1..=count)
        .map(|case| {
            let mut row = documents[1].clone();
            row["position"] = json!(case);
            row["id"] = json!(case);
            row
        })
        .collect();
    let key: Vec<Value> = (1..=count)
        .map(|case| {
            let mut gold = documents[2].clone();
            gold["case_id"] = json!(case);
            gold
        })
        .collect();
    json!({"operation": "audit", "manifest": manifest, "rows": rows, "key": key}).to_string()
}
