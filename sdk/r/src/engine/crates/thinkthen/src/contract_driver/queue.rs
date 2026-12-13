//! One bounded queue serves blocking and runtime-independent consumers.
use crate::retry::{CancelWake, cancelled};
use crate::{Cancel, Error};
use std::collections::VecDeque;
use std::sync::mpsc::TrySendError;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::task::Waker;
#[cfg(feature = "stream")]
use std::task::{Context, Poll};
use std::time::Duration;
#[derive(Debug)]
struct State<T> {
    items: VecDeque<T>,
    closed: bool,
    cancelled: bool,
    waker: Option<Waker>,
    reserved: usize,
}
#[derive(Debug)]
pub(super) struct Queue<T> {
    state: Mutex<State<T>>,
    ready: Condvar,
    space: Condvar,
    capacity: usize,
    signal: Mutex<Option<Arc<super::signal::Signal>>>,
}
#[derive(Debug)]
pub(super) enum Received<T> {
    Item(T),
    Closed,
    Cancelled,
}
impl<T: Send + std::fmt::Debug + 'static> Queue<T> {
    pub(super) fn new(capacity: usize, cancel: &Cancel) -> Arc<Self> {
        let queue = Arc::new(Self {
            state: Mutex::new(State {
                items: VecDeque::new(),
                closed: false,
                cancelled: false,
                waker: None,
                reserved: 0,
            }),
            ready: Condvar::new(),
            space: Condvar::new(),
            capacity,
            signal: Mutex::new(None),
        });
        cancel.listen(queue.clone());
        queue
    }
    pub(super) fn send(&self, item: T) -> Result<(), Error> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let state = self
            .space
            .wait_while(state, |s| self.full(s) && !s.closed && !s.cancelled)
            .unwrap_or_else(PoisonError::into_inner);
        if state.cancelled || state.closed {
            return Err(cancelled());
        }
        self.publish(state, item);
        Ok(())
    }
    pub(super) fn try_send(&self, item: T) -> Result<(), TrySendError<T>> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.cancelled || state.closed {
            return Err(TrySendError::Disconnected(item));
        }
        if self.full(&state) {
            return Err(TrySendError::Full(item));
        }
        self.publish(state, item);
        Ok(())
    }
    fn full(&self, state: &State<T>) -> bool {
        let occupied = state.items.len();
        let occupied = occupied + state.reserved;
        occupied >= self.capacity
    }
    fn publish(&self, mut state: MutexGuard<'_, State<T>>, item: T) {
        state.items.push_back(item);
        let waker = state.waker.take();
        drop(state);
        self.ready.notify_all();
        self.changed();
        if let Some(w) = waker {
            w.wake();
        }
    }
    /// Whether an item waiting to be received matches `wanted`.
    pub(super) fn holds(&self, wanted: impl Fn(&T) -> bool) -> bool {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.items.iter().any(wanted)
    }
    pub(super) fn try_receive(&self) -> Option<Received<T>> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.items.is_empty() && !state.closed && !state.cancelled {
            return None;
        }
        let result = Self::take(&mut state);
        drop(state);
        self.space.notify_all();
        self.changed();
        Some(result)
    }
    pub(super) fn receive(&self) -> Received<T> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut state = self
            .ready
            .wait_while(state, |s| s.items.is_empty() && !s.closed && !s.cancelled)
            .unwrap_or_else(PoisonError::into_inner);
        let result = Self::take(&mut state);
        drop(state);
        self.space.notify_all();
        self.changed();
        result
    }
    /// Wait up to `timeout` for an item. When `asked`, the wait starts only once
    /// a slot is reserved, so time before the host is asked does not count.
    pub(super) fn receive_for(&self, timeout: Duration, asked: bool) -> Option<Received<T>> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if asked {
            state = self
                .ready
                .wait_while(state, |s| {
                    s.items.is_empty() && s.reserved == 0 && !s.closed && !s.cancelled
                })
                .unwrap_or_else(PoisonError::into_inner);
        }
        let (mut state, _) = self
            .ready
            .wait_timeout_while(state, timeout, |s| {
                s.items.is_empty() && !s.closed && !s.cancelled
            })
            .unwrap_or_else(PoisonError::into_inner);
        if state.items.is_empty() && !state.closed && !state.cancelled {
            return None;
        }
        let result = Self::take(&mut state);
        drop(state);
        self.space.notify_all();
        self.changed();
        Some(result)
    }
    #[cfg(feature = "stream")]
    pub(super) fn poll(&self, cx: &mut Context<'_>) -> Poll<Received<T>> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.items.is_empty() && !state.closed && !state.cancelled {
            state.waker = Some(cx.waker().clone());
            return Poll::Pending;
        }
        let result = Self::take(&mut state);
        drop(state);
        self.space.notify_all();
        self.changed();
        Poll::Ready(result)
    }
    fn changed(&self) {
        if let Some(signal) = &*self.signal.lock().unwrap_or_else(PoisonError::into_inner) {
            signal.notify();
        }
    }
    pub(super) fn observe(&self, signal: Arc<super::signal::Signal>) {
        *self.signal.lock().unwrap_or_else(PoisonError::into_inner) = Some(signal);
    }
    pub(super) fn reserve(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.closed || state.cancelled || self.full(&state) {
            return false;
        }
        state.reserved += 1;
        drop(state);
        // A reader waiting for the host to be asked starts its idle wait now.
        self.ready.notify_all();
        true
    }
    pub(super) fn send_reserved(&self, item: T) -> Result<(), Error> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.reserved == 0 {
            return Err(super::abi_error());
        }
        // NEEDS_INPUT grants this slot until send or end_input. A concurrent
        // cancellation must leave the host free to read the original call error.
        state.reserved -= 1;
        self.publish(state, item);
        Ok(())
    }
    fn take(state: &mut State<T>) -> Received<T> {
        if let Some(item) = state.items.pop_front() {
            Received::Item(item)
        } else if state.cancelled {
            Received::Cancelled
        } else {
            Received::Closed
        }
    }
    pub(super) fn close(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.closed = true;
        let waker = state.waker.take();
        drop(state);
        self.ready.notify_all();
        self.changed();
        self.space.notify_all();
        self.changed();
        if let Some(w) = waker {
            w.wake();
        }
    }
}
impl<T: Send + std::fmt::Debug + 'static> CancelWake for Queue<T> {
    fn wake_cancel(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.cancelled = true;
        let waker = state.waker.take();
        drop(state);
        self.ready.notify_all();
        self.changed();
        self.space.notify_all();
        self.changed();
        if let Some(w) = waker {
            w.wake();
        }
    }
}
