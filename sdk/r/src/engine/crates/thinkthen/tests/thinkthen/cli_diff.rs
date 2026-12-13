#![cfg(test)]
//! Saved-run diff through the real command with no backend credentials.
#![cfg(feature = "command")]
use crate::loopback;
use crate::support;
use serde_json::{Value, json};
fn inputs(directory: &std::path::Path) -> [std::path::PathBuf; 3] {
    let documents: Vec<Value> =
        serde_json::from_str(include_str!("../../../../construction/audit-example.json")).unwrap();
    assert_eq!(documents.len(), 3);
    let paths = [
        directory.join("run.json"),
        directory.join("rows.jsonl"),
        directory.join("gold.jsonl"),
    ];
    for (path, body) in paths.iter().zip(documents) {
        std::fs::write(path, serde_json::to_vec(&body).unwrap()).unwrap();
    }
    paths
}
#[test]
fn diff_modes_preserve_cases_and_make_no_backend_calls() {
    let directory = tempfile::tempdir().unwrap();
    let paths = inputs(directory.path());
    let trap = loopback::Loopback::noul(0.9).unwrap();
    let output = support::command()
        .arg("diff")
        .arg(&paths[1])
        .arg("--manifest")
        .arg(&paths[0])
        .args(["--threshold", "0.1"])
        .arg("--key")
        .arg(&paths[2])
        .env("THINKTHEN_URL", trap.base())
        .env("OPENAI_BASE_URL", trap.base())
        .env("THINKTHEN_MAX_REQUESTS", "invalid-inference-setting")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["counts"]["lost_correct"], 1);
    assert_eq!(report["counts"]["changed_answer"], 1);
    assert_ne!(
        report["left"]["manifest"]["question_identity"],
        report["right"]["manifest"]["question_identity"]
    );
    for option in [vec!["--max-requests", "0"], vec!["--usage=false"]] {
        let output = support::command()
            .arg("diff")
            .arg(&paths[1])
            .arg("--manifest")
            .arg(&paths[0])
            .args(["--threshold", "0.1"])
            .args(option)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty());
    }
    let right = directory.path().join("right.jsonl");
    let mut row: Value =
        serde_json::from_str(&std::fs::read_to_string(&paths[1]).unwrap()).unwrap();
    row["answer"] = json!(true);
    row["probability"] = json!(0.8);
    std::fs::write(&right, row.to_string()).unwrap();
    let output = support::command()
        .arg("diff")
        .arg(&paths[1])
        .arg("--left-manifest")
        .arg(&paths[0])
        .arg("--right")
        .arg(&right)
        .arg("--right-manifest")
        .arg(&paths[0])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["counts"]["changed_answer"], 1);
    assert!(report["correctness_change"]["reason"].is_string());
    assert_eq!(trap.count(), 0);
    let output = support::command()
        .arg("diff")
        .arg(&paths[1])
        .arg("--manifest")
        .arg(&paths[0])
        .args(["--threshold", "0.5", "--low", "0.2", "--high", "0.8"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
}

#[test]
fn unsure_choose_find_threshold_replay_refuses_without_network() {
    let directory = tempfile::tempdir().unwrap();
    let paths = inputs(directory.path());
    let trap = loopback::Loopback::noul(0.9).unwrap();
    let engine = thinkthen::Settings::default()
        .with_backend(thinkthen::BackendName::Stub)
        .engine(|_| None)
        .unwrap();
    for function in ["choose", "find"] {
        let (question, sample): (thinkthen::Question, thinkthen::AnyRow) = if function == "choose" {
            let question = thinkthen::Choose::with_strings("Which?", ["a", "b"]).unwrap();
            let row = engine.run(&question, "a").unwrap();
            (question.into(), thinkthen::AnyRow::Choose(row))
        } else {
            let question = thinkthen::Find::new("Which line?").unwrap();
            let row = engine.run(&question, "a").unwrap();
            (question.into(), thinkthen::AnyRow::Find(row))
        };
        let mut manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(&paths[0]).unwrap()).unwrap();
        manifest["question"] = serde_json::to_value(question).unwrap();
        manifest["function"] = json!(function);
        manifest["question_identity"] = json!(sample.source().question_identity());
        manifest["backend"] = json!("stub");
        manifest["model"] = json!(sample.source().model());
        let mut row = serde_json::to_value(sample).unwrap();
        row["id"] = json!(1);
        row["status"] = json!("unsure");
        row["probability"] = json!(0.5);
        row.as_object_mut().unwrap().remove("answer");
        row.as_object_mut().unwrap().remove("detail");
        std::fs::write(&paths[0], manifest.to_string()).unwrap();
        std::fs::write(&paths[1], row.to_string()).unwrap();
        let output = support::command()
            .arg("diff")
            .arg(&paths[1])
            .arg("--manifest")
            .arg(&paths[0])
            .args(["--threshold", "0.8"])
            .env("THINKTHEN_URL", trap.base())
            .env("OPENAI_BASE_URL", trap.base())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("threshold-only diff supports decide/filter")
        );
    }
    assert_eq!(trap.count(), 0);
}

/// A threshold-only diff derives the row the engine gives for the same
/// probability under the new cut or band.
#[test]
fn a_derived_threshold_row_matches_the_engines_answer() {
    use std::io::Write;
    let directory = tempfile::tempdir().unwrap();
    let paths = inputs(directory.path());
    let mut row: Value =
        serde_json::from_str(&std::fs::read_to_string(&paths[1]).unwrap()).unwrap();
    row["answer"] = json!(true);
    row["probability"] = json!(0.6);
    std::fs::write(&paths[1], row.to_string()).unwrap();
    let server = loopback::Loopback::noul(0.6).unwrap();
    let thresholds: [&[&str]; 2] = [&["--threshold", "0.8"], &["--low", "0.2", "--high", "0.8"]];
    for threshold in thresholds {
        let diff = support::command()
            .arg("diff")
            .arg(&paths[1])
            .arg("--manifest")
            .arg(&paths[0])
            .args(threshold)
            .output()
            .unwrap();
        assert_eq!(diff.status.code(), Some(0), "{diff:?}");
        let report: Value = serde_json::from_slice(&diff.stdout).unwrap();
        let derived = &report["cases"][0]["right"];
        let mut decide = support::command()
            .args(["decide", "Is it ready?", "--json"])
            .args(threshold)
            .env("THINKTHEN_BASE_URL", server.base())
            .env("THINKTHEN_API_KEY", loopback::KEY)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        decide.stdin.take().unwrap().write_all(b"ready").unwrap();
        let asked = decide.wait_with_output().unwrap();
        let asked: Value = serde_json::from_slice(&asked.stdout).unwrap();
        assert_eq!(
            (&derived["status"], derived.get("answer")),
            (&asked["status"], asked.get("answer")),
            "{threshold:?}: {derived} {asked}"
        );
    }
    assert_eq!(server.count(), 2);
}

/// A run saved by `decide --save-run` and labelled by the `labels` call
/// diffs at a new cut or band with those labels, by command and general call.
#[test]
fn a_saved_run_diffs_at_a_new_bar_with_its_reviewed_labels() {
    let directory = tempfile::tempdir().unwrap();
    let path = |name: &str| directory.path().join(name);
    let messages = [
        "Please refund this.",
        "Where is my order?",
        "I want my money back.",
        "Thanks!",
    ];
    let records: String = (1..)
        .zip(messages)
        .map(|(id, text)| format!("{}\n", json!({"id": id, "text": text})))
        .collect();
    std::fs::write(path("messages.jsonl"), records).unwrap();
    let decided = support::command()
        .args(["decide", "Do they request a refund?"])
        .arg(path("messages.jsonl"))
        .args([
            "--json",
            "--field",
            "/text",
            "--backend",
            "stub",
            "--save-run",
        ])
        .arg(path("run.json"))
        .output()
        .unwrap();
    assert_eq!(decided.status.code(), Some(0), "{decided:?}");
    std::fs::write(path("rows.jsonl"), &decided.stdout).unwrap();
    let gold = |id: &Value| id.as_i64().unwrap() % 2 == 1;
    let request = json!({
        "operation": "labels",
        "question": {"function": "decide", "question": "Do they request a refund?"},
        "answers": (1..=4).map(|id| json!({"id": id, "answer": id % 2 == 1})).collect::<Vec<_>>(),
    });
    std::fs::write(path("labels.json"), request.to_string()).unwrap();
    let labelled = support::command()
        .arg("call")
        .arg(path("labels.json"))
        .output()
        .unwrap();
    assert_eq!(labelled.status.code(), Some(0), "{labelled:?}");
    let labels = serde_json::from_slice::<Value>(&labelled.stdout).unwrap()["labels"].clone();
    let key: String = labels
        .as_array()
        .unwrap()
        .iter()
        .map(|label| format!("{label}\n"))
        .collect();
    std::fs::write(path("labels.jsonl"), key).unwrap();
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(path("run.json")).unwrap()).unwrap();
    assert_eq!(manifest["version"], 2);
    let rows = String::from_utf8(decided.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect::<Vec<Value>>();

    let bars: [(&[&str], Value, f64, f64); 2] = [
        (&["--threshold", "0.8"], json!(0.8), 0.8, 0.8),
        (
            &["--low", "0.2", "--high", "0.8"],
            json!({"low": 0.2, "high": 0.8}),
            0.2,
            0.8,
        ),
    ];
    for (bar, threshold, low, high) in bars {
        let output = support::command()
            .arg("diff")
            .arg(path("rows.jsonl"))
            .arg("--manifest")
            .arg(path("run.json"))
            .args(bar)
            .arg("--key")
            .arg(path("labels.jsonl"))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{bar:?}: {output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        let counts = &report["counts"];
        assert_eq!(counts["paired_labeled"], 4, "{bar:?}: {counts}");
        let (mut gained, mut lost) = (0, 0);
        for case in report["cases"].as_array().unwrap() {
            let truth = gold(&case["case_id"]);
            let p = case["left"]["probability"].as_f64().unwrap();
            let left = case["left"]["answer"] == json!(truth);
            let right = (p >= high && truth) || (p < low && !truth);
            assert_eq!(case["left_correct"], json!(left), "{bar:?}: {case}");
            assert_eq!(case["right_correct"], json!(right), "{bar:?}: {case}");
            gained += usize::from(!left && right);
            lost += usize::from(left && !right);
        }
        assert_eq!(counts["gained_correct"], gained, "{bar:?}: {counts}");
        assert_eq!(counts["lost_correct"], lost, "{bar:?}: {counts}");

        let request = json!({
            "operation": "diff",
            "left": {"manifest": manifest, "rows": rows},
            "threshold": threshold,
            "key": labels,
        });
        std::fs::write(path("diff.json"), request.to_string()).unwrap();
        let called = support::command()
            .arg("call")
            .arg(path("diff.json"))
            .output()
            .unwrap();
        assert_eq!(called.status.code(), Some(0), "{bar:?}: {called:?}");
        let called: Value = serde_json::from_slice(&called.stdout).unwrap();
        assert_eq!(called["counts"], report["counts"], "{bar:?}");
        assert_eq!(called["cases"], report["cases"], "{bar:?}");
    }
}
