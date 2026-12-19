#![cfg(test)]
//! Side-question experiments through the command against a loopback backend.
#![cfg(feature = "command")]
use crate::loopback;
use crate::support;

use loopback::{Loopback, Reply};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Output;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const MAIN: &str = "Is the parcel ready to ship?";
const HELD_OUT: std::ops::RangeInclusive<i64> = 33..=40;
/// The label identity of the main question's meaning, as the review sheet
/// writes it; saved labels keep it across wordings, models and releases.
const LABEL_IDENTITY: &str = "412d339ee3dcd74240cb3957a0c0813c09048b3387624d020454c8035678cb2c";

/// Forty parcels; the even ones are ready and only their text says "cleared".
struct Fixture {
    directory: tempfile::TempDir,
    server: Loopback,
    /// While set, every answer is out of range, so each asked record fails.
    broken: Arc<AtomicBool>,
}

impl Fixture {
    fn new() -> Self {
        // The main question and the colour question say nothing; the check question
        // reads the planted word, so only it should carry weight.
        let broken = Arc::new(AtomicBool::new(false));
        let failing = broken.clone();
        let answer = move |question: &Value| {
            let text = question["instructions"].as_str().unwrap();
            let p = if failing.load(Ordering::SeqCst) {
                2.0
            } else if !text.contains("final check") {
                0.5
            } else if text.contains("cleared") {
                0.9
            } else {
                0.1
            };
            json!({"type": "noul", "noul": p})
        };
        // Every reply bills eight input and four output tokens.
        let server = Loopback::start(move |request| {
            let body = request.json().unwrap();
            let answers: serde_json::Map<String, Value> = body["questions"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(name, question)| (name.clone(), answer(question)))
                .collect();
            Reply::json(
                200,
                &json!({"model": body["model"], "answers": answers,
                        "usage": {"input_tokens": 8, "output_tokens": 4}}),
            )
        })
        .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        let records = (1..=40)
            .map(|id| {
                let status = if id % 2 == 0 { "cleared" } else { "waiting" };
                format!(
                    "{}\n",
                    json!({"id": id, "text": format!("Parcel {id}: status {status}")})
                )
            })
            .collect::<String>();
        std::fs::write(path.join("records.jsonl"), records).unwrap();
        // The key the review sheet writes for the plain decide question.
        let identity = LABEL_IDENTITY;
        let labels = (1..=40)
            .map(|id| {
                let label =
                    json!({"case_id": id, "question_identity": identity, "gold": id % 2 == 0});
                format!("{label}\n")
            })
            .collect::<String>();
        std::fs::write(path.join("labels.jsonl"), labels).unwrap();
        let config = path.join("home/.config/thinkthen");
        std::fs::create_dir_all(&config).unwrap();
        let backend = json!({"backends": {"local": {
            "format": "systemone", "address": server.base(), "model": "parcel-model-1",
            "key_variable": "LOCAL_SERVICE_KEY", "price_per_call": 0.25,
        }}});
        std::fs::write(config.join("config.json"), backend.to_string()).unwrap();
        let fixture = Self {
            directory,
            server,
            broken,
        };
        fixture.spec("spec.json", &json!("audit"), &[]);
        fixture
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn spec(&self, name: &str, eval: &Value, extra: &[(&str, &str)]) -> PathBuf {
        let mut questions = json!({
            "ready": {"function": "decide", "question": MAIN},
            "checked": {"function": "decide", "question": "Was the final check completed?"},
            "colour": {"function": "decide", "question": "Is the parcel blue?"},
        });
        for (key, text) in extra {
            questions[*key] = json!({"function": "decide", "question": text});
        }
        let spec = json!({
            "main": "ready",
            "questions": questions,
            "field": "/text",
            "records": "records.jsonl",
            "labels": "labels.jsonl",
            "split": {"held_out": HELD_OUT.collect::<Vec<_>>()},
            "eval": eval,
        });
        let path = self.path(name);
        std::fs::write(&path, spec.to_string()).unwrap();
        path
    }

    /// Change one saved spec in place.
    fn edit(&self, name: &str, change: impl FnOnce(&mut Value)) {
        let path = self.path(name);
        let mut spec: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        change(&mut spec);
        std::fs::write(path, spec.to_string()).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(&[&["experiment"][..], args].concat())
    }

    fn command(&self, args: &[&str]) -> Output {
        self.prepared(args).output().unwrap()
    }

    fn prepared(&self, args: &[&str]) -> std::process::Command {
        let mut command = support::command();
        command
            .current_dir(self.directory.path())
            .env("HOME", self.path("home"))
            .env("LOCAL_SERVICE_KEY", "synthetic-local")
            .args(args);
        command
    }

    /// Configure each named service at its address with its model, all with
    /// the same wire format, key and price.
    fn configure(&self, services: &[(&str, &str, &str)]) {
        let backends = services
            .iter()
            .map(|(name, address, model)| {
                let backend = json!({"format": "systemone", "address": address,
                    "model": model, "key_variable": "LOCAL_SERVICE_KEY", "price_per_call": 0.25});
                ((*name).to_owned(), backend)
            })
            .collect::<serde_json::Map<_, _>>();
        let config = json!({"backends": backends});
        let path = self.path("home/.config/thinkthen/config.json");
        std::fs::write(path, config.to_string()).unwrap();
    }

    /// Record texts the backend has seen, from every request so far.
    fn asked(&self) -> Vec<String> {
        self.server
            .requests()
            .iter()
            .flat_map(|request| {
                let body = request.json().unwrap();
                body["questions"]
                    .as_object()
                    .unwrap()
                    .values()
                    .map(|question| question["instructions"].as_str().unwrap().to_owned())
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

fn report(output: &Output) -> Value {
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

/// A refused second freeze says the held-out part is spent, that a fresh try
/// needs new reviewed records, and where the earlier score was recorded.
fn assert_spent(output: &Output, record: &str) {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(support::reported(output), "usage.held-out-spent");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("held-out part is spent"), "{stderr}");
    assert!(stderr.contains("needs new reviewed records"), "{stderr}");
    assert!(!stderr.contains("new split"), "{stderr}");
    assert!(stderr.contains(record), "{stderr}");
}

fn mentions_held_out(texts: &[String]) -> bool {
    texts.iter().any(|text| {
        HELD_OUT
            .clone()
            .any(|id| text.contains(&format!("Parcel {id}:")))
    })
}

#[test]
fn run_fits_on_training_scores_check_and_freeze_scores_held_out_once() {
    let fixture = Fixture::new();
    let run = fixture.run(&[
        "run",
        "spec.json",
        "--backend",
        "local",
        "--batch",
        "8",
        "--usage",
    ]);
    let run = report(&run);
    // 32 training and check records in batches of eight; held-out records unasked.
    assert_eq!(fixture.server.count(), 4);
    assert!(!mentions_held_out(&fixture.asked()));
    assert_eq!(run["stage"], "run");
    assert_eq!(
        run["parts"],
        json!({"training": 24, "check": 8, "held_out": 8})
    );
    assert_eq!(
        (run["asked"].clone(), run["reused"].clone()),
        (json!(32), json!(0))
    );
    assert_eq!(run["usage"]["attempts"], 4);
    assert_eq!(run["cost"], 1.0);
    let fit = &run["fit"];
    assert_eq!(fit["training_cases"], 24);
    assert_eq!(fit["scored_part"], "check");
    assert_eq!(fit["scored_cases"], 8);
    assert_eq!(fit["combined"]["accuracy"], 1.0);
    assert_eq!(fit["wrong"], json!([]));
    assert!(fit.get("held_out_cases").is_none());
    let checked = fit["rule"]["weights"]["checked"].as_f64().unwrap();
    assert!(checked > 0.0);
    assert_eq!(fit["negligible_weight"], json!(["colour", "ready"]));
    assert_eq!(fit["negligible_cutoff"], 0.05);

    let freeze =
        report(&fixture.run(&["freeze", "spec.json", "--backend", "local", "--batch", "8"]));
    assert_eq!(fixture.server.count(), 5);
    // The freeze's record beside the labels is the report returned, with the usage of its one
    // request.
    assert_eq!(freeze["usage"]["attempts"], 1);
    assert_eq!(freeze["usage"]["input_tokens"]["reported"], 8);
    let records = std::fs::read_dir(fixture.path("labels.frozen"))
        .unwrap()
        .map(|entry| std::fs::read(entry.unwrap().path()).unwrap())
        .collect::<Vec<_>>();
    let [record] = records.as_slice() else {
        panic!("{} freeze records", records.len());
    };
    assert_eq!(serde_json::from_slice::<Value>(record).unwrap(), freeze);
    assert!(mentions_held_out(&fixture.asked()));
    assert_eq!(
        (freeze["asked"].clone(), freeze["reused"].clone()),
        (json!(8), json!(32))
    );
    // Every held-out score names its part, with no check count beside it.
    let fit = &freeze["fit"];
    assert_eq!(fit["scored_part"], "held_out");
    assert_eq!(fit["scored_cases"], 8);
    assert_eq!(fit["combined"]["accuracy"], 1.0);
    for absent in ["check_cases", "held_out_cases", "wrong"] {
        assert!(fit.get(absent).is_none(), "{absent}: {fit}");
    }
    let rule: Value = serde_json::from_slice(
        &std::fs::read(fixture.path(freeze["rule_file"].as_str().unwrap())).unwrap(),
    )
    .unwrap();
    assert_eq!(rule, freeze["fit"]["rule"]);

    // A revised list cannot take a second look at the same held-out records.
    fixture.spec(
        "spec.json",
        &json!("audit"),
        &[("label", "Is there a label?")],
    );
    let again = fixture.run(&["freeze", "spec.json", "--backend", "local"]);
    assert_spent(&again, "labels.frozen");
    assert!(String::from_utf8_lossy(&again.stderr).contains("it was already scored"));
    assert_eq!(fixture.server.count(), 5);
}

#[test]
fn input_token_price_leaves_output_tokens_unpriced() {
    let fixture = Fixture::new();
    let backend = json!({"backends": {"local": {
        "format": "systemone", "address": fixture.server.base(), "model": "parcel-model-1",
        "key_variable": "LOCAL_SERVICE_KEY", "price_per_input_token": 0.125,
    }}});
    std::fs::write(
        fixture.path("home/.config/thinkthen/config.json"),
        backend.to_string(),
    )
    .unwrap();
    let run = report(&fixture.run(&[
        "run",
        "spec.json",
        "--backend",
        "local",
        "--batch",
        "8",
        "--usage",
    ]));
    // Four calls of eight input tokens at 0.125; pricing output too would give 6.
    assert_eq!(run["usage"]["attempts"], 4);
    assert_eq!(run["usage"]["input_tokens"]["reported"], 32);
    assert_eq!(run["cost"], 4.0);
}

#[test]
fn a_frozen_rule_decides_new_records_with_one_request_per_batch() {
    let fixture = Fixture::new();
    let batches = ["--backend", "local", "--batch", "8"];
    report(&fixture.run(&[&["run", "spec.json"][..], &batches].concat()));
    let freeze = report(&fixture.run(&[&["freeze", "spec.json"][..], &batches].concat()));
    let rule = freeze["rule_file"].as_str().unwrap().to_owned();
    let fresh = (101..=106)
        .map(|id| {
            let status = if id % 3 == 0 { "cleared" } else { "waiting" };
            format!(
                "{}\n",
                json!({"id": id, "text": format!("Parcel {id}: status {status}")})
            )
        })
        .collect::<String>();
    std::fs::write(fixture.path("fresh.jsonl"), fresh).unwrap();
    let before = fixture.server.count();

    let output = fixture.command(&[
        "decide",
        "--rule",
        &rule,
        "fresh.jsonl",
        "--json",
        "--backend",
        "local",
        "--batch",
        "3",
    ]);
    let stdout = String::from_utf8(output.stdout.clone()).unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    // Three parcels per request, each asked the rule's three questions together.
    let requests = fixture.server.requests();
    assert_eq!(requests.len() - before, 2);
    for request in &requests[before..] {
        assert_eq!(
            request.json().unwrap()["questions"]
                .as_object()
                .unwrap()
                .len(),
            9
        );
    }
    let rows = stdout
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 6);
    let saved = std::fs::read_to_string(fixture.path("spec.experiment/rows.jsonl")).unwrap();
    let form: Value = serde_json::from_str(saved.lines().next().unwrap()).unwrap();
    let identity = &rows[0]["source"]["question_identity"];
    assert_ne!(identity, &form["source"]["question_identity"]);
    for (row, id) in rows.iter().zip(101..) {
        let ready = id % 3 == 0;
        assert_eq!(row["function"], "decide");
        assert_eq!(row["id"], id);
        assert_eq!(row["answer"], ready, "{row}");
        assert_eq!(row["probability"].as_f64().unwrap() > 0.5, ready);
        assert_eq!(&row["source"]["question_identity"], identity);
        assert_eq!(row["source"]["model"], "parcel-model-1");
    }

    // The rule serves only the model it was fitted for.
    let other = fixture.command(&[
        "decide",
        "--rule",
        &rule,
        "fresh.jsonl",
        "--backend",
        "local",
        "--model",
        "other-1",
    ]);
    assert_eq!(other.status.code(), Some(2), "{other:?}");
    assert_eq!(support::reported(&other), "usage.question");
    // Literal text leaves no file to read.
    let text = fixture.command(&[
        "decide",
        "--rule",
        &rule,
        "--text",
        "Parcel 7: status cleared",
        "fresh.jsonl",
        "--backend",
        "local",
    ]);
    assert_eq!(text.status.code(), Some(2), "{text:?}");
    assert_eq!(fixture.server.count(), before + 2);

    // One general request carrying the rule and the records prints the same rows,
    // without the original item decide adds beside each row of a JSON Lines file.
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(fixture.path(&rule)).unwrap()).unwrap();
    let records = std::fs::read_to_string(fixture.path("fresh.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect::<Vec<Value>>();
    let request = json!({"operation": "ask", "rule": saved, "records": records});
    std::fs::write(fixture.path("call.json"), request.to_string()).unwrap();
    let called = fixture.command(&["call", "call.json", "--backend", "local", "--batch", "3"]);
    assert_eq!(called.status.code(), Some(0), "{called:?}");
    let called = String::from_utf8(called.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect::<Vec<Value>>();
    let decided = rows
        .into_iter()
        .map(|mut row| {
            row.as_object_mut().unwrap().remove("item");
            row
        })
        .collect::<Vec<_>>();
    assert_eq!(called, decided);
    assert_eq!(fixture.server.count(), before + 4);

    // A yes/no rule does not choose: a request expecting `choose` is refused
    // with `usage.option` before any backend request.
    let request =
        json!({"operation": "ask", "rule": saved, "function": "choose", "records": records});
    std::fs::write(fixture.path("call.json"), request.to_string()).unwrap();
    let refused = fixture.command(&["call", "call.json", "--backend", "local"]);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert_eq!(support::reported(&refused), "usage.option");
    assert_eq!(fixture.server.count(), before + 4);
}

#[test]
fn offline_runs_reuse_saved_answers_and_records_must_not_carry_labels() {
    let fixture = Fixture::new();
    let online = report(&fixture.run(&["run", "spec.json", "--backend", "local", "--batch", "8"]));
    assert_eq!(fixture.server.count(), 4);
    let offline = report(&fixture.run(&["run", "spec.json", "--offline"]));
    assert_eq!(fixture.server.count(), 4);
    assert_eq!(
        (offline["asked"].clone(), offline["reused"].clone()),
        (json!(0), json!(32))
    );
    assert_eq!(offline["usage"]["attempts"], 0);
    assert_eq!(offline["cost"], Value::Null);
    assert_eq!(offline["fit"], online["fit"]);

    // A changed question list has no saved answers yet.
    fixture.spec(
        "spec.json",
        &json!("audit"),
        &[("label", "Is there a label?")],
    );
    let changed = fixture.run(&["run", "spec.json", "--offline"]);
    assert_eq!(changed.status.code(), Some(2), "{changed:?}");
    assert_eq!(support::reported(&changed), "usage.saved-answers");

    let records = std::fs::read_to_string(fixture.path("records.jsonl")).unwrap();
    let leaked = records.replacen("\"id\":1,", "\"id\":1,\"gold\":false,", 1);
    std::fs::write(fixture.path("records.jsonl"), leaked).unwrap();
    let refused = fixture.run(&["run", "spec.json", "--backend", "local"]);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert_eq!(support::reported(&refused), "usage.experiment");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("reviewed answers"), "{stderr}");
    assert!(stderr.contains("records.jsonl: "), "{stderr}");

    // A file the experiment cannot read is named in the refusal.
    std::fs::remove_file(fixture.path("records.jsonl")).unwrap();
    let missing = fixture.run(&["run", "spec.json", "--offline"]);
    assert_eq!(missing.status.code(), Some(5), "{missing:?}");
    assert_eq!(support::reported(&missing), "local.io");
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("records.jsonl: "),
        "{missing:?}"
    );
    assert_eq!(fixture.server.count(), 4);
}

#[cfg(unix)]
#[test]
fn external_eval_reads_visible_parts_without_backend_keys() {
    let fixture = Fixture::new();
    let script = r#"input=$(cat)
count() { printf '%s\n' "$input" | grep -c "\"part\":\"$1\""; }
printf '{"training":%s,"check":%s,"held_out":%s,"rows":%s,"key":"%s"}' \
  "$(count training)" "$(count check)" "$(count held_out)" \
  "$(printf '%s\n' "$input" | grep -c '"row":{')" "${LOCAL_SERVICE_KEY:-absent}""#;
    let eval = json!({"program": ["sh", "-c", script]});
    let spec = fixture.spec("scripted.json", &eval, &[]);
    let spec = spec.to_str().unwrap();

    let refused = fixture.run(&["run", spec, "--backend", "local"]);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert_eq!(support::reported(&refused), "usage.shell");
    assert_eq!(fixture.server.count(), 0);

    let args = ["--backend", "local", "--batch", "8", "--allow-shell"];
    let run = report(&fixture.run(&[&["run", spec][..], &args].concat()));
    assert_eq!(fixture.server.count(), 4);
    assert_eq!(
        run["eval"],
        json!({"training": 24, "check": 8, "held_out": 0, "rows": 32, "key": "absent"})
    );
    assert!(run.get("fit").is_none());
    let freeze = report(&fixture.run(&[&["freeze", spec][..], &args].concat()));
    assert_eq!(freeze["eval"]["held_out"], 8);
    assert_eq!(freeze["eval"]["rows"], 40);
    assert_eq!(fixture.server.count(), 5);
}

#[test]
fn failed_held_out_answers_stay_unscored_so_freeze_can_retry() {
    let fixture = Fixture::new();
    report(&fixture.run(&["run", "spec.json", "--backend", "local", "--batch", "8"]));
    // Held-out answers that failed are not scored, so the freeze can be retried.
    fixture.broken.store(true, Ordering::SeqCst);
    let failed = fixture.run(&["freeze", "spec.json", "--backend", "local", "--batch", "8"]);
    assert_eq!(failed.status.code(), Some(6), "{failed:?}");
    let failed: Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(failed["failed"], 8);
    assert!(failed.get("fit").is_none());
    fixture.broken.store(false, Ordering::SeqCst);
    let freeze =
        report(&fixture.run(&["freeze", "spec.json", "--backend", "local", "--batch", "8"]));
    assert_eq!(
        (freeze["asked"].clone(), freeze["reused"].clone()),
        (json!(8), json!(32))
    );
    assert_eq!(freeze["fit"]["scored_cases"], 8);
}

#[test]
fn the_general_call_fails_a_freeze_whose_records_failed() {
    let fixture = Fixture::new();
    report(&fixture.run(&["run", "spec.json", "--backend", "local", "--batch", "8"]));
    fixture.broken.store(true, Ordering::SeqCst);
    let request = json!({"operation": "experiment", "action": "freeze", "spec": "spec.json"});
    std::fs::write(fixture.path("freeze.json"), request.to_string()).unwrap();
    let called = fixture.command(&["call", "freeze.json", "--backend", "local", "--batch", "8"]);
    assert_eq!(called.status.code(), Some(6), "{called:?}");
    let called: Value = serde_json::from_slice(&called.stdout).unwrap();
    assert_eq!(called["failed"], 8);
    support::assert_described("experiment", &called);
}

#[cfg(unix)]
#[test]
fn a_failed_eval_at_freeze_still_uses_up_the_held_out_part() {
    let fixture = Fixture::new();
    let args = ["--backend", "local", "--batch", "8", "--allow-shell"];
    let failing = json!({"program": ["sh", "-c", "cat >/dev/null; exit 1"]});
    let spec = fixture.spec("scripted.json", &failing, &[]);
    let spec = spec.to_str().unwrap();
    let failed = fixture.run(&[&["freeze", spec][..], &args].concat());
    assert_ne!(failed.status.code(), Some(0), "{failed:?}");
    let fixed = json!({"program": ["sh", "-c", "cat >/dev/null; echo '{}'"]});
    fixture.spec("scripted.json", &fixed, &[]);
    let again = fixture.run(&[&["freeze", spec][..], &args].concat());
    assert_spent(&again, "labels.frozen");
    let stderr = String::from_utf8_lossy(&again.stderr);
    assert!(
        stderr.contains("claimed it but did not finish scoring"),
        "{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn a_freeze_that_fails_before_scoring_leaves_the_held_out_part_unspent() {
    let fixture = Fixture::new();
    let args = ["--backend", "local", "--batch", "8", "--allow-shell"];
    let freeze = |program: Value| {
        let spec = fixture.spec("scripted.json", &json!({"program": program}), &[]);
        fixture.run(&[&["freeze", spec.to_str().unwrap()][..], &args].concat())
    };
    // A program that cannot start, or none at all, sees no held-out answer.
    for program in [json!(["./no-such-scorer"]), json!([""])] {
        let failed = freeze(program.clone());
        assert_ne!(failed.status.code(), Some(0), "{failed:?}");
        assert!(
            !String::from_utf8_lossy(&failed.stderr).contains("spent"),
            "{program}: {failed:?}"
        );
    }
    // Nor does a freeze whose second record of the claim cannot be written.
    let state = fixture.path("home/.local/state/thinkthen");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("frozen"), "").unwrap();
    let blocked = freeze(json!(["sh", "-c", "cat >/dev/null; echo '{}'"]));
    assert_ne!(blocked.status.code(), Some(0), "{blocked:?}");
    std::fs::remove_file(state.join("frozen")).unwrap();
    let scored = report(&freeze(json!([
        "sh",
        "-c",
        "cat >/dev/null; echo '{\"ok\":1}'"
    ])));
    assert_eq!(scored["eval"], json!({"ok": 1}));
}

/// The rule's place is taken by a folder, so the freeze cannot put its rule
/// there: it withdraws its claims before scoring, and once the folder is gone
/// exactly one retry scores the part, from the answers already paid for.
#[test]
fn a_freeze_whose_rule_cannot_be_placed_leaves_the_held_out_part_unspent() {
    let args = ["freeze", "spec.json", "--backend", "local", "--batch", "8"];
    // The rule's name depends only on the labels and the held-out records.
    let named = Fixture::new();
    let rule = report(&named.run(&args))["rule_file"]
        .as_str()
        .map(PathBuf::from)
        .unwrap();
    let fixture = Fixture::new();
    let blocked = fixture
        .path("spec.experiment")
        .join(rule.file_name().unwrap());
    std::fs::create_dir_all(&blocked).unwrap();
    let failed = fixture.run(&args);
    assert_eq!(failed.status.code(), Some(5), "{failed:?}");
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(
        stderr.contains(blocked.file_name().unwrap().to_str().unwrap()),
        "{stderr}"
    );
    let claims = std::fs::read_dir(fixture.path("labels.frozen")).map_or(0, Iterator::count);
    assert_eq!(claims, 0, "the failed freeze's claims are withdrawn");
    let paid = fixture.server.count();

    std::fs::remove_dir(&blocked).unwrap();
    let scored = report(&fixture.run(&args));
    assert_eq!(fixture.server.count(), paid, "the retry reuses the answers");
    assert_eq!(scored["fit"]["scored_cases"], 8);
    let saved: Value = serde_json::from_slice(&std::fs::read(&blocked).unwrap()).unwrap();
    assert_eq!(saved, scored["fit"]["rule"]);
    assert_spent(&fixture.run(&args), "labels.frozen");
}

#[cfg(unix)]
#[test]
fn an_eval_program_that_never_exits_is_stopped_at_its_time_limit() {
    let fixture = Fixture::new();
    // The sleep keeps the program's output open, so only the limit ends it.
    let eval = json!({"program": ["sh", "-c", "cat >/dev/null; sleep 600"], "timeout_ms": 500});
    let spec = fixture.spec("scripted.json", &eval, &[]);
    let args = ["--backend", "local", "--batch", "8", "--allow-shell"];
    let stopped = fixture.run(&[&["run", spec.to_str().unwrap()][..], &args].concat());
    assert_eq!(stopped.status.code(), Some(5), "{stopped:?}");
    assert_eq!(support::reported(&stopped), "local.eval");
    let stderr = String::from_utf8_lossy(&stopped.stderr);
    assert!(stderr.contains("did not finish within 500 ms"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn an_eval_program_whose_helper_leaves_its_group_is_still_stopped_at_its_time_limit() {
    let fixture = Fixture::new();
    // The helper starts its own session, so stopping the program's group
    // leaves it holding the output open for a minute. Its own errors go
    // elsewhere, so only thinkthen keeps this test waiting.
    let helper = "import os, time; os.setsid(); time.sleep(60)";
    let script = format!("cat >/dev/null; python3 -c '{helper}' 2>/dev/null & echo '{{}}'");
    let eval = json!({"program": ["sh", "-c", script], "timeout_ms": 500});
    let spec = fixture.spec("scripted.json", &eval, &[]);
    let args = ["--backend", "local", "--batch", "8", "--allow-shell"];
    let started = std::time::Instant::now();
    let stopped = fixture.run(&[&["run", spec.to_str().unwrap()][..], &args].concat());
    assert_ne!(stopped.status.code(), Some(0), "{stopped:?}");
    let stderr = String::from_utf8_lossy(&stopped.stderr);
    assert!(stderr.contains("did not finish within 500 ms"), "{stderr}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "{stderr}"
    );
}

/// A wait with a time limit returns within it while the experiment's eval
/// program is held open, and cancelling ends the run.
#[cfg(all(unix, feature = "layer"))]
#[test]
#[expect(
    clippy::print_stderr,
    reason = "the test reports the waits it measures"
)]
fn a_timed_wait_returns_while_the_eval_program_runs() {
    use std::time::{Duration, Instant};
    let fixture = Fixture::new();
    let started = fixture.path("started");
    // Only cancelling ends the program before its limit.
    let script = format!("cat >/dev/null; : > '{}'; sleep 600", started.display());
    let eval = json!({"program": ["sh", "-c", script], "timeout_ms": 5000});
    let spec = fixture.spec("held.json", &eval, &[]);
    let request = json!({"operation": "experiment", "action": "run", "spec": spec,
        "allow_shell": true});
    let engine = thinkthen::Settings::default()
        .with_backend(thinkthen::BackendName::SystemOne)
        .url(fixture.server.base())
        .api_key(thinkthen::Key::new("synthetic-local").unwrap())
        .model("parcel-model-1")
        .engine(|_| None);
    let mut call = thinkthen::Allowed::default()
        .shell(true)
        .call(
            &request.to_string(),
            || engine,
            thinkthen::Language::Rust,
            thinkthen::OffsetUnit::Utf8,
        )
        .unwrap();
    let limit = Duration::from_millis(50);
    let mut longest = Duration::ZERO;
    let mut held = 0;
    // Each wait, while the answers are asked for and then while the program runs.
    while held < 3 {
        let begun = Instant::now();
        assert!(call.next_step_within(limit).unwrap().is_none());
        longest = longest.max(begun.elapsed());
        held += usize::from(started.exists());
    }
    eprintln!("longest 50 ms wait during a held-open experiment: {longest:?}");
    assert!(longest < limit * 10, "{longest:?}");
    call.cancel();
    let cancelled = call.next_step().unwrap_err();
    assert_eq!(
        cancelled.code(),
        thinkthen::Code::LocalCancelled,
        "{cancelled}"
    );
    // Closing waits for the run's thread, which the cancel has stopped.
    let begun = Instant::now();
    drop(call);
    let closed = begun.elapsed();
    eprintln!("close after cancel: {closed:?}");
    assert!(closed < limit * 10, "{closed:?}");
}

#[test]
fn a_part_with_fewer_groups_than_the_minimum_is_not_judged() {
    let fixture = Fixture::new();
    let args = ["run", "spec.json", "--backend", "local", "--batch", "8"];
    let judged = report(&fixture.run(&args));
    assert_eq!(judged["fit"]["paired_gain"]["groups"], 8);
    assert_ne!(judged["fit"]["recommendation"], "too_few_groups");
    // The spec can ask for more groups than the eight check records.
    fixture.edit("spec.json", |spec| spec["split"]["min_groups"] = json!(9));
    let unjudged = report(&fixture.run(&["run", "spec.json", "--offline"]));
    assert_eq!(unjudged["fit"]["recommendation"], "too_few_groups");
    assert_eq!(unjudged["fit"]["paired_gain"], judged["fit"]["paired_gain"]);
}

#[test]
fn help_lists_only_accepted_options_and_names_the_answers_folder() {
    let fixture = Fixture::new();
    let output = fixture.run(&["--help"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let help = String::from_utf8(output.stdout).unwrap();
    for accepted in [
        "--backend",
        "--batch",
        "--max-requests",
        "--offline",
        "--allow-shell",
    ] {
        assert!(help.contains(accepted), "{accepted} missing from {help}");
    }
    for refused in [
        "--format",
        "--field",
        "--from",
        "--json",
        "--recovery",
        "--verbose",
    ] {
        assert!(!help.contains(refused), "{refused} listed in {help}");
    }
    assert!(help.contains("refund.experiment"), "{help}");
    assert!(!help.contains("SPEC.experiment"), "{help}");
    let refused = fixture.run(&["run", "spec.json", "--format", "json"]);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert_eq!(fixture.server.count(), 0);
}

#[test]
fn a_revised_list_asks_only_the_changed_question_and_keeps_earlier_rounds() {
    let fixture = Fixture::new();
    let four = |heavy: &'static str| [("label", "Is there a label?"), ("heavy", heavy)];
    let first = "Is the parcel heavy?";
    let second = "Does the parcel weigh more than a kilo?";
    fixture.spec("spec.json", &json!("audit"), &four(first));
    let args = ["run", "spec.json", "--backend", "local", "--batch", "8"];
    let run = report(&fixture.run(&args));
    assert_eq!(
        (run["asked"].clone(), run["reused"].clone()),
        (json!(32), json!(0))
    );
    assert_eq!(fixture.server.count(), 4);

    // One of four side questions is reworded: only it is asked, for each record.
    fixture.spec("spec.json", &json!("audit"), &four(second));
    let revised = report(&fixture.run(&args));
    let requests = fixture.server.requests();
    assert_eq!(requests.len(), 8);
    for request in &requests[4..] {
        let questions = request.json().unwrap()["questions"].clone();
        let questions = questions.as_object().unwrap();
        assert_eq!(questions.len(), 8);
        for question in questions.values() {
            let text = question["instructions"].as_str().unwrap();
            assert!(text.contains(second), "{text}");
        }
    }
    assert_eq!(revised["asked"], 32);
    assert_eq!(revised["asked_questions"], json!(["heavy"]));
    assert_eq!(revised["fit"]["combined"]["accuracy"], 1.0);
    assert_eq!(
        revised["fit"]["rule"]["weights"].as_object().unwrap().len(),
        5
    );

    // The first round's answers are kept, so going back asks nothing.
    assert!(fixture.path("spec.experiment/rounds/rows-1.jsonl").exists());
    fixture.spec("spec.json", &json!("audit"), &four(first));
    let back = report(&fixture.run(&["run", "spec.json", "--offline"]));
    assert_eq!(
        (back["asked"].clone(), back["reused"].clone()),
        (json!(0), json!(32))
    );
    assert_eq!(back["fit"], run["fit"]);
    assert_eq!(fixture.server.count(), 8);
}

#[test]
fn steps_cut_short_inside_a_batch_keep_each_finished_record_and_move_on() {
    let fixture = Fixture::new();
    let extra = [("one", "Can it ship?"), ("two", "Is the order express?")];
    fixture.spec("spec.json", &json!("audit"), &extra);
    // A long text goes once, as the state of its own record's request, so a batch of
    // eight records needs eight requests.
    let path = fixture.path("records.jsonl");
    let long = format!("{}Parcel ", "Ship it now. ".repeat(200));
    let records = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, records.replace("Parcel ", &long)).unwrap();
    let args = [
        "run",
        "spec.json",
        "--backend",
        "local",
        "--batch",
        "8",
        "--max-requests",
        "1",
    ];
    for step in 1..=2 {
        let output = fixture.run(&args);
        assert_eq!(output.status.code(), Some(5), "{output:?}");
        assert_eq!(support::reported(&output), "local.request-limit");
        assert_eq!(fixture.server.count(), step);
        // The step's one paid request finished a record, which is saved, so the next
        // step asks another.
        let saved = std::fs::read_to_string(fixture.path("spec.experiment/rows.jsonl")).unwrap();
        let answered = saved
            .lines()
            .filter(|line| serde_json::from_str::<Value>(line).unwrap()["status"] == "answered")
            .count();
        assert_eq!(answered, step, "{saved}");
    }
    let requests = fixture.server.requests();
    assert_eq!(
        requests[0].json().unwrap()["questions"]
            .as_object()
            .unwrap()
            .len(),
        5
    );
    assert_ne!(requests[0].json().unwrap(), requests[1].json().unwrap());
}

#[test]
fn a_record_whose_text_changed_is_asked_again_and_the_rest_are_reused() {
    let fixture = Fixture::new();
    let args = ["run", "spec.json", "--backend", "local", "--batch", "8"];
    report(&fixture.run(&args));
    assert_eq!(fixture.server.count(), 4);

    // Parcel 2 keeps its ID, but its text now says it is still waiting.
    let records = std::fs::read_to_string(fixture.path("records.jsonl")).unwrap();
    let edited = records.replacen("Parcel 2: status cleared", "Parcel 2: status waiting", 1);
    assert_ne!(edited, records);
    std::fs::write(fixture.path("records.jsonl"), edited).unwrap();

    // Its saved answers are about the earlier text, so offline has none for it.
    let offline = fixture.run(&["run", "spec.json", "--offline"]);
    assert_eq!(offline.status.code(), Some(2), "{offline:?}");
    assert_eq!(support::reported(&offline), "usage.saved-answers");
    assert!(
        String::from_utf8_lossy(&offline.stderr).contains("for 1 records, such as record 2"),
        "{offline:?}"
    );

    let rerun = report(&fixture.run(&args));
    assert_eq!(
        (rerun["asked"].clone(), rerun["reused"].clone()),
        (json!(1), json!(31))
    );
    // All three questions are asked again, about the new text only.
    let asked = fixture.asked();
    assert_eq!(asked.len(), 32 * 3 + 3);
    assert!(
        asked[32 * 3..]
            .iter()
            .all(|text| text.contains("Parcel 2: status waiting")),
        "{asked:?}"
    );
    assert_eq!(fixture.server.count(), 5);

    // The new answers are saved for the new text.
    let replay = report(&fixture.run(&["run", "spec.json", "--offline"]));
    assert_eq!(
        (replay["asked"].clone(), replay["reused"].clone()),
        (json!(0), json!(32))
    );
    assert_eq!(replay["fit"], rerun["fit"]);

    // Answers that no longer say which text they were about are unverified:
    // offline names a record it lacks, and online asks every record again.
    std::fs::remove_file(fixture.path("spec.experiment/rows-source.json")).unwrap();
    let offline = fixture.run(&["run", "spec.json", "--offline"]);
    assert_eq!(support::reported(&offline), "usage.saved-answers");
    assert!(
        String::from_utf8_lossy(&offline.stderr).contains("for 32 records, such as record 1"),
        "{offline:?}"
    );
    let again = report(&fixture.run(&args));
    assert_eq!(
        (again["asked"].clone(), again["reused"].clone()),
        (json!(32), json!(0))
    );
    assert_eq!(fixture.server.count(), 9);
}

/// Saved answers belong to the service that gave them. Another service with
/// the same wire format and model string, or the same name at another
/// address, is asked for its own; the unchanged service still replays.
#[test]
fn a_service_with_the_same_model_string_is_asked_for_its_own_answers() {
    let fixture = Fixture::new();
    let other = Loopback::answering(|question| {
        let text = question["instructions"].as_str().unwrap();
        let p = if text.contains("cleared") { 0.8 } else { 0.3 };
        json!({"type": "noul", "noul": p})
    })
    .unwrap();
    let run = |name: &str| fixture.run(&["run", "spec.json", "--backend", name, "--batch", "8"]);
    let model = "parcel-model-1";
    let first = report(&run("local"));
    assert_eq!(fixture.server.count(), 4);

    fixture.configure(&[
        ("local", fixture.server.base(), model),
        ("other", other.base(), model),
    ]);
    let second = report(&run("other"));
    assert_eq!(
        (second["asked"].clone(), second["reused"].clone()),
        (json!(32), json!(0))
    );
    assert_eq!((fixture.server.count(), other.count()), (4, 4));
    // The saved answers name their service and keep its address only as a hash.
    let source = std::fs::read_to_string(fixture.path("spec.experiment/rows-source.json")).unwrap();
    let source: Value = serde_json::from_str(&source).unwrap();
    assert_eq!(source["service"]["name"], "other", "{source}");
    assert!(!source.to_string().contains(other.base()), "{source}");

    // The unchanged service replays its own answers, online and offline.
    let again = report(&run("local"));
    assert_eq!(
        (again["asked"].clone(), again["reused"].clone()),
        (json!(0), json!(32))
    );
    assert_eq!(again["fit"], first["fit"]);
    let offline = report(&fixture.run(&["run", "spec.json", "--offline"]));
    assert_eq!(offline["fit"], second["fit"]);
    assert_eq!((fixture.server.count(), other.count()), (4, 4));

    // The same name pointed at another address is another service.
    fixture.configure(&[("local", other.base(), model)]);
    let moved = report(&run("local"));
    assert_eq!(moved["asked"], 32);
    assert_eq!((fixture.server.count(), other.count()), (4, 8));
}

/// Two steps with different services overlap in one experiment folder: the
/// later save keeps the earlier one's answers in a round, and answers put
/// under another set's source file are not taken for that set's.
#[test]
fn overlapping_steps_keep_each_services_answers() {
    use std::sync::{Mutex, mpsc};
    let fixture = Fixture::new();
    // The held service holds every reply until the release is dropped.
    let (arrive, arrived) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let (arrive, released) = (Mutex::new(arrive), Mutex::new(released));
    let held = Loopback::answering(move |question| {
        let _ = arrive.lock().unwrap().send(());
        let _ = released.lock().unwrap().recv();
        let text = question["instructions"].as_str().unwrap();
        let p = if text.contains("cleared") { 0.8 } else { 0.3 };
        json!({"type": "noul", "noul": p})
    })
    .unwrap();
    let model = "parcel-model-1";
    fixture.configure(&[
        ("local", fixture.server.base(), model),
        ("held", held.base(), model),
    ]);
    let args = |name| ["run", "spec.json", "--backend", name, "--batch", "8"];
    let late = fixture
        .prepared(&[&["experiment"][..], &args("held")].concat())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    arrived
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("the held request arrives");
    report(&fixture.run(&args("local")));
    drop(release);
    report(&late.wait_with_output().unwrap());

    // Each service's answers are kept, so neither is asked again.
    let count = (fixture.server.count(), held.count());
    for name in ["local", "held"] {
        let again = report(&fixture.run(&args(name)));
        assert_eq!(again["asked"], 0, "{name}: {again}");
    }
    assert_eq!((fixture.server.count(), held.count()), count);

    // The local answers put under the held answers' source file are not the held service's.
    let work = fixture.path("spec.experiment");
    std::fs::copy(work.join("rounds/rows-1.jsonl"), work.join("rows.jsonl")).unwrap();
    let asked = report(&fixture.run(&args("held")));
    assert_eq!(asked["asked"], 32, "{asked}");
    assert_eq!(held.count(), count.1 + 4);
}

/// Two freezes of one held-out part overlap: the one whose answers come
/// back later loses the claim, and the rule left to deploy is the winner's.
#[test]
fn overlapping_freezes_leave_the_winning_reports_rule_to_deploy() {
    use std::sync::{Mutex, mpsc};
    let fixture = Fixture::new();
    // The held service answers differently, and holds its held-out reply
    // until the release is dropped.
    let (arrive, arrived) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let (arrive, released) = (Mutex::new(arrive), Mutex::new(released));
    let held = Loopback::answering(move |question| {
        let text = question["instructions"].as_str().unwrap();
        if HELD_OUT
            .clone()
            .any(|id| text.contains(&format!("Parcel {id}:")))
        {
            let _ = arrive.lock().unwrap().send(());
            let _ = released.lock().unwrap().recv();
        }
        let p = if text.contains("cleared") { 0.8 } else { 0.3 };
        json!({"type": "noul", "noul": p})
    })
    .unwrap();
    fixture.configure(&[
        ("local", fixture.server.base(), "parcel-model-1"),
        ("held", held.base(), "parcel-model-2"),
    ]);
    let args = |name| ["freeze", "spec.json", "--backend", name, "--batch", "8"];
    let late = fixture
        .prepared(&[&["experiment"][..], &args("held")].concat())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    arrived
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("the held-out request arrives");
    let winner = report(&fixture.run(&args("local")));
    drop(release);
    let late = late.wait_with_output().unwrap();
    assert_spent(&late, "labels.frozen");

    let rule = std::fs::read(fixture.path(winner["rule_file"].as_str().unwrap())).unwrap();
    let rule: Value = serde_json::from_slice(&rule).unwrap();
    assert_eq!(rule, winner["fit"]["rule"]);
}

#[test]
fn negligible_weights_use_a_cutoff_the_spec_can_raise() {
    let fixture = Fixture::new();
    let run = report(&fixture.run(&["run", "spec.json", "--backend", "local", "--batch", "8"]));
    let checked = run["fit"]["standardized_weights"]["checked"]
        .as_f64()
        .unwrap();
    assert_eq!(run["fit"]["negligible_weight"], json!(["colour", "ready"]));
    // A cutoff above the planted question's weight flags it too, though not zero.
    let mut spec: Value =
        serde_json::from_slice(&std::fs::read(fixture.path("spec.json")).unwrap()).unwrap();
    spec["negligible_weight"] = json!(checked + 0.01);
    std::fs::write(fixture.path("spec.json"), spec.to_string()).unwrap();
    let raised = report(&fixture.run(&["run", "spec.json", "--offline"]));
    assert_eq!(
        raised["fit"]["negligible_weight"],
        json!(["checked", "colour", "ready"])
    );
    spec["negligible_weight"] = json!(-1);
    std::fs::write(fixture.path("spec.json"), spec.to_string()).unwrap();
    let refused = fixture.run(&["run", "spec.json", "--offline"]);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
}

#[test]
fn review_labels_writes_labels_from_answers_and_the_run_lists_check_mistakes() {
    let fixture = Fixture::new();
    // Every fourth parcel's reviewed answer disagrees with its text.
    let answers = (1..=40)
        .map(|id| {
            let ready = (id % 2 == 0) != (id % 4 == 2 && id <= 32);
            format!("{}\n", json!({"id": id, "answer": ready}))
        })
        .collect::<String>();
    std::fs::write(fixture.path("answers.jsonl"), answers).unwrap();
    let question = json!({"function": "decide", "question": MAIN}).to_string();
    let labels = |output: &str| {
        fixture.command(&[
            "review",
            "labels",
            "answers.jsonl",
            "--question",
            &question,
            "--output",
            output,
        ])
    };
    let output = labels("fresh-labels.jsonl");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let written = std::fs::read_to_string(fixture.path("fresh-labels.jsonl")).unwrap();
    let fixture_labels = std::fs::read_to_string(fixture.path("labels.jsonl")).unwrap();
    let written = written.lines().collect::<Vec<_>>();
    assert_eq!(written.len(), 40);
    // The label identity is the one the review sheet writes for this question.
    for (line, expected) in written.iter().zip(fixture_labels.lines()) {
        let line: Value = serde_json::from_str(line).unwrap();
        let expected: Value = serde_json::from_str(expected).unwrap();
        assert_eq!(line["question_identity"], expected["question_identity"]);
        assert_eq!(line["case_id"], expected["case_id"]);
    }
    // The general call gives the same lines.
    let answers = std::fs::read_to_string(fixture.path("answers.jsonl")).unwrap();
    let answers = answers
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    let request = json!({"operation": "labels", "question": serde_json::from_str::<Value>(&question).unwrap(),
        "answers": answers});
    std::fs::write(fixture.path("labels-request.json"), request.to_string()).unwrap();
    let called = report(&fixture.command(&["call", "labels-request.json"]));
    support::assert_described("labels", &called);
    let written_values = written
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(called["labels"], json!(written_values));
    let refused = labels("fresh-labels.jsonl");
    assert_ne!(refused.status.code(), Some(0), "an existing file is kept");
    std::fs::write(
        fixture.path("bad.jsonl"),
        "{\"id\": 1, \"answer\": \"maybe\"}\n",
    )
    .unwrap();
    let bad = fixture.command(&[
        "review",
        "labels",
        "bad.jsonl",
        "--question",
        &question,
        "--output",
        "bad-labels.jsonl",
    ]);
    assert_eq!(bad.status.code(), Some(2), "{bad:?}");

    std::fs::rename(
        fixture.path("fresh-labels.jsonl"),
        fixture.path("labels.jsonl"),
    )
    .unwrap();
    let run = report(&fixture.run(&["run", "spec.json", "--backend", "local", "--batch", "8"]));
    let fit = &run["fit"];
    let wrong = fit["wrong"].as_array().unwrap();
    let accuracy = fit["combined"]["accuracy"].as_f64().unwrap();
    let scored = fit["scored_cases"].as_f64().unwrap();
    assert!(!wrong.is_empty(), "{fit}");
    assert_eq!(wrong.len() as f64, ((1.0 - accuracy) * scored).round());
    // Each miss holds its answers in the saved rows' shape, so one filter reads both.
    let saved = std::fs::read_to_string(fixture.path("spec.experiment/rows.jsonl")).unwrap();
    let rows = saved
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    for miss in wrong {
        let id = miss["id"].as_i64().unwrap();
        assert_eq!(id % 4, 2, "{miss}");
        assert_eq!(miss["gold"], false);
        assert!(miss["probability"].as_f64().unwrap() > 0.5, "{miss}");
        assert_eq!(miss["answers"]["checked"]["probability"], 0.9);
        let answers = miss["answers"].as_object().unwrap();
        assert_eq!(answers.len(), 3);
        let row = rows.iter().find(|row| row["id"] == id).unwrap();
        for (name, answer) in answers {
            assert_eq!(
                answer["probability"], row["answer"][name]["probability"],
                "{name}: {miss}"
            );
        }
    }
}

#[test]
fn a_copied_spec_cannot_score_the_same_held_out_part_again() {
    let fixture = Fixture::new();
    let args = ["--backend", "local", "--batch", "8"];
    report(&fixture.run(&[&["freeze", "spec.json"][..], &args].concat()));
    let count = fixture.server.count();
    std::fs::copy(fixture.path("spec.json"), fixture.path("copy.json")).unwrap();
    let again = fixture.run(&[&["freeze", "copy.json"][..], &args].concat());
    assert_spent(&again, "labels.frozen");
    assert_eq!(fixture.server.count(), count);
    assert!(!fixture.path("copy.experiment/rows.jsonl").exists());

    // Nor can a copied label file, a copied folder or a deleted record beside the labels.
    std::fs::copy(fixture.path("labels.jsonl"), fixture.path("copied.jsonl")).unwrap();
    let mut spec: Value =
        serde_json::from_slice(&std::fs::read(fixture.path("spec.json")).unwrap()).unwrap();
    spec["labels"] = json!("copied.jsonl");
    std::fs::write(fixture.path("relabelled.json"), spec.to_string()).unwrap();
    std::fs::create_dir(fixture.path("elsewhere")).unwrap();
    for file in ["spec.json", "records.jsonl", "labels.jsonl"] {
        std::fs::copy(fixture.path(file), fixture.path("elsewhere").join(file)).unwrap();
    }
    std::fs::remove_dir_all(fixture.path("labels.frozen")).unwrap();
    for spec in ["relabelled.json", "elsewhere/spec.json", "spec.json"] {
        let again = fixture.run(&[&["freeze", spec][..], &args].concat());
        assert_spent(&again, ".local/state/thinkthen/frozen");
    }
    assert_eq!(fixture.server.count(), count);
}

#[test]
fn held_out_labels_can_live_in_their_own_file() {
    let fixture = Fixture::new();
    // The tuning labels hold no held-out answer; those sit in a file of their own.
    let all = std::fs::read_to_string(fixture.path("labels.jsonl")).unwrap();
    let (held, tuning): (Vec<&str>, Vec<&str>) = all.lines().partition(|line| {
        let id = serde_json::from_str::<Value>(line).unwrap()["case_id"]
            .as_i64()
            .unwrap();
        HELD_OUT.contains(&id)
    });
    assert_eq!((tuning.len(), held.len()), (32, 8));
    std::fs::write(fixture.path("tuning-labels.jsonl"), tuning.join("\n")).unwrap();
    std::fs::write(fixture.path("held-out-labels.jsonl"), held.join("\n")).unwrap();
    let mut spec: Value =
        serde_json::from_slice(&std::fs::read(fixture.path("spec.json")).unwrap()).unwrap();
    spec["labels"] = json!(["tuning-labels.jsonl", "held-out-labels.jsonl"]);
    std::fs::write(fixture.path("split.json"), spec.to_string()).unwrap();
    let args = ["--backend", "local", "--batch", "8"];

    let run = report(&fixture.run(&[&["run", "split.json"][..], &args].concat()));
    assert_eq!(
        run["parts"],
        json!({"training": 24, "check": 8, "held_out": 8})
    );
    assert!(!mentions_held_out(&fixture.asked()));
    let freeze = report(&fixture.run(&[&["freeze", "split.json"][..], &args].concat()));
    assert_eq!(freeze["fit"]["scored_cases"], 8);
    assert_eq!(freeze["fit"]["combined"]["accuracy"], 1.0);
    // The scored part is recorded beside both label files.
    for folder in ["tuning-labels.frozen", "held-out-labels.frozen"] {
        assert!(fixture.path(folder).is_dir(), "{folder}");
    }

    spec["labels"] = json!([]);
    std::fs::write(fixture.path("none.json"), spec.to_string()).unwrap();
    let none = fixture.run(&[&["run", "none.json"][..], &args].concat());
    assert_eq!(none.status.code(), Some(2), "{none:?}");
    assert_eq!(support::reported(&none), "usage.experiment");
}

/// Rewrite the reviewed answer of record `id` in a label file.
fn relabel(path: &std::path::Path, id: i64, gold: &Value) {
    let text = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| {
            let mut label: Value = serde_json::from_str(line).unwrap();
            if label["case_id"] == id {
                label["gold"] = gold.clone();
            }
            format!("{label}\n")
        })
        .collect::<String>();
    std::fs::write(path, text).unwrap();
}

/// A held-out label that is not yes or no is refused at every step, before
/// the held-out part is claimed, so a corrected label can still be scored.
#[test]
fn a_held_out_label_that_is_not_yes_or_no_spends_nothing() {
    let fixture = Fixture::new();
    let labels = fixture.path("labels.jsonl");
    relabel(&labels, 36, &json!("yes"));
    for action in ["run", "freeze"] {
        let refused = fixture.run(&[action, "spec.json", "--backend", "local", "--batch", "8"]);
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        assert_eq!(support::reported(&refused), "usage.experiment");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            stderr.contains("labels.jsonl: a label is not an answer the main question can give"),
            "{stderr}"
        );
    }
    relabel(&labels, 36, &json!(true));
    let freeze =
        report(&fixture.run(&["freeze", "spec.json", "--backend", "local", "--batch", "8"]));
    assert_eq!(freeze["fit"]["scored_part"], "held_out");
}

/// A rule whose weights leave out one of its form's questions is refused.
#[test]
fn a_rule_that_leaves_out_a_question_of_its_form_is_refused() {
    let fixture = Fixture::new();
    let batches = ["--backend", "local", "--batch", "8"];
    report(&fixture.run(&[&["run", "spec.json"][..], &batches].concat()));
    let freeze = report(&fixture.run(&[&["freeze", "spec.json"][..], &batches].concat()));
    let mut rule: Value = serde_json::from_slice(
        &std::fs::read(fixture.path(freeze["rule_file"].as_str().unwrap())).unwrap(),
    )
    .unwrap();
    rule["weights"].as_object_mut().unwrap().remove("colour");
    std::fs::write(fixture.path("tampered.json"), rule.to_string()).unwrap();
    std::fs::write(
        fixture.path("fresh.jsonl"),
        "{\"id\": 1, \"text\": \"Parcel 1\"}\n",
    )
    .unwrap();
    let before = fixture.server.count();
    let served = fixture.command(&[
        "decide",
        "--rule",
        "tampered.json",
        "fresh.jsonl",
        "--backend",
        "local",
    ]);
    assert_eq!(served.status.code(), Some(2), "{served:?}");
    assert_eq!(support::reported(&served), "usage.question");
    assert_eq!(fixture.server.count(), before);
}
