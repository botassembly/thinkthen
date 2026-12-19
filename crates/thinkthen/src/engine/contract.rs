//! Canonical calls drain results independently of an input owner.
use super::*;
use crate::Code;
use crate::core::{Distinct, DistinctCache, DistinctKey, DistinctOverflow};
use crate::retry::CancelWake;
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::mpsc::SyncSender;
use std::sync::{Condvar, OnceLock};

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

/// One prepared record plus its optional canonical dedup key and live byte estimate.
#[derive(Debug)]
pub(crate) struct DistinctRecord {
    pub(crate) record: Record,
    pub(crate) key: Option<DistinctKey>,
    pub(crate) retained_bytes: usize,
}

#[derive(Debug)]
enum Event {
    Queued,
    Answered(usize, Result<Vec<Row>, Error>),
    Producer(Result<(), Error>),
}

#[derive(Debug)]
enum DistinctEvent {
    Order(Vec<OrderEntry>),
    Answered(usize, Result<Vec<Row>, Error>),
    Producer(Result<(), Error>),
}

#[derive(Debug)]
enum OrderEntry {
    FromChunk {
        place: usize,
        key: Option<DistinctKey>,
        bytes: usize,
    },
    Cached {
        id: crate::core::record::Id,
        outcome: Arc<Outcome>,
        bytes: usize,
    },
    Waiter {
        record: Record,
        id: crate::core::record::Id,
        key: DistinctKey,
        bytes: usize,
    },
    Overflow(DistinctOverflow),
}

/// Shared synchronization between producer and collector during a `--distinct` call.
#[derive(Debug)]
struct DistinctCoordinator {
    state: Mutex<DistinctState>,
    changed: Condvar,
}

#[derive(Debug)]
struct DistinctState {
    cache: DistinctCache,
    in_flight: HashMap<DistinctKey, usize>,
    waiters: usize,
    buffered_bytes: usize,
    stopped: bool,
}

impl DistinctCoordinator {
    fn new(mode: Distinct, limits: crate::core::DistinctLimits) -> Self {
        Self {
            state: Mutex::new(DistinctState {
                cache: DistinctCache::new(mode, limits),
                in_flight: HashMap::new(),
                waiters: 0,
                buffered_bytes: 0,
                stopped: false,
            }),
            changed: Condvar::new(),
        }
    }

    fn stop(&self) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stopped = true;
        self.changed.notify_all();
    }
}

impl CancelWake for DistinctCoordinator {
    fn wake_cancel(&self) {
        self.stop();
    }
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
    limits: crate::core::Limits,
    jobs: SyncSender<(usize, Chunk<F>)>,
    permits: Receiver<()>,
    /// The failure of the whole call, once one has stopped it.
    stopped: &'a OnceLock<Error>,
}
struct DistinctInput<'a, F: Function> {
    question: Arc<F>,
    url: &'a str,
    identity: String,
    limits: crate::core::Limits,
    mode: Distinct,
    jobs: SyncSender<(usize, Chunk<F>)>,
    permits: Receiver<()>,
    stopped: &'a OnceLock<Error>,
    coordinator: &'a DistinctCoordinator,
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
        max_asks_per_record: Option<NonZeroUsize>,
    ) -> Result<(), Error> {
        let engine = Arc::new(self.clone());
        let url: Arc<str> = self.backend.url().into();
        let limits = self
            .backend
            .limits()
            .with_max_asks_per_record(max_asks_per_record);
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
                        limits,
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

    /// Answer `records` with whole-call stateless deduplication, flushing any partial
    /// pending batch before pausing on waiter backpressure, never caching or fanning out
    /// any failure (including nested `annotate` failures), and bounding live retained bytes.
    #[expect(clippy::expect_used, reason = "the permit queue is new and unshared")]
    pub(crate) fn call_parallel_distinct<F: Function>(
        &self,
        question: Arc<F>,
        records: impl Iterator<Item = RecordEvent<DistinctRecord>> + Send + 'static,
        mut sink: impl FnMut(Result<Row, Error>),
        identity: String,
        max_asks_per_record: Option<NonZeroUsize>,
        mode: Distinct,
    ) -> Result<(), Error> {
        let engine = Arc::new(self.clone());
        let url: Arc<str> = self.backend.url().into();
        let limits = self
            .backend
            .limits()
            .with_max_asks_per_record(max_asks_per_record);
        let (jobs, inbox) = sync_channel(WORKERS);
        let inbox = Arc::new(Mutex::new(inbox));
        let (events, output) = sync_channel(WORKERS);
        let stopped = Arc::new(OnceLock::new());
        let coordinator = Arc::new(DistinctCoordinator::new(mode, self.distinct_limits));
        self.cancel.listen(coordinator.clone());
        let (permit, permits) = sync_channel(REORDER_WINDOW);
        for _ in 0..REORDER_WINDOW {
            permit.send(()).expect("fresh permit queue");
        }
        let (busy, free) = sync_channel::<()>(0);
        let producer_question = question.clone();
        let producer_identity = identity.clone();
        let started = (0..WORKERS)
            .try_for_each(|_| {
                let (engine, inbox, url) = (engine.clone(), inbox.clone(), url.clone());
                let (stopped, events, busy) = (stopped.clone(), events.clone(), busy.clone());
                let coordinator = coordinator.clone();
                self.threads.run(move || {
                    engine.work_distinct(&inbox, &url, &stopped, &coordinator, &events);
                    busy
                })
            })
            .and_then(|()| {
                let (engine, url, stopped) = (engine.clone(), url.clone(), stopped.clone());
                let (events, busy, coordinator) =
                    (events.clone(), busy.clone(), coordinator.clone());
                self.threads.run(move || {
                    let input = DistinctInput {
                        question: producer_question,
                        url: &url,
                        identity: producer_identity,
                        limits,
                        mode,
                        jobs,
                        permits,
                        stopped: &stopped,
                        coordinator: &coordinator,
                    };
                    engine.produce_distinct(input, records, &events);
                    busy
                })
            });
        drop((events, busy));
        let mut failure = None;
        let collected = started.is_ok()
            && std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.collect_distinct(
                    &question,
                    &url,
                    &identity,
                    limits,
                    output,
                    &permit,
                    &stopped,
                    &coordinator,
                    &mut sink,
                    &mut failure,
                );
            }))
            .is_ok();
        coordinator.stop();
        if !collected {
            failure.get_or_insert_with(fault);
            self.cancel.cancel();
            drop(permit);
            while next_job(&inbox).is_some() {}
        } else if failure.is_some() {
            drop(permit);
            while next_job(&inbox).is_some() {}
        }
        let _ = free.recv();
        failure.map_or_else(|| self.cancel.complete(Ok(())), Err)
    }

    /// Evaluate a single fallback record directly when a leader failed (never fanning out
    /// the failed leader's outcome to duplicate waiters).
    fn evaluate_single<F: Function>(
        &self,
        question: &Arc<F>,
        url: &str,
        identity: &str,
        limits: crate::core::Limits,
        record: Record,
    ) -> Result<Row, Error> {
        let mut packer = Packer::new(
            question.clone(),
            self.backend.wire_adapter(),
            url,
            self.backend.model(),
            NonZeroUsize::MIN,
            limits,
            identity.to_owned(),
        );
        let chunk = packer
            .push(record)
            .or_else(|| packer.finish())
            .ok_or_else(fault)?;
        let mut rows = self.answer(chunk, url, BatchStage::Later)?;
        rows.pop().ok_or_else(fault)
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

    fn work_distinct<F: Function>(
        &self,
        inbox: &Mutex<Receiver<(usize, Chunk<F>)>>,
        url: &str,
        stopped: &OnceLock<Error>,
        coordinator: &DistinctCoordinator,
        events: &SyncSender<DistinctEvent>,
    ) {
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
            let failure = match &rows {
                Ok(rows) => rows.iter().find_map(refusal),
                Err(error) => Some(error),
            };
            if let Some(error) = failure {
                let _ = stopped.set(error.clone());
                coordinator.stop();
            }
            if events.send(DistinctEvent::Answered(place, rows)).is_err() {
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
            limits,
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
                limits,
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

    /// Pack unique leader records into requests while deduplicating cache hits and
    /// in-flight duplicates; flushes any partial batch before pausing on waiter backpressure.
    fn produce_distinct<F: Function>(
        &self,
        input: DistinctInput<'_, F>,
        records: impl Iterator<Item = RecordEvent<DistinctRecord>>,
        events: &SyncSender<DistinctEvent>,
    ) {
        let DistinctInput {
            question,
            url,
            identity,
            limits,
            mode,
            jobs,
            permits,
            stopped,
            coordinator,
        } = input;
        let waiter_pause_count = self.batch.get().get().max(64);
        let waiter_pause_bytes = (self.distinct_limits.max_bytes.get() / 4).max(1);
        let cached_flush_count = self.batch.get().get().max(1);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut packer = Packer::new(
                question,
                self.backend.wire_adapter(),
                url,
                self.backend.model(),
                self.batch.get(),
                limits,
                identity,
            );
            let mut place = 0usize;
            let mut position = 0usize;
            let mut pending_orders: Vec<OrderEntry> = Vec::new();
            let send_orders = |orders: &mut Vec<OrderEntry>| -> Result<(), Error> {
                if !orders.is_empty() {
                    self.cancel.complete(Ok(()))?;
                    events
                        .send(DistinctEvent::Order(std::mem::take(orders)))
                        .map_err(|_| fault())?;
                }
                Ok(())
            };
            let dispatch_chunk = |chunk: Chunk<F>,
                                  orders: &mut Vec<OrderEntry>,
                                  place: &mut usize|
             -> Result<(), Error> {
                self.cancel.complete(Ok(()))?;
                permits.recv().map_err(|_| fault())?;
                self.cancel.complete(Ok(()))?;
                send_orders(orders)?;
                jobs.send((*place, chunk)).map_err(|_| fault())?;
                *place += 1;
                Ok(())
            };
            let flush_all = |packer: &mut Packer<F>,
                             orders: &mut Vec<OrderEntry>,
                             place: &mut usize|
             -> Result<(), Error> {
                if let Some(chunk) = packer.flush() {
                    dispatch_chunk(chunk, orders, place)?;
                } else {
                    send_orders(orders)?;
                }
                Ok(())
            };
            let drain_in_flight = |packer: &mut Packer<F>,
                                   orders: &mut Vec<OrderEntry>,
                                   place: &mut usize|
             -> Result<(), Error> {
                flush_all(packer, orders, place)?;
                let mut state = coordinator
                    .state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                while (state.waiters > 0 || !state.in_flight.is_empty() || state.buffered_bytes > 0)
                    && !state.stopped
                    && stopped.get().is_none()
                    && !self.cancel.is_cancelled()
                {
                    state = coordinator
                        .changed
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                Ok(())
            };
            let pause_if_backpressured = |packer: &mut Packer<F>,
                                          orders: &mut Vec<OrderEntry>,
                                          place: &mut usize|
             -> Result<(), Error> {
                let needs_pause = {
                    let state = coordinator
                        .state
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    state.waiters >= waiter_pause_count
                        || state.buffered_bytes >= waiter_pause_bytes
                        || state.cache.bytes().saturating_add(state.buffered_bytes)
                            >= state.cache.max_bytes()
                };
                if !needs_pause {
                    return Ok(());
                }
                // Flush any partial pending batch and waiter orders BEFORE pausing reads
                // so head-of-line duplicates can never deadlock waiting on their own leader.
                flush_all(packer, orders, place)?;
                let mut state = coordinator
                    .state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                while (state.waiters >= waiter_pause_count
                    || state.buffered_bytes >= waiter_pause_bytes
                    || state.cache.bytes().saturating_add(state.buffered_bytes)
                        >= state.cache.max_bytes())
                    && (state.waiters > 0
                        || !state.in_flight.is_empty()
                        || state.buffered_bytes > 0)
                    && !state.stopped
                    && stopped.get().is_none()
                    && !self.cancel.is_cancelled()
                {
                    state = coordinator
                        .changed
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                Ok(())
            };

            for event in records {
                self.cancel.complete(Ok(()))?;
                if stopped.get().is_some()
                    || coordinator
                        .state
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .stopped
                {
                    return Ok(());
                }
                let item = match event {
                    RecordEvent::Record(item) => item,
                    RecordEvent::Flush => {
                        flush_all(&mut packer, &mut pending_orders, &mut place)?;
                        continue;
                    }
                };
                position += 1;
                let id = item
                    .record
                    .id
                    .clone()
                    .unwrap_or(crate::core::record::Id::position(position));
                let Some(key) = item.key else {
                    loop {
                        let needs_drain = {
                            let mut state = coordinator
                                .state
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner);
                            if state.stopped
                                || stopped.get().is_some()
                                || self.cancel.is_cancelled()
                            {
                                return Ok(());
                            }
                            if matches!(mode, Distinct::Exact)
                                && state
                                    .cache
                                    .bytes()
                                    .saturating_add(state.buffered_bytes)
                                    .saturating_add(item.retained_bytes)
                                    > state.cache.max_bytes()
                                && (!state.in_flight.is_empty() || state.buffered_bytes > 0)
                            {
                                true
                            } else {
                                state.buffered_bytes =
                                    state.buffered_bytes.saturating_add(item.retained_bytes);
                                let buffered = state.buffered_bytes;
                                state.cache.evict_for_budget(buffered);
                                false
                            }
                        };
                        if needs_drain {
                            drain_in_flight(&mut packer, &mut pending_orders, &mut place)?;
                        } else {
                            break;
                        }
                    }
                    if let Some(closed) = packer.push(item.record) {
                        dispatch_chunk(closed, &mut pending_orders, &mut place)?;
                    }
                    pending_orders.push(OrderEntry::FromChunk {
                        place,
                        key: None,
                        bytes: item.retained_bytes,
                    });
                    if let Some(full) = packer.flush_full() {
                        dispatch_chunk(full, &mut pending_orders, &mut place)?;
                    }
                    pause_if_backpressured(&mut packer, &mut pending_orders, &mut place)?;
                    continue;
                };

                loop {
                    enum Action {
                        Cached(Arc<Outcome>),
                        Waiter,
                        Leader,
                        DrainAndRecheck,
                        Overflow(DistinctOverflow),
                        Stopped,
                    }
                    let action = {
                        let mut state = coordinator
                            .state
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner);
                        if state.stopped || stopped.get().is_some() || self.cancel.is_cancelled() {
                            Action::Stopped
                        } else if let Some(outcome) = state.cache.get(&key) {
                            if matches!(mode, Distinct::Exact)
                                && state
                                    .cache
                                    .bytes()
                                    .saturating_add(state.buffered_bytes)
                                    .saturating_add(item.retained_bytes)
                                    > state.cache.max_bytes()
                                && (!state.in_flight.is_empty() || state.buffered_bytes > 0)
                            {
                                Action::DrainAndRecheck
                            } else {
                                state.buffered_bytes =
                                    state.buffered_bytes.saturating_add(item.retained_bytes);
                                let buffered = state.buffered_bytes;
                                state.cache.evict_for_budget(buffered);
                                Action::Cached(outcome)
                            }
                        } else if state.in_flight.contains_key(&key) {
                            if matches!(mode, Distinct::Exact)
                                && state
                                    .cache
                                    .bytes()
                                    .saturating_add(state.buffered_bytes)
                                    .saturating_add(item.retained_bytes)
                                    > state.cache.max_bytes()
                            {
                                Action::DrainAndRecheck
                            } else {
                                state.waiters += 1;
                                state.buffered_bytes =
                                    state.buffered_bytes.saturating_add(item.retained_bytes);
                                let buffered = state.buffered_bytes;
                                state.cache.evict_for_budget(buffered);
                                Action::Waiter
                            }
                        } else if matches!(mode, Distinct::Exact)
                            && (state.cache.len().saturating_add(state.in_flight.len())
                                >= state.cache.max_keys()
                                || state
                                    .cache
                                    .bytes()
                                    .saturating_add(state.buffered_bytes)
                                    .saturating_add(item.retained_bytes)
                                    > state.cache.max_bytes())
                        {
                            if !state.in_flight.is_empty() || state.buffered_bytes > 0 {
                                Action::DrainAndRecheck
                            } else if state.cache.len() >= state.cache.max_keys() {
                                Action::Overflow(DistinctOverflow::Keys {
                                    limit: state.cache.max_keys(),
                                    observed_keys: state.cache.len(),
                                    observed_bytes: state.cache.bytes(),
                                })
                            } else {
                                Action::Overflow(DistinctOverflow::Bytes {
                                    limit: state.cache.max_bytes(),
                                    observed_keys: state.cache.len(),
                                    observed_bytes: state
                                        .cache
                                        .bytes()
                                        .saturating_add(item.retained_bytes),
                                })
                            }
                        } else {
                            *state.in_flight.entry(key).or_insert(0) += 1;
                            state.buffered_bytes =
                                state.buffered_bytes.saturating_add(item.retained_bytes);
                            let buffered = state.buffered_bytes;
                            state.cache.evict_for_budget(buffered);
                            Action::Leader
                        }
                    };
                    match action {
                        Action::Stopped => return Ok(()),
                        Action::DrainAndRecheck => {
                            drain_in_flight(&mut packer, &mut pending_orders, &mut place)?;
                        }
                        Action::Overflow(overflow) => {
                            pending_orders.push(OrderEntry::Overflow(overflow));
                            flush_all(&mut packer, &mut pending_orders, &mut place)?;
                            return Ok(());
                        }
                        Action::Cached(outcome) => {
                            pending_orders.push(OrderEntry::Cached {
                                id,
                                outcome,
                                bytes: item.retained_bytes,
                            });
                            if packer.is_empty() && pending_orders.len() >= cached_flush_count {
                                send_orders(&mut pending_orders)?;
                            }
                            pause_if_backpressured(&mut packer, &mut pending_orders, &mut place)?;
                            break;
                        }
                        Action::Waiter => {
                            pending_orders.push(OrderEntry::Waiter {
                                record: item.record,
                                id,
                                key,
                                bytes: item.retained_bytes,
                            });
                            pause_if_backpressured(&mut packer, &mut pending_orders, &mut place)?;
                            break;
                        }
                        Action::Leader => {
                            if let Some(closed) = packer.push(item.record) {
                                dispatch_chunk(closed, &mut pending_orders, &mut place)?;
                            }
                            pending_orders.push(OrderEntry::FromChunk {
                                place,
                                key: Some(key),
                                bytes: item.retained_bytes,
                            });
                            if let Some(full) = packer.flush_full() {
                                dispatch_chunk(full, &mut pending_orders, &mut place)?;
                            }
                            pause_if_backpressured(&mut packer, &mut pending_orders, &mut place)?;
                            break;
                        }
                    }
                }
            }
            flush_all(&mut packer, &mut pending_orders, &mut place)?;
            Ok(())
        }))
        .unwrap_or_else(|_| Err(fault()));
        let _ = events.send(DistinctEvent::Producer(result));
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
            emitted: 0,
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

    #[expect(
        clippy::too_many_arguments,
        reason = "internal collector threads shared call state without dynamic allocation"
    )]
    fn collect_distinct<F: Function>(
        &self,
        question: &Arc<F>,
        url: &str,
        identity: &str,
        limits: crate::core::Limits,
        output: Receiver<DistinctEvent>,
        permit: &SyncSender<()>,
        stopped: &OnceLock<Error>,
        coordinator: &DistinctCoordinator,
        sink: &mut impl FnMut(Result<Row, Error>),
        failure: &mut Option<Error>,
    ) {
        let mut order_queue: VecDeque<OrderEntry> = VecDeque::new();
        let mut completed_chunks: HashMap<usize, VecDeque<Row>> = HashMap::new();
        let mut caller = Caller {
            sink,
            failure,
            cancel: &self.cancel,
            refused: Vec::new(),
            limited: None,
            emitted: 0,
        };
        for event in output {
            match event {
                DistinctEvent::Order(entries) => order_queue.extend(entries),
                DistinctEvent::Answered(place, Ok(rows)) => {
                    completed_chunks.insert(place, VecDeque::from(rows));
                }
                DistinctEvent::Answered(_place, Err(error)) => {
                    let _ = stopped.set(error.clone());
                    coordinator.stop();
                    caller.fail(error);
                    return;
                }
                DistinctEvent::Producer(Err(error)) => {
                    let _ = stopped.set(error.clone());
                    coordinator.stop();
                    caller.fail(error);
                    return;
                }
                DistinctEvent::Producer(Ok(())) => {}
            }
            while let Some(front) = order_queue.front() {
                if caller.failure.is_some() {
                    coordinator.stop();
                    return;
                }
                match front {
                    OrderEntry::FromChunk { place, .. } => {
                        if !completed_chunks.contains_key(place) {
                            break;
                        }
                        let Some(OrderEntry::FromChunk { place, key, bytes }) =
                            order_queue.pop_front()
                        else {
                            break;
                        };
                        let row = completed_chunks
                            .get_mut(&place)
                            .and_then(VecDeque::pop_front);
                        if completed_chunks.get(&place).is_some_and(VecDeque::is_empty) {
                            completed_chunks.remove(&place);
                            let _ = permit.send(());
                        }
                        let Some(row) = row else {
                            let error = stopped.get().cloned().unwrap_or_else(fault);
                            let _ = stopped.set(error.clone());
                            coordinator.stop();
                            caller.fail(error);
                            return;
                        };
                        let cache_overflow = {
                            let mut state = coordinator
                                .state
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner);
                            state.buffered_bytes = state.buffered_bytes.saturating_sub(bytes);
                            let overflow = if let Some(key) = key {
                                if let Some(count) = state.in_flight.get_mut(&key) {
                                    *count = count.saturating_sub(1);
                                    if *count == 0 {
                                        state.in_flight.remove(&key);
                                    }
                                }
                                // Never cache any outcome containing a failure anywhere inside it.
                                if !row.outcome().has_failure() {
                                    let buffered = state.buffered_bytes;
                                    state
                                        .cache
                                        .insert(key, Arc::new(row.outcome().clone()), buffered)
                                        .err()
                                } else {
                                    None
                                }
                            } else {
                                None
                            };
                            coordinator.changed.notify_all();
                            overflow
                        };
                        caller.row(row);
                        if let Some(error) = caller.failure.as_ref() {
                            let _ = stopped.set(error.clone());
                            coordinator.stop();
                            return;
                        }
                        if let Some(overflow) = cache_overflow {
                            let error = overflow.into_error(caller.emitted);
                            let _ = stopped.set(error.clone());
                            coordinator.stop();
                            caller.fail(error);
                            return;
                        }
                    }
                    OrderEntry::Cached { .. } => {
                        let Some(OrderEntry::Cached { id, outcome, bytes }) =
                            order_queue.pop_front()
                        else {
                            break;
                        };
                        {
                            let mut state = coordinator
                                .state
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner);
                            state.buffered_bytes = state.buffered_bytes.saturating_sub(bytes);
                            coordinator.changed.notify_all();
                        }
                        caller.row(Row::new(id, (*outcome).clone()));
                        if let Some(error) = caller.failure.as_ref() {
                            let _ = stopped.set(error.clone());
                            coordinator.stop();
                            return;
                        }
                    }
                    OrderEntry::Waiter { .. } => {
                        let Some(OrderEntry::Waiter {
                            record,
                            id,
                            key,
                            bytes,
                        }) = order_queue.pop_front()
                        else {
                            break;
                        };
                        let cached = {
                            let mut state = coordinator
                                .state
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner);
                            let outcome = state.cache.get(&key);
                            state.waiters = state.waiters.saturating_sub(1);
                            state.buffered_bytes = state.buffered_bytes.saturating_sub(bytes);
                            coordinator.changed.notify_all();
                            outcome
                        };
                        if let Some(outcome) = cached {
                            caller.row(Row::new(id, (*outcome).clone()));
                            if let Some(error) = caller.failure.as_ref() {
                                let _ = stopped.set(error.clone());
                                coordinator.stop();
                                return;
                            }
                            continue;
                        }
                        // The leader failed (or had an inner annotate failure), so never fan out
                        // that failure: evaluate this waiter independently.
                        match self.evaluate_single(question, url, identity, limits, record) {
                            Ok(row) => {
                                let cache_overflow = if !row.outcome().has_failure() {
                                    let mut state = coordinator
                                        .state
                                        .lock()
                                        .unwrap_or_else(PoisonError::into_inner);
                                    let buffered = state.buffered_bytes;
                                    let overflow = state
                                        .cache
                                        .insert(key, Arc::new(row.outcome().clone()), buffered)
                                        .err();
                                    coordinator.changed.notify_all();
                                    overflow
                                } else {
                                    None
                                };
                                caller.row(row);
                                if let Some(error) = caller.failure.as_ref() {
                                    let _ = stopped.set(error.clone());
                                    coordinator.stop();
                                    return;
                                }
                                if let Some(overflow) = cache_overflow {
                                    let error = overflow.into_error(caller.emitted);
                                    let _ = stopped.set(error.clone());
                                    coordinator.stop();
                                    caller.fail(error);
                                    return;
                                }
                            }
                            Err(error) => {
                                let _ = stopped.set(error.clone());
                                coordinator.stop();
                                caller.fail(error);
                                return;
                            }
                        }
                    }
                    OrderEntry::Overflow(_) => {
                        let Some(OrderEntry::Overflow(overflow)) = order_queue.pop_front() else {
                            break;
                        };
                        let error = overflow.into_error(caller.emitted);
                        let _ = stopped.set(error.clone());
                        coordinator.stop();
                        caller.fail(error);
                        return;
                    }
                }
            }
            if order_queue.is_empty()
                && completed_chunks.is_empty()
                && let Some(error) = caller.limited.take()
            {
                let _ = stopped.set(error.clone());
                coordinator.stop();
                caller.fail(error);
                return;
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
    /// Number of rows already handed to `sink`.
    emitted: u64,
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
            self.emitted = self.emitted.saturating_add(1);
        }
        (self.sink)(Ok(row));
        self.emitted = self.emitted.saturating_add(1);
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
