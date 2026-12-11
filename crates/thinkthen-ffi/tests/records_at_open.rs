#![cfg(test)]
#![allow(
    unsafe_code,
    reason = "drive the C call that is given every record at open"
)]
//! A C call given all its records at open, one the host could not convert, answers them in
//! order, fails only that one, and batches the rest as it always has.
use std::mem::{size_of, zeroed};
use std::ptr;
use std::time::Duration;
use thinkthen_ffi::*;

fn input(kind: u32, text: &'static str) -> RecordInput {
    RecordInput {
        struct_size: size_of::<RecordInput>() as u32,
        kind,
        data: text.as_ptr(),
        len: text.len(),
    }
}

#[test]
fn records_given_at_open_keep_their_rows_order_and_batches() {
    let server = loopback::Loopback::refunds().unwrap();
    let settings = serde_json::json!({
        "backend": "systemone", "url": server.base(), "api_key": loopback::KEY, "batch": 2
    })
    .to_string();
    // Text, a value the host could not convert, text, text.
    let records = [
        input(0, "refund my order"),
        input(3, ""),
        input(0, "where is my parcel"),
        input(0, "refund the second order"),
    ];
    let client = open_client(&settings);
    let mut question = ptr::null_mut();
    let mut call = ptr::null_mut();
    let mut rows = Vec::new();
    // SAFETY: every handle, row and buffer stays live until its matching free below.
    unsafe {
        assert_eq!(
            thinkthen_question_new(
                1,
                b"Does the customer ask for a refund?".as_ptr(),
                35,
                &mut question,
                ptr::null_mut()
            ),
            0
        );
        assert_eq!(
            thinkthen_call_open(
                client,
                question,
                records.as_ptr(),
                records.len(),
                &mut call,
                ptr::null_mut()
            ),
            0
        );
        let mut row: HostRow = zeroed();
        row.struct_size = size_of::<HostRow>() as u32;
        loop {
            let status = thinkthen_call_next(call, &mut row, ptr::null_mut());
            if status == 1 {
                break;
            }
            assert_eq!(status, 0, "the call never asks for input and never fails");
            let mut json: Buffer = zeroed();
            assert_eq!(thinkthen_row_to_json(&row, &mut json, ptr::null_mut()), 0);
            let text = std::slice::from_raw_parts(json.data, json.len);
            let mut value: serde_json::Value = serde_json::from_slice(text).unwrap();
            value["source"] = serde_json::Value::Null;
            let mut original: RecordView = zeroed();
            assert_eq!(
                thinkthen_row_original(&row, &mut original, ptr::null_mut()),
                0
            );
            value["original_kind"] = original.kind.into();
            rows.push(value);
            thinkthen_buffer_free(&mut json);
        }
        thinkthen_row_free(&mut row);
        thinkthen_call_free(call);
        thinkthen_question_free(question);
        thinkthen_client_free(client);
    }
    // The rows and requests below are what the library gave before C calls ran on the
    // general call (ticket 0910, jobs j58672 and j58692).
    let rows = serde_json::Value::Array(rows).to_string();
    assert_eq!(
        rows,
        "[{\"answer\":true,\"function\":\"decide\",\"original_kind\":0,\"position\":1,\"probability\":0.9,\"source\":null,\"status\":\"answered\"},{\"error\":{\"code\":\"record.invalid\",\"message\":\"the record cannot be converted without loss\"},\"function\":\"decide\",\"original_kind\":3,\"position\":2,\"source\":null,\"status\":\"failed\"},{\"answer\":false,\"function\":\"decide\",\"original_kind\":0,\"position\":3,\"probability\":0.1,\"source\":null,\"status\":\"answered\"},{\"answer\":true,\"function\":\"decide\",\"original_kind\":0,\"position\":4,\"probability\":0.9,\"source\":null,\"status\":\"answered\"}]",
        "rows"
    );
    // The two batches go out on parallel workers, so they may arrive in either order.
    let mut sent: Vec<String> = server
        .requests()
        .iter()
        .map(|request| request.json().unwrap().to_string())
        .collect();
    sent.sort();
    assert_eq!(
        sent,
        [
            "{\"model\":\"jev-1.14.0\",\"questions\":{\"q1\":{\"instructions\":\"The text is \\\"refund my order\\\". Does the customer ask for a refund?\",\"type\":\"noul\"}},\"state\":\"Each question quotes the text it asks about.\"}",
            "{\"model\":\"jev-1.14.0\",\"questions\":{\"q1\":{\"instructions\":\"The text is \\\"where is my parcel\\\". Does the customer ask for a refund?\",\"type\":\"noul\"},\"q2\":{\"instructions\":\"The text is \\\"refund the second order\\\". Does the customer ask for a refund?\",\"type\":\"noul\"}},\"state\":\"Each question quotes the text it asks about.\"}",
        ],
        "requests"
    );
}

fn open_client(settings: &str) -> *mut ClientHandle {
    let (mut opened, mut client) = (ptr::null_mut(), ptr::null_mut());
    // SAFETY: the settings text and the output slots are live until return.
    unsafe {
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
    }
    client
}

/// Ask a decide question about every text, given at open, and call `each` with each row.
fn ask_all(client: *mut ClientHandle, texts: &[String], mut each: impl FnMut(&HostRow)) {
    let records: Vec<RecordInput> = texts.iter().map(|text| input_owned(text)).collect();
    let wording = "Does the customer ask for a refund?";
    let mut question = ptr::null_mut();
    let mut call = ptr::null_mut();
    // SAFETY: every handle and row stays live until its matching free below.
    unsafe {
        assert_eq!(
            thinkthen_question_new(
                1,
                wording.as_ptr(),
                wording.len(),
                &mut question,
                ptr::null_mut()
            ),
            0
        );
        assert_eq!(
            thinkthen_call_open(
                client,
                question,
                records.as_ptr(),
                records.len(),
                &mut call,
                ptr::null_mut()
            ),
            0
        );
        let mut row: HostRow = zeroed();
        row.struct_size = size_of::<HostRow>() as u32;
        loop {
            match thinkthen_call_next(call, &mut row, ptr::null_mut()) {
                0 => each(&row),
                1 => break,
                other => panic!("a call given every record at open returned {other}"),
            }
        }
        thinkthen_row_free(&mut row);
        thinkthen_call_free(call);
        thinkthen_question_free(question);
    }
}

fn input_owned(text: &str) -> RecordInput {
    RecordInput {
        struct_size: size_of::<RecordInput>() as u32,
        kind: 0,
        data: text.as_ptr(),
        len: text.len(),
    }
}

/// Take 150 ms over a row, longer than the 100 ms a stream waits before it sends a
/// part-filled batch.
fn pause() {
    // The reader's pause is what these tests measure, so it is a real sleep.
    #[allow(
        clippy::disallowed_methods,
        reason = "the reader's pause is what the test measures"
    )]
    std::thread::sleep(Duration::from_millis(150));
}

#[test]
fn a_slow_reader_of_records_given_at_open_still_sends_full_batches() {
    let server = loopback::Loopback::noul(0.9).unwrap();
    let client = open_client(
        &serde_json::json!({
            "backend": "systemone", "url": server.base(), "api_key": loopback::KEY, "batch": 20
        })
        .to_string(),
    );
    let texts: Vec<String> = (1..=200).map(|n| format!("message {n}")).collect();
    let mut rows = 0;
    ask_all(client, &texts, |row| {
        rows += 1;
        assert_eq!(row.position, rows);
        if row.position % 20 == 1 {
            pause();
        }
    });
    // SAFETY: the client is live and no call uses it any more.
    unsafe { thinkthen_client_free(client) };
    assert_eq!(rows, 200);
    assert_eq!(server.count(), 10, "200 records at 20 a batch");
}

#[test]
fn stub_records_given_at_open_answer_every_row() {
    const COUNT: u64 = 20_000;
    let client = open_client(r#"{"backend": "stub"}"#);
    let texts: Vec<String> = (1..=COUNT).map(|n| format!("record {n}")).collect();
    let mut rows = 0;
    let start = std::time::Instant::now();
    ask_all(client, &texts, |row| {
        rows += 1;
        assert_eq!((row.position, row.status), (rows, 1));
    });
    let elapsed = start.elapsed();
    // SAFETY: the client is live and no call uses it any more.
    unsafe { thinkthen_client_free(client) };
    assert_eq!(rows, COUNT);
    #[allow(
        clippy::print_stderr,
        reason = "the measurement is this test's log line"
    )]
    {
        eprintln!(
            "stub records-at-open throughput: {COUNT} rows in {elapsed:?}, {:.0} rows per second",
            COUNT as f64 / elapsed.as_secs_f64()
        );
    }
}
