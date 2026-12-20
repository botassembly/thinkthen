#![cfg(test)]
//! Routing experiments and `thinkthen route` against two loopback backends.
#![cfg(feature = "command")]
use crate::loopback;
use crate::support;

use loopback::{Loopback, Reply};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Output;
use std::sync::atomic::{AtomicBool, Ordering};

const QUESTION: &str = "Is the order urgent?";
/// The label identity of the question's meaning, as the review sheet
/// writes it; saved labels keep it across wordings, models and releases.
const LABEL_IDENTITY: &str = "7db2a6618a2c3377056fa0d9ba8d4c6faa3398a753dcb65c4539471c9a856666";
const CAPABILITY: &str = "Is it an express order?";

const fn urgent(id: i64) -> bool {
    id % 8 < 4
}

/// Orders whose text says "express" every fourth time and "marked yes" for
/// four in every eight, so express orders alternate between yes and no.
fn order(id: i64) -> Value {
    let kind = if id % 4 == 0 { "express" } else { "standard" };
    let marked = if urgent(id) { "yes" } else { "no" };
    json!({"id": id, "text": format!("Order {id}: {kind} marked {marked}")})
}

/// The cheap backend is right on standard orders and unsure and wrong on
/// express ones; the strong backend is right only on express orders.
struct Fixture {
    directory: tempfile::TempDir,
    cheap: Loopback,
    strong: Loopback,
}

fn parts(question: &Value) -> (bool, bool, &str) {
    let text = question["instructions"].as_str().unwrap();
    (
        text.contains(": express"),
        text.contains("marked yes"),
        text,
    )
}

/// The cheap backend's answer to one wire question.
fn cheap_answer(question: &Value) -> Value {
    let (express, yes, text) = parts(question);
    let p = match (text.contains(CAPABILITY), express, yes) {
        (true, true, _) => 0.9,
        (true, false, _) => 0.1,
        (false, true, true) => 0.42,
        (false, true, false) => 0.58,
        (false, false, true) => 0.9,
        (false, false, false) => 0.1,
    };
    json!({"type": "noul", "noul": p})
}

impl Fixture {
    fn new() -> Self {
        let cheap = Loopback::answering(cheap_answer).unwrap();
        let strong = Loopback::answering(|question| {
            let (express, yes, _) = parts(question);
            json!({"type": "noul", "noul": if express == yes { 0.9 } else { 0.1 }})
        })
        .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        let lines = |ids: std::ops::RangeInclusive<i64>| {
            ids.map(|id| format!("{}\n", order(id))).collect::<String>()
        };
        std::fs::write(path.join("orders.jsonl"), lines(1..=40)).unwrap();
        std::fs::write(path.join("fresh.jsonl"), lines(101..=108)).unwrap();
        let identity = LABEL_IDENTITY;
        let labels = (1..=40)
            .map(|id| {
                let label =
                    json!({"case_id": id, "question_identity": identity, "gold": urgent(id)});
                format!("{label}\n")
            })
            .collect::<String>();
        std::fs::write(path.join("labels.jsonl"), labels).unwrap();
        std::fs::create_dir_all(path.join("home/.config/thinkthen")).unwrap();
        let fixture = Self {
            directory,
            cheap,
            strong,
        };
        fixture.configure(&fixture.cheap, json!({"price_per_call": 0.001}));
        fixture
    }

    /// Point the cheap name at `server` with `price`, and strong at its own server.
    fn configure(&self, server: &Loopback, price: Value) {
        let backend = |server: &Loopback, model: &str, key: &str, price: Value| {
            let mut route = json!({"format": "systemone", "address": server.base(),
                "model": model, "key_variable": key});
            route
                .as_object_mut()
                .unwrap()
                .extend(price.as_object().unwrap().clone());
            route
        };
        let backends = json!({"backends": {
            "cheap": backend(server, "cheap-1", "CHEAP_KEY", price),
            "strong": backend(&self.strong, "strong-1", "STRONG_KEY", json!({"price_per_call": 0.01})),
        }, "retry": {"initial_backoff_ms": 0}});
        let config = self.path("home/.config/thinkthen/config.json");
        std::fs::write(config, backends.to_string()).unwrap();
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn spec(&self, name: &str, route: Value) {
        let spec = json!({
            "route": route,
            "field": "/text",
            "records": "orders.jsonl",
            "labels": "labels.jsonl",
            "split": {"held_out": (33..=40).collect::<Vec<_>>()},
        });
        std::fs::write(self.path(name), spec.to_string()).unwrap();
    }

    fn command(&self, args: &[&str]) -> Output {
        support::command()
            .current_dir(self.directory.path())
            .env("HOME", self.path("home"))
            .env("CHEAP_KEY", "synthetic-cheap")
            .env("STRONG_KEY", "synthetic-strong")
            .args(args)
            .output()
            .unwrap()
    }

    fn counts(&self) -> (usize, usize) {
        (self.cheap.count(), self.strong.count())
    }
}

fn json_output(output: &Output) -> Vec<Value> {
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

/// Route fresh orders and check each goes where the rule says, with its answer.
fn route_fresh(fixture: &Fixture, rule: &str, sent: (usize, usize)) {
    let before = fixture.counts();
    let rows = json_output(&fixture.command(&["route", rule, "fresh.jsonl", "--batch", "4"]));
    let after = fixture.counts();
    assert_eq!((after.0 - before.0, after.1 - before.1), sent);
    assert_eq!(rows.len(), 8);
    for (row, id) in rows.iter().zip(101..) {
        let express = id % 4 == 0;
        assert_eq!(row["id"], id);
        assert_eq!(row["position"], id - 100);
        assert_eq!(
            row["route"],
            if express { "strong" } else { "cheap" },
            "{row}"
        );
        assert_eq!(row["answer"], urgent(id), "{row}");
        let model = if express { "strong-1" } else { "cheap-1" };
        assert_eq!(row["source"]["model"], model);
    }
    // One general request with the rule and the records routes them the same way.
    let records = std::fs::read_to_string(fixture.path("fresh.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect::<Vec<Value>>();
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(fixture.path(rule)).unwrap()).unwrap();
    let request = json!({"operation": "route", "rule": saved, "records": records});
    std::fs::write(fixture.path("route-call.json"), request.to_string()).unwrap();
    let called = json_output(&fixture.command(&[
        "call",
        "route-call.json",
        "--backend",
        "cheap",
        "--batch",
        "4",
    ]));
    assert_eq!(called, rows);
    for row in &called {
        support::assert_described("route", row);
    }
}

#[test]
fn capability_tree_routes_planted_records_to_the_strong_backend() {
    let fixture = Fixture::new();
    fixture.spec(
        "tree.json",
        json!({
            "question": {"function": "decide", "question": QUESTION},
            "candidates": ["cheap", "strong"],
            "capabilities": {"express": {"function": "decide", "question": CAPABILITY}},
        }),
    );
    let batch = ["--backend", "cheap", "--batch", "8"];
    let run =
        json_output(&fixture.command(&[&["experiment", "run", "tree.json"][..], &batch].concat()));
    let run = &run[0];
    // 32 records in batches of eight: the question on each candidate, and the
    // capability form on the cheap backend.
    assert_eq!(fixture.counts(), (8, 4));
    close(&run["cost"], 0.048);
    let fit = &run["fit"];
    assert_eq!(fit["policy"], "tree");
    assert_eq!(fit["scored_part"], "check");
    assert_eq!(fit["rule"]["accuracy"], 1.0);
    assert_eq!(fit["wrong"], json!([]));
    assert_eq!(fit["rule_definition"]["tree"]["question"], "express");
    close(&fit["candidates"]["cheap"]["cost_per_record"], 0.001 / 8.0);
    close(&fit["candidates"]["strong"]["cost_per_record"], 0.01 / 8.0);

    let freeze = json_output(
        &fixture.command(&[&["experiment", "freeze", "tree.json"][..], &batch].concat()),
    );
    let fit = &freeze[0]["fit"];
    assert_eq!(fixture.counts(), (10, 5));
    assert_eq!(fit["scored_part"], "held_out");
    assert_eq!(fit["scored_cases"], 8);
    assert!(fit.get("wrong").is_none());
    assert_eq!(fit["routes"], json!({"cheap": 6, "strong": 2}));
    assert_eq!(fit["rule"]["accuracy"], 1.0);
    assert_eq!(fit["candidates"]["cheap"]["accuracy"], 0.75);
    // The rule pays for the capability form on every record as well.
    close(
        &fit["rule"]["cost_per_record"],
        0.001 / 8.0 + (6.0 * 0.001 + 2.0 * 0.01) / 64.0,
    );
    // A random mix may spend less: cheap alone costs less and beats any mix with strong.
    close(&fit["random_mix"]["accuracy"], 0.75);
    assert_eq!(fit["random_mix"]["shares"], json!({"cheap": 1.0}));
    close(&fit["gain_over_random"], 0.25);
    let rule = freeze[0]["rule_file"].as_str().unwrap();

    // Capability form, then the standard orders, on cheap; the two express orders on strong.
    route_fresh(&fixture, rule, (4, 1));

    // The agent can supply which candidates were right instead of running them.
    let correct = (1..=40)
        .map(|id| {
            let right = if id % 4 == 0 { "strong" } else { "cheap" };
            format!("{}\n", json!({"id": id, "correct": [right]}))
        })
        .collect::<String>();
    std::fs::write(fixture.path("correct.jsonl"), correct).unwrap();
    fixture.spec(
        "supplied.json",
        json!({
            "question": {"function": "decide", "question": QUESTION},
            "candidates": ["cheap", "strong"],
            "capabilities": {"express": {"function": "decide", "question": CAPABILITY}},
            "correct": "correct.jsonl",
        }),
    );
    let before = fixture.counts();
    let run = json_output(
        &fixture.command(&[&["experiment", "run", "supplied.json"][..], &batch].concat()),
    );
    assert_eq!(fixture.counts(), (before.0 + 4, before.1));
    assert_eq!(run[0]["fit"]["rule"]["accuracy"], 1.0);
    close(
        &run[0]["fit"]["candidates"]["strong"]["cost_per_record"],
        0.01,
    );

    // When strong is always right, the rule sends everything there and pays
    // more than strong alone, so it gains nothing over the mix.
    let correct = (1..=40)
        .map(|id| format!("{}\n", json!({"id": id, "correct": ["strong"]})))
        .collect::<String>();
    std::fs::write(fixture.path("correct.jsonl"), correct).unwrap();
    let run = json_output(
        &fixture.command(&[&["experiment", "run", "supplied.json"][..], &batch].concat()),
    );
    let fit = &run[0]["fit"];
    assert_eq!(fit["routes"]["cheap"], 0, "{fit}");
    close(&fit["rule"]["cost_per_record"], 0.01 + 0.001 / 8.0);
    close(&fit["random_mix"]["accuracy"], 1.0);
    close(&fit["gain_over_random"], 0.0);

    // Records no candidate answers correctly are listed with where they went.
    let correct = (1..=40)
        .map(|id| {
            let right = if id % 2 == 1 {
                json!([])
            } else {
                json!(["strong"])
            };
            format!("{}\n", json!({"id": id, "correct": right}))
        })
        .collect::<String>();
    std::fs::write(fixture.path("correct.jsonl"), correct).unwrap();
    let run = json_output(
        &fixture.command(&[&["experiment", "run", "supplied.json"][..], &batch].concat()),
    );
    let fit = &run[0]["fit"];
    let wrong = fit["wrong"].as_array().unwrap();
    assert!(!wrong.is_empty(), "{fit}");
    let scored = fit["scored_cases"].as_f64().unwrap();
    let accuracy = fit["rule"]["accuracy"].as_f64().unwrap();
    assert_eq!(wrong.len() as f64, ((1.0 - accuracy) * scored).round());
    for miss in wrong {
        assert_eq!(miss["id"].as_i64().unwrap() % 2, 1, "{miss}");
        assert_eq!(miss["routed_to"], "strong");
        assert_eq!(miss["correct"], json!([]));
        assert_eq!(miss["gold"], urgent(miss["id"].as_i64().unwrap()));
    }
}

#[test]
fn cascade_sends_the_cheap_backends_unsure_band_to_the_strong_backend() {
    let fixture = Fixture::new();
    fixture.spec(
        "cascade.json",
        json!({
            "question": {"function": "decide", "question": QUESTION},
            "candidates": ["cheap", "strong"],
            "policy": "cascade",
        }),
    );
    let batch = ["--backend", "cheap", "--batch", "8"];
    let output = fixture.command(
        &[
            &["experiment", "run", "cascade.json", "--usage"][..],
            &batch,
        ]
        .concat(),
    );
    let run = json_output(&output);
    assert_eq!(fixture.counts(), (4, 4));
    // The usage line sums each attempt at the backend that served it.
    let usage: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(usage["kind"], "thinkthen.usage/1", "{usage}");
    close(&usage["cost"], 4.0 * 0.001 + 4.0 * 0.01);
    assert!(usage.get("cost_unknown").is_none(), "{usage}");
    let fit = &run[0]["fit"];
    assert_eq!(fit["policy"], "cascade");
    assert_eq!(fit["rule"]["accuracy"], 1.0, "{fit}");
    assert_eq!(fit["rule_definition"]["low"], 0.4);
    assert_eq!(fit["rule_definition"]["high"], 0.6);
    let freeze = json_output(
        &fixture.command(&[&["experiment", "freeze", "cascade.json"][..], &batch].concat()),
    );
    assert_eq!(freeze[0]["fit"]["rule"]["accuracy"], 1.0);
    assert!(freeze[0]["fit"]["gain_over_random"].as_f64().unwrap() > 0.0);
    let before = fixture.counts();
    let again = fixture.command(&[&["experiment", "freeze", "cascade.json"][..], &batch].concat());
    assert_eq!(
        again.status.code(),
        Some(2),
        "the held-out part is scored once"
    );
    let stderr = String::from_utf8_lossy(&again.stderr);
    assert!(stderr.contains("held-out part is spent"), "{stderr}");
    assert!(stderr.contains("needs new reviewed records"), "{stderr}");
    assert!(!stderr.contains("new split"), "{stderr}");
    assert!(stderr.contains("labels.frozen"), "{stderr}");
    assert_eq!(fixture.counts(), before);

    // Every fresh order on cheap; the two unsure express orders again on strong.
    route_fresh(&fixture, freeze[0]["rule_file"].as_str().unwrap(), (2, 1));
}

/// A candidate moved to another service at another price is costed at what
/// the new service measured alone, not averaged with the first's.
#[test]
fn a_moved_candidate_is_costed_by_its_new_service_alone() {
    let fixture = Fixture::new();
    fixture.spec(
        "cascade.json",
        json!({
            "question": {"function": "decide", "question": QUESTION},
            "candidates": ["cheap", "strong"],
            "policy": "cascade",
        }),
    );
    let args = [
        "experiment",
        "run",
        "cascade.json",
        "--backend",
        "cheap",
        "--batch",
        "8",
    ];
    let first = json_output(&fixture.command(&args));
    // Four requests at $0.001 each for 32 records.
    close(
        &first[0]["fit"]["candidates"]["cheap"]["cost_per_record"],
        0.001 / 8.0,
    );
    let moved = Loopback::answering(cheap_answer).unwrap();
    fixture.configure(&moved, json!({"price_per_call": 0.002}));
    let second = json_output(&fixture.command(&args));
    assert_eq!(moved.count(), 4);
    close(
        &second[0]["fit"]["candidates"]["cheap"]["cost_per_record"],
        0.002 / 8.0,
    );
}

/// The rule pays for the whole capability form on every record, so its cost
/// is measured only on steps that ask the whole form. A reworded or removed
/// question is asked with the whole form again online, and offline refuses
/// until then.
#[test]
fn a_changed_capability_form_is_asked_and_costed_whole() {
    const LARGE: &str = "Is it a large order?";
    const HEAVY: &str = "Is the order heavy?";
    let fixture = Fixture::new();
    // Ten input tokens for each question a request carries, so the cost
    // follows how much of the form was asked. The size questions say nothing.
    let priced = Loopback::start(|request| {
        let body = request.json().unwrap();
        let questions = body["questions"].as_object().unwrap();
        let answers = questions
            .iter()
            .map(|(name, question)| {
                let text = question["instructions"].as_str().unwrap();
                let answer = if text.contains(LARGE) || text.contains(HEAVY) {
                    json!({"type": "noul", "noul": 0.5})
                } else {
                    cheap_answer(question)
                };
                (name.clone(), answer)
            })
            .collect::<serde_json::Map<_, _>>();
        let usage = json!({"input_tokens": 10 * questions.len(), "output_tokens": 0});
        Reply::json(
            200,
            &json!({"model": body["model"], "answers": answers, "usage": usage}),
        )
    })
    .unwrap();
    fixture.configure(&priced, json!({"price_per_token": 0.00001}));
    let spec = |size: Option<&str>| {
        let mut capabilities = json!({"express": {"function": "decide", "question": CAPABILITY}});
        if let Some(size) = size {
            capabilities["size"] = json!({"function": "decide", "question": size});
        }
        fixture.spec(
            "tree.json",
            json!({
                "question": {"function": "decide", "question": QUESTION},
                "candidates": ["cheap", "strong"],
                "capabilities": capabilities,
            }),
        );
    };
    let args = [
        "experiment",
        "run",
        "tree.json",
        "--backend",
        "cheap",
        "--batch",
        "8",
    ];
    let rule_cost = || {
        let run = json_output(&fixture.command(&args));
        run[0]["fit"]["rule"]["cost_per_record"].as_f64().unwrap()
    };
    spec(Some(LARGE));
    let whole = rule_cost();

    // One of two questions reworded: the whole form is asked and costed again.
    spec(Some(HEAVY));
    let before = priced.count();
    let reworded = rule_cost();
    assert_eq!(priced.count() - before, 4);
    assert!((reworded - whole).abs() < 1e-12, "{reworded} != {whole}");

    // One of two removed: offline refuses, naming why; online asks the
    // one-question form whole, at ten tokens a record rather than twenty.
    spec(None);
    let offline = fixture.command(&["experiment", "run", "tree.json", "--offline"]);
    assert_eq!(
        support::reported(&offline),
        "usage.saved-answers",
        "{offline:?}"
    );
    let stderr = String::from_utf8_lossy(&offline.stderr);
    assert!(stderr.contains("the capability questions"), "{stderr}");
    let before = priced.count();
    let one = rule_cost();
    assert_eq!(priced.count() - before, 4);
    assert!(
        (whole - one - 10.0 * 0.00001).abs() < 1e-12,
        "{whole} - {one}"
    );
}

fn tree() -> Value {
    json!({
        "question": {"function": "decide", "question": QUESTION},
        "candidates": ["cheap", "strong"],
        "capabilities": {"express": {"function": "decide", "question": CAPABILITY}},
    })
}

/// Offline, a tree replays the capability answers saved last as one whole:
/// its rule names the service that gave them with that service's model, cost
/// and routes. Running the first service again reuses its answers without
/// saving them over the second's, so offline replays the second's, in either
/// order and whether or not the two services' models share a name.
#[test]
fn offline_a_tree_names_the_service_and_model_whose_capability_answers_it_replays() {
    for (order, shared) in [
        (["cheap", "strong"], false),
        (["cheap", "strong"], true),
        (["strong", "cheap"], false),
        (["strong", "cheap"], true),
    ] {
        let fixture = Fixture::new();
        if shared {
            let path = fixture.path("home/.config/thinkthen/config.json");
            let mut config: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            for name in ["cheap", "strong"] {
                config["backends"][name]["model"] = json!("shared-1");
            }
            std::fs::write(path, config.to_string()).unwrap();
        }
        fixture.spec("tree.json", tree());
        let fit = |args: &[&str]| {
            let run = ["experiment", "run", "tree.json", "--batch", "8"];
            json_output(&fixture.command(&[&run[..], args].concat()))[0]["fit"].clone()
        };
        let online = order.map(|name| fit(&["--backend", name]));
        let case = format!("{order:?}, shared model {shared}");
        assert_ne!(online[0]["routes"], online[1]["routes"], "{case}");
        let before = fixture.counts();
        assert_eq!(fit(&["--backend", order[0]]), online[0], "{case}");
        let offline = fit(&["--offline"]);
        assert_eq!(fixture.counts(), before, "{case}: nothing is asked again");
        let model = if shared {
            "shared-1".to_owned()
        } else {
            format!("{}-1", order[1])
        };
        let rule = &offline["rule_definition"];
        assert_eq!(
            (&rule["backend"], &rule["model"]),
            (&json!(order[1]), &json!(model)),
            "{case}"
        );
        assert_eq!(offline, online[1], "{case}");
    }
}

/// A routed freeze whose rule's place is taken by a folder withdraws its
/// claims before scoring, so once the folder is gone exactly one retry scores
/// the held-out part, from the answers already paid for.
#[test]
fn a_routed_freeze_whose_rule_cannot_be_placed_can_be_retried_once() {
    let args = [
        "experiment",
        "freeze",
        "tree.json",
        "--backend",
        "cheap",
        "--batch",
        "8",
    ];
    // The rule's name depends only on the labels and the held-out records.
    let named = Fixture::new();
    named.spec("tree.json", tree());
    let rule = json_output(&named.command(&args))[0]["rule_file"]
        .as_str()
        .map(PathBuf::from)
        .unwrap();
    let fixture = Fixture::new();
    fixture.spec("tree.json", tree());
    let blocked = fixture
        .path("tree.experiment")
        .join(rule.file_name().unwrap());
    std::fs::create_dir_all(&blocked).unwrap();
    let failed = fixture.command(&args);
    assert_eq!(failed.status.code(), Some(5), "{failed:?}");
    let paid = fixture.counts();

    std::fs::remove_dir(&blocked).unwrap();
    let scored = json_output(&fixture.command(&args));
    assert_eq!(fixture.counts(), paid, "the retry reuses the answers");
    let fit = &scored[0]["fit"];
    assert_eq!(fit["scored_cases"], 8);
    let saved: Value = serde_json::from_slice(&std::fs::read(&blocked).unwrap()).unwrap();
    assert_eq!(saved, fit["rule_definition"]);
    let again = fixture.command(&args);
    assert_eq!(
        support::reported(&again),
        "usage.held-out-spent",
        "{again:?}"
    );
}

/// A routing step cut short by its request limit keeps the answers and the
/// cost of what it asked, so later steps ask only the rest: the run finishes
/// over several steps, asks each record once, and reaches the costs a run
/// with no limit reaches.
#[test]
fn a_routing_run_cut_short_by_its_request_limit_resumes_where_it_stopped() {
    let fixture = Fixture::new();
    fixture.spec(
        "cascade.json",
        json!({
            "question": {"function": "decide", "question": QUESTION},
            "candidates": ["cheap", "strong"],
            "policy": "cascade",
        }),
    );
    let args = [
        "experiment",
        "run",
        "cascade.json",
        "--backend",
        "cheap",
        "--batch",
        "8",
    ];
    let limited = [&args[..], &["--max-requests", "1"]].concat();
    let mut steps = 0;
    let finished = loop {
        steps += 1;
        assert!(
            steps <= 12,
            "the run never finished: {:?}",
            fixture.counts()
        );
        let output = fixture.command(&limited);
        if output.status.code() == Some(0) {
            break json_output(&output);
        }
        assert_eq!(
            support::reported(&output),
            "local.request-limit",
            "{output:?}"
        );
    };
    // Four batches of eight on each candidate, one request a step.
    assert_eq!(fixture.counts(), (4, 4));
    assert_eq!(steps, 8);
    let candidates = &finished[0]["fit"]["candidates"];
    close(&candidates["cheap"]["cost_per_record"], 0.001 / 8.0);
    close(&candidates["strong"]["cost_per_record"], 0.01 / 8.0);
}

#[test]
fn a_retried_request_leaves_a_per_token_cost_unknown_and_the_run_going() {
    let fixture = Fixture::new();
    // The cheap server's first reply is a retried 503 that reports no tokens.
    let failed = AtomicBool::new(false);
    let flaky = Loopback::start(move |request| {
        if !failed.swap(true, Ordering::SeqCst) {
            return Reply::json(503, &json!({}));
        }
        let body = request.json().unwrap();
        let answers = body["questions"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, question)| (name.clone(), cheap_answer(question)))
            .collect::<serde_json::Map<_, _>>();
        let usage = json!({"input_tokens": 100, "output_tokens": 10});
        Reply::json(
            200,
            &json!({"model": body["model"], "answers": answers, "usage": usage}),
        )
    })
    .unwrap();
    fixture.configure(&flaky, json!({"price_per_token": 0.00001}));
    fixture.spec(
        "cascade.json",
        json!({
            "question": {"function": "decide", "question": QUESTION},
            "candidates": ["cheap", "strong"],
            "policy": "cascade",
        }),
    );
    let batch = ["--backend", "cheap", "--batch", "8"];
    for (round, sent) in [(0, 5), (1, 5)] {
        let output = fixture.command(
            &[
                &["experiment", "run", "cascade.json", "--usage"][..],
                &batch,
            ]
            .concat(),
        );
        let run = json_output(&output);
        let usage: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(flaky.count(), sent);
        // The first run's retried attempt has no token count; the rerun spends nothing.
        if round == 0 {
            assert!(run[0]["cost"].is_null(), "{}", run[0]);
            assert_eq!(usage["cost"], Value::Null, "{usage}");
            assert_eq!(usage["cost_unknown"], json!(["unknown_tokens"]), "{usage}");
        } else {
            close(&run[0]["cost"], 0.0);
            close(&usage["cost"], 0.0);
            assert!(usage.get("cost_unknown").is_none(), "{usage}");
        }
        // Four answered requests of 110 tokens each over 32 records.
        let cheap = &run[0]["fit"]["candidates"]["cheap"];
        close(&cheap["cost_per_record"], 4.0 * 110.0 * 0.00001 / 32.0);
    }
}

#[test]
fn a_candidate_without_a_price_is_its_own_refusal() {
    let fixture = Fixture::new();
    fixture.configure(&fixture.cheap, json!({}));
    fixture.spec(
        "cascade.json",
        json!({
            "question": {"function": "decide", "question": QUESTION},
            "candidates": ["cheap", "strong"],
            "policy": "cascade",
        }),
    );
    let output = fixture.command(&["experiment", "run", "cascade.json", "--backend", "cheap"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(support::reported(&output), "usage.price");
    assert!(String::from_utf8_lossy(&output.stderr).contains("backend cheap"));
    assert_eq!(fixture.counts(), (0, 0));
}

#[test]
fn routing_refuses_a_correctness_file_with_an_unknown_name_a_missing_or_a_repeated_record() {
    let fixture = Fixture::new();
    fixture.spec(
        "supplied.json",
        json!({
            "question": {"function": "decide", "question": QUESTION},
            "candidates": ["cheap", "strong"],
            "capabilities": {"express": {"function": "decide", "question": CAPABILITY}},
            "correct": "correct.jsonl",
        }),
    );
    let lines = |ids: std::ops::RangeInclusive<i64>, name: &str| {
        ids.map(|id| format!("{}\n", json!({"id": id, "correct": [name]})))
            .collect::<String>()
    };
    for (text, reason) in [
        (
            lines(1..=40, "stronk"),
            "names backend stronk, which is not a candidate",
        ),
        (lines(2..=40, "strong"), "has no line for record 1"),
        // Two grading files joined, in either order, would let the last decide.
        (
            lines(1..=40, "cheap") + &lines(1..=40, "strong"),
            "has a second line for record 1",
        ),
        (
            lines(1..=40, "strong") + &lines(1..=40, "cheap"),
            "has a second line for record 1",
        ),
    ] {
        std::fs::write(fixture.path("correct.jsonl"), text).unwrap();
        let output = fixture.command(&["experiment", "run", "supplied.json", "--backend", "cheap"]);
        assert_eq!(support::reported(&output), "usage.experiment", "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(reason), "{stderr}");
        assert!(stderr.contains("correct.jsonl: "), "{stderr}");
    }
    assert_eq!(fixture.counts(), (0, 0));
}

/// A hand-edited rule whose question is not a decide, or whose capability
/// form is not an annotate, is refused before any backend is asked.
#[test]
fn a_rule_that_cannot_route_is_refused_before_any_request() {
    let fixture = Fixture::new();
    let candidates = json!([
        {"backend": "cheap", "model": "cheap-1"},
        {"backend": "strong", "model": "strong-1"},
    ]);
    let decide = json!({"function": "decide", "question": QUESTION});
    let filter = json!({"function": "filter", "question": QUESTION});
    let form = json!({"function": "annotate", "questions": {
        "express": {"function": "decide", "question": CAPABILITY}}});
    let cascade = |question: &Value| {
        json!({"version": 1, "question": question, "candidates": candidates,
            "policy": "cascade", "low": 0.4, "high": 0.6})
    };
    let tree = |form: &Value| {
        json!({"version": 1, "question": decide, "candidates": candidates,
            "policy": "tree", "form": form, "backend": "cheap", "model": "cheap-1",
            "tree": {"route": "strong"}, "fallback": "cheap"})
    };
    let route = |rule: &Value| {
        std::fs::write(fixture.path("rule.json"), rule.to_string()).unwrap();
        let routed = fixture.command(&["route", "rule.json", "fresh.jsonl"]);
        let request = json!({"operation": "route", "rule": rule, "records": [order(101)]});
        std::fs::write(fixture.path("route-call.json"), request.to_string()).unwrap();
        let called = fixture.command(&["call", "route-call.json", "--backend", "cheap"]);
        (routed, called)
    };
    for rule in [cascade(&filter), tree(&decide)] {
        let (routed, called) = route(&rule);
        for output in [routed, called] {
            assert_eq!(output.status.code(), Some(2), "{rule}: {output:?}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains("incompatible routing rule"), "{stderr}");
        }
    }
    assert_eq!(fixture.counts(), (0, 0));
    // The same rules with a decide question and an annotate form do route.
    for rule in [cascade(&decide), tree(&form)] {
        let (routed, called) = route(&rule);
        for output in [routed, called] {
            assert_eq!(output.status.code(), Some(0), "{rule}: {output:?}");
        }
    }
    assert_ne!(fixture.counts(), (0, 0));
}
