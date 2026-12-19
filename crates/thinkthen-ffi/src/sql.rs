//! Counted foreign views over the single canonical SQL driver.
#![allow(
    unsafe_code,
    reason = "SQL borrows counted views and publishes owned sized outputs"
)]
mod host;
use crate::{Buffer, ClientHandle, HostError, HostRow, QuestionHandle, builders::TextView};
use crate::{
    exports::{THINKTHEN_END, THINKTHEN_NEEDS_INPUT, THINKTHEN_OK, named_request, operation},
    general::THINKTHEN_PENDING,
    memory::{bytes, live, live_mut, row_size, text},
};
use host::{SqlCall, SqlEvent, SqlRecord};
use std::{collections::BTreeMap, ffi::c_void, ptr, time::Duration};
use thinkthen::{Error, OperationCall, Step, layer};
/// A database extension's call for one statement; free it with thinkthen_sql_call_free.
#[derive(Debug)]
pub struct SqlHandle {
    call: Driven,
    error_reported: bool,
    domain: std::sync::Arc<crate::row::Domain>,
    /// Refuse a zero byte in JSON input and in output text, as PostgreSQL must.
    refuse_zero: bool,
    /// Records sent so far, so a selected id finds its row's position.
    sent: u64,
    /// The JSON id a database selected for each position still to come back.
    ids: BTreeMap<u64, String>,
}
/// What a database call drives: one question over its rows, or one general request. Both
/// run on the general call; a question's rows stay typed for thinkthen_sql_row_cell.
#[derive(Debug)]
enum Driven {
    Ask(Box<SqlCall>),
    General(OperationCall),
}
impl SqlHandle {
    fn new(call: Driven, domain: crate::row::Domain, sent: u64) -> Self {
        Self {
            call,
            error_reported: false,
            domain: std::sync::Arc::new(domain),
            refuse_zero: false,
            sent,
            ids: BTreeMap::new(),
        }
    }
    /// The question call, refusing a general one with usage.function.
    fn ask(&mut self) -> Result<&mut SqlCall, Error> {
        match &mut self.call {
            Driven::Ask(call) => Ok(&mut **call),
            Driven::General(_) => Err(function_error()),
        }
    }
}
fn function_error() -> Error {
    layer::sql_general_call_error()
}
/// An output the caller lends, refusing NULL with usage.abi before anything is written.
fn writable<T>(out: *mut T) -> Result<*mut T, Error> {
    if out.is_null() {
        Err(layer::abi_error())
    } else {
        Ok(out)
    }
}
/// One finished SQL value from thinkthen_sql_row_cell, or one SQL argument's value for
/// thinkthen_sql_question_from_arguments. kind is a THINKTHEN_SQL_* value kind and says which
/// member holds the value; a list or an object is JSON text in text.
#[repr(C)]
#[derive(Debug)]
pub struct SqlCell {
    /// THINKTHEN_SQL_NULL, _TEXT, _INTEGER, _REAL, _BOOLEAN or _JSON.
    pub kind: u32,
    /// The value of a _BOOLEAN cell, 0 or 1.
    pub boolean: u8,
    /// The value of an _INTEGER cell.
    pub integer: i64,
    /// The value of a _REAL cell.
    pub real: f64,
    /// The UTF-8 bytes of a _TEXT or _JSON cell, not NUL-terminated.
    pub text: TextView,
}
/// One SQL argument by name for thinkthen_sql_question_from_arguments.
#[repr(C)]
#[derive(Debug)]
pub struct SqlArgument {
    /// The argument's SQL name, such as question, choices or threshold.
    pub name: TextView,
    /// Its value; THINKTHEN_SQL_NULL leaves it out.
    pub value: SqlCell,
}
/// SQL NULL.
pub const THINKTHEN_SQL_NULL: u32 = 0;
/// Text.
pub const THINKTHEN_SQL_TEXT: u32 = 1;
/// A signed 64-bit integer.
pub const THINKTHEN_SQL_INTEGER: u32 = 2;
/// A double.
pub const THINKTHEN_SQL_REAL: u32 = 3;
/// A boolean.
pub const THINKTHEN_SQL_BOOLEAN: u32 = 4;
/// JSON text for a list or an object, to store in the database's own JSON type.
pub const THINKTHEN_SQL_JSON: u32 = 5;
/// The row's position, counted from 1.
pub const THINKTHEN_SQL_COLUMN_POSITION: u32 = 0;
/// The record's id in its own type: text, an integer, or NULL.
pub const THINKTHEN_SQL_COLUMN_ID: u32 = 1;
/// The answer: a scalar, or JSON for a list, a span or annotate's bare answers.
pub const THINKTHEN_SQL_COLUMN_ANSWER: u32 = 2;
/// The probability, or NULL.
pub const THINKTHEN_SQL_COLUMN_PROBABILITY: u32 = 3;
/// answered, unsure or failed.
pub const THINKTHEN_SQL_COLUMN_STATUS: u32 = 4;
/// A failed row's error code.
pub const THINKTHEN_SQL_COLUMN_ERROR_CODE: u32 = 5;
/// A failed row's error message.
pub const THINKTHEN_SQL_COLUMN_ERROR_MESSAGE: u32 = 6;
/// A failed row's HTTP status, when the backend gave one.
pub const THINKTHEN_SQL_COLUMN_ERROR_HTTP_STATUS: u32 = 7;
/// The question identity, name, backend and model, as JSON.
pub const THINKTHEN_SQL_COLUMN_SOURCE: u32 = 8;
/// The detail as JSON; annotate's holds each question's full outcome.
pub const THINKTHEN_SQL_COLUMN_DETAIL: u32 = 9;
/// The record's id as JSON, for a database whose id column has one type.
pub const THINKTHEN_SQL_COLUMN_ID_JSON: u32 = 10;
/// Optional fitted side-rule execution metadata, as JSON.
pub const THINKTHEN_SQL_COLUMN_RULE: u32 = 11;
/// An admitted Tier 1 routine snapshot for a database extension; free it with
/// thinkthen_sql_routine_free.
#[derive(Debug)]
pub struct SqlRoutineHandle(pub(crate) std::sync::Arc<thinkthen::Routine>);
/// One database row's input for thinkthen_sql_call_send_chunk; copied before return.
#[repr(C)]
#[derive(Debug)]
pub struct SqlInput {
    /// How to read data, a thinkthen_record_kind; missing and invalid rows need no data.
    pub kind: u32,
    /// The row's bytes; NULL only when len is 0.
    pub data: *const u8,
    /// The byte length; not NUL-terminated.
    pub len: usize,
}
/// A database's interrupt check: returns nonzero to stop the call. It must not throw,
/// unwind, long-jump or call back into this library.
pub type InterruptProbe = Option<unsafe extern "C" fn(*mut c_void) -> u8>;
/// Open a client for a database extension from settings JSON and the administrator's allowed
/// backends and models.
///
/// allowed lists the backend:model pairs the administrator allows, separated by commas; a model
/// of * allows every model of that backend. An empty list allows nothing, and NULL with
/// allowed_len 0 allows only the default backend and its default model.
/// Returns THINKTHEN_OK with *out set, or a negative
/// code with *out set to NULL: -THINKTHEN_CODE_USAGE_SQL_POLICY for a policy that is not valid,
/// -THINKTHEN_CODE_USAGE_SQL_SELECTION when it does not allow the chosen backend and model,
/// another usage code for settings that are not valid, or -THINKTHEN_CODE_USAGE_ABI when the
/// text is not UTF-8. The caller owns *out and frees it with thinkthen_client_free; an old
/// handle in *out is not freed. A general call on the client runs only operations that touch
/// no file and start no program, and asks only this backend; it refuses anything else with
/// -THINKTHEN_CODE_USAGE_NOT_ALLOWED.
/// # Safety
/// Any thread may call this. settings points to len readable bytes, or to a NUL-terminated
/// string when len is THINKTHEN_NUL_TERMINATED; it is copied before return. allowed points to
/// allowed_len readable bytes, or to a NUL-terminated string when allowed_len is
/// THINKTHEN_NUL_TERMINATED; it is copied before return. out is writable. error is NULL or
/// initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and message;
/// passing it again frees what it held, so a reused error leaks nothing. Free it with
/// thinkthen_error_free after its last use.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_client_open_with_policy(
    settings: *const u8,
    len: usize,
    allowed: *const u8,
    allowed_len: usize,
    out: *mut *mut ClientHandle,
    error: *mut HostError,
) -> i32 {
    // SAFETY: caller lends counted inputs and exclusive supported outputs.
    unsafe {
        operation(error, || {
            writable(out)?.write(ptr::null_mut());
            let policy = if allowed.is_null() && allowed_len == 0 {
                None
            } else {
                Some(text(allowed, allowed_len)?)
            };
            let request_limit = layer::sql_request_limit(&|name| std::env::var(name).ok())?;
            let engine = crate::engine(layer::sql_settings_with_policy(
                text(settings, len)?,
                policy,
                |name| std::env::var(name).ok(),
            )?)?;
            out.write(Box::into_raw(Box::new(ClientHandle::sql(
                engine,
                request_limit,
            ))));
            Ok(THINKTHEN_OK)
        })
    }
}
/// Open a client for a database extension from settings JSON, with no administrator limit.
///
/// Returns THINKTHEN_OK with *out set, or a negative code with *out set to NULL: a usage code
/// for settings that are not valid, or -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8.
/// The caller owns *out and frees it with thinkthen_client_free; an old handle in *out is not
/// freed. A general call on the client runs only operations that touch no file and start no
/// program, and asks only this backend; it refuses anything else with
/// -THINKTHEN_CODE_USAGE_NOT_ALLOWED.
/// # Safety
/// Any thread may call this. settings points to len readable bytes, or to a NUL-terminated
/// string when len is THINKTHEN_NUL_TERMINATED; it is copied before return. out is writable.
/// error is NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the
/// code and message; passing it again frees what it held, so a reused error leaks nothing. Free
/// it with thinkthen_error_free after its last use.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_client_open(
    settings: *const u8,
    len: usize,
    out: *mut *mut ClientHandle,
    error: *mut HostError,
) -> i32 {
    // SAFETY: caller lends counted inputs and exclusive supported outputs.
    unsafe {
        operation(error, || {
            writable(out)?.write(ptr::null_mut());
            let request_limit = layer::sql_request_limit(&|name| std::env::var(name).ok())?;
            let engine = crate::engine(layer::sql_settings(text(settings, len)?)?)?;
            out.write(Box::into_raw(Box::new(ClientHandle::sql(
                engine,
                request_limit,
            ))));
            Ok(THINKTHEN_OK)
        })
    }
}
/// Open a database call that asks question about each chunk of rows.
///
/// Returns THINKTHEN_OK with *out set, or a negative code with *out set to NULL:
/// -THINKTHEN_CODE_USAGE_QUESTION for an incomplete question, -THINKTHEN_CODE_USAGE_NAME for a
/// bad name, or -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8. The caller owns *out and
/// frees it with thinkthen_sql_call_free; an old handle in *out is not freed.
/// # Safety
/// Any thread may call this while no thread changes question. name is NULL or points to a
/// readable thinkthen_text. out is writable. error is NULL or initialized with
/// THINKTHEN_ERROR_INIT. On a negative return it holds the code and message; passing it again
/// frees what it held, so a reused error leaks nothing. Free it with thinkthen_error_free after
/// its last use.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_call_open_question(
    client: *const ClientHandle,
    question: *const QuestionHandle,
    name: *const TextView,
    out: *mut *mut SqlHandle,
    error: *mut HostError,
) -> i32 {
    // SAFETY: caller retains all handles and grants exclusive outputs.
    unsafe {
        operation(error, || {
            writable(out)?.write(ptr::null_mut());
            let request = named_request(question, name)?;
            let client = live(client)?;
            let engine = layer::sql_call_engine(&client.0, client.4);
            out.write(Box::into_raw(Box::new(SqlHandle::new(
                Driven::Ask(Box::new(SqlCall::open(&engine, &request)?)),
                crate::row::Domain::from_question(request.question()),
                request.records().len() as u64,
            ))));
            Ok(THINKTHEN_OK)
        })
    }
}
/// Open a database call from request JSON, for a database's general table function.
///
/// The request is what thinkthen_general_open takes, and the client's limits apply: a request
/// that reads or writes a file, starts a program, or asks another backend fails with
/// -THINKTHEN_CODE_USAGE_NOT_ALLOWED before it acts. Read its results with
/// thinkthen_sql_call_poll_json. A general table function asks a question with the "ask"
/// operation, as every language does. Rows, labels and saved runs the request brings back may
/// spell spans start_offset and end_offset, as those results say them in SQL. Returns
/// THINKTHEN_OK with *out set, or a negative code
/// with *out set to NULL: a usage code for a request that is not valid, or
/// -THINKTHEN_CODE_USAGE_ABI when the text is not UTF-8. Text positions count characters, as
/// SQL does. The caller owns *out and frees it with thinkthen_sql_call_free; an old handle in
/// *out is not freed.
/// # Safety
/// Any thread may call this. data points to len readable bytes, or to a NUL-terminated string
/// when len is THINKTHEN_NUL_TERMINATED; it is copied before return. out is writable. error is
/// NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
/// message; passing it again frees what it held, so a reused error leaks nothing. Free it with
/// thinkthen_error_free after its last use.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_call_open_json(
    client: *const ClientHandle,
    data: *const u8,
    len: usize,
    out: *mut *mut SqlHandle,
    error: *mut HostError,
) -> i32 {
    // SAFETY: caller lends counted input and exclusive outputs.
    unsafe {
        operation(error, || {
            writable(out)?.write(ptr::null_mut());
            let client = live(client)?;
            let engine = layer::sql_call_engine(&client.0, client.4);
            // A database's own results come back in as it wrote them, read within the limit.
            let request = layer::sql_request(client.3.sized(text(data, len)?)?);
            // A thread the call runs on, as a route or an audit does, counts for the client's
            // usage and is joined when the client is freed.
            let call = client
                .3
                .call(
                    &request,
                    || Ok(engine),
                    client.1,
                    thinkthen::OffsetUnit::CodePoints,
                )?
                .count_for(&client.0);
            let handle = SqlHandle::new(Driven::General(call), crate::row::Domain::default(), 0);
            out.write(Box::into_raw(Box::new(handle)));
            Ok(THINKTHEN_OK)
        })
    }
}
/// Wait for a general database call's next result, as JSON.
///
/// Waits at most timeout_ms, calling interrupted(context) around the wait; when it returns
/// nonzero the call stops with -THINKTHEN_CODE_LOCAL_CANCELLED. Returns THINKTHEN_OK with one
/// result's JSON in *out, the general call's own with its spans saying start_offset and
/// end_offset; THINKTHEN_NEEDS_INPUT when the request waits for records, which a database
/// answers with thinkthen_sql_call_end_input; THINKTHEN_PENDING when the wait ends first;
/// THINKTHEN_END; or a negative code for the call as a whole. -THINKTHEN_CODE_USAGE_FUNCTION
/// means the call asks a question, from thinkthen_sql_call_open_question; its rows are read
/// with thinkthen_sql_call_poll.
/// # Safety
/// One database thread drives call. interrupted is NULL or a function that returns without
/// throwing, unwinding, long-jumping or calling back into this library. out is writable and
/// empty; free it with thinkthen_buffer_free before polling again. error is NULL or
/// initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and message;
/// passing it again frees what it held, so a reused error leaks nothing. Free it with
/// thinkthen_error_free after its last use.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_call_poll_json(
    call: *mut SqlHandle,
    timeout_ms: u32,
    interrupted: InterruptProbe,
    context: *mut c_void,
    out: *mut Buffer,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the caller grants exclusive outputs and a live call.
    unsafe {
        operation(error, || {
            writable(out)?.write(Buffer::default());
            let handle = live_mut(call)?;
            let refuse_zero = handle.refuse_zero;
            let probe = || interrupted.is_some_and(|probe| probe(context) != 0);
            let call = match &mut handle.call {
                Driven::General(call) => call,
                Driven::Ask(_) => return Err(layer::sql_question_call_error()),
            };
            if probe() {
                call.cancel();
            }
            let mut step = call.next_step_within(Duration::from_millis(u64::from(timeout_ms)));
            if probe() {
                // What the wait returned is not handed over: the call stops as cancelled.
                call.cancel();
                if step.is_ok() {
                    step = call.next_step_within(Duration::ZERO);
                }
            }
            match step? {
                Some(Step::Result(mut value)) => {
                    if refuse_zero {
                        layer::sql_postgres_result(&mut value)?;
                    }
                    layer::sql_spans(&mut value);
                    out.write(Buffer::new(value.to_string()));
                    Ok(THINKTHEN_OK)
                }
                Some(Step::NeedsInput) => Ok(THINKTHEN_NEEDS_INPUT),
                Some(Step::Finished) => Ok(THINKTHEN_END),
                None => Ok(THINKTHEN_PENDING),
                Some(_) => Err(layer::abi_error()),
            }
        })
    }
}
/// Refuse a zero byte in this call's JSON input and output text, as PostgreSQL must.
///
/// With enabled 1, a JSON record holding a zero byte, and a row whose text or id would hold
/// one, fail as their own rows with record.json; so does a row a general request reads, and
/// any other general result holding one fails the call with record.json. enabled is 0 or 1;
/// set it before sending.
/// # Safety
/// One database thread drives call. error is NULL or an initialized, exclusive output.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_call_refuse_zero_bytes(
    call: *mut SqlHandle,
    enabled: u8,
    error: *mut HostError,
) -> i32 {
    /* SAFETY: the caller retains its live call and exclusive error slot. */
    unsafe {
        operation(error, || {
            if enabled > 1 {
                return Err(layer::abi_error());
            }
            live_mut(call)?.refuse_zero = enabled != 0;
            Ok(THINKTHEN_OK)
        })
    }
}
/// Select whether completion reports failed records; filter always reports them.
/// Rows remain available until the final statement failure. enabled is 0 or 1.
/// # Safety
/// One database thread drives call. error is NULL or an initialized, exclusive output.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_call_set_raise_if_failed(
    call: *mut SqlHandle,
    enabled: u8,
    error: *mut HostError,
) -> i32 {
    /* SAFETY: the caller retains its live call and exclusive error slot. */
    unsafe {
        operation(error, || {
            if enabled > 1 {
                return Err(layer::abi_error());
            }
            live_mut(call)?.ask()?.set_raise_if_failed(enabled != 0);
            Ok(THINKTHEN_OK)
        })
    }
}

/// Send count database rows to a call.
///
/// Send only after thinkthen_sql_call_poll returns THINKTHEN_NEEDS_INPUT. Returns THINKTHEN_OK,
/// or -THINKTHEN_CODE_USAGE_ABI when the call is not waiting for input or a record is
/// malformed. A value that is not valid text fails as its own row.
/// # Safety
/// One database thread drives call. records points to count readable records whose bytes are
/// copied before return. error is NULL or initialized with THINKTHEN_ERROR_INIT. On a negative
/// return it holds the code and message; passing it again frees what it held, so a reused error
/// leaks nothing. Free it with thinkthen_error_free after its last use.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_call_send_chunk(
    call: *mut SqlHandle,
    records: *const SqlInput,
    count: usize,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the driver retains every borrowed view for the shared send operation.
    unsafe { send(call, records, ptr::null(), count, error) }
}
/// Send count database rows to a call, each with the id the query selected for it.
///
/// As thinkthen_sql_call_send_chunk, and ids gives each record's id as JSON text: the row
/// that comes back for records[i] carries ids[i] as its id. ids is NULL, or ids[i].data is
/// NULL, to keep the id the record holds. An id that is not JSON is -THINKTHEN_CODE_USAGE_ABI,
/// and nothing is sent. With thinkthen_sql_call_refuse_zero_bytes set, an id holding a zero
/// byte, NaN or an infinity fails its row with record.json.
/// # Safety
/// One database thread drives call. records points to count readable records and ids is NULL
/// or points to count readable thinkthen_text values; their bytes are copied before return.
/// error is NULL or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the
/// code and message; passing it again frees what it held, so a reused error leaks nothing. Free
/// it with thinkthen_error_free after its last use.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_call_send_with_ids(
    call: *mut SqlHandle,
    records: *const SqlInput,
    ids: *const TextView,
    count: usize,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the driver retains every borrowed view for the shared send operation.
    unsafe { send(call, records, ids, count, error) }
}
unsafe fn send(
    call: *mut SqlHandle,
    records: *const SqlInput,
    ids: *const TextView,
    count: usize,
    error: *mut HostError,
) -> i32 {
    // SAFETY: caller lends every counted view through this operation.
    unsafe {
        operation(error, || {
            let handle = live_mut(call)?;
            let refuse_zero = handle.refuse_zero;
            let records = if count == 0 {
                &[]
            } else if records.is_null() {
                return Err(layer::abi_error());
            } else {
                std::slice::from_raw_parts(records, count)
            };
            let chunk = records
                .iter()
                .map(|record| {
                    use thinkthen::records::RecordKind;
                    match RecordKind::from_abi(record.kind) {
                        Some(RecordKind::Missing) => Ok(SqlRecord::Missing),
                        Some(RecordKind::Invalid) => Ok(SqlRecord::Invalid),
                        Some(RecordKind::Text) => {
                            Ok(match std::str::from_utf8(bytes(record.data, record.len)) {
                                Ok(text) => SqlRecord::Text(text.to_owned()),
                                Err(_) => SqlRecord::Invalid,
                            })
                        }
                        Some(RecordKind::Json) => {
                            Ok(match std::str::from_utf8(bytes(record.data, record.len)) {
                                Ok(text) if refuse_zero => SqlRecord::PostgresJson(text.to_owned()),
                                Ok(text) => SqlRecord::Json(text.to_owned()),
                                Err(_) => SqlRecord::Invalid,
                            })
                        }
                        _ => Err(layer::abi_error()),
                    }
                })
                .collect::<Result<Vec<_>, _>>()?;
            let mut selected = Vec::new();
            if !ids.is_null() {
                for (index, id) in std::slice::from_raw_parts(ids, count).iter().enumerate() {
                    if !id.data.is_null() {
                        let id = text(id.data, id.len)?;
                        // PostgreSQL's nonfinite numbers fail only their row, at poll.
                        let nonfinite =
                            refuse_zero && matches!(id, "NaN" | "Infinity" | "-Infinity");
                        if !nonfinite
                            && serde_json::from_str::<&serde_json::value::RawValue>(id).is_err()
                        {
                            return Err(layer::abi_error());
                        }
                        selected.push((index as u64 + 1, id.to_owned()));
                    }
                }
            }
            handle.ask()?.send_chunk(chunk)?;
            let sent = handle.sent;
            handle
                .ids
                .extend(selected.into_iter().map(|(offset, id)| (sent + offset, id)));
            handle.sent += count as u64;
            Ok(THINKTHEN_OK)
        })
    }
}
/// Say no more rows are coming, and send the last partial batch.
///
/// It returns at once.
/// # Safety
/// One database thread drives call. call is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_call_end_input(call: *mut SqlHandle) {
    // SAFETY: caller grants exclusive access.
    let _ = crate::exports::guarded(|| {
        if let Ok(call) = unsafe { live_mut(call) } {
            match &mut call.call {
                Driven::Ask(call) => call.end_input(),
                Driven::General(call) => call.end_input(),
            }
        }
    });
}
/// Read how many of a database call's input records are settled.
///
/// The count is how many records, from the first, are decided and have no row still to be
/// returned: each one's row was returned by thinkthen_sql_call_poll already, or it will have
/// none, as a record a filter declined. Call it straight after thinkthen_sql_call_poll or
/// thinkthen_sql_call_poll_json, whatever that returned; a database that holds a copy of each
/// record it sent then frees every one at a position at or below the count. A rank gives its
/// rows best first, not in input order, so its count stays 0. NULL gives 0.
/// # Safety
/// One database thread drives call. call is NULL or live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_call_settled(call: *const SqlHandle) -> u64 {
    crate::exports::guarded(|| {
        // SAFETY: the caller lends a live call or NULL on its driving thread.
        unsafe { live(call) }.map_or(0, |call| match &call.call {
            Driven::Ask(call) => call.settled(),
            Driven::General(call) => call.settled(),
        })
    })
    .unwrap_or(0)
}
/// Wait for the next row, request for input, or end, on the database thread.
///
/// Waits at most timeout_ms, calling interrupted(context) around the wait; when it returns
/// nonzero the call stops with -THINKTHEN_CODE_LOCAL_CANCELLED. Returns THINKTHEN_OK with the
/// next row in *out, THINKTHEN_NEEDS_INPUT, THINKTHEN_PENDING when the wait ends first,
/// THINKTHEN_END, or a negative code for the call as a whole. A failed record is THINKTHEN_OK
/// with a failed row. A filter gives only the rows it keeps: a record it declines, is unsure
/// of or fails gives no row, and its failed records are named by the error the call ends in.
/// Read the row's columns with thinkthen_sql_row_cell. *out is overwritten,
/// not freed, so free it with thinkthen_row_free before polling again.
/// -THINKTHEN_CODE_USAGE_FUNCTION means the call runs a general request; read it with
/// thinkthen_sql_call_poll_json.
/// # Safety
/// One database thread drives call. interrupted is NULL or a function that returns without
/// throwing, unwinding, long-jumping or calling back into this library. out is initialized with
/// THINKTHEN_ROW_INIT. error is NULL or initialized with THINKTHEN_ERROR_INIT. On a negative
/// return it holds the code and message; passing it again frees what it held, so a reused error
/// leaks nothing. Free it with thinkthen_error_free after its last use.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_call_poll(
    call: *mut SqlHandle,
    timeout_ms: u32,
    interrupted: InterruptProbe,
    context: *mut c_void,
    out: *mut HostRow,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the caller grants the same ownership as the shared polling operation.
    unsafe { poll(call, timeout_ms, interrupted, context, out, error) }
}
unsafe fn poll(
    call: *mut SqlHandle,
    timeout_ms: u32,
    interrupted: InterruptProbe,
    context: *mut c_void,
    out: *mut HostRow,
    error: *mut HostError,
) -> i32 {
    // SAFETY: supported sizes precede any writes or driver work.
    unsafe {
        operation(error, || {
            let size = row_size(out)?;
            HostRow::empty(size).write(out);
            let handle = live_mut(call)?;
            let refuse_zero = handle.refuse_zero;
            let timeout = Duration::from_millis(u64::from(timeout_ms));
            let probe = || interrupted.is_some_and(|probe| probe(context) != 0);
            let call = handle.ask()?;
            let event = if refuse_zero {
                call.poll_postgres(timeout, probe)?
            } else {
                call.poll(timeout, probe)?
            };
            match event {
                Some(SqlEvent::NeedsChunk) => Ok(THINKTHEN_NEEDS_INPUT),
                Some(SqlEvent::Row(row)) => {
                    let position = row.position();
                    if handle.ask()?.keeps_only() {
                        // A filter's rows keep input order, so an id before this row's
                        // belongs to a record the filter dropped and is never read.
                        handle.ids = handle.ids.split_off(&position);
                    }
                    HostRow::from_value(
                        size,
                        crate::values::ValueHandle::from_any(row),
                        handle.domain.clone(),
                    )?
                    .write(out);
                    if let Some(id) = handle.ids.remove(&position) {
                        select_id(handle, out, &id)?;
                        // A filter gives only kept rows, and this one's id just failed it.
                        if handle.ask()?.keeps_only()
                            && (*out).status == thinkthen::results::Status::Failed.abi()
                        {
                            HostRow::clear(out);
                            return Ok(THINKTHEN_PENDING);
                        }
                    }
                    Ok(THINKTHEN_OK)
                }
                Some(SqlEvent::Finished) => {
                    handle.ids.clear();
                    if handle.error_reported {
                        return Ok(THINKTHEN_END);
                    }
                    handle.error_reported = true;
                    handle
                        .ask()?
                        .final_error()
                        .map_or(Ok(THINKTHEN_END), |error| Err(error.clone()))
                }
                None => Ok(THINKTHEN_PENDING),
            }
        })
    }
}
/// Replace the row just written with one that carries the selected JSON id, or with a failed
/// row when the database cannot store that id.
unsafe fn select_id(handle: &mut SqlHandle, row: *mut HostRow, value: &str) -> Result<(), Error> {
    // SAFETY: the caller owns the row this call most recently wrote.
    unsafe {
        let failure = if handle.refuse_zero {
            layer::sql_postgres_id_error(value)?
        } else {
            serde_json::from_str::<&serde_json::value::RawValue>(value)
                .map_err(|_| layer::internal_error())?;
            None
        };
        if let Some(failure) = &failure {
            handle
                .ask()?
                .observe_row_failure((*row).position, failure)?;
        }
        let data = crate::row::data(row)?;
        let typed = &data.value.0;
        let failed = failure.is_some();
        let replacement = HostRow::from_value(
            (*row).struct_size,
            crate::values::ValueHandle::from_any(match failure {
                Some(failure) => layer::row_failed(typed.clone(), failure),
                None => layer::row_selected_id(typed.clone(), value),
            }),
            data.domain.clone(),
        )?;
        HostRow::clear(row);
        replacement.write(row);
        if !failed {
            let raw = serde_json::value::RawValue::from_string(value.to_owned())
                .map_err(|_| layer::abi_error())?;
            (*(*row).private_data).id_override = Some(raw);
        }
        Ok(())
    }
}
/// Read one finished column of a database row.
///
/// column is a THINKTHEN_SQL_COLUMN_* value. Writes *out: its kind says which member holds the
/// value, and a list or an object is JSON text, its spans saying start_offset and end_offset,
/// for the database to store in its own JSON type. Text borrows from the row until it is freed.
/// Returns THINKTHEN_OK, or -THINKTHEN_CODE_USAGE_ABI for an unknown column or a row this
/// library did not write.
/// # Safety
/// row is live and initialized, with no concurrent mutation. out is writable. error is NULL or
/// initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and message;
/// passing it again frees what it held, so a reused error leaks nothing. Free it with
/// thinkthen_error_free after its last use.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_row_cell(
    row: *const HostRow,
    column: u32,
    out: *mut SqlCell,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the caller lends a live row and an exclusive output.
    unsafe {
        operation(error, || {
            writable(out)?.write(cell(&layer::SqlCell::Null));
            let data = crate::row::data(row)?;
            let cells = match data.sql_cells.get() {
                Some(cells) => cells,
                None => {
                    let value = layer::host_row_json(&data.value.0)?;
                    let id = data
                        .id_override
                        .as_deref()
                        .map(serde_json::value::RawValue::get);
                    // A selected id keeps its exact bytes as JSON, even a number too large or
                    // too precise for the library to read, such as PostgreSQL's 1e1000.
                    let (mut cells, columns) = match (layer::sql_cells(&value, id), id) {
                        (Ok(cells), _) => (cells, &[THINKTHEN_SQL_COLUMN_ID_JSON][..]),
                        (Err(_), Some(_)) => (
                            layer::sql_cells(&value, None)?,
                            &[THINKTHEN_SQL_COLUMN_ID, THINKTHEN_SQL_COLUMN_ID_JSON][..],
                        ),
                        (Err(error), None) => return Err(error),
                    };
                    if let Some(id) = id {
                        for column in columns {
                            let column = usize::try_from(*column).ok();
                            if let Some(cell) = column.and_then(|column| cells.get_mut(column)) {
                                *cell = layer::SqlCell::Json(id.to_owned());
                            }
                        }
                    }
                    let _ = data.sql_cells.set(cells);
                    data.sql_cells.get().ok_or_else(layer::internal_error)?
                }
            };
            let value = usize::try_from(column)
                .ok()
                .and_then(|column| cells.get(column))
                .ok_or_else(layer::abi_error)?;
            out.write(cell(value));
            Ok(THINKTHEN_OK)
        })
    }
}
fn cell(value: &layer::SqlCell) -> SqlCell {
    let mut cell = SqlCell {
        kind: THINKTHEN_SQL_NULL,
        boolean: 0,
        integer: 0,
        real: 0.0,
        text: TextView {
            data: ptr::null(),
            len: 0,
        },
    };
    match value {
        layer::SqlCell::Null => {}
        layer::SqlCell::Text(text) | layer::SqlCell::Json(text) => {
            cell.kind = if matches!(value, layer::SqlCell::Json(_)) {
                THINKTHEN_SQL_JSON
            } else {
                THINKTHEN_SQL_TEXT
            };
            cell.text = TextView {
                data: text.as_ptr(),
                len: text.len(),
            };
        }
        layer::SqlCell::Integer(number) => {
            cell.kind = THINKTHEN_SQL_INTEGER;
            cell.integer = *number;
        }
        layer::SqlCell::Real(number) => {
            cell.kind = THINKTHEN_SQL_REAL;
            cell.real = *number;
        }
        layer::SqlCell::Boolean(value) => {
            cell.kind = THINKTHEN_SQL_BOOLEAN;
            cell.boolean = u8::from(*value);
        }
    }
    cell
}
/// Build the question a database function's SQL arguments ask.
///
/// function is a thinkthen_function. Each argument is a name and a value; a NULL value leaves
/// the argument out. The names are the SQL argument names: question, choices, labels, levels,
/// kinds, rules, questions, threshold, low, high, field, top, yes_means, no_means and
/// descriptions. A list or an object comes as JSON, or as text that holds JSON. Returns
/// THINKTHEN_OK with *out set to a new question, or a negative code with *out set to NULL:
/// -THINKTHEN_CODE_USAGE_ARGUMENT for an unknown name or a value of the wrong kind, another usage
/// code for a question that is not valid, or -THINKTHEN_CODE_USAGE_ABI when text is not UTF-8.
/// The caller owns *out and frees it with thinkthen_question_free; an old handle in *out is not
/// freed.
/// # Safety
/// Any thread may call this. arguments points to count readable arguments whose text is copied
/// before return. out is writable. error is NULL or initialized with THINKTHEN_ERROR_INIT. On a
/// negative return it holds the code and message; passing it again frees what it held, so a
/// reused error leaks nothing. Free it with thinkthen_error_free after its last use.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_question_from_arguments(
    function: u32,
    arguments: *const SqlArgument,
    count: usize,
    out: *mut *mut QuestionHandle,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the caller lends counted arguments and an exclusive output.
    unsafe {
        operation(error, || {
            writable(out)?.write(ptr::null_mut());
            let function =
                thinkthen::FunctionName::from_abi(function).ok_or_else(layer::abi_error)?;
            let builder = layer::sql_question_arguments(function, &named(arguments, count)?)?;
            out.write(Box::into_raw(Box::new(QuestionHandle::new(builder))));
            Ok(THINKTHEN_OK)
        })
    }
}
/// Copy a database's arguments: each name with its value.
unsafe fn named<'a>(
    arguments: *const SqlArgument,
    count: usize,
) -> Result<Vec<(&'a str, layer::SqlCell)>, Error> {
    // SAFETY: the caller lends count readable arguments and their text.
    unsafe {
        let arguments = if count == 0 {
            &[]
        } else if arguments.is_null() {
            return Err(layer::abi_error());
        } else {
            std::slice::from_raw_parts(arguments, count)
        };
        arguments
            .iter()
            .map(|argument| {
                let owned =
                    || text(argument.value.text.data, argument.value.text.len).map(str::to_owned);
                let value = match argument.value.kind {
                    THINKTHEN_SQL_NULL => layer::SqlCell::Null,
                    THINKTHEN_SQL_TEXT => layer::SqlCell::Text(owned()?),
                    THINKTHEN_SQL_JSON => layer::SqlCell::Json(owned()?),
                    THINKTHEN_SQL_INTEGER => layer::SqlCell::Integer(argument.value.integer),
                    THINKTHEN_SQL_REAL => layer::SqlCell::Real(argument.value.real),
                    THINKTHEN_SQL_BOOLEAN => layer::SqlCell::Boolean(argument.value.boolean != 0),
                    _ => return Err(layer::abi_error()),
                };
                Ok((text(argument.name.data, argument.name.len)?, value))
            })
            .collect()
    }
}
/// Build a database client's settings from the database's own settings, by name.
///
/// Each argument is a setting's name and its value; a NULL value leaves the setting out. The
/// names are backend and model, which are text, and batch, max_retries, initial_backoff_ms and
/// attempt_timeout_ms, which are integers. Returns THINKTHEN_OK with the settings as JSON in
/// *out, for thinkthen_sql_client_open or thinkthen_sql_client_open_with_policy; the same
/// settings give the same text in any order, so a database can compare it to tell when to open
/// a new client. Returns -THINKTHEN_CODE_USAGE_SETTINGS with *out empty for url, api_key,
/// key_source or max_requests, which a database's caller may not choose, even with a NULL
/// value; for a name that is not a setting; and for a value of the wrong kind; or
/// -THINKTHEN_CODE_USAGE_ABI when text is not UTF-8.
/// # Safety
/// Any thread may call this. arguments points to count readable arguments whose text is copied
/// before return. out is writable and empty; free it with thinkthen_buffer_free. error is NULL
/// or initialized with THINKTHEN_ERROR_INIT. On a negative return it holds the code and
/// message; passing it again frees what it held, so a reused error leaks nothing. Free it with
/// thinkthen_error_free after its last use.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_settings_from_arguments(
    arguments: *const SqlArgument,
    count: usize,
    out: *mut Buffer,
    error: *mut HostError,
) -> i32 {
    // SAFETY: the caller lends counted arguments and an exclusive output.
    unsafe {
        operation(error, || {
            writable(out)?.write(Buffer::default());
            let settings = layer::sql_settings_arguments(&named(arguments, count)?)?;
            out.write(Buffer::new(settings));
            Ok(THINKTHEN_OK)
        })
    }
}
/// Cancel and free a database call.
///
/// Free a database call. NULL is ignored. It does not wait for a backend request in flight.
/// # Safety
/// Call this once, after every other use of call has returned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_call_free(call: *mut SqlHandle) {
    let _ = crate::exports::guarded(|| {
        if !call.is_null() {
            // SAFETY: caller transfers this unique allocation.
            drop(unsafe { Box::from_raw(call) });
        }
    });
}
/// Load, lock-verify and snapshot one Tier 1 routine from the operator-only SQL routines
/// directory.
///
/// When routines_dir is NULL and dir_len is 0, reads THINKTHEN_SQL_ROUTINES from the process
/// environment; otherwise uses routines_dir (for example PostgreSQL's superuser-only
/// thinkthen.routines_dir). Enforces absolute paths, directory ownership, non-world-writable
/// permissions, mandatory thinkthen.lock.json, read-once O_NOFOLLOW loading, canonical
/// containment, SHA-256 verification and Tier 1 admission. The caller owns *out and frees it
/// with thinkthen_sql_routine_free.
/// # Safety
/// Any thread may call this. routines_dir is NULL with dir_len 0 or points to dir_len readable
/// UTF-8 bytes (or NUL-terminated when THINKTHEN_NUL_TERMINATED). routine_id points to id_len
/// readable UTF-8 bytes. out is writable. error is NULL or initialized with THINKTHEN_ERROR_INIT.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_routine_open(
    routines_dir: *const u8,
    dir_len: usize,
    routine_id: *const u8,
    id_len: usize,
    out: *mut *mut SqlRoutineHandle,
    error: *mut HostError,
) -> i32 {
    // SAFETY: caller lends counted inputs and exclusive outputs.
    unsafe {
        operation(error, || {
            writable(out)?.write(ptr::null_mut());
            let explicit_dir = if routines_dir.is_null() && dir_len == 0 {
                None
            } else {
                Some(text(routines_dir, dir_len)?)
            };
            let id = text(routine_id, id_len)?;
            let current_uid = process_effective_uid();
            let routine = layer::sql_load_routine(explicit_dir, id, current_uid, &|name| {
                std::env::var(name).ok()
            })?;
            out.write(Box::into_raw(Box::new(SqlRoutineHandle(routine))));
            Ok(THINKTHEN_OK)
        })
    }
}
#[cfg(unix)]
fn process_effective_uid() -> Option<u32> {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: geteuid is a standard POSIX query with no preconditions.
    Some(unsafe { geteuid() })
}
#[cfg(not(unix))]
const fn process_effective_uid() -> Option<u32> {
    None
}
/// Describe an admitted routine snapshot as JSON for typed SQL bind-time schema construction.
///
/// Writes a JSON object with id, routine_hash, answer_type, row_cardinality, scalar_text and
/// optional step_functions into *out. Free *out with thinkthen_buffer_free.
/// # Safety
/// Any thread may call this while routine is live. out is writable and empty. error is NULL or
/// initialized with THINKTHEN_ERROR_INIT.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_routine_describe(
    routine: *const SqlRoutineHandle,
    out: *mut Buffer,
    error: *mut HostError,
) -> i32 {
    // SAFETY: caller lends live handle and exclusive outputs.
    unsafe {
        operation(error, || {
            writable(out)?.write(Buffer::default());
            let routine = live(routine)?;
            let json = layer::sql_routine_describe_json(&routine.0)?;
            out.write(Buffer::new(json));
            Ok(THINKTHEN_OK)
        })
    }
}
/// Open a database call that executes an admitted Tier 1 routine snapshot over streamed rows.
///
/// Uses the client's current authorized backend/model and a fresh per-call request allowance
/// from THINKTHEN_SQL_MAX_REQUESTS. distinct is NULL or a SQL cell holding NULL, a boolean,
/// "window", "exact" or a positive integer window size. max_asks_per_record is 0 to use the
/// routine's governed cap or a positive integer not exceeding it. The caller owns *out and
/// frees it with thinkthen_sql_call_free.
/// # Safety
/// Any thread may call this while client and routine are live. distinct is NULL or points to a
/// readable thinkthen_sql_cell. out is writable. error is NULL or initialized with
/// THINKTHEN_ERROR_INIT.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_call_open_routine(
    client: *const ClientHandle,
    routine: *const SqlRoutineHandle,
    distinct: *const SqlCell,
    max_asks_per_record: i64,
    out: *mut *mut SqlHandle,
    error: *mut HostError,
) -> i32 {
    // SAFETY: caller retains live handles and grants exclusive outputs.
    unsafe {
        operation(error, || {
            writable(out)?.write(ptr::null_mut());
            let client = live(client)?;
            let routine = live(routine)?;
            let distinct = if distinct.is_null() {
                layer::SqlDistinct::Default
            } else {
                let raw = &*distinct;
                let cell = match raw.kind {
                    THINKTHEN_SQL_NULL => layer::SqlCell::Null,
                    THINKTHEN_SQL_TEXT => {
                        layer::SqlCell::Text(text(raw.text.data, raw.text.len)?.to_owned())
                    }
                    THINKTHEN_SQL_JSON => {
                        layer::SqlCell::Json(text(raw.text.data, raw.text.len)?.to_owned())
                    }
                    THINKTHEN_SQL_INTEGER => layer::SqlCell::Integer(raw.integer),
                    THINKTHEN_SQL_REAL => layer::SqlCell::Real(raw.real),
                    THINKTHEN_SQL_BOOLEAN => layer::SqlCell::Boolean(raw.boolean != 0),
                    _ => return Err(layer::abi_error()),
                };
                layer::sql_routine_distinct(&cell)?
            };
            let max_asks = layer::sql_routine_max_asks(max_asks_per_record)?;
            let engine = layer::sql_call_engine(&client.0, client.4);
            let (routine, distinct_override) = match distinct {
                layer::SqlDistinct::Default => (routine.0.clone(), None),
                layer::SqlDistinct::Disabled => {
                    (layer::sql_routine_without_distinct(&routine.0), None)
                }
                layer::SqlDistinct::Enabled(mode) => (routine.0.clone(), Some(mode)),
            };
            let call = SqlCall::open_routine(&engine, routine, distinct_override, max_asks)?;
            out.write(Box::into_raw(Box::new(SqlHandle::new(
                Driven::Ask(Box::new(call)),
                crate::row::Domain::default(),
                0,
            ))));
            Ok(THINKTHEN_OK)
        })
    }
}
/// Free an admitted SQL routine snapshot. NULL is ignored.
/// # Safety
/// Call this once, after every other use of routine has returned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn thinkthen_sql_routine_free(routine: *mut SqlRoutineHandle) {
    let _ = crate::exports::guarded(|| {
        if !routine.is_null() {
            // SAFETY: caller transfers this unique allocation.
            drop(unsafe { Box::from_raw(routine) });
        }
    });
}
