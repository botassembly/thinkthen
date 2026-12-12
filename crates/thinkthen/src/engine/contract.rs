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
    /// A request a spent request allowance refused, with a failed row for each of its records.
    Refused(usize, Vec<Row>, Error),
    Producer(Result<(), Error>),
}
/// A row on its way to the sink, or the failed row of a record a spent request allowance
/// refused, which the sink gives only before a later record's row.
enum Item {
    Row(Result<Row, Error>),
    Refused(Row),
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
        // collector alone cancels, after the failure has reached the sink.
        while let Some((place, chunk)) = next_job(inbox) {
            let unasked = chunk.unasked();
            let rows = if let Some(error) = stopped.get() {
                // A request not sent because the allowance is spent is refused by it too.
                if error.code() == Code::LocalRequestLimit {
                    Err(error.clone())
                } else {
                    Ok(Vec::new())
                }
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
            let event = match rows {
                Err(error) if error.code() == Code::LocalRequestLimit => {
                    let _ = stopped.set(error.clone());
                    Event::Refused(place, unasked.rows(&error), error)
                }
                Err(error) => {
                    let _ = stopped.set(error.clone());
                    Event::Answered(place, Err(error))
                }
                rows => Event::Answered(place, rows),
            };
            if events.send(event).is_err() {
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
        let mut emitted = false;
        // The failed rows of records a spent request allowance refused, held until a later
        // record's row shows they come before an answer the caller paid for.
        let mut refused = Vec::new();
        // The spent allowance, reported after the rows of every request sent.
        let mut limited = None;
        let mut window = Window {
            rows: VecDeque::new(),
            first: 0,
            sink: |item: Item| {
                let row = match item {
                    Item::Refused(row) => {
                        refused.push(row);
                        return;
                    }
                    Item::Row(Ok(row)) => match row.outcome() {
                        Outcome::Failed { error } if !error.code().is_record() => {
                            Err(error.clone())
                        }
                        _ => Ok(row),
                    },
                    Item::Row(Err(error)) => Err(error),
                };
                match row {
                    Ok(row) if !emitted => {
                        for held in refused.drain(..) {
                            sink(Ok(held));
                        }
                        sink(Ok(row));
                    }
                    Ok(_) => {}
                    Err(error) => {
                        if !emitted {
                            emitted = true;
                            sink(Err(error));
                        }
                        self.cancel.cancel();
                    }
                }
            },
        };
        for event in output {
            let (place, items) = match event {
                Event::Queued => {
                    window.rows.push_back(None);
                    continue;
                }
                Event::Answered(place, Ok(rows)) => (
                    place,
                    rows.into_iter().map(|row| Item::Row(Ok(row))).collect(),
                ),
                // A spent request allowance stops no request already sent: a later one may
                // have taken the last of it first, and its answer is paid for. Each record
                // refused before a later record's row fails in its place, so every position
                // has its row, and the allowance is reported after the rows of every request.
                Event::Refused(place, rows, error) => {
                    failure.get_or_insert_with(|| error.clone());
                    limited.get_or_insert(error);
                    (place, rows.into_iter().map(Item::Refused).collect())
                }
                // Any other failure of the whole call, such as a refused key, is reported at
                // once and cancels what is in flight, its retries included.
                Event::Answered(place, Err(error)) => {
                    failure.get_or_insert_with(|| error.clone());
                    (window.sink)(Item::Row(Err(error)));
                    (place, Vec::new())
                }
                Event::Producer(Err(error)) => {
                    failure.get_or_insert_with(|| error.clone());
                    (window.sink)(Item::Row(Err(error)));
                    continue;
                }
                Event::Producer(Ok(())) => continue,
            };
            let before = window.first;
            window.fill(place, items);
            for _ in before..window.first {
                let _ = permit.send(());
            }
        }
        if let Some(error) = limited {
            (window.sink)(Item::Row(Err(error)));
        }
    }
}
