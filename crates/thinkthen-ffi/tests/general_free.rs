#![cfg(test)]
#![allow(unsafe_code, reason = "drive the general call through its C functions")]
//! Freeing a general call never waits for its thread; freeing its client does.
//! This file holds one test, so the only operation thread in the process is its audit's.
mod support;

use serde_json::{Value, json};
use std::ptr;
use std::time::{Duration, Instant};
use thinkthen_ffi::*;

/// The JSON a buffer holds; the buffer is freed.
fn take(buffer: &mut Buffer) -> Value {
    // SAFETY: the library wrote len readable bytes at data.
    let value =
        serde_json::from_slice(unsafe { std::slice::from_raw_parts(buffer.data, buffer.len) })
            .unwrap();
    // SAFETY: the buffer is the library's and is read no more.
    unsafe { thinkthen_buffer_free(buffer) };
    value
}

fn open(client: *const ClientHandle, request: &str) -> *mut GeneralHandle {
    let (mut call, mut error) = (ptr::null_mut(), Buffer::default());
    // SAFETY: client is live; counted input and exclusive outputs live until return.
    let status = unsafe {
        thinkthen_general_open(
            client,
            request.as_ptr(),
            request.len(),
            &mut call,
            &mut error,
        )
    };
    assert_eq!(status, 0);
    call
}

/// The client's running totals, read through the general call.
fn usage(client: *const ClientHandle) -> Value {
    let call = open(client, r#"{"operation": "usage"}"#);
    let (mut result, mut error) = (Buffer::default(), Buffer::default());
    // SAFETY: this thread alone drives the live call; outputs are exclusive.
    let status = unsafe { thinkthen_general_next(call, &mut result, &mut error) };
    assert_eq!(status, 0);
    let totals = take(&mut result);
    // SAFETY: every use of the call has returned.
    unsafe { thinkthen_general_free(call) };
    totals
}

/// The threads of this process that run a general call's operation.
#[cfg(target_os = "linux")]
fn operation_threads() -> usize {
    std::fs::read_dir("/proc/self/task")
        .unwrap()
        .filter(|task| {
            let comm = task.as_ref().unwrap().path().join("comm");
            // Linux keeps the first 15 bytes of a thread's name.
            std::fs::read_to_string(comm).is_ok_and(|name| name.trim() == "thinkthen-opera")
        })
        .count()
}

#[test]
fn freeing_a_busy_audit_returns_at_once_and_its_client_waits_for_the_audit_to_end() {
    let options =
        json!({"settings": {"backend": "stub"}, "language": "c", "offsets": "utf8"}).to_string();
    let (mut client, mut error) = (ptr::null_mut(), Buffer::default());
    // SAFETY: counted input and exclusive outputs live until return.
    let status = unsafe {
        thinkthen_general_client_open(options.as_ptr(), options.len(), &mut client, &mut error)
    };
    assert_eq!(status, 0);
    let call = open(client, &support::busy_audit());
    // A read waits for the audit's report; the first read starts the audit on its own thread.
    let address = call as usize;
    let reader = std::thread::spawn(move || {
        let (mut result, mut error) = (Buffer::default(), Buffer::default());
        // SAFETY: this thread alone drives the call until it is joined; outputs are exclusive.
        let status = unsafe {
            thinkthen_general_next(address as *mut GeneralHandle, &mut result, &mut error)
        };
        (status, take(&mut error))
    });
    // The client counts the audit once its thread starts, just before the read waits; a
    // cancel that lands before the wait gives the same answer.
    let deadline = Instant::now() + Duration::from_secs(120);
    while usage(client)["active_calls"] == 0 {
        assert!(!reader.is_finished(), "the read ended before the audit ran");
        assert!(
            Instant::now() < deadline,
            "the audit did not start in two minutes"
        );
        std::thread::yield_now();
    }
    let begun = Instant::now();
    // SAFETY: cancel may run while another thread reads.
    unsafe { thinkthen_general_cancel(call) };
    let (status, error) = reader.join().unwrap();
    let woken = begun.elapsed();
    assert_eq!(error["code"], "local.cancelled", "{status} {error}");
    let begun = Instant::now();
    // SAFETY: the reader has returned, so no use of the call remains.
    unsafe { thinkthen_general_free(call) };
    let freed = begun.elapsed();
    // The read ended long before the audit, which runs on and which its client still counts; a
    // busy build machine can take tens of milliseconds to run the woken reader.
    assert!(woken < Duration::from_millis(500), "{woken:?}");
    assert!(freed < Duration::from_millis(50), "{freed:?}");
    // The audit may end at any moment, and its thread outlives its count, so the threads are
    // read first: the count can then fall below them, but never rise above.
    #[cfg(target_os = "linux")]
    let threads = operation_threads();
    let active = usage(client)["active_calls"].as_u64().unwrap();
    #[cfg(target_os = "linux")]
    assert!(
        active <= threads as u64 && threads <= 1,
        "{active} {threads}"
    );
    assert!(active <= 1, "{active}");
    // SAFETY: every use of the client has returned.
    unsafe { thinkthen_client_free(client) };
    // Freeing the client waited for the audit's thread to end.
    #[cfg(target_os = "linux")]
    assert_eq!(operation_threads(), 0);
}
