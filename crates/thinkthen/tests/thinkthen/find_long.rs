#![cfg(test)]
//! Sentence splitting (`unit: "sentence"`, `--by sentence`) and bounded 2-stage
//! hierarchical windowing for long documents in `find`.
#![cfg(feature = "command")]

use crate::loopback;
use crate::support;

use loopback::{KEY, Loopback, Reply};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::Write;
use std::process::Stdio;
use thinkthen::{Engine, Key, Language, OffsetUnit, Question, Record, Settings, Step};

fn engine(server: &Loopback) -> Engine {
    Settings::default()
        .url(server.base())
        .api_key(Key::new(KEY).unwrap())
        .engine(|_| None)
        .unwrap()
}

#[test]
fn sentence_splitter_preserves_abbreviations_decimals_dosing_and_exact_unicode_offsets() {
    let single = "Dr. Smith prescribed 0.48 mg q.d. on Fig. 1.";
    let combined = format!("{single} Café résumé — naïve 🚀 works!");

    // Single sentence with abbreviations/decimals/dosing stays 1 unit.
    let server_single = Loopback::answering(
        |_| json!({"type": "choice", "probabilities": {"u1": 0.92, "none": 0.08}}),
    )
    .unwrap();
    let mut child = support::command()
        .args(["find", "What was prescribed?", "--by", "sentence", "--json"])
        .env("THINKTHEN_BASE_URL", server_single.base())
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
        .write_all(single.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let req = server_single.requests()[0].json().unwrap();
    let criteria = req["questions"]["q1"]["criteria"].as_object().unwrap();
    assert_eq!(criteria.len(), 2, "expected u1 + none, got {criteria:?}");
    assert_eq!(criteria["u1"], json!(single));
    let row: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        row["answer"],
        json!({"text": single, "start": 0, "end": single.chars().count()})
    );

    // Two sentences with non-ASCII: verify UTF-8, UTF-16, and CodePoints offsets.
    let second = "Café résumé — naïve 🚀 works!";
    let byte_start = combined.find(second).unwrap();
    let byte_end = byte_start + second.len();
    let utf16_start = combined[..byte_start].encode_utf16().count();
    let utf16_end = combined[..byte_end].encode_utf16().count();
    let cp_start = combined[..byte_start].chars().count();
    let cp_end = combined[..byte_end].chars().count();

    for (unit, expected_start, expected_end) in [
        (OffsetUnit::Utf8, byte_start, byte_end),
        (OffsetUnit::Utf16, utf16_start, utf16_end),
        (OffsetUnit::CodePoints, cp_start, cp_end),
    ] {
        let server = Loopback::answering(
            |_| json!({"type": "choice", "probabilities": {"u1": 0.05, "u2": 0.90, "none": 0.05}}),
        )
        .unwrap();
        let req_json = json!({
            "operation": "ask",
            "question": {
                "function": "find",
                "question": "Which sentence mentions café?",
                "unit": "sentence"
            },
            "records": [combined]
        })
        .to_string();
        let mut call =
            thinkthen::call(&req_json, || Ok(engine(&server)), Language::Rust, unit).unwrap();
        call.end_input();
        let mut got = None;
        while let Step::Result(row) = call.next_step().unwrap() {
            got = Some(row);
        }
        let row = got.expect("one row");
        assert_eq!(row["status"], "answered");
        assert_eq!(row["answer"]["text"], json!(second));
        assert_eq!(row["answer"]["start"], json!(expected_start), "{unit:?}");
        assert_eq!(row["answer"]["end"], json!(expected_end), "{unit:?}");
        if unit == OffsetUnit::Utf8 {
            assert_eq!(&combined[expected_start..expected_end], second);
        }
    }
}

#[test]
fn sixty_one_to_two_hundred_units_fitting_in_96kb_remain_single_stage() {
    let sentences: Vec<String> = (1..=100)
        .map(|i| format!("Sentence number {i} contains ordinary text."))
        .collect();
    let doc = sentences.join(" ");
    let server = Loopback::start(|request| {
        let body = request.json().unwrap();
        let criteria = body["questions"]["q1"]["criteria"].as_object().unwrap();
        assert!(
            criteria.contains_key("u1") && criteria.contains_key("u100"),
            "100 units fitting in 96 KB must stay single-stage (u1..u100), got keys: {:?}",
            criteria.keys().take(5).collect::<Vec<_>>()
        );
        let mut probs = serde_json::Map::new();
        for key in criteria.keys() {
            probs.insert(key.clone(), json!(if key == "u42" { 0.95 } else { 0.0 }));
        }
        Reply::json(
            200,
            &json!({"answers": {"q1": {"type": "choice", "probabilities": probs}}}),
        )
    })
    .unwrap();

    let Question::Find(question) = Question::from_json(
        r#"{"function":"find","question":"Find sentence 42.","unit":"sentence"}"#,
    )
    .unwrap() else {
        panic!("expected find question");
    };
    let rows: Vec<Value> = engine(&server)
        .rows(&question, [Record::text(doc.clone())])
        .unwrap()
        .map(|r| serde_json::to_value(r.unwrap()).unwrap())
        .collect();

    assert_eq!(server.count(), 1);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "answered");
    assert_eq!(rows[0]["answer"]["text"], json!(sentences[41]));
    let expected_cp_start = doc[..doc.find(&sentences[41]).unwrap()].chars().count();
    assert_eq!(rows[0]["answer"]["start"], json!(expected_cp_start));
}

#[test]
fn long_non_ascii_document_with_split_mass_boundary_proceeds_to_deduped_stage_two() {
    // 220 non-ASCII sentences (> 200 units), with the target at 0-based index 50
    // (which sits in the overlap of w5 [40..52] and w6 [50..62]).
    let sentences: Vec<String> = (0..220)
        .map(|i| format!("Épisode {i} 🚀: résumé détaillé numéro {i}."))
        .collect();
    let doc = sentences.join(" ");
    let target = &sentences[50];
    let expected_cp_start = doc[..doc.find(target).unwrap()].chars().count();
    let expected_cp_end = expected_cp_start + target.chars().count();

    let target_clone = target.clone();
    let server = Loopback::start(move |request| {
        assert!(
            request.body.len() <= 96_000,
            "every HTTP request must fit in 96_000 bytes, got {}",
            request.body.len()
        );
        let body = request.json().unwrap();
        let criteria = body["questions"]["q1"]["criteria"].as_object().unwrap();
        let mut probs = serde_json::Map::new();
        if criteria.contains_key("w1") {
            // Stage 1: return split mass across w5 (0.44) and w6 (0.41) with none=0.04.
            let others = criteria.len().saturating_sub(3);
            let tiny = if others > 0 {
                0.11 / (others as f64)
            } else {
                0.0
            };
            for key in criteria.keys() {
                let p = match key.as_str() {
                    "w5" => 0.44,
                    "w6" => 0.41,
                    "none" => 0.04,
                    _ => tiny,
                };
                probs.insert(key.clone(), json!(p));
            }
        } else {
            // Stage 2: assert ZERO duplicate sentences in criteria descriptions.
            let mut seen = HashSet::new();
            let mut target_key = None;
            for (key, desc) in criteria {
                if key == "none" {
                    continue;
                }
                let text = desc.as_str().unwrap();
                assert!(
                    seen.insert(text.to_owned()),
                    "Stage 2 sent duplicate sentence: {text}"
                );
                if text == target_clone {
                    target_key = Some(key.clone());
                }
            }
            // w5 (40..52) U w6 (50..62) has exactly 22 unique sentences.
            assert_eq!(
                seen.len(),
                22,
                "expected 22 deduplicated sentences in Stage 2"
            );
            let winner = target_key.expect("target sentence must appear in Stage 2");
            let rest = 0.09 / ((criteria.len() - 1) as f64);
            for key in criteria.keys() {
                probs.insert(key.clone(), json!(if *key == winner { 0.91 } else { rest }));
            }
        }
        Reply::json(
            200,
            &json!({"answers": {"q1": {"type": "choice", "probabilities": probs}}}),
        )
    })
    .unwrap();

    let Question::Find(question) = Question::from_json(
        r#"{"function":"find","question":"Find episode 50.","unit":"sentence"}"#,
    )
    .unwrap() else {
        panic!("expected find question");
    };
    let rows: Vec<Value> = engine(&server)
        .rows(&question, [Record::text(doc)])
        .unwrap()
        .map(|r| serde_json::to_value(r.unwrap()).unwrap())
        .collect();

    assert_eq!(server.count(), 2, "expected Stage 1 + Stage 2 (2 requests)");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "answered");
    assert_eq!(rows[0]["probability"], json!(0.91));
    assert_eq!(
        rows[0]["answer"],
        json!({"text": target, "start": expected_cp_start, "end": expected_cp_end})
    );
}

#[test]
fn over_96kb_non_ascii_document_windows_within_request_bytes_and_returns_exact_offsets() {
    // 110 sentences * ~950 bytes each = ~105 KB (> 96 KB) with non-ASCII characters.
    let pad = "donnée clinique résumé ".repeat(35);
    let sentences: Vec<String> = (0..110)
        .map(|i| format!("Note {i} 🧪: {pad}fin {i}."))
        .collect();
    let doc = sentences.join(" ");
    assert!(doc.len() > 96_000, "doc must exceed 96 KB: {}", doc.len());
    let target = &sentences[50];
    let expected_cp_start = doc[..doc.find(target).unwrap()].chars().count();
    let expected_cp_end = expected_cp_start + target.chars().count();

    let target_clone = target.clone();
    let server = Loopback::start(move |request| {
        assert!(
            request.body.len() <= 96_000,
            "every HTTP request must fit in 96_000 bytes, got {}",
            request.body.len()
        );
        let body = request.json().unwrap();
        let criteria = body["questions"]["q1"]["criteria"].as_object().unwrap();
        let mut probs = serde_json::Map::new();
        let is_stage1 = criteria.keys().any(|k| k.starts_with('w'));
        if is_stage1 {
            if criteria.contains_key("w5") {
                let others = criteria
                    .len()
                    .saturating_sub(if criteria.contains_key("w6") { 3 } else { 2 });
                let tiny = if others > 0 {
                    0.11 / (others as f64)
                } else {
                    0.0
                };
                for key in criteria.keys() {
                    let p = match key.as_str() {
                        "w5" => 0.44,
                        "w6" => 0.41,
                        "none" => 0.04,
                        _ => tiny,
                    };
                    probs.insert(key.clone(), json!(p));
                }
            } else {
                for key in criteria.keys() {
                    let p = match key.as_str() {
                        "w6" => 0.41,
                        "none" => 0.50,
                        _ => 0.01,
                    };
                    probs.insert(key.clone(), json!(p));
                }
            }
        } else {
            let mut seen = HashSet::new();
            let mut winner = None;
            for (key, desc) in criteria {
                if key == "none" {
                    continue;
                }
                let text = desc.as_str().unwrap();
                assert!(
                    seen.insert(text.to_owned()),
                    "duplicate sentence in Stage 2"
                );
                if text == target_clone {
                    winner = Some(key.clone());
                }
            }
            let winner = winner.expect("target sentence in Stage 2");
            let rest = 0.07 / ((criteria.len() - 1) as f64);
            for key in criteria.keys() {
                probs.insert(key.clone(), json!(if *key == winner { 0.93 } else { rest }));
            }
        }
        Reply::json(
            200,
            &json!({"answers": {"q1": {"type": "choice", "probabilities": probs}}}),
        )
    })
    .unwrap();

    let Question::Find(question) =
        Question::from_json(r#"{"function":"find","question":"Find note 50.","unit":"sentence"}"#)
            .unwrap()
    else {
        panic!("expected find question");
    };
    let rows: Vec<Value> = engine(&server)
        .rows(&question, [Record::text(doc)])
        .unwrap()
        .map(|r| serde_json::to_value(r.unwrap()).unwrap())
        .collect();

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "answered");
    assert_eq!(rows[0]["probability"], json!(0.93));
    assert_eq!(
        rows[0]["answer"],
        json!({"text": target, "start": expected_cp_start, "end": expected_cp_end})
    );
}

#[test]
fn stage_one_stops_early_only_when_none_wins_above_threshold_and_handles_unpunctuated_megastrings()
{
    // 1. Stage 1 early stop when none wins above threshold (0.85 >= 0.5).
    let sentences: Vec<String> = (0..220)
        .map(|i| format!("Ordinary sentence {i} without the answer."))
        .collect();
    let doc = sentences.join(" ");
    let server_stop = Loopback::start(|request| {
        let body = request.json().unwrap();
        let criteria = body["questions"]["q1"]["criteria"].as_object().unwrap();
        assert!(criteria.contains_key("w1"), "must be Stage 1 only");
        let rest = 0.15 / ((criteria.len() - 1) as f64);
        let mut probs = serde_json::Map::new();
        for key in criteria.keys() {
            probs.insert(key.clone(), json!(if key == "none" { 0.85 } else { rest }));
        }
        Reply::json(
            200,
            &json!({"answers": {"q1": {"type": "choice", "probabilities": probs}}}),
        )
    })
    .unwrap();
    let Question::Find(question) = Question::from_json(
        r#"{"function":"find","question":"Is there a refund?","unit":"sentence"}"#,
    )
    .unwrap() else {
        panic!("expected find question");
    };
    let rows: Vec<Value> = engine(&server_stop)
        .rows(&question, [Record::text(doc)])
        .unwrap()
        .map(|r| serde_json::to_value(r.unwrap()).unwrap())
        .collect();
    assert_eq!(server_stop.count(), 1, "must stop after Stage 1");
    assert_eq!(rows[0]["status"], "answered");
    assert!(rows[0]["answer"].is_null());
    assert_eq!(rows[0]["probability"], json!(0.85));

    // 2. Unpunctuated > 96 KB string splits deterministically via fallback and succeeds.
    let unpunctuated = "alpha ".repeat(17_000); // 102,000 bytes, no punctuation
    assert!(unpunctuated.len() > 96_000);
    let server_fallback = Loopback::start(|request| {
        assert!(request.body.len() <= 96_000);
        let body = request.json().unwrap();
        let criteria = body["questions"]["q1"]["criteria"].as_object().unwrap();
        let first = criteria.keys().find(|k| k.as_str() != "none").unwrap();
        let rest = 0.1 / ((criteria.len() - 1) as f64);
        let mut probs = serde_json::Map::new();
        for key in criteria.keys() {
            probs.insert(key.clone(), json!(if key == first { 0.9 } else { rest }));
        }
        Reply::json(
            200,
            &json!({"answers": {"q1": {"type": "choice", "probabilities": probs}}}),
        )
    })
    .unwrap();
    let rows: Vec<Value> = engine(&server_fallback)
        .rows(&question, [Record::text(unpunctuated.clone())])
        .unwrap()
        .map(|r| serde_json::to_value(r.unwrap()).unwrap())
        .collect();
    assert_eq!(rows[0]["status"], "answered");
    let start = rows[0]["answer"]["start"].as_u64().unwrap() as usize;
    let end = rows[0]["answer"]["end"].as_u64().unwrap() as usize;
    assert_eq!(
        rows[0]["answer"]["text"].as_str().unwrap(),
        &unpunctuated[start..end]
    );

    // 3. Unrepresentable mega-doc (> 60 windows) fails pre-send with record.too-large.
    let server_never = Loopback::noul(0.9).unwrap();
    let mega = "Sentence here. ".repeat(700);
    let rows: Vec<Value> = engine(&server_never)
        .rows(&question, [Record::text(mega)])
        .unwrap()
        .map(|r| serde_json::to_value(r.unwrap()).unwrap())
        .collect();
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[0]["error"]["code"], "record.too-large");
    assert_eq!(server_never.count(), 0);
}

#[test]
fn sentence_splitter_handles_long_numeric_ids_cjk_closing_quotes_and_linear_time_input() {
    let Question::Find(question) = Question::from_json(
        r#"{"function":"find","question":"Which sentence?","unit":"sentence"}"#,
    )
    .unwrap() else {
        panic!("expected find question");
    };

    // 1. Long numeric ID splits cleanly into two sentences (not treated as a numbered list).
    let numeric_doc = "9876543210. Next sentence.";
    let server_num = Loopback::answering(
        |_| json!({"type": "choice", "probabilities": {"u1": 0.1, "u2": 0.85, "none": 0.05}}),
    )
    .unwrap();
    let rows: Vec<Value> = engine(&server_num)
        .rows(&question, [Record::text(numeric_doc)])
        .unwrap()
        .map(|r| serde_json::to_value(r.unwrap()).unwrap())
        .collect();
    let criteria = server_num.requests()[0].json().unwrap()["questions"]["q1"]["criteria"]
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(criteria.len(), 3, "expected u1, u2, none: {criteria:?}");
    assert_eq!(criteria["u1"], json!("9876543210."));
    assert_eq!(criteria["u2"], json!("Next sentence."));
    assert_eq!(rows[0]["answer"]["text"], json!("Next sentence."));

    // 2. CJK sentence terminator followed by closing quote splits immediately before next sentence.
    let cjk_doc = "「第一文。」第二文。";
    let server_cjk = Loopback::answering(
        |_| json!({"type": "choice", "probabilities": {"u1": 0.1, "u2": 0.85, "none": 0.05}}),
    )
    .unwrap();
    let rows: Vec<Value> = engine(&server_cjk)
        .rows(&question, [Record::text(cjk_doc)])
        .unwrap()
        .map(|r| serde_json::to_value(r.unwrap()).unwrap())
        .collect();
    let criteria = server_cjk.requests()[0].json().unwrap()["questions"]["q1"]["criteria"]
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(
        criteria.len(),
        3,
        "expected 2 CJK sentences + none: {criteria:?}"
    );
    assert_eq!(criteria["u1"], json!("「第一文。」"));
    assert_eq!(criteria["u2"], json!("第二文。"));
    assert_eq!(
        rows[0]["answer"],
        json!({"text": "第二文。", "start": 6, "end": 10})
    );

    // 3. Pathological input with 50k digits + 10k "Dr. " stays strictly linear time.
    let adversarial = format!("{}. {}", "1".repeat(50_000), "Dr. ".repeat(10_000));
    let server_linear = Loopback::start(|request| {
        assert!(request.body.len() <= 96_000);
        let body = request.json().unwrap();
        let criteria = body["questions"]["q1"]["criteria"].as_object().unwrap();
        let mut probs = serde_json::Map::new();
        for key in criteria.keys() {
            probs.insert(key.clone(), json!(if key == "none" { 0.9 } else { 0.0 }));
        }
        Reply::json(
            200,
            &json!({"answers": {"q1": {"type": "choice", "probabilities": probs}}}),
        )
    })
    .unwrap();
    let rows: Vec<Value> = engine(&server_linear)
        .rows(&question, [Record::text(adversarial)])
        .unwrap()
        .map(|r| serde_json::to_value(r.unwrap()).unwrap())
        .collect();
    assert_eq!(rows[0]["status"], "answered");
    assert!(rows[0]["answer"].is_null());
}

#[test]
fn tight_stage_two_headroom_bounds_window_packing_within_request_bytes() {
    // 28 lines of ~3,970 bytes each (~111 KB total): 12 lines would look < 48 KB
    // in Stage 1, but Stage 2 adds per-option framing for each unit. Window packing
    // accounts for Stage-2 per-option overhead so top-1 U top-2 stays <= 96,000 bytes.
    let lines: Vec<String> = (0..28)
        .map(|i| format!("L{i:02}:{}", "x".repeat(3_966)))
        .collect();
    let doc = lines.join("\n");
    let target = lines[19].clone();
    let target_clone = target.clone();
    let server = Loopback::start(move |request| {
        assert!(
            request.body.len() <= 96_000,
            "request exceeded 96_000 bytes: {}",
            request.body.len()
        );
        let body = request.json().unwrap();
        let criteria = body["questions"]["q1"]["criteria"].as_object().unwrap();
        let mut probs = serde_json::Map::new();
        if criteria.keys().any(|k| k.starts_with('w')) {
            let mut target_windows = Vec::new();
            for (k, v) in criteria {
                if k != "none" && v.as_str().is_some_and(|s| s.contains(&target_clone)) {
                    target_windows.push(k.clone());
                }
            }
            for key in criteria.keys() {
                let p = if target_windows.first().is_some_and(|k| k == key) {
                    0.46
                } else if target_windows.get(1).is_some_and(|k| k == key) {
                    0.42
                } else if key == "none" && target_windows.is_empty() {
                    0.9
                } else {
                    0.01
                };
                probs.insert(key.clone(), json!(p));
            }
        } else {
            let winner = criteria
                .iter()
                .find(|(k, v)| k.as_str() != "none" && v.as_str() == Some(target_clone.as_str()))
                .map(|(k, _)| k.clone())
                .expect("target line must be present in Stage 2");
            for key in criteria.keys() {
                probs.insert(key.clone(), json!(if *key == winner { 0.92 } else { 0.0 }));
            }
        }
        Reply::json(
            200,
            &json!({"answers": {"q1": {"type": "choice", "probabilities": probs}}}),
        )
    })
    .unwrap();

    let Question::Find(question) =
        Question::from_json(r#"{"function":"find","question":"Find line 19."}"#).unwrap()
    else {
        panic!("expected find question");
    };
    let rows: Vec<Value> = engine(&server)
        .rows(&question, [Record::text(doc)])
        .unwrap()
        .map(|r| serde_json::to_value(r.unwrap()).unwrap())
        .collect();
    assert_eq!(rows[0]["status"], "answered");
    assert_eq!(rows[0]["answer"]["text"], json!(target));
    assert_eq!(rows[0]["probability"], json!(0.92));
}

#[test]
fn sentence_splitter_protects_unit_abbreviations_and_splits_clinical_single_letter_labels() {
    let split_units_for = |text: &str| -> Vec<String> {
        let server = Loopback::start(|request| {
            let body = request.json().unwrap();
            let criteria = body["questions"]["q1"]["criteria"].as_object().unwrap();
            let mut probs = serde_json::Map::new();
            for key in criteria.keys() {
                probs.insert(key.clone(), json!(if key == "u1" { 0.9 } else { 0.0 }));
            }
            Reply::json(
                200,
                &json!({"answers": {"q1": {"type": "choice", "probabilities": probs}}}),
            )
        })
        .unwrap();
        let Question::Find(question) = Question::from_json(
            r#"{"function":"find","question":"Pick the sentence.","unit":"sentence"}"#,
        )
        .unwrap() else {
            panic!("expected find question");
        };
        let rows: Vec<Value> = engine(&server)
            .rows(&question, [Record::text(text)])
            .unwrap()
            .map(|r| serde_json::to_value(r.unwrap()).unwrap())
            .collect();
        assert_eq!(rows[0]["status"], "answered");
        let req = server.requests()[0].json().unwrap();
        let criteria = req["questions"]["q1"]["criteria"].as_object().unwrap();
        let mut units = Vec::new();
        for i in 1.. {
            let key = format!("u{i}");
            let Some(val) = criteria.get(&key) else {
                break;
            };
            units.push(val.as_str().unwrap().to_owned());
        }
        units
    };

    // Unit abbreviations followed by lowercase stay one sentence.
    assert_eq!(
        split_units_for("Administer 500 mg. daily for two weeks."),
        vec!["Administer 500 mg. daily for two weeks."]
    );
    assert_eq!(
        split_units_for("Give 10 ml. twice daily and 5 g. orally."),
        vec!["Give 10 ml. twice daily and 5 g. orally."]
    );
    // Unit abbreviation at real sentence end followed by uppercase still splits.
    assert_eq!(
        split_units_for("Tumor measured 2.7 cm. The margins were clear."),
        vec!["Tumor measured 2.7 cm.", "The margins were clear."]
    );

    // Clinical/label single-letter tokens split cleanly instead of gluing sentences together.
    assert_eq!(
        split_units_for("Patient has hepatitis B. The patient recovered."),
        vec!["Patient has hepatitis B.", "The patient recovered."]
    );
    assert_eq!(
        split_units_for("Tumor is stage A. Follow-up is in 6 months."),
        vec!["Tumor is stage A.", "Follow-up is in 6 months."]
    );

    // Person-name initials remain protected as a single sentence (including G., P., V.).
    assert_eq!(
        split_units_for("J. Smith presented with mild fatigue."),
        vec!["J. Smith presented with mild fatigue."]
    );
    assert_eq!(
        split_units_for("G. Smith presented with mild fatigue."),
        vec!["G. Smith presented with mild fatigue."]
    );
    assert_eq!(
        split_units_for("A. B. Jones and J. A. Smith reviewed the chart."),
        vec!["A. B. Jones and J. A. Smith reviewed the chart."]
    );
    assert_eq!(
        split_units_for("A. G. Bell reviewed the chart."),
        vec!["A. G. Bell reviewed the chart."]
    );

    // Uppercase V. / P. clinical labels split cleanly (do not collide with lowercase v. / p.).
    assert_eq!(
        split_units_for("Patient has Factor V. The patient recovered."),
        vec!["Patient has Factor V.", "The patient recovered."]
    );
    assert_eq!(
        split_units_for("Tumor is Stage V. Follow-up is in 6 months."),
        vec!["Tumor is Stage V.", "Follow-up is in 6 months."]
    );
    assert_eq!(
        split_units_for("Assigned to Group P. Results were normal."),
        vec!["Assigned to Group P.", "Results were normal."]
    );
    // Lowercase p. and v. remain protected, and lowercase g. splits before uppercase.
    assert_eq!(
        split_units_for("See p. 42 in Smith v. Jones."),
        vec!["See p. 42 in Smith v. Jones."]
    );
    assert_eq!(
        split_units_for("Give 5 g. The patient tolerated it."),
        vec!["Give 5 g.", "The patient tolerated it."]
    );
}
