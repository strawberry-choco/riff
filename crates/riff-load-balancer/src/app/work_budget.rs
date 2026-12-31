//! The shared permit budget for library background and interactive work.
//!
//! [`WorkBudget`] is cloneable shared state with two independent permit
//! pools. The background pool follows the chosen [`LoadProfile`] and the
//! latest [`LoadSample`] through [`effective_background_permits`]; the
//! interactive pool is a fixed [`INTERACTIVE_PERMIT_LIMIT`] reserve that no
//! profile or sample can lower, so targeted Track commands and the Fidelity
//! inspector never queue behind background analysis.
//!
//! A [`WorkPermit`] is an RAII guard: it is held for one work unit and
//! released when dropped, including on a panic or a cancelled run. Grants
//! follow arrival order, so a long pass cannot starve a scan or another pass.
//! Lowering the effective ceiling never revokes a held permit; new
//! acquisitions wait until enough permits are free. Every wait checks the
//! caller's [`CancelToken`] — and, where the caller has one, the stop lever
//! — and returns [`PermitError::Cancelled`] promptly, leaving the queue
//! without consuming a permit.
//!
//! Playback never receives a budget or a permit.

use crate::app::WORKER_POLL;
use crate::app::cancel_token::CancelToken;
pub use crate::domain::load::{
    INTERACTIVE_PERMIT_LIMIT, LoadProfile, LoadSample, background_ceiling,
    effective_background_permits,
};
use crate::infra::ports::{NoopThreadQos, ThreadQos, ThreadQosClass};
use riff_persistence::sync::MutexExt;
use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

/// Why a permit acquisition ended without a permit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermitError {
    /// The caller's [`CancelToken`] was cancelled (or a stop lever was
    /// raised) while waiting.
    Cancelled,
}

impl fmt::Display for PermitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PermitError::Cancelled => f.write_str("work permit acquisition was cancelled"),
        }
    }
}

impl std::error::Error for PermitError {}

/// Which of the two independent pools a permit belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PoolKind {
    Background,
    Interactive,
}

/// One pool's bookkeeping.
///
/// `in_use` counts held permits, not free ones, so a lowered ceiling cannot
/// revoke work already running. `waiters` is the FIFO queue of arrival
/// tickets; only the front ticket may be granted.
#[derive(Debug, Default)]
struct PoolState {
    in_use: usize,
    next_ticket: u64,
    waiters: VecDeque<u64>,
}

/// The mutable half of the budget, guarded by one mutex.
#[derive(Debug)]
struct BudgetState {
    profile: LoadProfile,
    sample: LoadSample,
    cores: usize,
    background: PoolState,
    interactive: PoolState,
}

impl BudgetState {
    #[cfg(test)]
    fn pool(&self, pool: PoolKind) -> &PoolState {
        match pool {
            PoolKind::Background => &self.background,
            PoolKind::Interactive => &self.interactive,
        }
    }

    fn pool_mut(&mut self, pool: PoolKind) -> &mut PoolState {
        match pool {
            PoolKind::Background => &mut self.background,
            PoolKind::Interactive => &mut self.interactive,
        }
    }

    /// The current ceiling for `pool`.
    fn capacity(&self, pool: PoolKind) -> usize {
        match pool {
            PoolKind::Background => {
                effective_background_permits(self.profile, self.cores, self.sample)
            }
            PoolKind::Interactive => INTERACTIVE_PERMIT_LIMIT,
        }
    }
}

/// Shared budget state behind one mutex and one condition variable.
#[derive(Debug)]
struct BudgetInner {
    state: Mutex<BudgetState>,
    changed: Condvar,
}

/// A cloneable handle to the library's shared work budget.
///
/// Clones share profile, sample, cores, both permit pools, and the advisory
/// thread-QoS adapter. The default adapter is [`NoopThreadQos`]; production
/// composition attaches the platform adapter, and tests attach a recording
/// fake.
#[derive(Clone)]
pub struct WorkBudget {
    inner: Arc<BudgetInner>,
    thread_qos: Arc<dyn ThreadQos>,
}

impl WorkBudget {
    /// A budget at `profile` using the machine's available parallelism.
    #[must_use]
    pub fn new(profile: LoadProfile) -> Self {
        Self::with_cores(profile, available_cores())
    }

    /// A budget at `profile` with an explicit logical-core count.
    ///
    /// Zero cores is treated as one. Tests use this for determinism.
    #[must_use]
    pub fn with_cores(profile: LoadProfile, cores: usize) -> Self {
        Self {
            inner: Arc::new(BudgetInner {
                state: Mutex::new(BudgetState {
                    profile,
                    sample: LoadSample::ZERO,
                    cores: cores.max(1),
                    background: PoolState::default(),
                    interactive: PoolState::default(),
                }),
                changed: Condvar::new(),
            }),
            thread_qos: Arc::new(NoopThreadQos),
        }
    }

    /// Attach the advisory thread-QoS adapter used by background worker
    /// threads. `Noop` until the Composition Root injects the platform
    /// implementation, so tests and interactive paths never change a thread's
    /// scheduling class.
    #[must_use]
    pub fn with_thread_qos<Q: ThreadQos + 'static>(mut self, qos: Arc<Q>) -> Self {
        self.thread_qos = qos;
        self
    }

    /// The OS scheduling class dedicated background worker threads request at
    /// the live profile: [`ThreadQosClass::Background`] at Light, Balanced,
    /// and High; [`ThreadQosClass::Normal`] at Full.
    #[must_use]
    pub fn thread_qos_class(&self) -> ThreadQosClass {
        match self.profile() {
            LoadProfile::Light | LoadProfile::Balanced | LoadProfile::High => {
                ThreadQosClass::Background
            }
            LoadProfile::Full => ThreadQosClass::Normal,
        }
    }

    /// Request the live profile's scheduling class for the calling thread.
    ///
    /// Called once at the start of each dedicated background worker thread
    /// (the scoped runner workers and a scan root job). Advisory: failures
    /// never fail or panic the work.
    pub fn apply_thread_qos(&self) {
        self.thread_qos.apply(self.thread_qos_class());
    }

    /// Run `work` on the calling thread with the live profile's scheduling
    /// class, restoring the normal class afterwards when Background was
    /// requested. The restore runs on unwind too.
    ///
    /// Scoped background workers use [`Self::apply_thread_qos`] when they
    /// start each work unit and never need a restore; this helper remains
    /// for a dedicated background-only phase on a thread that must return to
    /// the normal class afterwards. On Linux, raising a nice value back is
    /// privileged, so the restore is best-effort there and the adapter treats
    /// the kernel's refusal as a no-op.
    pub fn run_with_thread_qos<T>(&self, work: impl FnOnce() -> T) -> T {
        let class = self.thread_qos_class();
        self.thread_qos.apply(class);
        if class == ThreadQosClass::Normal {
            return work();
        }
        let _restore = ThreadQosRestore {
            qos: self.thread_qos.as_ref(),
        };
        work()
    }

    /// Re-evaluate the live profile's scheduling class for the calling
    /// background worker thread: a fresh thread (`last == None`) always
    /// records its starting class once, and a later call requests the class
    /// only when it changed since `last`; returns the class now in effect.
    ///
    /// Background worker threads call this at thread start and when they
    /// start each work unit so a profile change takes effect while work is
    /// running without flooding the adapter with duplicate requests.
    #[must_use]
    pub fn refresh_thread_qos(&self, last: Option<ThreadQosClass>) -> ThreadQosClass {
        let class = self.thread_qos_class();
        if last == Some(class) {
            return class;
        }
        self.thread_qos.apply(class);
        class
    }

    /// Replace the live profile and wake every waiter.
    ///
    /// A lowered ceiling does not revoke held permits.
    pub fn set_profile(&self, profile: LoadProfile) {
        {
            let mut state = self.inner.state.lock_or_recover();
            state.profile = profile;
        }
        self.inner.changed.notify_all();
    }

    /// Replace the latest load sample and wake every waiter.
    pub fn set_sample(&self, sample: LoadSample) {
        {
            let mut state = self.inner.state.lock_or_recover();
            state.sample = sample;
        }
        self.inner.changed.notify_all();
    }

    /// The logical-core count this budget was sized with.
    ///
    /// Tests pass explicit counts to [`WorkBudget::with_cores`]; production
    /// budgets use `std::thread::available_parallelism()`, at least one.
    #[must_use]
    pub fn logical_cores(&self) -> usize {
        self.inner.state.lock_or_recover().cores
    }

    /// The live load profile.
    #[must_use]
    pub fn profile(&self) -> LoadProfile {
        self.inner.state.lock_or_recover().profile
    }

    /// The background permits granted at the current profile and sample.
    #[must_use]
    pub fn background_limit(&self) -> usize {
        let state = self.inner.state.lock_or_recover();
        state.capacity(PoolKind::Background)
    }

    /// The interactive reserve's size. Never affected by profile or pressure.
    #[must_use]
    pub fn interactive_limit(&self) -> usize {
        let state = self.inner.state.lock_or_recover();
        state.capacity(PoolKind::Interactive)
    }

    /// Take one background permit, waiting in arrival order.
    ///
    /// Every wait checks the caller's token on each bounded wait slice, so a
    /// cancelled token (including a service token that observes its worker's
    /// stop lever) aborts the wait promptly.
    ///
    /// # Errors
    ///
    /// Returns [`PermitError::Cancelled`] when `cancel` is cancelled while
    /// waiting. The waiter leaves the queue without consuming a permit.
    pub fn acquire_background(&self, cancel: &CancelToken) -> Result<WorkPermit, PermitError> {
        self.acquire(PoolKind::Background, cancel)
    }

    /// Take one interactive-reserve permit, waiting in arrival order.
    ///
    /// # Errors
    ///
    /// Returns [`PermitError::Cancelled`] when `cancel` is cancelled while
    /// waiting. The waiter leaves the queue without consuming a permit.
    pub fn acquire_interactive(&self, cancel: &CancelToken) -> Result<WorkPermit, PermitError> {
        self.acquire(PoolKind::Interactive, cancel)
    }

    fn acquire(&self, pool: PoolKind, cancel: &CancelToken) -> Result<WorkPermit, PermitError> {
        if cancel.is_cancelled() {
            return Err(PermitError::Cancelled);
        }
        let mut state = self.inner.state.lock_or_recover();
        if cancel.is_cancelled() {
            return Err(PermitError::Cancelled);
        }
        let ticket = {
            let pool_state = state.pool_mut(pool);
            let ticket = pool_state.next_ticket;
            pool_state.next_ticket = pool_state.next_ticket.wrapping_add(1);
            pool_state.waiters.push_back(ticket);
            ticket
        };

        loop {
            if cancel.is_cancelled() {
                state
                    .pool_mut(pool)
                    .waiters
                    .retain(|queued| *queued != ticket);
                drop(state);
                self.inner.changed.notify_all();
                return Err(PermitError::Cancelled);
            }

            let capacity = state.capacity(pool);
            let granted = {
                let pool_state = state.pool_mut(pool);
                let is_front = pool_state.waiters.front() == Some(&ticket);
                if is_front && pool_state.in_use < capacity {
                    let _ = pool_state.waiters.pop_front();
                    pool_state.in_use += 1;
                    true
                } else {
                    false
                }
            };
            if granted {
                return Ok(WorkPermit {
                    budget: self.clone(),
                    pool,
                });
            }

            let (guard, _) = self
                .inner
                .changed
                .wait_timeout(state, WORKER_POLL)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state = guard;
        }
    }

    /// Release one permit and wake waiters.
    fn release(&self, pool: PoolKind) {
        {
            let mut state = self.inner.state.lock_or_recover();
            let pool_state = state.pool_mut(pool);
            pool_state.in_use = pool_state.in_use.saturating_sub(1);
        }
        self.inner.changed.notify_all();
    }

    /// The number of callers currently queued in `pool`.
    #[cfg(test)]
    fn waiter_count(&self, pool: PoolKind) -> usize {
        let state = self.inner.state.lock_or_recover();
        state.pool(pool).waiters.len()
    }
}

impl Default for WorkBudget {
    fn default() -> Self {
        Self::new(LoadProfile::default())
    }
}

/// Restores the normal scheduling class when a background-only scoped phase
/// ends, including while unwinding.
struct ThreadQosRestore<'a> {
    qos: &'a dyn ThreadQos,
}

impl Drop for ThreadQosRestore<'_> {
    fn drop(&mut self) {
        self.qos.apply(ThreadQosClass::Normal);
    }
}

/// An RAII guard holding one permit from one of the budget's pools.
///
/// The permit is released when the guard is dropped, including while
/// unwinding from a panic. The guard is `Send` (a worker may hand it on) but
/// deliberately not `Clone`: one work unit holds exactly one permit.
pub struct WorkPermit {
    budget: WorkBudget,
    pool: PoolKind,
}

impl Drop for WorkPermit {
    fn drop(&mut self) {
        self.budget.release(self.pool);
    }
}

fn available_cores() -> usize {
    thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .max(1)
}

#[cfg(test)]
mod tests {
    use super::{LoadProfile, LoadSample, PermitError, PoolKind, WorkBudget, WorkPermit};
    use crate::app::cancel_token::CancelToken;
    use crate::infra::ports::ThreadQosClass;
    use crate::test_support::RecordingThreadQos;
    use std::sync::Arc;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    /// Upper bound for an event the implementation must produce.
    const WAIT: Duration = Duration::from_secs(1);
    /// Window in which an event must NOT happen (a blocked acquisition).
    const QUIET: Duration = Duration::from_millis(50);

    fn assert_send<T: Send>() {}

    /// Poll the private queue until `expected` callers are queued, failing
    /// after [`WAIT`] so a broken gate cannot hang the suite.
    fn wait_for_waiters(budget: &WorkBudget, pool: PoolKind, expected: usize) {
        let deadline = Instant::now() + WAIT;
        loop {
            let observed = budget.waiter_count(pool);
            if observed == expected {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "expected {expected} waiters in {pool:?}, saw {observed}"
            );
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn budget_and_permit_are_send() {
        assert_send::<WorkBudget>();
        assert_send::<WorkPermit>();
        assert_send::<CancelToken>();
    }

    #[test]
    fn default_is_balanced_and_reserves_two_interactive_permits() {
        let budget = WorkBudget::default();
        assert_eq!(budget.profile(), LoadProfile::Balanced);
        assert_eq!(budget.interactive_limit(), 2);
        assert!(budget.background_limit() >= 1);
    }

    #[test]
    fn interactive_reserve_is_independent_of_background_pressure_and_profile() {
        let budget = WorkBudget::with_cores(LoadProfile::Light, 8);
        budget.set_sample(LoadSample::new(1.0, 1.0, 1.0));
        assert_eq!(budget.background_limit(), 0);
        assert_eq!(budget.interactive_limit(), 2);

        let first = budget
            .acquire_interactive(&CancelToken::new())
            .expect("first interactive permit");
        let second = budget
            .acquire_interactive(&CancelToken::new())
            .expect("second interactive permit");

        let (tx, rx) = mpsc::channel();
        let waiter = budget.clone();
        let wait_cancel = CancelToken::new();
        let handle = thread::spawn(move || {
            let granted = waiter.acquire_interactive(&wait_cancel).is_ok();
            let _ = tx.send(granted);
        });
        wait_for_waiters(&budget, PoolKind::Interactive, 1);

        // Neither a profile nor a sample change touches the reserve: the
        // third interactive caller keeps waiting for a permit to be freed.
        budget.set_profile(LoadProfile::Full);
        budget.set_sample(LoadSample::ZERO);
        assert!(
            rx.recv_timeout(QUIET).is_err(),
            "the interactive reserve is bounded at two permits"
        );
        assert_eq!(budget.interactive_limit(), 2);

        drop(first);
        assert!(
            rx.recv_timeout(WAIT)
                .expect("the third interactive caller is granted"),
            "the freed interactive permit is grantable"
        );
        handle.join().expect("waiter ends");
        drop(second);
    }

    #[test]
    fn zero_background_permits_wait_until_pressure_drops() {
        let budget = WorkBudget::with_cores(LoadProfile::Light, 4);
        budget.set_sample(LoadSample::new(1.0, 1.0, 1.0));
        assert_eq!(budget.background_limit(), 0);

        let (tx, rx) = mpsc::channel();
        let waiter = budget.clone();
        let wait_cancel = CancelToken::new();
        let handle = thread::spawn(move || {
            let granted = waiter.acquire_background(&wait_cancel).is_ok();
            let _ = tx.send(granted);
        });
        wait_for_waiters(&budget, PoolKind::Background, 1);
        assert!(
            rx.recv_timeout(QUIET).is_err(),
            "zero background permits means background work waits"
        );

        budget.set_sample(LoadSample::new(0.1, 0.0, 0.0));
        assert!(
            rx.recv_timeout(WAIT)
                .expect("a pressure drop wakes the waiter"),
            "the waiter acquires the freed background permit"
        );
        handle.join().expect("waiter ends");
    }

    #[test]
    fn raising_the_profile_wakes_waiters_without_releasing_held_permits() {
        let budget = WorkBudget::with_cores(LoadProfile::Balanced, 4);
        assert_eq!(budget.background_limit(), 2);
        let held_one = budget
            .acquire_background(&CancelToken::new())
            .expect("first background permit");
        let held_two = budget
            .acquire_background(&CancelToken::new())
            .expect("second background permit");

        let (tx, rx) = mpsc::channel();
        let waiter = budget.clone();
        let wait_cancel = CancelToken::new();
        let handle = thread::spawn(move || {
            let granted = waiter.acquire_background(&wait_cancel).is_ok();
            let _ = tx.send(granted);
        });
        wait_for_waiters(&budget, PoolKind::Background, 1);

        budget.set_profile(LoadProfile::Full);
        assert_eq!(budget.background_limit(), 4);
        assert!(
            rx.recv_timeout(WAIT)
                .expect("the raised ceiling wakes the waiter"),
            "the waiter takes the newly granted permit"
        );
        handle.join().expect("waiter ends");
        drop(held_one);
        drop(held_two);
    }

    #[test]
    fn lowering_the_profile_waits_for_held_permits_to_release() {
        let budget = WorkBudget::with_cores(LoadProfile::Full, 2);
        let held_one = budget
            .acquire_background(&CancelToken::new())
            .expect("first background permit");
        let held_two = budget
            .acquire_background(&CancelToken::new())
            .expect("second background permit");

        budget.set_profile(LoadProfile::Light);
        assert_eq!(budget.background_limit(), 1);

        let (tx, rx) = mpsc::channel();
        let waiter = budget.clone();
        let wait_cancel = CancelToken::new();
        let handle = thread::spawn(move || {
            let granted = waiter.acquire_background(&wait_cancel).is_ok();
            let _ = tx.send(granted);
        });
        wait_for_waiters(&budget, PoolKind::Background, 1);

        // One permit in use is exactly the lowered ceiling: still no grant.
        drop(held_one);
        assert!(
            rx.recv_timeout(QUIET).is_err(),
            "the lowered ceiling is still fully in use"
        );
        assert_eq!(budget.waiter_count(PoolKind::Background), 1);

        drop(held_two);
        assert!(
            rx.recv_timeout(WAIT)
                .expect("dropping below the new ceiling grants the waiter"),
            "the waiter acquires once enough permits are free"
        );
        handle.join().expect("waiter ends");
    }

    #[test]
    fn grants_follow_arrival_order() {
        let budget = WorkBudget::with_cores(LoadProfile::Full, 1);
        let held = budget
            .acquire_background(&CancelToken::new())
            .expect("the one background permit");

        let (first_tx, first_rx) = mpsc::channel();
        let (release_first_tx, release_first_rx) = mpsc::channel::<()>();
        let first_budget = budget.clone();
        let first_token = CancelToken::new();
        let first = thread::spawn(move || {
            let permit = first_budget
                .acquire_background(&first_token)
                .expect("the first waiter acquires");
            let _ = first_tx.send(());
            let _ = release_first_rx.recv_timeout(WAIT);
            drop(permit);
        });
        wait_for_waiters(&budget, PoolKind::Background, 1);

        let (second_tx, second_rx) = mpsc::channel();
        let second_budget = budget.clone();
        let second_token = CancelToken::new();
        let second = thread::spawn(move || {
            let _permit = second_budget
                .acquire_background(&second_token)
                .expect("the second waiter acquires");
            let _ = second_tx.send(());
        });
        wait_for_waiters(&budget, PoolKind::Background, 2);

        drop(held);
        assert!(
            first_rx.recv_timeout(WAIT).is_ok(),
            "the earlier waiter is granted first"
        );
        assert!(
            second_rx.recv_timeout(QUIET).is_err(),
            "a later waiter does not overtake an earlier one"
        );

        release_first_tx
            .send(())
            .expect("the first waiter is still waiting to release");
        assert!(
            second_rx.recv_timeout(WAIT).is_ok(),
            "the later waiter is granted next"
        );
        first.join().expect("first waiter ends");
        second.join().expect("second waiter ends");
    }

    #[test]
    fn a_cancelled_waiter_returns_and_does_not_consume_a_permit() {
        let budget = WorkBudget::with_cores(LoadProfile::Full, 1);
        let held = budget
            .acquire_background(&CancelToken::new())
            .expect("the one background permit");

        let token = CancelToken::new();
        let (tx, rx) = mpsc::channel();
        let waiter = budget.clone();
        let wait_token = token.clone();
        let handle = thread::spawn(move || {
            let cancelled = matches!(
                waiter.acquire_background(&wait_token),
                Err(PermitError::Cancelled)
            );
            let _ = tx.send(cancelled);
        });
        wait_for_waiters(&budget, PoolKind::Background, 1);

        // A second waiter queues behind the one that will be cancelled.
        let (next_tx, next_rx) = mpsc::channel();
        let next_budget = budget.clone();
        let next_token = CancelToken::new();
        let next = thread::spawn(move || {
            let _permit = next_budget.acquire_background(&next_token);
            let _ = next_tx.send(());
        });
        wait_for_waiters(&budget, PoolKind::Background, 2);

        let cancelled_at = Instant::now();
        token.cancel();
        assert!(
            rx.recv_timeout(WAIT).expect("the cancelled waiter returns"),
            "the waiter reports cancellation"
        );
        assert!(
            cancelled_at.elapsed() < WAIT,
            "cancellation is observed within the bounded wait poll"
        );
        handle.join().expect("waiter ends");
        assert_eq!(
            budget.waiter_count(PoolKind::Background),
            1,
            "only the cancelled waiter leaves the queue"
        );
        assert!(
            next_rx.recv_timeout(QUIET).is_err(),
            "the cancelled waiter consumes no permit"
        );

        // The permit it never took is still available to the later waiter.
        drop(held);
        assert!(
            next_rx.recv_timeout(WAIT).is_ok(),
            "the later waiter takes the permit the cancelled waiter left"
        );
        next.join().expect("next waiter ends");
    }

    #[test]
    fn a_token_cancelled_before_acquiring_returns_without_queueing() {
        let budget = WorkBudget::with_cores(LoadProfile::Full, 1);
        let cancelled = CancelToken::new();
        cancelled.cancel();

        assert!(matches!(
            budget.acquire_background(&cancelled),
            Err(PermitError::Cancelled)
        ));
        assert!(matches!(
            budget.acquire_interactive(&cancelled),
            Err(PermitError::Cancelled)
        ));
        assert_eq!(budget.waiter_count(PoolKind::Background), 0);
        assert_eq!(budget.waiter_count(PoolKind::Interactive), 0);
    }

    #[test]
    fn dropping_a_permit_releases_it_and_a_panic_does_not_leak_it() {
        let budget = WorkBudget::with_cores(LoadProfile::Full, 1);
        for _ in 0..3 {
            let permit = budget
                .acquire_background(&CancelToken::new())
                .expect("the permit is released by the previous drop");
            drop(permit);
        }

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _permit = budget
                .acquire_background(&CancelToken::new())
                .expect("the permit is available before the panic");
            panic!("a worker panics while holding a permit");
        }));
        assert!(panicked.is_err(), "the holder panicked");

        let permit = budget
            .acquire_background(&CancelToken::new())
            .expect("unwinding released the permit");
        drop(permit);
        assert!(
            budget.acquire_background(&CancelToken::new()).is_ok(),
            "the released permit is reusable"
        );
    }

    #[test]
    fn clones_share_state_and_pools() {
        let budget = WorkBudget::with_cores(LoadProfile::Full, 1);
        let clone = budget.clone();
        clone.set_profile(LoadProfile::Light);
        assert_eq!(budget.profile(), LoadProfile::Light);
        assert_eq!(budget.background_limit(), 1);

        let held = budget
            .acquire_background(&CancelToken::new())
            .expect("the one permit from the original handle");
        let (tx, rx) = mpsc::channel();
        let waiting = clone.clone();
        let wait_cancel = CancelToken::new();
        let handle = thread::spawn(move || {
            let granted = waiting.acquire_background(&wait_cancel).is_ok();
            let _ = tx.send(granted);
        });
        wait_for_waiters(&budget, PoolKind::Background, 1);
        assert!(
            rx.recv_timeout(QUIET).is_err(),
            "the clone queues on the same pool"
        );

        drop(held);
        assert!(
            rx.recv_timeout(WAIT)
                .expect("the clone's waiter acquires the original's freed permit"),
            "the shared pool granted the permit"
        );
        handle.join().expect("waiter ends");
    }

    #[test]
    fn every_profile_below_full_requests_background_thread_qos() {
        let recording = Arc::new(RecordingThreadQos::new());
        let budget =
            WorkBudget::with_cores(LoadProfile::Light, 2).with_thread_qos(recording.clone());
        for profile in [LoadProfile::Light, LoadProfile::Balanced, LoadProfile::High] {
            budget.set_profile(profile);
            assert_eq!(
                budget.thread_qos_class(),
                ThreadQosClass::Background,
                "{profile:?} is below Full"
            );
        }
        budget.set_profile(LoadProfile::Full);
        assert_eq!(
            budget.thread_qos_class(),
            ThreadQosClass::Normal,
            "Full leaves workers at the normal class"
        );
        assert!(
            recording.calls().is_empty(),
            "reading the class never applies it"
        );
    }

    #[test]
    fn apply_thread_qos_requests_the_live_class_and_scoped_helper_restores_normal() {
        let recording = Arc::new(RecordingThreadQos::new());
        let budget =
            WorkBudget::with_cores(LoadProfile::Balanced, 2).with_thread_qos(recording.clone());

        budget.apply_thread_qos();
        assert_eq!(recording.classes(), vec![ThreadQosClass::Background]);

        recording.clear();
        assert_eq!(budget.run_with_thread_qos(|| 42), 42);
        assert_eq!(
            recording.classes(),
            vec![ThreadQosClass::Background, ThreadQosClass::Normal],
            "the scoped helper restores the normal class when the phase ends"
        );

        recording.clear();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            budget.run_with_thread_qos(|| panic!("worker panic"));
        }));
        assert!(panicked.is_err(), "the panic propagates");
        assert_eq!(
            recording.classes(),
            vec![ThreadQosClass::Background, ThreadQosClass::Normal],
            "the restore guard runs while unwinding"
        );

        recording.clear();
        budget.set_profile(LoadProfile::Full);
        budget.apply_thread_qos();
        assert_eq!(recording.classes(), vec![ThreadQosClass::Normal]);

        recording.clear();
        assert_eq!(budget.run_with_thread_qos(|| 7), 7);
        assert_eq!(
            recording.classes(),
            vec![ThreadQosClass::Normal],
            "Full applies the normal class once and needs no restore"
        );
    }
}
