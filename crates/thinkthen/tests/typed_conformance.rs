#![cfg(test)]
//! Every canonical function obeys one shared semantic corpus through both wires.
#[path = "../../loopback/src/lib.rs"]
pub mod loopback;

mod shared_cases;
#[cfg(feature = "command")]
mod support;

use loopback::{KEY, Loopback};
use serde_json::{Value, json};
use shared_cases::{Outcome, compare, compare_operation, listed, operation_cases, runs};
use std::collections::{BTreeMap, BTreeSet};
use thinkthen::{
    FunctionName, Key, Language, OffsetUnit, Record, Request, Settings, Step, results::AnyRow,
};

/// What the server saw: how many requests, and each one's path.
fn sent(server: &Loopback) -> (usize, Vec<String>) {
    let paths = server
        .requests()
        .into_iter()
        .map(|sent| sent.path)
        .collect();
    (server.count(), paths)
}

fn outcome(results: Vec<Value>, error: Option<thinkthen::Error>) -> Outcome {
    let error = error.map(|error| {
        (
            error.code().as_str().to_owned(),
            Some(error.class().as_str().to_owned()),
            Some(error.http_status()),
        )
    });
    (results, error)
}
#[test]
fn all_functions_share_typed_rows_from_both_backend_wires() {
    let request_schema = serde_json::to_value(schemars::schema_for!(Request)).unwrap();
    let requests = jsonschema::validator_for(&request_schema).unwrap();
    let mut covered = BTreeSet::new();
    let mut failures = Vec::new();
    let mut identities = std::collections::BTreeMap::new();
    for run in runs() {
        let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let server = Loopback::case(&run.case).unwrap();
            let mut results = Vec::new();
            let error = (|| -> Result<(), thinkthen::Error> {
                let request = Request::from_json(&run.case["request"].to_string())?;
                requests.validate(&run.case["request"]).unwrap();
                covered.insert(serde_json::to_string(&request.question().function()).unwrap());
                // The general call is the one way every layer reaches the core.
                let client = || {
                    let engine = Settings::from_json(&run.client.to_string())?
                        .url(server.base())
                        .api_key(Key::new(KEY).unwrap())
                        .engine(|_| panic!("explicit settings must not read environment"))?;
                    if run.case["cancelled"] != true {
                        return Ok(engine);
                    }
                    let cancel = thinkthen::Cancel::default();
                    cancel.cancel();
                    Ok(engine.cancel(cancel))
                };
                let mut call = thinkthen::call(
                    &run.request(),
                    client,
                    Language::Rust,
                    OffsetUnit::CodePoints,
                )?;
                call.end_input();
                while let Step::Result(result) = call.next_step()? {
                    results.push(result);
                }
                Ok(())
            })()
            .err();
            let identity = identities.entry(run.case["name"].to_string()).or_default();
            compare(&run, sent(&server), outcome(results, error), identity);
        }));
        if checked.is_err() {
            failures.push(run.label.clone());
        }
    }
    assert_eq!(
        covered,
        FunctionName::ALL
            .iter()
            .map(|name| serde_json::to_string(name).unwrap())
            .collect()
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// What a caller that holds a copy of each record it sends saw of one source case.
#[derive(Default)]
struct Held {
    kept: u64,
    failed: Vec<u64>,
    /// The most records held as the source gave each one and at each kept row,
    /// the failed ones kept for the error included.
    peak: usize,
    error: Option<String>,
}

/// Run a source case as a language layer does: send each record as the call asks
/// for it, ask for the kept and failed rows, and hold a copy of each record until
/// its row comes. A caller that `frees` drops, after every read, each record at
/// or below the call's settled count.
fn source_case(run: &shared_cases::Run, frees: bool) -> Held {
    let (case, server) = (&run.case, Loopback::case(&run.case).unwrap());
    let client = || {
        Settings::from_json(&run.client.to_string())?
            .url(server.base())
            .api_key(Key::new(KEY).unwrap())
            .engine(|_| panic!("explicit settings must not read environment"))
    };
    let mut request = case["request"].clone();
    request["operation"] = "ask".into();
    request["kept_and_failed"] = true.into();
    let mut call = thinkthen::call(
        &request.to_string(),
        client,
        Language::Rust,
        OffsetUnit::CodePoints,
    )
    .unwrap();
    let source = &case["source"];
    let text = |n: u64| {
        let empty = (source["empty_every"].as_u64())
            .is_some_and(|every| n % every == source["empty_from"].as_u64().unwrap());
        let shape = source[if n % 2 == 1 { "odd" } else { "even" }].as_str();
        if empty {
            String::new()
        } else {
            shape.unwrap().replace("{n}", &n.to_string())
        }
    };
    let (mut sent, mut held, mut seen) = (0, BTreeMap::new(), Held::default());
    loop {
        let step = call.next_step();
        // The whole rule a layer copies: take a result's record by its position,
        // then drop every held record at or below the settled count.
        if let Ok(Step::Result(row)) = &step {
            let position = row["position"].as_u64().unwrap();
            let record = held.remove(&position).unwrap();
            if row["status"] == "failed" {
                assert_eq!(record, case["expected"]["failed_item"], "{}", run.label);
                seen.failed.push(position);
            } else {
                assert_eq!(row["kept"], true, "{}: {row}", run.label);
                seen.kept += 1;
            }
        }
        if frees {
            held = held.split_off(&(call.settled() + 1));
        }
        match step {
            Ok(Step::NeedsInput) if sent < source["count"].as_u64().unwrap() => {
                sent += 1;
                held.insert(sent, text(sent));
                call.send(Record::text(text(sent))).unwrap();
            }
            Ok(Step::NeedsInput) => call.end_input(),
            Ok(Step::Result(_)) => {}
            Ok(Step::Finished) => return seen,
            Err(error) => {
                seen.error = Some(error.code().as_str().to_owned());
                return seen;
            }
            Ok(_) => unreachable!(),
        }
        seen.peak = seen.peak.max(held.len() + seen.failed.len());
    }
}

/// A filter over a source says how many records are settled, so a caller that
/// frees up to that count after every read holds no more than the case's bound
/// as the source gives each record, even when the filter keeps nothing; one
/// that never frees the declined records breaks the bound.
#[test]
fn a_caller_that_frees_the_settled_records_stays_within_a_source_cases_bound() {
    let runs = listed(&["source_cases"]);
    assert_eq!(runs.len(), 4);
    for run in runs {
        let expected = &run.case["expected"];
        let bound = expected["max_held"].as_u64().unwrap() as usize;
        let seen = source_case(&run, true);
        assert_eq!(
            seen.error.as_deref(),
            expected["error"].as_str(),
            "{}",
            run.label
        );
        assert_eq!(json!(seen.kept), expected["kept"], "{}", run.label);
        assert_eq!(json!(seen.failed), expected["failed"], "{}", run.label);
        assert!(seen.peak <= bound, "{}: {}", run.label, seen.peak);
        let careless = source_case(&run, false);
        assert!(careless.peak > bound, "{}: {}", run.label, careless.peak);
    }
}

/// Rank gives its rows best first, not in input order, so no record is settled
/// while rows remain: the count stays 0 and a caller frees nothing early.
#[test]
fn a_rank_whose_best_record_is_not_the_first_settles_none_while_rows_remain() {
    let run = (runs().into_iter())
        .find(|run| run.case["name"] == "rank-top-failures")
        .unwrap();
    let server = Loopback::case(&run.case).unwrap();
    let client = || {
        Settings::from_json(&run.client.to_string())?
            .url(server.base())
            .api_key(Key::new(KEY).unwrap())
            .engine(|_| panic!("explicit settings must not read environment"))
    };
    let mut call = thinkthen::call(
        &run.request(),
        client,
        Language::Rust,
        OffsetUnit::CodePoints,
    )
    .unwrap();
    call.end_input();
    let mut positions = Vec::new();
    while let Step::Result(row) = call.next_step().unwrap() {
        positions.push(row["position"].as_u64().unwrap());
        assert_eq!(call.settled(), 0, "{positions:?}");
    }
    assert!(positions.len() > 2 && positions[0] != 1, "{positions:?}");
}

/// The same cases through `thinkthen call`, which reads the request on standard
/// input and its settings from options, the environment and the configuration file.
#[cfg(feature = "command")]
#[test]
fn the_call_command_gives_the_shared_rows() {
    use std::io::Write;
    let mut failures = Vec::new();
    let mut identities = std::collections::BTreeMap::new();
    let mut ran = 0;
    for run in runs() {
        if let Some(reason) = run.case["not_applicable"]["bash"].as_str() {
            writeln!(std::io::stdout(), "skipped {}: {reason}", run.label).unwrap();
            continue;
        }
        ran += 1;
        let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let server = Loopback::case(&run.case).unwrap();
            let home = tempfile::tempdir().unwrap();
            let folder = home.path().join("thinkthen");
            std::fs::create_dir(&folder).unwrap();
            std::fs::write(
                folder.join("config.json"),
                json!({"retry": run.client["retry"]}).to_string(),
            )
            .unwrap();
            let mut child = support::command()
                .args(["call", "--url", server.base()])
                .args(["--backend", run.client["backend"].as_str().unwrap()])
                .args(["--model", run.client["model"].as_str().unwrap()])
                .args(["--batch", &run.client["batch"].to_string()])
                .env("XDG_CONFIG_HOME", home.path())
                .env("THINKTHEN_API_KEY", KEY)
                .env("OPENAI_API_KEY", KEY)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let mut input = child.stdin.take().unwrap();
            input.write_all(run.request().as_bytes()).unwrap();
            drop(input);
            let output = child.wait_with_output().unwrap();
            // A call error is reported on standard error; failed records are rows.
            let reported = support::reported(&output);
            let rows = String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            let actual = (
                rows,
                Some((reported, None, None)).filter(|e| !e.0.is_empty()),
            );
            let identity = identities.entry(run.case["name"].to_string()).or_default();
            compare(&run, sent(&server), actual, identity);
        }));
        if checked.is_err() {
            failures.push(run.label.clone());
        }
    }
    // Ten cases cancel before the call, which no process can express.
    assert_eq!(ran, 2 * 64);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The cases of the operations other than `ask`, through `thinkthen::call` on a stub client.
#[test]
fn each_operation_case_gives_its_results_through_the_general_call() {
    let mut failures = Vec::new();
    for case in operation_cases() {
        let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let stub = || {
                Settings::default()
                    .with_backend(thinkthen::BackendName::Stub)
                    .engine(|_| None)
            };
            let mut results = Vec::new();
            let error = (|| -> Result<(), thinkthen::Error> {
                let mut call = thinkthen::call(
                    &case["request"].to_string(),
                    stub,
                    Language::Rust,
                    OffsetUnit::Utf8,
                )?;
                while let Step::Result(result) = call.next_step()? {
                    results.push(result);
                }
                Ok(())
            })()
            .err()
            .map(|error| error.code().as_str().to_owned());
            compare_operation(&case, &results, error);
        }));
        if checked.is_err() {
            failures.push(case["name"].to_string());
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The same operation cases through `thinkthen call` on the stub backend.
#[cfg(feature = "command")]
#[test]
fn the_call_command_gives_each_operation_case() {
    use std::io::Write;
    let mut failures = Vec::new();
    for case in operation_cases() {
        let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let home = tempfile::tempdir().unwrap();
            let mut child = support::command()
                .args(["call", "--backend", "stub"])
                .env("XDG_CONFIG_HOME", home.path())
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let request = case["request"].to_string();
            let mut input = child.stdin.take().unwrap();
            input.write_all(request.as_bytes()).unwrap();
            drop(input);
            let output = child.wait_with_output().unwrap();
            let reported = support::reported(&output);
            let results: Vec<Value> = String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            compare_operation(&case, &results, Some(reported).filter(|e| !e.is_empty()));
        }));
        if checked.is_err() {
            failures.push(case["name"].to_string());
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn row_admission_and_schema_reject_fields_that_disagree_with_their_tags() {
    let schema = serde_json::to_value(schemars::schema_for!(AnyRow)).unwrap();
    let rows = jsonschema::validator_for(&schema).unwrap();
    let source = json!({"backend":"stub","model":"stub","question_identity":"fixture"});
    let valid = [
        json!({"function":"decide","position":1,"source":source,"status":"answered","answer":true,"probability":0.8123456789012345}),
        json!({"function":"find","position":1,"source":source,"status":"answered","answer":null,"probability":0.9}),
        json!({"function":"decide","position":1,"source":source,"status":"unsure","probability":0.6}),
        json!({"function":"decide","position":1,"source":source,"status":"failed","error":{"code":"record.missing","message":"missing"}}),
    ];
    for value in &valid {
        assert!(rows.is_valid(value), "{value}");
        assert!(serde_json::from_value::<AnyRow>(value.clone()).is_ok());
    }
    let mut invalid = Vec::new();
    let mut value = valid[0].clone();
    value["answer"] = json!("true");
    invalid.push(value);
    let mut value = valid[0].clone();
    value["position"] = json!(0);
    invalid.push(value);
    let mut value = valid[0].clone();
    value["raw_backend"] = json!({});
    invalid.push(value);
    let mut value = valid[2].clone();
    value["answer"] = json!(null);
    invalid.push(value);
    let mut value = valid[3].clone();
    value["probability"] = json!(0.5);
    invalid.push(value);
    let mut value = valid[3].clone();
    value["error"]["code"] = json!("backend.unknown");
    invalid.push(value);
    let mut value = valid[3].clone();
    value["error"]["code"] = json!("usage.threshold");
    invalid.push(value);
    let mut value = valid[0].clone();
    value["probability"] = json!(null);
    invalid.push(value);
    let mut value = valid[0].clone();
    value.as_object_mut().unwrap().remove("probability");
    invalid.push(value);
    for field in ["id", "source.name"] {
        let mut value = valid[0].clone();
        if field == "id" {
            value["id"] = Value::Null;
        } else {
            value["source"]["name"] = Value::Null;
        }
        invalid.push(value);
    }
    let mut value = valid[3].clone();
    value["error"]["http_status"] = Value::Null;
    invalid.push(value);
    for function in [
        "filter",
        "tag",
        "score",
        "rank",
        "recognize",
        "relate",
        "annotate",
    ] {
        let mut value = valid[2].clone();
        value["function"] = function.into();
        invalid.push(value);
    }
    let mut value = valid[0].clone();
    value["function"] = "score".into();
    value["answer"] = json!(0.8);
    invalid.push(value);
    let mut value = valid[0].clone();
    value["item"] = json!({"mutable":"caller-owned"});
    assert!(rows.is_valid(&value));
    let restored: AnyRow = serde_json::from_value(value).unwrap();
    assert!(
        serde_json::to_value(restored)
            .unwrap()
            .get("item")
            .is_none()
    );
    let entry = json!({"function":"score","status":"unsure","probability":0.5});
    let form = json!({"function":"annotate","position":1,"source":source,"status":"answered","answer":{"urgency":entry}});
    invalid.push(form);
    for value in invalid {
        assert!(!rows.is_valid(&value), "schema admitted {value}");
        assert!(
            serde_json::from_value::<AnyRow>(value.clone()).is_err(),
            "serde admitted {value}"
        );
    }
}
