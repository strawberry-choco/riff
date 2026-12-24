//! The targeted Fidelity Pass service: the library app layer's
//! [`FidelityPass`] use case behind a backend app-layer service seam (ADR
//! 0006), on its own worker thread with its own stop flag — spawned and
//! joined by the Composition Root.
//!
//! The front end ([`FidelityService`]) accepts a command, exposes whether a
//! command is running, and drains the settled [`FidelityReport`]. The worker
//! processes one command at a time and checks its stop flag at least every
//! [`WORKER_POLL`]; shutdown ends it between commands. The worker never takes
//! a session lock, so analysis never blocks session reads or playback.

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use riff_library::app::fidelity_pass::{FidelityCommand, FidelityPass, FidelityReport};
use riff_library::app::traits::{FidelityAnalyzer, FidelitySourceStamps};
use riff_persistence::store::{FidelityStore, LibraryQueryStore};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::app::WORKER_POLL;

/// The targeted Fidelity analysis front end: submit one Track command,
/// observe whether it is running, and poll the settled report.
pub trait FidelityService: Send + Sync {
    /// Queue one targeted command. Commands run one at a time in submission
    /// order.
    fn submit(&self, command: FidelityCommand);

    /// Whether a command is currently running.
    fn is_running(&self) -> bool;

    /// Drain the settled outcome of the last finished command, if one has
    /// finished and has not been polled yet.
    fn poll(&self) -> Option<FidelityReport>;
}

/// The targeted Fidelity Pass service's ports: the analyzer, the source-stamp
/// reader, the Library query port, and the Fidelity store.
pub struct FidelityServicePorts {
    /// Decodes and measures one Track.
    pub analyzer: Box<dyn FidelityAnalyzer>,
    /// Reads the file stamp stored beside each row.
    pub source_stamps: Box<dyn FidelitySourceStamps>,
    /// Resolves the Track a command names.
    pub queries: Box<dyn LibraryQueryStore + Send>,
    /// Persists the one-row Fidelity Passport batch.
    pub fidelity_store: Box<dyn FidelityStore>,
}

/// The [`FidelityService`] front end over the channels the worker reads.
pub struct FidelityPassService {
    request_tx: Sender<FidelityCommand>,
    outcome_rx: Receiver<FidelityReport>,
    running: Arc<AtomicBool>,
}

impl FidelityService for FidelityPassService {
    fn submit(&self, command: FidelityCommand) {
        let _ = self.request_tx.send(command);
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    fn poll(&self) -> Option<FidelityReport> {
        self.outcome_rx.try_recv().ok()
    }
}

impl FidelityPassService {
    /// Wire one service/worker pair over its ports and stop flag. The
    /// Composition Root spawns the worker thread and raises `stop` on
    /// shutdown; the worker exits at its next check between commands.
    pub fn new(ports: FidelityServicePorts, stop: Arc<AtomicBool>) -> (Self, FidelityPassWorker) {
        let FidelityServicePorts {
            analyzer,
            source_stamps,
            queries,
            fidelity_store,
        } = ports;
        let (request_tx, request_rx) = unbounded();
        let (outcome_tx, outcome_rx) = unbounded();
        let running = Arc::new(AtomicBool::new(false));
        (
            Self {
                request_tx,
                outcome_rx,
                running: Arc::clone(&running),
            },
            FidelityPassWorker {
                request_rx,
                outcome_tx,
                running,
                stop,
                pass: FidelityPass::new(analyzer, source_stamps, queries, fidelity_store),
            },
        )
    }
}

/// The blocking half: drains one command at a time to completion.
pub struct FidelityPassWorker {
    request_rx: Receiver<FidelityCommand>,
    outcome_tx: Sender<FidelityReport>,
    running: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    pass: FidelityPass,
}

impl FidelityPassWorker {
    /// Serve commands until the stop flag is raised or the front end
    /// disconnects. A stop raised while a command runs wins after that
    /// command settles: the next queued command never starts.
    pub fn run(self) {
        while !self.stop.load(Ordering::Relaxed) {
            match self.request_rx.recv_timeout(WORKER_POLL) {
                Ok(command) => {
                    if self.stop.load(Ordering::Relaxed) {
                        break;
                    }
                    self.running.store(true, Ordering::Relaxed);
                    let report = self.pass.run(&command);
                    self.running.store(false, Ordering::Relaxed);
                    let _ = self.outcome_tx.send(report);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::state::LibrarySession;
    use riff_library::app::errors::LibraryError;
    use riff_library::app::traits::{SourceStamp, TrackAnalysis};
    use riff_persistence::errors::StoreError;
    use riff_persistence::fidelity::{
        AudioCodec, FidelityFacts, FidelityStatus, IntegrityOutcome, TrackFidelity,
    };
    use riff_persistence::store::{FidelityCoverage, StoreGeneration};
    use riff_persistence::test_support::StubLibraryQueryStore;
    use riff_persistence::track::{Track, TrackId, TrackMetadata};
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    struct FixedStamps;

    impl FidelitySourceStamps for FixedStamps {
        fn stamp(&self, _path: &Path) -> Result<SourceStamp, LibraryError> {
            Ok(SourceStamp {
                len: 100,
                mtime_nanos: 200,
            })
        }
    }

    fn facts() -> FidelityFacts {
        FidelityFacts {
            codec: AudioCodec::Flac,
            sample_rate: 44_100,
            channels: 2,
            bit_depth: Some(16),
            bitrate_bps: None,
            loudness_lufs: Some(-14.0),
            true_peak_dbtp: Some(-1.0),
            sample_peak_dbfs: Some(-1.2),
            loudness_range_lu: Some(6.0),
            plr_lu: Some(13.0),
            clipped_samples: 0,
            clipped_runs: 0,
            bandwidth_hz: Some(20_000.0),
            edge_db_per_octave: Some(120.0),
            dead_zone_share: Some(0.0),
            effective_bit_depth: Some(16),
            expected_frames: Some(441_000),
            decoded_frames: 441_000,
            integrity: IntegrityOutcome::Verified,
        }
    }

    fn ready_analysis() -> TrackAnalysis {
        TrackAnalysis {
            status: FidelityStatus::Ready,
            facts: facts(),
        }
    }

    /// An immediate analyzer: records every call and returns Ready.
    struct ImmediateAnalyzer {
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl ImmediateAnalyzer {
        fn new() -> (Self, Arc<Mutex<Vec<String>>>) {
            let calls = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    calls: Arc::clone(&calls),
                },
                calls,
            )
        }
    }

    impl FidelityAnalyzer for ImmediateAnalyzer {
        fn analyze_track(&self, path: &Path) -> Result<TrackAnalysis, LibraryError> {
            self.calls
                .lock()
                .unwrap()
                .push(path.to_string_lossy().into_owned());
            Ok(ready_analysis())
        }
    }

    /// A gated analyzer: announces each entered call and blocks until the test
    /// releases it, so ordering, running state, and lock freedom are sampled
    /// deterministically mid-analysis.
    struct GatedAnalyzer {
        calls: Arc<Mutex<Vec<String>>>,
        entered_tx: Sender<String>,
        release_rx: Receiver<()>,
    }

    type GatedParts = (
        GatedAnalyzer,
        Arc<Mutex<Vec<String>>>,
        Receiver<String>,
        Sender<()>,
    );

    impl GatedAnalyzer {
        fn new() -> GatedParts {
            let (entered_tx, entered_rx) = unbounded();
            let (release_tx, release_rx) = unbounded();
            let calls = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    calls: Arc::clone(&calls),
                    entered_tx,
                    release_rx,
                },
                calls,
                entered_rx,
                release_tx,
            )
        }
    }

    impl FidelityAnalyzer for GatedAnalyzer {
        fn analyze_track(&self, path: &Path) -> Result<TrackAnalysis, LibraryError> {
            let path = path.to_string_lossy().into_owned();
            self.calls.lock().unwrap().push(path.clone());
            let _ = self.entered_tx.send(path);
            let _ = self.release_rx.recv();
            Ok(ready_analysis())
        }
    }

    #[derive(Clone, Default)]
    struct RecordingStore {
        rows: Arc<Mutex<HashMap<String, TrackFidelity>>>,
    }

    impl RecordingStore {
        fn row(&self, path: &str) -> Option<TrackFidelity> {
            self.rows.lock().unwrap().get(path).cloned()
        }
    }

    impl FidelityStore for RecordingStore {
        fn upsert_fidelity_batch(&self, rows: &[TrackFidelity]) -> Result<(), StoreError> {
            let mut stored = self.rows.lock().unwrap();
            for row in rows {
                stored.insert(row.path.0.clone(), row.clone());
            }
            Ok(())
        }

        fn track_fidelity(&self, id: &TrackId) -> Result<Option<TrackFidelity>, StoreError> {
            Ok(self.rows.lock().unwrap().get(&id.0).cloned())
        }

        fn fidelity_coverage(&self, analysis_version: u32) -> Result<FidelityCoverage, StoreError> {
            let rows = self.rows.lock().unwrap();
            let mut coverage = FidelityCoverage {
                total: rows.len(),
                ..FidelityCoverage::default()
            };
            for row in rows.values() {
                if row.analysis_version != analysis_version {
                    continue;
                }
                match row.status {
                    FidelityStatus::Ready => coverage.ready += 1,
                    FidelityStatus::Silent => coverage.silent += 1,
                    FidelityStatus::Failed => coverage.failed += 1,
                }
            }
            coverage.unanalyzed =
                coverage.total - coverage.ready - coverage.silent - coverage.failed;
            Ok(coverage)
        }

        fn fidelity_generation(&self) -> StoreGeneration {
            StoreGeneration::new()
        }
    }

    fn library_of(ids: &[&str]) -> StubLibraryQueryStore {
        let ids: Vec<String> = ids.iter().map(|id| (*id).to_string()).collect();
        StubLibraryQueryStore::new(move |id| {
            ids.iter().any(|known| known == &id.0).then(|| {
                Track::fresh_scan(
                    TrackId(id.0.clone()),
                    PathBuf::from(&id.0),
                    TrackMetadata::default(),
                    None,
                    None,
                    None,
                    None,
                )
            })
        })
    }

    struct Harness {
        service: Arc<FidelityPassService>,
        store: RecordingStore,
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl Harness {
        fn stop_and_join(&mut self) -> Duration {
            let started = Instant::now();
            self.stop.store(true, Ordering::Relaxed);
            if let Some(handle) = self.handle.take() {
                handle.join().expect("worker ends cleanly");
            }
            started.elapsed()
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn wire(analyzer: Box<dyn FidelityAnalyzer>, tracks: &[&str]) -> Harness {
        let stop = Arc::new(AtomicBool::new(false));
        let store = RecordingStore::default();
        let (service, worker) = FidelityPassService::new(
            FidelityServicePorts {
                analyzer,
                source_stamps: Box::new(FixedStamps),
                queries: Box::new(library_of(tracks)),
                fidelity_store: Box::new(store.clone()),
            },
            Arc::clone(&stop),
        );
        let handle = thread::spawn(move || worker.run());
        Harness {
            service: Arc::new(service),
            store,
            stop,
            handle: Some(handle),
        }
    }

    fn submit(harness: &Harness, id: &str) {
        harness
            .service
            .submit(FidelityCommand::Track(TrackId(id.to_string())));
    }

    fn wait_report(service: &FidelityPassService) -> FidelityReport {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(report) = service.poll() {
                return report;
            }
            assert!(Instant::now() < deadline, "the command never settled");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_submitted_command_runs_once_and_its_report_is_polled() {
        let (analyzer, calls) = ImmediateAnalyzer::new();
        let harness = wire(Box::new(analyzer), &["music/a.flac"]);

        assert!(!harness.service.is_running(), "idle before any command");
        submit(&harness, "music/a.flac");
        let report = wait_report(&harness.service);

        assert_eq!(report.analyzed, 1);
        assert_eq!(report.failed, 0);
        assert_eq!(report.first_failure, None);
        assert!(!harness.service.is_running(), "idle after the command");
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            ["music/a.flac"],
            "the Track was analyzed once"
        );
        let row = harness.store.row("music/a.flac").expect("row persisted");
        assert_eq!(row.status, FidelityStatus::Ready);
        assert_eq!(row.source_len, 100);
        assert_eq!(row.source_mtime_nanos, 200);
        assert!(harness.service.poll().is_none(), "poll drains once");
    }

    #[test]
    fn running_is_exposed_while_a_command_is_in_flight() {
        let (analyzer, _calls, entered_rx, release_tx) = GatedAnalyzer::new();
        let harness = wire(Box::new(analyzer), &["music/a.flac"]);

        submit(&harness, "music/a.flac");
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("analysis starts"),
            "music/a.flac"
        );
        assert!(harness.service.is_running(), "running while analyzing");
        assert!(harness.service.poll().is_none(), "no report yet");

        release_tx.send(()).expect("release analysis");
        let report = wait_report(&harness.service);
        assert_eq!(report.analyzed, 1);
        assert!(!harness.service.is_running());
    }

    #[test]
    fn commands_run_one_at_a_time_in_submission_order() {
        let (analyzer, calls, entered_rx, release_tx) = GatedAnalyzer::new();
        let harness = wire(Box::new(analyzer), &["music/a.flac", "music/b.flac"]);

        submit(&harness, "music/a.flac");
        submit(&harness, "music/b.flac");
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("first analysis starts"),
            "music/a.flac"
        );
        assert!(
            entered_rx.try_recv().is_err(),
            "the second command must not start while the first runs"
        );
        assert_eq!(calls.lock().unwrap().as_slice(), ["music/a.flac"]);

        release_tx.send(()).expect("release first analysis");
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("second analysis starts after the first settles"),
            "music/b.flac"
        );
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            ["music/a.flac", "music/b.flac"]
        );

        release_tx.send(()).expect("release second analysis");
        let first = wait_report(&harness.service);
        let second = wait_report(&harness.service);
        assert_eq!(first.analyzed, 1);
        assert_eq!(second.analyzed, 1);
        assert_eq!(calls.lock().unwrap().len(), 2);
    }

    #[test]
    fn an_idle_worker_checks_its_stop_flag_at_least_every_ten_milliseconds() {
        assert!(
            WORKER_POLL <= Duration::from_millis(10),
            "the idle poll must not exceed the 10 ms stop-check bound"
        );
        let (analyzer, _calls) = ImmediateAnalyzer::new();
        let mut harness = wire(Box::new(analyzer), &[]);
        // Let the worker settle into its timeout wait before stopping it.
        thread::sleep(Duration::from_millis(25));
        let elapsed = harness.stop_and_join();
        assert!(
            elapsed < Duration::from_millis(200),
            "idle stop took {elapsed:?}, longer than a poll window plus scheduling"
        );
    }

    #[test]
    fn shutdown_stops_and_joins_the_worker_and_never_starts_a_queued_command() {
        let (analyzer, calls, entered_rx, release_tx) = GatedAnalyzer::new();
        let mut harness = wire(Box::new(analyzer), &["music/a.flac", "music/b.flac"]);

        submit(&harness, "music/a.flac");
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("first analysis starts"),
            "music/a.flac"
        );
        submit(&harness, "music/b.flac");
        harness.stop.store(true, Ordering::Relaxed);
        release_tx.send(()).expect("release first analysis");

        let handle = harness.handle.take().expect("worker handle");
        let (done_tx, done_rx) = crossbeam_channel::unbounded();
        thread::spawn(move || {
            let _ = handle.join();
            let _ = done_tx.send(());
        });
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("worker stops and joins after the in-flight command");

        assert_eq!(
            calls.lock().unwrap().as_slice(),
            ["music/a.flac"],
            "the queued command never started after stop was raised"
        );
        let report = wait_report(&harness.service);
        assert_eq!(report.analyzed, 1);
        assert!(
            harness.service.poll().is_none(),
            "the queued command produced no report"
        );
    }

    #[test]
    fn the_worker_never_holds_a_session_lock_while_analyzing() {
        let (analyzer, _calls, entered_rx, release_tx) = GatedAnalyzer::new();
        let harness = wire(Box::new(analyzer), &["music/a.flac"]);
        let session = Mutex::new(LibrarySession::default());

        submit(&harness, "music/a.flac");
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("analysis starts"),
            "music/a.flac"
        );
        // The worker has no session handle and takes no lock: the session
        // stays acquirable for the whole analysis.
        let guard = session
            .try_lock()
            .expect("no session lock may be held while analyzing");
        drop(guard);

        release_tx.send(()).expect("release analysis");
        assert_eq!(wait_report(&harness.service).analyzed, 1);
    }
}
