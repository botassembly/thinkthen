#![cfg(test)]
#![allow(unsafe_code, reason = "read a failure's class through C")]
//! A C caller reads a failure's class through thinkthen_code_class. The core gives each
//! code its class; the shared cases check the class of every failure they end in.
use std::ffi::CStr;
use std::ptr;
use thinkthen_ffi::*;

fn class(status: i32) -> &'static str {
    assert!(status < 0, "expected a failure, got {status}");
    // SAFETY: a known code's class is a static NUL-terminated string.
    unsafe { CStr::from_ptr(thinkthen_code_class(status)) }
        .to_str()
        .unwrap()
}

fn decide() -> *mut QuestionHandle {
    let wording = "Does the customer ask for a refund?";
    let mut question = ptr::null_mut();
    // SAFETY: the wording and the output slot are live until return.
    let status = unsafe {
        thinkthen_question_new(
            1,
            wording.as_ptr(),
            wording.len(),
            &mut question,
            ptr::null_mut(),
        )
    };
    assert_eq!(status, 0);
    question
}

#[test]
fn a_bad_band_is_a_usage_error() {
    let question = decide();
    // SAFETY: the question is live until its free.
    unsafe {
        assert_eq!(
            class(thinkthen_question_set_band(
                question,
                0.8,
                0.2,
                ptr::null_mut()
            )),
            "usage"
        );
        thinkthen_question_free(question);
    }
}
