//! Drive a statement's row chunks through one shared engine call.
//!
//! A database retains its admitted [`Engine`] per connection. It owns all cursor
//! access and passes owned records here only when [`SqlEvent::NeedsChunk`] asks.
//! The engine owns validation, batching, execution, row order and failures.

use std::ops::ControlFlow;
use std::time::{Duration, Instant};
use std::vec::IntoIter;

use thinkthen::RowEvent as Event;
use thinkthen::records::Record;
use thinkthen::{Engine, Error, Language, OffsetUnit, OperationCall, Request};

use thinkthen::results::AnyRow;

mod failures;
#[cfg(test)]
mod guide_tests;
mod request;
#[cfg(test)]
mod tests;

/// One owned database value, copied before advancing its source cursor.
#[derive(Debug)]
pub(crate) enum SqlRecord {
    /// Raw UTF-8 text, without JSON quoting.
    Text(String),
    /// A serialized structured JSON value, interpreted by the shared library.
    Json(String),
    /// PostgreSQL JSON input also admits native result representation.
    PostgresJson(String),
    /// A database NULL is a failed missing record and never calls a backend.
    Missing,
    /// A host conversion failure retains its input position.
    Invalid,
}

/// The next action for a database driving one statement invocation.
#[derive(Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "the 208-byte row crosses a bounded queue without a per-row allocation"
)]
pub(crate) enum SqlEvent {
    /// Fetch and submit a whole chunk, or end the source.
    NeedsChunk,
    /// One result, retaining its original one-based input position.
    Row(AnyRow),
    /// No more rows remain; inspect [`SqlCall::final_error`].
    Finished,
}

/// One statement-owned call with only its current source chunk staged.
///
/// Rank keeps the engine's best-first order. Other functions retain input order.
/// A filter gives only the rows it keeps; its failed records are named by the
/// error it ends in. Dropping this value cancels without waiting for a backend
/// reply. No database handle or callback enters the engine worker.
#[derive(Debug)]
pub(crate) struct SqlCall {
    call: OperationCall,
    chunk: IntoIter<SqlRecord>,
    needs_chunk: bool,
    ended: bool,
    error: Option<Error>,
    failures: failures::Failures,
    raise_if_failed: bool,
    filter: bool,
}

impl SqlCall {
    /// Open a streamed function invocation using a connection's admitted client.
    /// Offsets count Unicode scalar values in both answers and detail.
    ///
    /// # Errors
    /// Returns the shared library's request admission error.
    pub(crate) fn open(client: &Engine, request: &Request) -> Result<Self, Error> {
        request::validate_table(request)?;
        Ok(Self {
            call: OperationCall::ask(client, request, None, Language::Sql, OffsetUnit::CodePoints)?,
            chunk: Vec::new().into_iter(),
            needs_chunk: false,
            ended: false,
            error: None,
            failures: failures::Failures::new(request.records().len() as u64),
            raise_if_failed: false,
            filter: matches!(request.question(), thinkthen::Question::Filter(_)),
        })
    }

    /// Open a governed Tier 1 routine invocation using an admitted routine snapshot and
    /// a per-statement engine. Multi-step routines run sequentially on `Engine`'s kept
    /// threads (zero ad-hoc OS threads).
    ///
    /// # Errors
    /// Returns the shared library's routine admission or service-identity error.
    pub(crate) fn open_routine(
        client: &Engine,
        routine: std::sync::Arc<thinkthen::Routine>,
        distinct: Option<thinkthen::Distinct>,
        max_asks_per_record: Option<std::num::NonZeroUsize>,
    ) -> Result<Self, Error> {
        let id = routine.id().to_owned();
        let filter = routine.is_single_step_filter();
        let mut registry = thinkthen::RoutineRegistry::new();
        registry.insert(routine)?;
        let allowed = thinkthen::Allowed::serving()
            .routines(true)
            .routine_registry(std::sync::Arc::new(registry));
        let mut request = serde_json::Map::new();
        request.insert(
            "operation".to_owned(),
            serde_json::Value::String("routine".to_owned()),
        );
        request.insert(
            "action".to_owned(),
            serde_json::Value::String("run".to_owned()),
        );
        request.insert("id".to_owned(), serde_json::Value::String(id));
        if let Some(mode) = distinct {
            request.insert(
                "distinct".to_owned(),
                serde_json::to_value(mode).map_err(|_| thinkthen::layer::internal_error())?,
            );
        }
        if let Some(cap) = max_asks_per_record {
            request.insert(
                "max_asks_per_record".to_owned(),
                serde_json::Value::from(cap.get()),
            );
        }
        let call = allowed.call(
            &serde_json::Value::Object(request).to_string(),
            || Ok(client.clone()),
            Language::Sql,
            OffsetUnit::CodePoints,
        )?;
        Ok(Self {
            call,
            chunk: Vec::new().into_iter(),
            needs_chunk: false,
            ended: false,
            error: None,
            failures: failures::Failures::new(0),
            raise_if_failed: false,
            filter,
        })
    }

    /// Submit one owned chunk after [`SqlEvent::NeedsChunk`]. Empty chunks are
    /// allowed; only [`Self::end_input`] ends the input and flushes its last batch.
    ///
    /// # Errors
    /// Returns usage.abi if the call has not requested another chunk.
    pub(crate) fn send_chunk(&mut self, chunk: Vec<SqlRecord>) -> Result<(), Error> {
        if !self.needs_chunk {
            return Err(thinkthen::layer::abi_error());
        }
        self.chunk = chunk.into_iter();
        if let Some(record) = self.chunk.next() {
            self.send(record)?;
            self.needs_chunk = false;
        }
        Ok(())
    }

    /// End the source and let the shared call drain all remaining rows.
    pub(crate) fn end_input(&mut self) {
        self.ended = true;
        if self.needs_chunk {
            self.needs_chunk = false;
            self.call.end_input();
        }
    }

    /// Wait at most `timeout` for one engine event, then return to the database.
    /// The interrupt probe runs on the caller's thread before and after the wait.
    /// It must only read native interrupt state, without throwing or longjmp.
    /// A database raises its native cancellation error after this method returns.
    ///
    /// # Errors
    /// Returns a shared library record-send error.
    pub(crate) fn poll(
        &mut self,
        timeout: Duration,
        interrupted: impl FnMut() -> bool,
    ) -> Result<Option<SqlEvent>, Error> {
        self.poll_row(timeout, interrupted, false)
    }

    /// Poll after applying PostgreSQL's text and JSON representation rules.
    /// Failure inspection sees the converted row, including a failed form entry.
    /// # Errors
    /// Returns the shared library's send or representation error.
    pub(crate) fn poll_postgres(
        &mut self,
        timeout: Duration,
        interrupted: impl FnMut() -> bool,
    ) -> Result<Option<SqlEvent>, Error> {
        self.poll_row(timeout, interrupted, true)
    }

    /// Ask completion to report failed records. Filter always reports them.
    pub(crate) fn set_raise_if_failed(&mut self, enabled: bool) {
        self.raise_if_failed = enabled;
    }

    /// Whether this call gives only the rows a filter keeps, so a row a host
    /// conversion fails afterwards is no longer one of them.
    #[must_use]
    pub(crate) const fn keeps_only(&self) -> bool {
        self.filter
    }

    /// Account for a host conversion that failed the most recently emitted row.
    /// Call before polling another row. Replacing a failed row counts it once.
    /// # Errors
    /// Returns usage.abi for another position or a non-record failure.
    pub(crate) fn observe_row_failure(
        &mut self,
        position: u64,
        error: &Error,
    ) -> Result<(), Error> {
        self.failures.replace(position, error)
    }

    fn poll_row(
        &mut self,
        timeout: Duration,
        mut interrupted: impl FnMut() -> bool,
        postgres: bool,
    ) -> Result<Option<SqlEvent>, Error> {
        // A row a filter drops does not restart the wait: the poll gets what is left.
        let deadline = Instant::now().checked_add(timeout);
        loop {
            let left = deadline.map_or(timeout, |deadline| {
                deadline.saturating_duration_since(Instant::now())
            });
            if let ControlFlow::Break(event) = self.poll_once(left, &mut interrupted, postgres)? {
                return Ok(event);
            }
        }
    }

    /// One read of the shared call, which continues past a row a filter dropped.
    fn poll_once(
        &mut self,
        timeout: Duration,
        interrupted: &mut impl FnMut() -> bool,
        postgres: bool,
    ) -> Result<ControlFlow<Option<SqlEvent>>, Error> {
        if interrupted() {
            self.call.cancel();
        }
        let mut event = self.call.next_row_within(if self.needs_chunk {
            Duration::ZERO
        } else {
            timeout
        });
        if interrupted() {
            self.call.cancel();
            if event.is_ok() {
                event = self.call.next_row_within(Duration::ZERO);
            }
        }
        let event = match event {
            Ok(event) => event,
            Err(error) => {
                self.error = Some(error);
                Some(Event::Finished)
            }
        };
        Ok(ControlFlow::Break(match event {
            Some(Event::NeedsInput) => match self.chunk.next() {
                Some(record) => {
                    self.send(record)?;
                    None
                }
                None if self.ended => {
                    self.call.end_input();
                    None
                }
                None => {
                    self.needs_chunk = true;
                    Some(SqlEvent::NeedsChunk)
                }
            },
            Some(Event::Row(row)) => {
                let row = if postgres {
                    thinkthen::layer::sql_postgres_row(row)?
                } else {
                    row
                };
                self.failures.observe(&row);
                if self.filter && !thinkthen::layer::sql_keeps(&row) {
                    return Ok(ControlFlow::Continue(()));
                }
                Some(SqlEvent::Row(row))
            }
            Some(Event::Finished) => {
                self.chunk = Vec::new().into_iter();
                self.needs_chunk = false;
                self.ended = true;
                self.failures.finish();
                if self.error.is_none() && (self.filter || self.raise_if_failed) {
                    self.error = self.failures.error();
                }
                Some(SqlEvent::Finished)
            }
            Some(_) => return Err(thinkthen::layer::abi_error()),
            None if self.needs_chunk => Some(SqlEvent::NeedsChunk),
            None => None,
        }))
    }

    fn send(&mut self, record: SqlRecord) -> Result<(), Error> {
        self.call.send(match record {
            SqlRecord::Text(text) => Record::text(text),
            SqlRecord::Json(json) => Record::from_json(&json),
            SqlRecord::PostgresJson(json) => thinkthen::layer::sql_postgres_record(&json),
            SqlRecord::Missing => Record::missing(),
            SqlRecord::Invalid => Record::invalid(),
        })?;
        self.failures.sent();
        Ok(())
    }

    /// How many input records, from the first, are settled: each one's row was returned
    /// by a poll already, or it will have none, as a record a filter dropped. A database
    /// that holds a copy of each record it sent frees every one at or below this count.
    /// A rank gives its rows best first, so its count stays 0.
    #[must_use]
    pub(crate) fn settled(&self) -> u64 {
        self.call.settled()
    }

    /// The shared call's final failure after [`SqlEvent::Finished`].
    #[must_use]
    pub(crate) const fn final_error(&self) -> Option<&Error> {
        self.error.as_ref()
    }
}
