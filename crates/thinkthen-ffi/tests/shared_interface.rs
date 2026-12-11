#![cfg(test)]
#![allow(unsafe_code, reason = "exercise the caller's native output ownership")]
//! C failures retain their identity even without an error output.
#[path = "../../loopback/src/lib.rs"]
pub mod fixture;
use std::ptr;
use thinkthen_ffi::*;

/// Open a client from settings JSON through the typed settings.
unsafe fn client(settings: &str) -> *mut ClientHandle {
    let (mut opened, mut client) = (ptr::null_mut(), ptr::null_mut());
    // SAFETY: the counted settings and the exclusive outputs live until return.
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

/// A question from its JSON, read as the saved toolbox entry q.
unsafe fn question(question: serde_json::Value) -> *mut QuestionHandle {
    let saved = serde_json::json!({"entries": {"q": {"question": question}}}).to_string();
    let (mut toolbox, mut built) = (ptr::null_mut(), ptr::null_mut());
    // SAFETY: the counted JSON is copied; the toolbox is freed once and the question returned.
    unsafe {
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

#[test]
fn optional_error_slot_preserves_success_and_bad_argument_codes() {
    let mut settings = ptr::null_mut();
    // SAFETY: the output slot is exclusive; NULL discards optional error details.
    unsafe {
        assert_eq!(thinkthen_settings_new(&mut settings, ptr::null_mut()), 0);
        assert!(!settings.is_null());
        assert_eq!(
            thinkthen_settings_set_backend(settings, u32::MAX, ptr::null_mut()),
            -1005
        );
        let mut question = ptr::null_mut();
        assert_eq!(
            thinkthen_question_new(u32::MAX, ptr::null(), 0, &mut question, ptr::null_mut()),
            -1014
        );
        assert!(question.is_null());
        thinkthen_settings_free(settings);
    }
}

#[test]
fn scalar_failure_leaves_empty_output_but_unsure_keeps_an_owned_row() {
    use std::mem::{size_of, zeroed};
    let server = loopback::Loopback::noul(0.5).unwrap();
    let settings =
        serde_json::json!({"backend":"systemone", "url":server.base(), "api_key":loopback::KEY})
            .to_string();
    let mut question = ptr::null_mut();
    // SAFETY: all handles and output storage remain live until matching cleanup.
    unsafe {
        let client = client(&settings);
        assert_eq!(
            thinkthen_question_new(1, b"Ready?".as_ptr(), 6, &mut question, ptr::null_mut()),
            0
        );
        assert_eq!(
            thinkthen_question_set_band(question, 0.2, 0.8, ptr::null_mut()),
            0
        );
        let mut row: HostRow = zeroed();
        row.struct_size = size_of::<HostRow>() as u32;
        assert_eq!(
            thinkthen_run_one(
                client,
                question,
                ptr::null(),
                0,
                u32::MAX,
                &mut row,
                ptr::null_mut()
            ),
            -1015
        );
        let mut call = ptr::null_mut();
        assert_eq!(
            thinkthen_call_open_question(
                client,
                question,
                ptr::null(),
                u32::MAX,
                &mut call,
                ptr::null_mut()
            ),
            -1016
        );
        assert!(call.is_null());
        assert_eq!(
            thinkthen_run_one(
                client,
                question,
                b" ".as_ptr(),
                1,
                0,
                &mut row,
                ptr::null_mut()
            ),
            -2005
        );
        assert!(row.private_data.is_null());
        assert_eq!(server.count(), 0, "blank evidence reached the service");
        thinkthen_row_free(&mut row);
        assert_eq!(
            thinkthen_run_one(
                client,
                question,
                b"evidence".as_ptr(),
                8,
                0,
                &mut row,
                ptr::null_mut()
            ),
            0
        );
        for start in [false, true] {
            let mut answer = start;
            assert_eq!(
                thinkthen_row_answer_bool(&row, &mut answer, ptr::null_mut()),
                4
            );
            assert_eq!(answer, start, "not sure must leave the answer untouched");
        }
        thinkthen_row_free(&mut row);
        thinkthen_question_free(question);
        thinkthen_client_free(client);
    }
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn single_c_spans_use_bytes_and_retain_the_original_match() {
    use std::mem::{size_of, zeroed};
    let server = loopback::Loopback::case(
        &serde_json::json!({"replies":[{"distribution":{"u1":0.0,"u2":1.0,"none":0.0}}]}),
    )
    .unwrap();
    let settings =
        serde_json::json!({"backend":"systemone","url":server.base(),"api_key":loopback::KEY})
            .to_string();
    let mut question = ptr::null_mut();
    // SAFETY: the handles and result owner remain live through every borrowed span read.
    unsafe {
        let client = client(&settings);
        assert_eq!(
            thinkthen_question_new(
                thinkthen::FunctionName::Find.abi(),
                b"Which line?".as_ptr(),
                11,
                &mut question,
                ptr::null_mut()
            ),
            0
        );
        let mut row: HostRow = zeroed();
        row.struct_size = size_of::<HostRow>() as u32;
        let field = "😀\nAda\n";
        assert_eq!(
            thinkthen_run_one(
                client,
                question,
                field.as_ptr(),
                field.len(),
                0,
                &mut row,
                ptr::null_mut()
            ),
            0
        );
        let mut found: SpanView = zeroed();
        assert_eq!(
            thinkthen_row_answer_span(&row, &mut found, ptr::null_mut()),
            0
        );
        assert_eq!((found.start, found.end), (5, 8));
        assert_eq!(
            std::slice::from_raw_parts(found.text.data, found.text.len),
            b"Ada"
        );
        thinkthen_row_free(&mut row);
        thinkthen_question_free(question);
        thinkthen_client_free(client);
    }
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn ranked_originals_follow_positions_and_outlive_calls() {
    use std::mem::{size_of, zeroed};
    let ranked = serde_json::json!({"function":"rank","question":"Priority?","levels":["low","high"],"top":1});
    let inputs: [&[u8]; 4] = [
        br#"{ "id":18446744073709551615, "body":"first" }"#,
        b"second",
        b"null",
        &[0xff],
    ];
    let records: Vec<_> = inputs
        .iter()
        .enumerate()
        .map(|(index, bytes)| RecordInput {
            struct_size: size_of::<RecordInput>() as u32,
            kind: if index == 0 || index == 2 { 1 } else { 0 },
            data: bytes.as_ptr(),
            len: bytes.len(),
        })
        .collect();
    let mut call = ptr::null_mut();
    // SAFETY: input descriptors remain readable; every handle and row is freed once.
    unsafe {
        let client = client(r#"{"backend":"stub"}"#);
        let question = question(ranked);
        assert_eq!(
            thinkthen_call_open_records_question(
                client,
                question,
                ptr::null(),
                records.as_ptr(),
                records.len(),
                size_of::<RecordInput>(),
                0,
                &mut call,
                ptr::null_mut()
            ),
            0
        );
        thinkthen_question_free(question);
        let mut rows = Vec::new();
        loop {
            let mut row: HostRow = zeroed();
            row.struct_size = size_of::<HostRow>() as u32;
            let status = thinkthen_call_next(call, &mut row, ptr::null_mut());
            if status == 1 {
                break;
            }
            assert_eq!(status, 0);
            rows.push(row);
        }
        thinkthen_call_free(call);
        thinkthen_client_free(client);
        assert_eq!(rows.len(), 3); // top one successful row, plus the two admission failures.
        assert_eq!(rows.iter().filter(|row| row.error_code == 0).count(), 1);
        for mut row in rows {
            let index = row.position as usize - 1;
            let mut original: RecordView = zeroed();
            assert_eq!(
                thinkthen_row_original(&row, &mut original, ptr::null_mut()),
                0
            );
            assert_eq!(original.kind, records[index].kind);
            assert_eq!(
                std::slice::from_raw_parts(original.data, original.len),
                inputs[index]
            );
            thinkthen_row_free(&mut row);
        }
    }
}

#[test]
fn streaming_rank_retains_invalid_original_bytes_after_its_call_and_client_are_freed() {
    use std::mem::{size_of, zeroed};
    let ranked = serde_json::json!({"function":"rank","question":"Priority?","levels":["low","high"],"top":1});
    let bytes = [0xff, 0, 0xfe];
    let mut call = ptr::null_mut();
    // SAFETY: input bytes remain live through admission; each output has one owner.
    unsafe {
        let client = client(r#"{"backend":"stub"}"#);
        let question = question(ranked);
        assert_eq!(
            thinkthen_call_open_question(
                client,
                question,
                ptr::null(),
                0,
                &mut call,
                ptr::null_mut()
            ),
            0
        );
        thinkthen_question_free(question);
        for kind in 0..2 {
            let mut row: HostRow = zeroed();
            row.struct_size = size_of::<HostRow>() as u32;
            assert_eq!(thinkthen_call_next(call, &mut row, ptr::null_mut()), 2);
            let status = if kind == 0 {
                thinkthen_call_send_text(call, bytes.as_ptr(), bytes.len(), ptr::null_mut())
            } else {
                thinkthen_call_send_json(call, bytes.as_ptr(), bytes.len(), ptr::null_mut())
            };
            assert_eq!(status, 0);
        }
        thinkthen_call_end_input(call);
        let mut rows = Vec::new();
        for _ in 0..2 {
            let mut row: HostRow = zeroed();
            row.struct_size = size_of::<HostRow>() as u32;
            assert_eq!(thinkthen_call_next(call, &mut row, ptr::null_mut()), 0);
            rows.push(row);
        }
        thinkthen_call_free(call);
        thinkthen_client_free(client);
        for (kind, mut row) in rows.into_iter().enumerate() {
            assert_eq!(row.position, kind as u64 + 1);
            assert_eq!(row.error_code, thinkthen::Code::RecordInvalid.abi());
            let mut original: RecordView = zeroed();
            assert_eq!(
                thinkthen_row_original(&row, &mut original, ptr::null_mut()),
                0
            );
            assert_eq!(original.kind, kind as u32);
            assert_eq!(
                std::slice::from_raw_parts(original.data, original.len),
                bytes
            );
            thinkthen_row_free(&mut row);
        }
    }
}

#[test]
fn kept_records_precede_one_aggregate_and_failed_rows_keep_originals() {
    use std::mem::{size_of, zeroed};
    let backend = fixture::Loopback::answering(|question| {
        let text = question["instructions"].as_str().unwrap();
        serde_json::json!({"type":"noul","noul":if text.contains("bad") {2.0} else if text.contains("keep") {0.95} else {0.05}})
    }).unwrap();
    let settings = serde_json::json!({"url":backend.base(),"api_key":fixture::KEY}).to_string();
    let kept = serde_json::json!({"function":"filter","question":"Keep?","threshold":0.8});
    let inputs = ["bad first", "keep middle", "no", "bad last"];
    let records: Vec<_> = inputs
        .iter()
        .map(|text| RecordInput {
            struct_size: size_of::<RecordInput>() as u32,
            kind: 0,
            data: text.as_ptr(),
            len: text.len(),
        })
        .collect();
    let mut call = ptr::null_mut();
    // SAFETY: counted inputs stay live; each initialized output is freed once.
    unsafe {
        let mut error: HostError = zeroed();
        error.struct_size = size_of::<HostError>() as u32;
        let client = client(&settings);
        let question = question(kept);
        assert_eq!(
            thinkthen_call_open_records_question(
                client,
                question,
                ptr::null(),
                records.as_ptr(),
                records.len(),
                size_of::<RecordInput>(),
                0,
                &mut call,
                &mut error
            ),
            0
        );
        thinkthen_question_free(question);
        let mut row: HostRow = zeroed();
        row.struct_size = size_of::<HostRow>() as u32;
        assert_eq!(thinkthen_call_next_kept(call, &mut row, &mut error), 0);
        assert_eq!(
            row.position, 2,
            "a failed first record must not interrupt the kept records"
        );
        assert_eq!(
            thinkthen_call_next_kept(call, &mut row, &mut error),
            -thinkthen::Code::BackendReply.abi()
        );
        assert_eq!(row.position, 0, "the aggregate is not a failed row");
        let message = std::str::from_utf8(std::slice::from_raw_parts(
            error.message.data,
            error.message.len,
        ))
        .unwrap();
        assert!(
            message.starts_with(
                "2 of 4 records failed; the first, at position 1, failed with backend.reply:"
            ),
            "{message}"
        );
        assert_eq!(thinkthen_call_next_kept(call, &mut row, &mut error), 1);
        let mut retained = Vec::new();
        for position in [1, 4] {
            let mut failure: HostRow = zeroed();
            failure.struct_size = size_of::<HostRow>() as u32;
            assert_eq!(
                thinkthen_call_next_failed(call, &mut failure, &mut error),
                0
            );
            assert_eq!(failure.position, position);
            assert_eq!(failure.error_code, thinkthen::Code::BackendReply.abi());
            retained.push(failure);
        }
        assert_eq!(thinkthen_call_next_failed(call, &mut row, &mut error), 1);
        thinkthen_call_free(call);
        thinkthen_client_free(client);
        for mut failure in retained {
            let mut original: RecordView = zeroed();
            assert_eq!(
                thinkthen_row_original(&failure, &mut original, &mut error),
                0
            );
            assert_eq!(
                std::slice::from_raw_parts(original.data, original.len),
                inputs[failure.position as usize - 1].as_bytes()
            );
            thinkthen_row_free(&mut failure);
        }
        thinkthen_row_free(&mut row);
        thinkthen_error_free(&mut error);
    }
}
