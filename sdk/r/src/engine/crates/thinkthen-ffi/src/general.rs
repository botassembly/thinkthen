//! The general call: a request as JSON in, each result and every error as JSON out.
#![allow(
    unsafe_code,
    reason = "exports borrow counted foreign inputs and own the buffers they return"
)]
use crate::exports::{THINKTHEN_END, THINKTHEN_NEEDS_INPUT, THINKTHEN_OK, guarded};
use crate::memory::{bytes, live, text};
use crate::{Buffer, ClientHandle};
use std::{cell::UnsafeCell, ptr, time::Duration};
use thinkthen::{Cancel, Code, Error, OperationCall, Record, Step, layer};

/// A timed wait ended with nothing to give; the call is unchanged, so wait again.
pub const THINKTHEN_PENDING: i32 = 3;

/// An open general call. One thread drives it at a time; thinkthen_general_cancel may run on
/// any thread. Free it with thinkthen_general_free.
#[derive(Debug)]
pub struct GeneralHandle {
    call: UnsafeCell<OperationCall>,
    cancel: Cancel,
}

/// A failure's code and its JSON, ready for the caller's error buffer.
struct Failure(Code, String);
impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self(
            error.code(),
            thinkthen::error_json(&error, std::iter::empty()),
        )
    }
}

/// Run one export: empty the error buffer, then on failure fill it with the
/// error's JSON and return the negative of its code.
unsafe fn reported(error: *mut Buffer, run: impl FnOnce() -> Result<i32, Failure>) -> i32 {
    /* SAFETY: a non-NULL error is a writable buffer whose old contents the caller freed. */
    unsafe {
        if !error.is_null() {
            error.write(Buffer::default());
        }
        match guarded(run).unwrap_or_else(|_| Err(layer::internal_error().into())) {
            Ok(status) => status,
            Err(Failure(code, json)) => {
                if !error.is_null() {
                    error.write(Buffer::new(json));
                }
                -code.abi()
            }
        }
    }
}

/// Borrow a writable output slot, or fail with the ABI error when it is NULL.
unsafe fn slot<'a, T>(out: *mut T) -> Result<&'a mut T, Error> {
    /* SAFETY: the caller lends a writable slot or NULL until the export returns. */
    unsafe { out.as_mut() }.ok_or_else(layer::abi_error)
}

/// The call the caller's one driving thread lends exclusively.
unsafe fn driven<'a>(call: *const GeneralHandle) -> Result<&'a mut OperationCall, Error> {
    /* SAFETY: only the sole driver accesses this cell of a live call; cancel uses the token. */
    unsafe { Ok(&mut *live(call)?.call.get()) }
}

/// Open a client for the general call from options JSON.
///
/// options is an object: "language" names the caller's language, such as "go", so hints in
/// errors name its functions; "offsets" is the unit text positions count in, such as "utf8" or
/// "utf16"; and "settings", when present, holds the client settings. Without "settings", the
/// environment chooses them, as for thinkthen_client_open with NULL settings. Three optional
/// members limit the client's general calls, for a host that runs other people's requests:
/// "operations" lists the operations they may run, such as ["ask", "describe"];
/// "allow_shell": false refuses a request that asks to start a program; and
/// "other_backends": false keeps calls to the backend the client was opened with, reading no
/// other backend's settings or key. A missing member allows everything it governs: every
/// operation, programs, or other backends. So a host that runs other people's requests sets
/// all three; listing "experiment" still lets a request start a program unless "allow_shell"
/// is false. null for any of them is refused, never read as no limit. They limit only the
/// general calls this client opens, not the older typed functions given the same client.
/// "max_request_bytes", a positive whole number, lowers or raises the most bytes a request may
/// hold, 64 MiB unless set; a larger request fails with -THINKTHEN_CODE_USAGE_QUESTION before
/// it is read. A call the first three refuse fails with
/// -THINKTHEN_CODE_USAGE_NOT_ALLOWED before it reads a file, writes a file, starts a program or
/// sends a request, and describe lists only the operations they allow. Returns
/// THINKTHEN_OK with *out set, or a negative code with *out set to NULL and the error's JSON in
/// *error: -THINKTHEN_CODE_USAGE_SETTINGS for options that are not valid, another usage code
/// for settings that are not valid, or -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8 or
/// out is NULL. Free *out with thinkthen_client_free.
/// # Safety
/// Any thread may call this. options points to len readable bytes, or to a NUL-terminated
/// string when len is THINKTHEN_NUL_TERMINATED; it is copied before return. out is writable.
/// error is NULL or a writable buffer; it is overwritten, not freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_general_client_open(
    options: *const u8,
    len: usize,
    out: *mut *mut ClientHandle,
    error: *mut Buffer,
) -> i32 {
    /* SAFETY: counted input and outputs obey their documented extents. */
    unsafe {
        reported(error, || {
            let out = slot(out)?;
            *out = ptr::null_mut();
            let opening = layer::opening(text(options, len)?, |name| std::env::var(name).ok())?;
            let engine = crate::engine(opening.settings)?;
            *out = Box::into_raw(Box::new(ClientHandle(
                engine,
                opening.language,
                opening.offsets,
                opening.allowed,
            )));
            Ok(THINKTHEN_OK)
        })
    }
}

/// Open a general call from request JSON, such as {"operation": "describe"}.
///
/// The request names its operation; {"operation": "describe"} lists every operation with the
/// schemas of its request and results, the error codes with their classes, and the interface
/// version. client may be NULL for an operation that needs no backend, such as describe or
/// admit, which checks a request as opening it would and runs nothing. With no client, the
/// request may name the caller's "language", as a client's options do, such as "r", so hints
/// name its functions; without one they name C's. With a client, its own language words them
/// and a request may not name one. Returns THINKTHEN_OK with *out set, or a negative code with *out set
/// to NULL and the error's JSON in *error: a usage code for a request that is not valid, the
/// client's set-up error, or -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8, out is
/// NULL, or the operation needs a client and client is NULL. Free *out with
/// thinkthen_general_free.
/// # Safety
/// Any thread may call this. client is NULL or live, and may be freed after return. request
/// points to len readable bytes, or to a NUL-terminated string when len is
/// THINKTHEN_NUL_TERMINATED; it is copied before return. out is writable. error is NULL or a
/// writable buffer; it is overwritten, not freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_general_open(
    client: *const ClientHandle,
    request: *const u8,
    len: usize,
    out: *mut *mut GeneralHandle,
    error: *mut Buffer,
) -> i32 {
    /* SAFETY: the caller lends a NULL or live client, counted input and an exclusive slot. */
    unsafe {
        reported(error, || {
            let out = slot(out)?;
            *out = ptr::null_mut();
            let call = match client.as_ref() {
                None => thinkthen::Allowed::default().call_without_client(text(request, len)?)?,
                Some(client) => {
                    let engine = || Ok(client.0.clone());
                    (client.3)
                        .call(text(request, len)?, engine, client.1, client.2)?
                        .count_for(&client.0)
                }
            };
            *out = Box::into_raw(Box::new(GeneralHandle {
                cancel: call.cancellation(),
                call: UnsafeCell::new(call),
            }));
            Ok(THINKTHEN_OK)
        })
    }
}

/// Send one record, as one JSON value, to a general call.
///
/// A record is what one entry of a request's "records" holds: a string is text, null is a
/// missing value, and any other value is a JSON record. A "field" selects a member of an object
/// record; a string holds none, so it ignores the field and is judged as its text. Send only after
/// thinkthen_general_next returns THINKTHEN_NEEDS_INPUT. Returns THINKTHEN_OK, or
/// -THINKTHEN_CODE_USAGE_ABI with the error's JSON in *error when the call is not waiting for
/// input. Bytes that are not valid JSON or not UTF-8 are sent as a record that fails in its own
/// row.
/// # Safety
/// One thread at a time drives call; thinkthen_general_cancel may run on any thread. record
/// points to len readable bytes, or to a NUL-terminated string when len is
/// THINKTHEN_NUL_TERMINATED; it is copied before return. error is NULL or a writable buffer; it
/// is overwritten, not freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_general_send(
    call: *mut GeneralHandle,
    record: *const u8,
    len: usize,
    error: *mut Buffer,
) -> i32 {
    /* SAFETY: the sole driver lends a live call and counted bytes until return. */
    unsafe {
        reported(error, || {
            let record = match std::str::from_utf8(bytes(record, len)) {
                Ok(json) => Record::from_json(json),
                Err(_) => Record::invalid(),
            };
            driven(call)?.send(record)?;
            Ok(THINKTHEN_OK)
        })
    }
}

/// Say no more records are coming to a general call.
///
/// Results already due still arrive; thinkthen_general_next returns THINKTHEN_END after the
/// last. It returns at once. NULL is ignored.
/// # Safety
/// One thread at a time drives call; thinkthen_general_cancel may run on any thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_general_end_input(call: *mut GeneralHandle) {
    /* SAFETY: only the driver accesses the call cell. */
    if let Ok(call) = unsafe { driven(call) } {
        call.end_input();
    }
}

/// Read a general call's next result: one JSON value, a request for input, or the end.
///
/// Returns THINKTHEN_OK with the result's JSON in *result; THINKTHEN_NEEDS_INPUT when the call
/// waits for thinkthen_general_send or thinkthen_general_end_input; THINKTHEN_END when every
/// result is read; or a negative code with the error's JSON in *error. A record that fails is
/// still a result: a row with status "failed", and reading goes on. The error JSON holds
/// "code", "family", "class" and "message", "http_status" when the backend sent one, and
/// "failed", the failed rows, when a kept-only filter ends with the one error naming them.
/// After a call's error, every later read returns that same error, except that a kept-only
/// filter's error is read once and then THINKTHEN_END follows.
/// # Safety
/// One thread at a time drives call; thinkthen_general_cancel may run on any thread. result is
/// a writable buffer and error is NULL or a writable buffer; both are overwritten, not freed,
/// so free each after its last use with thinkthen_buffer_free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_general_next(
    call: *mut GeneralHandle,
    result: *mut Buffer,
    error: *mut Buffer,
) -> i32 {
    /* SAFETY: the caller's guarantees are read's. */
    unsafe { read(call, None, result, error) }
}

/// Read a general call's next result as thinkthen_general_next does, waiting at most
/// timeout_ms milliseconds.
///
/// Returns what thinkthen_general_next returns, or THINKTHEN_PENDING when the wait ends with
/// nothing to give. The call is unchanged, so read again, cancel or free it. A timeout_ms of 0
/// looks once and returns; the largest, UINT32_MAX, waits about 49.7 days, never without
/// limit. Use it in a language that must look for an interrupt between short waits, such as
/// one whose foreign calls cannot be cancelled from another thread. A language that can cancel
/// from another thread uses thinkthen_general_next; a cancel from another thread ends either
/// wait at once.
/// # Safety
/// One thread at a time drives call; thinkthen_general_cancel may run on any thread. result is
/// a writable buffer and error is NULL or a writable buffer; both are overwritten, not freed,
/// so free each after its last use with thinkthen_buffer_free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_general_next_within(
    call: *mut GeneralHandle,
    timeout_ms: u32,
    result: *mut Buffer,
    error: *mut Buffer,
) -> i32 {
    let within = Duration::from_millis(u64::from(timeout_ms));
    /* SAFETY: the caller's guarantees are read's. */
    unsafe { read(call, Some(within), result, error) }
}

/// Read the next result, waiting at most `within` when it is given.
unsafe fn read(
    call: *mut GeneralHandle,
    within: Option<Duration>,
    result: *mut Buffer,
    error: *mut Buffer,
) -> i32 {
    /* SAFETY: the sole driver lends a live call and exclusive output buffers. */
    unsafe {
        reported(error, || {
            let result = slot(result)?;
            *result = Buffer::default();
            let call = driven(call)?;
            let step = match within {
                None => call.next_step().map(Some),
                Some(within) => call.next_step_within(within),
            };
            match step {
                Ok(Some(Step::Result(value))) => {
                    *result = Buffer::new(value.to_string());
                    Ok(THINKTHEN_OK)
                }
                Ok(Some(Step::NeedsInput)) => Ok(THINKTHEN_NEEDS_INPUT),
                Ok(Some(Step::Finished)) => Ok(THINKTHEN_END),
                Ok(None) => Ok(THINKTHEN_PENDING),
                Ok(Some(_)) => Err(layer::abi_error().into()),
                Err(failure) => Err(Failure(
                    failure.code(),
                    thinkthen::error_json(&failure, call.failed()),
                )),
            }
        })
    }
}

/// Read how many of a general call's input records are settled.
///
/// The count is how many records, from the first, are decided and have no result still to be
/// returned: each one's row was returned by a read already, or it will have none, as a record
/// a filter declined. A row the call holds ready but has not returned keeps the count below
/// its position. Call it straight after thinkthen_general_next or
/// thinkthen_general_next_within, whatever that returned; a layer that holds a copy of each
/// record it sent then frees every one at a position at or below the count. The count is for
/// an "ask"; another operation, or NULL, gives 0. A rank gives its rows best first, not in
/// input order, so its count stays 0. A filter asked with "kept_only" holds its
/// failed rows for the error, so its count stops below the first failed record.
/// # Safety
/// The thread that drives call reads this; thinkthen_general_cancel may run on any thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_general_settled(call: *const GeneralHandle) -> u64 {
    /* SAFETY: only the driver accesses the call cell. */
    unsafe { driven(call) }.map_or(0, |call| call.settled())
}

/// Ask a general call to stop.
///
/// It returns at once. The next read returns -THINKTHEN_CODE_LOCAL_CANCELLED. A backend request
/// already sent may still be paid for. NULL is ignored.
/// # Safety
/// Any thread may call this, also while another thread drives call. call is live until every
/// such call returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_general_cancel(call: *const GeneralHandle) {
    /* SAFETY: cancel touches only the call's independently shared, thread-safe token. */
    if let Some(call) = unsafe { call.as_ref() } {
        call.cancel.cancel();
    }
}

/// Cancel and free a general call.
///
/// NULL is ignored. It cancels the call and returns at once; it never waits for the call's
/// thread. A cancelled run stops at its next check, but a connection being opened can take up
/// to the attempt timeout, and an audit runs to its end. That thread owns everything it uses,
/// and it counts in its client's active_calls until its work has stopped, which can be a moment
/// after its last row or error; a settled usage waits for that, as thinkthen_client_free does.
/// Results already read stay valid.
/// # Safety
/// Call this once, after every other use of call, including thinkthen_general_cancel, has
/// returned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_general_free(call: *mut GeneralHandle) {
    if !call.is_null() {
        /* SAFETY: the host transfers its unique call allocation. */
        drop(unsafe { Box::from_raw(call) });
    }
}

/// Fill error with the standard error a layer raises itself, worded by the library.
///
/// request is {"code": "usage.closed", "language": "go"}, with an optional "function" such as
/// "tag" for usage.record-kind. The codes are usage.closed for a closed client, usage.settings,
/// usage.question and record.invalid for a value the layer cannot turn into JSON,
/// local.cancelled for a call the layer stopped itself, and usage.record-kind for a collection
/// given where one record belongs. For a case the library also refuses, such as a form entry
/// of another function, the request adds a "site" that describe lists under "layer_sites", and
/// the entry's "name" for a form site: {"code": "usage.function", "language": "go", "site":
/// "form_function", "name": "topic"}. The library then gives its own code and words. Returns the
/// negative of the error's code with its JSON in *error: -THINKTHEN_CODE_USAGE_ARGUMENT for a
/// request that is not valid, such as an unknown site or a code that is not the site's, or
/// -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8.
/// # Safety
/// Any thread may call this. request points to len readable bytes, or to a NUL-terminated
/// string when len is THINKTHEN_NUL_TERMINATED. error is NULL or a writable buffer; it is
/// overwritten, not freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_general_error(
    request: *const u8,
    len: usize,
    error: *mut Buffer,
) -> i32 {
    /* SAFETY: counted input and the error buffer obey their documented extents. */
    unsafe {
        reported(error, || {
            Err(layer::layer_error_json(text(request, len)?).into())
        })
    }
}

/// Give the text form of a result row from its JSON, as a general call returned it.
///
/// The text is the one thinkthen_row_string gives for the same row: the answer, "unsure", or
/// "failed: " and the error's code and message, with a NUL character written as \0. A row read
/// in any offset unit prints the same text. One entry of an annotate row's answer, given as
/// its own JSON, prints the same way. Returns THINKTHEN_OK with the text in *out, or a
/// negative code with *out empty and the error's JSON in *error:
/// -THINKTHEN_CODE_USAGE_ARGUMENT for text that is not a row's or an entry's JSON, or
/// -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8 or out is NULL.
/// # Safety
/// Any thread may call this. row points to len readable bytes, or to a NUL-terminated string
/// when len is THINKTHEN_NUL_TERMINATED. out is a writable buffer and error is NULL or a
/// writable buffer; both are overwritten, not freed, so free each after its last use with
/// thinkthen_buffer_free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_general_row_string(
    row: *const u8,
    len: usize,
    out: *mut Buffer,
    error: *mut Buffer,
) -> i32 {
    /* SAFETY: counted input and the output buffers obey their documented extents. */
    unsafe {
        reported(error, || {
            let out = slot(out)?;
            *out = Buffer::default();
            *out = Buffer::new(thinkthen::row_text(text(row, len)?)?);
            Ok(THINKTHEN_OK)
        })
    }
}
