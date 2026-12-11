//! Node's door to the general call: a request in, each result and every error as JSON out.
//!
//! Nothing here waits for a result. A read answers at once, with a result or
//! with nothing yet, and JavaScript asks again later, so a waiting call holds
//! no thread of Node's: libuv's small pool stays free for Node's file and DNS
//! work. Closing a call returns at once, so it runs on Node's thread.
// The binding macro emits class helpers beside each annotated impl.
#![expect(missing_docs, reason = "napi emits undocumented class helpers")]

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use napi_derive::napi;
use thinkthen::{
    Cancel, Engine, Language, OffsetUnit, OperationCall, Settings, Step, records::Record,
};

fn error(error: &thinkthen::Error) -> napi::Error {
    let error = error.clone().for_language(Language::TypeScript);
    napi::Error::new(
        napi::Status::GenericFailure,
        thinkthen::error_json(&error, std::iter::empty()),
    )
}

/// Raise the error the layer raises itself, worded by the core.
/// # Errors
/// Always: the error the code names, as JSON.
#[napi]
pub fn layer_error(code: String, function: Option<String>) -> napi::Result<()> {
    let request = serde_json::json!({"code": code, "language": "typescript", "function": function});
    Err(error(&thinkthen::layer::layer_error_json(
        &request.to_string(),
    )))
}

/// A row's text, from its JSON as a call gave it, or one annotate entry's from its own JSON.
/// # Errors
/// `usage.argument` for text that is not a row's JSON, as JSON.
#[napi]
pub fn row_text(row: String) -> napi::Result<String> {
    thinkthen::row_text(&row).map_err(|failure| error(&failure))
}

/// Open a general call that needs no client, such as `describe` or `toolbox`.
/// # Errors
/// The request's admission error, as JSON.
#[napi]
pub fn call(request: String) -> napi::Result<NativeCall> {
    open(&request, None)
}

fn open(request: &str, engine: Option<Engine>) -> napi::Result<NativeCall> {
    let client = engine.clone();
    let mut call = thinkthen::call(
        request,
        || engine.ok_or_else(thinkthen::layer::abi_error),
        Language::TypeScript,
        OffsetUnit::Utf16,
    )
    .map_err(|failure| error(&failure))?;
    // The client's settled usage, which its close reads, waits for a closed call's thread.
    if let Some(client) = &client {
        call = call.count_for(client);
    }
    Ok(NativeCall {
        cancel: call.cancellation(),
        call: Arc::new(Mutex::new(Some(call))),
    })
}

/// A client: the engine every call of one `Client` shares.
#[napi]
#[derive(Debug)]
pub struct NativeClient {
    engine: Engine,
}

#[napi]
impl NativeClient {
    /// Resolve settings once; the core reads the environment and the key.
    /// # Errors
    /// The settings error, as JSON.
    #[napi(constructor)]
    pub fn new(settings: String) -> napi::Result<Self> {
        Settings::from_json(&settings)
            .and_then(|settings| settings.engine(|name| std::env::var(name).ok()))
            .map(|engine| Self { engine })
            .map_err(|failure| error(&failure))
    }

    /// Open a general call on this client.
    /// # Errors
    /// The request's admission or the client's setup error, as JSON.
    #[napi]
    pub fn call(&self, request: String) -> napi::Result<NativeCall> {
        open(&request, Some(self.engine.clone()))
    }
}

type Shared = Arc<Mutex<Option<OperationCall>>>;

/// An open general call. JavaScript drives it from one place at a time; the
/// cancel token is its own copy, so cancel never waits for a read.
#[napi]
#[derive(Debug)]
pub struct NativeCall {
    cancel: Cancel,
    call: Shared,
}

#[napi]
impl NativeCall {
    /// The next step at once: a result's JSON text, `"input"` when the call
    /// has room for a record, `"end"`, or `null` when nothing is ready yet.
    /// # Errors
    /// The call's error, as JSON.
    #[napi]
    pub fn receive_now(&self) -> napi::Result<Option<String>> {
        let mut call = self.call.lock().unwrap_or_else(PoisonError::into_inner);
        step(&mut call)
    }

    /// How many records, from the first, the call no longer needs: read it
    /// after every `receive_now`, whatever that gave.
    #[napi]
    pub fn settled(&self) -> i64 {
        let call = self.call.lock().unwrap_or_else(PoisonError::into_inner);
        call.as_ref()
            .map_or(0, |call| i64::try_from(call.settled()).unwrap_or(i64::MAX))
    }

    /// Send one record after `"input"`: its text, or JSON when `is_text` is
    /// false. No text is a value that cannot be a record.
    /// # Errors
    /// The call's error, as JSON.
    #[napi]
    pub fn send(&self, text: Option<String>, is_text: bool) -> napi::Result<()> {
        let record = match text {
            Some(text) if is_text => Record::text(text),
            Some(text) => Record::from_json(&text),
            None => Record::invalid(),
        };
        let mut call = self.call.lock().unwrap_or_else(PoisonError::into_inner);
        match call.as_mut() {
            Some(call) => call.send(record).map_err(|failure| error(&failure)),
            None => Ok(()),
        }
    }

    /// Say that no more records follow.
    #[napi]
    pub fn end_input(&self) {
        if let Some(call) = self
            .call
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            call.end_input();
        }
    }

    /// Stop the call; it returns at once, from any state.
    #[napi]
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Stop the call and free it; it returns at once.
    #[napi]
    pub fn close(&self) {
        self.cancel.cancel();
        drop(
            self.call
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
    }
}

/// Read one step without waiting.
fn step(call: &mut Option<OperationCall>) -> napi::Result<Option<String>> {
    let Some(call) = call.as_mut() else {
        return Ok(Some("end".to_owned()));
    };
    let next = call.next_step_within(Duration::ZERO).map_err(|failure| {
        napi::Error::new(
            napi::Status::GenericFailure,
            thinkthen::error_json(&failure, call.failed()),
        )
    })?;
    Ok(match next {
        None => None,
        Some(Step::Result(value)) => Some(value.to_string()),
        Some(Step::NeedsInput) => Some("input".to_owned()),
        Some(_) => Some("end".to_owned()),
    })
}
