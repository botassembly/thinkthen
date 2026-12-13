#![cfg(test)]
//! Request allowances through the public client and its terminal stream outcome.
use crate::loopback;
use loopback::{KEY, Loopback, Reply, Request};
use serde_json::{Value, json};
use std::sync::{
    Arc, Barrier, Mutex,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};
use std::time::Duration;
use thinkthen::{BackendName, Code, Decide, Engine, Error, Key, Record, Retry, Settings};

fn settings(base: &str, limit: u64) -> Settings {
    Settings::default()
        .url(base)
        .api_key(Key::new(KEY).unwrap())
        .max_requests(Some(limit))
}
fn run(engine: &Engine, texts: &[&str]) -> Result<Vec<Value>, Error> {
    engine
        .rows(
            &Decide::new("Relevant?").unwrap(),
            texts
                .iter()
                .map(|text| Record::text(*text))
                .collect::<Vec<_>>(),
        )?
        .map(|row| row.map(|row| serde_json::to_value(row).unwrap()))
        .collect()
}
fn answered(request: &Request) -> Reply {
    let answers: serde_json::Map<String, Value> = request.json().unwrap()["questions"]
        .as_object()
        .unwrap()
        .keys()
        .map(|key| (key.clone(), json!({"type":"noul","noul":0.9})))
        .collect();
    Reply::json(200, &json!({"answers":answers}))
}

#[test]
fn zero_refuses_remote_work_but_stub_needs_no_allowance_and_exact_boundary_completes() {
    let server = Loopback::noul(0.9).unwrap();
    let zero = settings(server.base(), 0).engine(|_| None).unwrap();
    assert_eq!(
        run(&zero, &["one"]).unwrap_err().code(),
        Code::LocalRequestLimit
    );
    assert_eq!(server.count(), 0);
    assert_eq!(zero.settled_usage().attempts, 0);
    let stub = Settings::default()
        .with_backend(BackendName::Stub)
        .max_requests(Some(0))
        .engine(|_| None)
        .unwrap();
    assert_eq!(run(&stub, &["one", "two"]).unwrap().len(), 2);
    assert_eq!(stub.usage().attempts, 0);
    let exact = settings(server.base(), 1).engine(|_| None).unwrap();
    let rows = run(&exact, &["one", "two"]).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row["status"] == "answered"));
    assert_eq!(server.count(), 1);
    assert_eq!(exact.settled_usage().attempts, 1);
    assert_eq!(
        run(&exact, &["three"]).unwrap_err().code(),
        Code::LocalRequestLimit
    );
    assert_eq!(server.count(), 1);
}

#[test]
fn allowance_is_atomic_across_concurrent_calls_on_clones() {
    let server = Loopback::noul(0.9).unwrap();
    let engine = settings(server.base(), 3).engine(|_| None).unwrap();
    let barrier = Arc::new(Barrier::new(9));
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let engine = engine.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                run(&engine, &["record"])
            })
        })
        .collect();
    barrier.wait();
    let mut successes = 0;
    let mut exhausted = 0;
    for worker in workers {
        match worker.join().unwrap() {
            Ok(rows) => {
                assert_eq!(rows.len(), 1);
                successes += 1;
            }
            Err(error) => {
                assert_eq!(error.code(), Code::LocalRequestLimit);
                exhausted += 1;
            }
        }
    }
    assert_eq!((successes, exhausted), (3, 5));
    assert_eq!(server.count(), 3);
    assert_eq!(engine.settled_usage().attempts, 3);
    let independent = settings(server.base(), 1).engine(|_| None).unwrap();
    assert_eq!(run(&independent, &["another"]).unwrap().len(), 1);
    assert_eq!(server.count(), 4);
}

#[test]
fn exhaustion_after_the_last_answer_is_one_terminal_error_not_failed_rows_or_successful_eof() {
    // No record after the first is read until its request has arrived, so the first takes
    // the allowance and every later record is refused after the last answer.
    let (arrived, arrival) = mpsc::channel();
    let server = Loopback::start(move |request| {
        let _ = arrived.send(());
        answered(request)
    })
    .unwrap();
    let engine = settings(server.base(), 1)
        .batch("1".parse().unwrap())
        .engine(|_| None)
        .unwrap();
    let records = (0..20).map(move |index| {
        if index == 1 {
            let _ = arrival.recv_timeout(Duration::from_secs(60));
        }
        Record::text(format!("record {index}"))
    });
    let rows: Vec<_> = engine
        .rows(&Decide::new("Relevant?").unwrap(), records)
        .unwrap()
        .collect();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(
        rows[0].as_ref().unwrap().status(),
        thinkthen::Status::Answered
    );
    assert_eq!(
        rows[1].as_ref().unwrap_err().code(),
        Code::LocalRequestLimit
    );
    assert_eq!(server.count(), 1);
    assert_eq!(engine.settled_usage().attempts, 1);
}

/// What a caller sees of each row, position, status and failure code, or the call's error.
type Seen = Result<(u64, thinkthen::Status, Option<Code>), Code>;
fn seen<T>(row: Result<thinkthen::Row<Decide, T>, Error>) -> Seen {
    row.map(|row| (row.position(), row.status(), row.error().map(Error::code)))
        .map_err(|error| error.code())
}
/// Runs `body` on its own thread and waits a minute for it, so a build that waits for the
/// caller's input to close fails the test instead of hanging it.
fn with_input_open<T: Send + 'static>(body: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, result) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(body());
    });
    result
        .recv_timeout(Duration::from_secs(60))
        .expect("the call ends while its input is still open")
}

#[test]
fn an_open_stream_gets_the_refusal_without_closing_its_input() {
    use thinkthen::Status::Answered;
    for (limit, expected) in [
        (0, vec![Err(Code::LocalRequestLimit)]),
        (
            1,
            vec![Ok((1, Answered, None)), Err(Code::LocalRequestLimit)],
        ),
    ] {
        let server = Loopback::noul(0.9).unwrap();
        let engine = settings(server.base(), limit)
            .batch("2".parse().unwrap())
            .engine(|_| None)
            .unwrap();
        let call = engine.open(&Decide::new("Relevant?").unwrap()).unwrap();
        let sender = call.sender();
        let mut rows = call.rows();
        let client = engine.clone();
        let (rows, ended, attempts, input_refused) = with_input_open(move || {
            // The caller sends the next record only after the last one's result, so its
            // input stays open throughout, and a batch of two is never full.
            let mut seen_rows = Vec::new();
            for text in ["first", "second"] {
                if sender.send(Record::text(text)).is_err() {
                    break;
                }
                let Some(row) = rows.next().map(seen) else {
                    break;
                };
                let failed = row.is_err();
                seen_rows.push(row);
                if failed {
                    break;
                }
            }
            let ended = rows.next().is_none();
            // Every thread of the call has ended, with the sender still held.
            let attempts = client.settled_usage().attempts;
            let input_refused = sender.send(Record::text("third")).is_err();
            drop(sender);
            (seen_rows, ended, attempts, input_refused)
        });
        assert_eq!(rows, expected, "allowance {limit}");
        assert!(ended && input_refused, "allowance {limit}");
        assert_eq!((attempts, server.count() as u64), (limit, limit));
    }
}

#[test]
fn exhaustion_before_a_later_answer_fails_each_refused_record_and_keeps_the_answer() {
    // The first record's request fails with a retried 503 only once the second record's
    // request has arrived, so the second takes the last of two requests and the first's
    // retry is refused, out of input order, while the second's answer is in flight.
    let (arrived, arrival) = mpsc::channel();
    let arrival = Mutex::new(arrival);
    let server = Loopback::start(move |request| {
        if request.json().unwrap().to_string().contains("first") {
            let _ = arrival
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(60));
            Reply::json(503, &json!({}))
        } else {
            let _ = arrived.send(());
            answered(request)
        }
    })
    .unwrap();
    let engine = settings(server.base(), 2)
        .batch("1".parse().unwrap())
        .retry(Retry::new(1, Duration::ZERO, Duration::from_secs(5)).unwrap())
        .engine(|_| None)
        .unwrap();
    let call = engine.open(&Decide::new("Relevant?").unwrap()).unwrap();
    let sender = call.sender();
    let rows = call.rows();
    let rows: Vec<_> = with_input_open(move || {
        sender.send(Record::text("first")).unwrap();
        sender.send(Record::text("second")).unwrap();
        let rows: Vec<Seen> = rows.map(seen).collect();
        drop(sender);
        rows
    });
    // The refused record fails in its place, the paid answer is kept, then the call ends.
    assert_eq!(
        rows,
        vec![
            Ok((1, thinkthen::Status::Failed, Some(Code::LocalRequestLimit))),
            Ok((2, thinkthen::Status::Answered, None)),
            Err(Code::LocalRequestLimit),
        ]
    );
    assert_eq!(server.count(), 2);
    assert_eq!(engine.settled_usage().attempts, 2);
}

#[test]
fn status_retries_spend_the_same_allowance() {
    for limit in [1, 2] {
        let seen = Arc::new(AtomicUsize::new(0));
        let count = seen.clone();
        let server = Loopback::start(move |request| {
            if count.fetch_add(1, Ordering::SeqCst) == 0 {
                Reply::json(503, &json!({}))
            } else {
                answered(request)
            }
        })
        .unwrap();
        let engine = settings(server.base(), limit)
            .retry(Retry::new(1, Duration::ZERO, Duration::from_secs(5)).unwrap())
            .engine(|_| None)
            .unwrap();
        let result = run(&engine, &["record"]);
        if limit == 1 {
            assert_eq!(result.unwrap_err().code(), Code::LocalRequestLimit);
        } else {
            assert_eq!(result.unwrap().len(), 1);
        }
        assert_eq!(server.count() as u64, limit);
        let usage = engine.settled_usage();
        assert_eq!(usage.attempts, limit);
        assert_eq!(usage.status_retries, limit - 1);
    }
}

#[test]
fn a_split_request_keeps_the_records_its_answered_half_finished() {
    let server = Loopback::start(|request| {
        if request.json().unwrap()["questions"]
            .as_object()
            .unwrap()
            .len()
            > 4
        {
            Reply::json(413, &json!({}))
        } else {
            answered(request)
        }
    })
    .unwrap();
    // Three records ask three questions each, nine in one request. It is too large; its
    // first half, the first record's three questions and the second's first, is answered,
    // and the allowance refuses the second half without sending it. The second record was
    // answered only in part, so it is unfinished, as the third is.
    let engine = settings(server.base(), 2).engine(|_| None).unwrap();
    let form = serde_json::from_value::<thinkthen::Annotate>(json!({"questions": {
        "ready": {"function": "decide", "question": "Ready?"},
        "paid": {"function": "decide", "question": "Paid?"},
        "sent": {"function": "decide", "question": "Sent?"},
    }}))
    .unwrap();
    let rows: Vec<_> = engine
        .rows(&form, ["one", "two", "three"].map(Record::text))
        .unwrap()
        .map(|row| {
            row.map(|row| (row.position(), row.status(), row.error().map(Error::code)))
                .map_err(|error| error.code())
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            Ok((1, thinkthen::Status::Answered, None)),
            Err(Code::LocalRequestLimit),
        ]
    );
    assert_eq!(server.count(), 2);
    assert_eq!(engine.settled_usage().attempts, 2);
}

#[test]
fn a_refused_later_round_keeps_the_records_an_earlier_round_finished() {
    // "Ada joined Acme" needs three rounds: names, their kinds, then the pair. "Quiet
    // day" names no one, so its first round finishes it. The allowance of two refuses
    // the first record's last round.
    let server = Loopback::answering(|question| {
        let words = question["instructions"].as_str().unwrap();
        if question["criteria"].get("BEGIN").is_some() {
            let named = words.contains("[[Ada]]") || words.contains("[[Acme]]");
            let (single, out) = if named { (1.0, 0.0) } else { (0.0, 1.0) };
            json!({"type":"choice","probabilities":{"BEGIN":0.0,"INSIDE":0.0,"END":0.0,"SINGLE":single,"OUT":out}})
        } else if let Some(kinds) = question["criteria"].as_object() {
            let wanted = if words.contains("[[Acme]]") {
                "company"
            } else {
                "person"
            };
            let probabilities: serde_json::Map<String, Value> = kinds
                .keys()
                .map(|kind| (kind.clone(), json!(if kind == wanted { 1.0 } else { 0.0 })))
                .collect();
            json!({"type":"choice","probabilities":probabilities})
        } else {
            json!({"type":"noul","noul":0.9})
        }
    })
    .unwrap();
    let engine = settings(server.base(), 2).engine(|_| None).unwrap();
    let question = thinkthen::Relate::new(vec![
        thinkthen::RelationRule::new("person", "company", "works_for").unwrap(),
    ])
    .unwrap();
    let rows: Vec<_> = engine
        .rows(
            &question,
            ["Ada joined Acme", "Quiet day"].map(Record::text),
        )
        .unwrap()
        .map(|row| {
            row.map(|row| (row.position(), row.status(), row.error().map(Error::code)))
                .map_err(|error| error.code())
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            Ok((1, thinkthen::Status::Failed, Some(Code::LocalRequestLimit))),
            Ok((2, thinkthen::Status::Answered, None)),
            Err(Code::LocalRequestLimit),
        ]
    );
    assert_eq!(server.count(), 2);
    assert_eq!(engine.settled_usage().attempts, 2);
}

#[test]
fn settings_admit_unsigned_integers_and_do_not_inherit_a_hidden_environment_cap() {
    for invalid in ["-1", "1.0", "true", "\"1\""] {
        assert!(Settings::from_json(&format!("{{\"max_requests\":{invalid}}}")).is_err());
    }
    assert_eq!(
        Settings::from_json("{\"max_requests\":0}")
            .unwrap()
            .request_limit(),
        Some(0)
    );
    let engine = Settings::default()
        .with_backend(BackendName::Stub)
        .engine(|name| {
            assert_ne!(name, "THINKTHEN_MAX_REQUESTS");
            None
        })
        .unwrap();
    assert_eq!(engine.resolved_settings().request_limit(), None);
}

#[test]
fn stale_connection_resends_require_another_reservation() {
    for limit in [2, 3] {
        let peer = loopback::ClosingPeer::start(loopback::CloseAt::Reused).unwrap();
        let engine = settings(peer.base(), limit).engine(|_| None).unwrap();
        assert_eq!(run(&engine, &["first"]).unwrap().len(), 1);
        let second = run(&engine, &["second"]);
        if limit == 2 {
            assert_eq!(second.unwrap_err().code(), Code::LocalRequestLimit);
        } else {
            assert_eq!(second.unwrap().len(), 1);
        }
        assert_eq!(peer.finish().unwrap() as u64, limit);
        let usage = engine.settled_usage();
        assert_eq!(usage.attempts, limit);
        assert_eq!(usage.connection_retries, limit - 2);
    }
}

#[test]
fn dependent_recognition_rounds_share_the_client_allowance() {
    for limit in [1, 2] {
        let server=Loopback::answering(|question| {
            if question["criteria"].get("BEGIN").is_some() {
                json!({"type":"choice","probabilities":{"BEGIN":0.0,"INSIDE":0.0,"END":0.0,"SINGLE":1.0,"OUT":0.0}})
            } else {json!({"type":"choice","probabilities":{"person":1.0,"none of these":0.0}})}
        }).unwrap();
        let engine = settings(server.base(), limit).engine(|_| None).unwrap();
        let result = engine.run(&thinkthen::Recognize::new(["person"]).unwrap(), "Ada");
        if limit == 1 {
            assert_eq!(result.unwrap_err().code(), Code::LocalRequestLimit);
        } else {
            assert_eq!(result.unwrap().into_answer().unwrap().len(), 1);
        }
        assert_eq!(server.count() as u64, limit);
        assert_eq!(engine.settled_usage().attempts, limit);
    }
}
