#![cfg(test)]
#![allow(
    unsafe_code,
    reason = "exercise native span projections in each offset unit"
)]
//! A row's span counts the record's text in the unit the call was opened with.
use std::{
    mem::{size_of, zeroed},
    ptr,
};
use thinkthen_ffi::*;

#[test]
fn streamed_spans_keep_each_native_unit() {
    let server = loopback::Loopback::case(&serde_json::json!({"replies":[
        {"distribution":{"u1":0.1,"u2":0.9,"none":0}}
    ]}))
    .unwrap();
    let settings =
        serde_json::json!({"backend":"systemone","url":server.base(),"api_key":loopback::KEY})
            .to_string();
    let text = "é🦀\r\n E\u{301}lise";
    // SAFETY: every handle and exclusive output is initialized, retained and freed once.
    unsafe {
        let mut opened = ptr::null_mut();
        assert_eq!(
            thinkthen_settings_from_json(
                settings.as_ptr(),
                settings.len(),
                &mut opened,
                ptr::null_mut()
            ),
            0
        );
        let mut client = ptr::null_mut();
        assert_eq!(
            thinkthen_client_open(opened, &mut client, ptr::null_mut()),
            0
        );
        thinkthen_settings_free(opened);
        let mut question = ptr::null_mut();
        assert_eq!(
            thinkthen_question_new(
                7,
                b"Which line?".as_ptr(),
                11,
                &mut question,
                ptr::null_mut()
            ),
            0
        );
        for (unit, start, end) in [(0, 8, 16), (1, 5, 12), (2, 4, 11), (3, 5, 11)] {
            let mut call = ptr::null_mut();
            assert_eq!(
                thinkthen_call_open_question(
                    client,
                    question,
                    ptr::null(),
                    unit,
                    &mut call,
                    ptr::null_mut()
                ),
                0
            );
            let mut row: HostRow = zeroed();
            row.struct_size = size_of::<HostRow>() as u32;
            assert_eq!(
                thinkthen_call_next(call, &mut row, ptr::null_mut()),
                THINKTHEN_NEEDS_INPUT
            );
            assert_eq!(
                thinkthen_call_send_text(call, text.as_ptr(), text.len(), ptr::null_mut()),
                0
            );
            thinkthen_call_end_input(call);
            assert_eq!(thinkthen_call_next(call, &mut row, ptr::null_mut()), 0);
            thinkthen_call_free(call);
            let mut span = SpanView::default();
            assert_eq!(
                thinkthen_row_answer_span(&row, &mut span, ptr::null_mut()),
                0
            );
            assert_eq!((span.start, span.end), (start, end));
            assert_eq!(
                std::slice::from_raw_parts(span.text.data, span.text.len),
                " E\u{301}lise".as_bytes()
            );
            thinkthen_row_free(&mut row);
        }
        thinkthen_question_free(question);
        thinkthen_client_free(client);
    }
    assert_eq!(server.count(), 4);
}
