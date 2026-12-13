#![cfg(test)]
//! The row readers C++ uses in place of a value snapshot borrow the row itself.
#![allow(unsafe_code, reason = "drive the C row readers as a C caller does")]
use crate::{row::Domain, values::ValueHandle, *};
use serde_json::{Value, json};
use std::{mem::size_of, sync::Arc};
use thinkthen::{Code, results::AnyRow};

fn row(fields: Value) -> HostRow {
    let mut saved =
        json!({"position":1,"source":{"question_identity":"q","backend":"stub","model":"m"}});
    saved
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    let any: AnyRow = serde_json::from_value(saved).unwrap();
    HostRow::from_value(
        size_of::<HostRow>() as u32,
        ValueHandle::from_any(any),
        Arc::new(Domain::default()),
    )
    .unwrap()
}

fn text(view: &TextView) -> &str {
    // SAFETY: the view borrows UTF-8 bytes the live row owns.
    unsafe { std::str::from_utf8(std::slice::from_raw_parts(view.data, view.len)).unwrap() }
}

fn refused(rc: i32, error: &mut HostError, code: Code) {
    assert_eq!(rc, -code.abi());
    assert_eq!(error.code, code.abi());
    // SAFETY: the error was initialized and is freed once.
    unsafe { thinkthen_error_free(error) };
}

#[test]
fn a_choose_row_reads_its_word_and_refuses_another_function() {
    let mut error = HostError::empty(size_of::<HostError>() as u32);
    let mut choose =
        row(json!({"function":"choose","status":"answered","answer":"billing","probability":0.9}));
    let mut unsure = row(json!({"function":"choose","status":"unsure","probability":0.4}));
    let mut decide =
        row(json!({"function":"decide","status":"answered","answer":true,"probability":0.9}));
    let mut out = TextView::default();
    // SAFETY: each row and output slot lives until its matching free.
    unsafe {
        assert_eq!(
            thinkthen_row_answer_choice_text(&choose, &mut out, &mut error),
            THINKTHEN_OK
        );
        assert_eq!(text(&out), "billing");
        let before = out;
        assert_eq!(
            thinkthen_row_answer_choice_text(&unsure, &mut out, &mut error),
            THINKTHEN_UNSURE
        );
        assert_eq!(
            out.data, before.data,
            "not sure leaves the output unchanged"
        );
        let rc = thinkthen_row_answer_choice_text(&decide, &mut out, &mut error);
        refused(rc, &mut error, Code::UsageFunction);
        thinkthen_row_free(&mut choose);
        thinkthen_row_free(&mut unsure);
        thinkthen_row_free(&mut decide);
    }
}

#[test]
fn a_tag_row_reads_its_labels_in_order_and_refuses_another_function() {
    let mut error = HostError::empty(size_of::<HostError>() as u32);
    let mut tag =
        row(json!({"function":"tag","status":"answered","answer":["shipping","billing"]}));
    let mut none = row(json!({"function":"tag","status":"answered","answer":[]}));
    let mut decide =
        row(json!({"function":"decide","status":"answered","answer":true,"probability":0.9}));
    let (mut labels, mut count) = (std::ptr::null(), 99usize);
    // SAFETY: each row and output slot lives until its matching free.
    unsafe {
        assert_eq!(
            thinkthen_row_answer_tag_labels(&tag, &mut labels, &mut count, &mut error),
            THINKTHEN_OK
        );
        let read: Vec<&str> = std::slice::from_raw_parts(labels, count)
            .iter()
            .map(text)
            .collect();
        assert_eq!(read, ["shipping", "billing"]);
        assert_eq!(
            thinkthen_row_answer_tag_labels(&none, &mut labels, &mut count, &mut error),
            THINKTHEN_OK
        );
        assert_eq!(count, 0, "no label is a real answer");
        let rc = thinkthen_row_answer_tag_labels(&decide, &mut labels, &mut count, &mut error);
        refused(rc, &mut error, Code::UsageFunction);
        thinkthen_row_free(&mut tag);
        thinkthen_row_free(&mut none);
        thinkthen_row_free(&mut decide);
    }
}

#[test]
fn a_row_reads_its_source_and_its_name_when_it_has_one() {
    let mut error = HostError::empty(size_of::<HostError>() as u32);
    let mut unnamed =
        row(json!({"function":"decide","status":"answered","answer":true,"probability":0.9}));
    let mut named = row(
        json!({"function":"decide","status":"answered","answer":true,
        "probability":0.9,"source":{"name":"triage","question_identity":"q2","backend":"stub","model":"m2"}}),
    );
    // SAFETY: each row and output slot lives until its matching free.
    unsafe {
        let mut source: SourceView = std::mem::zeroed();
        assert_eq!(
            thinkthen_row_source(&named, &mut source, &mut error),
            THINKTHEN_OK
        );
        assert_eq!(text(&source.question_identity), "q2");
        assert_eq!(text(&source.model), "m2");
        assert_eq!(source.backend, thinkthen::BackendName::Stub.abi());
        let mut name = TextView::default();
        assert_eq!(
            thinkthen_row_source_name(&named, &mut name, &mut error),
            THINKTHEN_OK
        );
        assert_eq!(text(&name), "triage");
        assert_eq!(
            thinkthen_row_source_name(&unnamed, &mut name, &mut error),
            THINKTHEN_OK
        );
        assert!(name.data.is_null(), "a run with no name has none");
        thinkthen_row_free(&mut unnamed);
        thinkthen_row_free(&mut named);
    }
}

#[test]
fn a_row_says_whether_it_has_detail() {
    let mut error = HostError::empty(size_of::<HostError>() as u32);
    let mut with = row(
        json!({"function":"choose","status":"answered","answer":"billing",
        "probability":0.9,"detail":{"labels":{"billing":0.9,"other":0.1}}}),
    );
    let mut without =
        row(json!({"function":"choose","status":"answered","answer":"billing","probability":0.9}));
    let mut failed = row(
        json!({"function":"choose","status":"failed","error":{"code":"record.json","message":"x"}}),
    );
    let mut out = 7u8;
    // SAFETY: each row and output slot lives until its matching free.
    unsafe {
        assert_eq!(
            thinkthen_row_has_detail(&with, &mut out, &mut error),
            THINKTHEN_OK
        );
        assert_eq!(out, 1);
        assert_eq!(
            thinkthen_row_has_detail(&without, &mut out, &mut error),
            THINKTHEN_OK
        );
        assert_eq!(out, 0);
        out = 7;
        assert_eq!(
            thinkthen_row_has_detail(&failed, &mut out, &mut error),
            THINKTHEN_OK
        );
        assert_eq!(out, 0, "a failed row has no detail");
        thinkthen_row_free(&mut with);
        thinkthen_row_free(&mut without);
        thinkthen_row_free(&mut failed);
    }
}
