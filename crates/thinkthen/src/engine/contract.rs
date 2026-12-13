//! Canonical calls drain results independently of an input owner.
use super::*;
use crate::Code;
use std::sync::OnceLock;
use std::sync::mpsc::SyncSender;

#[derive(Debug)]
pub(crate) enum RecordEvent<T> {
    Record(T),
    Flush,
}
impl<T> RecordEvent<T> {
    pub(crate) fn map<U>(self, f: impl FnOnce(T) -> U) -> RecordEvent<U> {
        match self {
            Self::Record(value) => RecordEvent::Record(f(value)),
            Self::Flush => RecordEvent::Flush,
        }
    }
}
#[derive(Debug)]
enum Event {
    Queued,
    Answered(usize, Result<Vec<Row>, Error>),
    Producer(Result<(), Error>),
}
/// The refusal of a row whose record a spent request allowance left unfinished.
fn refusal(row: &Row) -> Option<&Error> {
    match row.outcome() {
        Outcome::Failed { error } if error.code() == Code::LocalRequestLimit => Some(error),
        _ => None,
    }
}
fn fault() -> Error {
    Error::from_contract(Code::InternalBug, "the call worker failed")
}
/// What the producer owns for one call.
struct Input<'a, F: Function> {
    question: Arc<F>,
    url: &'a str,
    identity: String,
    jobs: SyncSender<(usize, Chunk<F>)>,
    permits: Receiver<()>,
    /// The failure of the whole call, once one has stopped it.
    stopped: &'a OnceLock<Error>,
}
impl Engine {
    /// Answer `records` on this client's kept threads, handing rows to `sink` on the
    /// caller's thread. The work those threads are given owns what it uses.
    #[expect(clippy::expect_used, reason = "the permit queue is new and unshared")]
    pub(crate) fn call_parallel<F: Function>(
        &self,
        question: Arc<F>,
        records: impl Iterator<Item = RecordEvent<Record>> + Send + 'static,
        mut sink: impl FnMut(Result<Row, Error>),
        identity: String,
    ) -> Result<(), Error> {
        let engine = Arc::new(self.clone());
        let url: Arc<str> = self.backend.url().into();
        let (jobs, inbox) = sync_channel(WORKERS);
        let inbox = Arc::new(Mutex::new(inbox));
        let (events, output) = sync_channel(WORKERS);
        let stopped = Arc::new(OnceLock::new());
        let (permit, permits) = sync_channel(REORDER_WINDOW);
        for _ in 0..REORDER_WINDOW {
            permit.send(()).expect("fresh permit queue");
        }
        // Nothing is sent: each thread returns its `busy`, which is dropped when the
        // thread is free again, and `free` disconnects after the last of them.
        let (busy, free) = sync_channel::<()>(0);
        let started = (0..WORKERS)
            .try_for_each(|_| {
                let (engine, inbox, url) = (engine.clone(), inbox.clone(), url.clone());
                let (stopped, events, busy) = (stopped.clone(), events.clone(), busy.clone());
                self.threads.run(move || {
                    engine.work(&inbox, &url, &stopped, &events);
                    busy
                })
            })
            .and_then(|()| {
                let (engine, url, stopped) = (engine.clone(), url.clone(), stopped.clone());
                let (events, busy) = (events.clone(), busy.clone());
                self.threads.run(move || {
                    let input = Input {
                        question,
                        url: &url,
                        identity,
                        jobs,
                        permits,
                        stopped: &stopped,
                    };
                    engine.produce(input, records, &events);
                    busy
                })
            });
        drop((events, busy));
        let mut failure = None;
        let collected = started.is_ok()
            && std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.collect(output, &permit, &mut sink, &mut failure);
            }))
            .is_ok();
        if !collected {
            failure.get_or_insert_with(fault);
            self.cancel.cancel();
            // Free a producer blocked on either queue, so it can end.
            drop(permit);
            while next_job(&inbox).is_some() {}
        }
        // The next call finds every thread of this one free.
        let _ = free.recv();
        failure.map_or_else(|| self.cancel.complete(Ok(())), Err)
    }
    /// Send requests until no more will come.
    fn work<F: Function>(
        &self,
        inbox: &Mutex<Receiver<(usize, Chunk<F>)>>,
        url: &str,
        stopped: &OnceLock<Error>,
        events: &SyncSender<Event>,
    ) {
        // After a whole-call failure no worker sends a request, but each keeps
        // taking work, so a producer waiting on a full queue always ends. The
        // collector alone cancels, after the failure has reached the sink. A spent
        // request allowance is asked anyway: it refuses each request without sending it,
        // and its records fail as any refused record does.
        while let Some((place, chunk)) = next_job(inbox) {
            let rows = if stopped
                .get()
                .is_some_and(|error| error.code() != Code::LocalRequestLimit)
            {
                Ok(Vec::new())
            } else {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.answer(
                        chunk,
                        url,
                        if place == 0 {
                            BatchStage::First
                        } else {
                            BatchStage::Later
                        },
                    )
                }))
                .map_err(|_| fault())
                .and_then(std::convert::identity)
            };
            // A refused record, like any other failure of the whole call, stops the producer
            // reading input.
            let failure = match &rows {
                Ok(rows) => rows.iter().find_map(refusal),
                Err(error) => Some(error),
            };
            if let Some(error) = failure {
                let _ = stopped.set(error.clone());
            }
            if events.send(Event::Answered(place, rows)).is_err() {
                break;
            }
        }
    }
    /// Pack the input owner's records into requests for the workers.
    fn produce<F: Function>(
        &self,
        input: Input<'_, F>,
        records: impl Iterator<Item = RecordEvent<Record>>,
        events: &SyncSender<Event>,
    ) {
        let Input {
            question,
            url,
            identity,
            jobs,
            permits,
            stopped,
        } = input;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut packer = Packer::new(
                question,
                self.backend.wire_adapter(),
                url,
                self.backend.model(),
                self.batch.get(),
                self.backend.limits(),
                identity,
            );
            // Reserve space before asking the input owner for another batch.
            permits.recv().map_err(|_| fault())?;
            let mut place = 0;
            let mut send = |chunk| -> Result<(), Error> {
                self.cancel.complete(Ok(()))?;
                events.send(Event::Queued).map_err(|_| fault())?;
                jobs.send((place, chunk)).map_err(|_| fault())?;
                place += 1;
                permits.recv().map_err(|_| fault())?;
                Ok(())
            };
            for record in records {
                self.cancel.complete(Ok(()))?;
                // After a whole-call failure no further request is sent, so no more of the
                // input is read.
                if stopped.get().is_some() {
                    return Ok(());
                }
                let chunk = match record {
                    RecordEvent::Record(record) => packer.push(record),
                    RecordEvent::Flush => packer.flush(),
                };
                if let Some(chunk) = chunk {
                    send(chunk)?;
                }
                if let Some(chunk) = packer.flush_full() {
                    send(chunk)?;
                }
            }
            if let Some(chunk) = packer.finish() {
                send(chunk)?;
            }
            Ok(())
        }))
        .unwrap_or_else(|_| Err(fault()));
        let _ = events.send(Event::Producer(result));
    }
    /// Hand rows to `sink` in input order, returning a permit for each request handed on.
    fn collect(
        &self,
        output: Receiver<Event>,
        permit: &SyncSender<()>,
        sink: &mut impl FnMut(Result<Row, Error>),
        failure: &mut Option<Error>,
    ) {
        let mut window = Window::default();
        let mut caller = Caller {
            sink,
            failure,
            cancel: &self.cancel,
            refused: Vec::new(),
            limited: None,
        };
        for event in output {
            let (place, rows) = match event {
                Event::Queued => {
                    window.rows.push_back(None);
                    continue;
                }
                Event::Answered(place, Ok(rows)) => (place, rows),
                // Any other failure of the whole call, such as a refused key, is reported at
                // once and cancels what is in flight, its retries included.
                Event::Answered(place, Err(error)) => {
                    caller.fail(error);
                    (place, Vec::new())
                }
                Event::Producer(Err(error)) => {
                    caller.fail(error);
                    continue;
                }
                Event::Producer(Ok(())) => continue,
            };
            let (rows, handed) = window.fill(place, rows);
            for _ in 0..handed {
                let _ = permit.send(());
            }
            rows.into_iter().for_each(|row| caller.row(row));
            // No request sent after the allowance is spent can be answered, so once every
            // request sent before has its rows, the call's rows are final: the refusal ends
            // it then, without waiting for the input owner's next record.
            if window.rows.is_empty()
                && let Some(error) = caller.limited.take()
            {
                caller.fail(error);
            }
        }
    }
}
/// What the caller is given of a call: its rows in input order, then at most one error.
struct Caller<'a, S> {
    sink: &'a mut S,
    /// The error the caller was given, once it was.
    failure: &'a mut Option<Error>,
    cancel: &'a Cancel,
    /// Failed rows of records a spent request allowance left unfinished, held until a later
    /// record's row shows they come before a row the caller is given.
    refused: Vec<Row>,
    /// The spent allowance, once a row shows it.
    limited: Option<Error>,
}
impl<S: FnMut(Result<Row, Error>)> Caller<'_, S> {
    fn row(&mut self, row: Row) {
        if self.failure.is_some() {
            return;
        }
        if let Some(error) = refusal(&row) {
            self.limited.get_or_insert_with(|| error.clone());
            self.refused.push(row);
            return;
        }
        if let Outcome::Failed { error } = row.outcome()
            && !error.code().is_record()
        {
            self.fail(error.clone());
            return;
        }
        for held in self.refused.drain(..) {
            (self.sink)(Ok(held));
        }
        (self.sink)(Ok(row));
    }
    /// End the call with `error`, unless it has already ended, and cancel what is left.
    fn fail(&mut self, error: Error) {
        if self.failure.is_none() {
            (self.sink)(Err(error.clone()));
            *self.failure = Some(error);
        }
        self.cancel.cancel();
    }
}
