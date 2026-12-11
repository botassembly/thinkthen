//! One call per function: the answer goes into the caller's own variable.
#![allow(
    unsafe_code,
    reason = "one-call exports borrow C strings, counted text and exclusive answer slots"
)]
use crate::{
    ClientHandle, HostError,
    exports::operation,
    single::{evaluate, status},
};
use std::ffi::{CStr, c_char};
use thinkthen::{
    Code, Error, FunctionName,
    layer::{self, QuestionBuilder},
    results::{AnyRow, Outcome},
};

fn missing() -> Error {
    layer::argument_error(Code::UsageArgument)
}

// A NUL-terminated C string argument; NULL is a usage error, not a crash.
unsafe fn string<'a>(value: *const c_char) -> Result<&'a str, Error> {
    if value.is_null() {
        return Err(missing());
    }
    /* SAFETY: the caller lends a NUL-terminated string until return. */
    unsafe { CStr::from_ptr(value) }
        .to_str()
        // Text that is not UTF-8 is usage.abi here too, as in every other C function.
        .map_err(|_| layer::abi_error())
}

// Run one text and return the answered row, or the status to return instead.
unsafe fn run(
    client: *const ClientHandle,
    builder: &QuestionBuilder,
    data: *const u8,
    len: usize,
) -> Result<Result<AnyRow, i32>, Error> {
    if client.is_null() {
        return Err(missing());
    }
    /* SAFETY: the caller lends a live client and counted text until return. */
    unsafe {
        let record =
            crate::finite::admit_record(data, len, thinkthen::records::RecordKind::Text.abi())?;
        let row = evaluate(&*client, builder.build()?, record)?;
        match status(&row)? {
            crate::THINKTHEN_OK => Ok(Ok(row)),
            other => Ok(Err(other)),
        }
    }
}

macro_rules! answered {
    ($row:expr, $variant:ident) => {
        match $row {
            AnyRow::$variant(row) => match row.outcome() {
                Outcome::Answered { answer, .. } => Ok(answer.clone()),
                _ => Err(layer::internal_error()),
            },
            _ => Err(layer::internal_error()),
        }
    };
}

// Write an answer only when there is one; UNSURE and failures leave the caller's variable alone.
unsafe fn answer<T>(
    error: *mut HostError,
    out: *mut T,
    run: impl FnOnce() -> Result<Result<T, i32>, Error>,
) -> i32 {
    /* SAFETY: the caller lends an exclusive answer slot until return. */
    unsafe {
        operation(error, || {
            if out.is_null() {
                return Err(missing());
            }
            match run()? {
                Ok(value) => {
                    out.write(value);
                    Ok(crate::THINKTHEN_OK)
                }
                Err(status) => Ok(status),
            }
        })
    }
}

/// Ask a yes-or-no question about one text, and write the answer to *answer.
///
/// Returns THINKTHEN_OK with *answer written (the default cut never gives THINKTHEN_UNSURE), or
/// a negative thinkthen_code with *answer unchanged:
/// -THINKTHEN_CODE_RECORD_EMPTY for empty or blank text (never sent to the backend), a
/// usage code for a bad argument, or a backend code.
/// Record text that is not UTF-8 returns -THINKTHEN_CODE_RECORD_INVALID.
/// Question and option strings that are not UTF-8 return -THINKTHEN_CODE_USAGE_ABI.
/// # Safety
/// Any thread may call this, and threads may share the client. question is a NUL-terminated
/// string. text points to len readable bytes (or a NUL-terminated string with
/// THINKTHEN_NUL_TERMINATED). answer is writable. error is NULL or initialized with
/// THINKTHEN_ERROR_INIT. On a negative return it holds the code and message; passing it
/// again frees what it held, so a reused error leaks nothing. Free it with
/// thinkthen_error_free after its last use.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_decide(
    client: *const ClientHandle,
    question: *const c_char,
    text: *const u8,
    len: usize,
    answer: *mut bool,
    error: *mut HostError,
) -> i32 {
    /* SAFETY: the caller lends every input until return. */
    unsafe {
        self::answer(error, answer, || {
            let builder = QuestionBuilder::new(FunctionName::Decide, string(question)?)?;
            match run(client, &builder, text, len)? {
                Err(status) => Ok(Err(status)),
                Ok(row) => answered!(&row, Decide).map(Ok),
            }
        })
    }
}
