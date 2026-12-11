#![cfg(test)]
#![allow(unsafe_code, reason = "drive the general call through its C functions")]
//! The general call through the shared C interface every language loads:
//! requests, records, results and errors all cross as JSON.
#[path = "../../../thinkthen/tests/shared_cases/mod.rs"]
mod shared_cases;

use loopback::{HeldReply, KEY, Loopback};
use serde_json::{Value, json};
use shared_cases::{compare, compare_operation, operation_cases, read, runs};
use std::path::Path;
use std::ptr;
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};
use thinkthen_ffi::*;

/// The wait each timed read in these tests asks for.
const LIMIT: u32 = 50;

/// The JSON a buffer holds; the buffer is freed, twice, which is safe.
fn take(buffer: &mut Buffer) -> Value {
    assert!(!buffer.data.is_null());
    // SAFETY: the library wrote len readable bytes at data.
    let value =
        serde_json::from_slice(unsafe { std::slice::from_raw_parts(buffer.data, buffer.len) })
            .unwrap();
    // SAFETY: the buffer is the library's and is read no more.
    unsafe {
        thinkthen_buffer_free(buffer);
        thinkthen_buffer_free(buffer);
    }
    assert!(buffer.data.is_null());
    value
}

/// A failure's code and its error JSON, checked against the committed schema.
fn failure(status: i32, error: &mut Buffer) -> (i32, Value) {
    assert!(status < 0, "{status}");
    let error = take(error);
    let schema =
        read(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/error-report.schema.json"));
    let validator = jsonschema::validator_for(&schema).unwrap();
    validator
        .validate(&error)
        .unwrap_or_else(|problem| panic!("{problem}: {error}"));
    let code = thinkthen::Code::ALL
        .iter()
        .find(|code| code.as_str() == error["code"])
        .unwrap();
    assert_eq!(status, -code.abi(), "{error}");
    (status, error)
}

fn open_client(options: &Value) -> Result<*mut ClientHandle, (i32, Value)> {
    let options = options.to_string();
    let (mut client, mut error) = (ptr::null_mut(), Buffer::default());
    // SAFETY: counted input and exclusive outputs live until return.
    let status = unsafe {
        thinkthen_general_client_open(options.as_ptr(), options.len(), &mut client, &mut error)
    };
    if status == 0 {
        assert!(error.data.is_null());
        Ok(client)
    } else {
        assert!(client.is_null());
        Err(failure(status, &mut error))
    }
}

fn stub(language: &str) -> *mut ClientHandle {
    open_client(&json!({"settings": {"backend": "stub"}, "language": language, "offsets": "utf8"}))
        .unwrap()
}

fn open(client: *const ClientHandle, request: &str) -> Result<*mut GeneralHandle, (i32, Value)> {
    let (mut call, mut error) = (ptr::null_mut(), Buffer::default());
    // SAFETY: client is NULL or live; counted input and exclusive outputs live until return.
    let status = unsafe {
        thinkthen_general_open(
            client,
            request.as_ptr(),
            request.len(),
            &mut call,
            &mut error,
        )
    };
    if status == 0 {
        Ok(call)
    } else {
        assert!(call.is_null());
        Err(failure(status, &mut error))
    }
}

/// One read: a result, input wanted, the end, or an error.
fn next(call: *mut GeneralHandle) -> Result<Option<Value>, (i32, Value)> {
    let (mut result, mut error) = (Buffer::default(), Buffer::default());
    // SAFETY: this thread alone drives the live call; outputs are exclusive.
    let status = unsafe { thinkthen_general_next(call, &mut result, &mut error) };
    outcome(status, &mut result, &mut error)
}

/// One read that waits at most `limit` milliseconds, and how long it took; "not yet" is
/// `Err((THINKTHEN_PENDING, Null))`.
fn next_within(
    call: *mut GeneralHandle,
    limit: u32,
) -> (Duration, Result<Option<Value>, (i32, Value)>) {
    let (mut result, mut error) = (Buffer::default(), Buffer::default());
    let begun = Instant::now();
    // SAFETY: this thread alone drives the live call; outputs are exclusive.
    let status = unsafe { thinkthen_general_next_within(call, limit, &mut result, &mut error) };
    let took = begun.elapsed();
    (took, outcome(status, &mut result, &mut error))
}

/// A read's status and outputs as a result, input wanted or not yet, the end, or an error.
fn outcome(
    status: i32,
    result: &mut Buffer,
    error: &mut Buffer,
) -> Result<Option<Value>, (i32, Value)> {
    match status {
        0 => Ok(Some(take(result))),
        1 => Ok(None),
        2 | 3 => {
            assert!(result.data.is_null() && error.data.is_null());
            Err((status, Value::Null))
        }
        status => {
            assert!(result.data.is_null());
            Err(failure(status, error))
        }
    }
}

/// Every result until the end, and the error that ended the call, if one did.
fn drain(call: *mut GeneralHandle) -> (Vec<Value>, Option<Value>) {
    let mut results = Vec::new();
    loop {
        match next(call) {
            Ok(Some(result)) => results.push(result),
            Ok(None) => return (results, None),
            Err((status, error)) => {
                // A call's error repeats, except a kept-only filter's, which ends it.
                let again = next(call).map_err(|(status, _)| status);
                assert!(again == Err(status) || again == Ok(None), "{error}");
                return (results, Some(error));
            }
        }
    }
}

fn send(call: *mut GeneralHandle, record: &[u8]) -> i32 {
    // SAFETY: this thread alone drives the live call; the record is counted.
    unsafe { thinkthen_general_send(call, record.as_ptr(), record.len(), ptr::null_mut()) }
}

#[test]
fn the_shared_cases_give_their_rows_and_errors_through_the_c_general_call() {
    let mut failures = Vec::new();
    let mut identities = std::collections::BTreeMap::new();
    for run in runs() {
        let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let server = Loopback::case(&run.case).unwrap();
            let mut settings = run.client.clone();
            settings["url"] = json!(server.base());
            settings["api_key"] = json!(KEY);
            let options = json!({"settings": settings, "language": "c", "offsets": "code_points"});
            let (results, error) = match open_client(&options).and_then(|client| {
                let call = open(client, &run.request());
                // SAFETY: a call outlives the client it was opened from.
                unsafe { thinkthen_client_free(client) };
                call
            }) {
                Err((_, error)) => (Vec::new(), Some(error)),
                Ok(call) => {
                    // SAFETY: the call is live until it is freed below.
                    unsafe {
                        if run.case["cancelled"] == true {
                            thinkthen_general_cancel(call);
                        }
                        thinkthen_general_end_input(call);
                    }
                    let drained = drain(call);
                    // SAFETY: every use of the call has returned.
                    unsafe { thinkthen_general_free(call) };
                    drained
                }
            };
            let error = error.map(|error| {
                // Only a kept-only filter ends in a record's error, and it carries the failed rows.
                if error["class"] == "record" {
                    let failed = error["failed"].as_array().unwrap();
                    assert!(
                        !failed.is_empty() && failed.iter().all(|row| row["status"] == "failed")
                    );
                }
                let status = error["http_status"].as_u64().map(|status| status as u16);
                (
                    error["code"].as_str().unwrap().to_owned(),
                    Some(error["class"].as_str().unwrap().to_owned()),
                    Some(status),
                )
            });
            let paths = server
                .requests()
                .into_iter()
                .map(|sent| sent.path)
                .collect();
            let identity = identities.entry(run.case["name"].to_string()).or_default();
            compare(&run, (server.count(), paths), (results, error), identity);
        }));
        if checked.is_err() {
            failures.push(run.label.clone());
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The cases of the operations other than `ask`, through the C general functions
/// on a stub client.
#[test]
fn each_operation_case_gives_its_results_through_the_c_general_call() {
    let client = stub("c");
    let mut failures = Vec::new();
    for case in operation_cases() {
        let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let (results, error) = match open(client, &case["request"].to_string()) {
                Err((_, error)) => (Vec::new(), Some(error)),
                Ok(call) => {
                    let drained = drain(call);
                    // SAFETY: every use of the call has returned.
                    unsafe { thinkthen_general_free(call) };
                    drained
                }
            };
            let error = error.map(|error| error["code"].as_str().unwrap().to_owned());
            compare_operation(&case, &results, error);
        }));
        if checked.is_err() {
            failures.push(case["name"].to_string());
        }
    }
    // SAFETY: the client is live and no call of it remains.
    unsafe { thinkthen_client_free(client) };
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn records_sent_one_at_a_time_each_give_a_row_and_bad_bytes_fail_alone() {
    let client = stub("c");
    let call = open(
        client,
        r#"{"operation": "ask", "question": {"function": "decide", "question": "Ready?"}}"#,
    )
    .unwrap();
    let mut rows = Vec::new();
    let mut records: Vec<&[u8]> = vec![
        br#"{"id": 7, "text": "Ready."}"#,
        b"\"Ready.\"",
        b"{not json",
        b"\xff",
    ];
    records.reverse();
    loop {
        match next(call) {
            Err((2, _)) => match records.pop() {
                Some(record) => assert_eq!(send(call, record), 0),
                // SAFETY: this thread alone drives the live call.
                None => unsafe { thinkthen_general_end_input(call) },
            },
            Ok(Some(row)) => rows.push(row),
            Ok(None) => break,
            Err((_, error)) => panic!("{error}"),
        }
    }
    let statuses: Vec<_> = rows
        .iter()
        .map(|row| row["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses, ["answered", "answered", "failed", "failed"]);
    assert_eq!(rows[0]["id"], 7);
    assert_eq!(rows[2]["error"]["code"], "record.json");
    assert_eq!(rows[3]["error"]["code"], "record.invalid");
    // A record nobody asked for is the caller's mistake.
    let mut error = Buffer::default();
    // SAFETY: the finished call is live; the record and error are exclusive.
    let status = unsafe { thinkthen_general_send(call, b"\"x\"".as_ptr(), 3, &mut error) };
    assert_eq!(failure(status, &mut error).1["code"], "usage.abi");
    // SAFETY: every use of the call and client has returned.
    unsafe {
        thinkthen_general_free(call);
        thinkthen_client_free(client);
    }
}

#[test]
fn describe_needs_no_client_and_names_the_loaded_interface() {
    let call = open(ptr::null(), r#"{"operation": "describe"}"#).unwrap();
    let (results, error) = drain(call);
    // SAFETY: every use of the call has returned.
    unsafe { thinkthen_general_free(call) };
    assert_eq!(error, None);
    assert_eq!(results.len(), 1);
    let version = thinkthen_abi_version();
    assert_eq!(
        results[0]["interface"],
        json!({"major": version >> 16, "minor": version & 0xffff})
    );
    // An operation that needs a backend needs a client.
    let ask = r#"{"operation": "ask", "question": {"function": "decide", "question": "Ready?"}}"#;
    assert_eq!(open(ptr::null(), ask).unwrap_err().1["code"], "usage.abi");
}

#[test]
fn a_layer_is_served_by_its_own_major_at_its_minor_or_a_later_one() {
    let built = thinkthen_abi_version();
    assert_eq!(thinkthen_abi_compatible(built, built), 1);
    // Minor 1 of the built major, so an earlier minor exists to refuse.
    let at = (built & !0xffff) + 1;
    for (required, loaded, served) in [
        (at, at, true),
        (at, at + 1, true),
        (at, at - 1, false),
        (at, at + (1 << 16), false),
        (at + (1 << 16), at, false),
    ] {
        assert_eq!(
            thinkthen_abi_compatible(required, loaded) == 1,
            served,
            "{required:#x} on {loaded:#x}"
        );
    }
}

/// With no client, a request names the caller's language and `admit` checks a
/// request in it, so a layer admits before it has a client in its own words.
#[test]
fn a_request_with_no_client_names_its_language_and_admit_checks_it() {
    let band = r#"{"operation": "ask", "question": {"function": "filter", "question": "Ready?",
        "threshold": {"low": 0.2, "high": 0.8}}}"#;
    let admit = |language: &str| {
        format!(r#"{{"operation": "admit", "language": "{language}", "request": {band}}}"#)
    };
    let (_, error) = open(ptr::null(), &admit("r")).unwrap_err();
    assert_eq!(error["code"], "usage.threshold");
    let message = error["message"].as_str().unwrap();
    assert!(
        message.ends_with("use tt_decide(..., details = TRUE)"),
        "{message}"
    );
    let ask = r#"{"operation": "ask", "question": {"function": "decide", "question": "Ready?"}}"#;
    let call = open(
        ptr::null(),
        &format!(r#"{{"operation": "admit", "language": "go", "request": {ask}}}"#),
    )
    .unwrap();
    let (results, error) = drain(call);
    // SAFETY: every use of the call has returned.
    unsafe { thinkthen_general_free(call) };
    assert_eq!((results, error), (vec![json!({"operation": "ask"})], None));
    let client = stub("go");
    let refused = open(client, &admit("r")).unwrap_err().1;
    assert_eq!(refused["code"], "usage.question");
    // SAFETY: the client is live and no call of it remains.
    unsafe { thinkthen_client_free(client) };
}

#[test]
fn an_offline_audit_runs_through_the_shared_library_without_a_client() {
    let documents: Vec<Value> =
        serde_json::from_str(include_str!("../../../../construction/audit-example.json")).unwrap();
    let request = json!({"operation": "audit", "manifest": documents[0],
        "rows": [documents[1]], "key": [documents[2]]});
    let call = open(ptr::null(), &request.to_string()).unwrap();
    let (results, error) = drain(call);
    // SAFETY: every use of the call has returned.
    unsafe { thinkthen_general_free(call) };
    assert_eq!(error, None);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["counts"]["correct"], 1);
    assert_eq!(results[0]["counts"]["missing_results"], 2);
    // Routing asks configured backends, so it needs a client.
    let rule = json!({"version": 1, "question": {"function": "decide", "question": "Urgent?"},
        "candidates": [{"backend": "cheap", "model": "cheap-1"},
            {"backend": "strong", "model": "strong-1"}],
        "policy": "cascade", "low": 0.2, "high": 0.8});
    let route = json!({"operation": "route", "rule": rule, "records": ["x"]});
    assert_eq!(
        open(ptr::null(), &route.to_string()).unwrap_err().1["code"],
        "usage.abi"
    );
}

#[test]
fn errors_cross_as_json_with_their_class_and_words_for_the_callers_language() {
    let band = r#"{"operation": "ask", "question": {"function": "filter", "question": "Ready?",
        "threshold": {"low": 0.2, "high": 0.8}}}"#;
    let client = stub("go");
    let (_, error) = open(client, band).unwrap_err();
    assert_eq!(error["code"], "usage.threshold");
    assert_eq!(
        (&error["family"], &error["class"]),
        (&json!("usage"), &json!("usage"))
    );
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .ends_with("use client.DecideAll"),
        "{error}"
    );
    let (_, error) = open(client, "{not json").unwrap_err();
    assert_eq!(error["code"], "usage.question");
    // SAFETY: every use of the client has returned.
    unsafe { thinkthen_client_free(client) };
    for options in [
        json!({"language": "go"}),
        json!({"language": "cobol", "offsets": "utf8"}),
        json!({"settings": {"backend": "stub"}, "language": "go", "offsets": "utf8", "extra": 1}),
    ] {
        assert_eq!(
            open_client(&options).unwrap_err().1["code"],
            "usage.settings",
            "{options}"
        );
    }
    let unknown = json!({"settings": {"backend": "nowhere"}, "language": "go", "offsets": "utf8"});
    assert_eq!(open_client(&unknown).unwrap_err().1["class"], "usage");
    // A layer asks the library for the errors it raises itself.
    for (request, code, words) in [
        (
            json!({"code": "usage.record-kind", "function": "tag", "language": "go"}),
            "usage.record-kind",
            "tag takes one record; for many records, use client.TagAll",
        ),
        (
            json!({"code": "usage.closed", "language": "go"}),
            "usage.closed",
            "client: expected an open client; received a closed client",
        ),
        (json!({"language": "go"}), "usage.argument", ""),
    ] {
        let request = request.to_string();
        let mut error = Buffer::default();
        // SAFETY: counted input and an exclusive error buffer live until return.
        let status =
            unsafe { thinkthen_general_error(request.as_ptr(), request.len(), &mut error) };
        let (_, error) = failure(status, &mut error);
        assert_eq!(error["code"], code);
        assert!(
            error["message"].as_str().unwrap().starts_with(words),
            "{error}"
        );
    }
    // Missing outputs and text that is not UTF-8 are the caller's mistakes.
    let mut error = Buffer::default();
    // SAFETY: a NULL output slot is refused before anything is written.
    let status = unsafe {
        thinkthen_general_open(ptr::null(), b"{}".as_ptr(), 2, ptr::null_mut(), &mut error)
    };
    assert_eq!(failure(status, &mut error).1["code"], "usage.abi");
    let (mut call, mut result) = (ptr::null_mut(), Buffer::default());
    // SAFETY: the bytes are counted; NULL handles are refused; the error output may be NULL.
    unsafe {
        let status =
            thinkthen_general_open(ptr::null(), b"\xff".as_ptr(), 1, &mut call, &mut error);
        assert_eq!(failure(status, &mut error).1["code"], "usage.abi");
        assert_eq!(
            thinkthen_general_next(ptr::null_mut(), &mut result, ptr::null_mut()),
            -1012
        );
        assert_eq!(
            thinkthen_general_next_within(ptr::null_mut(), LIMIT, &mut result, ptr::null_mut()),
            -1012
        );
        thinkthen_general_cancel(ptr::null());
        thinkthen_general_end_input(ptr::null_mut());
        thinkthen_general_free(ptr::null_mut());
    }
}

#[test]
fn a_second_thread_cancels_a_call_another_thread_is_reading() {
    let (server, arrivals, endings) = Loopback::holding(HeldReply::Headers).unwrap();
    let options = json!({"settings": {"backend": "systemone", "url": server.base(), "api_key": KEY,
        "retry": {"max_retries": 0}}, "language": "c", "offsets": "utf8"});
    let client = open_client(&options).unwrap();
    let call = open(
        client,
        r#"{"operation": "ask", "question": {"function": "decide", "question": "Ready?"},
            "records": ["Ready."]}"#,
    )
    .unwrap();
    // SAFETY: the call is live until it is freed below.
    unsafe { thinkthen_general_end_input(call) };
    let address = call as usize;
    let canceller = std::thread::spawn(move || {
        arrivals.recv().unwrap();
        // SAFETY: the call stays live until this thread is joined.
        unsafe { thinkthen_general_cancel(address as *const GeneralHandle) };
    });
    let (_, error) = next(call).unwrap_err();
    canceller.join().unwrap();
    assert_eq!(
        (&error["code"], &error["class"]),
        (&json!("local.cancelled"), &json!("cancelled"))
    );
    // The request in flight was abandoned: its connection closed.
    assert!(endings.recv().is_ok());
    // SAFETY: every use of the call and client has returned.
    unsafe {
        thinkthen_general_free(call);
        thinkthen_client_free(client);
    }
}

#[test]
fn cancels_racing_reads_and_calls_freed_early_or_after_their_client_stay_safe() {
    let ask = r#"{"operation": "ask", "question": {"function": "decide", "question": "Ready?"},
        "records": ["Ready.", "Ready.", "Ready.", "Ready.", "Ready.", "Ready.", "Ready.", "Ready."]}"#;
    // A cancel lands at any point of a read: before, during or after the last row.
    for _ in 0..200 {
        let client = stub("c");
        let call = open(client, ask).unwrap();
        // SAFETY: the client is freed; the call outlives it.
        unsafe { thinkthen_client_free(client) };
        // SAFETY: the call is live until it is freed below.
        unsafe { thinkthen_general_end_input(call) };
        let address = call as usize;
        let canceller = std::thread::spawn(move || {
            // SAFETY: the call stays live until this thread is joined; cancel twice is harmless.
            unsafe {
                thinkthen_general_cancel(address as *const GeneralHandle);
                thinkthen_general_cancel(address as *const GeneralHandle);
            }
        });
        let (rows, error) = drain(call);
        canceller.join().unwrap();
        assert!(rows.len() <= 8 && rows.iter().all(|row| row["status"] == "answered"));
        if let Some(error) = error {
            assert_eq!(error["code"], "local.cancelled", "{error}");
        } else {
            assert_eq!(rows.len(), 8);
        }
        // SAFETY: a cancel after the end is harmless; every use of the call has returned.
        unsafe {
            thinkthen_general_cancel(call);
            thinkthen_general_free(call);
        }
    }
    // A call freed with records unread, and one freed while its request is held, leave nothing
    // running, and the client stays usable.
    let client = stub("c");
    // SAFETY: the call is freed before anything is read.
    unsafe { thinkthen_general_free(open(client, ask).unwrap()) };
    let call = open(client, ask).unwrap();
    // SAFETY: this thread alone drives the live call.
    unsafe { thinkthen_general_end_input(call) };
    let (rows, error) = drain(call);
    // SAFETY: every use of the call has returned.
    unsafe { thinkthen_general_free(call) };
    assert_eq!((rows.len(), error), (8, None));
    let (server, arrivals, endings) = Loopback::holding(HeldReply::Headers).unwrap();
    let options = json!({"settings": {"backend": "systemone", "url": server.base(), "api_key": KEY,
        "retry": {"max_retries": 0}}, "language": "c", "offsets": "utf8"});
    let held = open_client(&options).unwrap();
    let call = open(
        held,
        r#"{"operation": "ask", "question": {"function": "decide",
        "question": "Ready?"}, "records": ["Ready."]}"#,
    )
    .unwrap();
    // SAFETY: the call is live until it is freed below; the client goes first.
    unsafe {
        thinkthen_general_end_input(call);
        thinkthen_client_free(held);
    }
    let address = call as usize;
    let reader = std::thread::spawn(move || next(address as *mut GeneralHandle).unwrap_err().1);
    arrivals.recv().unwrap();
    // SAFETY: cancel may run while another thread reads.
    unsafe { thinkthen_general_cancel(call) };
    assert_eq!(reader.join().unwrap()["code"], "local.cancelled");
    // SAFETY: the reader has returned, so no use of the call remains.
    unsafe {
        thinkthen_general_free(call);
        thinkthen_client_free(client);
    }
    assert!(endings.recv().is_ok());
}

/// A timed read returned within ten limits, however busy the machine.
fn on_time(took: Duration) {
    assert!(
        took < Duration::from_millis(u64::from(LIMIT) * 10),
        "{took:?}"
    );
}

/// Timed reads until one gives something other than "not yet"; each returns within ten limits,
/// and something comes within two minutes, however slow the build.
fn until_ready(call: *mut GeneralHandle) -> Result<Option<Value>, (i32, Value)> {
    let deadline = Instant::now() + Duration::from_secs(120);
    while Instant::now() < deadline {
        let (took, read) = next_within(call, LIMIT);
        on_time(took);
        if read != Err((THINKTHEN_PENDING, Value::Null)) {
            return read;
        }
    }
    panic!("nothing came in two minutes of timed reads");
}

/// A System One server that holds each request until the test sends on the gate, saying when
/// one arrives. Dropping the gate lets every request through.
fn gated() -> (Loopback, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (arrived, arrivals) = mpsc::channel();
    let (gate, opened) = mpsc::channel::<()>();
    let (arrived, opened) = (Mutex::new(arrived), Mutex::new(opened));
    let server = Loopback::answering(move |_| {
        let _ = arrived.lock().unwrap().send(());
        let _ = opened.lock().unwrap().recv();
        json!({"type": "noul", "noul": 0.9})
    })
    .unwrap();
    (server, arrivals, gate)
}

#[test]
fn a_timed_read_says_not_yet_on_time_until_the_backend_answers_or_the_call_is_cancelled() {
    let (server, arrivals, gate) = gated();
    let options = json!({"settings": {"backend": "systemone", "url": server.base(), "api_key": KEY,
        "retry": {"max_retries": 0}}, "language": "c", "offsets": "utf8"});
    let client = open_client(&options).unwrap();
    let ask = r#"{"operation": "ask", "question": {"function": "decide", "question": "Ready?"},
        "records": ["Ready."]}"#;
    let pending = Err((THINKTHEN_PENDING, Value::Null));
    let call = open(client, ask).unwrap();
    // SAFETY: the call is live until it is freed below.
    unsafe { thinkthen_general_end_input(call) };
    // A zero wait looks once and returns.
    let (took, read) = next_within(call, 0);
    assert_eq!(read, pending);
    on_time(took);
    arrivals.recv().unwrap();
    // While the backend holds the request, each read says "not yet" within its limit.
    // At least one of them waits its whole limit rather than looking once.
    let mut longest = Duration::ZERO;
    for _ in 0..3 {
        let (took, read) = next_within(call, LIMIT);
        assert_eq!(read, pending);
        on_time(took);
        longest = longest.max(took);
    }
    assert!(
        longest >= Duration::from_millis(u64::from(LIMIT)),
        "{longest:?}"
    );
    gate.send(()).unwrap();
    let row = until_ready(call).unwrap().unwrap();
    assert_eq!(row["status"], "answered", "{row}");
    assert_eq!(row["answer"], true, "{row}");
    assert_eq!(until_ready(call), Ok(None));
    // SAFETY: every use of the call has returned.
    unsafe { thinkthen_general_free(call) };
    // A cancel after "not yet" ends the call.
    let call = open(client, ask).unwrap();
    // SAFETY: the call is live until it is freed below.
    unsafe { thinkthen_general_end_input(call) };
    arrivals.recv().unwrap();
    assert_eq!(next_within(call, LIMIT).1, pending);
    // SAFETY: this thread drives the live call; cancel may run on any thread.
    unsafe { thinkthen_general_cancel(call) };
    let (_, error) = next_within(call, LIMIT).1.unwrap_err();
    assert_eq!(error["code"], "local.cancelled", "{error}");
    // SAFETY: every use of the call has returned.
    unsafe { thinkthen_general_free(call) };
    // A cancel from another thread, once the backend holds the request, ends a long timed read
    // early.
    let call = open(client, ask).unwrap();
    // SAFETY: the call is live until it is freed below.
    unsafe { thinkthen_general_end_input(call) };
    let address = call as usize;
    let canceller = std::thread::spawn(move || {
        arrivals.recv().unwrap();
        // SAFETY: the call stays live until this thread is joined.
        unsafe { thinkthen_general_cancel(address as *const GeneralHandle) };
    });
    // The cancel wakes the wait: it may end as "not yet", and the next read is cancelled.
    let begun = Instant::now();
    let read = loop {
        let read = next_within(call, 5000).1;
        if read != pending {
            break read;
        }
    };
    let took = begun.elapsed();
    canceller.join().unwrap();
    assert_eq!(read.unwrap_err().1["code"], "local.cancelled");
    assert!(took < Duration::from_secs(1), "{took:?}");
    // SAFETY: every use of the call and client has returned.
    unsafe {
        thinkthen_general_free(call);
        thinkthen_client_free(client);
    }
    assert_eq!(server.count(), 3);
}

#[test]
fn a_timed_read_of_a_kept_only_filter_ends_on_time_while_dropped_rows_keep_arriving() {
    // Every record fails, each reply 10 ms after its request: rows the filter drops come far
    // more often than the read's limit, for as long as the thousand records take.
    let server = Loopback::answering(|_| json!({"type": "noul", "noul": 2.0})).unwrap();
    server.delay(Duration::from_millis(10), |_| true);
    let options = json!({"settings": {"backend": "systemone", "url": server.base(), "api_key": KEY,
        "retry": {"max_retries": 0}, "batch": 1}, "language": "c", "offsets": "utf8"});
    let client = open_client(&options).unwrap();
    let request = json!({"operation": "ask", "kept_only": true,
        "question": {"function": "filter", "question": "Ready?"},
        "records": vec!["Ready."; 1000]});
    let call = open(client, &request.to_string()).unwrap();
    // SAFETY: the call is live until it is freed below.
    unsafe { thinkthen_general_end_input(call) };
    let (took, read) = next_within(call, LIMIT);
    assert_eq!(read, Err((THINKTHEN_PENDING, Value::Null)));
    on_time(took);
    // SAFETY: every use of the call and client has returned.
    unsafe {
        thinkthen_general_free(call);
        thinkthen_client_free(client);
    }
}

#[cfg(unix)]
#[test]
fn an_experiment_says_not_yet_on_time_and_an_audit_gives_its_report_through_timed_reads() {
    // The experiment's spec is a pipe, so reading it waits until the test writes it.
    let folder = std::env::temp_dir().join(format!("thinkthen-timed-read-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let spec = folder.join("spec.json");
    let _ = std::fs::remove_file(&spec);
    let made = std::process::Command::new("mkfifo")
        .arg(&spec)
        .status()
        .unwrap();
    assert!(made.success());
    let client = stub("c");
    let request =
        json!({"operation": "experiment", "action": "run", "offline": true, "spec": spec});
    let call = open(client, &request.to_string()).unwrap();
    for limit in [0, LIMIT, LIMIT, LIMIT] {
        let (took, read) = next_within(call, limit);
        assert_eq!(read, Err((THINKTHEN_PENDING, Value::Null)));
        on_time(took);
    }
    // SAFETY: this thread drives the live call; cancel may run on any thread.
    unsafe { thinkthen_general_cancel(call) };
    let (_, error) = next_within(call, LIMIT).1.unwrap_err();
    assert_eq!(error["code"], "local.cancelled", "{error}");
    // The run still waits to open its spec; writing it lets the run end, so free returns.
    std::fs::write(&spec, "{}").unwrap();
    // SAFETY: every use of the call and client has returned.
    unsafe {
        thinkthen_general_free(call);
        thinkthen_client_free(client);
    }
    std::fs::remove_dir_all(&folder).unwrap();
    // An audit runs on its own thread too, and its report arrives through timed reads.
    let documents: Vec<Value> =
        serde_json::from_str(include_str!("../../../../construction/audit-example.json")).unwrap();
    let request = json!({"operation": "audit", "manifest": documents[0],
        "rows": [documents[1]], "key": [documents[2]]});
    let call = open(ptr::null(), &request.to_string()).unwrap();
    let report = until_ready(call).unwrap().unwrap();
    assert_eq!(report["counts"]["correct"], 1, "{report}");
    assert_eq!(until_ready(call), Ok(None));
    // SAFETY: every use of the call has returned.
    unsafe { thinkthen_general_free(call) };
}

/// An offline experiment on a file that does not exist: a client that may run it fails reading
/// the file, so not-allowed shows the file was never read.
fn missing_experiment() -> String {
    let spec = std::env::temp_dir().join("thinkthen-no-such-folder/refund.json");
    assert!(!spec.exists());
    json!({"operation": "experiment", "action": "run", "offline": true, "spec": spec}).to_string()
}

#[test]
fn a_host_lists_the_operations_its_clients_calls_may_run() {
    let experiment = missing_experiment();
    let limited = open_client(&json!({"settings": {"backend": "stub"}, "language": "go",
        "offsets": "utf8", "operations": ["ask", "describe"], "allow_shell": false,
        "other_backends": false}))
    .unwrap();
    let refused = open(limited, &experiment).unwrap_err().1;
    assert_eq!(refused["code"], "usage.not-allowed", "{refused}");
    let call = open(limited, r#"{"operation": "describe"}"#).unwrap();
    let (results, error) = drain(call);
    let names: Vec<_> = results[0]["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|operation| operation["name"].as_str().unwrap())
        .collect();
    assert_eq!((names, error), (vec!["ask", "describe"], None));
    let unknown = open_client(&json!({"language": "go", "offsets": "utf8",
        "operations": ["fit"]}))
    .unwrap_err()
    .1;
    assert_eq!(unknown["code"], "usage.settings", "{unknown}");
    // A null is refused, never read as "no limit".
    for member in ["operations", "allow_shell", "other_backends"] {
        let mut options = json!({"settings": {"backend": "stub"}, "language": "go",
            "offsets": "utf8", "operations": ["ask"], "allow_shell": false,
            "other_backends": false});
        options[member] = Value::Null;
        let refused = open_client(&options).unwrap_err().1;
        assert_eq!(refused["code"], "usage.settings", "{member}: {refused}");
    }
    // A client opened without limits reads the file, as before.
    let every = stub("go");
    let (_, error) = drain(open(every, &experiment).unwrap());
    assert_eq!(error.unwrap()["code"], "local.io");
    // SAFETY: every call on the clients has returned and been freed or refused.
    unsafe {
        thinkthen_general_free(call);
        thinkthen_client_free(limited);
        thinkthen_client_free(every);
    }
}

#[test]
fn a_database_client_refuses_an_experiment_through_the_general_call() {
    let experiment = missing_experiment();
    let settings = br#"{"backend": "stub"}"#;
    let mut client = ptr::null_mut();
    // SAFETY: an all-zero error with its size set is a valid empty error.
    let mut error: HostError = unsafe { std::mem::zeroed() };
    error.struct_size = std::mem::size_of::<HostError>() as u32;
    // SAFETY: counted settings and exclusive outputs live until return.
    let status = unsafe {
        thinkthen_sql_client_open(settings.as_ptr(), settings.len(), &mut client, &mut error)
    };
    assert_eq!(status, 0);
    let refused = open(client, &experiment).unwrap_err().1;
    assert_eq!(refused["code"], "usage.not-allowed", "{refused}");
    // SAFETY: the client is live and no call was opened from it; the error holds nothing.
    unsafe {
        thinkthen_client_free(client);
        thinkthen_error_free(&mut error);
    }
}

/// The text form the general list gives for a row's JSON, or its refusal.
fn row_string(row: &str) -> Result<String, (i32, Value)> {
    let (mut out, mut error) = (Buffer::default(), Buffer::default());
    // SAFETY: counted input and exclusive outputs live until return.
    let status =
        unsafe { thinkthen_general_row_string(row.as_ptr(), row.len(), &mut out, &mut error) };
    if status != 0 {
        assert!(out.data.is_null());
        return Err(failure(status, &mut error));
    }
    assert!(error.data.is_null() && !out.data.is_null());
    // SAFETY: the library wrote len readable bytes at data.
    let text = unsafe { std::slice::from_raw_parts(out.data, out.len) }.to_vec();
    // SAFETY: the buffer is the library's and is read no more; a second free is safe.
    unsafe {
        thinkthen_buffer_free(&mut out);
        thinkthen_buffer_free(&mut out);
    }
    Ok(String::from_utf8(text).unwrap())
}

/// A question from its JSON, as C builds one: a toolbox entry's, or for annotate, a new
/// annotate question holding each entry's.
unsafe fn c_question(question: &Value) -> *mut QuestionHandle {
    let mut built = ptr::null_mut();
    // SAFETY: counted inputs are copied; every handle but the one returned is freed here.
    unsafe {
        if question["function"] == "annotate" {
            assert_eq!(
                thinkthen_question_new(10, ptr::null(), 0, &mut built, ptr::null_mut()),
                0
            );
            if let Some(field) = question["field"].as_str() {
                let status = thinkthen_question_set_field(
                    built,
                    field.as_ptr(),
                    field.len(),
                    ptr::null_mut(),
                );
                assert_eq!(status, 0);
            }
            for (name, entry) in question["questions"].as_object().unwrap() {
                let entry = c_question(entry);
                let status = thinkthen_question_add_entry(
                    built,
                    name.as_ptr(),
                    name.len(),
                    entry,
                    ptr::null_mut(),
                );
                assert_eq!(status, 0);
                thinkthen_question_free(entry);
            }
            return built;
        }
        let saved = json!({"entries": {"q": {"question": question}}}).to_string();
        let mut toolbox = ptr::null_mut();
        let status =
            thinkthen_toolbox_from_json(saved.as_ptr(), saved.len(), &mut toolbox, ptr::null_mut());
        assert_eq!(status, 0);
        let status =
            thinkthen_toolbox_select(toolbox, b"q".as_ptr(), 1, &mut built, ptr::null_mut());
        assert_eq!(status, 0);
        thinkthen_toolbox_free(toolbox);
    }
    built
}

/// What thinkthen_row_string gives C for each row of a request, by position, through C's
/// typed call, each record sent by its kind.
fn c_row_strings(settings: &Value, request: &Value) -> std::collections::BTreeMap<u64, String> {
    use std::mem::{size_of, zeroed};
    let settings = settings.to_string();
    let name = request["name"].as_str();
    let mut strings = std::collections::BTreeMap::new();
    // SAFETY: counted inputs are copied; each handle and row has one owner, freed once.
    unsafe {
        let (mut opened, mut client) = (ptr::null_mut(), ptr::null_mut());
        let status = thinkthen_settings_from_json(
            settings.as_ptr(),
            settings.len(),
            &mut opened,
            ptr::null_mut(),
        );
        assert_eq!(status, 0);
        assert_eq!(
            thinkthen_client_open(opened, &mut client, ptr::null_mut()),
            0
        );
        thinkthen_settings_free(opened);
        let (question, mut call) = (c_question(&request["question"]), ptr::null_mut());
        let label = name.map(|name| TextView {
            data: name.as_ptr(),
            len: name.len(),
        });
        let label = label
            .as_ref()
            .map_or(ptr::null(), |label| label as *const TextView);
        let status =
            thinkthen_call_open_question(client, question, label, 0, &mut call, ptr::null_mut());
        assert_eq!(status, 0);
        thinkthen_question_free(question);
        let mut records = request["records"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter();
        loop {
            let mut row: HostRow = zeroed();
            row.struct_size = size_of::<HostRow>() as u32;
            match thinkthen_call_next(call, &mut row, ptr::null_mut()) {
                THINKTHEN_NEEDS_INPUT => match records.next() {
                    Some(Value::String(text)) => {
                        let sent = thinkthen_call_send_text(
                            call,
                            text.as_ptr(),
                            text.len(),
                            ptr::null_mut(),
                        );
                        assert_eq!(sent, 0);
                    }
                    Some(Value::Null) => {
                        assert_eq!(thinkthen_call_send_missing(call, ptr::null_mut()), 0);
                    }
                    Some(record) => {
                        let record = record.to_string();
                        let sent = thinkthen_call_send_json(
                            call,
                            record.as_ptr(),
                            record.len(),
                            ptr::null_mut(),
                        );
                        assert_eq!(sent, 0);
                    }
                    None => thinkthen_call_end_input(call),
                },
                THINKTHEN_OK => {
                    let text = std::ffi::CStr::from_ptr(thinkthen_row_string(&row));
                    strings.insert(row.position, text.to_str().unwrap().to_owned());
                    thinkthen_row_free(&mut row);
                }
                _ => break,
            }
        }
        thinkthen_call_free(call);
        thinkthen_client_free(client);
    }
    strings
}

/// A layer prints a row by giving the library the row's JSON as it read it, in
/// its own offset unit; the text is the one C reads from the same row.
#[test]
fn a_rows_text_from_its_json_is_the_text_c_reads_from_the_row() {
    let mut seen = std::collections::BTreeSet::new();
    let (mut moved, mut entries) = (0, 0);
    for run in runs() {
        let settings = |server: &Loopback| {
            let mut settings = run.client.clone();
            settings["url"] = json!(server.base());
            settings["api_key"] = json!(KEY);
            settings
        };
        let server = Loopback::case(&run.case).unwrap();
        let options = json!({"settings": settings(&server), "language": "c", "offsets": "utf16"});
        let Ok(client) = open_client(&options) else {
            continue;
        };
        let call = open(client, &run.request());
        // SAFETY: a call outlives the client it was opened from.
        unsafe { thinkthen_client_free(client) };
        let Ok(call) = call else { continue };
        // SAFETY: the call is live until it is freed below.
        unsafe { thinkthen_general_end_input(call) };
        let (results, _) = drain(call);
        // SAFETY: every use of the call has returned.
        unsafe { thinkthen_general_free(call) };
        if results.is_empty() || run.case["cancelled"] == true {
            continue;
        }
        let server = Loopback::case(&run.case).unwrap();
        let expected = c_row_strings(&settings(&server), &run.case["request"]);
        for result in results {
            let position = result["position"].as_u64().unwrap();
            let text = row_string(&result.to_string()).unwrap();
            assert_eq!(Some(&text), expected.get(&position), "{}", run.label);
            moved += usize::from(result.get("saved").is_some());
            let function = result["function"].as_str().unwrap().to_owned();
            // An annotate row's text is its entries' texts by name, so a layer prints an
            // entry it holds, which has no position, from the entry's own JSON.
            if let Some(answer) = result["answer"]
                .as_object()
                .filter(|_| function == "annotate")
            {
                let texts: Vec<_> = (answer.iter())
                    .map(|(name, entry)| {
                        format!("{name}={}", row_string(&entry.to_string()).unwrap())
                    })
                    .collect();
                assert_eq!(texts.join("\t"), text, "{}", run.label);
                entries += texts.len();
            }
            seen.insert((function, result["status"].as_str().unwrap().to_owned()));
        }
    }
    let functions: std::collections::BTreeSet<_> = seen.iter().map(|(name, _)| name).collect();
    let statuses: std::collections::BTreeSet<_> = seen.iter().map(|(_, status)| status).collect();
    assert_eq!((functions.len(), statuses.len()), (10, 3), "{seen:?}");
    assert!(moved > 0 && entries > 0);
    // A text that is no row is refused in the library's words.
    for wrong in ["{}", "[1]", r#"{"function": "decide"}"#, "no", ""] {
        let (_, error) = row_string(wrong).unwrap_err();
        assert_eq!(error["code"], "usage.argument", "{wrong}");
    }
    // SAFETY: a NULL output is refused before anything is read or written.
    let status = unsafe {
        thinkthen_general_row_string(b"{}".as_ptr(), 2, ptr::null_mut(), ptr::null_mut())
    };
    assert_eq!(status, -thinkthen::Code::UsageAbi.abi());
}

/// The settled count is taken from what the caller has read: a kept row the call
/// has ready holds the count below its position until it is read, though the same
/// backend reply already declined the records after it.
#[test]
fn the_settled_count_stays_below_a_kept_row_until_it_is_read() {
    let replies = json!({"replies": [{"contains": "keep", "probability": 0.95},
        {"probability": 0.05}]});
    let server = Loopback::case(&replies).unwrap();
    let client = open_client(&json!({"language": "c", "offsets": "utf8", "settings": {
        "backend": "systemone", "model": "fixture-model", "url": server.base(),
        "api_key": KEY, "batch": 32, "retry": {"max_retries": 0}}}))
    .unwrap();
    let request = json!({"operation": "ask", "kept_and_failed": true,
        "records": ["drop 1", "keep 2", "drop 3", "drop 4"],
        "question": {"function": "filter", "question": "Should it stay?"}});
    let call = open(client, &request.to_string()).unwrap();
    // SAFETY: this thread alone drives the live call; NULL is read as no call.
    let settled = || unsafe { thinkthen_general_settled(call) };
    // SAFETY: the call is live.
    unsafe { thinkthen_general_end_input(call) };
    assert_eq!(settled(), 0);
    let row = next(call).unwrap().unwrap();
    assert_eq!((row["position"].as_u64(), settled()), (Some(2), 2));
    assert_eq!(next(call), Ok(None));
    assert_eq!((settled(), server.count()), (4, 1));
    // SAFETY: every use of the call and the client has returned.
    unsafe {
        assert_eq!(thinkthen_general_settled(ptr::null()), 0);
        thinkthen_general_free(call);
        thinkthen_client_free(client);
    }
}
