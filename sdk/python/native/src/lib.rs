//! Python's door to the general call: a request in, each result and every error as JSON out.

mod routines;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use pyo3::exceptions::PyException;
use pyo3::prelude::*;
use pyo3::sync::MutexExt;
use pyo3::types::PyIterator;
use thinkthen::{
    Cancel, Engine, Language, OffsetUnit, OperationCall, Settings, Step, records::Record,
};

pyo3::create_exception!(
    _native,
    Error,
    PyException,
    "A library error as the core words it: JSON with code, family, class, message, any HTTP status and any failed rows."
);

fn error(error: thinkthen::Error) -> PyErr {
    let error = error.for_language(Language::Python);
    Error::new_err(thinkthen::error_json(&error, std::iter::empty()))
}

/// Raise the error the layer raises itself, worded by the core; `site` names
/// a check the core makes but Python must make first, as JSON cannot carry it.
#[pyfunction]
#[pyo3(signature = (code, function=None, site=None))]
fn layer_error(code: &str, function: Option<&str>, site: Option<&str>) -> PyResult<()> {
    let request = serde_json::json!({"code": code, "language": "python",
        "function": function, "site": site});
    Err(error(thinkthen::layer::layer_error_json(
        &request.to_string(),
    )))
}

/// A row's text, or an annotate entry's, from its JSON, as every language prints it.
#[pyfunction]
fn row_text(row: &str) -> PyResult<String> {
    thinkthen::row_text(row).map_err(error)
}

/// Open a general call. `client` may be `None` for an operation that needs no
/// backend, such as describe. `source` yields `(is_text, text)` for each record
/// the call asks for, with `text` `None` for a value that is not a record.
#[pyfunction]
#[pyo3(signature = (request, client=None, source=None, allow_shell=false, allow_routines=false, routine_files=None, routine_dirs=None, routine_hash=None))]
#[allow(
    clippy::too_many_arguments,
    reason = "PyO3 keyword signature exposes optional routine and shell capabilities"
)]
fn call(
    py: Python<'_>,
    request: &str,
    client: Option<&NativeClient>,
    source: Option<Py<PyIterator>>,
    allow_shell: bool,
    allow_routines: bool,
    routine_files: Option<Vec<String>>,
    routine_dirs: Option<Vec<String>>,
    routine_hash: Option<String>,
) -> PyResult<NativeCall> {
    let engine = client.map(|client| client.engine.clone());
    let mut call = py
        .detach(|| -> Result<OperationCall, String> {
            let mut allowed = thinkthen::Allowed::default().shell(allow_shell);
            if allow_routines {
                allowed = allowed.routines(true);
                if routines::request_targets_routines(request) {
                    let target_id = routines::request_routine_id(request);
                    let registry = routines::load_registry(
                        routine_files.as_deref(),
                        routine_dirs.as_deref(),
                        target_id.as_deref(),
                        routine_hash.as_deref(),
                    )?;
                    allowed = allowed.routine_registry(registry);
                }
            }
            allowed
                .call(
                    request,
                    || engine.ok_or_else(thinkthen::layer::abi_error),
                    Language::Python,
                    OffsetUnit::CodePoints,
                )
                .map_err(|failure| {
                    let failure = failure.for_language(Language::Python);
                    thinkthen::error_json(&failure, std::iter::empty())
                })
        })
        .map_err(Error::new_err)?;
    // The client's settled usage, which its close reads, waits for a closed call's thread.
    if let Some(client) = client {
        call = call.count_for(&client.engine);
    }
    Ok(NativeCall {
        cancel: call.cancellation(),
        settled: AtomicU64::new(0),
        state: Mutex::new(CallState {
            call: Some(call),
            source,
        }),
    })
}

fn record(item: &Bound<'_, PyAny>) -> PyResult<Record> {
    let (is_text, text): (bool, Option<String>) = item.extract()?;
    Ok(match text {
        Some(text) if is_text => Record::text(text),
        Some(text) => Record::from_json(&text),
        None => Record::invalid(),
    })
}

#[derive(Debug)]
struct CallState {
    call: Option<OperationCall>,
    source: Option<Py<PyIterator>>,
}

/// An open general call. The cancel token is its own copy, so cancel stays
/// safe after the call is closed. `settled` is the call's settled count after
/// its latest read, which a record source reads while a read holds the state.
#[derive(Debug)]
#[pyclass(frozen)]
struct NativeCall {
    cancel: Cancel,
    settled: AtomicU64,
    state: Mutex<CallState>,
}

impl NativeCall {
    /// Read one step within `wait`, keeping the settled count; a call that
    /// failed is closed and gives its error with any failed rows.
    fn step(&self, state: &mut CallState, wait: Duration) -> PyResult<Option<Step>> {
        let Some(call) = state.call.as_mut() else {
            return Ok(Some(Step::Finished));
        };
        match call.next_step_within(wait) {
            Ok(step) => {
                self.settled.store(call.settled(), Ordering::Relaxed);
                if !matches!(step, None | Some(Step::Result(_) | Step::NeedsInput)) {
                    state.call = None;
                    state.source = None;
                }
                Ok(step)
            }
            Err(failure) => {
                let report = thinkthen::error_json(&failure, call.failed());
                state.call = None;
                state.source = None;
                Err(Error::new_err(report))
            }
        }
    }
}

#[pymethods]
impl NativeCall {
    fn cancel(&self) {
        self.cancel.cancel();
    }

    /// The next result as JSON, or `None` at the end. Records come from the
    /// call's source.
    fn receive(&self, py: Python<'_>) -> PyResult<Option<String>> {
        let mut state = self
            .state
            .lock_py_attached(py)
            .unwrap_or_else(PoisonError::into_inner);
        let state = &mut *state;
        loop {
            if let Err(signal) = py.check_signals() {
                self.cancel.cancel();
                return Err(signal);
            }
            // Waits are short so an interrupt reaches Python between them.
            match py.detach(|| self.step(state, Duration::from_millis(20)))? {
                None => {}
                Some(Step::Result(value)) => return Ok(Some(value.to_string())),
                Some(Step::NeedsInput) => {
                    let item = match &state.source {
                        Some(source) => source.bind(py).clone().next().transpose()?,
                        None => None,
                    };
                    if let Some(call) = state.call.as_mut() {
                        match item {
                            Some(item) => call.send(record(&item)?).map_err(error)?,
                            None => call.end_input(),
                        }
                    }
                }
                Some(_) => return Ok(None),
            }
        }
    }

    /// The next step at once: a result's JSON, `"input"` when the call has
    /// room for a record, `"end"`, or `None` when nothing is ready yet.
    fn receive_now(&self, py: Python<'_>) -> PyResult<Option<String>> {
        let mut state = self
            .state
            .lock_py_attached(py)
            .unwrap_or_else(PoisonError::into_inner);
        Ok(match self.step(&mut state, Duration::ZERO)? {
            None => None,
            Some(Step::Result(value)) => Some(value.to_string()),
            Some(Step::NeedsInput) => Some("input".to_owned()),
            Some(_) => Some("end".to_owned()),
        })
    }

    /// Send one record after `"input"`: `(is_text, text)` as a source yields it.
    fn send(&self, py: Python<'_>, item: &Bound<'_, PyAny>) -> PyResult<()> {
        let record = record(item)?;
        let mut state = self
            .state
            .lock_py_attached(py)
            .unwrap_or_else(PoisonError::into_inner);
        match state.call.as_mut() {
            Some(call) => call.send(record).map_err(error),
            None => Ok(()),
        }
    }

    /// Say that no more records follow.
    fn end_input(&self, py: Python<'_>) {
        if let Some(call) = self
            .state
            .lock_py_attached(py)
            .unwrap_or_else(PoisonError::into_inner)
            .call
            .as_mut()
        {
            call.end_input();
        }
    }

    /// How many records, from the first, the call no longer needs held, as
    /// of its latest read.
    #[getter]
    fn settled(&self) -> u64 {
        self.settled.load(Ordering::Relaxed)
    }

    fn close(&self, py: Python<'_>) {
        self.cancel.cancel();
        let mut state = self
            .state
            .lock_py_attached(py)
            .unwrap_or_else(PoisonError::into_inner);
        state.call = None;
        state.source = None;
    }
}

/// A client: the engine every call of one `Client` shares.
#[derive(Debug)]
#[pyclass(frozen)]
struct NativeClient {
    engine: Engine,
}

#[pymethods]
impl NativeClient {
    #[new]
    fn new(py: Python<'_>, settings: &str) -> PyResult<Self> {
        py.detach(|| {
            let engine = Settings::from_json(settings)?.engine(|name| std::env::var(name).ok())?;
            Ok(Self { engine })
        })
        .map_err(error)
    }

    #[getter]
    fn settings(&self) -> PyResult<String> {
        serde_json::to_string(&self.engine.resolved_settings())
            .map_err(|_| error(thinkthen::layer::internal_error()))
    }
}

#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add("Error", module.py().get_type::<Error>())?;
    module.add_function(wrap_pyfunction!(call, module)?)?;
    module.add_function(wrap_pyfunction!(layer_error, module)?)?;
    module.add_function(wrap_pyfunction!(row_text, module)?)?;
    module.add_class::<NativeCall>()?;
    module.add_class::<NativeClient>()?;
    Ok(())
}
