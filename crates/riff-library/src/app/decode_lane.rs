//! The decode lane: one shared, pass-wide decode serialization primitive.
//!
//! Separate background passes — the `ReplayGain` Pass and the Fingerprint
//! Pass — may run their own workers, but only one library-wide decode may run
//! at a time so the passes do not contend for CPU and disk. A pass acquires
//! this lane for the duration of one multi-Track run and releases it when the
//! run returns — whether it completed, failed, or was cancelled. The workers
//! stay independent threads with their own stop and cancel flags; the lane
//! only orders their decode runs. Targeted analysis never takes the lane.
//!
//! The lane is a shared mutex with poison recovery, so a panicking pass never
//! wedges the other one. Waiting is cancellable: a pass retries every 10 ms
//! and checks its stop and cancel flags between attempts, so a pass cancelled
//! or stopping while it waits returns promptly instead of waiting behind
//! another decode run.

use crate::app::WORKER_POLL;
use riff_persistence::sync::MutexExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

/// Why an interruptible wait ended without taking the decode lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneAbort {
    /// The worker's stop lever was raised while it waited.
    Stopped,
    /// The pass's cancel flag was raised while it waited.
    Cancelled,
}

/// A cloneable handle to the one decode lane shared by the library-wide
/// passes. Clones share the same underlying lock.
#[derive(Clone, Default)]
pub struct DecodeLane {
    lock: Arc<Mutex<()>>,
}

impl DecodeLane {
    /// A fresh, unheld lane. The composition root creates one and hands a
    /// clone to each pass worker.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Block until the lane is free, then hold it for the lifetime of the
    /// returned guard. Recovering from a poisoned lock keeps one panicking
    /// pass from blocking the other forever.
    pub fn acquire(&self) -> MutexGuard<'_, ()> {
        self.lock.lock_or_recover()
    }

    /// Try once to take the lane, recovering from a poisoned lock.
    fn try_acquire(&self) -> Option<MutexGuard<'_, ()>> {
        match self.lock.try_lock() {
            Ok(guard) => Some(guard),
            Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Take the lane interruptibly, run `work` under it, and release it when
    /// `work` returns. The guard is dropped before this returns, including on
    /// a panic inside `work`, so a panicking pass never wedges the lane.
    ///
    /// # Errors
    ///
    /// Returns [`LaneAbort`] when the wait ends because `stop` or `cancel`
    /// was raised, without running `work`.
    pub fn run_interruptible<T>(
        &self,
        stop: &AtomicBool,
        cancel: &AtomicBool,
        work: impl FnOnce() -> T,
    ) -> Result<T, LaneAbort> {
        let guard = self.acquire_interruptible(stop, cancel)?;
        let result = work();
        drop(guard);
        Ok(result)
    }

    /// Wait for the lane, checking `stop` and `cancel` on every 10 ms retry.
    ///
    /// Returns [`LaneAbort`] as soon as either flag is raised, so a cancelled
    /// or stopping pass does not wait behind another decode run. Poison
    /// recovery matches [`Self::acquire`].
    pub fn acquire_interruptible(
        &self,
        stop: &AtomicBool,
        cancel: &AtomicBool,
    ) -> Result<MutexGuard<'_, ()>, LaneAbort> {
        loop {
            if stop.load(Ordering::Relaxed) {
                return Err(LaneAbort::Stopped);
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(LaneAbort::Cancelled);
            }
            match self.try_acquire() {
                Some(guard) => {
                    // A stop or cancel raised in the same instant as the
                    // successful try-lock still wins: release the lane and
                    // report the abort instead of starting work.
                    if stop.load(Ordering::Relaxed) {
                        return Err(LaneAbort::Stopped);
                    }
                    if cancel.load(Ordering::Relaxed) {
                        return Err(LaneAbort::Cancelled);
                    }
                    return Ok(guard);
                }
                None => std::thread::sleep(WORKER_POLL),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    #[test]
    fn clones_share_one_lane_and_serialize_holders() {
        let lane = DecodeLane::new();
        let other = lane.clone();
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));

        let handles: Vec<_> = (0..4)
            .map(|_| {
                let lane = other.clone();
                let active = Arc::clone(&active);
                let peak = Arc::clone(&peak);
                thread::spawn(move || {
                    let _guard = lane.acquire();
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(5));
                    active.fetch_sub(1, Ordering::SeqCst);
                })
            })
            .collect();
        for handle in handles {
            handle.join().expect("worker ends");
        }
        assert_eq!(peak.load(Ordering::SeqCst), 1, "only one holder at a time");
    }

    #[test]
    fn acquire_interruptible_waits_then_takes_the_lane_when_it_frees() {
        let lane = DecodeLane::new();
        let held = lane.acquire();
        let stop = AtomicBool::new(false);
        let cancel = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel();
        let waiting = lane.clone();
        let handle = thread::spawn(move || {
            let acquired = waiting.acquire_interruptible(&stop, &cancel).is_ok();
            let _ = tx.send(acquired);
        });

        assert!(
            rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "the lane stays held while another holder has it"
        );
        drop(held);
        assert!(
            rx.recv_timeout(Duration::from_secs(1))
                .expect("the waiter takes the lane once it frees"),
            "the waiter acquired the lane"
        );
        handle.join().expect("waiter ends");
    }

    #[test]
    fn acquire_interruptible_returns_promptly_when_cancelled_while_waiting() {
        let lane = DecodeLane::new();
        let held = lane.acquire();
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let waiting = lane.clone();
        let wait_stop = Arc::clone(&stop);
        let wait_cancel = Arc::clone(&cancel);
        let handle = thread::spawn(move || {
            let aborted = waiting
                .acquire_interruptible(&wait_stop, &wait_cancel)
                .err();
            let _ = tx.send(aborted);
        });

        thread::sleep(Duration::from_millis(20));
        let cancelled_at = Instant::now();
        cancel.store(true, Ordering::Relaxed);
        let result = rx.recv_timeout(Duration::from_secs(1));
        // Release the holder before asserting so a broken blocking wait still
        // cleans up instead of leaking a thread.
        drop(held);
        handle.join().expect("waiter ends");
        assert_eq!(
            result.expect("the cancelled waiter returned without the lane"),
            Some(LaneAbort::Cancelled)
        );
        assert!(
            cancelled_at.elapsed() < Duration::from_secs(1),
            "cancellation is observed within the retry loop"
        );
    }

    #[test]
    fn acquire_interruptible_returns_promptly_when_stopped_while_waiting() {
        let lane = DecodeLane::new();
        let held = lane.acquire();
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let waiting = lane.clone();
        let wait_stop = Arc::clone(&stop);
        let wait_cancel = Arc::clone(&cancel);
        let handle = thread::spawn(move || {
            let aborted = waiting
                .acquire_interruptible(&wait_stop, &wait_cancel)
                .err();
            let _ = tx.send(aborted);
        });

        thread::sleep(Duration::from_millis(20));
        stop.store(true, Ordering::Relaxed);
        let result = rx.recv_timeout(Duration::from_secs(1));
        drop(held);
        handle.join().expect("waiter ends");
        assert_eq!(
            result.expect("the stopped waiter returned without the lane"),
            Some(LaneAbort::Stopped)
        );
    }

    #[test]
    fn poison_recovery_survives_a_panicking_holder() {
        let lane = DecodeLane::new();
        let panicker = lane.clone();
        let handle = thread::spawn(move || {
            let _held = panicker.acquire();
            panic!("poison the lane");
        });
        assert!(handle.join().is_err(), "the holder panicked");

        {
            let _recovered = lane.acquire();
        }
        let stop = AtomicBool::new(false);
        let cancel = AtomicBool::new(false);
        assert!(
            lane.acquire_interruptible(&stop, &cancel).is_ok(),
            "cancellable acquisition recovers a poisoned lane too"
        );
    }
}
