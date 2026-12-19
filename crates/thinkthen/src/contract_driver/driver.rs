//! One private host driver reserves input and waits on the shared queue signal.
use super::signal::Signal;
use super::*;
#[cfg(any(feature = "layer", feature = "command"))]
use std::time::Duration;
/// Native driver event; record failures remain ordinary rows.
#[non_exhaustive]
#[derive(Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "the 208-byte row crosses a bounded queue without a per-row allocation"
)]
pub(crate) enum Event {
    /// One independently owned canonical row.
    Row(AnyRow),
    /// One input slot is reserved until send or end_input.
    NeedsInput,
    /// Successful completion after any record failures.
    Finished,
}
/// One native host's driver over a retained engine call.
#[non_exhaustive]
#[derive(Debug)]
pub(crate) struct Driver {
    sender: RecordSender,
    rows: AnyRows,
    signal: Arc<Signal>,
    waiting: bool,
    #[cfg(feature = "command")]
    capture: Option<Box<crate::analysis::capture::RunCapture>>,
}
impl Driver {
    /// Admit and open a dynamic call without creating another producer.
    /// # Errors
    /// Returns the shared setup or question error.
    pub(crate) fn open(
        engine: &Engine,
        request: &Request,
        offsets: OffsetUnit,
    ) -> Result<Self, Error> {
        let call = engine.open_any(
            request.question().clone(),
            request.name().map(str::to_owned),
            request.initial_records(),
            offsets,
            InputKind::Asked,
            HOST_INPUT,
            request.execution_options(),
        )?;
        Ok(Self::from_call(call))
    }
    /// Open a finite source whose host sends records while draining results.
    /// Host work between sends does not end its pending batch.
    #[cfg(feature = "command")]
    pub(crate) fn open_finite(
        engine: &Engine,
        request: &Request,
        offsets: OffsetUnit,
    ) -> Result<Self, Error> {
        let call = engine.open_any(
            request.question().clone(),
            request.name().map(str::to_owned),
            request.initial_records(),
            offsets,
            InputKind::Finite,
            HOST_INPUT,
            request.execution_options(),
        )?;
        Ok(Self::from_call(call))
    }
    pub(crate) fn open_records(
        engine: &Engine,
        request: &Request,
        records: Vec<Record>,
        offsets: OffsetUnit,
    ) -> Result<Self, Error> {
        if request.has_initial_records() {
            return Err(abi_error());
        }
        let call = engine.open_any(
            request.question().clone(),
            request.name().map(str::to_owned),
            records,
            offsets,
            InputKind::Finite,
            HOST_INPUT,
            request.execution_options(),
        )?;
        call.sender.close();
        Ok(Self::from_call(call))
    }
    fn from_call(call: AnyCall) -> Self {
        let AnyCall { sender, rows } = call;
        let signal = Arc::new(Signal::default());
        sender.0.queue.observe(signal.clone());
        rows.output.observe(signal.clone());
        Self {
            sender,
            rows,
            signal,
            waiting: false,
            #[cfg(feature = "command")]
            capture: None,
        }
    }
    #[cfg(feature = "command")]
    pub(crate) fn capture_run(
        &mut self,
        output: Option<crate::analysis::capture::RunOutput>,
        engine: &Engine,
        request: &Request,
        representation: impl FnOnce() -> String,
    ) -> Result<(), Error> {
        self.capture = output
            .map(|output| {
                output
                    .start(engine, request, representation())
                    .map(Box::new)
            })
            .transpose()?;
        Ok(())
    }

    #[cfg(feature = "command")]
    pub(crate) fn save_run(&mut self, cancel: &Cancel) -> Result<(), Error> {
        if let Some(capture) = self.capture.take() {
            capture.finish(cancel)?;
        }
        Ok(())
    }

    /// Transfer a record into the slot reserved by NeedsInput.
    /// # Errors
    /// Returns usage.abi for a driver protocol error. A concurrently stopped
    /// call accepts its reserved slot and reports its terminal error on read.
    pub(crate) fn send(&mut self, record: Record) -> Result<(), Error> {
        if !self.waiting {
            return Err(abi_error());
        }
        self.waiting = false;
        #[cfg(feature = "command")]
        let record = match &mut self.capture {
            Some(capture) => capture.record(record)?,
            None => record,
        };
        self.sender.0.queue.send_reserved(record)
    }
    /// Close input without waiting for any output or worker.
    pub(crate) fn end_input(&mut self) {
        self.waiting = false;
        self.sender.close();
    }
    /// Retain the token for a host's concurrent cancellation entry point.
    #[must_use]
    pub(crate) fn cancellation(&self) -> Cancel {
        self.rows.cancel.clone()
    }
    /// Whether the host cancelled the call before it ended. A call that stops
    /// itself after an error still holds that error for the reader.
    pub(crate) fn cancelled(&self) -> bool {
        self.rows.state.terminal().is_none()
            && self.rows.cancel.is_cancelled()
            && !self.rows.output.holds(Result::is_err)
    }
    fn ready(&mut self) -> Result<Option<Event>, Error> {
        if let Some(terminal) = self.rows.state.terminal() {
            return terminal
                .map(|()| Some(Event::Finished))
                .map_err(Clone::clone);
        }
        if let Some(event) = self.rows.output.try_receive() {
            return self
                .rows
                .received(event)
                .map(|row| row.map(Event::Row))
                .transpose()
                .map(|event| Some(event.unwrap_or(Event::Finished)));
        }
        if self.waiting || self.sender.0.queue.reserve() {
            self.waiting = true;
            return Ok(Some(Event::NeedsInput));
        }
        Ok(None)
    }
    /// Wait for a row, a safely reserved input slot or completion.
    /// # Errors
    /// Retains a terminal call error and returns it on every later read.
    pub(crate) fn next_event(&mut self) -> Result<Event, Error> {
        loop {
            let version = self.signal.version();
            if let Some(event) = self.ready()? {
                return Ok(event);
            }
            self.signal.wait(version, None);
        }
    }
    /// Wait at most timeout for a driver event on the calling host thread.
    /// # Errors
    /// Yields only call-level errors; record failures are Row events.
    #[cfg(any(feature = "layer", feature = "command"))]
    pub(crate) fn poll(&mut self, timeout: Duration) -> Result<Option<Event>, Error> {
        let version = self.signal.version();
        if let Some(event) = self.ready()? {
            return Ok(Some(event));
        }
        self.signal.wait(version, Some(timeout));
        self.ready()
    }
}
