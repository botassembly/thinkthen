#![cfg(test)]
//! The general call's operations that ask no backend: `usage` reads the
//! client's running totals, `toolbox` reads and writes a saved question set,
//! `question` admits one question, and `labels` keys reviewed answers for an
//! experiment. Each gives one result that describe's schema admits.
#![cfg(feature = "command")]
use crate::loopback;
use crate::support;

use loopback::{KEY, Loopback, Reply};
use serde_json::{Value, json};
use thinkthen::{BackendName, Code, Key, Language, OffsetUnit, Settings, Step};

/// The one result of `request` on `client`, which describe's schemas admit.
fn result(
    request: &Value,
    client: impl FnOnce() -> Result<thinkthen::Engine, thinkthen::Error>,
) -> Result<Value, thinkthen::Error> {
    let mut call = thinkthen::call(
        &request.to_string(),
        client,
        Language::Rust,
        OffsetUnit::Utf8,
    )?;
    let Step::Result(result) = call.next_step()? else {
        panic!("{request} gave no result");
    };
    assert!(matches!(call.next_step(), Ok(Step::Finished)), "{request}");
    let operation = request["operation"].as_str().unwrap();
    assert!(input_schema(operation).is_valid(request), "{request}");
    support::assert_described(operation, &result);
    Ok(result)
}

/// The error that refuses `request`. Describe's input schema refuses it too
/// when `by_schema`, and admits it when the fault is only in its content.
fn refused(request: &Value, by_schema: bool) -> thinkthen::Error {
    let schema = input_schema(request["operation"].as_str().unwrap());
    assert_eq!(schema.is_valid(request), !by_schema, "{request}");
    result(request, no_client).unwrap_err()
}

/// The request schema describe lists for `name`.
fn input_schema(name: &str) -> jsonschema::Validator {
    let mut call = thinkthen::call(
        r#"{"operation": "describe"}"#,
        || panic!("describe needs no client"),
        Language::Rust,
        OffsetUnit::Utf8,
    )
    .unwrap();
    let Ok(Step::Result(description)) = call.next_step() else {
        panic!("describe gives one report");
    };
    let operation = description["operations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|operation| operation["name"] == name)
        .unwrap_or_else(|| panic!("describe lists no {name}"));
    jsonschema::validator_for(&operation["input"]).unwrap()
}

fn no_client() -> Result<thinkthen::Engine, thinkthen::Error> {
    panic!("this operation needs no client")
}

#[test]
fn usage_gives_the_running_totals_of_the_client_it_is_called_on() {
    let server = Loopback::start(|_| {
        Reply::json(
            200,
            &json!({"answers": {"q1": {"type": "noul", "noul": 0.9}},
                "usage": {"input_tokens": 19, "output_tokens": 4}}),
        )
    })
    .unwrap();
    let engine = Settings::default()
        .with_backend(BackendName::SystemOne)
        .url(server.base())
        .api_key(Key::new(KEY).unwrap())
        .engine(|_| None)
        .unwrap();
    let ask = json!({"operation": "ask", "records": ["Please refund my order."],
        "question": {"function": "decide", "question": "Refund?"}});
    let mut call = thinkthen::call(
        &ask.to_string(),
        || Ok(engine.clone()),
        Language::Rust,
        OffsetUnit::Utf8,
    )
    .unwrap();
    call.end_input();
    while let Step::Result(row) = call.next_step().unwrap() {
        assert_eq!(row["status"], "answered", "{row}");
    }
    drop(call);
    // The call's work can stop a moment after its last row; the settled read waits for it.
    for request in [
        json!({"operation": "usage", "settled": true}),
        json!({"operation": "usage"}),
    ] {
        let totals = result(&request, || Ok(engine.clone())).unwrap();
        assert_eq!(totals["attempts"], 1, "{totals}");
        assert_eq!(totals["responses"], 1, "{totals}");
        assert_eq!(totals["input_tokens"]["reported"], 19, "{totals}");
        assert_eq!(totals["output_tokens"]["reported"], 4, "{totals}");
        assert_eq!(totals["active_calls"], 0, "{totals}");
        assert!(totals.get("cost").is_none(), "no price, no cost: {totals}");
    }
    // Another client keeps its own totals.
    let other = result(&json!({"operation": "usage"}), || {
        Settings::default()
            .with_backend(BackendName::Stub)
            .engine(|_| None)
    })
    .unwrap();
    assert_eq!(other["attempts"], 0, "{other}");
    assert_eq!(server.count(), 1);

    let wrong = refused(&json!({"operation": "usage", "settled": "yes"}), true);
    assert_eq!(wrong.code(), Code::UsageQuestion);
}

#[test]
fn a_written_toolbox_reads_back_as_the_same_questions() {
    let questions = json!({
        "ready": {"function": "decide", "question": "Ready?"},
        "team": {"function": "choose", "question": "Which team?",
            "choices": ["billing", {"name": "other", "description": "anything else"}]},
    });
    let written = result(
        &json!({"operation": "toolbox", "questions": questions}),
        no_client,
    )
    .unwrap();
    let saved = written["saved"].as_str().unwrap();
    let entries: Value = serde_json::from_str(saved).unwrap();
    assert_eq!(
        entries["entries"]["team"]["question"],
        written["questions"]["team"]
    );
    assert_eq!(written["questions"]["ready"]["function"], "decide");
    assert_eq!(written["questions"].as_object().unwrap().len(), 2);

    let read = result(&json!({"operation": "toolbox", "saved": saved}), no_client).unwrap();
    assert_eq!(read, written);

    // A name a saved file cannot hold is admitted, and refused only when saved.
    let unsavable = json!({"icd:code": {"function": "decide", "question": "Coded?"}});
    let admitted = result(
        &json!({"operation": "toolbox", "questions": unsavable, "save": false}),
        no_client,
    )
    .unwrap();
    assert!(admitted.get("saved").is_none(), "{admitted}");
    assert_eq!(admitted["questions"]["icd:code"]["question"], "Coded?");
    let error = refused(
        &json!({"operation": "toolbox", "questions": unsavable}),
        false,
    );
    assert_eq!(error.code(), Code::UsageName);
}

#[test]
fn a_toolbox_is_refused_with_the_library_error_for_its_saved_form() {
    let saved =
        r#"{"entries": {"ready": {"question": {"function": "annotate", "questions": {}}}}}"#;
    let expected = thinkthen::questions::Toolbox::from_json(saved).unwrap_err();
    let error = refused(&json!({"operation": "toolbox", "saved": saved}), false);
    assert_eq!(
        (error.code(), error.message()),
        (expected.code(), expected.message())
    );
    for (request, by_schema) in [
        (json!({"operation": "toolbox", "saved": "not json"}), false),
        (json!({"operation": "toolbox", "questions": {}}), true),
        (json!({"operation": "toolbox"}), true),
        (
            json!({"operation": "toolbox", "saved": "{}", "questions": {}}),
            true,
        ),
    ] {
        assert_eq!(
            refused(&request, by_schema).code(),
            Code::UsageQuestion,
            "{request}"
        );
    }
}

#[test]
fn question_admits_one_question_as_the_library_writes_it() {
    let tag = json!({"function": "tag", "question": "Topics?",
        "labels": ["a", {"name": "b", "description": "the second"}], "threshold": 0.7});
    let admitted = result(
        &json!({"operation": "question", "question": tag}),
        no_client,
    )
    .unwrap();
    let written = thinkthen::Question::from_json(&tag.to_string()).unwrap();
    assert_eq!(admitted, serde_json::to_value(&written).unwrap());
    assert_eq!(admitted["function"], "tag");

    let wrong = r#"{"function": "choose", "question": "Which?", "choices": ["a"],
        "descriptions": {"b": "not a choice"}}"#;
    let expected = thinkthen::Question::from_json(wrong).unwrap_err();
    let error = refused(
        &json!({"operation": "question", "question": serde_json::from_str::<Value>(wrong).unwrap()}),
        true,
    );
    assert_eq!(
        (error.code(), error.message()),
        (expected.code(), expected.message())
    );

    // An annotation is checked against the columns a table of its results holds.
    let annotate = json!({"function": "annotate", "questions": {
        "topic": {"function": "find", "question": "Topic?"},
        "status": {"function": "decide", "question": "Done?"}}});
    let table = |columns: Value| {
        json!({"operation": "question", "question": annotate, "columns": columns,
            "suffixes": ["_score"]})
    };
    let fits = result(&table(json!(["text"])), no_client).unwrap();
    assert_eq!(fits["function"], "annotate");
    for clash in ["status", "topic_score"] {
        assert_eq!(
            refused(&table(json!([clash])), false).code(),
            Code::UsageColumn,
            "{clash}"
        );
    }
}

fn stub() -> Result<thinkthen::Engine, thinkthen::Error> {
    Settings::default()
        .with_backend(BackendName::Stub)
        .engine(|_| None)
}

/// An experiment folder whose forty parcels, main question and label file
/// all come from the general call: `labels` keys the answers this test
/// knows, so no identity is written by hand.
struct Experiment {
    directory: tempfile::TempDir,
}

impl Experiment {
    const MAIN: &str = "Is the parcel ready to ship?";

    /// Write the records and the experiment file, and the label lines
    /// `labels` gives for the plain main question.
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let experiment = Self { directory };
        let records = experiment
            .ids()
            .iter()
            .enumerate()
            .map(|(place, id)| {
                let status = if place % 2 == 0 { "cleared" } else { "waiting" };
                format!(
                    "{}\n",
                    json!({"id": id, "text": format!("Parcel {id}: {status}")})
                )
            })
            .collect::<String>();
        std::fs::write(experiment.path("records.jsonl"), records).unwrap();
        let answers = experiment
            .ids()
            .iter()
            .enumerate()
            .map(|(place, id)| json!({"id": id, "answer": place % 2 == 0}))
            .collect::<Vec<_>>();
        let lines = experiment.labels(&answers);
        assert_eq!(lines.len(), 40);
        experiment.write_labels(&lines);
        let spec = json!({
            "main": "ready",
            "questions": {
                "ready": {"function": "decide", "question": Self::MAIN},
                "checked": {"function": "decide", "question": "Was the final check completed?"},
            },
            "field": "/text",
            "records": "records.jsonl",
            "labels": "labels.jsonl",
            "split": {"held_out": experiment.ids()[32..].to_vec()},
            "eval": "audit",
        });
        std::fs::write(experiment.path("parcels.json"), spec.to_string()).unwrap();
        experiment
    }

    /// Record IDs named for this folder, so the state folder's record of a
    /// scored held-out part is new on every run of the test.
    fn ids(&self) -> Vec<String> {
        let folder = self.directory.path().file_name().unwrap().to_str().unwrap();
        (1..=40).map(|n| format!("{folder}-{n}")).collect()
    }

    fn path(&self, name: &str) -> std::path::PathBuf {
        self.directory.path().join(name)
    }

    /// The label lines `labels` gives for the plain main question.
    fn labels(&self, answers: &[Value]) -> Vec<Value> {
        let question = json!({"function": "decide", "question": Self::MAIN});
        let request = json!({"operation": "labels", "question": question, "answers": answers});
        let given = result(&request, no_client).unwrap();
        given["labels"].as_array().unwrap().clone()
    }

    fn write_labels(&self, lines: &[Value]) {
        let text = lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>();
        std::fs::write(self.path("labels.jsonl"), text).unwrap();
    }

    fn step(&self, action: &str) -> Result<Value, thinkthen::Error> {
        let request = json!({"operation": "experiment", "action": action,
            "spec": self.path("parcels.json")});
        result(&request, stub)
    }
}

/// A program runs a whole experiment through the general call: `labels`
/// gives the label lines for its answers, and the experiment runs, freezes
/// once, and refuses a second freeze.
#[test]
fn labels_from_the_general_call_run_and_freeze_an_experiment() {
    let experiment = Experiment::new();
    let lines = experiment.labels(&[json!({"id": 7, "answer": true})]);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["case_id"], 7);
    assert_eq!(lines[0]["gold"], true);

    let run = experiment.step("run").unwrap();
    assert_eq!(run["stage"], "run");
    assert_eq!(run["parts"]["held_out"], 8);
    assert_eq!(run["fit"]["scored_part"], "check");
    let freeze = experiment.step("freeze").unwrap();
    assert_eq!(freeze["stage"], "freeze");
    assert_eq!(freeze["fit"]["scored_part"], "held_out");
    assert_eq!(freeze["fit"]["scored_cases"], 8);
    let again = experiment.step("freeze").unwrap_err();
    assert_eq!(again.code(), Code::UsageHeldOutSpent, "{again}");

    // An answer the question cannot give is refused, and so is a request
    // whose answers are not each an ID and an answer.
    let question = json!({"function": "decide", "question": Experiment::MAIN});
    let maybe = json!({"operation": "labels", "question": question,
        "answers": [{"id": 1, "answer": "maybe"}]});
    assert_eq!(refused(&maybe, false).code(), Code::UsageQuestion);
    let unnamed = json!({"operation": "labels", "question": question,
        "answers": [{"answer": true}]});
    refused(&unnamed, true);
    // Describe states the answer limit the call enforces.
    let over = (0..=100_000)
        .map(|id| json!({"id": id, "answer": true}))
        .collect::<Vec<_>>();
    let over = json!({"operation": "labels", "question": question, "answers": over});
    assert_eq!(refused(&over, true).code(), Code::UsageQuestion);
}

/// A label keyed for another question is refused before the held-out part
/// is claimed, and the refusal names the identity the experiment expected.
#[test]
fn a_label_for_another_question_is_refused_with_the_expected_identity() {
    let experiment = Experiment::new();
    let expected = experiment.labels(&[json!({"id": 1, "answer": true})])[0]["question_identity"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut lines = std::fs::read_to_string(experiment.path("labels.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    lines[35]["question_identity"] = json!("another-question");
    experiment.write_labels(&lines);
    for action in ["run", "freeze"] {
        let refused = experiment.step(action).unwrap_err();
        assert_eq!(refused.code(), Code::UsageExperiment, "{refused}");
        assert!(refused.message().contains("labels.jsonl"), "{refused}");
        assert!(
            refused
                .message()
                .contains(&format!("expected question_identity {expected}")),
            "{refused}"
        );
    }
    lines[35]["question_identity"] = json!(expected);
    experiment.write_labels(&lines);
    assert_eq!(
        experiment.step("freeze").unwrap()["fit"]["scored_part"],
        "held_out"
    );
}

#[test]
fn the_command_runs_usage_and_toolbox_round_trips() {
    use std::io::Write;
    let call = |request: &Value, config: Option<&std::path::Path>| {
        let mut command = support::command();
        command
            .args(["call", "--backend", "systemone"])
            .env("THINKTHEN_API_KEY", KEY)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if let Some(config) = config {
            command.env("XDG_CONFIG_HOME", config);
        }
        let mut child = command.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(request.to_string().as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{request}: {output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert_eq!(stdout.lines().count(), 1, "{stdout}");
        serde_json::from_str::<Value>(&stdout).unwrap()
    };

    let usage = json!({"operation": "usage"});
    let totals = call(&usage, None);
    assert_eq!(totals["attempts"], 0, "{totals}");
    assert!(totals.get("cost").is_none(), "{totals}");
    let priced = tempfile::tempdir().unwrap();
    std::fs::create_dir(priced.path().join("thinkthen")).unwrap();
    std::fs::write(
        priced.path().join("thinkthen/config.json"),
        json!({"backends": {"systemone": {"price_per_input_token": 0.5}}}).to_string(),
    )
    .unwrap();
    assert_eq!(call(&usage, Some(priced.path()))["cost"], 0.0);

    let written = call(
        &json!({"operation": "toolbox",
            "questions": {"ready": {"function": "decide", "question": "Ready?"}}}),
        None,
    );
    let read = call(
        &json!({"operation": "toolbox", "saved": written["saved"]}),
        None,
    );
    assert_eq!(read, written);
    assert_eq!(read["questions"]["ready"]["question"], "Ready?");
}

/// Names the client and candidate pair a child run of the routed-cost test
/// opens. The child's configuration points its backends at the parent's
/// loopback servers; it routes one record through the two candidates, then
/// writes the client's usage beside its configuration.
const ROUTED_CLIENT: &str = "THINKTHEN_TEST_ROUTED_CLIENT";
const ROUTED_CANDIDATES: &str = "THINKTHEN_TEST_ROUTED_CANDIDATES";

#[test]
fn usage_prices_routed_calls_at_the_prices_the_client_shares() {
    if let Ok(name) = std::env::var(ROUTED_CLIENT) {
        let pair = std::env::var(ROUTED_CANDIDATES).unwrap();
        let (first, second) = pair.split_once(',').unwrap();
        let client = Settings::default()
            .with_backend_name(&name)
            .unwrap()
            .engine(|variable| std::env::var(variable).ok())
            .unwrap();
        // Every probability is in the band, so the record goes to both.
        let rule = json!({"version": 1, "policy": "cascade", "low": 0.0, "high": 1.0,
            "question": {"function": "decide", "question": "Urgent?"},
            "candidates": [{"backend": first, "model": format!("{first}-1")},
                {"backend": second, "model": format!("{second}-1")}]});
        let route = json!({"operation": "route", "rule": rule, "records": ["Ship today."]});
        let mut call = thinkthen::call(
            &route.to_string(),
            || Ok(client.clone()),
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap();
        while let Step::Result(row) = call.next_step().unwrap() {
            assert_eq!(row["status"], "answered", "{row}");
        }
        let totals = result(&json!({"operation": "usage"}), || Ok(client.clone())).unwrap();
        let folder = std::env::var("XDG_CONFIG_HOME").unwrap();
        std::fs::write(
            std::path::Path::new(&folder).join("totals.json"),
            totals.to_string(),
        )
        .unwrap();
        return;
    }
    let plain_reply = Loopback::answering(|_| json!({"type": "noul", "noul": 0.5})).unwrap();
    let metered_reply = Loopback::start(|request| {
        let body = request.json().unwrap();
        let answers = body["questions"]
            .as_object()
            .unwrap()
            .keys()
            .map(|key| (key.clone(), json!({"type": "noul", "noul": 0.5})))
            .collect::<serde_json::Map<_, _>>();
        Reply::json(
            200,
            &json!({
                "model": body["model"],
                "answers": answers,
                "usage": {"input_tokens": 100, "output_tokens": 50},
            }),
        )
    })
    .unwrap();
    let route = |server: &Loopback, model: &str, prices: Value| {
        let mut route = json!({"format": "systemone", "address": server.base(),
            "model": model, "key_variable": "ROUTED_KEY"});
        for (key, value) in prices.as_object().unwrap() {
            route[key] = value.clone();
        }
        route
    };
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join("thinkthen")).unwrap();
    let backends = json!({"backends": {
        "cheap": route(&plain_reply, "cheap-1", json!({"price_per_call": 0.25})),
        "same": route(&plain_reply, "same-1", json!({"price_per_call": 0.25})),
        "strong": route(&plain_reply, "strong-1", json!({"price_per_call": 1.0})),
        "tokened": route(&metered_reply, "tokened-1", json!({"price_per_input_token": 0.001, "price_per_output_token": 0.002})),
        "missing": route(&plain_reply, "missing-1", json!({"price_per_token": 0.001})),
        "plain": route(&plain_reply, "plain-1", json!({})),
        "plain-two": route(&plain_reply, "plain-two-1", json!({})),
        "huge": route(&plain_reply, "huge-1", json!({"price_per_call": 1.0e15})),
        "bigger": route(&plain_reply, "bigger-1", json!({"price_per_call": 2.0e15})),
        "overflow-a": route(&plain_reply, "overflow-a-1", json!({"price_per_call": 1.0e308})),
        "overflow-b": route(&plain_reply, "overflow-b-1", json!({"price_per_call": 1.0e308})),
    }});
    std::fs::write(
        home.path().join("thinkthen/config.json"),
        backends.to_string(),
    )
    .unwrap();
    let usage = |client: &str, first: &str, second: &str| {
        let output = support::isolated(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "local_operations::usage_prices_routed_calls_at_the_prices_the_client_shares",
            ])
            .env(ROUTED_CLIENT, client)
            .env(ROUTED_CANDIDATES, format!("{first},{second}"))
            .env("XDG_CONFIG_HOME", home.path())
            .env("ROUTED_KEY", KEY)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let totals = std::fs::read_to_string(home.path().join("totals.json")).unwrap();
        serde_json::from_str::<Value>(&totals).unwrap()
    };

    // One price on every backend the client sent to: the sum over both.
    let same = usage("cheap", "cheap", "same");
    assert_eq!(same["attempts"], 2, "{same}");
    assert_eq!(same["cost"], 0.5, "{same}");
    assert!(same.get("cost_unknown").is_none(), "{same}");

    // Different per-call prices: each attempt is priced at the backend that served it.
    let mixed = usage("cheap", "cheap", "strong");
    assert_eq!(mixed["attempts"], 2, "{mixed}");
    assert_eq!(mixed["cost"], 1.25, "{mixed}");
    assert!(mixed.get("cost_unknown").is_none(), "{mixed}");

    // An unpriced client that served no call does not make routed priced calls unknown.
    let unpriced_client = usage("plain", "cheap", "strong");
    assert_eq!(unpriced_client["attempts"], 2, "{unpriced_client}");
    assert_eq!(unpriced_client["cost"], 1.25, "{unpriced_client}");
    assert!(
        unpriced_client.get("cost_unknown").is_none(),
        "{unpriced_client}"
    );

    // Mixing a per-call backend (no token counts) with a per-token backend sums both.
    let call_and_token = usage("cheap", "cheap", "tokened");
    assert_eq!(call_and_token["attempts"], 2, "{call_and_token}");
    let total = call_and_token["cost"].as_f64().unwrap();
    assert!((total - 0.45).abs() < 1e-12, "{call_and_token}");
    assert!(
        call_and_token.get("cost_unknown").is_none(),
        "{call_and_token}"
    );

    // An attempt on a per-token backend with unknown tokens makes cost null and says so.
    let unknown_tokens = usage("cheap", "cheap", "missing");
    assert_eq!(unknown_tokens["attempts"], 2, "{unknown_tokens}");
    assert_eq!(unknown_tokens["cost"], Value::Null, "{unknown_tokens}");
    assert_eq!(
        unknown_tokens["cost_unknown"],
        json!(["unknown_tokens"]),
        "{unknown_tokens}"
    );

    // An attempt served by an unpriced backend makes cost null and says so.
    let unknown_price = usage("cheap", "cheap", "plain");
    assert_eq!(unknown_price["attempts"], 2, "{unknown_price}");
    assert_eq!(unknown_price["cost"], Value::Null, "{unknown_price}");
    assert_eq!(
        unknown_price["cost_unknown"],
        json!(["unknown_price"]),
        "{unknown_price}"
    );

    // Both causes on one client are reported together.
    let unknown_both = usage("missing", "missing", "plain");
    assert_eq!(unknown_both["attempts"], 2, "{unknown_both}");
    assert_eq!(unknown_both["cost"], Value::Null, "{unknown_both}");
    assert_eq!(
        unknown_both["cost_unknown"],
        json!(["unknown_price", "unknown_tokens"]),
        "{unknown_both}"
    );

    // When no backend has a price, cost and cost_unknown stay absent.
    let no_prices = usage("plain", "plain", "plain-two");
    assert_eq!(no_prices["attempts"], 2, "{no_prices}");
    assert!(no_prices.get("cost").is_none(), "{no_prices}");
    assert!(no_prices.get("cost_unknown").is_none(), "{no_prices}");

    // Very large totals sum accurately and overflow becomes an explicit unknown reason.
    let large = usage("bigger", "bigger", "huge");
    assert_eq!(large["attempts"], 2, "{large}");
    assert_eq!(large["cost"], 3.0e15, "{large}");
    assert!(large.get("cost_unknown").is_none(), "{large}");

    let overflow = usage("overflow-a", "overflow-a", "overflow-b");
    assert_eq!(overflow["attempts"], 2, "{overflow}");
    assert_eq!(overflow["cost"], Value::Null, "{overflow}");
    assert_eq!(overflow["cost_unknown"], json!(["overflow"]), "{overflow}");

    assert_eq!(plain_reply.count() + metered_reply.count(), 20);
}

/// How long `work` takes on a thread of its own, failing at five seconds so
/// a wait that never returns fails the test instead of hanging it.
#[cfg(feature = "layer")]
fn timed<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> (std::time::Duration, T) {
    let (sent, received) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let begun = std::time::Instant::now();
        let value = work();
        let _ = sent.send((begun.elapsed(), value));
    });
    received
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the work took more than five seconds")
}

/// A settled `usage` waits for the client's open calls without holding a
/// timed wait past its limit; closing or cancelling it ends that wait.
#[cfg(feature = "layer")]
#[test]
#[expect(clippy::print_stderr, reason = "the test reports the wait it measures")]
fn a_settled_usage_waits_for_open_calls_in_timed_steps() {
    let limit = std::time::Duration::from_millis(50);
    let engine = Settings::default()
        .with_backend(BackendName::Stub)
        .engine(|_| None)
        .unwrap();
    // An ask call waiting for records stays open until it is ended.
    let hold = || {
        let ask =
            r#"{"operation": "ask", "question": {"function": "decide", "question": "Ready?"}}"#;
        let client = engine.clone();
        thinkthen::call(ask, || Ok(client), Language::Rust, OffsetUnit::Utf8).unwrap()
    };
    let settled = move |client: thinkthen::Engine| {
        let request = r#"{"operation": "usage", "settled": true}"#;
        thinkthen::call(request, || Ok(client), Language::Rust, OffsetUnit::Utf8).unwrap()
    };
    let mut held = hold();
    let client = engine.clone();
    let (took, (mut call, waited)) = timed(move || {
        let mut call = settled(client);
        let waited = call.next_step_within(limit).unwrap();
        (call, waited.is_none())
    });
    eprintln!("open and a 50 ms wait during a settled usage: {took:?}");
    assert!(waited, "nothing is due while a call is open");
    assert!(took < limit * 10, "{took:?}");
    held.end_input();
    while !matches!(held.next_step().unwrap(), Step::Finished) {}
    let Step::Result(totals) = call.next_step().unwrap() else {
        panic!("a settled usage gives its totals once the calls end");
    };
    assert_eq!(totals["active_calls"], 0, "{totals}");
    support::assert_described("usage", &totals);
    assert!(matches!(call.next_step(), Ok(Step::Finished)));
    // Cancelled, or closed, while a call is still open: the wait ends.
    let _held = hold();
    for cancel in [true, false] {
        let mut call = settled(engine.clone());
        assert!(call.next_step_within(limit).unwrap().is_none());
        if cancel {
            call.cancel();
            let refused = call.next_step().unwrap_err();
            assert_eq!(refused.code(), Code::LocalCancelled, "{refused}");
        }
        let (took, ()) = timed(move || drop(call));
        assert!(took < limit * 10, "cancelled {cancel}: {took:?}");
    }
}
