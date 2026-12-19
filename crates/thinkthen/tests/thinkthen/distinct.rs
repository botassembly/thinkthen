#![cfg(test)]
//! Outside-in proofs for stateless whole-call deduplication (--distinct and --distinct-window).
use crate::loopback::{KEY, Loopback, Reply, Request};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;
use thinkthen::{Allowed, Code, Engine, Key, Language, OffsetUnit, Settings, Step};

fn loopback_engine(base: &str, batch: usize) -> Engine {
    Settings::default()
        .url(base)
        .api_key(Key::new(KEY).unwrap())
        .batch(batch.to_string().parse().unwrap())
        .engine(|_| None)
        .unwrap()
}

fn call_json(engine: &Engine, request: &Value) -> Result<Vec<Value>, thinkthen::Error> {
    let client = engine.clone();
    let mut call = thinkthen::call(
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

fn answered_all(request: &Request, noul: f64) -> Reply {
    let questions = request.json().unwrap()["questions"]
        .as_object()
        .unwrap()
        .clone();
    let answers: serde_json::Map<String, Value> = questions
        .into_iter()
        .map(|(id, q)| {
            let answer = if let Some(criteria) = q.get("criteria").and_then(Value::as_object) {
                let mut probs = serde_json::Map::new();
                for (i, label) in criteria.keys().enumerate() {
                    probs.insert(
                        label.clone(),
                        json!(if i == 0 {
                            0.9
                        } else {
                            0.1 / (criteria.len() - 1).max(1) as f64
                        }),
                    );
                }
                json!({"type": "choice", "probabilities": probs})
            } else {
                json!({"type": "noul", "noul": noul})
            };
            (id, answer)
        })
        .collect();
    Reply::json(200, &json!({"answers": answers}))
}

#[test]
fn skewed_duplicate_stream_flushes_without_deadlock_and_sends_one_ask() {
    // 1 slow first record + 10,000 duplicates with default batch=50:
    // must flush the partial batch before waiter backpressure, complete with
    // exactly 1 upstream request, and emit all 10,001 rows in strict order.
    let (arrived_tx, arrived_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    let server = Loopback::start(move |request| {
        let _ = arrived_tx.send(());
        let _ = release_rx
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(30));
        answered_all(request, 0.92)
    })
    .unwrap();

    let engine = loopback_engine(server.base(), 50);
    let request = json!({
        "operation": "ask",
        "distinct": "exact",
        "question": {"function": "decide", "question": "Relevant?"},
    });
    // Bound live retained bytes to 1 MiB to prove 10,000 duplicate records stay well below
    // the 128 MiB default budget via flush-before-wait backpressure.
    let client = engine.clone();
    let mut call = Allowed::default()
        .max_distinct_bytes(std::num::NonZeroUsize::new(1024 * 1024).unwrap())
        .call(
            &request.to_string(),
            move || Ok(client),
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap();

    let (done_tx, done_rx) = mpsc::channel();
    let releaser = std::thread::spawn(move || {
        // The first record must arrive on the server BEFORE input finishes, proving
        // the partial batch was flushed ahead of waiter backpressure (zero deadlock).
        arrived_rx
            .recv_timeout(Duration::from_secs(15))
            .expect("first record must be flushed before waiter backpressure stalls");
        let _ = release_tx.send(());
    });

    std::thread::spawn(move || {
        let mut sent = 0usize;
        let total = 10_001usize;
        let mut received = 0usize;
        let mut last_pos = 0u64;
        loop {
            match call.next_step().unwrap() {
                Step::NeedsInput => {
                    if sent < total {
                        call.send(thinkthen::Record::from_json(
                            &json!({"id": sent + 1, "text": "repeated clinical note"}).to_string(),
                        ))
                        .unwrap();
                        sent += 1;
                    } else {
                        call.end_input();
                    }
                }
                Step::Result(row) => {
                    let pos = row["position"].as_u64().unwrap();
                    assert_eq!(pos, last_pos + 1);
                    assert_eq!(row["id"].as_u64().unwrap(), pos);
                    assert_eq!(row["status"], "answered");
                    assert_eq!(row["answer"], true);
                    last_pos = pos;
                    received += 1;
                }
                Step::Finished => break,
                _ => unreachable!("unexpected step variant"),
            }
        }
        let _ = done_tx.send(received);
    });

    let received = done_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("skewed duplicate stream must not deadlock");
    releaser.join().unwrap();
    assert_eq!(received, 10_001);
    assert_eq!(server.count(), 1);
}

#[test]
fn dynamic_choose_and_annotate_dedup_keys_respect_disclosed_inputs_and_metadata_id() {
    let server = Loopback::start(|request| {
        let questions = request.json().unwrap()["questions"]
            .as_object()
            .unwrap()
            .clone();
        let answers: serde_json::Map<String, Value> = questions
            .into_iter()
            .map(|(id, q)| {
                let answer = if let Some(criteria) = q.get("criteria").and_then(Value::as_object) {
                    let mut probs = serde_json::Map::new();
                    for (i, label) in criteria.keys().enumerate() {
                        probs.insert(label.clone(), json!(if i == 0 { 0.9 } else { 0.05 }));
                    }
                    json!({"type": "choice", "probabilities": probs})
                } else {
                    let instructions = q["instructions"].as_str().unwrap_or("");
                    let p = if instructions.contains("urgent") {
                        0.9
                    } else {
                        0.1
                    };
                    json!({"type": "noul", "noul": p})
                };
                (id, answer)
            })
            .collect();
        Reply::json(200, &json!({"answers": answers}))
    })
    .unwrap();

    let engine = loopback_engine(server.base(), 1);

    // 1. Dynamic choose: same /text + different /candidates must NOT collide;
    //    same /text + same /candidates + different metadata id MUST deduplicate.
    let choose_rows = call_json(
        &engine,
        &json!({
            "operation": "ask",
            "distinct": "exact",
            "question": {
                "function": "choose",
                "question": "Which concept matches?",
                "field": "/text",
                "choices_field": "/candidates"
            },
            "records": [
                {"id": "r1", "text": "chest pain", "candidates": ["angina", "asthma"]},
                {"id": "r2", "text": "chest pain", "candidates": ["gerd", "ulcer"]},
                {"id": "r3", "text": "chest pain", "candidates": ["angina", "asthma"]}
            ]
        }),
    )
    .unwrap();
    assert_eq!(choose_rows.len(), 3);
    assert_eq!(choose_rows[0]["id"], "r1");
    assert_eq!(choose_rows[0]["answer"], "angina");
    assert_eq!(choose_rows[1]["id"], "r2");
    assert_eq!(choose_rows[1]["answer"], "gerd");
    assert_eq!(choose_rows[2]["id"], "r3");
    assert_eq!(choose_rows[2]["answer"], "angina");
    assert_eq!(
        server.count(),
        2,
        "records 1 and 3 deduplicate; record 2 differs in /candidates"
    );

    // 2. Selecting /id as evidence keeps /id in the dedup key (does NOT collide).
    let before = server.count();
    let id_evidence = call_json(
        &engine,
        &json!({
            "operation": "ask",
            "distinct": "exact",
            "question": {
                "function": "decide",
                "question": "Urgent?",
                "field": "/id"
            },
            "records": [
                {"id": "urgent-1", "text": "same"},
                {"id": "routine-2", "text": "same"},
                {"id": "urgent-1", "text": "same"}
            ]
        }),
    )
    .unwrap();
    assert_eq!(id_evidence.len(), 3);
    assert_eq!(id_evidence[0]["answer"], true);
    assert_eq!(id_evidence[1]["answer"], false);
    assert_eq!(id_evidence[2]["answer"], true);
    assert_eq!(server.count() - before, 2);

    // 3. Annotate with secondary fields: identical /text + different /note do NOT collide;
    //    identical (/text, /note) + different metadata id DO deduplicate.
    let before = server.count();
    let annotate_rows = call_json(
        &engine,
        &json!({
            "operation": "ask",
            "distinct": "exact",
            "question": {
                "function": "annotate",
                "questions": {
                    "main": {"function": "decide", "question": "Urgent?", "field": "/text"},
                    "side": {"function": "decide", "question": "Urgent?", "field": "/note"}
                }
            },
            "records": [
                {"id": 10, "text": "same", "note": "urgent note", "unused": "x"},
                {"id": 11, "text": "same", "note": "calm note", "unused": "x"},
                {"id": 12, "text": "same", "note": "urgent note", "unused": "y"}
            ]
        }),
    )
    .unwrap();
    assert_eq!(annotate_rows.len(), 3);
    assert_eq!(annotate_rows[0]["answer"]["side"]["answer"], true);
    assert_eq!(annotate_rows[1]["answer"]["side"]["answer"], false);
    assert_eq!(annotate_rows[2]["answer"]["side"]["answer"], true);
    assert_eq!(annotate_rows[2]["id"], 12);
    assert_eq!(
        server.count() - before,
        2,
        "annotate deduplicates identical disclosed fields while ignoring metadata id and unused fields"
    );
}

#[test]
fn annotate_row_with_failed_inner_field_is_never_cached_or_fanned_out() {
    // First call returns a malformed answer for one member of annotate (causing an inner
    // failed entry while the other member answers cleanly); second call succeeds for both.
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let server = Loopback::start(move |request| {
        let attempt = seen.fetch_add(1, Ordering::SeqCst);
        let questions = request.json().unwrap()["questions"]
            .as_object()
            .unwrap()
            .clone();
        let answers: serde_json::Map<String, Value> = questions
            .into_iter()
            .map(|(id, q)| {
                let instructions = q["instructions"].as_str().unwrap_or("");
                if attempt == 0 && instructions.contains("Second?") {
                    (id, json!({"type": "noul", "noul": "broken"}))
                } else {
                    (id, json!({"type": "noul", "noul": 0.9}))
                }
            })
            .collect();
        Reply::json(200, &json!({"answers": answers}))
    })
    .unwrap();

    let engine = loopback_engine(server.base(), 1);
    let rows = call_json(
        &engine,
        &json!({
            "operation": "ask",
            "distinct": "exact",
            "question": {
                "function": "annotate",
                "questions": {
                    "first": {"function": "decide", "question": "First?"},
                    "second": {"function": "decide", "question": "Second?"}
                }
            },
            "records": ["same text", "same text", "same text"]
        }),
    )
    .unwrap();
    assert_eq!(rows.len(), 3);
    // Row 1 has an inner failure in `second`.
    assert_eq!(rows[0]["status"], "answered");
    assert_eq!(rows[0]["answer"]["first"]["status"], "answered");
    assert_eq!(rows[0]["answer"]["second"]["status"], "failed");
    // Row 2 MUST NOT receive Row 1's cached failure: it must be re-evaluated and succeed!
    assert_eq!(rows[1]["status"], "answered");
    assert_eq!(rows[1]["answer"]["first"]["status"], "answered");
    assert_eq!(rows[1]["answer"]["second"]["status"], "answered");
    // Row 3 reuses Row 2's clean outcome without a third request.
    assert_eq!(rows[2]["status"], "answered");
    assert_eq!(rows[2]["answer"]["second"]["status"], "answered");
    assert_eq!(server.count(), 2);
}

#[test]
fn distinct_window_completes_within_fixed_memory_and_evicts_lru() {
    let server = Loopback::noul(0.9).unwrap();
    let engine = loopback_engine(server.base(), 1);
    // Window of 2 keys: A (miss, 1), B (miss, 2), A (hit! A becomes MRU, B is LRU),
    // C (miss, 3; evicts B), A (hit! still cached), B (miss, 4; was evicted).
    let rows = call_json(
        &engine,
        &json!({
            "operation": "ask",
            "distinct": 2,
            "question": {"function": "decide", "question": "Ready?"},
            "records": ["A", "B", "A", "C", "A", "B"]
        }),
    )
    .unwrap();
    assert_eq!(rows.len(), 6);
    assert!(rows.iter().all(|r| r["status"] == "answered"));
    assert_eq!(server.count(), 4);
}

#[test]
fn rank_with_distinct_is_refused_cleanly_on_operation_and_cli() {
    let server = Loopback::noul(0.9).unwrap();
    let engine = loopback_engine(server.base(), 10);
    let err = call_json(
        &engine,
        &json!({
            "operation": "ask",
            "distinct": "exact",
            "question": {
                "function": "rank",
                "question": "How urgent?",
                "levels": ["low", "high"]
            },
            "records": ["a", "b"]
        }),
    )
    .unwrap_err();
    assert_eq!(err.code(), Code::UsageQuestion);
    assert_eq!(server.count(), 0);

    #[cfg(feature = "command")]
    {
        use std::io::Write;
        use std::process::Stdio;
        let mut child = crate::support::command()
            .args([
                "rank",
                "How urgent?",
                "--level",
                "low",
                "--level",
                "high",
                "--distinct",
                "--from",
                "lines",
            ])
            .env("THINKTHEN_BASE_URL", server.base())
            .env("THINKTHEN_API_KEY", KEY)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(b"a\nb\n").unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty());
        assert_eq!(server.count(), 0);
    }
}

#[cfg(feature = "command")]
#[test]
fn cli_distinct_and_distinct_window_deduplicate_and_validate_flags() {
    use std::io::Write;
    use std::process::Stdio;

    let server = Loopback::noul(0.85).unwrap();
    let run_cli = |args: &[&str], input: &str| {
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

    // Exact --distinct deduplicates across records with different metadata ids.
    let input = "{\"id\":1,\"text\":\"dup\"}\n{\"id\":2,\"text\":\"dup\"}\n{\"id\":3,\"text\":\"other\"}\n{\"id\":4,\"text\":\"dup\"}\n";
    let out = run_cli(
        &[
            "decide",
            "Ready?",
            "--field",
            "/text",
            "--distinct",
            "--batch",
            "1",
            "--from",
            "jsonl",
            "--json",
        ],
        input,
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let lines: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(server.count(), 2);

    // --distinct-window works on CLI.
    let before = server.count();
    let out = run_cli(
        &[
            "decide",
            "Ready?",
            "--distinct-window",
            "1",
            "--batch",
            "1",
            "--from",
            "lines",
            "--json",
        ],
        "a\na\nb\na\n",
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(server.count() - before, 3);

    // Conflicting --distinct and --distinct-window or invalid values exit 2 with 0 requests.
    let before = server.count();
    for bad in [
        vec!["decide", "Ready?", "--distinct", "--distinct-window", "10"],
        vec!["decide", "Ready?", "--distinct-window", "0"],
        vec!["decide", "Ready?", "--distinct-window", "-5"],
    ] {
        let out = run_cli(&bad, "a\n");
        assert_eq!(out.status.code(), Some(2), "{bad:?}: {out:?}");
        assert!(out.stdout.is_empty());
    }
    assert_eq!(server.count(), before);
}

#[test]
fn serving_mode_accepts_window_and_exact_distinct() {
    let server = Loopback::noul(0.9).unwrap();
    let engine = loopback_engine(server.base(), 1);
    let request = json!({
        "operation": "ask",
        "distinct": "window",
        "question": {"function": "decide", "question": "Ready?"},
        "records": ["dup", "dup", "dup"]
    });
    let client = engine.clone();
    let mut call = Allowed::serving()
        .call(
            &request.to_string(),
            move || Ok(client),
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap();
    call.end_input();
    let mut count = 0;
    while let Step::Result(_) = call.next_step().unwrap() {
        count += 1;
    }
    assert_eq!(count, 3);
    assert_eq!(server.count(), 1);
}

#[test]
fn exact_distinct_overflow_preserves_emitted_rows_reports_diagnostics_and_sends_zero_more() {
    use std::num::NonZeroUsize;

    // 1. Key-limit overflow: 3 keys allowed, 6 distinct records sent (batch=1).
    let server = Loopback::noul(0.9).unwrap();
    let engine = loopback_engine(server.base(), 1);
    let request = json!({
        "operation": "ask",
        "distinct": "exact",
        "question": {"function": "decide", "question": "Ready?"},
        "records": ["k1", "k2", "k3", "k4", "k5", "k6"]
    });
    let client = engine.clone();
    let mut call = Allowed::default()
        .max_distinct_keys(NonZeroUsize::new(3).unwrap())
        .call(
            &request.to_string(),
            move || Ok(client),
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap();
    call.end_input();
    let mut emitted = Vec::new();
    let mut err = None;
    loop {
        match call.next_step() {
            Ok(Step::Result(row)) => emitted.push(row),
            Ok(Step::NeedsInput) => call.end_input(),
            Ok(Step::Finished) => break,
            Ok(_) => unreachable!("unexpected step variant"),
            Err(error) => {
                err = Some(error);
                break;
            }
        }
    }
    assert_eq!(emitted.len(), 3, "already-emitted rows must be preserved");
    assert_eq!(
        emitted
            .iter()
            .map(|r| r["position"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    let err = err.expect("exact key overflow must return an error");
    assert_eq!(err.code(), Code::LocalAccounting);
    let msg = err.message();
    assert!(msg.contains("max_distinct_keys"), "{msg}");
    assert!(msg.contains("3"), "{msg}");
    assert!(msg.contains("1..=3"), "{msg}");
    assert!(msg.contains("no further requests sent"), "{msg}");
    assert_eq!(
        server.count(),
        3,
        "zero further requests sent after overflow"
    );

    // 2. Byte-limit overflow: tight retained-byte budget on exact mode vs window mode.
    let before = server.count();
    let long_a = format!("a {}", "x".repeat(400));
    let long_b = format!("b {}", "y".repeat(400));
    let long_c = format!("c {}", "z".repeat(400));
    let req_bytes = json!({
        "operation": "ask",
        "distinct": "exact",
        "question": {"function": "tag", "question": "Labels?", "labels": ["alpha", "beta", "gamma", "delta"]},
        "records": [long_a, long_b, long_c]
    });
    let client = engine.clone();
    let mut call = Allowed::default()
        .max_distinct_bytes(NonZeroUsize::new(1_200).unwrap())
        .call(
            &req_bytes.to_string(),
            move || Ok(client),
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap();
    call.end_input();
    let mut emitted_bytes = Vec::new();
    let mut byte_err = None;
    loop {
        match call.next_step() {
            Ok(Step::Result(row)) => emitted_bytes.push(row),
            Ok(Step::NeedsInput) => call.end_input(),
            Ok(Step::Finished) => break,
            Ok(_) => unreachable!("unexpected step variant"),
            Err(error) => {
                byte_err = Some(error);
                break;
            }
        }
    }
    let byte_err = byte_err.expect("exact byte overflow must return an error");
    assert_eq!(byte_err.code(), Code::LocalAccounting);
    assert!(
        byte_err.message().contains("max_retained_bytes"),
        "{}",
        byte_err.message()
    );
    assert!(
        server.count() - before < 3,
        "byte overflow must stop before sending all records"
    );

    // 3. Window mode with the same tight byte cap completes cleanly without failing.
    let req_window = json!({
        "operation": "ask",
        "distinct": "window",
        "question": {"function": "tag", "question": "Labels?", "labels": ["alpha", "beta", "gamma", "delta"]},
        "records": [
            format!("a {}", "x".repeat(400)),
            format!("b {}", "y".repeat(400)),
            format!("c {}", "z".repeat(400)),
        ]
    });
    let client = engine.clone();
    let mut call = Allowed::default()
        .max_distinct_bytes(NonZeroUsize::new(1_200).unwrap())
        .call(
            &req_window.to_string(),
            move || Ok(client),
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap();
    call.end_input();
    let mut window_rows = Vec::new();
    loop {
        match call.next_step().unwrap() {
            Step::Result(row) => window_rows.push(row),
            Step::NeedsInput => call.end_input(),
            Step::Finished => break,
            _ => unreachable!("unexpected step variant"),
        }
    }
    assert_eq!(window_rows.len(), 3);
    assert!(window_rows.iter().all(|r| r["status"] == "answered"));
}

#[test]
fn image_records_deduplicate_by_image_sha256() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    let png_a = STANDARD.encode([0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3]);
    let png_b = STANDARD.encode([0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 9, 8, 7]);
    let server = Loopback::noul(0.9).unwrap();
    let engine = loopback_engine(server.base(), 1);
    let rows = call_json(
        &engine,
        &json!({
            "operation": "ask",
            "distinct": "exact",
            "question": {"function": "decide", "question": "Shows chart?"},
            "image_records": [png_a, png_b, png_a]
        }),
    )
    .unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|r| r["status"] == "answered"));
    assert_eq!(
        server.count(),
        2,
        "identical images must deduplicate by SHA-256 while distinct images do not collide"
    );
}

#[test]
fn exhausted_permits_with_slow_first_chunk_failure_does_not_deadlock() {
    // Chunk 0 is held while chunks 1..=15 fill the entire 16-permit reorder window
    // and the producer blocks on permits.recv() for chunk 16. When chunk 0 then fails
    // with HTTP 401, collect_distinct must return immediately and drop permits/output
    // so the call terminates promptly with backend.auth instead of deadlocking.
    let fast_answered = Arc::new(AtomicUsize::new(0));
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_tx = Mutex::new(Some(release_tx));
    let release_rx = Mutex::new(release_rx);
    let fast_for_server = fast_answered.clone();
    let server = Loopback::start(move |request| {
        let body = request.json().unwrap().to_string();
        if body.contains("slow-chunk-0") {
            let _ = release_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10));
            return Reply::json(401, &json!({"error": {"message": "unauthorized"}}));
        }
        let done = fast_for_server.fetch_add(1, Ordering::SeqCst) + 1;
        if done >= 15
            && let Some(tx) = release_tx.lock().unwrap().take()
        {
            let _ = tx.send(());
        }
        answered_all(request, 0.9)
    })
    .unwrap();

    let engine = loopback_engine(server.base(), 1);
    let mut records = vec![json!("slow-chunk-0")];
    for i in 1..=24 {
        records.push(json!(format!("fast-chunk-{i}")));
    }
    let request = json!({
        "operation": "ask",
        "distinct": "exact",
        "question": {"function": "decide", "question": "Relevant?"},
        "records": records
    });

    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = call_json(&engine, &request);
        let _ = done_tx.send(result);
    });

    let result = done_rx
        .recv_timeout(Duration::from_secs(15))
        .expect("distinct call must not deadlock when permits are exhausted on failure");
    let err = result.expect_err("slow chunk 0 HTTP 401 must fail the call");
    assert_eq!(err.code(), Code::BackendStatus, "got {}", err.message());
    assert_eq!(err.http_status(), Some(401), "got {}", err.message());
}

#[test]
fn whole_call_auth_error_on_later_chunk_is_not_masked_as_internal_bug() {
    // When one worker fails with HTTP 401 and another worker skips an earlier queued
    // chunk (returning an empty row list), collect_distinct must surface backend.auth
    // rather than Code::InternalBug.
    for round in 0..5 {
        let (auth_seen_tx, auth_seen_rx) = mpsc::channel::<()>();
        let auth_seen_tx = Mutex::new(Some(auth_seen_tx));
        let auth_seen_rx = Mutex::new(auth_seen_rx);
        let server = Loopback::start(move |request| {
            let body = request.json().unwrap().to_string();
            if body.contains("ok-record-0") {
                let _ = auth_seen_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5));
                answered_all(request, 0.9)
            } else if body.contains("ok-record-") {
                answered_all(request, 0.9)
            } else {
                if let Some(tx) = auth_seen_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                Reply::json(401, &json!({"error": {"message": "unauthorized"}}))
            }
        })
        .unwrap();

        let engine = loopback_engine(server.base(), 1);
        let mut records = Vec::new();
        for i in 0..3 {
            records.push(json!(format!("ok-record-{i}")));
        }
        for i in 3..16 {
            records.push(json!(format!("auth-fail-{i}")));
        }
        let request = json!({
            "operation": "ask",
            "distinct": "exact",
            "question": {"function": "decide", "question": "Relevant?"},
            "records": records
        });
        let err =
            call_json(&engine, &request).expect_err("HTTP 401 on later chunk must fail the call");
        assert_eq!(
            err.code(),
            Code::BackendStatus,
            "round {round} masked auth failure as {:?}: {}",
            err.code(),
            err.message()
        );
        assert_eq!(
            err.http_status(),
            Some(401),
            "round {round} lost HTTP 401 status: {}",
            err.message()
        );
    }
}

#[test]
fn exact_mode_near_byte_cap_handles_inflight_duplicate_burst_without_spurious_overflow() {
    // Fill exact cache to ~70-80% of max_distinct_bytes with 3 distinct keys, then
    // hold a 4th key in flight while streaming a burst of 20 duplicates. Exact mode
    // must drain instead of overshooting retained bytes or failing with a spurious
    // DistinctOverflow::Bytes.
    let (leader_arrived_tx, leader_arrived_rx) = mpsc::channel::<()>();
    let (dup_sent_tx, dup_sent_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let leader_arrived_tx = Mutex::new(Some(leader_arrived_tx));
    let release_rx = Mutex::new(release_rx);
    let server = Loopback::start(move |request| {
        let body = request.json().unwrap().to_string();
        if body.contains("leader-4") {
            if let Some(tx) = leader_arrived_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let _ = release_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10));
        }
        answered_all(request, 0.9)
    })
    .unwrap();

    let releaser = std::thread::spawn(move || {
        leader_arrived_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("leader-4 must arrive on server");
        dup_sent_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("first duplicate must be sent while leader-4 is in flight");
        let _ = release_tx.send(());
    });

    let engine = loopback_engine(server.base(), 1);
    let pad = "x".repeat(160);
    let mut inputs = vec![
        format!("seed-1 {pad}"),
        format!("seed-2 {pad}"),
        format!("seed-3 {pad}"),
    ];
    for _ in 0..21 {
        inputs.push(format!("leader-4 {pad}"));
    }
    let request = json!({
        "operation": "ask",
        "distinct": "exact",
        "question": {"function": "tag", "question": "Labels?", "labels": ["alpha", "beta", "gamma", "delta"]},
    });
    let client = engine.clone();
    let mut call = Allowed::default()
        .max_distinct_bytes(std::num::NonZeroUsize::new(2_800).unwrap())
        .call(
            &request.to_string(),
            move || Ok(client),
            Language::Rust,
            OffsetUnit::Utf8,
        )
        .unwrap();
    let mut sent = 0usize;
    let mut dup_notified = false;
    let mut rows = Vec::new();
    loop {
        match call.next_step().unwrap_or_else(|error| {
            panic!(
                "duplicate burst near exact byte cap must not spuriously overflow: {}",
                error.message()
            )
        }) {
            Step::NeedsInput => {
                if sent < inputs.len() {
                    call.send(thinkthen::Record::text(&inputs[sent])).unwrap();
                    sent += 1;
                    if sent == 5 && !dup_notified {
                        dup_notified = true;
                        let _ = dup_sent_tx.send(());
                    }
                } else {
                    call.end_input();
                }
            }
            Step::Result(row) => rows.push(row),
            Step::Finished => break,
            _ => unreachable!("unexpected step variant"),
        }
    }
    releaser.join().unwrap();
    assert_eq!(rows.len(), 24);
    assert!(rows.iter().all(|r| r["status"] == "answered"));
    assert_eq!(
        server.count(),
        4,
        "only the 4 distinct keys should hit the backend"
    );
}
