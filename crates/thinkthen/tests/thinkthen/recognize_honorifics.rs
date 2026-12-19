#![cfg(test)]
//! Honorific piece preservation and stray boundary punctuation trimming through the public SDK.

use crate::loopback;

use loopback::{KEY, Loopback};
use serde_json::{Value, json};
use thinkthen::{Key, Recognize, Record, Settings};

fn recognize(
    text: &str,
    kinds: &[&str],
    tags: Vec<(&'static str, &'static str)>,
    kind_winner: impl Fn(&str) -> &'static str + Send + Sync + 'static,
) -> (Value, Vec<String>) {
    let seen_pieces = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = std::sync::Arc::clone(&seen_pieces);
    let kinds_owned: Vec<String> = kinds.iter().map(|kind| (*kind).to_owned()).collect();
    let server = Loopback::answering(move |question| {
        let instructions = question["instructions"].as_str().unwrap();
        if question["criteria"].get("BEGIN").is_some() {
            let quote = instructions.find("\". What").unwrap();
            let start = instructions[..quote].find("[[").unwrap() + 2;
            let end = instructions[..quote].rfind("]]").unwrap();
            let piece = &instructions[start..end];
            recorded.lock().unwrap().push(piece.to_owned());
            let (_, tag) = tags
                .iter()
                .find(|(candidate, _)| *candidate == piece)
                .unwrap_or_else(|| panic!("unexpected piece [[{piece}]] in {instructions}"));
            let probabilities: serde_json::Map<String, Value> =
                ["BEGIN", "INSIDE", "END", "SINGLE", "OUT"]
                    .into_iter()
                    .map(|label| (label.to_owned(), json!(f64::from(label == *tag))))
                    .collect();
            json!({"type": "choice", "probabilities": probabilities})
        } else {
            let winner = kind_winner(instructions);
            let mut probabilities = serde_json::Map::new();
            for kind in &kinds_owned {
                probabilities.insert(kind.clone(), json!(if kind == winner { 0.9 } else { 0.05 }));
            }
            probabilities.insert("none of these".to_owned(), json!(0.05));
            json!({"type": "choice", "probabilities": probabilities})
        }
    })
    .unwrap();
    let engine = Settings::default()
        .url(server.base())
        .api_key(Key::new(KEY).unwrap())
        .engine(|_| None)
        .unwrap();
    let mut rows = Vec::new();
    engine
        .rows(
            &Recognize::new(kinds.iter().copied()).unwrap(),
            [Record::text(text)],
        )
        .unwrap()
        .map(|row| row.unwrap())
        .for_each(|row| rows.push(serde_json::to_value(row).unwrap()));
    assert_eq!(rows.len(), 1);
    let pieces = seen_pieces.lock().unwrap().clone();
    (rows.remove(0), pieces)
}

#[test]
fn honorifics_stay_attached_and_abbreviations_preserve_exact_spans() {
    let text = "Dr. Lin saw Ms. Patel at Acme Inc. (East).";
    let (row, pieces) = recognize(
        text,
        &["person", "organization"],
        vec![
            ("Dr.", "BEGIN"),
            ("Lin", "END"),
            ("saw", "OUT"),
            ("Ms.", "BEGIN"),
            ("Patel", "END"),
            ("at", "OUT"),
            ("Acme", "BEGIN"),
            ("Inc", "INSIDE"),
            (".", "END"),
            ("(", "OUT"),
            ("East", "OUT"),
            (")", "OUT"),
        ],
        |instructions| {
            if instructions.contains("[[Acme") {
                "organization"
            } else {
                "person"
            }
        },
    );
    assert!(pieces.iter().any(|piece| piece == "Dr."), "{pieces:?}");
    assert!(pieces.iter().any(|piece| piece == "Ms."), "{pieces:?}");
    assert_eq!(row["status"], "answered");
    let names = row["answer"].as_array().unwrap();
    assert_eq!(names.len(), 3, "{names:?}");
    for (name, (expected_text, expected_kind)) in names.iter().zip([
        ("Dr. Lin", "person"),
        ("Ms. Patel", "person"),
        ("Acme Inc.", "organization"),
    ]) {
        let byte_start = text.find(expected_text).unwrap();
        let char_start = text[..byte_start].chars().count();
        let char_end = text[..byte_start + expected_text.len()].chars().count();
        assert_eq!(name["text"], expected_text);
        assert_eq!(name["kind"], expected_kind);
        assert_eq!(name["start"], char_start);
        assert_eq!(name["end"], char_end);
    }
}

#[test]
fn all_common_honorifics_attach_their_period_with_unicode_offsets() {
    let text = "🩺 Mr. Kim, Mrs. Chen, Prof. Rao and St. Jude";
    let (row, _) = recognize(
        text,
        &["person", "place"],
        vec![
            ("🩺", "OUT"),
            ("Mr.", "BEGIN"),
            ("Kim", "END"),
            (",", "OUT"),
            ("Mrs.", "BEGIN"),
            ("Chen", "END"),
            ("Prof.", "BEGIN"),
            ("Rao", "END"),
            ("and", "OUT"),
            ("St.", "BEGIN"),
            ("Jude", "END"),
        ],
        |instructions| {
            if instructions.contains("[[St. Jude]]") {
                "place"
            } else {
                "person"
            }
        },
    );
    let names = row["answer"].as_array().unwrap();
    assert_eq!(names.len(), 4, "{names:?}");
    for (name, expected_text) in names
        .iter()
        .zip(["Mr. Kim", "Mrs. Chen", "Prof. Rao", "St. Jude"])
    {
        let byte_start = text.find(expected_text).unwrap();
        let char_start = text[..byte_start].chars().count();
        let char_end = text[..byte_start + expected_text.len()].chars().count();
        assert_eq!(name["text"], expected_text);
        assert_eq!(name["start"], char_start);
        assert_eq!(name["end"], char_end);
    }
}

#[test]
fn decoded_trims_stray_leading_and_trailing_punctuation_while_keeping_abbreviations_and_brackets() {
    for (text, tags, expected) in [
        (
            "Rev. Lin arrived.",
            vec![
                ("Rev", "OUT"),
                (".", "BEGIN"),
                ("Lin", "END"),
                ("arrived", "OUT"),
            ],
            vec!["Lin"],
        ),
        (
            "Dr. Lin.",
            vec![("Dr.", "BEGIN"), ("Lin", "INSIDE"), (".", "END")],
            vec!["Dr. Lin"],
        ),
        (
            "(Dr. Lin,",
            vec![
                ("(", "BEGIN"),
                ("Dr.", "INSIDE"),
                ("Lin", "INSIDE"),
                (",", "END"),
            ],
            vec!["Dr. Lin"],
        ),
        (
            "Acme Inc. (East).",
            vec![
                ("Acme", "BEGIN"),
                ("Inc", "INSIDE"),
                (".", "INSIDE"),
                ("(", "INSIDE"),
                ("East", "INSIDE"),
                (")", "INSIDE"),
            ],
            vec!["Acme Inc. (East)"],
        ),
        (
            "Acme Inc. (",
            vec![
                ("Acme", "BEGIN"),
                ("Inc", "INSIDE"),
                (".", "INSIDE"),
                ("(", "END"),
            ],
            vec!["Acme Inc."],
        ),
        (
            "Echo (Live]",
            vec![
                ("Echo", "BEGIN"),
                ("(", "INSIDE"),
                ("Live", "INSIDE"),
                ("]", "END"),
            ],
            vec!["Echo (Live"],
        ),
        (
            "U.S. visited.",
            vec![
                ("U", "BEGIN"),
                (".", "INSIDE"),
                ("S", "INSIDE"),
                ("visited", "OUT"),
            ],
            vec!["U.S."],
        ),
        (
            "Dr. spoke",
            vec![("Dr.", "SINGLE"), ("spoke", "OUT")],
            vec!["Dr."],
        ),
    ] {
        // Override per-occurrence period tags when two periods exist in one text.
        let expected_list: Vec<&str> = expected;
        let server = Loopback::answering(move |question| {
            let instructions = question["instructions"].as_str().unwrap();
            if question["criteria"].get("BEGIN").is_some() {
                let tag = if (text == "Acme Inc. (East)." && instructions.contains("(East)[[.]]"))
                    || (text == "U.S. visited." && instructions.contains("S[[.]]"))
                {
                    "END"
                } else if (text == "U.S. visited." && instructions.contains("visited[[.]]"))
                    || (text == "Rev. Lin arrived." && instructions.contains("arrived[[.]]"))
                {
                    "OUT"
                } else {
                    tags.iter()
                        .find(|(candidate, _)| instructions.contains(&format!("[[{candidate}]]")))
                        .unwrap_or_else(|| panic!("unexpected piece in {instructions}"))
                        .1
                };
                let probabilities: serde_json::Map<String, Value> =
                    ["BEGIN", "INSIDE", "END", "SINGLE", "OUT"]
                        .into_iter()
                        .map(|label| (label.to_owned(), json!(f64::from(label == tag))))
                        .collect();
                json!({"type": "choice", "probabilities": probabilities})
            } else {
                json!({"type": "choice", "probabilities": {"ENTITY": 0.9, "none of these": 0.1}})
            }
        })
        .unwrap();
        let engine = Settings::default()
            .url(server.base())
            .api_key(Key::new(KEY).unwrap())
            .engine(|_| None)
            .unwrap();
        let rows: Vec<_> = engine
            .rows(&Recognize::new(["ENTITY"]).unwrap(), [Record::text(text)])
            .unwrap()
            .map(|row| serde_json::to_value(row.unwrap()).unwrap())
            .collect();
        let names = rows[0]["answer"].as_array().unwrap();
        let actual: Vec<&str> = names
            .iter()
            .map(|name| name["text"].as_str().unwrap())
            .collect();
        assert_eq!(actual, expected_list, "{text}: {names:?}");
        for (name, expected_text) in names.iter().zip(&expected_list) {
            let byte_start = text.find(expected_text).unwrap();
            let char_start = text[..byte_start].chars().count();
            let char_end = text[..byte_start + expected_text.len()].chars().count();
            assert_eq!(name["start"], char_start, "{text}");
            assert_eq!(name["end"], char_end, "{text}");
        }
    }
}

#[test]
fn ellipses_unspaced_honorifics_punctuation_only_and_trimmed_support_hold() {
    // Ellipsis keeps periods separate from "Dr"; unspaced "Dr.Lin" splits into ["Dr.", "Lin"].
    for (text, expected_pieces) in [
        ("Dr...", vec!["Dr", ".", ".", "."]),
        ("Dr.Lin", vec!["Dr.", "Lin"]),
        (".,()", vec![".", ",", "(", ")"]),
    ] {
        let server = Loopback::answering(|question| {
            if question["criteria"].get("BEGIN").is_some() {
                json!({"type": "choice", "probabilities": {"BEGIN": 0.0, "INSIDE": 0.0, "END": 0.0, "SINGLE": 1.0, "OUT": 0.0}})
            } else {
                json!({"type": "choice", "probabilities": {"ENTITY": 0.9, "none of these": 0.1}})
            }
        })
        .unwrap();
        let engine = Settings::default()
            .url(server.base())
            .api_key(Key::new(KEY).unwrap())
            .engine(|_| None)
            .unwrap();
        let rows: Vec<_> = engine
            .rows(&Recognize::new(["ENTITY"]).unwrap(), [Record::text(text)])
            .unwrap()
            .map(|row| serde_json::to_value(row.unwrap()).unwrap())
            .collect();
        let actual_pieces: Vec<&str> = rows[0]["detail"]["pieces"]
            .as_array()
            .unwrap()
            .iter()
            .map(|piece| piece["text"].as_str().unwrap())
            .collect();
        assert_eq!(actual_pieces, expected_pieces, "{text}");
        if text == ".,()" {
            assert_eq!(rows[0]["answer"], json!([]));
        }
    }

    // Trimming a low-confidence stray leading mark recomputes span support over remaining pieces.
    let server = Loopback::answering(|question| {
        let instructions = question["instructions"].as_str().unwrap();
        if question["criteria"].get("BEGIN").is_some() {
            let p = if instructions.contains("[[Rev]]") {
                [0.0, 0.0, 0.0, 0.0, 1.0]
            } else if instructions.contains("[[.]]") {
                [0.55, 0.0, 0.0, 0.0, 0.45]
            } else {
                [0.0, 0.0, 0.95, 0.0, 0.05]
            };
            json!({"type": "choice", "probabilities": {"BEGIN": p[0], "INSIDE": p[1], "END": p[2], "SINGLE": p[3], "OUT": p[4]}})
        } else {
            json!({"type": "choice", "probabilities": {"ENTITY": 1.0, "none of these": 0.0}})
        }
    })
    .unwrap();
    let engine = Settings::default()
        .url(server.base())
        .api_key(Key::new(KEY).unwrap())
        .engine(|_| None)
        .unwrap();
    let rows: Vec<_> = engine
        .rows(
            &Recognize::new(["ENTITY"]).unwrap(),
            [Record::text("Rev. Lin")],
        )
        .unwrap()
        .map(|row| serde_json::to_value(row.unwrap()).unwrap())
        .collect();
    let names = rows[0]["answer"].as_array().unwrap();
    assert_eq!(names.len(), 1, "{names:?}");
    assert_eq!(names[0]["text"], "Lin");
    let support = names[0]["probability"].as_f64().unwrap();
    assert!(
        (support - 0.95).abs() < 1e-12,
        "expected recomputed support 0.95 after trimming '.', got {support}"
    );
}
