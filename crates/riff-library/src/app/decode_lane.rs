//! The decode lane: one shared, pass-wide decode serialization primitive.
//!
//! V1 runs a separate Fingerprint Pass worker beside the `ReplayGain` Pass
//! worker, but only one library-wide decode may run at a time so the two
//! passes do not contend for CPU and disk. Both workers acquire this lane for
//! the duration of one pass run and release it when the run returns —
//! whether it completed, failed, or was cancelled. The workers stay
//! independent threads with their own stop and cancel flags; the lane only
//! orders their decode runs.
//!
//! The lane is a shared mutex with poison recovery, so a panicking pass never
//! wedges the other one.

use riff_persistence::sync::MutexExt;
use std::sync::{Arc, Mutex, MutexGuard};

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
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use std::time::Duration;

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
}
