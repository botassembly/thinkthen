#![cfg(test)]
#![allow(
    unsafe_code,
    reason = "drive the C one-record call as a C program does"
)]
//! One-record calls on the stub backend answer every record whole; the log gives rows per second.
use std::mem::{size_of, zeroed};
use std::ptr;
use std::time::Instant;
use thinkthen_ffi::*;

#[test]
fn stub_one_record_calls_answer_every_record() {
    const COUNT: usize = 2000;
    let mut client = ptr::null_mut();
    let mut settings = ptr::null_mut();
    let mut question = ptr::null_mut();
    // SAFETY: every handle and output row stays live until its matching free below.
    unsafe {
        assert_eq!(thinkthen_settings_new(&mut settings, ptr::null_mut()), 0);
        assert_eq!(
            thinkthen_settings_set_backend(settings, 3, ptr::null_mut()),
            0
        );
        assert_eq!(
            thinkthen_client_open(settings, &mut client, ptr::null_mut()),
            0
        );
        thinkthen_settings_free(settings);
        assert_eq!(
            thinkthen_question_new(1, b"Ready?".as_ptr(), 6, &mut question, ptr::null_mut()),
            0
        );
        let mut row: HostRow = zeroed();
        row.struct_size = size_of::<HostRow>() as u32;
        let start = Instant::now();
        for index in 0..COUNT {
            let text = format!("record {index}");
            assert_eq!(
                thinkthen_run_one(
                    client,
                    question,
                    text.as_ptr(),
                    text.len(),
                    0,
                    &mut row,
                    ptr::null_mut()
                ),
                0,
                "record {index} did not come back answered"
            );
            let mut answer = false;
            assert_eq!(
                thinkthen_row_answer_bool(&row, &mut answer, ptr::null_mut()),
                0
            );
            assert_eq!((row.function, row.position), (1, 1));
        }
        let elapsed = start.elapsed();
        thinkthen_row_free(&mut row);
        thinkthen_question_free(question);
        thinkthen_client_free(client);
        #[allow(
            clippy::print_stderr,
            reason = "the measurement is this test's log line"
        )]
        {
            eprintln!(
                "stub one-record throughput: {COUNT} rows in {elapsed:?}, {:.0} rows per second",
                COUNT as f64 / elapsed.as_secs_f64()
            );
        }
    }
}
