//! Ordered parallel work execution under the shared [`WorkBudget`].
//!
//! [`run_ordered_parallel`] runs a slice of work items on scoped worker
//! threads. Each item acquires exactly one background permit around its
//! `work` call and releases it before the result reaches the coordinator.
//! Results are delivered to `on_result` in original work-list order, even
//! when items complete out of order, so callers can keep their durable batch
//! commit rules unchanged.
//!
//! Workers claim items from a shared cursor. Pausing stops new items from
//! starting until [`WorkPause::resume`]; work already in flight finishes
//! normally. Cancellation stops new items, wakes permit waiters, and lets
//! in-flight work finish and deliver its result in list order before the
//! run returns.

use crate::app::WORKER_POLL;
use crate::app::cancel_token::CancelToken;
use crate::app::work_budget::WorkBudget;
use crossbeam_channel::{RecvTimeoutError, Sender, unbounded};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

/// Whether the coordinator continues the run or stops at a callback boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunControl {
    /// Keep dispatching and delivering results.
    Continue,
    /// Stop dispatching new items and stop delivering further results.
    Stop,
}

/// A cloneable pause switch shared with the coordinator's boundary callback.
///
/// While paused, workers do not start new items; items already inside `work`
/// finish normally. Workers waiting for a permit or waiting while paused
/// re-check cancellation and stop every [`WORKER_POLL`] slice.
#[derive(Debug, Clone, Default)]
pub struct WorkPause {
    paused: Arc<AtomicBool>,
}

impl WorkPause {
    /// Pause dispatch of new work items.
    pub fn pause(&self) {
        self.paused.store(true, Ordering::Release);
    }

    /// Resume dispatch of work items.
    pub fn resume(&self) {
        self.paused.store(false, Ordering::Release);
    }

    /// Whether dispatch is currently paused.
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }
}

/// Summary of one [`run_ordered_parallel`] run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OrderedRunOutcome {
    /// True iff the caller's [`CancelToken`] was observed cancelled during
    /// the run (including before it started). A [`RunControl::Stop`] is not
    /// cancellation and leaves this false.
    pub cancelled: bool,
    /// Number of results delivered to `on_result`. A result whose
    /// `on_result` returned [`RunControl::Stop`] is counted; results buffered
    /// but discarded after a stop are not.
    pub completed: usize,
}

/// Run `items` concurrently and deliver results in original index order.
///
/// # Behavior
///
/// - At most `budget.logical_cores().min(items.len())` scoped worker threads
///   claim items from a shared cursor.
/// - Each claimed item checks the cancel token, acquires one background
///   permit, re-checks cancellation, runs `work`, and drops the permit before
///   sending the result to the coordinator. `on_result` never runs while a
///   permit is held.
/// - `on_result(state, index, result)` receives results in ascending original
///   index order. Out-of-order completions are buffered until earlier items
///   settle.
/// - While [`WorkPause::is_paused`] is true, workers do not start new items;
///   in-flight work finishes normally.
/// - `on_boundary(state, &pause)` runs on the calling thread while the run is
///   active: at least once per [`WORKER_POLL`] while waiting for results and
///   after settled results are processed. Returning [`RunControl::Stop`]
///   stops dispatch and discards results that have not yet been delivered.
/// - On cancellation, workers stop claiming, permit waits return promptly,
///   in-flight work finishes and its result is still delivered in ascending
///   index order, and items that never ran are skipped. Skipped indices are
///   omitted; delivered indices remain ascending.
/// - If `items` is empty, `on_boundary` is called once and the run returns
///   immediately with `completed = 0` and `cancelled` set from the token.
///
/// # Panics
///
/// A panic in `work` propagates out of the scoped worker join; permits are
/// released on unwind.
#[allow(clippy::too_many_arguments)]
pub fn run_ordered_parallel<T, R, S, W, C, B>(
    items: &[T],
    budget: &WorkBudget,
    cancel: &CancelToken,
    state: &mut S,
    work: W,
    mut on_result: C,
    mut on_boundary: B,
) -> OrderedRunOutcome
where
    T: Sync,
    R: Send,
    W: Fn(&T) -> R + Send + Sync,
    C: FnMut(&mut S, usize, R) -> RunControl,
    B: FnMut(&mut S, &WorkPause) -> RunControl,
{
    let pause = WorkPause::default();
    if items.is_empty() {
        let _ = on_boundary(state, &pause);
        return OrderedRunOutcome {
            cancelled: cancel.is_cancelled(),
            completed: 0,
        };
    }

    // Workers wait on a child of the caller's token so an internal
    // `RunControl::Stop` can wake permit waiters without cancelling the
    // caller's token or any sibling.
    let run_cancel = cancel.child();
    let stopped = AtomicBool::new(false);
    let cursor = AtomicUsize::new(0);
    let (sender, receiver) = unbounded::<(usize, R)>();
    let mut cancel_observed = cancel.is_cancelled();

    let mut outcome = thread::scope(|scope| {
        let worker_count = budget.logical_cores().min(items.len());
        let stopped_ref = &stopped;
        let cursor_ref = &cursor;
        let pause_ref = &pause;
        let work_ref = &work;
        for _ in 0..worker_count {
            let sender = sender.clone();
            let worker_cancel = run_cancel.clone();
            scope.spawn(move || {
                // Dedicated background worker: re-evaluate the live profile's
                // OS scheduling class as each work item starts, so a profile
                // change takes effect while the run is in flight.
                worker_loop(
                    items,
                    budget,
                    &worker_cancel,
                    stopped_ref,
                    pause_ref,
                    cursor_ref,
                    work_ref,
                    &sender,
                );
            });
        }
        drop(sender);

        let mut pending: Vec<Option<R>> = (0..items.len()).map(|_| None).collect();
        let mut next = 0usize;
        let mut settled = 0usize;
        let mut completed = 0usize;
        let mut disconnected = false;

        loop {
            if !cancel_observed && cancel.is_cancelled() {
                cancel_observed = true;
            }

            if !disconnected {
                match receiver.recv_timeout(WORKER_POLL) {
                    Ok((index, result)) => {
                        pending[index] = Some(result);
                        settled += 1;
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => disconnected = true,
                }
            }

            // Deliver the contiguous prefix in ascending index order. Once
            // all workers have exited, skipped (cancelled) indices are holes
            // and are bypassed so every in-flight result is still delivered
            // in ascending order.
            let mut stop = false;
            while next < items.len() {
                let Some(result) = pending[next].take() else {
                    if disconnected {
                        next += 1;
                        continue;
                    }
                    break;
                };
                let control = on_result(state, next, result);
                completed += 1;
                next += 1;
                if control == RunControl::Stop {
                    stop = true;
                    break;
                }
            }

            if stop {
                stopped.store(true, Ordering::Release);
                run_cancel.cancel();
                break;
            }

            if disconnected {
                let _ = on_boundary(state, &pause);
                break;
            }

            if settled == items.len() && next == items.len() {
                let _ = on_boundary(state, &pause);
                break;
            }

            if on_boundary(state, &pause) == RunControl::Stop {
                stopped.store(true, Ordering::Release);
                run_cancel.cancel();
                break;
            }
        }

        OrderedRunOutcome {
            cancelled: false,
            completed,
        }
    });
    outcome.cancelled = cancel_observed || cancel.is_cancelled();
    outcome
}

/// The shared per-worker claim loop.
///
/// Each worker claims items from the shared cursor until none remain, the
/// run is stopped, paused, or cancelled. One background permit is held
/// strictly around `work` and dropped before the result is sent.
#[allow(clippy::too_many_arguments)]
fn worker_loop<T, R, W>(
    items: &[T],
    budget: &WorkBudget,
    cancel: &CancelToken,
    stopped: &AtomicBool,
    paused: &WorkPause,
    cursor: &AtomicUsize,
    work: &W,
    sender: &Sender<(usize, R)>,
) where
    T: Sync,
    R: Send,
    W: Fn(&T) -> R + Send + Sync,
{
    let mut claimed: Option<usize> = None;
    let mut applied_qos: Option<crate::infra::ports::ThreadQosClass> = None;
    loop {
        if stopped.load(Ordering::Acquire) || cancel.is_cancelled() {
            break;
        }
        if paused.is_paused() {
            thread::sleep(WORKER_POLL);
            continue;
        }
        let index = if let Some(index) = claimed {
            index
        } else {
            let index = cursor.fetch_add(1, Ordering::AcqRel);
            if index >= items.len() {
                break;
            }
            index
        };
        if stopped.load(Ordering::Acquire) || cancel.is_cancelled() {
            break;
        }
        let Ok(permit) = budget.acquire_background(cancel) else {
            break;
        };
        if cancel.is_cancelled() || stopped.load(Ordering::Acquire) {
            drop(permit);
            break;
        }
        if paused.is_paused() {
            // Keep the already-claimed index and wait for resume without
            // holding a permit.
            claimed = Some(index);
            drop(permit);
            thread::sleep(WORKER_POLL);
            continue;
        }
        applied_qos = Some(budget.refresh_thread_qos(applied_qos));
        let result = work(&items[index]);
        drop(permit);
        if sender.send((index, result)).is_err() {
            break;
        }
        claimed = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::load::{LoadProfile, LoadSample};
    use crate::infra::ports::ThreadQosClass;
    use crate::test_support::RecordingThreadQos;
    use crossbeam_channel::{Receiver, bounded, unbounded};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Condvar, Mutex};
    use std::thread;
    use std::time::Duration;

    const TEST_TIMEOUT: Duration = Duration::from_secs(2);
    const NEGATIVE_WINDOW: Duration = Duration::from_millis(100);

    #[derive(Default)]
    struct Gate {
        open: Mutex<bool>,
        changed: Condvar,
    }

    impl Gate {
        fn new() -> Arc<Self> {
            Arc::new(Self::default())
        }

        fn open(&self) {
            *self.open.lock().expect("gate mutex") = true;
            self.changed.notify_all();
        }

        fn wait(&self) {
            let mut open = self.open.lock().expect("gate mutex");
            while !*open {
                open = self.changed.wait(open).expect("gate condvar");
            }
        }
    }

    fn spawn_run<T, R, S, W, C, B>(
        items: Vec<T>,
        budget: WorkBudget,
        cancel: CancelToken,
        state: S,
        work: W,
        on_result: C,
        on_boundary: B,
    ) -> Receiver<(OrderedRunOutcome, S)>
    where
        T: Send + Sync + 'static,
        R: Send + 'static,
        S: Send + 'static,
        W: Fn(&T) -> R + Send + Sync + 'static,
        C: FnMut(&mut S, usize, R) -> RunControl + Send + 'static,
        B: FnMut(&mut S, &WorkPause) -> RunControl + Send + 'static,
    {
        let (done, ready) = bounded(1);
        thread::spawn(move || {
            let mut state = state;
            let outcome = run_ordered_parallel(
                &items,
                &budget,
                &cancel,
                &mut state,
                work,
                on_result,
                on_boundary,
            );
            let _ = done.send((outcome, state));
        });
        ready
    }

    fn acquire_probe(budget: &WorkBudget) -> bool {
        let budget = budget.clone();
        let cancel = CancelToken::new();
        let probe_cancel = cancel.clone();
        let (sent, received) = bounded(1);
        let handle = thread::spawn(move || {
            let acquired = budget.acquire_background(&probe_cancel).is_ok();
            let _ = sent.send(acquired);
        });
        if let Ok(acquired) = received.recv_timeout(TEST_TIMEOUT) {
            let _ = handle.join();
            acquired
        } else {
            cancel.cancel();
            let _ = handle.join();
            false
        }
    }

    #[test]
    fn empty_run_returns_zero_and_reports_token_state() {
        let budget = WorkBudget::with_cores(LoadProfile::Full, 2);
        let items: [u32; 0] = [];
        let cancel = CancelToken::new();
        let mut boundary_calls = 0usize;
        let outcome = run_ordered_parallel(
            &items,
            &budget,
            &cancel,
            &mut (),
            |item: &u32| *item,
            |_state: &mut (), _index: usize, _result: u32| RunControl::Continue,
            |_state: &mut (), _pause: &WorkPause| {
                boundary_calls += 1;
                RunControl::Continue
            },
        );
        assert_eq!(
            outcome,
            OrderedRunOutcome {
                cancelled: false,
                completed: 0,
            }
        );
        assert!(
            boundary_calls >= 1,
            "on_boundary should be called for an empty run"
        );

        cancel.cancel();
        let mut boundary_calls = 0usize;
        let outcome = run_ordered_parallel(
            &items,
            &budget,
            &cancel,
            &mut (),
            |item: &u32| *item,
            |_state: &mut (), _index: usize, _result: u32| RunControl::Continue,
            |_state: &mut (), _pause: &WorkPause| {
                boundary_calls += 1;
                RunControl::Continue
            },
        );
        assert_eq!(
            outcome,
            OrderedRunOutcome {
                cancelled: true,
                completed: 0,
            }
        );
        assert!(boundary_calls >= 1);
    }

    #[test]
    fn single_item_run_delivers_its_result_and_polls_boundaries_while_waiting() {
        let budget = WorkBudget::with_cores(LoadProfile::Full, 2);
        let cancel = CancelToken::new();
        let gate = Gate::new();
        let work_gate = Arc::clone(&gate);
        let (started_tx, started_rx) = unbounded::<u32>();
        let (boundary_tx, boundary_rx) = unbounded::<()>();
        let boundary_count = Arc::new(AtomicUsize::new(0));
        let count_for_boundary = Arc::clone(&boundary_count);

        let work = move |item: &u32| -> u32 {
            let _ = started_tx.send(*item);
            work_gate.wait();
            *item * 2
        };
        let on_boundary = move |_state: &mut Vec<(usize, u32)>, _pause: &WorkPause| {
            count_for_boundary.fetch_add(1, Ordering::SeqCst);
            let _ = boundary_tx.send(());
            RunControl::Continue
        };
        let done = spawn_run(
            vec![21u32],
            budget,
            cancel,
            Vec::new(),
            work,
            |state: &mut Vec<(usize, u32)>, index: usize, result: u32| {
                state.push((index, result));
                RunControl::Continue
            },
            on_boundary,
        );
        assert_eq!(
            started_rx
                .recv_timeout(TEST_TIMEOUT)
                .expect("item must start"),
            21
        );
        for _ in 0..2 {
            boundary_rx
                .recv_timeout(TEST_TIMEOUT)
                .expect("boundary must be polled while waiting");
        }
        gate.open();
        let (outcome, delivered) = done.recv_timeout(TEST_TIMEOUT).expect("run must finish");
        assert_eq!(
            outcome,
            OrderedRunOutcome {
                cancelled: false,
                completed: 1,
            }
        );
        assert_eq!(delivered, vec![(0, 42)]);
        assert!(
            boundary_count.load(Ordering::SeqCst) >= 3,
            "boundary must also run after settled results are processed"
        );
    }

    #[test]
    fn full_profile_runs_up_to_the_logical_core_capacity() {
        let budget = WorkBudget::with_cores(LoadProfile::Full, 4);
        let cancel = CancelToken::new();
        let gate = Gate::new();
        let work_gate = Arc::clone(&gate);
        let active = Arc::new(AtomicUsize::new(0));
        let work_active = Arc::clone(&active);
        let peak = Arc::new(AtomicUsize::new(0));
        let work_peak = Arc::clone(&peak);
        let (started_tx, started_rx) = unbounded::<u32>();

        let work = move |item: &u32| -> u32 {
            let now = work_active.fetch_add(1, Ordering::SeqCst) + 1;
            work_peak.fetch_max(now, Ordering::SeqCst);
            let _ = started_tx.send(*item);
            work_gate.wait();
            work_active.fetch_sub(1, Ordering::SeqCst);
            *item * 10
        };
        let done = spawn_run(
            vec![0u32, 1, 2, 3, 4, 5],
            budget,
            cancel,
            Vec::new(),
            work,
            |state: &mut Vec<(usize, u32)>, index: usize, result: u32| {
                state.push((index, result));
                RunControl::Continue
            },
            |_state: &mut Vec<(usize, u32)>, _pause: &WorkPause| RunControl::Continue,
        );

        let mut started = Vec::new();
        for _ in 0..4 {
            started.push(
                started_rx
                    .recv_timeout(TEST_TIMEOUT)
                    .expect("four workers must start"),
            );
        }
        assert!(
            started_rx.recv_timeout(NEGATIVE_WINDOW).is_err(),
            "a fifth item must not start while four permits are held"
        );
        gate.open();
        let (outcome, delivered) = done.recv_timeout(TEST_TIMEOUT).expect("run must finish");
        assert_eq!(
            outcome,
            OrderedRunOutcome {
                cancelled: false,
                completed: 6,
            }
        );
        assert_eq!(peak.load(Ordering::SeqCst), 4);
        assert_eq!(
            delivered,
            vec![(0, 0), (1, 10), (2, 20), (3, 30), (4, 40), (5, 50)]
        );
        while let Ok(index) = started_rx.try_recv() {
            started.push(index);
        }
        started.sort_unstable();
        assert_eq!(started, vec![0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn light_profile_runs_one_item_at_a_time() {
        let budget = WorkBudget::with_cores(LoadProfile::Light, 4);
        let cancel = CancelToken::new();
        let gate = Gate::new();
        let work_gate = Arc::clone(&gate);
        let active = Arc::new(AtomicUsize::new(0));
        let work_active = Arc::clone(&active);
        let peak = Arc::new(AtomicUsize::new(0));
        let work_peak = Arc::clone(&peak);
        let (started_tx, started_rx) = unbounded::<u32>();

        let work = move |item: &u32| -> u32 {
            let now = work_active.fetch_add(1, Ordering::SeqCst) + 1;
            work_peak.fetch_max(now, Ordering::SeqCst);
            let _ = started_tx.send(*item);
            work_gate.wait();
            work_active.fetch_sub(1, Ordering::SeqCst);
            *item
        };
        let done = spawn_run(
            vec![10u32, 11, 12, 13],
            budget,
            cancel,
            Vec::new(),
            work,
            |state: &mut Vec<(usize, u32)>, index: usize, result: u32| {
                state.push((index, result));
                RunControl::Continue
            },
            |_state: &mut Vec<(usize, u32)>, _pause: &WorkPause| RunControl::Continue,
        );

        let first = started_rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("first item must start");
        assert!((10..=13).contains(&first));
        assert!(
            started_rx.recv_timeout(NEGATIVE_WINDOW).is_err(),
            "Light must not run a second item while the first is gated"
        );
        gate.open();
        let (outcome, delivered) = done.recv_timeout(TEST_TIMEOUT).expect("run must finish");
        assert_eq!(
            outcome,
            OrderedRunOutcome {
                cancelled: false,
                completed: 4,
            }
        );
        assert_eq!(peak.load(Ordering::SeqCst), 1);
        assert_eq!(delivered, vec![(0, 10), (1, 11), (2, 12), (3, 13)]);
        let mut started = vec![first];
        while let Ok(index) = started_rx.try_recv() {
            started.push(index);
        }
        started.sort_unstable();
        assert_eq!(started, vec![10, 11, 12, 13]);
    }

    #[test]
    fn out_of_order_completion_is_delivered_in_original_index_order() {
        let budget = WorkBudget::with_cores(LoadProfile::Full, 4);
        let cancel = CancelToken::new();
        let gates: Vec<Arc<Gate>> = (0..4).map(|_| Gate::new()).collect();
        let work_gates = gates.clone();
        let (started_tx, started_rx) = unbounded::<u32>();
        let (finished_tx, finished_rx) = unbounded::<u32>();

        let work = move |item: &u32| -> u32 {
            let index = *item as usize;
            let _ = started_tx.send(*item);
            work_gates[index].wait();
            let _ = finished_tx.send(*item);
            *item * 10
        };
        let done = spawn_run(
            vec![0u32, 1, 2, 3],
            budget,
            cancel,
            Vec::new(),
            work,
            |state: &mut Vec<(usize, u32)>, index: usize, result: u32| {
                state.push((index, result));
                RunControl::Continue
            },
            |_state: &mut Vec<(usize, u32)>, _pause: &WorkPause| RunControl::Continue,
        );

        for _ in 0..4 {
            started_rx
                .recv_timeout(TEST_TIMEOUT)
                .expect("all items must start");
        }
        for index in [3u32, 2, 1, 0] {
            gates[index as usize].open();
            assert_eq!(
                finished_rx
                    .recv_timeout(TEST_TIMEOUT)
                    .expect("item must finish"),
                index
            );
        }
        let (outcome, delivered) = done.recv_timeout(TEST_TIMEOUT).expect("run must finish");
        assert_eq!(
            outcome,
            OrderedRunOutcome {
                cancelled: false,
                completed: 4,
            }
        );
        assert_eq!(delivered, vec![(0, 0), (1, 10), (2, 20), (3, 30)]);
    }

    #[test]
    fn permit_is_released_before_on_result_runs() {
        let budget = WorkBudget::with_cores(LoadProfile::Light, 4);
        let cancel = CancelToken::new();
        let items = [5u32];
        let mut observed = Vec::new();
        let outcome = run_ordered_parallel(
            &items,
            &budget,
            &cancel,
            &mut observed,
            |item: &u32| *item + 1,
            |state: &mut Vec<(usize, u32, bool)>, index: usize, result: u32| {
                let free_while_committing = acquire_probe(&budget);
                state.push((index, result, free_while_committing));
                RunControl::Continue
            },
            |_state: &mut Vec<(usize, u32, bool)>, _pause: &WorkPause| RunControl::Continue,
        );
        assert_eq!(
            outcome,
            OrderedRunOutcome {
                cancelled: false,
                completed: 1,
            }
        );
        assert_eq!(observed, vec![(0, 6, true)]);
        assert!(acquire_probe(&budget));
    }

    #[test]
    fn cancellation_keeps_in_flight_results_in_order_and_skips_unstarted_items() {
        let budget = WorkBudget::with_cores(LoadProfile::Full, 2);
        let cancel = CancelToken::new();
        let gate0 = Gate::new();
        let gate1 = Gate::new();
        let work_gate0 = Arc::clone(&gate0);
        let work_gate1 = Arc::clone(&gate1);
        let (started_tx, started_rx) = unbounded::<u32>();
        let (finished_tx, finished_rx) = unbounded::<u32>();

        let work = move |item: &u32| -> u32 {
            let _ = started_tx.send(*item);
            match *item {
                0 => {
                    work_gate0.wait();
                    let _ = finished_tx.send(0);
                    100
                }
                1 => {
                    work_gate1.wait();
                    let _ = finished_tx.send(1);
                    101
                }
                other => 100 + other,
            }
        };

        let pause_requested = Arc::new(AtomicBool::new(false));
        let pause_flag = Arc::clone(&pause_requested);
        let (paused_tx, paused_rx) = bounded::<()>(1);
        let mut paused_yet = false;
        let on_boundary = move |_state: &mut Vec<(usize, u32)>, pause: &WorkPause| {
            if !paused_yet && pause_flag.load(Ordering::Acquire) {
                pause.pause();
                paused_yet = true;
                let _ = paused_tx.send(());
            }
            RunControl::Continue
        };
        let done = spawn_run(
            vec![0u32, 1, 2, 3],
            budget.clone(),
            cancel.clone(),
            Vec::new(),
            work,
            |state: &mut Vec<(usize, u32)>, index: usize, result: u32| {
                state.push((index, result));
                RunControl::Continue
            },
            on_boundary,
        );

        let mut started = Vec::new();
        for _ in 0..2 {
            started.push(
                started_rx
                    .recv_timeout(TEST_TIMEOUT)
                    .expect("items must start"),
            );
        }
        started.sort_unstable();
        assert_eq!(started, vec![0, 1]);

        pause_requested.store(true, Ordering::Release);
        paused_rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("boundary must pause the run");
        gate1.open();
        assert_eq!(
            finished_rx
                .recv_timeout(TEST_TIMEOUT)
                .expect("item 1 must finish early"),
            1
        );

        cancel.cancel();
        gate0.open();
        let (outcome, delivered) = done
            .recv_timeout(TEST_TIMEOUT)
            .expect("cancelled run must return promptly");
        assert_eq!(
            outcome,
            OrderedRunOutcome {
                cancelled: true,
                completed: 2,
            }
        );
        assert_eq!(delivered, vec![(0, 100), (1, 101)]);
        while let Ok(index) = started_rx.try_recv() {
            started.push(index);
        }
        started.sort_unstable();
        assert_eq!(
            started,
            vec![0, 1],
            "unstarted items must not start after cancellation"
        );
        assert!(
            acquire_probe(&budget),
            "permits must be released after cancellation"
        );
    }

    #[test]
    fn cancelled_wait_with_zero_permits_returns_promptly_and_does_not_leak() {
        let budget = WorkBudget::with_cores(LoadProfile::Light, 4);
        budget.set_sample(LoadSample::new(1.0, 1.0, 1.0));
        assert_eq!(budget.background_limit(), 0);
        let cancel = CancelToken::new();
        let started = Arc::new(AtomicUsize::new(0));
        let work_started = Arc::clone(&started);
        let work = move |item: &u32| -> u32 {
            work_started.fetch_add(1, Ordering::SeqCst);
            *item
        };
        let (active_tx, active_rx) = bounded::<()>(1);
        let mut boundary_count = 0usize;
        let on_boundary = move |_state: &mut Vec<(usize, u32)>, _pause: &WorkPause| {
            boundary_count += 1;
            if boundary_count == 2 {
                let _ = active_tx.send(());
            }
            RunControl::Continue
        };
        let done = spawn_run(
            vec![1u32, 2, 3],
            budget.clone(),
            cancel.clone(),
            Vec::new(),
            work,
            |state: &mut Vec<(usize, u32)>, index: usize, result: u32| {
                state.push((index, result));
                RunControl::Continue
            },
            on_boundary,
        );

        active_rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("run must be active");
        let cancelling = cancel.clone();
        let cancel_thread = thread::spawn(move || cancelling.cancel());
        let (outcome, delivered) = done
            .recv_timeout(TEST_TIMEOUT)
            .expect("cancelled wait must return promptly");
        cancel_thread.join().expect("cancel thread");
        assert_eq!(
            outcome,
            OrderedRunOutcome {
                cancelled: true,
                completed: 0,
            }
        );
        assert_eq!(delivered, [] as [(usize, u32); 0]);
        assert_eq!(
            started.load(Ordering::SeqCst),
            0,
            "no item may start while zero permits are granted"
        );
        budget.set_sample(LoadSample::ZERO);
        assert!(
            acquire_probe(&budget),
            "a fresh acquisition must succeed after the cancelled run"
        );
    }

    #[test]
    fn cancel_from_another_thread_while_waiting_for_a_permit_after_pressure_spike() {
        let budget = WorkBudget::with_cores(LoadProfile::Light, 2);
        let cancel = CancelToken::new();
        let gates: Vec<Arc<Gate>> = (0..2).map(|_| Gate::new()).collect();
        let work_gates = gates.clone();
        let (started_tx, started_rx) = unbounded::<usize>();

        let work = move |item: &usize| -> usize {
            let _ = started_tx.send(*item);
            work_gates[*item].wait();
            100 + *item
        };
        let done = spawn_run(
            vec![0usize, 1],
            budget.clone(),
            cancel.clone(),
            Vec::new(),
            work,
            |state: &mut Vec<(usize, usize)>, index: usize, result: usize| {
                state.push((index, result));
                RunControl::Continue
            },
            |_state: &mut Vec<(usize, usize)>, _pause: &WorkPause| RunControl::Continue,
        );

        let in_flight = started_rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("one item must start");
        assert!(in_flight <= 1);
        budget.set_sample(LoadSample::new(1.0, 1.0, 1.0));
        let cancelling = cancel.clone();
        let (cancel_done_tx, cancel_done_rx) = bounded::<()>(1);
        let cancel_thread = thread::spawn(move || {
            cancelling.cancel();
            let _ = cancel_done_tx.send(());
        });
        cancel_done_rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("cancel must be raised");
        gates[in_flight].open();
        let (outcome, delivered) = done
            .recv_timeout(TEST_TIMEOUT)
            .expect("cancelled run must return promptly");
        cancel_thread.join().expect("cancel thread");
        assert_eq!(
            outcome,
            OrderedRunOutcome {
                cancelled: true,
                completed: 1,
            }
        );
        assert_eq!(delivered, vec![(in_flight, 100 + in_flight)]);
        let mut started: Vec<usize> = vec![in_flight];
        while let Ok(index) = started_rx.try_recv() {
            started.push(index);
        }
        started.sort_unstable();
        assert_eq!(
            started,
            vec![in_flight],
            "the waiting item must not start after cancellation"
        );
        budget.set_sample(LoadSample::ZERO);
        assert!(
            acquire_probe(&budget),
            "permits must not leak after the cancelled wait"
        );
    }

    #[test]
    fn pause_blocks_new_items_until_resume() {
        let budget = WorkBudget::with_cores(LoadProfile::Full, 1);
        let cancel = CancelToken::new();
        let gate0 = Gate::new();
        let work_gate0 = Arc::clone(&gate0);
        let (started_tx, started_rx) = unbounded::<u32>();
        let work = move |item: &u32| -> u32 {
            let _ = started_tx.send(*item);
            if *item == 0 {
                work_gate0.wait();
            }
            *item * 7
        };

        let pause_requested = Arc::new(AtomicBool::new(false));
        let can_resume = Arc::new(AtomicBool::new(false));
        let pause_flag = Arc::clone(&pause_requested);
        let resume_flag = Arc::clone(&can_resume);
        let (paused_tx, paused_rx) = bounded::<()>(1);
        let mut paused_yet = false;
        let on_boundary = move |_state: &mut Vec<(usize, u32)>, pause: &WorkPause| {
            if !paused_yet && pause_flag.load(Ordering::Acquire) {
                pause.pause();
                paused_yet = true;
                let _ = paused_tx.send(());
            } else if resume_flag.load(Ordering::Acquire) {
                pause.resume();
            }
            RunControl::Continue
        };
        let done = spawn_run(
            vec![0u32, 1],
            budget,
            cancel,
            Vec::new(),
            work,
            |state: &mut Vec<(usize, u32)>, index: usize, result: u32| {
                state.push((index, result));
                RunControl::Continue
            },
            on_boundary,
        );

        assert_eq!(
            started_rx
                .recv_timeout(TEST_TIMEOUT)
                .expect("item 0 must start"),
            0
        );
        pause_requested.store(true, Ordering::Release);
        paused_rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("boundary must pause the run");
        gate0.open();
        assert!(
            started_rx.recv_timeout(NEGATIVE_WINDOW).is_err(),
            "item 1 must not start while paused"
        );
        can_resume.store(true, Ordering::Release);
        assert_eq!(
            started_rx
                .recv_timeout(TEST_TIMEOUT)
                .expect("item 1 must start after resume"),
            1
        );
        let (outcome, delivered) = done.recv_timeout(TEST_TIMEOUT).expect("run must finish");
        assert_eq!(
            outcome,
            OrderedRunOutcome {
                cancelled: false,
                completed: 2,
            }
        );
        assert_eq!(delivered, vec![(0, 0), (1, 7)]);
    }

    #[test]
    fn stop_from_on_result_stops_dispatch_and_discards_later_results() {
        let budget = WorkBudget::with_cores(LoadProfile::Full, 2);
        let cancel = CancelToken::new();
        let gate0 = Gate::new();
        let gate1 = Gate::new();
        let work_gate0 = Arc::clone(&gate0);
        let work_gate1 = Arc::clone(&gate1);
        let (started_tx, started_rx) = unbounded::<u32>();
        let work = move |item: &u32| -> u32 {
            let _ = started_tx.send(*item);
            match *item {
                0 => {
                    work_gate0.wait();
                    10
                }
                1 => {
                    work_gate1.wait();
                    11
                }
                _ => 12,
            }
        };

        let pause_requested = Arc::new(AtomicBool::new(false));
        let pause_flag = Arc::clone(&pause_requested);
        let (paused_tx, paused_rx) = bounded::<()>(1);
        let mut paused_yet = false;
        let on_boundary = move |_state: &mut Vec<(usize, u32)>, pause: &WorkPause| {
            if !paused_yet && pause_flag.load(Ordering::Acquire) {
                pause.pause();
                paused_yet = true;
                let _ = paused_tx.send(());
            }
            RunControl::Continue
        };
        let done = spawn_run(
            vec![0u32, 1, 2],
            budget.clone(),
            cancel,
            Vec::new(),
            work,
            |state: &mut Vec<(usize, u32)>, index: usize, result: u32| {
                state.push((index, result));
                if index == 0 {
                    RunControl::Stop
                } else {
                    RunControl::Continue
                }
            },
            on_boundary,
        );

        let mut started = Vec::new();
        for _ in 0..2 {
            started.push(
                started_rx
                    .recv_timeout(TEST_TIMEOUT)
                    .expect("items 0 and 1 must start"),
            );
        }
        started.sort_unstable();
        assert_eq!(started, vec![0, 1]);
        pause_requested.store(true, Ordering::Release);
        paused_rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("boundary must pause dispatch");
        gate0.open();
        gate1.open();
        let (outcome, delivered) = done
            .recv_timeout(TEST_TIMEOUT)
            .expect("stopped run must finish");
        assert_eq!(
            outcome,
            OrderedRunOutcome {
                cancelled: false,
                completed: 1,
            }
        );
        assert_eq!(delivered, vec![(0, 10)]);
        while let Ok(index) = started_rx.try_recv() {
            started.push(index);
        }
        started.sort_unstable();
        assert_eq!(started, vec![0, 1], "item 2 must not start after Stop");
        assert!(
            acquire_probe(&budget),
            "permits must be released after Stop"
        );
    }

    #[test]
    fn stop_from_on_boundary_stops_dispatch_and_stops_delivering() {
        let budget = WorkBudget::with_cores(LoadProfile::Full, 1);
        let cancel = CancelToken::new();
        let gate0 = Gate::new();
        let work_gate0 = Arc::clone(&gate0);
        let (started_tx, started_rx) = unbounded::<u32>();
        let work = move |item: &u32| -> u32 {
            let _ = started_tx.send(*item);
            if *item == 0 {
                work_gate0.wait();
            }
            10 + *item
        };

        let stop_requested = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop_requested);
        let (stopped_tx, stopped_rx) = bounded::<()>(1);
        let mut stopped_sent = false;
        let on_boundary = move |_state: &mut Vec<(usize, u32)>, pause: &WorkPause| {
            if !stopped_sent && stop_flag.load(Ordering::Acquire) {
                pause.pause();
                stopped_sent = true;
                let _ = stopped_tx.send(());
                RunControl::Stop
            } else {
                RunControl::Continue
            }
        };
        let done = spawn_run(
            vec![0u32, 1],
            budget.clone(),
            cancel,
            Vec::new(),
            work,
            |state: &mut Vec<(usize, u32)>, index: usize, result: u32| {
                state.push((index, result));
                RunControl::Continue
            },
            on_boundary,
        );

        assert_eq!(
            started_rx
                .recv_timeout(TEST_TIMEOUT)
                .expect("item 0 must start"),
            0
        );
        stop_requested.store(true, Ordering::Release);
        stopped_rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("boundary must stop the run");
        gate0.open();
        let (outcome, delivered) = done
            .recv_timeout(TEST_TIMEOUT)
            .expect("stopped run must finish");
        assert_eq!(
            outcome,
            OrderedRunOutcome {
                cancelled: false,
                completed: 0,
            }
        );
        assert!(
            delivered.is_empty(),
            "an in-flight result must not be delivered after Stop"
        );
        let mut started: Vec<u32> = vec![0];
        while let Ok(index) = started_rx.try_recv() {
            started.push(index);
        }
        started.sort_unstable();
        assert_eq!(started, vec![0], "item 1 must not start after Stop");
        assert!(
            acquire_probe(&budget),
            "permits must be released after Stop"
        );
    }

    #[test]
    fn runner_workers_request_the_profiles_thread_qos_class() {
        let cases = [
            (LoadProfile::Light, ThreadQosClass::Background),
            (LoadProfile::Balanced, ThreadQosClass::Background),
            (LoadProfile::High, ThreadQosClass::Background),
            (LoadProfile::Full, ThreadQosClass::Normal),
        ];
        for (profile, expected) in cases {
            let recording = Arc::new(RecordingThreadQos::new());
            let budget = WorkBudget::with_cores(profile, 2).with_thread_qos(Arc::clone(&recording));
            let items = vec![10u32, 20];
            let cancel = CancelToken::new();
            let mut results = Vec::new();
            let outcome = run_ordered_parallel(
                &items,
                &budget,
                &cancel,
                &mut results,
                |item: &u32| *item,
                |state: &mut Vec<u32>, _index: usize, result: u32| {
                    state.push(result);
                    RunControl::Continue
                },
                |_state: &mut Vec<u32>, _pause: &WorkPause| RunControl::Continue,
            );
            assert_eq!(
                outcome,
                OrderedRunOutcome {
                    cancelled: false,
                    completed: 2,
                }
            );
            assert_eq!(results, vec![10, 20]);

            let calls = recording.calls();
            assert!(
                !calls.is_empty(),
                "{profile:?}: the scoped workers record their class: {calls:?}"
            );
            assert!(
                calls.iter().all(|(_, class)| *class == expected),
                "{profile:?}: expected {expected:?}, recorded {calls:?}"
            );
            let coordinator = thread::current().id();
            assert!(
                calls.iter().all(|(worker, _)| *worker != coordinator),
                "{profile:?}: the coordinator thread never requests a worker class"
            );
            // Each worker records its starting class once and only requests
            // again when the live profile's class changes: one or two items
            // per worker is at most one call per thread.
            let distinct_threads: std::collections::HashSet<_> =
                calls.iter().map(|(thread, _)| *thread).collect();
            assert_eq!(
                calls.len(),
                distinct_threads.len(),
                "{profile:?}: unchanged per-item re-evaluations do not re-request: {calls:?}"
            );
        }
    }

    /// Switching the live profile mid-run changes the class the runner's
    /// workers request for their next work item: starting at Balanced
    /// requests Background, then switching to Full requests Normal for the
    /// remaining work, and each change is requested only once per thread.
    #[test]
    fn runner_workers_re_evaluate_thread_qos_when_the_live_profile_changes() {
        let recording = Arc::new(RecordingThreadQos::new());
        let budget = WorkBudget::with_cores(LoadProfile::Balanced, 1)
            .with_thread_qos(Arc::clone(&recording));
        let items = vec![1u32, 2, 3, 4];
        let cancel = CancelToken::new();
        let mut results = Vec::new();
        let switch_budget = budget.clone();
        let outcome = run_ordered_parallel(
            &items,
            &budget,
            &cancel,
            &mut results,
            |item: &u32| {
                let value = *item;
                if value == 1 {
                    // The first work unit runs at Background, then the
                    // profile switches to Full while the run is in flight:
                    // the next work unit must request Normal.
                    switch_budget.set_profile(LoadProfile::Full);
                }
                value
            },
            |state: &mut Vec<u32>, _index: usize, result: u32| {
                state.push(result);
                RunControl::Continue
            },
            |_state: &mut Vec<u32>, _pause: &WorkPause| RunControl::Continue,
        );
        assert!(!outcome.cancelled);
        assert_eq!(results.len(), 4);
        let calls = recording.calls();
        assert!(
            calls
                .iter()
                .any(|(_, class)| *class == ThreadQosClass::Background),
            "the thread started at Background below Full: {calls:?}"
        );
        assert!(
            calls
                .iter()
                .any(|(_, class)| *class == ThreadQosClass::Normal),
            "the profile change to Full reached the running worker: {calls:?}"
        );
    }
}
