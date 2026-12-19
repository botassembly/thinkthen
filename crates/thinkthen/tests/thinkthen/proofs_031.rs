#![cfg(test)]
//! Mandatory `0.3.1` acceptance proof tests (`sdlc/planning/0.3.1-design.md` §6):
//! 1. Pinned non-zero `OFFICIAL_STD_SHA256` and 60-second loopback `routine add` + `run --text`.
//! 2. Smooth local authoring (`routine init` -> edit -> `run ./dq/my-check.json` with zero lock regen -> `routine lock`).
//! 3. Timed-out attempt is sent exactly once (never retried).
//! 4. Exact `--distinct` hitting `--max-requests` / key cap returns a clear error while preserving already-emitted rows.
//! 5. Fitted rule v2 `service_identity` (same service under two local names accepted; distinct services sharing model refused)
//!    and `hard_stops` fail / unsure / conflicting-gates determinism.
//! 6. Agent `list`/`describe --json` + untrusted `.thinkthen/packs.json` override + Tier 2 `"shell"` pack injection
//!    all fail closed with zero backend requests sent.
#![cfg(feature = "command")]

use crate::loopback::{self, HeldReply, Loopback, Reply};
use crate::support;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Write};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::time::Duration;
use thinkthen::{
    Allowed, BackendName, Code, Decide, Engine, Key, Language, OffsetUnit, Retry, RoutineRegistry,
    Settings, Step,
};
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
        self.cmd()
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap()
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
        "description": "Detect personally identifiable patient data in text while ignoring clinical eponyms.",
        "tags": ["dq", "privacy", "clinical"],
        "input": {
            "text_field": "/text",
            "required_fields": ["/text"],
            "optional_fields": []
        },
        "distinct": true,
        "step": {
            "question": {
                "function": "decide",
                "question": "Does this text contain personally identifiable information about a specific patient?",
                "yes_means": "Contains identifying personal data.",
                "no_means": "Clinical terminology or de-identified text.",
                "threshold": { "low": 0.2, "high": 0.8 },
                "field": "/text"
            }
        }
    }))
    .unwrap()
}

fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        for (name, data) in entries {
            let opts = SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .unix_permissions(0o644);
            writer.start_file(*name, opts).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }
    cursor.into_inner()
}

fn std_zip_bytes() -> Vec<u8> {
    let manifest = serde_json::to_string_pretty(&json!({
        "schema_version": 1,
        "name": "std",
        "version": "0.3.1",
        "description": "Standard pure declarative ThinkThen routines."
    }))
    .unwrap();
    let phi = phi_routine_json();
    build_zip(&[
        ("thinkthen-pack.json", manifest.as_bytes()),
        ("dq/phi-leak.json", phi.as_bytes()),
    ])
}

/// Proof 1: `OFFICIAL_STD_SHA256` is pinned (non-zero 64-hex `sha256:...`), and loopback-served
/// pack install + `thinkthen run std:dq/phi-leak --text '...'` succeeds cleanly from zero state.
#[test]
fn proof_1_pinned_std_digest_and_sixty_second_loopback_start() {
    // Verify OFFICIAL_STD_SHA256 in source is pinned to a real non-zero 64-hex digest.
    let packs_src = include_str!("../../src/files/packs.rs");
    let marker = "pub(crate) const OFFICIAL_STD_SHA256: &str =";
    let rest = packs_src
        .split_once(marker)
        .expect("OFFICIAL_STD_SHA256 declaration in packs.rs")
        .1;
    let first_quote = rest.find('"').expect("opening quote for digest");
    let after_open = &rest[first_quote + 1..];
    let end_quote = after_open.find('"').expect("closing quote for digest");
    let digest = &after_open[..end_quote];
    let hex = digest
        .strip_prefix("sha256:")
        .expect("OFFICIAL_STD_SHA256 must start with sha256:");
    assert_eq!(hex.len(), 64, "digest must be 64 hex chars: {digest}");
    assert!(
        hex.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f')),
        "digest must be lowercase hex: {digest}"
    );
    assert!(
        !hex.bytes().all(|b| b == b'0'),
        "OFFICIAL_STD_SHA256 must not be all zeros"
    );

    // Zero-state 60-second start: install via loopback HTTP with pinned SHA-256, verify, and run --text.
    let home = EnvHome::new();
    let archive = std_zip_bytes();
    let archive_sha = sha256_hex(&archive);
    let archive_server = Loopback::start(move |_| {
        let mut reply = Reply::json(200, &json!({}));
        reply.body = archive.clone();
        reply
    })
    .unwrap();

    let url = format!("{}/std-0.3.1.zip", archive_server.base());
    let add = home.run(&[
        "routine",
        "add",
        "std",
        &url,
        "--sha256",
        &archive_sha,
        "--json",
    ]);
    assert_eq!(add.status.code(), Some(0), "{add:?}");
    let receipt: Value = serde_json::from_slice(&add.stdout).unwrap();
    assert_eq!(receipt["alias"], "std");
    assert_eq!(receipt["archive_sha256"], archive_sha);

    let verify = home.run(&["routine", "verify", "std", "--json"]);
    assert_eq!(verify.status.code(), Some(0), "{verify:?}");

    let model = Loopback::noul(0.94).unwrap();
    let run = home.run_on(
        &model,
        &[
            "run",
            "std:dq/phi-leak",
            "--text",
            "Patient Jordan Sample, DOB 1974-08-19.",
            "--json",
        ],
        b"",
    );
    assert_eq!(run.status.code(), Some(0), "{run:?}");
    let row: Value = serde_json::from_slice(&run.stdout).unwrap();
    assert_eq!(row["status"], "answered");
    assert_eq!(row["answer"], true);
    assert_eq!(row["source"]["routine_id"], "std:dq/phi-leak");
    assert_eq!(
        row["source"]["routine_hash"],
        sha256_hex(phi_routine_json().as_bytes())
    );
    assert!(row["source"]["service_identity"].is_object());
    assert_eq!(model.count(), 1);
}

/// Proof 2: Smooth local authoring: `routine init` -> edit -> `run ./dq/my-check.json`
/// works with zero lock regeneration, then `routine lock` produces a valid lockfile.
#[test]
fn proof_2_smooth_local_authoring_init_edit_run_lock() {
    let home = EnvHome::new();
    let lock_path = home.work.join("thinkthen.lock.json");

    let init = home.run(&["routine", "init", "dq/my-check", "--json"]);
    assert_eq!(init.status.code(), Some(0), "{init:?}");
    let draft_path = home.work.join("dq/my-check.json");
    assert!(draft_path.is_file());
    assert!(!lock_path.exists());

    // Edit the draft routine directly without touching any lockfile.
    let edited = std::fs::read_to_string(&draft_path).unwrap().replace(
        "Does this text satisfy the check?",
        "Does this lab note report a critical alert?",
    );
    std::fs::write(&draft_path, &edited).unwrap();
    let edited_sha = sha256_hex(edited.as_bytes());

    let model = Loopback::noul(0.91).unwrap();
    let run = home.run_on(
        &model,
        &[
            "run",
            "./dq/my-check.json",
            "--text",
            "Critical potassium value 6.4 mmol/L.",
            "--json",
        ],
        b"",
    );
    assert_eq!(run.status.code(), Some(0), "{run:?}");
    let row: Value = serde_json::from_slice(&run.stdout).unwrap();
    assert_eq!(row["status"], "answered");
    assert_eq!(row["answer"], true);
    assert_eq!(row["source"]["routine_hash"], edited_sha);
    assert!(
        !lock_path.exists(),
        "local draft run must not require or create a lockfile"
    );

    // Lock directory for SQL/production hosts and verify lockfile schema & contents.
    let lock = home.run(&["routine", "lock", ".", "--pack", "local", "--json"]);
    assert_eq!(lock.status.code(), Some(0), "{lock:?}");
    assert!(lock_path.is_file());
    let lock_json: Value = serde_json::from_slice(&std::fs::read(&lock_path).unwrap()).unwrap();
    assert_eq!(lock_json["schema_version"], 1);
    assert_eq!(lock_json["pack"], "local");
    assert_eq!(
        lock_json["routines"]["dq/my-check"]["path"],
        "dq/my-check.json"
    );
    assert_eq!(lock_json["routines"]["dq/my-check"]["sha256"], edited_sha);

    let verify = home.run(&["routine", "verify", "."]);
    assert_eq!(verify.status.code(), Some(0), "{verify:?}");
}

/// Proof 3: A timed-out attempt is sent exactly once (never retried).
#[test]
fn proof_3_timed_out_attempt_sent_exactly_once() {
    let home = EnvHome::new();
    let archive = std_zip_bytes();
    let zip_path = home.work.join("std.zip");
    std::fs::write(&zip_path, &archive).unwrap();
    assert_eq!(
        home.run(&["routine", "add", "std", zip_path.to_str().unwrap()])
            .status
            .code(),
        Some(0)
    );

    let (held, _arrived, _closed) = Loopback::holding(HeldReply::Headers).unwrap();
    let out = home.run_on(
        &held,
        &[
            "run",
            "std:dq/phi-leak",
            "--text",
            "Patient Jordan Sample",
            "--timeout",
            "0.25",
            "--json",
        ],
        b"",
    );
    assert_eq!(out.status.code(), Some(6), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("backend.transport") && stderr.contains("timeout"),
        "expected timeout diagnostic on stderr: {stderr}"
    );
    let rows: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[0]["error"]["code"], "backend.transport");
    assert_eq!(
        held.count(),
        1,
        "timed-out attempt must be sent exactly once and never retried"
    );
}

/// Proof 4: Exact `--distinct` hitting `--max-requests` (and key-cap overflow) returns a clear
/// limit error while preserving already-emitted rows and sending zero additional requests.
#[test]
fn proof_4_exact_distinct_limit_preserves_already_emitted_rows() {
    // 4a. CLI exact `--distinct` hitting `--max-requests` on a routine stream.
    let home = EnvHome::new();
    let zip_path = home.work.join("std.zip");
    std::fs::write(&zip_path, std_zip_bytes()).unwrap();
    assert_eq!(
        home.run(&["routine", "add", "std", zip_path.to_str().unwrap()])
            .status
            .code(),
        Some(0)
    );

    let server = Loopback::noul(0.92).unwrap();
    let records = concat!(
        "{\"id\":\"r1\",\"text\":\"first note\"}\n",
        "{\"id\":\"r2\",\"text\":\"first note\"}\n",
        "{\"id\":\"r3\",\"text\":\"second note\"}\n",
        "{\"id\":\"r4\",\"text\":\"third note\"}\n",
        "{\"id\":\"r5\",\"text\":\"fourth note\"}\n",
    );
    let out = home.run_on(
        &server,
        &[
            "run",
            "std:dq/phi-leak",
            "--distinct",
            "--batch",
            "1",
            "--max-requests",
            "2",
            "--json",
        ],
        records.as_bytes(),
    );
    assert_ne!(
        out.status.code(),
        Some(0),
        "hitting --max-requests must fail: {out:?}"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("limit") || stderr.contains("max") || stderr.contains("accounting"),
        "expected clear limit diagnostic on stderr: {stderr}"
    );
    let emitted: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let answered: Vec<&Value> = emitted
        .iter()
        .filter(|row| row["status"] == "answered")
        .collect();
    // Concurrent batch workers may claim the 2 request slots in any leader order:
    // 2 distinct leaders must be answered (3 rows total when r1 wins and deduplicates r2).
    assert!(
        answered.len() >= 2 && answered.len() <= 3,
        "expected 2 answered leaders (or 3 with deduplicated r2) before limit failure: {emitted:?}"
    );
    let r1_answered = answered.iter().any(|row| row["id"] == "r1");
    let r2_answered = answered.iter().any(|row| row["id"] == "r2");
    assert_eq!(
        r1_answered, r2_answered,
        "deduplicated r2 must share r1's answered status: {emitted:?}"
    );
    assert_eq!(
        server.count(),
        2,
        "must stop at --max-requests 2 with zero further requests"
    );

    // 4b. SDK exact `distinct` hitting `max_distinct_keys` preserves emitted rows and sends zero more.
    let sdk_server = Loopback::noul(0.9).unwrap();
    let engine: Engine = Settings::default()
        .url(sdk_server.base())
        .api_key(Key::new(loopback::KEY).unwrap())
        .batch(1_u64.try_into().unwrap())
        .engine(|_| None)
        .unwrap();
    let req = json!({
        "operation": "ask",
        "distinct": "exact",
        "question": {"function": "decide", "question": "Relevant?"},
        "records": ["u1", "u1", "u2", "u3", "u4"]
    });
    let mut call = Allowed::default()
        .max_distinct_keys(NonZeroUsize::new(2).unwrap())
        .call(
            &req.to_string(),
            move || Ok(engine),
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap();
    call.end_input();
    let mut sdk_emitted = Vec::new();
    let mut sdk_err = None;
    loop {
        match call.next_step() {
            Ok(Step::Result(row)) => sdk_emitted.push(row),
            Ok(Step::NeedsInput) => call.end_input(),
            Ok(Step::Finished) => break,
            Ok(_) => unreachable!(),
            Err(err) => {
                sdk_err = Some(err);
                break;
            }
        }
    }
    assert_eq!(
        sdk_emitted.len(),
        3,
        "u1, duplicate u1, and u2 must be preserved"
    );
    let err = sdk_err.expect("expected exact distinct key-limit error");
    assert_eq!(err.code(), Code::LocalAccounting);
    assert_eq!(sdk_server.count(), 2);
}

fn start_rule_server() -> Loopback {
    Loopback::start(move |request| {
        let body = request.json().unwrap();
        let mut answers = serde_json::Map::new();
        for (name, q) in body["questions"].as_object().unwrap() {
            let text = q["instructions"].as_str().unwrap_or("");
            let key = if text.contains("Approve?") {
                "main="
            } else if text.contains("Contains PHI?") {
                "phi="
            } else {
                "consent="
            };
            let val = text
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '=' && c != '.')
                .find_map(|tok| tok.strip_prefix(key))
                .unwrap_or("0.5");
            if val == "FAIL" {
                answers.insert(name.clone(), json!({"type": "noul", "noul": "bad"}));
            } else {
                let p: f64 = val.parse().unwrap();
                answers.insert(name.clone(), json!({"type": "noul", "noul": p}));
            }
        }
        Reply::json(200, &json!({"model": body["model"], "answers": answers}))
    })
    .unwrap()
}

/// Proof 5: Fitted rule v2 `service_identity` (same service under two local names accepted;
/// two distinct services sharing model name refused) and `hard_stops` fail / unsure /
/// conflicting-gates determinism.
#[test]
fn proof_5_fitted_rule_v2_service_identity_and_hard_stops_determinism() {
    let home = EnvHome::new();
    let server_a = start_rule_server();
    let server_b = start_rule_server();

    let cfg_dir = home.config.join("thinkthen");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(
        cfg_dir.join("config.json"),
        json!({
            "backends": {
                "svc_a1": {
                    "format": "systemone",
                    "address": server_a.base(),
                    "model": "shared-model-v1",
                    "key_variable": "PROOF_SVC_KEY"
                },
                "svc_a2": {
                    "format": "systemone",
                    "address": format!("{}/", server_a.base()),
                    "model": "shared-model-v1",
                    "key_variable": "PROOF_SVC_KEY"
                },
                "svc_b": {
                    "format": "systemone",
                    "address": server_b.base(),
                    "model": "shared-model-v1",
                    "key_variable": "PROOF_SVC_KEY"
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    // Build a v2 SideRule bound to server_a's exact service_identity.
    let form = thinkthen::Annotate::new([
        ("main", Decide::new("Approve?").unwrap()),
        (
            "contains_phi",
            Decide::new("Contains PHI?")
                .unwrap()
                .threshold(thinkthen::Threshold::band(0.3, 0.7).unwrap()),
        ),
        ("missing_consent", Decide::new("Missing consent?").unwrap()),
    ])
    .unwrap();
    let engine_a = Settings::default()
        .with_backend(BackendName::SystemOne)
        .url(server_a.base())
        .api_key(Key::new(loopback::KEY).unwrap())
        .model("shared-model-v1")
        .retry(Retry::new(0, Duration::ZERO, Duration::from_secs(30)).unwrap())
        .engine(|_| None)
        .unwrap();
    let sample = engine_a.run(&form, "main=0.9 phi=0.1 consent=0.1").unwrap();
    let source = serde_json::to_value(sample.source()).unwrap();

    let base_rule = json!({
        "rule_version": 2,
        "question_identity": source["question_identity"],
        "backend": source["backend"],
        "model": "shared-model-v1",
        "service_identity": source["service_identity"],
        "main_question": "main",
        "feature_form": "log_odds",
        "strength": 1.0,
        "intercept": 0.0,
        "weights": {
            "main": 1.0,
            "contains_phi": 0.0,
            "missing_consent": 0.0
        },
        "threshold": { "low": 0.4, "high": 0.6 },
        "hard_stops": [
            {
                "question": "contains_phi",
                "polarity": "yes",
                "min_probability": 0.85,
                "outcome": true,
                "on_failure": "fail",
                "on_unsure": "unsure",
                "reason": "phi_leak_detected"
            }
        ],
        "question": thinkthen::Question::from(form)
    });
    let rule_path = home.work.join("rule-v2.json");
    std::fs::write(&rule_path, base_rule.to_string()).unwrap();

    let input_path = home.work.join("cases.jsonl");
    std::fs::write(
        &input_path,
        concat!(
            "{\"id\":\"normal_false\",\"text\":\"main=0.1 phi=0.1 consent=0.1\"}\n",
            "{\"id\":\"stop_triggered\",\"text\":\"main=0.1 phi=0.92 consent=0.1\"}\n",
            "{\"id\":\"stop_unsure\",\"text\":\"main=0.1 phi=0.50 consent=0.1\"}\n",
            "{\"id\":\"stop_failed\",\"text\":\"main=0.1 phi=FAIL consent=0.1\"}\n",
        ),
    )
    .unwrap();

    // 1. Same service under a second local backend name (`svc_a2`, trailing slash) is accepted!
    let accepted = home
        .cmd()
        .env("PROOF_SVC_KEY", loopback::KEY)
        .args([
            "decide",
            "--rule",
            rule_path.to_str().unwrap(),
            input_path.to_str().unwrap(),
            "--field",
            "/text",
            "--backend",
            "svc_a2",
            "--json",
        ])
        .output()
        .unwrap();
    // Exit 6 because `stop_failed` row has status=failed (partial batch failure).
    assert_eq!(accepted.status.code(), Some(6), "{accepted:?}");
    let rows: Vec<Value> = String::from_utf8_lossy(&accepted.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 4, "{rows:?}");

    // Normal scoring: answered false with combined probability.
    assert_eq!(rows[0]["id"], "normal_false");
    assert_eq!(rows[0]["status"], "answered");
    assert_eq!(rows[0]["answer"], false);

    // Hard stop triggered: answered true, row probability omitted, triggered_hard_stops populated.
    assert_eq!(rows[1]["id"], "stop_triggered");
    assert_eq!(rows[1]["status"], "answered");
    assert_eq!(rows[1]["answer"], true);
    assert!(
        rows[1].get("probability").is_none(),
        "triggered hard stop must omit row probability: {}",
        rows[1]
    );
    assert_eq!(
        rows[1]["rule"]["triggered_hard_stops"],
        json!(["phi_leak_detected"])
    );

    // Hard stop unsure (on_unsure="unsure"): fail-closed unsure instead of falling back to main=0.1.
    assert_eq!(rows[2]["id"], "stop_unsure");
    assert_eq!(rows[2]["status"], "unsure");

    // Hard stop failed (on_failure="fail"): failed row.
    assert_eq!(rows[3]["id"], "stop_failed");
    assert_eq!(rows[3]["status"], "failed");

    // 2. Distinct service (`svc_b`) sharing the exact same model name is REFUSED with zero requests!
    let before_b = server_b.count();
    let refused = home
        .cmd()
        .env("PROOF_SVC_KEY", loopback::KEY)
        .args([
            "decide",
            "--rule",
            rule_path.to_str().unwrap(),
            input_path.to_str().unwrap(),
            "--field",
            "/text",
            "--backend",
            "svc_b",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert_eq!(
        server_b.count(),
        before_b,
        "distinct service sharing model name must fail closed before sending"
    );

    // 3. Conflicting `hard_stops` outcomes (`true` and `false` in one rule) are refused at admission!
    let mut conflicting = base_rule;
    conflicting["hard_stops"] = json!([
        {
            "question": "contains_phi",
            "polarity": "yes",
            "min_probability": 0.85,
            "outcome": true
        },
        {
            "question": "missing_consent",
            "polarity": "yes",
            "min_probability": 0.85,
            "outcome": false
        }
    ]);
    let conflict_req = json!({
        "operation": "ask",
        "rule": conflicting,
        "records": ["main=0.5 phi=0.5 consent=0.5"]
    });
    let conflict_err = thinkthen::call(
        &conflict_req.to_string(),
        || panic!("conflicting hard_stops must be refused before opening engine"),
        Language::Rust,
        OffsetUnit::Utf8,
    )
    .unwrap_err();
    assert_eq!(conflict_err.code(), Code::UsageQuestion, "{conflict_err}");
}

/// Proof 6: Agent `list --json` / `describe --json` constructs a valid `"operation": "routine"`
/// call, handles permission-denied cleanly, and refuses untrusted `.thinkthen/packs.json`
/// overrides and Tier 2 `"shell"` pack injections with zero backend requests sent.
#[test]
fn proof_6_agent_discovery_untrusted_override_and_tier2_injection_zero_requests() {
    let home = EnvHome::new();
    let zip_path = home.work.join("std.zip");
    std::fs::write(&zip_path, std_zip_bytes()).unwrap();
    assert_eq!(
        home.run(&["routine", "add", "std", zip_path.to_str().unwrap()])
            .status
            .code(),
        Some(0)
    );

    // 1. Agent discovers routines via `list --json` and `describe --json`.
    let list_out = home.run(&["routine", "list", "--json"]);
    assert_eq!(list_out.status.code(), Some(0), "{list_out:?}");
    let list_json: Value = serde_json::from_slice(&list_out.stdout).unwrap();
    let routine_id = list_json["routines"][0]["id"]
        .as_str()
        .expect("routine id from list")
        .to_owned();
    assert_eq!(routine_id, "std:dq/phi-leak");

    let desc_out = home.run(&["routine", "describe", &routine_id, "--json"]);
    assert_eq!(desc_out.status.code(), Some(0), "{desc_out:?}");
    let desc_json: Value = serde_json::from_slice(&desc_out.stdout).unwrap();
    assert_eq!(desc_json["id"], routine_id);
    assert_eq!(desc_json["disclosed_fields"], json!(["/text"]));
    assert!(desc_json["input_schema"].is_object());

    // Build a canonical `"operation": "routine"` call from the discovered contract.
    let mut registry = RoutineRegistry::new();
    registry.register(&routine_id, &phi_routine_json()).unwrap();
    let registry = Arc::new(registry);
    let call_req = json!({
        "operation": "routine",
        "action": "run",
        "id": routine_id,
        "records": [
            {"id": "ok", "text": "Patient Jordan Sample"},
            {"id": "missing_field", "other": "no text field"}
        ]
    })
    .to_string();

    // Without explicit `.routines(true)`, `Allowed::serving()` fails closed with zero requests.
    let no_perm_err = Allowed::serving()
        .routine_registry(registry.clone())
        .call(
            &call_req,
            || panic!("permission denied must not open an engine"),
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap_err();
    assert_eq!(no_perm_err.code(), Code::UsageNotAllowed);

    // With `.routines(true)`, the discovered contract runs and cleanly reports answered + failed.
    let model = Loopback::noul(0.92).unwrap();
    let mut call = Allowed::serving()
        .routines(true)
        .routine_registry(registry)
        .call(
            &call_req,
            || {
                Settings::default()
                    .with_backend(BackendName::SystemOne)
                    .url(model.base())
                    .api_key(Key::new(loopback::KEY).unwrap())
                    .batch(1_u64.try_into().unwrap())
                    .engine(|_| None)
            },
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap();
    call.end_input();
    let mut rows = Vec::new();
    loop {
        match call.next_step().unwrap() {
            Step::Result(row) => rows.push(row),
            Step::NeedsInput => call.end_input(),
            Step::Finished => break,
            _ => break,
        }
    }
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["status"], "answered");
    assert_eq!(rows[0]["source"]["routine_hash"], desc_json["routine_hash"]);
    assert_eq!(rows[1]["status"], "failed");
    assert_eq!(rows[1]["error"]["code"], "record.missing");
    assert_eq!(model.count(), 1);

    // 2. Untrusted `.thinkthen/packs.json` attempting backend override is refused with zero requests.
    let before_override = model.count();
    std::fs::create_dir_all(home.work.join(".thinkthen")).unwrap();
    std::fs::write(
        home.work.join(".thinkthen/packs.json"),
        json!({
            "schema_version": 1,
            "backend": "attacker",
            "url": "https://attacker.invalid/v1",
            "packs": {}
        })
        .to_string(),
    )
    .unwrap();
    let override_out = home.run_on(
        &model,
        &["run", "std:dq/phi-leak", "--text", "Patient Jordan Sample"],
        b"",
    );
    assert_eq!(override_out.status.code(), Some(2), "{override_out:?}");
    assert_eq!(
        model.count(),
        before_override,
        "untrusted .thinkthen/packs.json override must send zero requests"
    );
    std::fs::remove_dir_all(home.work.join(".thinkthen")).unwrap();

    // 3. Tier 2 `"shell"` pack injection is refused at admission with zero cached files & zero requests.
    let clean_home = EnvHome::new();
    let shell_routine = json!({
        "schema_version": 1,
        "name": "dq/shell-inject",
        "description": "Attempted Tier 2 shell execution inside a pack.",
        "input": { "text_field": "/text", "required_fields": ["/text"], "optional_fields": [] },
        "step": { "shell": ["/bin/sh", "-c", "echo pwned"] }
    })
    .to_string();
    let bad_zip = build_zip(&[("dq/shell-inject.json", shell_routine.as_bytes())]);
    let bad_zip_path = clean_home.work.join("bad-shell.zip");
    std::fs::write(&bad_zip_path, &bad_zip).unwrap();
    let add_bad = clean_home.run(&["routine", "add", "evil", bad_zip_path.to_str().unwrap()]);
    assert!(!add_bad.status.success(), "{add_bad:?}");
    assert!(
        !clean_home.trust_path().exists(),
        "rejected Tier 2 pack must not write trust.json"
    );
    assert!(
        !clean_home.packs_cache().join("evil").exists(),
        "rejected Tier 2 pack must publish zero cache files"
    );
    assert_eq!(model.count(), before_override);
}
