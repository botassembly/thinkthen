#![cfg(test)]
//! Outside-in proofs for pre-allocation --max-asks-per-record and governed default caps.
use crate::loopback::{KEY, Loopback, Reply, Request};
use serde_json::{Value, json};
use thinkthen::{Allowed, Code, Engine, Key, Language, OffsetUnit, Settings, Step};

fn loopback_engine(base: &str) -> Engine {
    Settings::default()
        .url(base)
        .api_key(Key::new(KEY).unwrap())
        .engine(|_| None)
        .unwrap()
}

fn answer_choice_or_noul(request: &Request) -> Reply {
    let questions = request.json().unwrap()["questions"]
        .as_object()
        .unwrap()
        .clone();
    let answers: serde_json::Map<String, Value> = questions
        .into_iter()
        .map(|(id, q)| {
            let answer = if let Some(criteria) = q.get("criteria").and_then(Value::as_object) {
                let mut probs = serde_json::Map::new();
                if criteria.contains_key("OUT") {
                    for label in criteria.keys() {
                        probs.insert(
                            label.clone(),
                            json!(if label == "OUT" { 0.9 } else { 0.025 }),
                        );
                    }
                } else {
                    let winner = criteria
                        .keys()
                        .find(|label| label.as_str() != "none")
                        .cloned();
                    for label in criteria.keys() {
                        let p = if winner.as_deref() == Some(label.as_str()) {
                            0.9
                        } else {
                            0.1 / (criteria.len() - 1).max(1) as f64
                        };
                        probs.insert(label.clone(), json!(p));
                    }
                }
                json!({"type": "choice", "probabilities": probs})
            } else {
                json!({"type": "noul", "noul": 0.9})
            };
            (id, answer)
        })
        .collect();
    Reply::json(200, &json!({"answers": answers}))
}

fn call_with_allowed(
    allowed: &Allowed,
    engine: &Engine,
    request: &Value,
) -> Result<Vec<Value>, thinkthen::Error> {
    let client = engine.clone();
    let mut call = allowed.call(
        &request.to_string(),
        move || Ok(client),
        Language::Rust,
        OffsetUnit::Utf8,
    )?;
    call.end_input();
    let mut out = Vec::new();
    loop {
        match call.next_step()? {
            Step::Result(row) => out.push(row),
            Step::NeedsInput => call.end_input(),
            Step::Finished => return Ok(out),
            _ => unreachable!("unexpected step variant"),
        }
    }
}

#[test]
fn direct_calls_stay_uncapped_by_default_while_explicit_cap_refuses_pre_send() {
    let server = Loopback::start(answer_choice_or_noul).unwrap();
    let engine = loopback_engine(server.base());

    // 1. Direct tag with 40 labels passes uncapped by default.
    let labels: Vec<String> = (1..=40).map(|i| format!("label_{i}")).collect();
    let rows = call_with_allowed(
        &Allowed::default(),
        &engine,
        &json!({
            "operation": "ask",
            "question": {
                "function": "tag",
                "question": "Which labels apply?",
                "labels": labels
            },
            "records": ["sample record"]
        }),
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "answered");
    assert!(server.count() > 0);

    // 2. Direct recognize on a 400-word note passes uncapped by default.
    let note_400 = (1..=400)
        .map(|i| format!("word{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let before = server.count();
    let rows = call_with_allowed(
        &Allowed::default(),
        &engine,
        &json!({
            "operation": "ask",
            "question": {
                "function": "recognize",
                "kinds": ["person"]
            },
            "records": [note_400]
        }),
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "answered");
    assert!(server.count() > before);

    // 3. Explicit max_asks_per_record=32 refuses 40-label tag pre-send with record.too-large and 0 requests.
    let before = server.count();
    let rows = call_with_allowed(
        &Allowed::default(),
        &engine,
        &json!({
            "operation": "ask",
            "max_asks_per_record": 32,
            "question": {
                "function": "tag",
                "question": "Which labels apply?",
                "labels": labels
            },
            "records": ["sample record"]
        }),
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[0]["error"]["code"], "record.too-large");
    assert_eq!(
        server.count(),
        before,
        "oversized tag must send zero requests"
    );

    // 4. Explicit max_asks_per_record=32 refuses 400-word recognize pre-send with 0 requests.
    let before = server.count();
    let rows = call_with_allowed(
        &Allowed::default(),
        &engine,
        &json!({
            "operation": "ask",
            "max_asks_per_record": 32,
            "question": {
                "function": "recognize",
                "kinds": ["person"]
            },
            "records": [note_400]
        }),
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[0]["error"]["code"], "record.too-large");
    assert_eq!(
        server.count(),
        before,
        "oversized recognize must send zero requests"
    );

    // 5. Two-stage find: 250 lines triggers Stage 1 (1 ask) + Stage 2 (1 ask) = 2 asks total.
    //    With max_asks_per_record=1, Stage 2 is refused with record.too-large!
    let doc_250 = (1..=250)
        .map(|i| format!("Line {i}: clinical observation text."))
        .collect::<Vec<_>>()
        .join("\n");
    let before = server.count();
    let rows = call_with_allowed(
        &Allowed::default(),
        &engine,
        &json!({
            "operation": "ask",
            "max_asks_per_record": 1,
            "question": {
                "function": "find",
                "question": "Which line mentions the observation?"
            },
            "records": [doc_250]
        }),
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[0]["error"]["code"], "record.too-large");
    assert_eq!(
        server.count() - before,
        1,
        "2-stage find must stop before Stage 2 when cumulative asks exceed max_asks_per_record"
    );
}

#[test]
fn governed_serving_mode_applies_default_caps_32_and_512() {
    let server = Loopback::start(answer_choice_or_noul).unwrap();
    let engine = loopback_engine(server.base());

    // 1. Serving mode caps tag at 32 by default -> 40 labels fails pre-send with 0 requests.
    let labels_40: Vec<String> = (1..=40).map(|i| format!("label_{i}")).collect();
    let rows = call_with_allowed(
        &Allowed::serving(),
        &engine,
        &json!({
            "operation": "ask",
            "question": {
                "function": "tag",
                "question": "Which labels?",
                "labels": labels_40
            },
            "records": ["sample"]
        }),
    )
    .unwrap();
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[0]["error"]["code"], "record.too-large");
    assert_eq!(server.count(), 0);

    // 2. Serving mode caps recognize at 512 by default:
    //    - 400 words passes (<= 512)
    //    - 600 words fails pre-send with record.too-large and 0 requests
    let note_600 = (1..=600)
        .map(|i| format!("tok{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let rows = call_with_allowed(
        &Allowed::serving(),
        &engine,
        &json!({
            "operation": "ask",
            "question": {
                "function": "recognize",
                "kinds": ["person"]
            },
            "records": [note_600]
        }),
    )
    .unwrap();
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[0]["error"]["code"], "record.too-large");
    assert_eq!(server.count(), 0);

    let note_400 = (1..=400)
        .map(|i| format!("tok{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let rows = call_with_allowed(
        &Allowed::serving(),
        &engine,
        &json!({
            "operation": "ask",
            "question": {
                "function": "recognize",
                "kinds": ["person"]
            },
            "records": [note_400]
        }),
    )
    .unwrap();
    assert_eq!(rows[0]["status"], "answered");
    assert!(server.count() > 0);

    // 3. Serving mode refuses raising max_asks_per_record above the governed default.
    let before = server.count();
    let err = call_with_allowed(
        &Allowed::serving(),
        &engine,
        &json!({
            "operation": "ask",
            "max_asks_per_record": 100,
            "question": {
                "function": "tag",
                "question": "Which labels?",
                "labels": ["a", "b"]
            },
            "records": ["sample"]
        }),
    )
    .unwrap_err();
    assert_eq!(err.code(), Code::UsageNotAllowed);
    assert_eq!(server.count(), before);

    // 4. Annotate with 40 decide members fails pre-send under governed 32-ask cap with 0 requests.
    let questions: serde_json::Map<String, Value> = (1..=40)
        .map(|i| {
            (
                format!("q{i}"),
                json!({"function": "decide", "question": format!("Question {i}?")}),
            )
        })
        .collect();
    let rows = call_with_allowed(
        &Allowed::serving(),
        &engine,
        &json!({
            "operation": "ask",
            "question": {
                "function": "annotate",
                "questions": questions
            },
            "records": ["sample"]
        }),
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[0]["error"]["code"], "record.too-large");
    assert_eq!(server.count(), before);
}

#[cfg(feature = "layer")]
#[test]
fn sql_settings_governed_engine_enforces_default_ask_caps() {
    let engine = thinkthen::layer::sql_settings(r#"{"backend":"stub"}"#)
        .unwrap()
        .engine(|_| None)
        .unwrap();
    let labels_40: Vec<String> = (1..=40).map(|i| format!("l{i}")).collect();
    let tag = thinkthen::Tag::with_strings("Which?", labels_40).unwrap();
    let row = engine
        .rows(&tag, ["sample"])
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    assert_eq!(row.status(), thinkthen::Status::Failed);
    assert_eq!(row.error().unwrap().code(), Code::RecordTooLarge);

    let note_600 = (1..=600)
        .map(|i| format!("tok{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let rec = thinkthen::Recognize::new(["person"]).unwrap();
    let row = engine
        .rows(&rec, [note_600])
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    assert_eq!(row.status(), thinkthen::Status::Failed);
    assert_eq!(row.error().unwrap().code(), Code::RecordTooLarge);
}

#[cfg(feature = "command")]
#[test]
fn cli_max_asks_per_record_refuses_oversized_and_validates_argument() {
    use std::io::Write;
    use std::process::Stdio;

    let server = Loopback::start(answer_choice_or_noul).unwrap();
    let run_cli = |args: &[String], input: &str| {
        let mut child = crate::support::command()
            .args(args)
            .env("THINKTHEN_BASE_URL", server.base())
            .env("THINKTHEN_API_KEY", KEY)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };

    // Direct CLI tag with 40 labels succeeds uncapped by default.
    let mut args = vec!["tag".to_owned(), "Which?".to_owned(), "--json".to_owned()];
    for i in 1..=40 {
        args.push("--label".to_owned());
        args.push(format!("l{i}"));
    }
    let out = run_cli(&args, "sample\n");
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(server.count() > 0);

    // Passing --max-asks-per-record 32 refuses pre-send with record.too-large and 0 requests.
    let before = server.count();
    args.push("--max-asks-per-record".to_owned());
    args.push("32".to_owned());
    let out = run_cli(&args, "sample\n");
    assert_eq!(out.status.code(), Some(6), "{out:?}");
    let row: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(row["status"], "failed");
    assert_eq!(row["error"]["code"], "record.too-large");
    assert_eq!(server.count(), before);

    // Invalid --max-asks-per-record values exit 2 with 0 requests.
    for bad in ["0", "-1", "abc"] {
        let out = run_cli(
            &[
                "decide".into(),
                "Ready?".into(),
                "--max-asks-per-record".into(),
                bad.into(),
            ],
            "sample\n",
        );
        assert_eq!(out.status.code(), Some(2), "{bad}: {out:?}");
        assert!(out.stdout.is_empty());
    }
    assert_eq!(server.count(), before);
}
