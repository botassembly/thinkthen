#![cfg(test)]
//! Dynamic per-record choices (`choices_field`) across Rust API, CLI, annotate, and audit.
#![cfg(feature = "command")]

use crate::loopback;
use crate::support;

use loopback::{KEY, Loopback, Reply};
use serde_json::{Value, json};
use std::process::Stdio;
use thinkthen::{Engine, Key, Question, Record, Settings};

fn engine(server: &Loopback) -> Engine {
    Settings::default()
        .url(server.base())
        .api_key(Key::new(KEY).unwrap())
        .engine(|_| None)
        .unwrap()
}

/// Loopback that replies to each System One choice ask by awarding `0.85` to
/// the option whose label starts with `"match_"` (or the first option if none),
/// splitting the remaining mass evenly across all other options.
fn choice_loopback() -> Loopback {
    Loopback::start(|request| {
        let body = request.json().unwrap();
        let questions = body["questions"].as_object().unwrap();
        let mut answers = serde_json::Map::new();
        for (qname, q) in questions {
            let criteria = q["criteria"].as_object().unwrap();
            let keys: Vec<&String> = criteria.keys().collect();
            let winner = keys
                .iter()
                .position(|k| k.starts_with("match_"))
                .unwrap_or(0);
            let rest = if keys.len() > 1 {
                0.15 / ((keys.len() - 1) as f64)
            } else {
                0.0
            };
            let mut probs = serde_json::Map::new();
            for (i, key) in keys.iter().enumerate() {
                probs.insert((*key).clone(), json!(if i == winner { 0.85 } else { rest }));
            }
            answers.insert(
                qname.clone(),
                json!({"type": "choice", "probabilities": probs}),
            );
        }
        Reply::json(200, &json!({"answers": answers}))
    })
    .unwrap()
}

#[test]
fn twenty_record_dynamic_choose_packs_into_one_batched_http_call_via_cli() {
    let server = choice_loopback();
    let input = tempfile::Builder::new()
        .suffix(".jsonl")
        .tempfile()
        .unwrap();
    let mut lines = String::new();
    for i in 1..=20 {
        let row = json!({
            "id": format!("rec-{i}"),
            "text": format!("Clinical note {i} describing concept {i}."),
            "candidates": [
                {"name": format!("alt_{i}"), "description": format!("Alternative concept {i}")},
                {"name": format!("match_{i}"), "description": format!("Exact target concept {i}")},
                format!("fallback_{i}")
            ]
        });
        lines.push_str(&row.to_string());
        lines.push('\n');
    }
    std::fs::write(input.path(), lines).unwrap();

    let output = support::command()
        .args([
            "choose",
            "Which concept matches?",
            input.path().to_str().unwrap(),
            "--field",
            "/text",
            "--choices-field",
            "/candidates",
            "--json",
        ])
        .env("THINKTHEN_BASE_URL", server.base())
        .env("THINKTHEN_API_KEY", KEY)
        .stdin(Stdio::null())
        .output()
        .unwrap();

    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        server.count(),
        1,
        "20 records must pack into one batched HTTP request"
    );
    let req = server.requests()[0].json().unwrap();
    let questions = req["questions"].as_object().unwrap();
    assert_eq!(questions.len(), 20);
    assert_eq!(
        questions["q1"]["criteria"]["match_1"],
        json!("Exact target concept 1")
    );
    assert_eq!(questions["q1"]["criteria"]["fallback_1"], Value::Null);
    assert_eq!(
        questions["q20"]["criteria"]["match_20"],
        json!("Exact target concept 20")
    );

    let rows: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 20);
    for (idx, row) in rows.iter().enumerate() {
        let i = idx + 1;
        assert_eq!(row["id"], json!(format!("rec-{i}")));
        assert_eq!(row["status"], "answered");
        assert_eq!(row["answer"], json!(format!("match_{i}")));
        assert_eq!(row["probability"], json!(0.85));
        let labels = row["detail"]["labels"].as_object().unwrap();
        assert_eq!(labels.len(), 3);
        assert!(labels.contains_key(&format!("match_{i}")));
    }
}

#[test]
fn none_of_the_above_appends_per_record_and_works_in_annotate() {
    let server = Loopback::start(|request| {
        let body = request.json().unwrap();
        let questions = body["questions"].as_object().unwrap();
        let mut answers = serde_json::Map::new();
        for (qname, q) in questions {
            match q["type"].as_str().unwrap() {
                "noul" => {
                    answers.insert(qname.clone(), json!({"type": "noul", "noul": 0.9}));
                }
                "choice" => {
                    let criteria = q["criteria"].as_object().unwrap();
                    let mut probs = serde_json::Map::new();
                    let winner = if criteria.contains_key("none_match")
                        && q["instructions"].as_str().unwrap().contains("no fit")
                    {
                        "none_match"
                    } else {
                        criteria
                            .keys()
                            .find(|k| k.starts_with("hit_"))
                            .map(String::as_str)
                            .unwrap()
                    };
                    for key in criteria.keys() {
                        probs.insert(key.clone(), json!(if key == winner { 0.9 } else { 0.05 }));
                    }
                    answers.insert(
                        qname.clone(),
                        json!({"type": "choice", "probabilities": probs}),
                    );
                }
                other => panic!("unexpected question type {other}"),
            }
        }
        Reply::json(200, &json!({"answers": answers}))
    })
    .unwrap();

    let Question::Annotate(question) = Question::from_json(
        &json!({
            "function": "annotate",
            "questions": {
                "urgent": {
                    "function": "decide",
                    "question": "Is this urgent?",
                    "field": "/text"
                },
                "concept": {
                    "function": "choose",
                    "question": "Which concept matches?",
                    "field": "/text",
                    "choices_field": "/candidates",
                    "none_of_the_above": {
                        "name": "none_match",
                        "description": "None of the candidates fit."
                    }
                }
            }
        })
        .to_string(),
    )
    .unwrap() else {
        panic!("expected annotate question");
    };

    let records = [
        Record::from_json(
            &json!({
                "id": "r1",
                "text": "clear hit",
                "candidates": [{"name": "hit_a", "description": "Match A"}, "other_a"]
            })
            .to_string(),
        ),
        Record::from_json(
            &json!({
                "id": "r2",
                "text": "no fit here",
                "candidates": ["cand_x", "cand_y"]
            })
            .to_string(),
        ),
        // Malformed candidate list (NFC duplicate) must fail only the choose member of r3.
        Record::from_json(
            &json!({
                "id": "r3",
                "text": "still urgent",
                "candidates": ["caf\u{00e9}", "cafe\u{0301}"]
            })
            .to_string(),
        ),
    ];

    let rows: Vec<Value> = engine(&server)
        .rows(&question, records)
        .unwrap()
        .map(|row| serde_json::to_value(row.unwrap()).unwrap())
        .collect();

    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["answer"]["urgent"]["answer"], json!(true));
    assert_eq!(rows[0]["answer"]["concept"]["answer"], json!("hit_a"));
    assert_eq!(rows[1]["answer"]["urgent"]["answer"], json!(true));
    assert_eq!(rows[1]["answer"]["concept"]["answer"], json!("none_match"));
    assert_eq!(rows[2]["answer"]["urgent"]["answer"], json!(true));
    assert_eq!(rows[2]["answer"]["concept"]["status"], json!("failed"));
    assert_eq!(
        rows[2]["answer"]["concept"]["error"]["code"],
        json!("record.invalid")
    );
}

#[test]
fn malformed_dynamic_choice_records_fail_individually_without_aborting_valid_rows() {
    let server = choice_loopback();
    let Question::Choose(question) = Question::from_json(
        &json!({
            "function": "choose",
            "question": "Pick one?",
            "field": "/text",
            "choices_field": "/candidates",
            "none_of_the_above": "fallback_none"
        })
        .to_string(),
    )
    .unwrap() else {
        panic!("expected choose question");
    };

    let too_many: Vec<String> = (1..=33).map(|i| format!("opt_{i}")).collect();
    let thirty_two: Vec<String> = (1..=32).map(|i| format!("opt_{i}")).collect();
    let max_name = "a".repeat(256);
    let over_name = "a".repeat(257);
    let max_desc = "d".repeat(1024);
    let over_desc = "d".repeat(1025);

    let cases: Vec<(Value, Option<&str>)> = vec![
        // Valid before
        (
            json!({"id":"ok_first","text":"valid 1","candidates":[{"name": max_name, "description": max_desc}, "match_ok"]}),
            None,
        ),
        // Missing choices_field
        (
            json!({"id":"missing","text":"no field"}),
            Some("record.missing"),
        ),
        // Null choices_field
        (
            json!({"id":"null","text":"null field","candidates":null}),
            Some("record.missing"),
        ),
        // Non-array choices_field
        (
            json!({"id":"not_array","text":"bad","candidates":"a,b"}),
            Some("record.invalid"),
        ),
        // > 32 options
        (
            json!({"id":"over_32","text":"bad","candidates":too_many}),
            Some("record.invalid"),
        ),
        // 32 + none_of_the_above = 33 > 32 options
        (
            json!({"id":"32_plus_none","text":"bad","candidates":thirty_two}),
            Some("record.invalid"),
        ),
        // NFC duplicate
        (
            json!({"id":"nfc_dup","text":"bad","candidates":["caf\u{00e9}","cafe\u{0301}"]}),
            Some("record.invalid"),
        ),
        // NUL byte in name
        (
            json!({"id":"nul_name","text":"bad","candidates":["a\0b","c"]}),
            Some("record.invalid"),
        ),
        // NUL byte in description
        (
            json!({"id":"nul_desc","text":"bad","candidates":[{"name":"a","description":"x\0y"},"b"]}),
            Some("record.invalid"),
        ),
        // Bidi override in name
        (
            json!({"id":"bidi_name","text":"bad","candidates":["a\u{202e}b","c"]}),
            Some("record.invalid"),
        ),
        // Invisible char in description
        (
            json!({"id":"invis_desc","text":"bad","candidates":[{"name":"a","description":"x\u{200b}y"},"b"]}),
            Some("record.invalid"),
        ),
        // Oversized name (> 256 B)
        (
            json!({"id":"long_name","text":"bad","candidates":[over_name,"b"]}),
            Some("record.invalid"),
        ),
        // Oversized description (> 1024 B)
        (
            json!({"id":"long_desc","text":"bad","candidates":[{"name":"a","description":over_desc},"b"]}),
            Some("record.invalid"),
        ),
        // Collision with none_of_the_above
        (
            json!({"id":"none_collision","text":"bad","candidates":["fallback_none","b"]}),
            Some("record.invalid"),
        ),
        // Valid after
        (
            json!({"id":"ok_last","text":"valid 2","candidates":["match_final","other"]}),
            None,
        ),
    ];

    let records: Vec<Record> = cases
        .iter()
        .map(|(v, _)| Record::from_json(&v.to_string()))
        .collect();
    let rows: Vec<Value> = engine(&server)
        .rows(&question, records)
        .unwrap()
        .map(|row| serde_json::to_value(row.unwrap()).unwrap())
        .collect();

    assert_eq!(rows.len(), cases.len());
    for (row, (input, expected_err)) in rows.iter().zip(&cases) {
        let id = input["id"].as_str().unwrap();
        match expected_err {
            None => assert_eq!(row["status"], "answered", "{id}: {row}"),
            Some(code) => {
                assert_eq!(row["status"], "failed", "{id}: {row}");
                assert_eq!(row["error"]["code"], json!(code), "{id}: {row}");
            }
        }
    }
    // Only the 2 valid rows should have reached the backend (packed in 1 request).
    assert_eq!(server.count(), 1);
    let sent = server.requests()[0].json().unwrap();
    assert_eq!(sent["questions"].as_object().unwrap().len(), 2);
}

#[test]
fn dynamic_choose_admission_and_audit_refuse_invalid_forms() {
    // Both choices and choices_field -> usage.question
    let both = Question::from_json(
        r#"{"function":"choose","question":"Pick?","choices":["a","b"],"choices_field":"/c"}"#,
    )
    .unwrap_err();
    assert_eq!(both.code().as_str(), "usage.question");

    // Neither choices nor choices_field -> usage.question
    let neither = Question::from_json(r#"{"function":"choose","question":"Pick?"}"#).unwrap_err();
    assert_eq!(neither.code().as_str(), "usage.question");

    // none_of_the_above with static choices -> usage.question
    let static_none = Question::from_json(
        r#"{"function":"choose","question":"Pick?","choices":["a","b"],"none_of_the_above":"other"}"#,
    )
    .unwrap_err();
    assert_eq!(static_none.code().as_str(), "usage.question");

    // Audit refuses dynamic choose with a clear usage error
    let server = choice_loopback();
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("items.jsonl");
    let rows_path = dir.path().join("rows.jsonl");
    let manifest_path = dir.path().join("run.json");
    let key_path = dir.path().join("gold.jsonl");
    std::fs::write(
        &input,
        "{\"id\":\"1\",\"text\":\"hello\",\"candidates\":[\"match_a\",\"b\"]}\n",
    )
    .unwrap();

    let run = support::command()
        .args([
            "choose",
            "Pick?",
            input.to_str().unwrap(),
            "--field",
            "/text",
            "--choices-field",
            "/candidates",
            "--json",
            "--save-run",
            manifest_path.to_str().unwrap(),
        ])
        .env("THINKTHEN_BASE_URL", server.base())
        .env("THINKTHEN_API_KEY", KEY)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(
        run.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    std::fs::write(&rows_path, &run.stdout).unwrap();
    let first_row: Value = serde_json::from_str(
        String::from_utf8(run.stdout)
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    let qid = first_row["source"]["question_identity"].as_str().unwrap();
    std::fs::write(
        &key_path,
        format!("{{\"case_id\":\"1\",\"question_identity\":\"{qid}\",\"gold\":\"match_a\"}}\n"),
    )
    .unwrap();

    let audit = support::command()
        .args([
            "audit",
            rows_path.to_str().unwrap(),
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--key",
            key_path.to_str().unwrap(),
        ])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(audit.status.code(), Some(2), "{audit:?}");
    let stderr = String::from_utf8_lossy(&audit.stderr);
    assert!(stderr.contains("usage.question"), "{stderr}");
    assert!(stderr.contains("choices_field"), "{stderr}");
}

#[test]
fn empty_choices_field_with_none_of_the_above_answers_locally_with_zero_backend_asks() {
    // 1. Solo empty candidates row with none_of_the_above sends ZERO backend requests.
    let solo_server = choice_loopback();
    let Question::Choose(with_fallback) = Question::from_json(
        &json!({
            "function": "choose",
            "question": "Which candidate matches?",
            "field": "/text",
            "choices_field": "/candidates",
            "none_of_the_above": {
                "name": "fallback_none",
                "description": "No candidate applies."
            }
        })
        .to_string(),
    )
    .unwrap() else {
        panic!("expected choose question");
    };

    let solo_rows: Vec<Value> = engine(&solo_server)
        .rows(
            &with_fallback,
            [Record::from_json(
                &json!({"id": "empty-only", "text": "No matches here", "candidates": []})
                    .to_string(),
            )],
        )
        .unwrap()
        .map(|row| serde_json::to_value(row.unwrap()).unwrap())
        .collect();
    assert_eq!(solo_rows.len(), 1);
    assert_eq!(solo_rows[0]["id"], json!("empty-only"));
    assert_eq!(solo_rows[0]["status"], json!("answered"));
    assert_eq!(solo_rows[0]["answer"], json!("fallback_none"));
    assert_eq!(solo_rows[0]["probability"], json!(1.0));
    assert_eq!(
        solo_rows[0]["detail"]["labels"]["fallback_none"],
        json!(1.0)
    );
    assert_eq!(
        solo_server.count(),
        0,
        "empty choices_field with none_of_the_above must send zero backend requests"
    );

    // 2. Mixed batch: empty row resolves locally while sibling non-empty rows call backend normally.
    let mixed_server = choice_loopback();
    let mixed_records = [
        Record::from_json(
            &json!({"id": "r1", "text": "First note", "candidates": ["match_a", "alt_a"]})
                .to_string(),
        ),
        Record::from_json(
            &json!({"id": "r2", "text": "Empty candidates row", "candidates": []}).to_string(),
        ),
        Record::from_json(
            &json!({"id": "r3", "text": "Third note", "candidates": ["match_c"]}).to_string(),
        ),
    ];
    let mixed_rows: Vec<Value> = engine(&mixed_server)
        .rows(&with_fallback, mixed_records)
        .unwrap()
        .map(|row| serde_json::to_value(row.unwrap()).unwrap())
        .collect();
    assert_eq!(mixed_rows.len(), 3);
    assert_eq!(mixed_rows[0]["status"], json!("answered"));
    assert_eq!(mixed_rows[0]["answer"], json!("match_a"));
    assert_eq!(mixed_rows[1]["status"], json!("answered"));
    assert_eq!(mixed_rows[1]["answer"], json!("fallback_none"));
    assert_eq!(mixed_rows[1]["probability"], json!(1.0));
    assert_eq!(mixed_rows[2]["status"], json!("answered"));
    assert_eq!(mixed_rows[2]["answer"], json!("match_c"));
    assert_eq!(mixed_server.count(), 1);
    let sent = mixed_server.requests()[0].json().unwrap();
    assert_eq!(
        sent["questions"].as_object().unwrap().len(),
        2,
        "only the 2 non-empty rows should be sent to the backend"
    );

    // 3. Without none_of_the_above, empty [] and 1-element ["only"] MUST still fail with record.invalid.
    let no_fallback_server = choice_loopback();
    let Question::Choose(without_fallback) = Question::from_json(
        &json!({
            "function": "choose",
            "question": "Which candidate matches?",
            "field": "/text",
            "choices_field": "/candidates"
        })
        .to_string(),
    )
    .unwrap() else {
        panic!("expected choose question");
    };
    let invalid_rows: Vec<Value> = engine(&no_fallback_server)
        .rows(
            &without_fallback,
            [
                Record::from_json(
                    &json!({"id": "empty_no_fb", "text": "x", "candidates": []}).to_string(),
                ),
                Record::from_json(
                    &json!({"id": "one_no_fb", "text": "y", "candidates": ["only"]}).to_string(),
                ),
            ],
        )
        .unwrap()
        .map(|row| serde_json::to_value(row.unwrap()).unwrap())
        .collect();
    assert_eq!(invalid_rows.len(), 2);
    for row in &invalid_rows {
        assert_eq!(row["status"], json!("failed"), "{row}");
        assert_eq!(row["error"]["code"], json!("record.invalid"), "{row}");
    }
    assert_eq!(no_fallback_server.count(), 0);
}
