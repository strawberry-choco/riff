//! Shared channel framing for the background app-layer services (ADR 0006).
//!
//! Every background service in `crate::app` is a pair of halves wired over
//! unbounded crossbeam channels: a front end the UI holds ([`WorkerChannel`]:
//! submit intent, poll settled outcomes) and a blocking worker side
//! ([`WorkerEndpoint`]: receive a request, publish an outcome). This module is
//! the one place that names that contract:
//!
//! - [`WorkerChannel::submit`] is fire-and-forget: a send fails only when the
//!   worker half is gone (shutting down), and the request is dropped.
//! - [`WorkerChannel::poll`] is non-blocking: `try_recv().ok()`, `None` when
//!   nothing has settled yet.
//! - [`WorkerEndpoint::serve`] is the poll-slice loop framing: the receive
//!   waits up to the given slice so a raised stop flag is observed while the
//!   worker is idle, and a disconnected front end ends the loop. The worker's
//!   per-service body stays in the service.
//!
//! Per-service extras (Fingerprint's clear channel, Fidelity's submit guard,
//! `FidelityInspect`'s bounded wake and latest-wins coalescing) stay beside the
//! shared type on each service.

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The outcome side of a worker pair, as the worker holds it: publish an
/// outcome, ignored when the front end is gone.
pub struct OutcomeSender<Res> {
    outcome_tx: Sender<Res>,
}

/// The outcome side of a worker pair, as the front end holds it: drain one
/// settled outcome, non-blocking.
pub struct OutcomeReceiver<Res> {
    outcome_rx: Receiver<Res>,
}

/// Wire one [`OutcomeSender`]/[`OutcomeReceiver`] pair over a fresh unbounded
/// channel.
#[must_use]
pub fn outcome_pair<Res>() -> (OutcomeSender<Res>, OutcomeReceiver<Res>) {
    let (outcome_tx, outcome_rx) = unbounded();
    (OutcomeSender { outcome_tx }, OutcomeReceiver { outcome_rx })
}

impl<Res> OutcomeSender<Res> {
    /// Publish one outcome. A send fails only when the front end is gone
    /// (shutting down); dropping the outcome mirrors every other
    /// fire-and-forget sender.
    pub fn publish(&self, outcome: Res) {
        let _ = self.outcome_tx.send(outcome);
    }
}

impl<Res> OutcomeReceiver<Res> {
    /// Drain at most one settled outcome, oldest first. Non-blocking: `None`
    /// means nothing has finished yet.
    pub fn poll(&self) -> Option<Res> {
        self.outcome_rx.try_recv().ok()
    }
}

// The handles clone cheaply over the same channel, like crossbeam's own.
impl<Res> Clone for OutcomeSender<Res> {
    fn clone(&self) -> Self {
        Self {
            outcome_tx: self.outcome_tx.clone(),
        }
    }
}

impl<Res> Clone for OutcomeReceiver<Res> {
    fn clone(&self) -> Self {
        Self {
            outcome_rx: self.outcome_rx.clone(),
        }
    }
}

/// The front end of a background worker pair: what the UI holds (boxed as
/// the service's port trait). Submits intent and polls outcomes; never
/// blocks.
pub struct WorkerChannel<Req, Res> {
    request_tx: Sender<Req>,
    outcomes: OutcomeReceiver<Res>,
}

/// The blocking half of a background worker pair: receives requests and
/// publishes outcomes. Spawns nothing; the composition root runs the worker
/// on its dedicated thread.
pub struct WorkerEndpoint<Req, Res> {
    request_rx: Receiver<Req>,
    outcomes: OutcomeSender<Res>,
}

/// Wire a matched ([`WorkerChannel`], [`WorkerEndpoint`]) pair over fresh
/// unbounded channels.
#[must_use]
pub fn worker_channel<Req, Res>() -> (WorkerChannel<Req, Res>, WorkerEndpoint<Req, Res>) {
    let (request_tx, request_rx) = unbounded();
    let (outcomes, outcome_receiver) = outcome_pair();
    (
        WorkerChannel {
            request_tx,
            outcomes: outcome_receiver,
        },
        WorkerEndpoint {
            request_rx,
            outcomes,
        },
    )
}

impl<Req, Res> Clone for WorkerEndpoint<Req, Res> {
    fn clone(&self) -> Self {
        Self {
            request_rx: self.request_rx.clone(),
            outcomes: self.outcomes.clone(),
        }
    }
}

impl<Req, Res> Clone for WorkerChannel<Req, Res> {
    fn clone(&self) -> Self {
        Self {
            request_tx: self.request_tx.clone(),
            outcomes: self.outcomes.clone(),
        }
    }
}

impl<Req, Res> WorkerChannel<Req, Res> {
    /// Enqueue one request for the worker. Never blocks. A send fails only
    /// when the worker half is gone (shutting down); the request is dropped.
    pub fn submit(&self, request: Req) {
        let _ = self.request_tx.send(request);
    }

    /// Like [`Self::submit`], reporting whether the worker half is still
    /// there. For front ends that track queued work and must undo their
    /// bookkeeping when a send fails during shutdown.
    pub fn submit_checked(&self, request: Req) -> bool {
        self.request_tx.send(request).is_ok()
    }

    /// Drain at most one settled outcome, oldest first. Non-blocking: `None`
    /// means nothing has finished yet.
    pub fn poll(&self) -> Option<Res> {
        self.outcomes.poll()
    }
}

/// What one poll-slice receive from the request channel yielded.
pub enum Received<Req> {
    /// One submitted request.
    Request(Req),
    /// Nothing arrived within the poll slice; the caller re-checks its stop
    /// flag and polls again.
    Idle,
    /// Every front-end sender is gone; the worker ends.
    Closed,
}

/// What a worker's per-request handler tells the shared loop to do next.
pub enum Workflow<Res> {
    /// Publish this outcome, then keep serving.
    Emit(Res),
    /// Publish nothing, keep serving.
    Continue,
    /// End the worker loop now (after any cleanup the handler did).
    Stop,
}

impl<Req, Res> WorkerEndpoint<Req, Res> {
    /// Publish one outcome. Ignored when the front end is gone.
    pub fn publish(&self, outcome: Res) {
        self.outcomes.publish(outcome);
    }

    /// Take one already-queued request without waiting. For worker bodies
    /// that drive the channel themselves (Fingerprint's queue-coalescing
    /// loop).
    pub fn try_request(&self) -> Option<Req> {
        self.request_rx.try_recv().ok()
    }

    /// Wait up to `poll_slice` for the next request.
    pub fn receive(&self, poll_slice: Duration) -> Received<Req> {
        match self.request_rx.recv_timeout(poll_slice) {
            Ok(request) => Received::Request(request),
            Err(RecvTimeoutError::Timeout) => Received::Idle,
            Err(RecvTimeoutError::Disconnected) => Received::Closed,
        }
    }

    /// The shared worker loop framing: serve requests until `stop` is raised
    /// or the front end disconnects.
    ///
    /// The receive waits up to `poll_slice` so a raised stop flag is observed
    /// while the worker is idle. A raised stop is checked before each receive;
    /// a request that has already arrived is still handed to `handle` (a
    /// handler that wants to refuse work when stop wins returns
    /// [`Workflow::Stop`]).
    pub fn serve<F>(&self, stop: &AtomicBool, poll_slice: Duration, mut handle: F)
    where
        F: FnMut(Req) -> Workflow<Res>,
    {
        while !stop.load(Ordering::Relaxed) {
            match self.receive(poll_slice) {
                Received::Request(request) => match handle(request) {
                    Workflow::Emit(outcome) => self.publish(outcome),
                    Workflow::Continue => {}
                    Workflow::Stop => break,
                },
                Received::Idle => {}
                Received::Closed => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::thread;
    use std::time::Instant;

    #[test]
    fn send_after_worker_drop_is_ignored_and_poll_when_empty_is_none() {
        let (channel, endpoint) = worker_channel::<u32, u32>();
        assert!(channel.poll().is_none(), "an idle channel settles nothing");
        drop(endpoint);
        // The worker half is gone; submitting must not panic.
        channel.submit(7);
        assert!(channel.poll().is_none());
    }

    #[test]
    fn submit_and_poll_carry_one_request_and_its_outcome() {
        let (channel, endpoint) = worker_channel::<u32, u32>();
        channel.submit(21);
        let stop = AtomicBool::new(false);
        let mut served = Vec::new();
        endpoint.serve(&stop, Duration::from_millis(1), |request| {
            served.push(request);
            stop.store(true, Ordering::Relaxed);
            Workflow::Emit(request * 2)
        });
        assert_eq!(served, vec![21]);
        assert_eq!(channel.poll(), Some(42));
        assert_eq!(channel.poll(), None);
    }

    #[test]
    fn stop_while_idle_joins_cleanly_within_a_poll_slice() {
        let (channel, endpoint) = worker_channel::<u32, u32>();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            endpoint.serve(&worker_stop, Duration::from_millis(10), |request| {
                Workflow::Emit(request)
            });
        });
        thread::sleep(Duration::from_millis(25));
        let started = Instant::now();
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("the idle worker ends cleanly");
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "idle stop took {:?}, longer than a poll window plus scheduling",
            started.elapsed()
        );
        assert!(channel.poll().is_none());
    }

    #[test]
    fn a_disconnected_front_end_ends_the_worker_on_its_next_receive() {
        let (channel, endpoint) = worker_channel::<u32, u32>();
        drop(channel);
        let stop = AtomicBool::new(false);
        endpoint.serve(&stop, Duration::from_millis(1), |request| {
            Workflow::Emit(request)
        });
    }
}
