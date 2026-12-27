//! Live background-load coordinator: samples the system on a fixed tick,
//! smooths the reading with an EWMA, and feeds the one shared [`WorkBudget`].
//!
//! A [`LoadCoordinator`] owns the live [`LoadProfile`], the latest
//! EWMA-smoothed [`LoadSample`], a cloneable handle to the shared
//! [`WorkBudget`], and the [`LoadMonitor`] it samples. The monitor worker
//! ([`spawn_load_monitor_worker`]) ticks it once per [`LOAD_TICK_INTERVAL`]
//! in production; tests call [`LoadCoordinator::tick`] directly with a fake
//! monitor rather than sleeping for the policy.
//!
//! Each tick:
//!
//! 1. samples the monitor, catching a panic as zero pressure so a broken
//!    metric can never stall background work or take down the worker;
//! 2. clamps the reading through [`LoadSample::new`], so an out-of-range or
//!    non-finite adapter reading cannot poison the EWMA;
//! 3. smooths each metric `alpha * raw + (1 - alpha) * previous` from a
//!    zero-pressure start (the EWMA damps a single busy spike so work is not
//!    stopped by one noisy sample, and resumes as pressure decays);
//! 4. hands the smoothed sample to the shared budget. The budget's policy
//!    takes the maximum of the three smoothed metrics, so the coordinator
//!    never needs its own threshold.
//!
//! Profile changes are published by the Preferences frame-end commit only
//! after the scalar row saves: [`LoadCoordinator::set_profile`] updates the
//! live profile and the shared budget immediately, waking every permit
//! waiter, and the worker's next tick samples under the new profile.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use riff_library::app::work_budget::{LoadProfile, LoadSample, WorkBudget};
use riff_library::infra::ports::LoadMonitor;

use crate::app::MutexExt;
use crate::app::WORKER_POLL;

/// The weight of the newest raw reading in each metric's EWMA:
/// `smoothed = 0.3 * raw + 0.7 * previous`.
///
/// A single sample moves the smoothed pressure by at most 30% of the gap to
/// the raw reading, so one busy sampling window does not pause background
/// work and the pressure decays back as load drops.
pub const LOAD_EWMA_ALPHA: f32 = 0.3;

/// How often the production monitor worker ticks the coordinator.
pub const LOAD_TICK_INTERVAL: Duration = Duration::from_secs(1);

/// The coordinator's mutable state: the live profile and the smoothed sample.
#[derive(Debug, Clone, Copy)]
struct CoordinatorState {
    /// The live Background load profile.
    profile: LoadProfile,
    /// The EWMA-smoothed sample from the last tick, starting at zero.
    smoothed: LoadSample,
}

/// Cloneable live load coordinator over one shared [`WorkBudget`].
///
/// Clones share the same state, monitor, and budget handle, so the monitor
/// worker, the Preferences handle, and any test hold peers of one
/// coordinator rather than copies that could drift apart.
#[derive(Clone)]
pub struct LoadCoordinator {
    budget: WorkBudget,
    monitor: Arc<dyn LoadMonitor>,
    state: Arc<Mutex<CoordinatorState>>,
}

impl LoadCoordinator {
    /// Build a coordinator over `budget` and `monitor`, seeded at `profile`.
    ///
    /// Seeding sets the shared budget's profile immediately, so a budget
    /// created before any worker thread starts is already at the listener's
    /// persisted profile when those workers first take a permit. The EWMA
    /// starts from zero pressure.
    #[must_use]
    pub fn new(budget: WorkBudget, monitor: Arc<dyn LoadMonitor>, profile: LoadProfile) -> Self {
        budget.set_profile(profile);
        Self {
            budget,
            monitor,
            state: Arc::new(Mutex::new(CoordinatorState {
                profile,
                smoothed: LoadSample::ZERO,
            })),
        }
    }

    /// Take one reading, smooth it, and publish it to the shared budget.
    ///
    /// A monitor panic is caught and that tick reads as zero pressure, so
    /// background work keeps running and the worker thread survives. An
    /// out-of-range or non-finite metric is clamped by [`LoadSample::new`]
    /// before smoothing. The smoothed sample reaches the budget, whose
    /// profile policy takes the maximum of the three metrics.
    pub fn tick(&self) {
        let raw = catch_unwind(AssertUnwindSafe(|| self.monitor.sample())).unwrap_or_else(|_| {
            tracing::warn!(
                "The load monitor panicked while sampling; treating this tick as zero pressure"
            );
            LoadSample::ZERO
        });
        // Clamp before smoothing so a misbehaving monitor reading cannot
        // push the EWMA (or the budget) out of the 0..=1 pressure range.
        let raw = LoadSample::new(raw.cpu, raw.io, raw.memory);
        let smoothed = {
            let mut state = self.state.lock_or_recover();
            let previous = state.smoothed;
            let next = LoadSample::new(
                smooth(raw.cpu, previous.cpu),
                smooth(raw.io, previous.io),
                smooth(raw.memory, previous.memory),
            );
            state.smoothed = next;
            next
        };
        self.budget.set_sample(smoothed);
    }

    /// Replace the live profile and update the shared budget immediately.
    ///
    /// Called after a successful Settings save (or hydration seeding), so a
    /// profile change reaches the running workers without restarting any of
    /// them; lowering the ceiling never revokes a held permit.
    pub fn set_profile(&self, profile: LoadProfile) {
        {
            let mut state = self.state.lock_or_recover();
            state.profile = profile;
        }
        self.budget.set_profile(profile);
    }

    /// The live Background load profile.
    #[must_use]
    pub fn profile(&self) -> LoadProfile {
        self.state.lock_or_recover().profile
    }

    /// The shared work budget this coordinator feeds.
    #[must_use]
    pub fn budget(&self) -> &WorkBudget {
        &self.budget
    }

    /// The EWMA-smoothed sample published by the last tick (zero before the
    /// first tick).
    #[must_use]
    pub fn smoothed_sample(&self) -> LoadSample {
        self.state.lock_or_recover().smoothed
    }
}

/// One EWMA step for one metric: `alpha * raw + (1 - alpha) * previous`.
fn smooth(raw: f32, previous: f32) -> f32 {
    LOAD_EWMA_ALPHA * raw + (1.0 - LOAD_EWMA_ALPHA) * previous
}

/// Spawn the monitor worker: tick `coordinator` every `tick_interval` until
/// `stop` is raised, then return so the caller can join the handle.
///
/// The wait between ticks sleeps in [`WORKER_POLL`] slices and re-checks the
/// stop lever before every slice, so shutdown joins promptly instead of
/// waiting out a full tick interval. The worker owns no channel and no
/// session lock; its only effect is the coordinator tick.
#[must_use]
pub fn spawn_load_monitor_worker(
    coordinator: LoadCoordinator,
    stop: Arc<AtomicBool>,
    tick_interval: Duration,
) -> JoinHandle<()> {
    // At least one poll slice between ticks, so a zero interval cannot spin
    // the thread on back-to-back samples.
    let interval = tick_interval.max(WORKER_POLL);
    thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            coordinator.tick();
            let mut waited = Duration::ZERO;
            while waited < interval && !stop.load(Ordering::Relaxed) {
                let remaining = interval.saturating_sub(waited);
                let slice = WORKER_POLL.min(remaining);
                if slice.is_zero() {
                    break;
                }
                thread::sleep(slice);
                waited += slice;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{LOAD_EWMA_ALPHA, LoadCoordinator, spawn_load_monitor_worker};
    use riff_library::app::work_budget::{LoadProfile, LoadSample, WorkBudget};
    use riff_library::infra::ports::LoadMonitor;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    /// A monitor whose readings are scripted in advance; once the script is
    /// drained it reports zero pressure.
    struct FakeMonitor {
        samples: Mutex<VecDeque<LoadSample>>,
    }

    impl FakeMonitor {
        fn new(samples: impl IntoIterator<Item = LoadSample>) -> Self {
            Self {
                samples: Mutex::new(samples.into_iter().collect()),
            }
        }
    }

    impl LoadMonitor for FakeMonitor {
        fn sample(&self) -> LoadSample {
            self.samples
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(LoadSample::ZERO)
        }
    }

    /// A monitor that panics on every sample.
    struct PanickingMonitor;

    impl LoadMonitor for PanickingMonitor {
        fn sample(&self) -> LoadSample {
            panic!("the load monitor exploded");
        }
    }

    /// A monitor that counts its samples and reports zero pressure.
    struct CountingMonitor {
        calls: Arc<AtomicUsize>,
    }

    impl LoadMonitor for CountingMonitor {
        fn sample(&self) -> LoadSample {
            self.calls.fetch_add(1, Ordering::SeqCst);
            LoadSample::ZERO
        }
    }

    /// Balanced over 8 logical cores: ceiling `floor(8 / 2) = 4` permits.
    fn balanced_eight_cores() -> WorkBudget {
        WorkBudget::with_cores(LoadProfile::Balanced, 8)
    }

    #[test]
    fn new_seeds_the_budget_and_state_with_the_profile() {
        let budget = WorkBudget::with_cores(LoadProfile::Light, 4);
        let coordinator = LoadCoordinator::new(
            budget.clone(),
            Arc::new(FakeMonitor::new([])),
            LoadProfile::Full,
        );
        assert_eq!(coordinator.profile(), LoadProfile::Full);
        assert_eq!(
            coordinator.budget().profile(),
            LoadProfile::Full,
            "the coordinator's budget is the shared handle it was handed"
        );
        assert_eq!(
            budget.profile(),
            LoadProfile::Full,
            "construction seeds the shared budget at the profile"
        );
        assert_eq!(
            coordinator.smoothed_sample(),
            LoadSample::ZERO,
            "the EWMA starts from zero pressure"
        );
    }

    #[test]
    fn tick_smooths_each_metric_toward_the_latest_reading() {
        let budget = balanced_eight_cores();
        let coordinator = LoadCoordinator::new(
            budget.clone(),
            Arc::new(FakeMonitor::new([
                LoadSample::new(1.0, 1.0, 1.0),
                LoadSample::new(0.0, 0.0, 0.0),
            ])),
            LoadProfile::Balanced,
        );

        coordinator.tick();
        let first = coordinator.smoothed_sample();
        for metric in [first.cpu, first.io, first.memory] {
            assert!(
                (metric - LOAD_EWMA_ALPHA).abs() < 1e-6,
                "0.3 * 1.0 + 0.7 * 0.0 = 0.3, got {metric}"
            );
        }
        assert_eq!(
            budget.background_limit(),
            2,
            "pressure 0.3 over a ceiling of 4 grants floor(4 * 0.7) = 2"
        );

        coordinator.tick();
        let second = coordinator.smoothed_sample();
        let expected = (1.0 - LOAD_EWMA_ALPHA) * LOAD_EWMA_ALPHA;
        for metric in [second.cpu, second.io, second.memory] {
            assert!(
                (metric - expected).abs() < 1e-6,
                "0.3 * 0.0 + 0.7 * 0.3 = 0.21, got {metric}"
            );
        }
        assert_eq!(
            budget.background_limit(),
            3,
            "pressure 0.21 over a ceiling of 4 grants floor(4 * 0.79) = 3"
        );
    }

    #[test]
    fn tick_clamps_out_of_range_and_non_finite_readings_before_smoothing() {
        let budget = balanced_eight_cores();
        let coordinator = LoadCoordinator::new(
            budget.clone(),
            Arc::new(FakeMonitor::new([LoadSample {
                cpu: f32::NAN,
                io: 5.0,
                memory: -1.0,
            }])),
            LoadProfile::Balanced,
        );

        coordinator.tick();
        let smoothed = coordinator.smoothed_sample();
        assert_eq!(
            smoothed,
            LoadSample::new(0.0, 0.3, 0.0),
            "NaN reads as zero, 5.0 clamps to 1.0, -1.0 clamps to 0.0, then EWMA from zero"
        );
        assert_eq!(budget.background_limit(), 2);
    }

    #[test]
    fn a_panicking_monitor_reads_as_zero_pressure_and_tick_does_not_panic() {
        let budget = balanced_eight_cores();
        let coordinator = LoadCoordinator::new(
            budget.clone(),
            Arc::new(PanickingMonitor),
            LoadProfile::Balanced,
        );

        coordinator.tick();
        assert_eq!(coordinator.smoothed_sample(), LoadSample::ZERO);
        assert_eq!(
            budget.background_limit(),
            4,
            "zero pressure leaves the full ceiling running"
        );
    }

    #[test]
    fn set_profile_updates_the_live_profile_and_budget_immediately() {
        let budget = WorkBudget::with_cores(LoadProfile::Light, 8);
        let coordinator = LoadCoordinator::new(
            budget.clone(),
            Arc::new(FakeMonitor::new([])),
            LoadProfile::Light,
        );
        assert_eq!(budget.background_limit(), 1);

        coordinator.set_profile(LoadProfile::High);
        assert_eq!(coordinator.profile(), LoadProfile::High);
        assert_eq!(
            budget.profile(),
            LoadProfile::High,
            "the budget follows the change without waiting for a tick"
        );
        assert_eq!(
            budget.background_limit(),
            6,
            "High over 8 cores grants floor(8 * 3 / 4) = 6 permits"
        );
    }

    #[test]
    fn full_ignores_the_smoothed_pressure() {
        let budget = WorkBudget::with_cores(LoadProfile::Full, 4);
        let coordinator = LoadCoordinator::new(
            budget.clone(),
            Arc::new(FakeMonitor::new([LoadSample::new(1.0, 1.0, 1.0)])),
            LoadProfile::Full,
        );

        coordinator.tick();
        let smoothed = coordinator.smoothed_sample().max_pressure();
        assert!(
            (smoothed - LOAD_EWMA_ALPHA).abs() < 1e-6,
            "the smoothed sample is still recorded under Full, got {smoothed}"
        );
        assert_eq!(
            budget.background_limit(),
            4,
            "Full always grants its ceiling whatever the pressure"
        );
    }

    #[test]
    fn the_monitor_worker_ticks_until_stopped_and_joins_promptly() {
        let calls = Arc::new(AtomicUsize::new(0));
        let coordinator = LoadCoordinator::new(
            balanced_eight_cores(),
            Arc::new(CountingMonitor {
                calls: Arc::clone(&calls),
            }),
            LoadProfile::Balanced,
        );
        let stop = Arc::new(AtomicBool::new(false));
        let handle =
            spawn_load_monitor_worker(coordinator, Arc::clone(&stop), Duration::from_millis(10));

        let deadline = Instant::now() + Duration::from_secs(2);
        while calls.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "the worker never ticked");
            thread::sleep(Duration::from_millis(1));
        }

        let stopped_at = Instant::now();
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("the worker joins cleanly");
        assert!(
            stopped_at.elapsed() < Duration::from_secs(2),
            "stop joins within the next short sleep slice"
        );
    }
}
