//! The engine: it packs records into requests, sends them on a pool of
//! workers and hands rows back in input order. A client keeps the threads its
//! calls ran on and gives them to its next calls.

use std::collections::VecDeque;
use std::fmt;
use std::sync::mpsc::{Receiver, sync_channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use crate::core::{
    Chunk, Function, NextRound, Outcome, Packer, Record, Request, RequestAnswers, Row,
};

use crate::backend::Backend;
use crate::batch::Batch;
use crate::transport;
use crate::{Cancel, Error, RetryPolicy};
mod contract;
#[cfg(test)]
mod contract_tests;
mod limits;
mod threads;
#[cfg(test)]
mod threads_tests;
pub(crate) use contract::{DistinctRecord, RecordEvent};
use limits::{REORDER_WINDOW, WORKERS};

enum BatchStage {
    First,
    Later,
}

#[derive(Clone, Copy)]
enum FirstBatch4xx {
    FailCall,
    RecordError,
}

enum Split {
    Allowed,
    Spent,
}

/// Runs questions against one backend.
#[non_exhaustive]
#[derive(Clone)]
pub struct Engine {
    backend: Backend,
    pub(crate) table: Arc<crate::BackendTable>,
    pub(crate) account: crate::usage::Account,
    batch: Batch,
    agent: Arc<OnceLock<transport::Agent>>,
    policy: RetryPolicy,
    pub(crate) cancel: Cancel,
    pub(crate) name: Option<String>,
    pub(crate) threads: Arc<threads::Threads>,
    /// Whether calls may ask only this engine's backend, as a client a host
    /// opened for other people's requests may.
    pub(crate) own_backend_only: bool,
    /// Whether governed per-record ask caps apply by default (SQL hosts, serving mode, routines).
    pub(crate) governed: bool,
    /// Whether an all-refused first batch with a 4xx ends the call or stays per-record.
    first_batch_4xx: FirstBatch4xx,
    /// Live key and retained-byte limits for stateless deduplication.
    pub(crate) distinct_limits: crate::core::DistinctLimits,
    /// The key source this client's settings were resolved with, so a route
    /// to another configured backend reads that backend's key from it too.
    pub(crate) variables: Variables,
}

/// Where a client reads its backends' keys and settings variables.
pub(crate) type Variables = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

impl Engine {
    /// Copy cumulative usage for this client and its clones, including unresolved attempts.
    #[must_use]
    pub fn usage(&self) -> crate::Usage {
        self.account.snapshot()
    }

    /// Wait for all calls opened so far to settle, then copy usage.
    /// Call only after stopping owned producers and preventing new calls.
    /// This does not cancel calls and is not an ordinary usage getter.
    #[must_use]
    pub fn settled_usage(&self) -> crate::Usage {
        self.account.settle(&crate::Cancel::default());
        self.usage()
    }

    /// This client for one operation's own work, such as an experiment's: its usage and
    /// settled usage count only the work done through it and its clones, while every request
    /// still counts on the client, under the client's request limit.
    pub(crate) fn for_operation(&self) -> Self {
        Self {
            account: self.account.for_operation(),
            ..self.clone()
        }
    }

    /// This client for one SQL call, carrying a fresh per-call request limit so a second
    /// SQL statement on the same connection starts with a full allowance.
    #[cfg(feature = "layer")]
    pub(crate) fn with_fresh_request_limit(&self, limit: Option<u64>) -> Self {
        Self {
            account: self.account.for_call_limit(limit),
            ..self.clone()
        }
    }

    /// Wait for the thread of every call of this client's that was dropped while it still
    /// ran, as [`OperationCall::count_for`](crate::OperationCall::count_for) says. Freeing a
    /// client calls this, so no such thread outlives it.
    pub fn join_dropped_calls(&self) {
        self.account.join_dropped();
    }

    /// Read the resolved route and policy without retaining or exposing credentials.
    #[must_use]
    pub fn resolved_settings(&self) -> crate::Settings {
        crate::Settings::resolved(
            &self.backend,
            self.table.clone(),
            self.batch,
            self.policy.into(),
            self.account.limit(),
        )
    }
    /// The batch setting, for engines that should send the same way.
    pub(crate) const fn batch_setting(&self) -> Batch {
        self.batch
    }
    /// The retry policy, for engines that should send the same way.
    pub(crate) fn retry_setting(&self) -> crate::Retry {
        self.policy.into()
    }
    /// The locally configured price for this backend, in US dollars.
    #[must_use]
    pub fn backend_price(&self) -> Option<crate::BackendPrice> {
        self.backend.price()
    }

    /// An engine that sends to `backend` at the default batch.
    #[must_use]
    pub(crate) fn new(backend: Backend, table: Arc<crate::BackendTable>) -> Self {
        let policy = RetryPolicy::default();
        Self {
            policy,
            account: crate::usage::Account::default(),
            cancel: Cancel::default(),
            backend,
            table,
            batch: Batch::default(),
            agent: Arc::new(OnceLock::new()),
            name: None,
            threads: Arc::default(),
            own_backend_only: false,
            governed: false,
            first_batch_4xx: FirstBatch4xx::FailCall,
            distinct_limits: crate::core::DistinctLimits::default(),
            variables: Arc::new(|name: &str| std::env::var(name).ok()),
        }
    }

    /// Read `THINKTHEN_BACKEND`, the selected backend's key variable (such as
    /// `THINKTHEN_API_KEY`) and `THINKTHEN_BATCH` from the environment.
    /// With no backend set, use the local configuration's default or System One.
    ///
    /// ```no_run
    /// let engine = thinkthen::Engine::from_env()?;
    /// # Ok::<(), thinkthen::Error>(())
    /// ```
    /// # Errors
    /// Returns `usage.backend` for an unknown backend name, or the shared URL,
    /// credential or batch error.
    pub fn from_env() -> Result<Self, Error> {
        crate::Settings::default()
            .environment_request_limit(std::env::var("THINKTHEN_MAX_REQUESTS").ok())?
            .engine(|name| std::env::var(name).ok())
    }

    /// Give this engine's typed calls an execution name, which every row's
    /// [`Source::name`](crate::results::Source::name) reports.
    /// # Errors
    /// Returns `usage.name` for a blank name or one containing U+0000.
    pub fn named(self, name: impl Into<String>) -> Result<Self, Error> {
        Ok(Self {
            name: Some(crate::contract_request::admit_name(name.into())?),
            ..self
        })
    }

    /// This engine with `batch` records to a request.
    #[must_use]
    pub(crate) fn batch(self, batch: Batch) -> Self {
        Self { batch, ..self }
    }

    /// Set retry limits and the timeout for each attempt.
    #[must_use]
    pub(crate) fn retry_policy(self, policy: RetryPolicy) -> Self {
        Self {
            policy,
            agent: Arc::new(OnceLock::new()),
            ..self
        }
    }

    /// Attach a shared cancellation signal to this engine's calls.
    #[must_use]
    pub fn cancel(self, cancel: Cancel) -> Self {
        Self { cancel, ..self }
    }

    /// This engine, kept to its own backend: a call that would ask another is refused.
    pub(crate) fn own_backend_only(self) -> Self {
        Self {
            own_backend_only: true,
            ..self
        }
    }

    /// This engine with a signal of the call's own: cancelling the call leaves the engine's
    /// signal alone, and the engine's signal reaches the call.
    pub(crate) fn for_call(&self) -> Self {
        self.clone().cancel(self.cancel.child())
    }
    /// This engine for a later step of a multi-step routine, where an all-refused
    /// first-batch 4xx (such as 400 or 429) stays a per-record step failure instead of
    /// aborting earlier paid answers. Auth failures (401/403) still abort at send.
    pub(crate) fn for_later_step(&self) -> Self {
        Self {
            first_batch_4xx: FirstBatch4xx::RecordError,
            ..self.clone()
        }
    }
    pub(crate) fn backend(&self) -> &Backend {
        &self.backend
    }
    pub(crate) fn batch_size(&self) -> usize {
        self.batch.get().get()
    }
    fn answer<F: Function>(
        &self,
        chunk: Chunk<F>,
        url: &str,
        stage: BatchStage,
    ) -> Result<Vec<Row>, Error> {
        let replies = chunk
            .requests()
            .into_iter()
            .map(|request| self.send(request, url, Split::Allowed))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        if matches!(stage, BatchStage::First)
            && matches!(self.first_batch_4xx, FirstBatch4xx::FailCall)
            && replies.iter().all(|reply| reply.failure().is_some())
            && let Some(error) = replies
                .iter()
                .filter_map(RequestAnswers::failure)
                .find(|error| {
                    error
                        .http_status()
                        .is_some_and(|status| (400..500).contains(&status))
                })
        {
            return Err(error.clone());
        }
        chunk
            .advance(replies, url, self.batch.get())
            .into_iter()
            .map(|round| match round {
                NextRound::Ready(rows) => Ok(rows),
                NextRound::Pending(chunk) => self.answer(chunk, url, BatchStage::Later),
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|rounds| rounds.into_iter().flatten().collect())
    }

    fn send(
        &self,
        request: Request<'_>,
        url: &str,
        split: Split,
    ) -> Result<Vec<RequestAnswers>, Error> {
        let Some(remote) = self.backend.remote() else {
            return Ok(vec![if self.cancel.is_cancelled() {
                request.answered(Err(transport::Refused::cancelled().error))
            } else {
                request.stub_answer()
            }]);
        };
        let reply = transport::post(
            self.agent.get_or_init(|| agent(self.policy)),
            remote,
            self.backend.backend_name(),
            url,
            transport::Payload {
                body: &request.body(),
                image_header: request.image_header(),
            },
            self.policy,
            &self.cancel,
            &self.account,
        );
        // A spent request allowance refuses only this request, as its failed reply: the
        // batch's records already answered keep their answers.
        match reply {
            Err(refused) if refused.error.code() == crate::Code::LocalAccounting => {
                Err(refused.error)
            }
            Err(refused) if matches!(refused.error.http_status(), Some(401 | 403)) => {
                Err(refused.error)
            }
            Err(refused) if refused.too_large && matches!(split, Split::Allowed) => {
                if let Some((left, right)) = request.split() {
                    let mut answers = self.send(left, url, Split::Spent)?;
                    answers.extend(self.send(right, url, Split::Spent)?);
                    Ok(answers)
                } else {
                    Ok(vec![request.answered(Err(refused.error))])
                }
            }
            reply => Ok(vec![
                request.answered(reply.map_err(|refused| refused.error)),
            ]),
        }
    }
}

fn agent(policy: RetryPolicy) -> transport::Agent {
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .max_idle_connections(WORKERS)
        .max_idle_connections_per_host(WORKERS)
        .timeout_global(Some(policy.attempt_timeout))
        .build();
    transport::agent(config)
}

/// The next request to send, or `None` once no more will come.
fn next_job<F: Function>(inbox: &Mutex<Receiver<(usize, Chunk<F>)>>) -> Option<(usize, Chunk<F>)> {
    inbox
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .recv()
        .ok()
}

/// Requests sent and not yet handed on, in input order.
#[derive(Default)]
struct Window {
    rows: VecDeque<Option<Vec<Row>>>,
    first: usize,
}

impl Window {
    /// Hold the rows of request `place`, then take the rows of every finished request at
    /// the front, in input order, and how many requests they were.
    #[expect(
        clippy::expect_used,
        reason = "a request is queued before its answer; a panic here ends the call as a fault"
    )]
    fn fill(&mut self, place: usize, rows: Vec<Row>) -> (Vec<Row>, usize) {
        let slot = self
            .rows
            .get_mut(place - self.first)
            .expect("an answered request is in the window");
        *slot = Some(rows);
        let mut ready = Vec::new();
        let before = self.first;
        while let Some(rows) = self.rows.front_mut().and_then(Option::take) {
            self.rows.pop_front();
            self.first += 1;
            ready.extend(rows);
        }
        (ready, self.first - before)
    }
}

impl fmt::Debug for Engine {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Engine")
            .field("backend", &self.backend)
            .field("batch", &self.batch)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}
