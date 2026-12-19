#![cfg(test)]
//! CLI per-attempt --timeout and THINKTHEN_TIMEOUT behavior and validation.
#![cfg(feature = "command")]

use crate::loopback;
use crate::support;

use loopback::{HeldReply, KEY, Loopback, Reply};
use serde_json::json;
use std::io::Write;
use std::process::{Command, Output, Stdio};

fn run(command: &mut Command, input: &[u8]) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(input);
    child.wait_with_output().unwrap()
}

#[test]
fn timeout_flag_and_env_fail_cleanly_and_never_retry_timed_out_attempts() {
    for via_env in [false, true] {
        let (server, _arrived, _closed) = Loopback::holding(HeldReply::Headers).unwrap();
        let mut command = support::command();
        command
            .args(["decide", "Ready?", "--json"])
            .env("THINKTHEN_BASE_URL", server.base())
            .env("THINKTHEN_API_KEY", KEY);
        if via_env {
            command.env("THINKTHEN_TIMEOUT", "1");
        } else {
            command.args(["--timeout", "1"]);
        }
        let output = run(&mut command, b"evidence");
        assert_eq!(
            output.status.code(),
            Some(6),
            "via_env={via_env}: {output:?}"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("backend.transport") && stderr.contains("timeout"),
            "via_env={via_env}: {stderr}"
        );
        let rows: Vec<serde_json::Value> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 1, "via_env={via_env}: {rows:?}");
        assert_eq!(rows[0]["status"], "failed");
        assert_eq!(rows[0]["error"]["code"], "backend.transport");
        assert!(
            rows[0]["error"]["message"]
                .as_str()
                .unwrap()
                .contains("timeout"),
            "via_env={via_env}: {}",
            rows[0]
        );
        assert_eq!(
            server.count(),
            1,
            "via_env={via_env}: timed-out attempt must be sent exactly once"
        );
    }
}

#[test]
fn timeout_flag_overrides_env_and_preserves_config_retry_policy() {
    let (held, _arrived, _closed) = Loopback::holding(HeldReply::Headers).unwrap();
    let output = run(
        support::command()
            .args(["decide", "Ready?", "--timeout", "0.2"])
            .env("THINKTHEN_TIMEOUT", "120")
            .env("THINKTHEN_BASE_URL", held.base())
            .env("THINKTHEN_API_KEY", KEY),
        b"evidence",
    );
    assert_eq!(output.status.code(), Some(6), "{output:?}");
    assert_eq!(held.count(), 1);

    let unavailable =
        Loopback::start(|_| Reply::json(503, &json!({"error": "unavailable"}))).unwrap();
    let home = tempfile::tempdir().unwrap();
    let config_dir = home.path().join(".config/thinkthen");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("config.json"),
        json!({"retry": {"max_retries": 1, "initial_backoff_ms": 0}}).to_string(),
    )
    .unwrap();
    let output = run(
        support::command()
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .env("XDG_CONFIG_HOME", home.path().join(".config"))
            .env("THINKTHEN_BASE_URL", unavailable.base())
            .env("THINKTHEN_API_KEY", KEY)
            .args(["decide", "Ready?", "--timeout", "5"]),
        b"evidence",
    );
    assert_eq!(output.status.code(), Some(6), "{output:?}");
    assert_eq!(
        unavailable.count(),
        2,
        "config max_retries=1 must stay intact when --timeout is set"
    );
}

#[test]
fn invalid_timeout_values_exit_two_and_send_zero_requests() {
    let server = Loopback::noul(0.9).unwrap();
    for bad in ["0", "0.0", "-1", "abc", "", "0.0001", "NaN", "inf"] {
        let output = run(
            support::command()
                .args(["decide", "Ready?", "--timeout", bad])
                .env("THINKTHEN_BASE_URL", server.base())
                .env("THINKTHEN_API_KEY", KEY),
            b"evidence",
        );
        assert_eq!(
            output.status.code(),
            Some(2),
            "flag --timeout {bad:?}: {output:?}"
        );
        assert!(output.stdout.is_empty(), "flag --timeout {bad:?}");

        let output = run(
            support::command()
                .args(["decide", "Ready?"])
                .env("THINKTHEN_TIMEOUT", bad)
                .env("THINKTHEN_BASE_URL", server.base())
                .env("THINKTHEN_API_KEY", KEY),
            b"evidence",
        );
        assert_eq!(
            output.status.code(),
            Some(2),
            "env THINKTHEN_TIMEOUT={bad:?}: {output:?}"
        );
        assert!(output.stdout.is_empty(), "env THINKTHEN_TIMEOUT={bad:?}");
    }
    assert_eq!(server.count(), 0);
}

#[test]
fn help_documents_timeout_and_offline_commands_refuse_it() {
    let output = support::command().arg("--help").output().unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    assert!(help.contains("--timeout"), "{help}");
    assert!(help.contains("THINKTHEN_TIMEOUT"), "{help}");

    let refused = support::command()
        .args([
            "audit",
            "--timeout",
            "1",
            "rows.jsonl",
            "--manifest",
            "m.json",
            "--key",
            "k.jsonl",
        ])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
}

#[test]
fn timeout_propagates_to_routed_candidates_in_route_call_and_experiment() {
    let (slow, _arrived, _closed) = Loopback::holding(HeldReply::Headers).unwrap();
    let fast = Loopback::noul(0.5).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let config_dir = dir.path().join("home/.config/thinkthen");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("config.json"),
        json!({
            "backends": {
                "fast": {
                    "format": "systemone",
                    "address": fast.base(),
                    "model": "fast-1",
                    "key_variable": "FAST_KEY",
                    "price_per_call": 0.001
                },
                "slow": {
                    "format": "systemone",
                    "address": slow.base(),
                    "model": "slow-1",
                    "key_variable": "SLOW_KEY",
                    "price_per_call": 0.01
                }
            },
            "retry": {"initial_backoff_ms": 0}
        })
        .to_string(),
    )
    .unwrap();
    let question = "Is the order urgent?";
    let label_identity = "7db2a6618a2c3377056fa0d9ba8d4c6faa3398a753dcb65c4539471c9a856666";
    let rule = json!({
        "version": 1,
        "question": {"function": "decide", "question": question, "field": "/text"},
        "candidates": [
            {"backend": "fast", "model": "fast-1"},
            {"backend": "slow", "model": "slow-1"}
        ],
        "policy": "cascade",
        "low": 0.4,
        "high": 0.6
    });
    std::fs::write(dir.path().join("rule.json"), rule.to_string()).unwrap();
    std::fs::write(
        dir.path().join("records.jsonl"),
        concat!(
            "{\"id\":1,\"text\":\"Order 1\"}\n",
            "{\"id\":2,\"text\":\"Order 2\"}\n",
            "{\"id\":3,\"text\":\"Order 3\"}\n",
            "{\"id\":4,\"text\":\"Order 4\"}\n",
        ),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("single.jsonl"),
        "{\"id\":1,\"text\":\"Order 1\"}\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("labels.jsonl"),
        format!(
            "{}\n{}\n{}\n{}\n",
            json!({"case_id": 1, "question_identity": label_identity, "gold": true}),
            json!({"case_id": 2, "question_identity": label_identity, "gold": false}),
            json!({"case_id": 3, "question_identity": label_identity, "gold": true}),
            json!({"case_id": 4, "question_identity": label_identity, "gold": false}),
        ),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("route-call.json"),
        json!({
            "operation": "route",
            "rule": rule,
            "records": [{"id": 1, "text": "Order 1"}]
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("route-exp.json"),
        json!({
            "route": {
                "question": {"function": "decide", "question": question},
                "candidates": ["fast", "slow"],
                "policy": "cascade"
            },
            "field": "/text",
            "records": "records.jsonl",
            "labels": "labels.jsonl",
            "split": {"held_out": [4]}
        })
        .to_string(),
    )
    .unwrap();

    let run_in_dir = |args: &[&str]| -> Output {
        support::command()
            .current_dir(dir.path())
            .env("HOME", dir.path().join("home"))
            .env("USERPROFILE", dir.path().join("home"))
            .env("XDG_CONFIG_HOME", dir.path().join("home/.config"))
            .env("SLOW_KEY", KEY)
            .env("FAST_KEY", KEY)
            .args(args)
            .output()
            .unwrap()
    };

    // 1. `thinkthen route --timeout 0.2`
    let routed = run_in_dir(&["route", "rule.json", "single.jsonl", "--timeout", "0.2"]);
    assert_eq!(routed.status.code(), Some(6), "{routed:?}");
    let routed_row: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&routed.stdout).trim()).unwrap();
    assert_eq!(routed_row["route"], "slow");
    assert_eq!(routed_row["status"], "failed");
    assert_eq!(routed_row["error"]["code"], "backend.transport");
    assert!(
        routed_row["error"]["message"]
            .as_str()
            .unwrap()
            .contains("timeout"),
        "{routed_row}"
    );
    assert_eq!(slow.count(), 1);

    // 2. `thinkthen call` with `"operation": "route"` and `--timeout 0.2`
    let called = run_in_dir(&[
        "call",
        "route-call.json",
        "--backend",
        "fast",
        "--timeout",
        "0.2",
    ]);
    assert_eq!(called.status.code(), Some(6), "{called:?}");
    let called_row: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&called.stdout).trim()).unwrap();
    assert_eq!(called_row["route"], "slow");
    assert_eq!(called_row["status"], "failed");
    assert_eq!(called_row["error"]["code"], "backend.transport");
    assert!(
        called_row["error"]["message"]
            .as_str()
            .unwrap()
            .contains("timeout"),
        "{called_row}"
    );
    assert_eq!(slow.count(), 2);

    // 3. `thinkthen experiment run` on a routing spec with `--timeout 0.2`
    let experiment = run_in_dir(&[
        "experiment",
        "run",
        "route-exp.json",
        "--backend",
        "fast",
        "--batch",
        "4",
        "--timeout",
        "0.2",
        "--usage",
    ]);
    assert_eq!(experiment.status.code(), Some(2), "{experiment:?}");
    let stderr = String::from_utf8_lossy(&experiment.stderr);
    assert!(stderr.contains("usage.saved-answers"), "{stderr}");
    let summary: serde_json::Value = stderr
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|line| line["kind"] == "thinkthen.usage/1")
        .unwrap();
    assert_eq!(summary["usage"]["attempts"], 2, "{summary}");
    assert_eq!(summary["usage"]["status_retries"], 0, "{summary}");
    assert_eq!(summary["usage"]["connection_retries"], 0, "{summary}");
    assert_eq!(slow.count(), 3);
}
