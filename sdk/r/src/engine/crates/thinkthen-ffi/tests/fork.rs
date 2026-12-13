#![cfg(test)]
#![cfg(unix)]
#![allow(
    unsafe_code,
    reason = "fork, and drive the general call through its C functions"
)]
//! A process that has used the library forks, and the child opens its own client and
//! waits on its calls, timed and not, as the parent can. On macOS a wait that parks the
//! forking thread uses a semaphore the child did not inherit, and the child traps.
//! Its own test program: it forks the process, so no other test may hold a lock then.

mod support;

use loopback::{KEY, Loopback};
use serde_json::{Value, json};
use std::io::{PipeWriter, Read, Write};
use std::ptr;
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};
use thinkthen_ffi::*;

unsafe extern "C" {
    fn fork() -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn _exit(status: i32) -> !;
    fn alarm(seconds: u32) -> u32;
}

/// The wait each timed read asks for.
const LIMIT: u32 = 50;

/// A read's outcome: a result, the end (`None`), or a status with its error.
type Reading = Result<Option<Value>, (i32, Value)>;

/// The JSON a buffer holds; the buffer is freed.
fn take(buffer: &mut Buffer) -> Value {
    // SAFETY: the library wrote len readable bytes at data.
    let value =
        serde_json::from_slice(unsafe { std::slice::from_raw_parts(buffer.data, buffer.len) })
            .unwrap_or(Value::Null);
    // SAFETY: the buffer is the library's and is read no more.
    unsafe { thinkthen_buffer_free(buffer) };
    value
}

fn outcome(status: i32, result: &mut Buffer, error: &mut Buffer) -> Reading {
    match status {
        0 => Ok(Some(take(result))),
        1 => Ok(None),
        THINKTHEN_PENDING => Err((status, Value::Null)),
        status => Err((status, take(error))),
    }
}

fn next(call: *mut GeneralHandle) -> Reading {
    let (mut result, mut error) = (Buffer::default(), Buffer::default());
    // SAFETY: this thread alone drives the live call; outputs are exclusive.
    let status = unsafe { thinkthen_general_next(call, &mut result, &mut error) };
    outcome(status, &mut result, &mut error)
}

fn next_within(call: *mut GeneralHandle) -> Reading {
    let (mut result, mut error) = (Buffer::default(), Buffer::default());
    // SAFETY: this thread alone drives the live call; outputs are exclusive.
    let status = unsafe { thinkthen_general_next_within(call, LIMIT, &mut result, &mut error) };
    outcome(status, &mut result, &mut error)
}

/// Timed reads until one gives something other than "not yet".
fn until_ready(call: *mut GeneralHandle) -> Reading {
    let deadline = Instant::now() + Duration::from_secs(120);
    while Instant::now() < deadline {
        let read = next_within(call);
        if read != Err((THINKTHEN_PENDING, Value::Null)) {
            return read;
        }
    }
    Err((0, json!("nothing came in two minutes of timed reads")))
}

fn open_client(options: &Value) -> *mut ClientHandle {
    let options = options.to_string();
    let (mut client, mut error) = (ptr::null_mut(), Buffer::default());
    // SAFETY: counted input and exclusive outputs live until return.
    let status = unsafe {
        thinkthen_general_client_open(options.as_ptr(), options.len(), &mut client, &mut error)
    };
    assert_eq!(status, 0, "{}", take(&mut error));
    client
}

fn open(client: *const ClientHandle, request: &Value) -> *mut GeneralHandle {
    let request = request.to_string();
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
    assert_eq!(status, 0, "{}", take(&mut error));
    call
}

/// A System One server that holds each request until the test sends on the gate.
fn gated() -> (Loopback, mpsc::Sender<()>) {
    let (gate, opened) = mpsc::channel::<()>();
    let opened = Mutex::new(opened);
    let server = Loopback::answering(move |_| {
        let _ = opened.lock().unwrap().recv();
        json!({"type": "noul", "noul": 0.9})
    })
    .unwrap();
    (server, gate)
}

/// How the child reads: one ask held at the backend, and perhaps a usage call that runs on
/// the call's own thread and waits for the ask to settle.
#[derive(Clone, Copy, Debug)]
enum Reads {
    /// The ask alone: a timed read, then a blocking one.
    Ask,
    /// Settled usage read with timed reads while the ask is held.
    UsageTimed,
    /// Settled usage read with one blocking read while the ask is held.
    UsageBlocking,
}

/// The child's part: open a client, hold an ask, read as `reads` says, and write one byte
/// to `ready` once the backend may answer.
fn child(reads: Reads, url: &str, mut ready: PipeWriter) {
    let pending = Err((THINKTHEN_PENDING, Value::Null));
    let client = open_client(&json!({"settings": {"backend": "systemone", "url": url,
        "api_key": KEY, "retry": {"max_retries": 0}}, "language": "c", "offsets": "utf8"}));
    let ask = open(
        client,
        &json!({"operation": "ask", "records": ["Ready."],
            "question": {"function": "decide", "question": "Ready?"}}),
    );
    // SAFETY: the call is live until it is freed below.
    unsafe { thinkthen_general_end_input(ask) };
    if matches!(reads, Reads::Ask) {
        assert_eq!(next_within(ask), pending);
        ready.write_all(b"1").unwrap();
        let row = next(ask).unwrap().unwrap();
        assert_eq!(row["answer"], true, "{row}");
        assert_eq!(next(ask), Ok(None));
        // SAFETY: every use of the call and client has returned.
        unsafe {
            thinkthen_general_free(ask);
            thinkthen_client_free(client);
        }
        return;
    }
    let usage = open(client, &json!({"operation": "usage", "settled": true}));
    let totals = if matches!(reads, Reads::UsageTimed) {
        assert_eq!(next_within(usage), pending);
        assert_eq!(next_within(ask), pending);
        ready.write_all(b"1").unwrap();
        until_ready(usage)
    } else {
        ready.write_all(b"1").unwrap();
        next(usage)
    };
    let totals = totals.unwrap().unwrap();
    assert_eq!(totals["active_calls"], 0, "{totals}");
    assert_eq!(totals["responses"], 1, "{totals}");
    assert_eq!(next(usage), Ok(None));
    assert_eq!(until_ready(ask).unwrap().unwrap()["answer"], true);
    assert_eq!(next(ask), Ok(None));
    // SAFETY: every use of the calls and client has returned.
    unsafe {
        thinkthen_general_free(usage);
        thinkthen_general_free(ask);
        thinkthen_client_free(client);
    }
}

/// Fork, run `reads` in the child, and give the child's wait status: 0 when it exited cleanly.
fn forked(reads: Reads) -> i32 {
    let (server, gate) = gated();
    let (mut ready, written) = std::io::pipe().unwrap();
    // SAFETY: the child runs only `child`, then leaves without unwinding or running exit
    // handlers that belong to the parent.
    let pid = unsafe { fork() };
    assert!(pid >= 0, "fork failed");
    if pid == 0 {
        drop(ready);
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            child(reads, server.base(), written);
        }));
        if let Err(cause) = &ran {
            let said = cause
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| cause.downcast_ref::<&str>().copied())
                .unwrap_or("a panic");
            let _ = writeln!(std::io::stderr(), "child {reads:?}: {said}");
        }
        // SAFETY: the child ends here, as a forked child must.
        unsafe { _exit(i32::from(ran.is_err())) };
    }
    drop(written);
    // One byte once the child has read "not yet"; none if it ended first.
    let mut byte = [0];
    let _ = ready.read(&mut byte);
    let _ = gate.send(());
    let mut status = 0;
    // SAFETY: pid is this process's child, and status is a live output.
    assert_eq!(unsafe { waitpid(pid, &mut status, 0) }, pid);
    drop(gate);
    status
}

#[test]
fn a_forked_child_opens_its_own_client_and_waits_on_its_calls() {
    // The parent uses the library first: a settled usage read on the call's own thread, and
    // a thread park, so this thread has slept as any earlier wait would leave it.
    let parent = open_client(&json!({"settings": {"backend": "stub"}, "language": "c",
        "offsets": "utf8"}));
    let usage = open(parent, &json!({"operation": "usage", "settled": true}));
    assert_eq!(next(usage).unwrap().unwrap()["active_calls"], 0);
    // SAFETY: every use of the call has returned.
    unsafe { thinkthen_general_free(usage) };
    std::thread::park_timeout(Duration::from_millis(1));
    let statuses: Vec<_> = [Reads::Ask, Reads::UsageTimed, Reads::UsageBlocking]
        .into_iter()
        .map(|reads| (reads, forked(reads)))
        .collect();
    // SAFETY: every use of the client has returned.
    unsafe { thinkthen_client_free(parent) };
    // A wait status of 0 is a clean exit; 5 is SIGTRAP.
    assert!(
        statuses.iter().all(|(_, status)| *status == 0),
        "child wait statuses: {statuses:?}"
    );
}

/// One result of an operation that gives one, such as usage.
fn report(client: *const ClientHandle, request: &Value) -> Value {
    let call = open(client, request);
    let result = next(call).unwrap().unwrap();
    // SAFETY: every use of the call has returned.
    unsafe { thinkthen_general_free(call) };
    result
}

#[test]
fn a_forked_child_frees_a_client_whose_freed_audit_runs_only_in_the_parent() {
    let client = open_client(&json!({"settings": {"backend": "stub"}, "language": "c",
        "offsets": "utf8"}));
    let audit = open(
        client,
        &serde_json::from_str(&support::busy_audit()).unwrap(),
    );
    // The first read starts the audit on its own thread, which the client counts.
    assert_eq!(next_within(audit), Err((THINKTHEN_PENDING, Value::Null)));
    // SAFETY: cancel and free run after every other use of the call has returned.
    unsafe {
        thinkthen_general_cancel(audit);
        thinkthen_general_free(audit);
    }
    let usage = json!({"operation": "usage"});
    assert_eq!(report(client, &usage)["active_calls"], 1);
    // SAFETY: the child reads the client's usage, frees it and leaves without unwinding.
    let pid = unsafe { fork() };
    assert!(pid >= 0, "fork failed");
    if pid == 0 {
        // A child that waits for the parent's thread dies of the alarm instead of hanging.
        // SAFETY: alarm only schedules a signal for this process.
        unsafe { alarm(60) };
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // The audit's thread is the parent's, so the child counts and waits for none.
            let settled = report(client, &json!({"operation": "usage", "settled": true}));
            assert_eq!(settled["active_calls"], 0, "{settled}");
            // SAFETY: every use of the client in the child has returned.
            unsafe { thinkthen_client_free(client) };
        }));
        if ran.is_err() {
            let _ = writeln!(std::io::stderr(), "the child waited on the parent's audit");
        }
        // SAFETY: the child ends here, as a forked child must.
        unsafe { _exit(i32::from(ran.is_err())) };
    }
    let mut status = 0;
    // SAFETY: pid is this process's child, and status is a live output.
    assert_eq!(unsafe { waitpid(pid, &mut status, 0) }, pid);
    assert_eq!(status, 0, "child wait status");
    // SAFETY: every use of the client has returned; the parent still waits for its audit.
    unsafe { thinkthen_client_free(client) };
}
