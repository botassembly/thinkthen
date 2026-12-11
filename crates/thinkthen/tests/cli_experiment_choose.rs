#![cfg(test)]
//! A choice as the main question of a side-question experiment, through the
//! command and the general call, against a loopback backend.
#![cfg(feature = "command")]
#[path = "../../loopback/src/lib.rs"]
pub mod loopback;
mod support;

use loopback::{Loopback, Reply};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Output;

const MAIN: &str = "Which team should take this ticket?";
const TEAMS: [&str; 3] = ["billing", "shipping", "returns"];
/// The label identity of the main question's meaning, as the review sheet
/// writes it; saved labels keep it across wordings, models and releases.
const LABEL_IDENTITY: &str = "54d7fd1adcae2b18c2f610f4a4a1537c183143b8c6ca4413d01c760f146d078c";
const HELD_OUT: std::ops::RangeInclusive<i64> = 49..=60;

/// The team that owns ticket `id`, in turn.
fn team(id: i64) -> &'static str {
    TEAMS[usize::try_from(id % 3).unwrap()]
}

fn ticket(id: i64) -> String {
    let text = match team(id) {
        "billing" => "there is a charge on my card",
        "shipping" => "where is my parcel",
        _ => "where is my parcel, I want to send it back",
    };
    format!(
        "{}\n",
        json!({"id": id, "text": format!("Ticket {id}: {text}")})
    )
}

/// Sixty tickets, a third for each team. The main question tells billing
/// apart but always prefers shipping to returns; only the side question reads
/// the words that mark a return.
struct Fixture {
    directory: tempfile::TempDir,
    server: Loopback,
}

impl Fixture {
    fn new() -> Self {
        let answer = |question: &Value| {
            let text = question["instructions"].as_str().unwrap();
            if question["type"] == "choice" {
                let probabilities = if text.contains("charge") {
                    json!({"billing": 0.8, "shipping": 0.1, "returns": 0.1})
                } else {
                    json!({"billing": 0.1, "shipping": 0.5, "returns": 0.4})
                };
                return json!({"type": "choice", "probabilities": probabilities});
            }
            let p = if !text.contains("send the item back") {
                0.5
            } else if text.contains("send it back") {
                0.9
            } else {
                0.1
            };
            json!({"type": "noul", "noul": p})
        };
        let server = Loopback::start(move |request| {
            let body = request.json().unwrap();
            let answers: serde_json::Map<String, Value> = body["questions"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(name, question)| (name.clone(), answer(question)))
                .collect();
            Reply::json(200, &json!({"model": body["model"], "answers": answers}))
        })
        .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        std::fs::write(
            path.join("records.jsonl"),
            (1..=60).map(ticket).collect::<String>(),
        )
        .unwrap();
        // The key the review sheet writes for the plain choose question.
        let identity = LABEL_IDENTITY;
        let labels = (1..=60)
            .map(|id| {
                let label = json!({"case_id": id, "question_identity": identity, "gold": team(id)});
                format!("{label}\n")
            })
            .collect::<String>();
        std::fs::write(path.join("labels.jsonl"), labels).unwrap();
        let spec = json!({
            "main": "team",
            "questions": {
                "team": {"function": "choose", "question": MAIN, "choices": TEAMS},
                "back": {"function": "decide", "question": "Does the customer want to send the item back?"},
                "colour": {"function": "decide", "question": "Is the parcel blue?"},
            },
            "field": "/text",
            "records": "records.jsonl",
            "labels": "labels.jsonl",
            "split": {"held_out": HELD_OUT.collect::<Vec<_>>()},
            "eval": "audit",
        });
        std::fs::write(path.join("spec.json"), spec.to_string()).unwrap();
        let config = path.join("home/.config/thinkthen");
        std::fs::create_dir_all(&config).unwrap();
        let backend = json!({"backends": {"local": {
            "format": "systemone", "address": server.base(), "model": "ticket-model-1",
            "key_variable": "LOCAL_SERVICE_KEY",
        }}});
        std::fs::write(config.join("config.json"), backend.to_string()).unwrap();
        Self { directory, server }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn command(&self, args: &[&str]) -> Output {
        support::command()
            .current_dir(self.directory.path())
            .env("HOME", self.path("home"))
            .env("LOCAL_SERVICE_KEY", "synthetic-local")
            .args(args)
            .output()
            .unwrap()
    }

    /// Change one record's reviewed answer.
    fn relabel(&self, id: i64, gold: &Value) {
        relabel(&self.path("labels.jsonl"), id, gold);
    }

    fn step(&self, action: &str) -> Output {
        self.command(&[
            "experiment",
            action,
            "spec.json",
            "--backend",
            "local",
            "--batch",
            "8",
        ])
    }

    /// Run one general request through `thinkthen call`.
    fn call(&self, request: &Value) -> Output {
        std::fs::write(self.path("call.json"), request.to_string()).unwrap();
        self.command(&["call", "call.json", "--backend", "local", "--batch", "8"])
    }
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

fn close(actual: &Value, expected: f64) {
    let actual = actual.as_f64().unwrap();
    assert!((actual - expected).abs() < 1e-9, "{actual} != {expected}");
}

#[test]
fn a_side_question_separates_two_confused_choices_on_held_out_records() {
    let fixture = Fixture::new();
    let run = report(&fixture.command(&[
        "experiment",
        "run",
        "spec.json",
        "--backend",
        "local",
        "--batch",
        "8",
    ]));
    support::assert_described("experiment", &run);
    assert_eq!(
        run["parts"],
        json!({"training": 36, "check": 12, "held_out": 12})
    );
    let fit = &run["fit"];
    assert_eq!(fit["scored_part"], "check");
    assert_eq!(fit["scored_cases"], 12);
    assert_eq!(fit["combined"]["accuracy"], 1.0);
    assert_eq!(fit["wrong"], json!([]));
    assert_eq!(fit["negligible_weight"], json!(["colour"]));

    // The freeze goes through the general call and scores the held-out part once.
    let freeze = report(&fixture.call(&json!({"operation": "experiment",
        "action": "freeze", "spec": "spec.json"})));
    support::assert_described("experiment", &freeze);
    let fit = &freeze["fit"];
    assert_eq!(fit["scored_part"], "held_out");
    assert_eq!(fit["scored_cases"], 12);
    assert!(fit.get("wrong").is_none(), "{fit}");
    // The plain choice sends every return to shipping: four of twelve wrong.
    close(&fit["main"]["accuracy"], 8.0 / 12.0);
    close(&fit["main"]["balanced_accuracy"], 2.0 / 3.0);
    close(&fit["combined"]["accuracy"], 1.0);
    close(&fit["combined"]["balanced_accuracy"], 1.0);
    let rule = freeze["rule_file"].as_str().unwrap().to_owned();
    let saved: Value =
        serde_json::from_slice(&std::fs::read(fixture.path(&rule)).unwrap()).unwrap();
    assert_eq!(saved, fit["rule"]);

    // A second freeze of the same held-out part is refused.
    let again = fixture.command(&["experiment", "freeze", "spec.json", "--backend", "local"]);
    assert_eq!(again.status.code(), Some(2), "{again:?}");
    assert_eq!(support::reported(&again), "usage.held-out-spent");

    // The frozen rule chooses for new tickets through the command and the call alike.
    std::fs::write(
        fixture.path("fresh.jsonl"),
        (101..=106).map(ticket).collect::<String>(),
    )
    .unwrap();
    let before = fixture.server.count();
    let chosen = lines(&fixture.command(&[
        "choose",
        "--rule",
        &rule,
        "fresh.jsonl",
        "--json",
        "--backend",
        "local",
        "--batch",
        "3",
    ]));
    assert_eq!(fixture.server.count() - before, 2);
    assert_eq!(chosen.len(), 6);
    for (row, id) in chosen.iter().zip(101..) {
        assert_eq!(row["function"], "choose", "{row}");
        assert_eq!(row["id"], id);
        assert_eq!(row["answer"], team(id), "{row}");
        assert_eq!(row["source"]["model"], "ticket-model-1");
    }
    let records = std::fs::read_to_string(fixture.path("fresh.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect::<Vec<Value>>();
    let called =
        lines(&fixture.call(&json!({"operation": "ask", "rule": saved, "records": records})));
    for row in &called {
        support::assert_described("ask", row);
    }
    let chosen = chosen
        .into_iter()
        .map(|mut row| {
            row.as_object_mut().unwrap().remove("item");
            row
        })
        .collect::<Vec<_>>();
    assert_eq!(called, chosen);

    // A request that names the function it expects gets it, or `usage.option`
    // before any backend request, as the command's `--rule` gives.
    let expected = |function: &str| json!({"operation": "ask", "rule": saved, "function": function, "records": records});
    assert_eq!(lines(&fixture.call(&expected("choose"))), chosen);
    // A function the rule cannot answer is the wrong option; a word that names
    // no function, or `function` beside a question, is a malformed request.
    let before = fixture.server.count();
    let beside_question = json!({"operation": "ask", "function": "choose",
        "question": {"function": "choose", "question": MAIN, "choices": TEAMS}, "records": records});
    for (request, code) in [
        (expected("decide"), "usage.option"),
        (expected("rank"), "usage.option"),
        (expected(""), "usage.question"),
        (expected("Choose"), "usage.question"),
        (beside_question, "usage.question"),
    ] {
        let refused = fixture.call(&request);
        assert_eq!(refused.status.code(), Some(2), "{request}: {refused:?}");
        assert_eq!(support::reported(&refused), code, "{request}");
    }
    assert_eq!(fixture.server.count(), before);

    // A choice rule does not decide yes or no.
    let decide = fixture.command(&[
        "decide",
        "--rule",
        &rule,
        "fresh.jsonl",
        "--backend",
        "local",
    ]);
    assert_eq!(decide.status.code(), Some(2), "{decide:?}");
    assert_eq!(support::reported(&decide), "usage.option");

    // A rule that leaves out one of its question's choices is refused.
    let mut tampered: Value =
        serde_json::from_slice(&std::fs::read(fixture.path(&rule)).unwrap()).unwrap();
    let choices = tampered["choices"].as_object_mut().unwrap();
    choices.remove("returns");
    for weights in choices.values_mut() {
        weights["main"].as_object_mut().unwrap().remove("returns");
    }
    std::fs::write(fixture.path("tampered.json"), tampered.to_string()).unwrap();
    let before = fixture.server.count();
    let tampered = fixture.command(&[
        "choose",
        "--rule",
        "tampered.json",
        "fresh.jsonl",
        "--backend",
        "local",
    ]);
    assert_eq!(tampered.status.code(), Some(2), "{tampered:?}");
    assert_eq!(support::reported(&tampered), "usage.question");
    assert_eq!(fixture.server.count(), before);

    // Saved answers cannot be scored with a choice rule offline yet.
    let offline = fixture.command(&[
        "audit",
        "spec.experiment/rows.jsonl",
        "--apply-side-rule",
        &rule,
    ]);
    assert_eq!(offline.status.code(), Some(2), "{offline:?}");
    let stderr = String::from_utf8_lossy(&offline.stderr);
    assert!(
        stderr.contains("a choice rule cannot be applied to saved answers yet"),
        "{stderr}"
    );
}

/// A held-out label that is not one of the choices is refused at every step,
/// before the held-out part is claimed, so a corrected label can still be scored.
#[test]
fn a_held_out_label_outside_the_choices_spends_nothing() {
    let fixture = Fixture::new();
    fixture.relabel(56, &json!("Returns"));
    for action in ["run", "freeze"] {
        let refused = fixture.step(action);
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        assert_eq!(support::reported(&refused), "usage.experiment");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            stderr.contains("labels.jsonl: a label is not an answer the main question can give"),
            "{stderr}"
        );
    }
    fixture.relabel(56, &json!("returns"));
    let freeze = report(&fixture.step("freeze"));
    assert_eq!(freeze["fit"]["scored_part"], "held_out");
    assert_eq!(freeze["fit"]["scored_cases"], 12);
}
