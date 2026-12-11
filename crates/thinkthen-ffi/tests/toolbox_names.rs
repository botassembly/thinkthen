#![cfg(test)]
#![allow(unsafe_code, reason = "exercise the public counted toolbox API")]
//! A saved toolbox keeps exact names: two spellings of one letter are two entries.
use std::ptr;
use thinkthen_ffi::*;

#[test]
fn admitted_names_are_exact_and_survive_the_toolbox() {
    let saved = r#"{"entries":{"é":{"question":{"function":"decide","question":"First?"}},"é":{"question":{"function":"decide","question":"Second?"}}}}"#;
    // SAFETY: counted input and initialized exclusive outputs live through each call.
    unsafe {
        let mut toolbox = ptr::null_mut();
        assert_eq!(
            thinkthen_toolbox_from_json(saved.as_ptr(), saved.len(), &mut toolbox, ptr::null_mut()),
            THINKTHEN_OK
        );
        for name in ["é", "e\u{301}"] {
            let mut question = ptr::null_mut();
            assert_eq!(
                thinkthen_toolbox_select(
                    toolbox,
                    name.as_ptr(),
                    name.len(),
                    &mut question,
                    ptr::null_mut()
                ),
                THINKTHEN_OK
            );
            thinkthen_question_free(question);
        }
        thinkthen_toolbox_free(toolbox);
    }
}
