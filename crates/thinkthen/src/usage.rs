//! Bounded cumulative accounting for one explicit client and its clones.
use crate::retry::CancelWake;
use crate::{Cancel, Code, Error};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Provider-reported tokens, with unavailable finished attempts kept explicit.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TokenUsage {
    /// Sum of known token counts; absent after arithmetic overflow.
    pub reported: Option<u64>,
    /// Finished attempts without an admitted count for this dimension.
    pub unknown_attempts: u64,
}
impl Default for TokenUsage {
    fn default() -> Self {
        Self::empty()
    }
}
impl TokenUsage {
    fn empty() -> Self {
        Self {
            reported: Some(0),
            unknown_attempts: 0,
        }
    }
    fn add(&mut self, value: Option<u64>) {
        match value {
            Some(value) => self.reported = self.reported.and_then(|sum| sum.checked_add(value)),
            None => self.unknown_attempts += 1,
        }
    }
}
/// An independent copy of cumulative client accounting, never a complete invoice.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Usage {
    /// Actual transport send attempts, including retries.
    pub attempts: u64,
    /// Fully received response bodies within the transport's bounds.
    pub responses: u64,
    /// Attempts made because a prior HTTP status was retriable.
    pub status_retries: u64,
    /// Attempts made because a connection was refused or stale.
    pub connection_retries: u64,
    /// Encoded body bytes passed to send, including retries.
    pub request_body_bytes: u64,
    /// Calls whose engine workers have not finished, including paused input.
    pub active_calls: u64,
    /// Attempts not yet finished; their tokens are still unresolved.
    pub active_attempts: u64,
    /// Observed input tokens.
    pub input_tokens: TokenUsage,
    /// Observed output tokens.
    pub output_tokens: TokenUsage,
}

/// Why a client's cumulative dollar cost is unknown (`cost: null`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CostUnknown {
    /// The running dollar total exceeded finite floating-point range.
    Overflow,
    /// At least one attempt went to a backend without a configured price.
    UnknownPrice,
    /// At least one attempt on a per-token backend lacked an admitted token count.
    UnknownTokens,
}

/// Cumulative dollar cost and why it is unknown, when any backend has a price.
#[derive(Debug, Clone, Default)]
pub(crate) struct CostReport {
    /// Dollars so far when every attempt was priced and the total is finite,
    /// `Some(None)` when unknown, or `None` when no backend has a price.
    pub(crate) cost: Option<Option<f64>>,
    /// Reasons `cost` is `null`; empty whenever `cost` is absent or known.
    pub(crate) unknown: BTreeSet<CostUnknown>,
}

#[derive(Debug, Default)]
struct State {
    usage: Usage,
    cost: CostState,
}

#[derive(Debug, Default)]
struct CostState {
    has_price: bool,
    sum: f64,
    compensation: f64,
    unknown: BTreeSet<CostUnknown>,
}

impl CostState {
    fn record_attempt(
        &mut self,
        price: Option<crate::BackendPrice>,
        tokens: (Option<u64>, Option<u64>),
    ) {
        let Some(price) = price else {
            self.unknown.insert(CostUnknown::UnknownPrice);
            return;
        };
        self.has_price = true;
        match price.attempt_cost(tokens) {
            Some(dollars) => self.add_dollars(dollars),
            None => {
                self.unknown.insert(CostUnknown::UnknownTokens);
            }
        }
    }

    fn add_dollars(&mut self, dollars: f64) {
        let next = self.sum + dollars;
        let correction = if self.sum >= dollars {
            (self.sum - next) + dollars
        } else {
            (dollars - next) + self.sum
        };
        let compensation = self.compensation + correction;
        if !(next + compensation).is_finite() {
            self.unknown.insert(CostUnknown::Overflow);
            return;
        }
        self.sum = next;
        self.compensation = compensation;
    }

    fn report(&self) -> CostReport {
        if !self.has_price {
            return CostReport::default();
        }
        if !self.unknown.is_empty() {
            return CostReport {
                cost: Some(None),
                unknown: self.unknown.clone(),
            };
        }
        CostReport {
            cost: Some(Some((self.sum + self.compensation).max(0.0))),
            unknown: BTreeSet::new(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Account {
    state: Arc<Mutex<State>>,
    lifecycle: Arc<Lifecycle>,
    limit: Option<u64>,
    transport_diagnostic: Option<fn(u64, Duration, &Error)>,
    /// The client's account, for an account of one operation's own work, which counts each
    /// of its requests and calls there too: see [`Account::for_operation`].
    client: Option<Box<Account>>,
}
#[derive(Debug, Default)]
struct Lifecycle {
    calls: Mutex<u64>,
    settled: Condvar,
    /// The threads of calls dropped while they still ran.
    dropped: Mutex<Dropped>,
}
#[derive(Debug, Default)]
struct Dropped {
    /// Each thread, and the flag of the active call it holds, if it counts in `calls`.
    workers: Vec<(JoinHandle<()>, Option<Arc<AtomicBool>>)>,
    /// The process the threads run in, once one is kept.
    process: Option<u32>,
}
impl Lifecycle {
    /// The dropped calls' threads in this process. A forked child inherits the list but
    /// none of the threads, so it forgets them and stops counting them: waiting for them,
    /// or joining them, would never end.
    fn dropped(&self) -> MutexGuard<'_, Dropped> {
        let mut dropped = self.dropped.lock().unwrap_or_else(PoisonError::into_inner);
        let process = std::process::id();
        if dropped.process.is_some_and(|parent| parent != process) {
            let workers = std::mem::take(&mut dropped.workers);
            let mut calls = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
            // A flag is cleared under this lock as its count is released, so each one
            // still set is a count no thread here will ever release.
            let counted = workers
                .iter()
                .filter_map(|(_, active)| active.as_ref())
                .filter(|active| active.swap(false, Ordering::Relaxed))
                .count();
            // Joining or detaching a thread the child does not have is undefined.
            std::mem::forget(workers);
            *calls = calls.saturating_sub(u64::try_from(counted).unwrap_or(u64::MAX));
            self.settled.notify_all();
        }
        dropped.process = Some(process);
        dropped
    }
}
/// A cancelled wait for the calls to end wakes up and looks again.
impl CancelWake for Lifecycle {
    fn wake_cancel(&self) {
        let _calls = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
        self.settled.notify_all();
    }
}
/// One call's place in the count. Its flag is set while the place is held, and is cleared
/// under the count's lock as the place is released.
#[derive(Debug)]
pub(crate) struct ActiveCall {
    lifecycle: Arc<Lifecycle>,
    held: Arc<AtomicBool>,
    /// The same call's place in the client's count, for an operation's own account.
    client: Option<Box<ActiveCall>>,
}
impl ActiveCall {
    /// The flag a forked child reads, under the count's lock, to know whether this place
    /// is still held.
    pub(crate) fn held(&self) -> Arc<AtomicBool> {
        self.held.clone()
    }
}
impl Drop for ActiveCall {
    fn drop(&mut self) {
        let mut calls = self
            .lifecycle
            .calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.held.swap(false, Ordering::Relaxed) {
            *calls -= 1;
        }
        self.lifecycle.settled.notify_all();
        drop(calls);
        // Then the call's place on the client, for an operation's own account.
        drop(self.client.take());
    }
}
#[derive(Debug, Clone, Copy)]
pub(crate) enum Reason {
    Initial,
    Status,
    Connection,
}
impl Account {
    pub(crate) fn new(limit: Option<u64>) -> Self {
        Self {
            limit,
            ..Self::default()
        }
    }
    pub(crate) const fn limit(&self) -> Option<u64> {
        self.limit
    }
    /// An account of one operation's own work on this client, such as an experiment's. Each
    /// of its requests and calls also counts on the client, under the client's request limit
    /// and prices, but its usage, and its wait for its calls to end, see only its own: the
    /// operation's own call on the client is not one it waits for, and another call open on
    /// the client neither delays it nor adds to it.
    pub(crate) fn for_operation(&self) -> Self {
        self.child(self.limit)
    }

    /// An account of one SQL statement's own work on this client: it enforces a fresh
    /// per-call request allowance while still recording usage and active calls on the
    /// connection's client.
    #[cfg(feature = "layer")]
    pub(crate) fn for_call_limit(&self, limit: Option<u64>) -> Self {
        self.child(limit)
    }

    fn child(&self, limit: Option<u64>) -> Self {
        let mut state = State::default();
        state.cost.has_price = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .cost
            .has_price;
        Self {
            state: Arc::new(Mutex::new(state)),
            lifecycle: Arc::default(),
            limit,
            transport_diagnostic: None,
            client: Some(Box::new(self.clone())),
        }
    }

    /// Note that a backend attached to this account has a configured price.
    pub(crate) fn note_price(&self, price: Option<crate::BackendPrice>) {
        if price.is_none() {
            return;
        }
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .cost
            .has_price = true;
        if let Some(client) = &self.client {
            client.note_price(price);
        }
    }

    #[cfg(feature = "command")]
    pub(crate) fn with_transport_diagnostic(&self, report: fn(u64, Duration, &Error)) -> Self {
        let mut account = self.clone();
        account.transport_diagnostic = Some(report);
        account
    }

    pub(crate) fn open_call(&self) -> Result<ActiveCall, Error> {
        let client = self.client.as_deref().map(Self::open_call).transpose()?;
        let mut calls = self
            .lifecycle
            .calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *calls = calls.checked_add(1).ok_or_else(|| {
            Error::from_contract(
                Code::LocalAccounting,
                "client active-call accounting exceeded its supported range",
            )
        })?;
        Ok(ActiveCall {
            lifecycle: self.lifecycle.clone(),
            held: Arc::new(AtomicBool::new(true)),
            client: client.map(Box::new),
        })
    }
    /// Wait until every call opened on this account has ended, or until
    /// `cancel` stops the wait.
    pub(crate) fn settle(&self, cancel: &Cancel) {
        drop(self.lifecycle.dropped());
        cancel.listen(self.lifecycle.clone());
        let calls = self
            .lifecycle
            .calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        drop(
            self.lifecycle
                .settled
                .wait_while(calls, |calls| *calls != 0 && !cancel.is_cancelled())
                .unwrap_or_else(PoisonError::into_inner),
        );
    }

    /// Keep the thread of a call dropped while it still runs, so
    /// [`Account::join_dropped`] can wait for it; `held` is the flag of the active call
    /// the thread holds, when it counts as one.
    pub(crate) fn keep_dropped(&self, worker: JoinHandle<()>, held: Option<Arc<AtomicBool>>) {
        let mut dropped = self.lifecycle.dropped();
        dropped.workers.retain(|(worker, _)| !worker.is_finished());
        dropped.workers.push((worker, held));
    }
    /// Wait for the threads of every call dropped so far while it still ran.
    pub(crate) fn join_dropped(&self) {
        let workers = std::mem::take(&mut self.lifecycle.dropped().workers);
        for (worker, _) in workers {
            let _ = worker.join();
        }
    }

    pub(crate) fn snapshot(&self) -> Usage {
        self.snapshot_with_cost().0
    }

    pub(crate) fn snapshot_with_cost(&self) -> (Usage, CostReport) {
        drop(self.lifecycle.dropped());
        let calls = self
            .lifecycle
            .calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut usage = state.usage;
        usage.active_calls = *calls;
        (usage, state.cost.report())
    }

    pub(crate) fn begin(
        &self,
        bytes: usize,
        reason: Reason,
        price: Option<crate::BackendPrice>,
    ) -> Result<Attempt, Error> {
        let overflow = || {
            Error::from_contract(
                Code::LocalAccounting,
                "client usage accounting exceeded its supported range; no further request was sent",
            )
        };
        let body_bytes = u64::try_from(bytes).map_err(|_| overflow())?;
        let attempt_number = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if self
                .limit
                .is_some_and(|limit| state.usage.attempts >= limit)
            {
                return Err(Error::from_contract(
                    Code::LocalRequestLimit,
                    "the client request allowance is exhausted; work is incomplete and no further request was sent",
                ));
            }
            let mut next = state.usage;
            next.attempts = next.attempts.checked_add(1).ok_or_else(overflow)?;
            next.request_body_bytes = next
                .request_body_bytes
                .checked_add(body_bytes)
                .ok_or_else(overflow)?;
            next.active_attempts = next.active_attempts.checked_add(1).ok_or_else(overflow)?;
            match reason {
                Reason::Initial => {}
                Reason::Status => {
                    next.status_retries =
                        next.status_retries.checked_add(1).ok_or_else(overflow)?;
                }
                Reason::Connection => {
                    next.connection_retries = next
                        .connection_retries
                        .checked_add(1)
                        .ok_or_else(overflow)?;
                }
            }
            state.usage = next;
            next.attempts
        };
        let client = match self
            .client
            .as_deref()
            .map(|client| client.begin(bytes, reason, price))
            .transpose()
        {
            Ok(client) => client,
            Err(error) => {
                // Roll back this account's reservation if the parent client refused.
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                state.usage.attempts = state.usage.attempts.saturating_sub(1);
                state.usage.request_body_bytes =
                    state.usage.request_body_bytes.saturating_sub(body_bytes);
                state.usage.active_attempts = state.usage.active_attempts.saturating_sub(1);
                match reason {
                    Reason::Initial => {}
                    Reason::Status => {
                        state.usage.status_retries = state.usage.status_retries.saturating_sub(1);
                    }
                    Reason::Connection => {
                        state.usage.connection_retries =
                            state.usage.connection_retries.saturating_sub(1);
                    }
                }
                return Err(error);
            }
        };
        Ok(Attempt {
            account: self.clone(),
            client: client.map(Box::new),
            price,
            tokens: (None, None),
            response: false,
            started: self
                .transport_diagnostic
                .map(|_| (attempt_number, Instant::now())),
        })
    }
}
#[derive(Debug)]
pub(crate) struct Attempt {
    account: Account,
    /// The same attempt on the client's account, for an operation's own account.
    client: Option<Box<Attempt>>,
    price: Option<crate::BackendPrice>,
    tokens: (Option<u64>, Option<u64>),
    response: bool,
    started: Option<(u64, Instant)>,
}
impl Attempt {
    pub(crate) fn transport_failure(&self, error: &Error) {
        // The client numbers the attempts it reports.
        if let Some(client) = &self.client {
            client.transport_failure(error);
        }
        if let Some(report) = self.account.transport_diagnostic
            && let Some((number, start)) = self.started
        {
            report(number, start.elapsed(), error);
        }
    }

    pub(crate) fn response(&mut self, body: &[u8], complete: bool) {
        self.response = complete;
        // Both supported decisions protocols report these fields. Parse optional
        // metadata independently of answers and independently per dimension.
        #[derive(Deserialize)]
        struct Envelope {
            usage: Option<Box<serde_json::value::RawValue>>,
        }
        #[derive(Deserialize)]
        struct Tokens {
            input_tokens: Option<Box<serde_json::value::RawValue>>,
            output_tokens: Option<Box<serde_json::value::RawValue>>,
        }
        if let Some(tokens) = serde_json::from_slice::<Envelope>(body)
            .ok()
            .and_then(|envelope| envelope.usage)
            .and_then(|raw| serde_json::from_str::<Tokens>(raw.get()).ok())
        {
            let count = |raw: Option<Box<serde_json::value::RawValue>>| {
                raw.and_then(|raw| serde_json::from_str::<u64>(raw.get()).ok())
            };
            self.tokens = (count(tokens.input_tokens), count(tokens.output_tokens));
        }
        if let Some(client) = &mut self.client {
            client.response = self.response;
            client.tokens = self.tokens;
        }
    }
}
impl Drop for Attempt {
    fn drop(&mut self) {
        let mut state = self
            .account
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.usage.active_attempts -= 1;
        state.usage.responses += u64::from(self.response);
        state.usage.input_tokens.add(self.tokens.0);
        state.usage.output_tokens.add(self.tokens.1);
        state.cost.record_attempt(self.price, self.tokens);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A count at the top of its range refuses to grow, with
    /// `local.accounting`, before another request is sent or call opened. No
    /// caller can make that many, so only a count set here reaches it.
    #[test]
    fn a_full_count_refuses_another_request_and_another_call() {
        let account = Account::default();
        account.state.lock().unwrap().usage.request_body_bytes = u64::MAX;
        let refused = account.begin(1, Reason::Initial, None).err();
        assert_eq!(
            refused.map(|error| error.code()),
            Some(Code::LocalAccounting)
        );
        *account.lifecycle.calls.lock().unwrap() = u64::MAX;
        let refused = account.open_call().err();
        assert_eq!(
            refused.map(|error| error.code()),
            Some(Code::LocalAccounting)
        );
    }
}
