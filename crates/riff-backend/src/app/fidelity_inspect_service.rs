//! The Fidelity inspect worker: the in-memory spectrogram and loudness
//! histogram data path behind a backend app-layer service seam (ADR 0006), on
//! its own worker thread — spawned and joined by the Composition Root.
//!
//! The front end ([`FidelityInspectService`]) submits one Track inspection at
//! a time. This worker is latest-request-wins: a new submission replaces any
//! pending request, superseded pending requests are dropped, and only one
//! inspection is ever in flight. Every settled result carries its Track id so
//! the frontend can discard a stale result after the pane moved on. The worker
//! takes one interactive-reserve permit from the shared [`WorkBudget`] around
//! only the inspector call, never a background permit, never touches the
//! Application Store, and exits when its stop lever is raised or its cancel
//! token is cancelled.

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use riff_library::app::errors::LibraryError;
use riff_library::infra::ports::FidelityInspector;
use riff_library::infra::ports::TrackInspection;
use riff_load_balancer::app::cancel_token::CancelToken;
use riff_load_balancer::app::work_budget::WorkBudget;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::app::MutexExt;
use crate::app::WORKER_POLL;
use crate::app::worker_channel::{OutcomeReceiver, OutcomeSender, outcome_pair};
use crate::domain::TrackId;

/// One completed inspection, tagged with the Track it was requested for.
///
/// Results can arrive after the Fidelity pane has moved to another Track; the
/// frontend compares [`Self::track_id`] with the Track currently shown and
/// drops a stale result.
#[derive(Debug, Clone)]
pub struct FidelityInspectResult {
    /// The Track the inspection was requested for.
    pub track_id: TrackId,
    /// The inspector's bounded grid and histogram, or a typed failure.
    pub result: Result<TrackInspection, LibraryError>,
}

/// The Fidelity inspect front end: submit a Track and poll settled results.
pub trait FidelityInspectService: Send + Sync {
    /// Request inspection of one Track. Replaces any pending request; a new
    /// submission never queues behind an older pending one.
    fn inspect(&self, track_id: TrackId);

    /// Drain the next settled inspection result, if one has finished.
    fn poll(&self) -> Option<FidelityInspectResult>;
}

/// The front-end handle over the channels the worker reads and writes.
pub struct FidelityInspectHandle {
    pending: Arc<Mutex<Option<TrackId>>>,
    wake_tx: Sender<()>,
    results: OutcomeReceiver<FidelityInspectResult>,
}

/// The blocking half: inspects one requested Track at a time.
pub struct FidelityInspectWorker {
    pending: Arc<Mutex<Option<TrackId>>>,
    wake_rx: Receiver<()>,
    results_tx: OutcomeSender<FidelityInspectResult>,
    inspector: Arc<dyn FidelityInspector>,
    stop: Arc<AtomicBool>,
    budget: WorkBudget,
    cancel: CancelToken,
}

impl FidelityInspectHandle {
    /// Wire one handle/worker pair over the inspector adapter, stop lever,
    /// shared work budget (its interactive reserve only), and cancel token.
    pub fn new(
        inspector: Arc<dyn FidelityInspector>,
        stop: Arc<AtomicBool>,
        budget: WorkBudget,
        cancel: CancelToken,
    ) -> (Self, FidelityInspectWorker) {
        // A stop raised while the inspector waits for an interactive permit
        // aborts the wait through the token.
        cancel.observe_stop(Arc::clone(&stop));
        let pending = Arc::new(Mutex::new(None));
        let (wake_tx, wake_rx) = bounded(1);
        let (results_tx, results) = outcome_pair();
        (
            Self {
                pending: Arc::clone(&pending),
                wake_tx,
                results,
            },
            FidelityInspectWorker {
                pending,
                wake_rx,
                results_tx,
                inspector,
                stop,
                budget,
                cancel,
            },
        )
    }
}

impl FidelityInspectService for FidelityInspectHandle {
    fn inspect(&self, track_id: TrackId) {
        *self.pending.lock_or_recover() = Some(track_id);
        // A full wake channel already has a wake pending, so the worker will
        // observe this newest pending request when it next checks.
        let _ = self.wake_tx.try_send(());
    }

    fn poll(&self) -> Option<FidelityInspectResult> {
        self.results.poll()
    }
}

impl FidelityInspectWorker {
    /// Serve the newest pending request until the stop lever is raised, the
    /// cancel token is cancelled, or the front end disconnects.
    ///
    /// One interactive-reserve permit guards `inspect_track` only. A request
    /// waits for that reserve, never for background permits; a cancelled or
    /// stopped worker drops a pending request without inspecting it. An
    /// in-flight inspection finishes and publishes its result before the
    /// worker exits.
    pub fn run(self) {
        let Self {
            pending,
            wake_rx,
            results_tx,
            inspector,
            stop,
            budget,
            cancel,
        } = self;
        while !stop.load(Ordering::Relaxed) && !cancel.is_cancelled() {
            let Some(track_id) = pending.lock_or_recover().take() else {
                match wake_rx.recv_timeout(WORKER_POLL) {
                    Ok(()) | Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            };
            if stop.load(Ordering::Relaxed) || cancel.is_cancelled() {
                break;
            }
            let Ok(permit) = budget.acquire_interactive(&cancel) else {
                break;
            };
            if stop.load(Ordering::Relaxed) || cancel.is_cancelled() {
                drop(permit);
                break;
            }
            let result = inspector.inspect_track(&track_id);
            drop(permit);
            results_tx.publish(FidelityInspectResult { track_id, result });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::unbounded;
    use riff_library::infra::ports::Spectrogram;
    use riff_load_balancer::app::work_budget::LoadProfile;
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    struct BlockingInspector {
        calls: Arc<Mutex<Vec<TrackId>>>,
        entered_tx: Sender<TrackId>,
        first_release: Mutex<Option<Receiver<()>>>,
        fail_for: Option<TrackId>,
    }

    impl BlockingInspector {
        fn inspection(track_id: &TrackId) -> TrackInspection {
            TrackInspection {
                track_id: track_id.clone(),
                spectrogram: Spectrogram {
                    width: 1,
                    height: 1,
                    values: vec![0],
                    max_frequency_hz: 22_050,
                    duration_secs: 1.0,
                },
                loudness_histogram: vec![0; 120],
            }
        }
    }

    impl FidelityInspector for BlockingInspector {
        fn inspect_track(&self, id: &TrackId) -> Result<TrackInspection, LibraryError> {
            self.calls.lock().unwrap().push(id.clone());
            let _ = self.entered_tx.send(id.clone());
            if let Some(release) = self.first_release.lock().unwrap().take() {
                let _ = release.recv();
            }
            if self.fail_for.as_ref() == Some(id) {
                return Err(LibraryError::Fidelity(format!(
                    "{}: synthetic decode failure",
                    id.0
                )));
            }
            Ok(Self::inspection(id))
        }
    }

    fn id(name: &str) -> TrackId {
        TrackId(name.to_owned())
    }

    struct Harness {
        service: FidelityInspectHandle,
        handle: Option<JoinHandle<()>>,
        stop: Arc<AtomicBool>,
        entered_rx: Receiver<TrackId>,
        release_tx: Sender<()>,
        calls: Arc<Mutex<Vec<TrackId>>>,
    }

    impl Harness {
        fn new(fail_for: Option<TrackId>, block_first: bool) -> Self {
            Self::with_budget(
                fail_for,
                block_first,
                WorkBudget::with_cores(LoadProfile::Full, 2),
                CancelToken::new(),
            )
        }

        fn with_budget(
            fail_for: Option<TrackId>,
            block_first: bool,
            budget: WorkBudget,
            cancel: CancelToken,
        ) -> Self {
            let (entered_tx, entered_rx) = unbounded();
            let (release_tx, release_rx) = bounded(1);
            let calls = Arc::new(Mutex::new(Vec::new()));
            let inspector = Arc::new(BlockingInspector {
                calls: Arc::clone(&calls),
                entered_tx,
                first_release: Mutex::new(block_first.then_some(release_rx)),
                fail_for,
            });
            let stop = Arc::new(AtomicBool::new(false));
            let (service, worker) =
                FidelityInspectHandle::new(inspector, Arc::clone(&stop), budget, cancel);
            let handle = thread::spawn(move || worker.run());
            Self {
                service,
                handle: Some(handle),
                stop,
                entered_rx,
                release_tx,
                calls,
            }
        }

        fn join(&mut self) {
            self.handle
                .take()
                .expect("the worker has not been joined")
                .join()
                .expect("the worker ends cleanly");
        }
    }

    #[test]
    fn test_latest_request_wins_and_superseded_pending_are_dropped() {
        let mut harness = Harness::new(None, true);

        harness.service.inspect(id("one"));
        assert_eq!(
            harness
                .entered_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap(),
            id("one"),
            "the first request starts immediately"
        );
        // Both land while the first inspection is in flight. The later one
        // replaces the earlier pending request.
        harness.service.inspect(id("two"));
        harness.service.inspect(id("three"));
        harness.release_tx.send(()).unwrap();
        assert_eq!(
            harness
                .entered_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap(),
            id("three"),
            "the superseded pending request is dropped"
        );

        harness.stop.store(true, Ordering::Relaxed);
        harness.join();

        let first = harness.service.poll().expect("first settled result");
        assert_eq!(first.track_id, id("one"));
        assert!(first.result.is_ok());
        let second = harness.service.poll().expect("second settled result");
        assert_eq!(second.track_id, id("three"));
        assert!(second.result.is_ok());
        assert!(harness.service.poll().is_none());
        assert_eq!(
            *harness.calls.lock().unwrap(),
            vec![id("one"), id("three")],
            "only the in-flight Track and the newest pending Track are inspected"
        );
    }

    #[test]
    fn test_result_carries_track_id_on_failure() {
        let mut harness = Harness::new(Some(id("bad")), false);

        harness.service.inspect(id("bad"));
        assert_eq!(
            harness
                .entered_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap(),
            id("bad")
        );
        harness.stop.store(true, Ordering::Relaxed);
        harness.join();

        let settled = harness.service.poll().expect("settled failure");
        assert_eq!(settled.track_id, id("bad"));
        match settled.result {
            Err(LibraryError::Fidelity(message)) => {
                assert!(
                    message.contains("bad"),
                    "reason carries the path: {message}"
                );
            }
            other => panic!("expected a typed Fidelity error, got {other:?}"),
        }
    }

    #[test]
    fn test_worker_stops_and_joins_on_shutdown_with_blocking_inspector() {
        let mut harness = Harness::new(None, true);

        harness.service.inspect(id("inflight"));
        assert_eq!(
            harness
                .entered_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap(),
            id("inflight")
        );
        harness.stop.store(true, Ordering::Relaxed);
        harness.service.inspect(id("pending-after-stop"));
        harness.release_tx.send(()).unwrap();
        harness.join();

        assert_eq!(
            *harness.calls.lock().unwrap(),
            vec![id("inflight")],
            "no pending request starts after the stop lever is raised"
        );
        let settled = harness.service.poll().expect("in-flight result");
        assert_eq!(settled.track_id, id("inflight"));
        assert!(settled.result.is_ok());
        assert!(harness.service.poll().is_none());
    }

    #[test]
    fn test_idle_worker_stops_and_joins_on_shutdown() {
        let mut harness = Harness::new(None, false);
        harness.stop.store(true, Ordering::Relaxed);
        harness.join();
        assert!(harness.calls.lock().unwrap().is_empty());
        assert!(harness.service.poll().is_none());
    }

    #[test]
    fn test_inspector_takes_the_interactive_reserve_and_never_waits_on_background_permits() {
        let budget = WorkBudget::with_cores(LoadProfile::Full, 1);
        assert_eq!(budget.background_limit(), 1);
        let background = budget
            .acquire_background(&CancelToken::new())
            .expect("hold the only background permit");
        let interactive_one = budget
            .acquire_interactive(&CancelToken::new())
            .expect("hold the first interactive permit");
        let interactive_two = budget
            .acquire_interactive(&CancelToken::new())
            .expect("hold the second interactive permit");
        let mut harness = Harness::with_budget(None, false, budget, CancelToken::new());

        harness.service.inspect(id("one"));
        assert!(
            harness
                .entered_rx
                .recv_timeout(Duration::from_millis(100))
                .is_err(),
            "an inspection waits while the interactive reserve is fully held"
        );
        drop(interactive_one);
        assert_eq!(
            harness
                .entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("the inspection runs once an interactive permit frees"),
            id("one"),
            "the inspector never queues behind the saturated background pool"
        );
        harness.stop.store(true, Ordering::Relaxed);
        harness.join();
        let settled = harness.service.poll().expect("settled inspection");
        assert_eq!(settled.track_id, id("one"));
        assert!(settled.result.is_ok());
        assert!(harness.service.poll().is_none());
        drop(interactive_two);
        drop(background);
    }

    #[test]
    fn test_cancel_token_interrupts_a_pending_inspection_and_exits_the_worker() {
        let budget = WorkBudget::with_cores(LoadProfile::Full, 1);
        let _hold_one = budget
            .acquire_interactive(&CancelToken::new())
            .expect("hold the first interactive permit");
        let _hold_two = budget
            .acquire_interactive(&CancelToken::new())
            .expect("hold the second interactive permit");
        let cancel = CancelToken::new();
        let mut harness = Harness::with_budget(None, false, budget, cancel.clone());
        harness.service.inspect(id("waiting"));
        thread::sleep(Duration::from_millis(50));

        let cancelled_at = Instant::now();
        cancel.cancel();
        harness.join();
        assert!(
            cancelled_at.elapsed() < Duration::from_secs(1),
            "a cancelled wait for the interactive reserve exits promptly"
        );
        assert!(harness.calls.lock().unwrap().is_empty());
        assert!(harness.service.poll().is_none());
    }

    #[test]
    fn test_inspector_worker_never_requests_background_thread_qos() {
        let recording = Arc::new(riff_load_balancer::test_support::RecordingThreadQos::new());
        let budget =
            WorkBudget::with_cores(LoadProfile::Light, 2).with_thread_qos(Arc::clone(&recording));
        let mut harness = Harness::with_budget(None, false, budget, CancelToken::new());

        harness.service.inspect(id("inspected"));
        assert_eq!(
            harness
                .entered_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap(),
            id("inspected")
        );
        harness.stop.store(true, Ordering::Relaxed);
        harness.join();

        assert!(harness.service.poll().is_some());
        assert!(
            recording.calls().is_empty(),
            "the interactive inspector thread never receives a thread-QoS class: {:?}",
            recording.calls()
        );
    }

    #[test]
    fn test_cancelled_token_skips_pending_requests_without_inspecting() {
        let cancel = CancelToken::new();
        cancel.cancel();
        let mut harness = Harness::with_budget(
            None,
            false,
            WorkBudget::with_cores(LoadProfile::Full, 2),
            cancel,
        );
        harness.service.inspect(id("after-cancel"));
        harness.join();
        assert!(harness.calls.lock().unwrap().is_empty());
        assert!(harness.service.poll().is_none());
    }

    #[test]
    fn test_cancel_during_an_in_flight_inspection_publishes_then_exits() {
        let cancel = CancelToken::new();
        let mut harness = Harness::with_budget(
            None,
            true,
            WorkBudget::with_cores(LoadProfile::Full, 2),
            cancel.clone(),
        );
        harness.service.inspect(id("inflight"));
        assert_eq!(
            harness
                .entered_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap(),
            id("inflight")
        );
        cancel.cancel();
        harness.service.inspect(id("pending-after-cancel"));
        harness.release_tx.send(()).unwrap();
        harness.join();

        assert_eq!(*harness.calls.lock().unwrap(), vec![id("inflight")]);
        let settled = harness.service.poll().expect("in-flight result published");
        assert_eq!(settled.track_id, id("inflight"));
        assert!(settled.result.is_ok());
        assert!(harness.service.poll().is_none());
    }
}
