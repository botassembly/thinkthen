#![cfg(test)]
//! Offline audit exercises the actual command and its separate report stream.
#![cfg(feature = "command")]
use crate::loopback;
use crate::support;
use serde_json::{Value, json};
use thinkthen::{BackendName, Decide, OffsetUnit, Settings};
fn inputs(
    directory: &std::path::Path,
) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let question = Decide::new("Is it ready?").unwrap();
    let engine = Settings::default()
        .with_backend(BackendName::Stub)
        .engine(|_| None)
        .unwrap();
    let row = engine.run(&question, "ready").unwrap();
    let question: thinkthen::Question = question.into();
    let manifest = json!({
        "version": 1,
        "function": row.function(),
        "question": question,
        "name": null,
        "question_identity": row.source().question_identity(),
        "backend": "stub",
        "model": row.source().model(),
        "input_representation": "text/v1",
        "offset_unit": "utf8",
        "expected_cases": [1, 2],
    });
    let rows = directory.join("rows.jsonl");
    let meta = directory.join("run.json");
    let key = directory.join("gold.jsonl");
    let mut value = serde_json::to_value(&row).unwrap();
    value["id"] = json!(1);
    std::fs::write(&rows, format!("{value}\n")).unwrap();
    std::fs::write(&meta, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let gold = json!({"case_id":1,"question_identity":manifest["question_identity"],"gold":!row.answer().unwrap()});
    let absent = json!({"case_id":2,"question_identity":manifest["question_identity"],"gold":true});
    std::fs::write(&key, format!("{gold}\n{absent}\n")).unwrap();
    (rows, meta, key)
}
#[test]
fn audit_grades_without_credentials_or_network_and_keeps_missing_results() {
    let directory = tempfile::tempdir().unwrap();
    let (rows, manifest, key) = inputs(directory.path());
    let trap = loopback::Loopback::noul(0.9).unwrap();
    let output = support::command()
        .arg("audit")
        .arg(&rows)
        .arg("--manifest")
        .arg(&manifest)
        .arg("--key")
        .arg(&key)
        .args(["--bins", "2"])
        .env("THINKTHEN_URL", trap.base())
        .env("OPENAI_BASE_URL", trap.base())
        .env("THINKTHEN_MAX_REQUESTS", "invalid-inference-setting")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["counts"]["correct"], 0);
    assert_eq!(report["counts"]["wrong"], 1);
    assert_eq!(report["counts"]["labeled_cases"], 2);
    assert_eq!(report["counts"]["missing_results"], 1);
    assert_eq!(report["coverage"], 0.5);
    assert_eq!(report["bins"].as_array().unwrap().len(), 2);
    assert_eq!(trap.count(), 0);
    for option in [
        vec!["--backend", "stub"],
        vec!["--bins", "0"],
        vec!["--max-requests", "0"],
        vec!["--usage=false"],
    ] {
        let output = support::command()
            .arg("audit")
            .arg(&rows)
            .arg("--manifest")
            .arg(&manifest)
            .arg("--key")
            .arg(&key)
            .args(option)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty());
    }
    let output = support::command()
        .arg("audit")
        .arg(&rows)
        .arg("--manifest")
        .arg(&manifest)
        .arg("--key")
        .arg(&key)
        .arg("--quiet")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
}

#[test]
fn saved_manifest_key_and_rows_form_a_complete_offline_example() {
    let directory = tempfile::tempdir().unwrap();
    let documents: Vec<Value> =
        serde_json::from_str(include_str!("../../../../construction/audit-example.json")).unwrap();
    assert_eq!(documents.len(), 3);
    let paths = [
        directory.path().join("run.json"),
        directory.path().join("rows.jsonl"),
        directory.path().join("gold.jsonl"),
    ];
    for (path, body) in paths.iter().zip(documents) {
        std::fs::write(path, serde_json::to_vec(&body).unwrap()).unwrap();
    }
    let output = support::command()
        .arg("audit")
        .arg(&paths[1])
        .arg("--manifest")
        .arg(&paths[0])
        .arg("--key")
        .arg(&paths[2])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["counts"]["correct"], 1);
    assert_eq!(report["counts"]["missing_results"], 2);
    assert_eq!(report["coverage"], 1.0);
}

#[test]
fn threshold_fitting_uses_training_and_keeps_the_current_bar_without_a_held_out_gain() {
    let directory = tempfile::tempdir().unwrap();
    let (rows, manifest, key) = inputs(directory.path());
    let mut run: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    run["expected_cases"] = json!([1, 2, 3, 4]);
    std::fs::write(&manifest, run.to_string()).unwrap();
    let template: Value = serde_json::from_slice(&std::fs::read(&rows).unwrap()).unwrap();
    let holdout = directory.path().join("held-out.json");
    std::fs::write(&holdout, "[3,4]").unwrap();

    for (held_negative, current_accuracy) in [(0.65, 0.5), (0.25, 1.0)] {
        let mut saved = String::new();
        let mut labels = String::new();
        for (id, probability, gold) in [
            (1, 0.74, false),
            (2, 0.76, true),
            (3, held_negative, false),
            (4, 0.8, true),
        ] {
            let mut row = template.clone();
            row["id"] = json!(id);
            row["position"] = json!(id);
            row["probability"] = json!(probability);
            row["answer"] = json!(probability >= 0.5);
            row["item"] = json!({"document": if id < 3 { "a" } else { "b" }});
            saved.push_str(&format!("{row}\n"));
            let label =
                json!({"case_id":id,"question_identity":run["question_identity"],"gold":gold});
            labels.push_str(&format!("{label}\n"));
        }
        std::fs::write(&rows, saved).unwrap();
        std::fs::write(&key, labels).unwrap();
        let mut command = support::command();
        command
            .arg("audit")
            .arg(&rows)
            .arg("--manifest")
            .arg(&manifest)
            .arg("--key")
            .arg(&key)
            .arg("--fit-threshold")
            .arg("--holdout")
            .arg(&holdout);
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["training_cases"], 2);
        assert_eq!(report["held_out_cases"], 2);
        assert_eq!(report["default_threshold"], 0.5);
        assert_eq!(report["fitted_threshold"], 0.75);
        assert_eq!(report["current"]["accuracy"], current_accuracy);
        assert_eq!(report["current"]["balanced_accuracy"], current_accuracy);
        assert_eq!(report["fitted"]["accuracy"], 1.0);
        assert_eq!(report["fitted"]["balanced_accuracy"], 1.0);
        // Two held-out cases are two groups, too few to judge any gain.
        assert_eq!(report["recommendation"], "too_few_groups");
    }
}

fn saved_run(manifest: &std::path::Path, question: thinkthen::Question, count: i64) -> Value {
    saved_named_run(manifest, question, count, None)
}

fn saved_named_run(
    manifest: &std::path::Path,
    question: thinkthen::Question,
    count: i64,
    name: Option<&str>,
) -> Value {
    let engine = Settings::default()
        .with_backend(BackendName::Stub)
        .engine(|_| None)
        .unwrap();
    let mut request = thinkthen::Request::new(question.clone()).with_records([json!("sample")]);
    if let Some(name) = name {
        request = request.named(name).unwrap();
    }
    let call = engine.open_request(&request, OffsetUnit::Utf8).unwrap();
    let row = call.rows().next().unwrap().unwrap();
    let metadata = json!({
        "version": 1,
        "function": row.function(),
        "question": question,
        "name": name,
        "question_identity": row.source().question_identity(),
        "backend": "stub",
        "model": row.source().model(),
        "input_representation": "text/v1",
        "offset_unit": "utf8",
        "expected_cases": (1..=count).collect::<Vec<_>>(),
    });
    std::fs::write(manifest, serde_json::to_vec(&metadata).unwrap()).unwrap();
    serde_json::to_value(row).unwrap()
}

fn audit_command(
    rows: &std::path::Path,
    manifest: &std::path::Path,
    key: &std::path::Path,
) -> std::process::Command {
    let mut command = support::command();
    command
        .arg("audit")
        .arg(rows)
        .arg("--manifest")
        .arg(manifest)
        .arg("--key")
        .arg(key);
    command
}

/// The library refuses split settings without a fit, so the command words
/// the refusal as every other caller reads it.
#[test]
fn split_settings_without_a_fit_are_refused_by_the_library() {
    let directory = tempfile::tempdir().unwrap();
    let (rows, manifest, key) = inputs(directory.path());
    for setting in [["--seed", "3"], ["--group-by", "/group"]] {
        let output = audit_command(&rows, &manifest, &key)
            .args(setting)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert_eq!(support::reported(&output), "usage.question", "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("holdout, seed and group_by apply only to a fit"),
            "{stderr}"
        );
    }
}

#[test]
fn threshold_fitting_supports_filter_and_choice_confidence_on_seeded_groups() {
    let directory = tempfile::tempdir().unwrap();
    let manifest = directory.path().join("run.json");
    let rows = directory.path().join("rows.jsonl");
    let key = directory.path().join("key.jsonl");
    for (question, wrong, right, gold_no, gold_yes) in [
        (
            thinkthen::Filter::new("Keep?").unwrap().into(),
            json!(true),
            json!(true),
            json!(false),
            json!(true),
        ),
        (
            thinkthen::Choose::with_strings("Which?", ["a", "b"])
                .unwrap()
                .into(),
            json!("a"),
            json!("b"),
            json!("b"),
            json!("b"),
        ),
    ] {
        let mut template = saved_run(&manifest, question, 4);
        template["status"] = json!("answered");
        let mut saved = String::new();
        let mut labels = String::new();
        for id in 1..=4 {
            let (probability, answer, gold) = if id % 2 == 1 {
                (0.74, &wrong, &gold_no)
            } else {
                (0.76, &right, &gold_yes)
            };
            template["id"] = json!(id);
            template["position"] = json!(id);
            template["probability"] = json!(probability);
            template["answer"] = answer.clone();
            template["item"] = json!({"document": (id - 1) / 2});
            saved.push_str(&format!("{template}\n"));
            let label = json!({
                "case_id": id,
                "question_identity": template["source"]["question_identity"],
                "gold": gold,
            });
            labels.push_str(&format!("{label}\n"));
        }
        std::fs::write(&rows, saved).unwrap();
        std::fs::write(&key, labels).unwrap();

        let output = audit_command(&rows, &manifest, &key)
            .args([
                "--fit-threshold",
                "--seed",
                "17",
                "--group-by",
                "/item/document",
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["training_cases"], 2);
        assert_eq!(report["held_out_cases"], 2);
        assert_eq!(report["fitted_threshold"], 0.75);
        assert_eq!(report["current"]["balanced_accuracy"], 0.5);
        assert_eq!(report["fitted"]["balanced_accuracy"], 1.0);
        // Both held-out cases come from one document, so the gain is not judged.
        assert_eq!(report["paired_gain"]["groups"], 1);
        assert_eq!(report["recommendation"], "too_few_groups");

        // One general request carrying the same run, labels and fit gives the same report.
        let lines = |path: &std::path::Path| {
            std::fs::read_to_string(path)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect::<Vec<Value>>()
        };
        let run: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
        let request = json!({"operation": "audit", "manifest": run, "rows": lines(&rows),
            "key": lines(&key), "fit": {"kind": "threshold"}, "seed": 17,
            "group_by": "/item/document"});
        let call = directory.path().join("call.json");
        std::fs::write(&call, request.to_string()).unwrap();
        let called = support::command().arg("call").arg(&call).output().unwrap();
        assert_eq!(called.status.code(), Some(0), "{called:?}");
        let called: Value = serde_json::from_slice(&called.stdout).unwrap();
        assert_eq!(called, report);
        support::assert_described("audit", &called);
    }
}

#[test]
fn wording_comparison_requires_a_clear_paired_held_out_gain() {
    let directory = tempfile::tempdir().unwrap();
    let path = |name| directory.path().join(name);
    let key = path("key.jsonl");
    let holdout = path("holdout.json");
    std::fs::write(&holdout, "[3,4,5,6,7,8,9,10,11,12]").unwrap();
    let current = saved_run(
        &path("current.json"),
        Decide::new("Is it ready?").unwrap().into(),
        12,
    );
    let candidate = saved_run(
        &path("candidate.json"),
        Decide::new("Can it go now?").unwrap().into(),
        12,
    );
    let third = saved_run(
        &path("third.json"),
        Decide::new("Is it prepared?").unwrap().into(),
        12,
    );
    let write_rows = |name, template: &Value, answer: &dyn Fn(i64) -> bool| {
        let mut rows = String::new();
        for id in (1..=12).rev() {
            let mut row = template.clone();
            row["position"] = json!(id);
            row["id"] = json!(id);
            row["status"] = json!("answered");
            row["answer"] = json!(answer(id));
            row["probability"] = json!(if answer(id) { 0.9 } else { 0.1 });
            rows.push_str(&format!("{row}\n"));
        }
        std::fs::write(path(name), rows).unwrap();
    };
    write_rows("current.jsonl", &current, &|_| false);
    write_rows("third.jsonl", &third, &|id| id > 2 && id % 2 == 0);
    let labels = (1..=12)
        .map(|id| {
            let label = json!({
                "case_id":id,
                "question_identity":current["source"]["question_identity"],
                "gold":id % 2 == 0,
            });
            format!("{label}\n")
        })
        .collect::<String>();
    std::fs::write(&key, labels).unwrap();

    for (all_even, accuracy, gain, recommendation) in [
        (true, 1.0, 0.5, "switch_wording"),
        (false, 0.6, 0.1, "keep_current"),
    ] {
        write_rows("candidate.jsonl", &candidate, &|id| {
            id % 2 == 0 && (all_even || id <= 4)
        });
        let output = audit_command(&path("current.jsonl"), &path("current.json"), &key)
            .arg("--compare-wording")
            .arg(path("candidate.jsonl"))
            .arg(path("candidate.json"))
            .arg("--compare-wording")
            .arg(path("third.jsonl"))
            .arg(path("third.json"))
            .arg("--holdout")
            .arg(&holdout)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["held_out_cases"], 10);
        assert_eq!(report["wordings"].as_array().unwrap().len(), 3);
        assert_eq!(report["wordings"][0]["scores"]["accuracy"], 0.5);
        assert_eq!(report["wordings"][1]["scores"]["accuracy"], accuracy);
        assert!(report["wordings"][2]["paired_gain"].is_null());
        assert!(
            (report["wordings"][1]["scores"]["balanced_accuracy"]
                .as_f64()
                .unwrap()
                - accuracy)
                .abs()
                < 1e-12,
            "{report}"
        );
        let difference = &report["wordings"][1]["paired_gain"]["accuracy"];
        assert!((difference["estimate"].as_f64().unwrap() - gain).abs() < 1e-12);
        let lower = report["wordings"][1]["paired_gain"]["balanced_accuracy"]["interval_95"][0]
            .as_f64()
            .unwrap();
        assert_eq!(lower > 0.0, all_even);
        assert_eq!(report["recommendation"], recommendation);
        assert_eq!(report["recommended_wording"], usize::from(all_even));
    }
}

#[test]
fn side_questions_fit_log_odds_and_keep_only_a_held_out_gain() {
    let directory = tempfile::tempdir().unwrap();
    let path = |name| directory.path().join(name);
    let manifest = path("form.json");
    let rows = path("forms.jsonl");
    let key = path("key.jsonl");
    let holdout = path("holdout.json");
    std::fs::write(&holdout, "[9,10,11,12,13,14,15,16]").unwrap();
    let form = thinkthen::Annotate::new([
        ("main", Decide::new("Is it ready?").unwrap()),
        (
            "side",
            Decide::new("Was the final check completed?").unwrap(),
        ),
    ])
    .unwrap();
    let mut row = saved_named_run(&manifest, form.into(), 16, Some("parcel"));
    let identity = row["source"]["question_identity"].clone();
    let entry = |probability: f64| json!({"function":"decide","status":"answered","answer":probability >= 0.5,"probability":probability});

    for (informative, filename, recommendation, expected_accuracy) in [
        (true, "fitted.json", "use_side_questions", 1.0),
        (false, "no_gain.json", "drop_side_questions", 0.5),
    ] {
        let rule = path(filename);
        let mut saved = String::new();
        let mut labels = String::new();
        for id in 1..=16 {
            let gold = id % 2 == 0;
            let side = if informative {
                match (id <= 8, gold) {
                    (true, false) => 0.001,
                    (true, true) => 0.04,
                    (false, false) => 0.003,
                    (false, true) => 0.009,
                }
            } else {
                0.5
            };
            row["status"] = json!("answered");
            row["id"] = json!(id);
            row["position"] = json!(id);
            row["answer"] = json!({"main": entry(0.5), "side": entry(side)});
            saved.push_str(&format!("{row}\n"));
            let label = json!({"case_id":id,"question_identity":identity,"gold":gold});
            labels.push_str(&format!("{label}\n"));
        }
        std::fs::write(&rows, saved).unwrap();
        std::fs::write(&key, labels).unwrap();
        let output = audit_command(&rows, &manifest, &key)
            .args(["--fit-side-questions", "main"])
            .arg("--save-rule")
            .arg(&rule)
            .arg("--holdout")
            .arg(&holdout)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["training_cases"], 6);
        assert_eq!(report["check_cases"], 2);
        assert_eq!(report["held_out_cases"], 8);
        assert_eq!(report["main"]["accuracy"], 0.5);
        assert_eq!(report["combined"]["accuracy"], expected_accuracy);
        assert_eq!(report["combined"]["balanced_accuracy"], expected_accuracy);
        assert_eq!(
            report["paired_gain"]["accuracy"]["estimate"],
            expected_accuracy - 0.5
        );
        assert_eq!(report["recommendation"], recommendation);
        let saved_rule: Value = serde_json::from_slice(&std::fs::read(&rule).unwrap()).unwrap();
        assert_eq!(report["rule"], saved_rule);
        assert_eq!(saved_rule["feature_form"], "log_odds");
        let weight = saved_rule["weights"]["side"].as_f64().unwrap();
        assert_eq!(weight > 0.0, informative);

        if informative {
            let fresh = path("fresh.jsonl");
            let mut input = String::new();
            for (id, side) in [
                (101, entry(0.003)),
                (102, entry(0.009)),
                (
                    103,
                    json!({
                        "function": "decide", "status": "failed",
                        "error": {"code": thinkthen::Code::RecordMissing, "message": "missing text"},
                    }),
                ),
                (104, entry(0.0)),
                (105, entry(1.0)),
            ] {
                row["id"] = json!(id);
                row["position"] = json!(id - 100);
                row["answer"] = json!({"main": entry(0.5), "side": side});
                input.push_str(&format!("{row}\n"));
            }
            std::fs::write(&fresh, input).unwrap();
            let apply = |rule: &std::path::Path| {
                let output = support::command()
                    .arg("audit")
                    .arg(&fresh)
                    .arg("--apply-side-rule")
                    .arg(rule)
                    .output()
                    .unwrap();
                assert_eq!(output.status.code(), Some(0), "{output:?}");
                String::from_utf8(output.stdout)
                    .unwrap()
                    .lines()
                    .map(|line| serde_json::from_str::<Value>(line).unwrap())
                    .collect::<Vec<_>>()
            };
            let predictions = apply(&rule);
            assert_eq!(predictions.len(), 5);
            assert_eq!(predictions[0]["id"], 101);
            assert_eq!(predictions[0]["answer"], false);
            assert_eq!(predictions[1]["answer"], true);
            assert_eq!(predictions[2]["answer"], Value::Null);
            assert_eq!(predictions[2]["probability"], Value::Null);
            assert_eq!(predictions[3]["answer"], false);
            assert_eq!(predictions[4]["answer"], true);

            // The general call serves the rule of a named run on new records.
            let served: Value =
                serde_json::from_str(&std::fs::read_to_string(&rule).unwrap()).unwrap();
            let request = json!({"operation": "ask", "rule": served, "records": ["ready"]});
            let mut call = thinkthen::call(
                &request.to_string(),
                || {
                    Settings::default()
                        .with_backend(BackendName::Stub)
                        .engine(|_| None)
                },
                thinkthen::Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap();
            call.end_input();
            let thinkthen::Step::Result(decided) = call.next_step().unwrap() else {
                panic!("the rule answers the record");
            };
            assert_eq!(decided["source"]["name"], "parcel", "{decided}");
            assert_ne!(
                decided["source"]["question_identity"], identity,
                "{decided}"
            );
            // The rule's identity reads the threshold its questions apply, so writing
            // the default 0.5 out leaves it unchanged.
            let mut written = served.clone();
            for question in written["question"]["questions"]
                .as_object_mut()
                .unwrap()
                .values_mut()
            {
                assert_eq!(question.get("threshold"), None, "{question}");
                question["threshold"] = json!(0.5);
            }
            let request = json!({"operation": "ask", "rule": written, "records": ["ready"]});
            let mut call = thinkthen::call(
                &request.to_string(),
                || {
                    Settings::default()
                        .with_backend(BackendName::Stub)
                        .engine(|_| None)
                },
                thinkthen::Language::Rust,
                OffsetUnit::Utf8,
            )
            .unwrap();
            call.end_input();
            let thinkthen::Step::Result(again) = call.next_step().unwrap() else {
                panic!("the rule answers the record");
            };
            assert_eq!(
                again["source"]["question_identity"], decided["source"]["question_identity"],
                "{again}"
            );

            // An older rule without a feature form still scores centered probabilities.
            let prior_rule_path = path("prior-rule.json");
            let mut old_rule = saved_rule;
            old_rule.as_object_mut().unwrap().remove("feature_form");
            old_rule["intercept"] = json!(0.498);
            old_rule["weights"] = json!({"main": 0.0, "side": 1.0});
            std::fs::write(&prior_rule_path, old_rule.to_string()).unwrap();
            let old_predictions = apply(&prior_rule_path);
            assert_eq!(old_predictions.len(), 5);
            assert_eq!(old_predictions[0]["answer"], true);
        }
    }
}

#[test]
fn band_fitting_answers_as_many_training_cases_as_the_error_target_allows() {
    let directory = tempfile::tempdir().unwrap();
    let (rows, manifest, key) = inputs(directory.path());
    let template = saved_run(&manifest, Decide::new("Is it ready?").unwrap().into(), 8);
    let holdout = directory.path().join("held-out.json");
    std::fs::write(&holdout, "[7,8]").unwrap();
    let mut saved = String::new();
    let mut labels = String::new();
    for (id, probability, gold) in [
        (1, 0.2, false),
        (2, 0.49, false),
        (3, 0.50, true),
        (4, 0.50, false),
        (5, 0.51, true),
        (6, 0.8, true),
        (7, 0.3, false),
        (8, 0.9, true),
    ] {
        let mut row = template.clone();
        row["id"] = json!(id);
        row["position"] = json!(id);
        row["probability"] = json!(probability);
        row["answer"] = json!(probability >= 0.5);
        saved.push_str(&format!("{row}\n"));
        let label = json!({
            "case_id": id,
            "question_identity": row["source"]["question_identity"],
            "gold": gold,
        });
        labels.push_str(&format!("{label}\n"));
    }
    std::fs::write(&rows, saved).unwrap();
    std::fs::write(&key, labels).unwrap();

    for (flag, limit, band) in [
        ("--max-error", "0.05", json!({"low": 0.5, "high": 0.51})),
        ("--min-coverage", "1", json!({"low": 0.48, "high": 0.49})),
    ] {
        let output = audit_command(&rows, &manifest, &key)
            .args(["--fit-threshold", "--fit-band", flag, limit, "--holdout"])
            .arg(&holdout)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["training_cases"], 6);
        assert_eq!(report["held_out_cases"], 2);
        assert_eq!(report["fitted_threshold"], band);
    }
}

/// A coverage floor keeps the band with the fewest wrong answers among the
/// bands that answer enough cases, not the band that answers the most.
#[test]
fn band_fitting_with_a_coverage_floor_abstains_where_answers_are_wrong() {
    let directory = tempfile::tempdir().unwrap();
    let (rows, manifest, key) = inputs(directory.path());
    let template = saved_run(&manifest, Decide::new("Is it ready?").unwrap().into(), 20);
    let holdout = directory.path().join("held-out.json");
    std::fs::write(&holdout, "[17,18,19,20]").unwrap();
    let mut saved = String::new();
    let mut labels = String::new();
    // Twelve training cases are easy; four near 0.5 split evenly, so only a
    // band that leaves them unanswered makes no mistakes.
    let cases = [0.1, 0.15, 0.2, 0.25, 0.3, 0.3]
        .map(|p| (p, false))
        .into_iter()
        .chain([0.75, 0.8, 0.85, 0.9, 0.9, 0.95].map(|p| (p, true)))
        .chain([(0.5, true), (0.5, false), (0.52, true), (0.52, false)])
        .chain([(0.2, false), (0.8, true), (0.5, true), (0.5, false)]);
    for (id, (probability, gold)) in (1..).zip(cases) {
        let mut row = template.clone();
        row["id"] = json!(id);
        row["position"] = json!(id);
        row["probability"] = json!(probability);
        row["answer"] = json!(probability >= 0.5);
        saved.push_str(&format!("{row}\n"));
        let label = json!({
            "case_id": id,
            "question_identity": row["source"]["question_identity"],
            "gold": gold,
        });
        labels.push_str(&format!("{label}\n"));
    }
    std::fs::write(&rows, saved).unwrap();
    std::fs::write(&key, labels).unwrap();

    for limit in ["0.75", "0.5"] {
        let output = audit_command(&rows, &manifest, &key)
            .args(["--fit-threshold", "--fit-band", "--min-coverage", limit])
            .arg("--holdout")
            .arg(&holdout)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["training_cases"], 16);
        assert_eq!(
            report["fitted_threshold"],
            json!({"low": 0.5, "high": 0.53}),
            "--min-coverage {limit}"
        );
    }
}

#[test]
fn threshold_fit_requires_opt_in_for_a_moving_alias() {
    let directory = tempfile::tempdir().unwrap();
    let (rows, manifest, key) = inputs(directory.path());
    let replace_model = |path: &std::path::Path| {
        let mut value: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        if path == rows.as_path() {
            value["source"]["model"] = json!("jev-latest");
        } else {
            value["model"] = json!("jev-latest");
        }
        std::fs::write(path, value.to_string()).unwrap();
    };
    replace_model(&rows);
    replace_model(&manifest);
    let command = || {
        let mut command = audit_command(&rows, &manifest, &key);
        command.arg("--fit-threshold");
        command
    };

    let rejected = command().output().unwrap();
    assert!(!rejected.status.success(), "{rejected:?}");
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("--allow-alias"));
    let accepted = command().arg("--allow-alias").output().unwrap();
    assert_eq!(accepted.status.code(), Some(0), "{accepted:?}");
    let report: Value = serde_json::from_slice(&accepted.stdout).unwrap();
    assert_eq!(report["model"], "jev-latest");
}
