#![cfg(test)]
//! Concurrent reasoning v2 rules: standardized negligible_weight, service identity binding,
//! unified offline/live sigmoid evaluator with check-set band fitting, deterministic hard_stops,
//! and optional top-level `rule` row metadata.
#![cfg(feature = "command")]

use crate::loopback::{self, Loopback, Reply};
use crate::support;
use serde_json::{Value, json};
use std::process::Output;
use thinkthen::{Allowed, BackendName, Code, Decide, Language, OffsetUnit, Settings, Step};

fn report(output: &Output) -> Value {
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn lines(output: &Output) -> Vec<Value> {
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    String::from_utf8(output.stdout.clone())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Standardized `negligible_weight`: a high-signal side question with wide variance
/// (`|w_raw| < cutoff` but `|w_std| >= cutoff`) is NOT flagged negligible, both standardized
/// and raw weights are reported, and any question referenced by `hard_stops` is never flagged.
#[test]
fn standardized_negligible_weight_and_hard_stop_exclusion() {
    let directory = tempfile::tempdir().unwrap();
    let path = |name| directory.path().join(name);
    let form = thinkthen::Annotate::new([
        ("main", Decide::new("Approve this record?").unwrap()),
        (
            "wide_signal",
            Decide::new("Strong wide-variance indicator?").unwrap(),
        ),
        (
            "noise",
            Decide::new("Unrelated constant question?").unwrap(),
        ),
        ("phi_guard", Decide::new("Contains patient PHI?").unwrap()),
    ])
    .unwrap();
    let engine = Settings::default()
        .with_backend(BackendName::Stub)
        .engine(|_| None)
        .unwrap();
    let sample = engine.run(&form, "example").unwrap();
    let mut template = serde_json::to_value(&sample).unwrap();
    let identity = template["source"]["question_identity"].clone();

    let count = 40_i64;
    let manifest_path = path("run.json");
    let rows_path = path("rows.jsonl");
    let key_path = path("key.jsonl");
    let holdout_path = path("holdout.json");
    let rule_path = path("rule.json");
    std::fs::write(
        &holdout_path,
        serde_json::to_string(&(33..=40).collect::<Vec<i64>>()).unwrap(),
    )
    .unwrap();
    let manifest = json!({
        "version": 1,
        "question": thinkthen::Question::from(form),
        "name": null,
        "question_identity": identity,
        "function": "annotate",
        "backend": "stub",
        "model": sample.source().model(),
        "service_identity": template["source"]["service_identity"],
        "input_representation": "text/v1",
        "offset_unit": "code_points",
        "expected_cases": (1..=count).collect::<Vec<_>>(),
    });
    std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();

    // `wide_signal` has extreme probabilities (0.0001 vs 0.9999 => log_odds +/- 9.21,
    // std dev ~9.21). Even with L2 regularization keeping |w_std| moderate (~0.35),
    // dividing by 9.21 shrinks |w_raw| to ~0.038 < 0.05!
    // Meanwhile `noise` and `phi_guard` are constant 0.5 (w_std == 0.0), so `noise`
    // is negligible while `phi_guard` (referenced by hard_stops) must NOT be flagged.
    let entry = |p: f64| json!({"function": "decide", "status": "answered", "answer": p >= 0.5, "probability": p});
    let mut saved = String::new();
    let mut labels = String::new();
    let label_identity = identity.as_str().unwrap().to_owned();
    for id in 1..=count {
        let gold = id % 2 == 0;
        // Perfect wide-variance signal (log_odds +/- 13.8): select picks L2 strength 1.0,
        // giving |w_std| ~0.37 (>= 0.05) while |w_raw| = |w_std| / 13.8 ~0.027 (< 0.05).
        let wide_p = if gold { 0.999_999 } else { 0.000_001 };
        template["id"] = json!(id);
        template["position"] = json!(id);
        template["status"] = json!("answered");
        template["answer"] = json!({
            "main": entry(0.5),
            "wide_signal": entry(wide_p),
            "noise": entry(0.5),
            "phi_guard": entry(0.5),
        });
        saved.push_str(&format!("{template}\n"));
        labels.push_str(&format!(
            "{}\n",
            json!({"case_id": id, "question_identity": label_identity, "gold": gold})
        ));
    }
    std::fs::write(&rows_path, saved).unwrap();
    std::fs::write(&key_path, labels).unwrap();

    // Run audit via general call with hard_stops referencing `phi_guard`.
    let request = json!({
        "operation": "audit",
        "manifest": manifest,
        "rows": std::fs::read_to_string(&rows_path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>(),
        "key": std::fs::read_to_string(&key_path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>(),
        "holdout": (33..=40).collect::<Vec<i64>>(),
        "fit": {
            "kind": "side_questions",
            "main": "main",
            "hard_stops": [{
                "question": "phi_guard",
                "polarity": "yes",
                "min_probability": 0.85,
                "outcome": true,
                "on_failure": "fail",
                "on_unsure": "unsure",
                "reason": "phi_leak_detected"
            }]
        }
    });
    let mut call = thinkthen::call(
        &request.to_string(),
        || panic!("audit is offline"),
        Language::Rust,
        OffsetUnit::Utf8,
    )
    .unwrap();
    let Step::Result(audit_report) = call.next_step().unwrap() else {
        panic!("audit returns one report");
    };

    // Both standardized and raw weights are reported.
    let std_weights = audit_report["standardized_weights"]
        .as_object()
        .expect("audit report includes standardized_weights");
    let raw_weights = audit_report["raw_weights"]
        .as_object()
        .expect("audit report includes raw_weights");
    let wide_std = std_weights["wide_signal"].as_f64().unwrap().abs();
    let wide_raw = raw_weights["wide_signal"].as_f64().unwrap().abs();
    assert!(
        wide_raw < 0.05 && wide_std >= 0.05,
        "expected wide_signal to have |w_raw| < 0.05 and |w_std| >= 0.05; got raw={wide_raw}, std={wide_std}"
    );
    let negligible: Vec<&str> = audit_report["negligible_weight"]
        .as_array()
        .expect("audit report includes negligible_weight")
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(
        !negligible.contains(&"wide_signal"),
        "high-signal wide-variance question must not be flagged negligible: {negligible:?}"
    );
    assert!(
        negligible.contains(&"noise"),
        "zero-signal noise question should be flagged negligible: {negligible:?}"
    );
    assert!(
        !negligible.contains(&"phi_guard"),
        "hard_stops question must never be flagged negligible: {negligible:?}"
    );
    // Also verify CLI audit --fit-side-questions saves a v2 rule with standardized_weights reported.
    let cli_out = support::command()
        .args(["audit"])
        .arg(&rows_path)
        .arg("--manifest")
        .arg(&manifest_path)
        .arg("--key")
        .arg(&key_path)
        .args(["--fit-side-questions", "main"])
        .arg("--save-rule")
        .arg(&rule_path)
        .arg("--holdout")
        .arg(&holdout_path)
        .output()
        .unwrap();
    let cli_report = report(&cli_out);
    assert!(cli_report.get("standardized_weights").is_some());
    assert!(cli_report.get("raw_weights").is_some());
    assert_eq!(cli_report["rule"]["version"], 2);
}

fn start_service() -> Loopback {
    Loopback::start(move |request| {
        let body = request.json().unwrap();
        let answers: serde_json::Map<String, Value> = body["questions"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, question)| {
                let text = question["instructions"].as_str().unwrap();
                let ans = if question["type"] == "choice" {
                    let probs = if text.contains("charge") {
                        json!({"billing": 0.8, "shipping": 0.1, "returns": 0.1})
                    } else {
                        json!({"billing": 0.1, "shipping": 0.5, "returns": 0.4})
                    };
                    json!({"type": "choice", "probabilities": probs})
                } else {
                    let p = if text.contains("checked") && text.contains("PASS") {
                        0.9
                    } else if text.contains("checked") {
                        0.1
                    } else if text.contains("send it back") {
                        0.9
                    } else if text.contains("parcel") {
                        0.1
                    } else {
                        0.5
                    };
                    json!({"type": "noul", "noul": p})
                };
                (name.clone(), ans)
            })
            .collect();
        Reply::json(200, &json!({"model": body["model"], "answers": answers}))
    })
    .unwrap()
}

/// Service identity binding on both `SideRule` and `ChoiceRule`:
/// - Same service under two different local backend names (including trailing slash normalization) is accepted.
/// - Two distinct services sharing a model name are refused by default.
/// - Standalone `--allow-model-mismatch` / `"allow_model_mismatch": true` works; `Allowed::serving()` refuses it.
/// - v1 rules are refused with `"refit this rule"`.
#[test]
fn service_identity_binding_and_mismatch_controls() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let server_a = start_service();
    let server_b = start_service();

    let config_dir = path("home/.config/thinkthen");
    std::fs::create_dir_all(&config_dir).unwrap();
    let config = json!({
        "backends": {
            "svc_a1": {
                "format": "systemone",
                "address": server_a.base(),
                "model": "clinic-v1",
                "key_variable": "TEST_SVC_KEY"
            },
            "svc_a2": {
                "format": "systemone",
                "address": format!("{}/", server_a.base()),
                "model": "clinic-v1",
                "key_variable": "TEST_SVC_KEY"
            },
            "svc_b": {
                "format": "systemone",
                "address": server_b.base(),
                "model": "clinic-v1",
                "key_variable": "TEST_SVC_KEY"
            }
        }
    });
    std::fs::write(config_dir.join("config.json"), config.to_string()).unwrap();

    let run_cmd = |args: &[&str]| -> Output {
        support::command()
            .current_dir(dir.path())
            .env("HOME", path("home"))
            .env("TEST_SVC_KEY", "synthetic-secret-token")
            .args(args)
            .output()
            .unwrap()
    };

    // 1. Fit a Decide SideRule on `svc_a1` via experiment freeze.
    let decide_records: String = (1..=40)
        .map(|id| {
            let text = if id % 2 == 0 {
                "Item PASS"
            } else {
                "Item FAIL"
            };
            format!("{}\n", json!({"id": id, "text": text}))
        })
        .collect();
    std::fs::write(path("decide-records.jsonl"), decide_records).unwrap();
    let decide_label_id = {
        let req = json!({
            "operation": "labels",
            "question": {"function": "decide", "question": "Is item ready?"},
            "answers": [{"id": 1, "answer": true}]
        });
        let mut call = thinkthen::call(
            &req.to_string(),
            || panic!("no engine"),
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap();
        let Step::Result(out) = call.next_step().unwrap() else {
            panic!();
        };
        out["labels"][0]["question_identity"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let decide_labels: String = (1..=40)
        .map(|id| {
            format!(
                "{}\n",
                json!({"case_id": id, "question_identity": decide_label_id, "gold": id % 2 == 0})
            )
        })
        .collect();
    std::fs::write(path("decide-labels.jsonl"), decide_labels).unwrap();
    std::fs::write(
        path("decide-spec.json"),
        json!({
            "main": "ready",
            "questions": {
                "ready": {"function": "decide", "question": "Is item ready?"},
                "checked": {"function": "decide", "question": "Was item checked?"}
            },
            "field": "/text",
            "records": "decide-records.jsonl",
            "labels": "decide-labels.jsonl",
            "split": {"held_out": (33..=40).collect::<Vec<i64>>()},
            "eval": "audit"
        })
        .to_string(),
    )
    .unwrap();
    let decide_freeze = report(&run_cmd(&[
        "experiment",
        "freeze",
        "decide-spec.json",
        "--backend",
        "svc_a1",
        "--batch",
        "8",
    ]));
    let side_rule_file = decide_freeze["rule_file"].as_str().unwrap().to_owned();
    let side_rule_text = std::fs::read_to_string(path(&side_rule_file)).unwrap();
    let side_rule_json: Value = serde_json::from_str(&side_rule_text).unwrap();

    // Verify saved-run manifest carries stable non-secret service_identity too.
    let saved_manifest_text =
        std::fs::read_to_string(path("decide-spec.experiment/run.json")).unwrap();
    let saved_manifest: Value = serde_json::from_str(&saved_manifest_text).unwrap();
    assert_eq!(saved_manifest["version"], 2, "{saved_manifest}");
    assert_eq!(
        saved_manifest["service_identity"], side_rule_json["service_identity"],
        "{saved_manifest}"
    );
    assert!(!saved_manifest_text.contains("svc_a1"));
    assert!(!saved_manifest_text.contains(server_a.base()));
    assert!(!saved_manifest_text.contains("synthetic-secret-token"));

    // Verify v2 metadata, service_identity fields, and zero leakage of local backend name or raw URL.
    assert_eq!(side_rule_json["version"], 2, "{side_rule_json}");
    assert_eq!(
        side_rule_json["service_identity"]["adapter_path"], "/v1/systemone",
        "{side_rule_json}"
    );
    assert!(
        side_rule_json["service_identity"]["address_digest"]
            .as_str()
            .unwrap()
            .starts_with("sha256:"),
        "{side_rule_json}"
    );
    assert_eq!(side_rule_json["service_identity"]["model"], "clinic-v1");
    assert!(!side_rule_text.contains("svc_a1"), "{side_rule_text}");
    assert!(
        !side_rule_text.contains(server_a.base()),
        "{side_rule_text}"
    );
    assert!(
        !side_rule_text.contains("synthetic-secret-token"),
        "{side_rule_text}"
    );

    // 2. Fit a ChoiceRule on `svc_a1` via experiment freeze.
    let teams = ["billing", "shipping", "returns"];
    let choice_records: String = (1..=60)
        .map(|id| {
            let text = match teams[(id % 3) as usize] {
                "billing" => "there is a charge on my card",
                "shipping" => "where is my parcel",
                _ => "where is my parcel, send it back",
            };
            format!("{}\n", json!({"id": id, "text": text}))
        })
        .collect();
    std::fs::write(path("choice-records.jsonl"), choice_records).unwrap();
    let choice_label_id = {
        let req = json!({
            "operation": "labels",
            "question": {"function": "choose", "question": "Which team?", "choices": teams},
            "answers": [{"id": 1, "answer": "billing"}]
        });
        let mut call = thinkthen::call(
            &req.to_string(),
            || panic!("no engine"),
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap();
        let Step::Result(out) = call.next_step().unwrap() else {
            panic!();
        };
        out["labels"][0]["question_identity"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let choice_labels: String = (1..=60)
        .map(|id| {
            format!(
                "{}\n",
                json!({"case_id": id, "question_identity": choice_label_id, "gold": teams[(id % 3) as usize]})
            )
        })
        .collect();
    std::fs::write(path("choice-labels.jsonl"), choice_labels).unwrap();
    std::fs::write(
        path("choice-spec.json"),
        json!({
            "main": "team",
            "questions": {
                "team": {"function": "choose", "question": "Which team?", "choices": teams},
                "back": {"function": "decide", "question": "send it back?"}
            },
            "field": "/text",
            "records": "choice-records.jsonl",
            "labels": "choice-labels.jsonl",
            "split": {"held_out": (49..=60).collect::<Vec<i64>>()},
            "eval": "audit"
        })
        .to_string(),
    )
    .unwrap();
    let choice_freeze = report(&run_cmd(&[
        "experiment",
        "freeze",
        "choice-spec.json",
        "--backend",
        "svc_a1",
        "--batch",
        "8",
    ]));
    let choice_rule_file = choice_freeze["rule_file"].as_str().unwrap().to_owned();
    let choice_rule_text = std::fs::read_to_string(path(&choice_rule_file)).unwrap();
    let choice_rule_json: Value = serde_json::from_str(&choice_rule_text).unwrap();
    assert_eq!(choice_rule_json["version"], 2, "{choice_rule_json}");
    assert_eq!(
        choice_rule_json["service_identity"],
        side_rule_json["service_identity"]
    );

    // 3. Same service under DIFFERENT local backend name (`svc_a2`, with trailing slash) ACCEPTED!
    std::fs::write(
        path("fresh.jsonl"),
        format!("{}\n", json!({"id": 1, "text": "Item PASS"})),
    )
    .unwrap();
    let accepted_decide = lines(&run_cmd(&[
        "decide",
        "--rule",
        &side_rule_file,
        "fresh.jsonl",
        "--json",
        "--backend",
        "svc_a2",
    ]));
    assert_eq!(accepted_decide.len(), 1);
    assert_eq!(
        accepted_decide[0]["source"]["service_identity"],
        side_rule_json["service_identity"]
    );
    let accepted_choose = lines(&run_cmd(&[
        "choose",
        "--rule",
        &choice_rule_file,
        "fresh.jsonl",
        "--json",
        "--backend",
        "svc_a2",
    ]));
    assert_eq!(accepted_choose.len(), 1);
    assert_eq!(
        accepted_choose[0]["source"]["service_identity"],
        choice_rule_json["service_identity"]
    );

    // 4. Distinct service (`svc_b`, different port) sharing the SAME model name REFUSED by default!
    for (cmd, rule_file) in [("decide", &side_rule_file), ("choose", &choice_rule_file)] {
        let before = server_b.count();
        let refused = run_cmd(&[
            cmd,
            "--rule",
            rule_file,
            "fresh.jsonl",
            "--json",
            "--backend",
            "svc_b",
        ]);
        assert_eq!(refused.status.code(), Some(2), "{cmd}: {refused:?}");
        assert_eq!(server_b.count(), before, "must fail closed before sending");
    }

    // 5. Explicit `--allow-model-mismatch` works on standalone CLI for both decide & choose!
    for (cmd, rule_file) in [("decide", &side_rule_file), ("choose", &choice_rule_file)] {
        let allowed = lines(&run_cmd(&[
            cmd,
            "--rule",
            rule_file,
            "--allow-model-mismatch",
            "fresh.jsonl",
            "--json",
            "--backend",
            "svc_b",
        ]));
        assert_eq!(allowed.len(), 1);
    }

    // 6. General call `"allow_model_mismatch": true` works in `Allowed::default()` and is REFUSED in `Allowed::serving()`!
    let mismatch_req = json!({
        "operation": "ask",
        "rule": side_rule_json,
        "allow_model_mismatch": true,
        "records": [{"id": 1, "text": "Item PASS"}]
    });
    let before_b = server_b.count();
    let refused_serving = Allowed::serving()
        .call(
            &mismatch_req.to_string(),
            || panic!("serving must refuse allow_model_mismatch before opening client"),
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap_err();
    assert_eq!(refused_serving.code(), Code::UsageNotAllowed);
    assert_eq!(server_b.count(), before_b);

    let mut standalone = Allowed::default()
        .call(
            &mismatch_req.to_string(),
            || {
                Settings::default()
                    .with_backend(BackendName::SystemOne)
                    .url(server_b.base())
                    .model("clinic-v1")
                    .engine(|key| (key == "THINKTHEN_API_KEY").then(|| loopback::KEY.to_owned()))
            },
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap();
    standalone.end_input();
    let Step::Result(row) = standalone.next_step().unwrap() else {
        panic!("expected row from standalone allow_model_mismatch");
    };
    assert_eq!(row["status"], "answered");

    // 7. v1 rules (both SideRule and ChoiceRule) are refused with `"refit this rule"`.
    for (cmd, mut rule_v1, fname) in [
        ("decide", side_rule_json.clone(), "side-v1.json"),
        ("choose", choice_rule_json.clone(), "choice-v1.json"),
    ] {
        rule_v1["version"] = json!(1);
        rule_v1.as_object_mut().unwrap().remove("service_identity");
        std::fs::write(path(fname), rule_v1.to_string()).unwrap();
        let refused = run_cmd(&[
            cmd,
            "--rule",
            fname,
            "fresh.jsonl",
            "--json",
            "--backend",
            "svc_a1",
        ]);
        assert_eq!(refused.status.code(), Some(2), "{cmd} v1: {refused:?}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            stderr.to_ascii_lowercase().contains("refit this rule"),
            "expected 'refit this rule' in stderr, got: {stderr}"
        );
    }
}

/// Unified offline/live evaluator + `check`-set band fitting + full `hard_stops` table + optional row `rule` field.
#[test]
fn unified_evaluator_check_band_fitting_and_hard_stops_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);

    // Build a saved annotate run where train predictions are perfectly separated
    // (0.01 vs 0.99), whereas check predictions have a middle ambiguous zone around 0.45..0.55.
    // Fitting the band on `train` would pick a narrow band, while fitting on `check` picks a wider band!
    let form = thinkthen::Annotate::new([
        ("main", Decide::new("Approve?").unwrap()),
        ("signal", Decide::new("Clear evidence?").unwrap()),
        (
            "contains_phi",
            Decide::new("Contains PHI?")
                .unwrap()
                .threshold(thinkthen::Threshold::band(0.3, 0.7).unwrap()),
        ),
        (
            "missing_consent",
            Decide::new("Missing patient consent?").unwrap(),
        ),
    ])
    .unwrap();

    // Start a deterministic loopback server whose replies are keyed by record text tags.
    let server = Loopback::start(move |request| {
        let body = request.json().unwrap();
        let mut answers = serde_json::Map::new();
        for (name, question) in body["questions"].as_object().unwrap() {
            let text = question["instructions"].as_str().unwrap();
            // Extract `KEY=VAL` from text like `main=0.8 signal=0.7 contains_phi=0.9 missing_consent=0.1`
            let key = if text.contains("Approve?") {
                "main="
            } else if text.contains("Clear evidence?") {
                "signal="
            } else if text.contains("Contains PHI?") {
                "contains_phi="
            } else {
                "missing_consent="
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
    .unwrap();

    let engine = Settings::default()
        .with_backend(BackendName::SystemOne)
        .url(server.base())
        .model("eval-v1")
        .engine(|k| (k == "THINKTHEN_API_KEY").then(|| loopback::KEY.to_owned()))
        .unwrap();
    let sample = engine
        .run(
            &form,
            "main=0.5 signal=0.5 contains_phi=0.1 missing_consent=0.1",
        )
        .unwrap();
    let mut template = serde_json::to_value(&sample).unwrap();
    let q_id = template["source"]["question_identity"].clone();
    let svc_id = template["source"]["service_identity"].clone();

    let label_id = q_id.as_str().unwrap().to_owned();

    // 40 cases: 1..=32 non-holdout (24 train, 8 check), 33..=40 holdout.
    // Under seed=0 SplitMix64 partition of 1..=32, all 24 training cases are cleanly separated
    // (0.95/0.05 => 0% train error, which would fit a minimal [0.49, 0.50) band), while two
    // check-partition cases (IDs 14 and 23) have borderline errors (0.25/0.75 => predicted ~0.44/0.56),
    // forcing a check-fitted band with max-error=0.05 to widen around [0.43, 0.57) and abstain on them.
    let manifest_path = path("band-run.json");
    let rows_path = path("band-rows.jsonl");
    let key_path = path("band-key.jsonl");
    let holdout_path = path("band-holdout.json");
    let rule_path = path("band-rule.json");
    std::fs::write(&holdout_path, "[33,34,35,36,37,38,39,40]").unwrap();
    let manifest = json!({
        "version": 1,
        "question": thinkthen::Question::from(form.clone()),
        "name": null,
        "question_identity": q_id,
        "function": "annotate",
        "backend": "systemone",
        "model": "eval-v1",
        "service_identity": svc_id,
        "input_representation": "text/v1",
        "offset_unit": "code_points",
        "expected_cases": (1..=40).collect::<Vec<i64>>(),
    });
    std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();

    let decide_entry = |p: f64| json!({"function": "decide", "status": "answered", "answer": p >= 0.5, "probability": p});
    let mut saved = String::new();
    let mut labels = String::new();
    let mut check_ambiguous_rows = Vec::new();
    let mut clean_rows = Vec::new();
    for id in 1..=40_i64 {
        let gold = id % 2 == 0;
        let p = if id == 14 {
            0.25 // check-only borderline error for gold=true
        } else if id == 23 {
            0.75 // check-only borderline error for gold=false
        } else if gold {
            0.95
        } else {
            0.05
        };
        template["id"] = json!(id);
        template["position"] = json!(id);
        template["status"] = json!("answered");
        template["answer"] = json!({
            "main": decide_entry(p),
            "signal": decide_entry(p),
            "contains_phi": decide_entry(0.1),
            "missing_consent": decide_entry(0.1),
        });
        if id == 14 || id == 23 {
            check_ambiguous_rows.push(template.clone());
        } else if id == 1 || id == 12 {
            clean_rows.push((gold, template.clone()));
        }
        saved.push_str(&format!("{template}\n"));
        labels.push_str(&format!(
            "{}\n",
            json!({"case_id": id, "question_identity": label_id, "gold": gold})
        ));
    }
    std::fs::write(&rows_path, saved).unwrap();
    std::fs::write(&key_path, labels).unwrap();

    // 1. Fit side rule with `--fit-band --max-error 0.05` and prove the band came from `check`, not `train`.
    let band_out = support::command()
        .arg("audit")
        .arg(&rows_path)
        .arg("--manifest")
        .arg(&manifest_path)
        .arg("--key")
        .arg(&key_path)
        .args([
            "--fit-side-questions",
            "main",
            "--fit-band",
            "--max-error",
            "0.05",
            "--save-rule",
        ])
        .arg(&rule_path)
        .arg("--holdout")
        .arg(&holdout_path)
        .output()
        .unwrap();
    let band_report = report(&band_out);
    let mut base_rule: Value = serde_json::from_slice(&std::fs::read(&rule_path).unwrap()).unwrap();
    assert_eq!(band_report["rule"], base_rule);
    let fitted_low = base_rule["threshold"]["low"]
        .as_f64()
        .expect("fitted [low, high) band has numeric low");
    let fitted_high = base_rule["threshold"]["high"]
        .as_f64()
        .expect("fitted [low, high) band has numeric high");
    assert!(
        fitted_low <= 0.44 && fitted_high >= 0.56,
        "expected check-fitted band wide enough to cover check-only errors (~0.44..0.56), not train's [0.49, 0.50): [{fitted_low}, {fitted_high})"
    );
    // Applying the fitted band offline must abstain (`unsure`) on check-only ambiguous rows while answering clean rows.
    for row in &check_ambiguous_rows {
        let apath = path("check-ambiguous.jsonl");
        std::fs::write(&apath, format!("{row}\n")).unwrap();
        let out = support::command()
            .arg("audit")
            .arg(&apath)
            .arg("--apply-side-rule")
            .arg(&rule_path)
            .output()
            .unwrap();
        let pred = lines(&out).into_iter().next().unwrap();
        assert_eq!(
            pred["status"], "unsure",
            "check-fitted band must abstain on check-set ambiguous row: {pred}"
        );
    }
    for (gold, row) in &clean_rows {
        let apath = path("check-clean.jsonl");
        std::fs::write(&apath, format!("{row}\n")).unwrap();
        let out = support::command()
            .arg("audit")
            .arg(&apath)
            .arg("--apply-side-rule")
            .arg(&rule_path)
            .output()
            .unwrap();
        let pred = lines(&out).into_iter().next().unwrap();
        assert_eq!(pred["status"], "answered");
        assert_eq!(pred["answer"], *gold);
    }

    // 2. Construct deterministic rule with known intercept=0, weights={main:1, signal:0, contains_phi:0, missing_consent:0},
    //    band [0.4, 0.6) so sigmoid(log_odds(main)) == main!
    base_rule["intercept"] = json!(0.0);
    base_rule["weights"] = json!({
        "main": 1.0,
        "signal": 0.0,
        "contains_phi": 0.0,
        "missing_consent": 0.0,
    });
    base_rule["threshold"] = json!({"low": 0.4, "high": 0.6});

    let ask_live = |rule: &Value, record: &str| -> Value {
        let req = json!({
            "operation": "ask",
            "rule": rule,
            "records": [record]
        });
        let mut call = thinkthen::call(
            &req.to_string(),
            || {
                Settings::default()
                    .with_backend(BackendName::SystemOne)
                    .url(server.base())
                    .model("eval-v1")
                    .engine(|k| (k == "THINKTHEN_API_KEY").then(|| loopback::KEY.to_owned()))
            },
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap();
        call.end_input();
        let Step::Result(row) = call.next_step().unwrap() else {
            panic!("expected one row");
        };
        row
    };

    let apply_offline = |rule: &Value, annotate_row: &Value| -> Value {
        let rpath = path("offline-rule.json");
        let apath = path("offline-row.jsonl");
        std::fs::write(&rpath, rule.to_string()).unwrap();
        std::fs::write(&apath, format!("{annotate_row}\n")).unwrap();
        let out = support::command()
            .arg("audit")
            .arg(&apath)
            .arg("--apply-side-rule")
            .arg(&rpath)
            .output()
            .unwrap();
        lines(&out).into_iter().next().unwrap()
    };

    // 3. Admission rejections for invalid hard_stops.
    let reject = |bad_rule: &Value, label: &str| {
        let req = json!({"operation": "ask", "rule": bad_rule, "records": ["x"]});
        let err = thinkthen::call(
            &req.to_string(),
            || panic!("must reject at admission: {label}"),
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap_err();
        assert_eq!(err.code(), Code::UsageQuestion, "{label}: {err}");
    };
    {
        // Conflicting outcomes (`true` and `false`) refused.
        let mut bad = base_rule.clone();
        bad["hard_stops"] = json!([
            {"question": "contains_phi", "polarity": "yes", "min_probability": 0.85, "outcome": true},
            {"question": "missing_consent", "polarity": "yes", "min_probability": 0.85, "outcome": false}
        ]);
        reject(&bad, "conflicting hard_stops outcomes");

        // `on_failure: "trigger"` on `outcome: "unsure"` refused.
        let mut bad = base_rule.clone();
        bad["hard_stops"] = json!([
            {"question": "contains_phi", "polarity": "yes", "min_probability": 0.85, "outcome": "unsure", "on_failure": "trigger"}
        ]);
        reject(&bad, "on_failure trigger with unsure outcome");

        // Unknown field (`precedence`) refused.
        let mut bad = base_rule.clone();
        bad["hard_stops"] = json!([
            {"question": "contains_phi", "polarity": "yes", "min_probability": 0.85, "outcome": true, "precedence": 1}
        ]);
        reject(&bad, "unknown hard_stop field");

        // `min_probability` == 0.0 refused.
        let mut bad = base_rule.clone();
        bad["hard_stops"] = json!([
            {"question": "contains_phi", "polarity": "yes", "min_probability": 0.0, "outcome": true}
        ]);
        reject(&bad, "min_probability zero");

        // Question not in form refused.
        let mut bad = base_rule.clone();
        bad["hard_stops"] = json!([
            {"question": "nonexistent", "polarity": "yes", "min_probability": 0.85, "outcome": true}
        ]);
        reject(&bad, "unknown stop question");
    }

    // 4. Test every branch of the deterministic hard_stops table + offline/live bit-for-bit match!
    let mut stop_rule = base_rule.clone();
    stop_rule["hard_stops"] = json!([{
        "question": "contains_phi",
        "polarity": "yes",
        "min_probability": 0.85,
        "outcome": true,
        "on_failure": "fail",
        "on_unsure": "unsure",
        "reason": "phi_leak_detected"
    }]);

    // 4a. Triggered boolean stop (main=0.1 would normally be false, but contains_phi=0.9 >= 0.85 overrides to true, omitting row probability).
    let triggered = ask_live(
        &stop_rule,
        "main=0.1 signal=0.2 contains_phi=0.9 missing_consent=0.1",
    );
    support::assert_described("ask", &triggered);
    assert_eq!(triggered["status"], "answered", "{triggered}");
    assert_eq!(triggered["answer"], true, "{triggered}");
    assert!(
        triggered.get("probability").is_none(),
        "hard-stop boolean override must omit row probability: {triggered}"
    );
    assert!(
        triggered.get("detail").is_none(),
        "decide row must never carry detail: {triggered}"
    );
    assert_eq!(
        triggered["rule"]["triggered_hard_stops"],
        json!(["phi_leak_detected"])
    );
    assert!(triggered["rule"]["combined_probability"].is_f64());
    assert_eq!(triggered["rule"]["main"], 0.1);
    assert_eq!(triggered["rule"]["sides"]["contains_phi"], 0.9);
    // Offline apply matches bit-for-bit!
    let live_ann = serde_json::to_value(
        engine
            .run(
                &form,
                "main=0.1 signal=0.2 contains_phi=0.9 missing_consent=0.1",
            )
            .unwrap(),
    )
    .unwrap();
    let offline_triggered = apply_offline(&stop_rule, &live_ann);
    assert_eq!(offline_triggered["status"], "answered");
    assert_eq!(offline_triggered["answer"], true);
    assert_eq!(offline_triggered["probability"], Value::Null);
    assert_eq!(offline_triggered["rule"], triggered["rule"]);
    // An older saved row without `service_identity` resolves to the built-in URL digest,
    // so it must be refused against a v2 rule fitted on this custom loopback address.
    {
        let mut older_row = live_ann.clone();
        older_row["source"]
            .as_object_mut()
            .unwrap()
            .remove("service_identity");
        let rpath = path("offline-rule-custom.json");
        let apath = path("offline-older-row.jsonl");
        std::fs::write(&rpath, stop_rule.to_string()).unwrap();
        std::fs::write(&apath, format!("{older_row}\n")).unwrap();
        let refused = support::command()
            .arg("audit")
            .arg(&apath)
            .arg("--apply-side-rule")
            .arg(&rpath)
            .output()
            .unwrap();
        assert_eq!(
            refused.status.code(),
            Some(2),
            "older saved row without service_identity must be refused against custom-URL v2 rule: {refused:?}"
        );
    }

    // 4b. Normal band evaluation: below low (<0.4 -> false), in band [0.4, 0.6) -> unsure, above high (>=0.6 -> true).
    for (main_p, expected_status, expected_answer) in [
        (0.2, "answered", Some(false)),
        (0.5, "unsure", None),
        (0.8, "answered", Some(true)),
    ] {
        let rec = format!("main={main_p} signal=0.5 contains_phi=0.1 missing_consent=0.1");
        let live_row = ask_live(&stop_rule, &rec);
        support::assert_described("ask", &live_row);
        let ann_row = serde_json::to_value(engine.run(&form, &rec).unwrap()).unwrap();
        let off_row = apply_offline(&stop_rule, &ann_row);
        assert_eq!(live_row["status"], expected_status, "{live_row}");
        assert_eq!(off_row["status"], expected_status, "{off_row}");
        assert_eq!(
            live_row.get("answer").and_then(Value::as_bool),
            expected_answer
        );
        assert_eq!(off_row["answer"].as_bool(), expected_answer);
        assert_eq!(
            live_row["probability"].as_f64().unwrap().to_bits(),
            off_row["probability"].as_f64().unwrap().to_bits(),
            "offline and live probabilities must match bit-for-bit"
        );
        assert_eq!(live_row["rule"]["triggered_hard_stops"], json!([]));
        assert_eq!(live_row["rule"], off_row["rule"]);
        assert!(live_row.get("detail").is_none());
    }

    // 4c. Failed stop with `on_failure: "fail"` -> Failed even when main succeeded.
    let failed_stop = ask_live(
        &stop_rule,
        "main=0.9 signal=0.5 contains_phi=FAIL missing_consent=0.1",
    );
    assert_eq!(failed_stop["status"], "failed", "{failed_stop}");

    // 4d. Failed stop with `on_failure: "trigger"` (boolean outcome=true) -> Answered(true), no row probability, combined_probability: null.
    let mut trigger_on_fail = stop_rule.clone();
    trigger_on_fail["hard_stops"][0]["on_failure"] = json!("trigger");
    let triggered_fail = ask_live(
        &trigger_on_fail,
        "main=0.1 signal=0.5 contains_phi=FAIL missing_consent=0.1",
    );
    support::assert_described("ask", &triggered_fail);
    assert_eq!(triggered_fail["status"], "answered", "{triggered_fail}");
    assert_eq!(triggered_fail["answer"], true, "{triggered_fail}");
    assert!(triggered_fail.get("probability").is_none());
    assert_eq!(triggered_fail["rule"]["combined_probability"], Value::Null);
    assert_eq!(
        triggered_fail["rule"]["triggered_hard_stops"],
        json!(["phi_leak_detected"])
    );

    // 4e. `unsure` stop with default `on_unsure: "unsure"`:
    //     contains_phi has band [0.3, 0.7), so contains_phi=0.5 returns status=unsure!
    //     With all weighted questions present -> status=unsure, probability=combined_probability.
    let unsure_stop = ask_live(
        &stop_rule,
        "main=0.9 signal=0.5 contains_phi=0.5 missing_consent=0.1",
    );
    support::assert_described("ask", &unsure_stop);
    assert_eq!(unsure_stop["status"], "unsure", "{unsure_stop}");
    assert_eq!(
        unsure_stop["probability"],
        unsure_stop["rule"]["combined_probability"]
    );
    //     With another weighted question failing (signal=FAIL => no combined_probability) -> Failed!
    let unsure_no_prob = ask_live(
        &stop_rule,
        "main=0.9 signal=FAIL contains_phi=0.5 missing_consent=0.1",
    );
    assert_eq!(unsure_no_prob["status"], "failed", "{unsure_no_prob}");

    // 4f. `unsure` stop with `on_unsure: "trigger"` -> triggers boolean stop, omits row probability.
    let mut trigger_on_unsure = stop_rule.clone();
    trigger_on_unsure["hard_stops"][0]["on_unsure"] = json!("trigger");
    let trig_unsure = ask_live(
        &trigger_on_unsure,
        "main=0.1 signal=0.5 contains_phi=0.5 missing_consent=0.1",
    );
    support::assert_described("ask", &trig_unsure);
    assert_eq!(trig_unsure["status"], "answered", "{trig_unsure}");
    assert_eq!(trig_unsure["answer"], true);
    assert!(trig_unsure.get("probability").is_none());
    assert_eq!(
        trig_unsure["rule"]["triggered_hard_stops"],
        json!(["phi_leak_detected"])
    );

    // 4g. `unsure` stop with `on_unsure: "pass"` -> falls through to linear scoring (main=0.1 -> false).
    let mut pass_on_unsure = stop_rule.clone();
    pass_on_unsure["hard_stops"][0]["on_unsure"] = json!("pass");
    let passed_unsure = ask_live(
        &pass_on_unsure,
        "main=0.1 signal=0.5 contains_phi=0.5 missing_consent=0.1",
    );
    assert_eq!(passed_unsure["status"], "answered", "{passed_unsure}");
    assert_eq!(passed_unsure["answer"], false);
    assert!(passed_unsure["probability"].is_f64());

    // 4h. `polarity: "no"` with `outcome: false` triggers when `1 - P(yes) >= min_probability`.
    let mut no_polarity_rule = base_rule.clone();
    no_polarity_rule["hard_stops"] = json!([{
        "question": "missing_consent",
        "polarity": "no",
        "min_probability": 0.85,
        "outcome": false,
        "reason": "no_consent_block"
    }]);
    let no_pol = ask_live(
        &no_polarity_rule,
        "main=0.9 signal=0.5 contains_phi=0.1 missing_consent=0.1",
    );
    support::assert_described("ask", &no_pol);
    assert_eq!(no_pol["status"], "answered", "{no_pol}");
    assert_eq!(no_pol["answer"], false);
    assert!(no_pol.get("probability").is_none());
    assert_eq!(
        no_pol["rule"]["triggered_hard_stops"],
        json!(["no_consent_block"])
    );

    // 4i. `outcome: "unsure"` triggered by `p >= min_probability`:
    //     Returns Unsure when combined_probability exists, Failed when missing.
    let mut unsure_outcome_rule = base_rule.clone();
    unsure_outcome_rule["hard_stops"] = json!([{
        "question": "contains_phi",
        "polarity": "yes",
        "min_probability": 0.85,
        "outcome": "unsure",
        "reason": "escalate_phi"
    }]);
    let esc_unsure = ask_live(
        &unsure_outcome_rule,
        "main=0.9 signal=0.5 contains_phi=0.9 missing_consent=0.1",
    );
    support::assert_described("ask", &esc_unsure);
    assert_eq!(esc_unsure["status"], "unsure", "{esc_unsure}");
    assert_eq!(
        esc_unsure["rule"]["triggered_hard_stops"],
        json!(["escalate_phi"])
    );
    let esc_failed = ask_live(
        &unsure_outcome_rule,
        "main=0.9 signal=FAIL contains_phi=0.9 missing_consent=0.1",
    );
    assert_eq!(esc_failed["status"], "failed", "{esc_failed}");
}
