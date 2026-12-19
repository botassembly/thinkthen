//! Typed iterators and push input share one bounded execution driver.
pub(crate) mod driver;
mod execute;
pub(crate) use execute::source;
pub(crate) use execute::{hash_identity, identity};
mod filtered;
mod items;
mod pushed;
#[cfg(feature = "stream")]
pub use items::ItemStream;
pub use items::Items;
#[cfg(feature = "stream")]
pub use pushed::RecordRowStream;
pub use pushed::RecordRows;
#[cfg(feature = "layer")]
pub mod layer;
mod queue;
mod ranked;
mod signal;
#[cfg(feature = "stream")]
mod stream;
use crate::contract_request::ExecutionOptions;
use crate::core::{
    records::Record,
    results::{self, AnyRow, Function, Row},
};
use crate::engine::RecordEvent;
use crate::{Cancel, Engine, Error, OffsetUnit, Question, Request};
#[cfg(feature = "stream")]
pub use filtered::KeptStream;
pub(crate) use filtered::keeps;
pub use filtered::{FilterError, Kept, KeptRows};
use queue::{Queue, Received};
pub use ranked::Ranked;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::mpsc::TrySendError;
#[cfg(feature = "stream")]
use std::task::{Context, Poll};
#[cfg(feature = "stream")]
pub use stream::{AnyRowStream, RowStream};

// Typed Rust calls report spans in UTF-8 bytes, so `&text[start..end]` slices the
// matched text.
const RUST_OFFSETS: OffsetUnit = OffsetUnit::Utf8;

// Native hosts read their sources this far ahead of the engine, and promise no more.
const HOST_INPUT: usize = 2;

// Empty queue polls describe host scheduling, not the end of a batch.
const INPUT_IDLE: std::time::Duration = std::time::Duration::from_millis(100);

#[derive(Clone, Copy)]
enum InputKind {
    Open,
    /// A host that sends only when asked: while it holds no slot it is busy with
    /// a row it was given, so only time spent asked counts as idle.
    Asked,
    Finite,
}
impl InputKind {
    fn waits_for_end(self) -> bool {
        match self {
            Self::Open | Self::Asked => false,
            Self::Finite => true,
        }
    }
}

#[derive(Debug)]
enum RowState {
    Active,
    Finished,
    Failed(Error),
}
impl RowState {
    fn terminal(&self) -> Option<Result<(), &Error>> {
        match self {
            Self::Active => None,
            Self::Finished => Some(Ok(())),
            Self::Failed(error) => Some(Err(error)),
        }
    }
}

/// Rows from a question selected at runtime.
#[non_exhaustive]
#[derive(Debug)]
pub struct AnyRows {
    output: Arc<Queue<Result<AnyRow, Error>>>,
    cancel: Cancel,
    state: RowState,
}
impl AnyRows {
    /// Cancel this call and wake its blocked input and output operations.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }
    fn received(
        &mut self,
        event: Received<Result<AnyRow, Error>>,
    ) -> Option<Result<AnyRow, Error>> {
        let row = match event {
            Received::Item(row) => row,
            Received::Closed => {
                self.state = RowState::Finished;
                return None;
            }
            Received::Cancelled => Err(crate::retry::cancelled()),
        };
        if let Err(error) = &row {
            self.state = RowState::Failed(error.clone());
        }
        Some(row)
    }
    #[cfg(feature = "stream")]
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<AnyRow, Error>>> {
        if self.state.terminal().is_some() {
            return Poll::Ready(None);
        }
        match self.output.poll(cx) {
            Poll::Ready(event) => Poll::Ready(self.received(event)),
            Poll::Pending => Poll::Pending,
        }
    }
}
impl Iterator for AnyRows {
    type Item = Result<AnyRow, Error>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.state.terminal().is_some() {
            return None;
        }
        let event = self.output.receive();
        self.received(event)
    }
}
impl Drop for AnyRows {
    fn drop(&mut self) {
        if self.state.terminal().is_none() {
            self.cancel.cancel();
        }
        self.output.close();
    }
}
/// A function's typed rows, followed by at most one call-level error.
#[non_exhaustive]
#[derive(Debug)]
pub struct Rows<F: Function> {
    inner: AnyRows,
    function: PhantomData<fn() -> F>,
}
impl<F: Function> Rows<F> {
    /// Cancel this call without affecting another call on the same engine.
    pub fn cancel(&self) {
        self.inner.cancel();
    }
    fn admit(&mut self, row: Result<AnyRow, Error>) -> Result<Row<F>, Error> {
        let row = row.and_then(AnyRow::typed::<F>);
        if let Err(error) = &row {
            self.inner.state = RowState::Failed(error.clone());
            self.inner.cancel.cancel();
        }
        row
    }
}
impl<F: Function> Iterator for Rows<F> {
    type Item = Result<Row<F>, Error>;
    fn next(&mut self) -> Option<Self::Item> {
        let row = self.inner.next()?;
        Some(self.admit(row))
    }
}
/// Closes its queue when dropped.
#[derive(Debug)]
struct Closer<T: Send + std::fmt::Debug + 'static> {
    queue: Arc<Queue<T>>,
}
impl<T: Send + std::fmt::Debug + 'static> Drop for Closer<T> {
    fn drop(&mut self) {
        self.queue.close();
    }
}
/// An owning sender whose last owner closes input.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct RecordSender(Arc<Closer<Record>>);
impl RecordSender {
    /// Transfer one record to the call, waiting for bounded input capacity.
    /// Rows must be drained concurrently as described in [`Engine::open`].
    /// # Errors
    /// Returns cancellation when the call closes or is cancelled.
    pub fn send(&self, record: Record) -> Result<(), Error> {
        self.0.queue.send(record)
    }
    /// Transfer one record if input has room, without waiting, as
    /// [`SyncSender::try_send`](std::sync::mpsc::SyncSender::try_send) does.
    ///
    /// One thread can feed and drain a call with this: when input is full, read a
    /// row to make room, then try again. Close input before reading the last rows.
    /// [`Rank`](crate::Rank) gives no row until input closes, so reading one before
    /// closing waits forever: on a full queue, its caller tries again without reading.
    /// ```
    /// use std::sync::mpsc::TrySendError;
    /// use thinkthen::{BackendName, Decide, Record, Settings};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let engine = Settings::default().with_backend(BackendName::Stub).engine(|_| None)?;
    /// let call = engine.open(&Decide::new("Ready?")?)?;
    /// let sender = call.sender();
    /// let mut rows = call.rows();
    /// let mut record = Record::text("ready");
    /// while let Err(refused) = sender.try_send(record) {
    ///     let TrySendError::Full(back) = refused else { break };
    ///     record = back;
    ///     rows.next().transpose()?;
    /// }
    /// sender.close();
    /// assert_eq!(rows.count(), 1);
    /// # Ok(())
    /// # }
    /// ```
    /// # Errors
    /// Gives the record back in [`TrySendError::Full`] when input is full, and in
    /// [`TrySendError::Disconnected`] when the call is closed or cancelled. The
    /// call's own error, if it has one, comes from its rows.
    pub fn try_send(&self, record: Record) -> Result<(), TrySendError<Record>> {
        self.0.queue.try_send(record)
    }
    /// Close input without waiting for output to be drained.
    pub fn close(&self) {
        self.0.queue.close();
    }
}
/// A heterogeneous call with explicit input ownership.
#[non_exhaustive]
#[derive(Debug)]
pub struct AnyCall {
    sender: RecordSender,
    rows: AnyRows,
}
impl AnyCall {
    /// Retain an input owner independently of the receiving call.
    #[must_use]
    pub fn sender(&self) -> RecordSender {
        self.sender.clone()
    }
    /// Consume the call's output side, releasing its own input owner.
    #[must_use]
    pub fn rows(self) -> AnyRows {
        self.rows
    }
}
/// A typed call with bounded push input.
/// Follow [`Engine::open`] for concurrent input and output ownership.
#[non_exhaustive]
#[derive(Debug)]
pub struct Call<F: Function> {
    sender: RecordSender,
    rows: Rows<F>,
}
impl<F: Function> Call<F> {
    /// Retain an input owner independently of the receiving call.
    #[must_use]
    pub fn sender(&self) -> RecordSender {
        self.sender.clone()
    }
    /// Consume the output side and release this call's own input owner.
    #[must_use]
    pub fn rows(self) -> RecordRows<F> {
        RecordRows(self.rows)
    }
}
impl Engine {
    /// Evaluate one record, returning its failure at the call.
    /// An answered form keeps its entries, including failed entries.
    ///
    /// The record is anything that converts into a [`Record`]: text as `&str` or
    /// `String`, a [`serde_json::Value`], or a built [`Record`]. A list is refused
    /// when the code is compiled; use [`Engine::rows`] for many records.
    /// ```compile_fail
    /// # let engine = thinkthen::Settings::default().engine(|_| None).unwrap();
    /// # let refund = thinkthen::Decide::new("Refund?").unwrap();
    /// let row = engine.run(&refund, vec!["Refund me.", "Thanks!"]);
    /// ```
    /// # Errors
    /// Returns a call-level error or the record's own failure. Not sure is
    /// returned successfully; failed entries do not fail an answered form.
    pub fn run<F: results::SingleFunction>(
        &self,
        question: &F,
        record: impl Into<Record>,
    ) -> Result<Row<F>, Error> {
        let mut rows = self.rows_without_items(question, [record.into()])?;
        let row = rows.next().unwrap_or_else(|| Err(results::mismatch()))?;
        if let Some(result) = rows.next() {
            result?;
            return Err(results::mismatch());
        }
        if let Some(error) = row.error() {
            return Err(error.clone());
        }
        Ok(row)
    }
    /// Evaluate records through a lazy iterator on a bounded worker.
    ///
    /// Each record is anything that converts into a [`Record`]. A thread the client
    /// keeps reads them, so they must be owned: collect borrowed items into a `Vec` first.
    /// # Errors
    /// Returns call setup or pre-existing cancellation errors.
    pub(crate) fn rows_without_items<F: Function, I>(
        &self,
        question: &F,
        records: I,
    ) -> Result<Rows<F>, Error>
    where
        I: IntoIterator + Send + 'static,
        I::Item: Into<Record>,
        I::IntoIter: Send,
    {
        Ok(Rows {
            inner: self.any_rows(
                question.clone().into(),
                self.name.clone(),
                records.into_iter().map(Into::into),
                RUST_OFFSETS,
            )?,
            function: PhantomData,
        })
    }
    /// Open a typed question for push input.
    ///
    /// Retain a sender with [`Call::sender`] and consume [`Call::rows`] on another
    /// thread or independently scheduled task while sending. `send` blocks the
    /// calling thread when input is full; the draining task must still run. Sending
    /// everything before draining can deadlock because both queues are bounded.
    /// A caller with only one thread uses [`RecordSender::try_send`] instead, which
    /// never waits.
    ///
    /// Input holds up to one batch of messages (50 by default). Cancelling drops
    /// every message not yet sent, which can be more than that, because the engine
    /// also holds messages it has read. Only messages with a result were answered.
    ///
    /// Close or drop the last sender after the final record. For an existing
    /// iterator, prefer [`Engine::rows`], which owns input production.
    /// # Errors
    /// Returns call setup or pre-existing cancellation errors.
    pub fn open<F: results::SingleFunction>(&self, question: &F) -> Result<Call<F>, Error> {
        let call = self.open_any(
            question.clone().into(),
            self.name.clone(),
            Vec::new(),
            RUST_OFFSETS,
            InputKind::Open,
            // A full batch of room, so that full means the engine is behind.
            self.batch_size().max(HOST_INPUT),
            ExecutionOptions::default(),
        )?;
        Ok(Call {
            sender: call.sender,
            rows: Rows {
                inner: call.rows,
                function: PhantomData,
            },
        })
    }
    /// Open a canonical dynamic request. Initial records precede pushed records.
    ///
    /// Binding plumbing: language bindings choose their own offset unit here.
    /// # Errors
    /// Returns call setup or pre-existing cancellation errors.
    #[doc(hidden)]
    pub fn open_request(&self, request: &Request, offsets: OffsetUnit) -> Result<AnyCall, Error> {
        self.open_any(
            request.question().clone(),
            request.name().map(str::to_owned),
            request.initial_records(),
            offsets,
            InputKind::Open,
            HOST_INPUT,
            request.execution_options(),
        )
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "internal call setup passes explicit owned options without extra allocation"
    )]
    fn open_any(
        &self,
        question: Question,
        name: Option<String>,
        initial: Vec<Record>,
        offsets: OffsetUnit,
        input_kind: InputKind,
        capacity: usize,
        options: ExecutionOptions,
    ) -> Result<AnyCall, Error> {
        let engine = self.for_call();
        let input = Queue::new(capacity, &engine.cancel);
        let sender = RecordSender(Arc::new(Closer {
            queue: input.clone(),
        }));
        let mut flushed = initial.is_empty();
        let records = initial
            .into_iter()
            .map(RecordEvent::Record)
            .chain(std::iter::from_fn(move || {
                let event = if flushed || input_kind.waits_for_end() {
                    input.receive()
                } else if let Some(event) =
                    input.receive_for(INPUT_IDLE, matches!(input_kind, InputKind::Asked))
                {
                    event
                } else {
                    flushed = true;
                    return Some(RecordEvent::Flush);
                };
                match event {
                    Received::Item(record) => {
                        flushed = false;
                        Some(RecordEvent::Record(record))
                    }
                    Received::Closed | Received::Cancelled => None,
                }
            }));
        let rows = engine.start(question, name, records, offsets, options)?;
        Ok(AnyCall { sender, rows })
    }
    fn any_rows<I>(
        &self,
        question: Question,
        name: Option<String>,
        records: I,
        offsets: OffsetUnit,
    ) -> Result<AnyRows, Error>
    where
        I: IntoIterator<Item = Record> + Send + 'static,
        I::IntoIter: Send,
    {
        self.for_call().start(
            question,
            name,
            records.into_iter().map(RecordEvent::Record),
            offsets,
            ExecutionOptions::default(),
        )
    }
    fn start<I>(
        &self,
        question: Question,
        name: Option<String>,
        records: I,
        offsets: OffsetUnit,
        options: ExecutionOptions,
    ) -> Result<AnyRows, Error>
    where
        I: IntoIterator<Item = RecordEvent<Record>> + Send + 'static,
        I::IntoIter: Send,
    {
        self.cancel.complete(Ok(()))?;
        let output = Queue::new(2, &self.cancel);
        let send = output.clone();
        let engine = self.clone();
        let activity = self.account.open_call()?;
        self.threads
            .run(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    execute::drive(
                        &engine,
                        &question,
                        name.as_deref(),
                        records.into_iter(),
                        offsets,
                        options,
                        |row| {
                            if send.send(row).is_err() {
                                engine.cancel.cancel();
                            }
                        },
                    )
                }))
                .unwrap_or_else(|_| {
                    Err(crate::core::Error::from_contract(
                        crate::Code::InternalBug,
                        "the call worker failed",
                    ))
                });
                if let Err(error) = result {
                    let _ = send.send(Err(error));
                }
                // Dropped in this order once the thread is free for the next call:
                // the rows end, then the call settles.
                (Closer { queue: send }, activity)
            })
            .map_err(|cause| {
                let mut error =
                    Error::from_contract(crate::Code::LocalIo, "the call worker could not start");
                error.source = Some(Arc::new(cause));
                error
            })?;
        Ok(AnyRows {
            output,
            cancel: self.cancel.clone(),
            state: RowState::Active,
        })
    }
}

pub(crate) fn abi_error() -> Error {
    Error::from_contract(crate::Code::UsageAbi, "the native ABI is incompatible")
}
