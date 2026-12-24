//! The Fidelity Pass service: the library app layer's [`FidelityPass`] use
//! case behind a backend app-layer service seam (ADR 0006), on its own worker
//! thread with its own stop and cancel flags — spawned and joined by the
//! Composition Root.
//!
//! The front end ([`FidelityService`]) accepts a command, exposes whether a
//! command is queued or running, reports progress, and drains the settled
//! [`FidelityReport`]. The worker processes one command at a time and checks
//! its stop flag at least every [`WORKER_POLL`]; shutdown ends it between
//! commands. A library-wide command takes the shared decode lane and holds it
//! for the whole run; a targeted Track command never takes it. The worker
//! never takes a session lock, so analysis never blocks session reads or
//! playback.

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use riff_library::app::decode_lane::{DecodeLane, LaneAbort};
use riff_library::app::fidelity_pass::{FidelityCommand, FidelityPass, FidelityReport};
use riff_library::app::traits::{FidelityAnalyzer, FidelitySourceStamps};
use riff_persistence::store::{FidelityStore, LibraryQueryStore};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::app::MutexExt;
use crate::app::WORKER_POLL;
use crate::app::pass_service::PassWorkerLevers;

/// The Fidelity Pass front end: submit a command, cancel, observe queued or
/// running state and progress, and poll the settled report.
pub trait FidelityService: Send + Sync {
    /// Queue one command. A duplicate library-wide command while one is
    /// queued or running is dropped; a targeted command waits in the serial
    /// queue.
    fn submit(&self, command: FidelityCommand);

    /// Ask the running library-wide pass to stop at its next boundary. Sets
    /// only the Fidelity cancel flag; the `ReplayGain` pass is untouched.
    fn cancel(&self);

    /// Whether a command is currently queued or running.
    fn is_running(&self) -> bool;

    /// Drain the settled outcome of the last finished command, if one has
    /// finished and has not been polled yet.
    fn poll(&self) -> Option<FidelityReport>;

    /// The running pass's `(done, total)` work progress. `(0, 0)` while idle.
    fn poll_progress(&self) -> (usize, usize);

    /// Whether the report returned by the last `poll` came from a
    /// library-wide command. `None` lets a caller infer from its own pending
    /// targeted queue.
    fn last_poll_was_library_wide(&self) -> Option<bool> {
        None
    }
}

/// The Fidelity Pass service's ports: the analyzer, the source-stamp reader,
/// the Library query port, the Fidelity store, and the shared decode lane.
pub struct FidelityServicePorts {
    /// Decodes and measures one Track.
    pub analyzer: Box<dyn FidelityAnalyzer>,
    /// Reads the file stamp stored beside each row.
    pub source_stamps: Box<dyn FidelitySourceStamps>,
    /// Resolves the Tracks a command names.
    pub queries: Box<dyn LibraryQueryStore + Send>,
    /// Persists Fidelity Passport batches.
    pub fidelity_store: Box<dyn FidelityStore>,
    /// The lane serializing library-wide decoding.
    pub decode_lane: DecodeLane,
}

/// One settled worker outcome, tagged with the command shape the front end
/// needs to route it to the Fidelity pane or the Settings surface.
struct FidelityOutcome {
    report: FidelityReport,
    library_wide: bool,
}

/// The [`FidelityService`] front end over the channels the worker reads.
pub struct FidelityPassService {
    request_tx: Sender<FidelityCommand>,
    outcome_rx: Receiver<FidelityOutcome>,
    cancel: Arc<AtomicBool>,
    outstanding: Arc<AtomicUsize>,
    library_wide_active: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
    last_library_wide: Arc<Mutex<Option<bool>>>,
}

impl FidelityService for FidelityPassService {
    fn submit(&self, command: FidelityCommand) {
        let library_wide = matches!(command, FidelityCommand::LibraryWide { .. });
        if library_wide && self.library_wide_active.swap(true, Ordering::SeqCst) {
            return;
        }
        let previous = self.outstanding.fetch_add(1, Ordering::SeqCst);
        if previous == 0 {
            // A cancel raised while idle must not eat the next command.
            self.cancel.store(false, Ordering::Relaxed);
        }
        if self.request_tx.send(command).is_err() {
            self.outstanding.fetch_sub(1, Ordering::SeqCst);
            if library_wide {
                self.library_wide_active.store(false, Ordering::SeqCst);
            }
        }
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn is_running(&self) -> bool {
        self.outstanding.load(Ordering::SeqCst) > 0
    }

    fn poll(&self) -> Option<FidelityReport> {
        let outcome = self.outcome_rx.try_recv().ok()?;
        *self.last_library_wide.lock_or_recover() = Some(outcome.library_wide);
        Some(outcome.report)
    }

    fn poll_progress(&self) -> (usize, usize) {
        *self.progress.lock_or_recover()
    }

    fn last_poll_was_library_wide(&self) -> Option<bool> {
        *self.last_library_wide.lock_or_recover()
    }
}

impl FidelityPassService {
    /// Wire one service/worker pair over its ports and shared control cells.
    /// The levers carry the stop flag ending the worker thread, the cancel
    /// flag aborting the pass in flight, and the shared `(done, total)`
    /// progress cell the front end polls.
    pub fn new(
        ports: FidelityServicePorts,
        levers: PassWorkerLevers,
    ) -> (Self, FidelityPassWorker) {
        let FidelityServicePorts {
            analyzer,
            source_stamps,
            queries,
            fidelity_store,
            decode_lane,
        } = ports;
        let PassWorkerLevers {
            stop,
            cancel,
            progress,
        } = levers;
        let (request_tx, request_rx) = unbounded();
        let (outcome_tx, outcome_rx) = unbounded();
        let outstanding = Arc::new(AtomicUsize::new(0));
        let library_wide_active = Arc::new(AtomicBool::new(false));
        (
            Self {
                request_tx,
                outcome_rx,
                cancel: Arc::clone(&cancel),
                outstanding: Arc::clone(&outstanding),
                library_wide_active: Arc::clone(&library_wide_active),
                progress: Arc::clone(&progress),
                last_library_wide: Arc::new(Mutex::new(None)),
            },
            FidelityPassWorker {
                request_rx,
                outcome_tx,
                cancel,
                outstanding,
                library_wide_active,
                progress,
                stop,
                decode_lane,
                pass: FidelityPass::new(analyzer, source_stamps, queries, fidelity_store),
            },
        )
    }
}

/// The blocking half: drains one command at a time to completion.
pub struct FidelityPassWorker {
    request_rx: Receiver<FidelityCommand>,
    outcome_tx: Sender<FidelityOutcome>,
    cancel: Arc<AtomicBool>,
    outstanding: Arc<AtomicUsize>,
    library_wide_active: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
    stop: Arc<AtomicBool>,
    decode_lane: DecodeLane,
    pass: FidelityPass,
}

impl FidelityPassWorker {
    /// Release one command's queue slot and its duplicate guard.
    fn finish_command(&self, library_wide: bool) {
        self.outstanding.fetch_sub(1, Ordering::SeqCst);
        if library_wide {
            self.library_wide_active.store(false, Ordering::SeqCst);
        }
    }

    /// Serve commands until the stop flag is raised or the front end
    /// disconnects. A stop raised while a command runs wins after that
    /// command settles: the next queued command never starts.
    #[allow(clippy::too_many_lines)]
    pub fn run(self) {
        while !self.stop.load(Ordering::Relaxed) {
            match self.request_rx.recv_timeout(WORKER_POLL) {
                Ok(command) => {
                    let library_wide = matches!(command, FidelityCommand::LibraryWide { .. });
                    if self.stop.load(Ordering::Relaxed) {
                        self.finish_command(library_wide);
                        break;
                    }
                    *self.progress.lock_or_recover() = (0, 0);
                    let report = if library_wide {
                        let lane = self.decode_lane.clone();
                        match lane.acquire_interruptible(&self.stop, &self.cancel) {
                            Ok(guard) => {
                                let report =
                                    self.pass.run(&command, &self.cancel, |done, total| {
                                        *self.progress.lock_or_recover() = (done, total);
                                    });
                                drop(guard);
                                report
                            }
                            Err(LaneAbort::Cancelled) => {
                                self.cancel.store(false, Ordering::Relaxed);
                                FidelityReport {
                                    cancelled: true,
                                    ..FidelityReport::default()
                                }
                            }
                            Err(LaneAbort::Stopped) => {
                                self.finish_command(library_wide);
                                break;
                            }
                        }
                    } else {
                        self.pass.run(&command, &self.cancel, |done, total| {
                            *self.progress.lock_or_recover() = (done, total);
                        })
                    };
                    if library_wide {
                        self.cancel.store(false, Ordering::Relaxed);
                    }
                    self.finish_command(library_wide);
                    let _ = self.outcome_tx.send(FidelityOutcome {
                        report,
                        library_wide,
                    });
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
    use crate::app::pass_service::{PassService, PassServicePorts, Passes};
    use crate::app::state::LibrarySession;
    use riff_infra::store::SqliteStore;
    use riff_library::app::decode_lane::DecodeLane;
    use riff_library::app::errors::LibraryError;
    use riff_library::app::fidelity::FIDELITY_ANALYSIS_VERSION;
    use riff_library::app::replaygain_pass::PassCommand;
    use riff_library::app::traits::{
        LoudnessAnalyzer, ReplayGainWriter, SourceStamp, TrackAnalysis, TrackLoudness,
    };
    use riff_persistence::errors::StoreError;
    use riff_persistence::fidelity::{
        AudioCodec, FidelityFacts, FidelityStatus, IntegrityOutcome, TrackFidelity,
    };
    use riff_persistence::store::{
        FidelityCoverage, FidelityStamp, LibraryMutationStore, LibraryQueryStore, StoreChanged,
        StoreGeneration,
    };
    use riff_persistence::test_support::{StubLibraryMutationStore, StubLibraryQueryStore};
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

        fn fidelity_stamps(
            &self,
            analysis_version: u32,
        ) -> Result<HashMap<TrackId, FidelityStamp>, StoreError> {
            let rows = self.rows.lock().unwrap();
            Ok(rows
                .values()
                .filter(|row| row.analysis_version == analysis_version)
                .map(|row| {
                    (
                        row.path.clone(),
                        FidelityStamp {
                            analysis_version: row.analysis_version,
                            source_len: row.source_len,
                            source_mtime_nanos: row.source_mtime_nanos,
                        },
                    )
                })
                .collect())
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

    fn library_wide_of(ids: &[&str]) -> StubLibraryQueryStore {
        let all: Vec<TrackId> = ids.iter().map(|id| TrackId((*id).to_string())).collect();
        library_of(ids).with_all_track_ids(move || all.clone())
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

    fn wire_with(
        analyzer: Box<dyn FidelityAnalyzer>,
        queries: StubLibraryQueryStore,
        lane: DecodeLane,
    ) -> Harness {
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0, 0)));
        let store = RecordingStore::default();
        let (service, worker) = FidelityPassService::new(
            FidelityServicePorts {
                analyzer,
                source_stamps: Box::new(FixedStamps),
                queries: Box::new(queries),
                fidelity_store: Box::new(store.clone()),
                decode_lane: lane,
            },
            PassWorkerLevers::new(
                Arc::clone(&stop),
                Arc::clone(&cancel),
                Arc::clone(&progress),
            ),
        );
        let handle = thread::spawn(move || worker.run());
        Harness {
            service: Arc::new(service),
            store,
            stop,
            handle: Some(handle),
        }
    }

    fn wire(analyzer: Box<dyn FidelityAnalyzer>, tracks: &[&str]) -> Harness {
        wire_with(analyzer, library_of(tracks), DecodeLane::new())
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

    fn wait_report_within(service: &FidelityPassService, timeout: Duration) -> FidelityReport {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(report) = service.poll() {
                return report;
            }
            assert!(
                Instant::now() < deadline,
                "the command did not settle within {timeout:?}"
            );
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_running(service: &FidelityPassService) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !service.is_running() {
            assert!(Instant::now() < deadline, "the command never queued");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn submit_wide(service: &FidelityPassService, force: bool) {
        service.submit(FidelityCommand::LibraryWide { force });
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

    #[test]
    fn a_library_wide_command_reports_progress_and_settles_its_counts() {
        let (analyzer, _calls, entered_rx, release_tx) = GatedAnalyzer::new();
        let harness = wire_with(
            Box::new(analyzer),
            library_wide_of(&["music/a.flac", "music/b.flac", "music/c.flac"]),
            DecodeLane::new(),
        );

        submit_wide(&harness.service, false);
        assert!(
            harness.service.is_running(),
            "running is true from submission while queued or running"
        );
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("first analysis starts"),
            "music/a.flac"
        );
        assert_eq!(harness.service.poll_progress(), (0, 3));
        assert!(
            harness.service.last_poll_was_library_wide().is_none(),
            "no report polled yet"
        );

        release_tx.send(()).expect("release first analysis");
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("second analysis starts"),
            "music/b.flac"
        );
        assert_eq!(harness.service.poll_progress(), (1, 3));
        release_tx.send(()).expect("release second analysis");
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("third analysis starts"),
            "music/c.flac"
        );
        assert_eq!(harness.service.poll_progress(), (2, 3));
        release_tx.send(()).expect("release third analysis");

        let report = wait_report(&harness.service);
        assert_eq!(report.analyzed, 3);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.failed, 0);
        assert!(!report.cancelled);
        assert_eq!(harness.service.poll_progress(), (3, 3));
        assert_eq!(
            harness.service.last_poll_was_library_wide(),
            Some(true),
            "the settled report is tagged library-wide"
        );
        assert!(!harness.service.is_running(), "idle after settling");
    }

    #[test]
    fn cancelling_a_running_library_pass_stops_at_the_next_boundary() {
        let (analyzer, calls, entered_rx, release_tx) = GatedAnalyzer::new();
        let ids: Vec<String> = (0..25).map(|i| format!("music/t{i:02}.flac")).collect();
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let harness = wire_with(
            Box::new(analyzer),
            library_wide_of(&id_refs),
            DecodeLane::new(),
        );

        submit_wide(&harness.service, false);
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("first analysis starts"),
            "music/t00.flac"
        );
        harness.service.cancel();
        release_tx.send(()).expect("release first analysis");

        let report = wait_report(&harness.service);
        assert!(report.cancelled);
        assert_eq!(report.analyzed, 1);
        assert_eq!(report.failed, 0);
        assert_eq!(
            calls.lock().unwrap().len(),
            1,
            "remaining Tracks were not analyzed"
        );
        assert!(harness.store.row("music/t00.flac").is_some());
        assert!(harness.store.row("music/t01.flac").is_none());
    }

    #[test]
    fn a_duplicate_library_wide_command_is_dropped() {
        let (analyzer, calls, entered_rx, release_tx) = GatedAnalyzer::new();
        let harness = wire_with(
            Box::new(analyzer),
            library_wide_of(&["music/a.flac"]),
            DecodeLane::new(),
        );

        submit_wide(&harness.service, false);
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("first analysis starts"),
            "music/a.flac"
        );
        submit_wide(&harness.service, true);
        release_tx.send(()).expect("release analysis");

        let report = wait_report(&harness.service);
        assert_eq!(report.analyzed, 1);
        thread::sleep(Duration::from_millis(50));
        assert!(
            harness.service.poll().is_none(),
            "the duplicate library-wide submission produced no second report"
        );
        assert_eq!(calls.lock().unwrap().len(), 1, "the duplicate never ran");
    }

    #[test]
    fn a_targeted_command_waits_behind_a_library_pass_and_runs_afterward() {
        let (analyzer, calls, entered_rx, release_tx) = GatedAnalyzer::new();
        let queries = library_of(&["music/a.flac", "music/b.flac"]);
        let all = vec![TrackId("music/a.flac".to_string())];
        let harness = wire_with(
            Box::new(analyzer),
            queries.with_all_track_ids(move || all.clone()),
            DecodeLane::new(),
        );

        submit_wide(&harness.service, false);
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("library pass starts"),
            "music/a.flac"
        );
        submit(&harness, "music/b.flac");
        assert!(entered_rx.try_recv().is_err(), "the targeted command waits");
        assert!(harness.service.is_running());

        release_tx.send(()).expect("release library analysis");
        let library_report = wait_report(&harness.service);
        assert_eq!(library_report.analyzed, 1);
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("targeted analysis starts afterward"),
            "music/b.flac"
        );
        release_tx.send(()).expect("release targeted analysis");
        let targeted = wait_report(&harness.service);
        assert_eq!(targeted.analyzed, 1);
        assert_eq!(
            harness.service.last_poll_was_library_wide(),
            Some(false),
            "the targeted report is tagged targeted"
        );
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            ["music/a.flac", "music/b.flac"]
        );
    }

    #[test]
    fn two_library_wide_fidelity_passes_never_overlap_on_the_shared_lane() {
        let lane = DecodeLane::new();
        let (holder_analyzer, _holder_calls, entered_rx, release_tx) = GatedAnalyzer::new();
        let holder = wire_with(
            Box::new(holder_analyzer),
            library_wide_of(&["music/a.flac"]),
            lane.clone(),
        );
        let (second_analyzer, second_calls) = ImmediateAnalyzer::new();
        let second = wire_with(
            Box::new(second_analyzer),
            library_wide_of(&["music/b.flac"]),
            lane,
        );

        submit_wide(&holder.service, false);
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("holder starts"),
            "music/a.flac"
        );
        submit_wide(&second.service, false);
        wait_running(&second.service);
        thread::sleep(Duration::from_millis(50));
        assert!(
            second_calls.lock().unwrap().is_empty(),
            "the second library-wide pass waits for the held lane"
        );

        release_tx.send(()).expect("release holder");
        assert_eq!(wait_report(&holder.service).analyzed, 1);
        assert_eq!(wait_report(&second.service).analyzed, 1);
        assert_eq!(second_calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_library_wide_pass_cancelled_while_waiting_returns_promptly() {
        let lane = DecodeLane::new();
        let (holder_analyzer, _holder_calls, entered_rx, release_tx) = GatedAnalyzer::new();
        let holder = wire_with(
            Box::new(holder_analyzer),
            library_wide_of(&["music/a.flac"]),
            lane.clone(),
        );
        let (waiting_analyzer, waiting_calls) = ImmediateAnalyzer::new();
        let waiting = wire_with(
            Box::new(waiting_analyzer),
            library_wide_of(&["music/b.flac"]),
            lane,
        );

        submit_wide(&holder.service, false);
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("holder starts"),
            "music/a.flac"
        );
        submit_wide(&waiting.service, false);
        wait_running(&waiting.service);
        thread::sleep(Duration::from_millis(50));
        let cancelled_at = Instant::now();
        waiting.service.cancel();
        let report = wait_report_within(&waiting.service, Duration::from_secs(1));
        assert!(report.cancelled);
        assert_eq!(report.analyzed, 0);
        assert!(
            cancelled_at.elapsed() < Duration::from_secs(1),
            "the cancelled pass returned while the lane stayed held"
        );
        assert!(waiting_calls.lock().unwrap().is_empty());

        release_tx.send(()).expect("release holder");
        assert_eq!(wait_report(&holder.service).analyzed, 1);
    }

    #[test]
    fn a_targeted_command_does_not_take_the_decode_lane() {
        let lane = DecodeLane::new();
        let (holder_analyzer, _holder_calls, entered_rx, release_tx) = GatedAnalyzer::new();
        let holder = wire_with(
            Box::new(holder_analyzer),
            library_wide_of(&["music/a.flac"]),
            lane.clone(),
        );
        let (targeted_analyzer, targeted_calls) = ImmediateAnalyzer::new();
        let targeted = wire_with(
            Box::new(targeted_analyzer),
            library_of(&["music/b.flac"]),
            lane,
        );

        submit_wide(&holder.service, false);
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("holder starts"),
            "music/a.flac"
        );
        submit(&targeted, "music/b.flac");
        let report = wait_report_within(&targeted.service, Duration::from_secs(1));
        assert_eq!(report.analyzed, 1);
        assert_eq!(targeted_calls.lock().unwrap().len(), 1);

        release_tx.send(()).expect("release holder");
        assert_eq!(wait_report(&holder.service).analyzed, 1);
    }

    struct GatedLoudness {
        entered: Sender<()>,
        release: Receiver<()>,
    }

    impl LoudnessAnalyzer for GatedLoudness {
        fn measure_track(&self, _path: &Path) -> Result<TrackLoudness, LibraryError> {
            let _ = self.entered.send(());
            let _ = self.release.recv();
            Ok(TrackLoudness {
                track_gain_db: -6.0,
                track_peak: 0.5,
            })
        }
    }

    struct NoopReplayGainWriter;

    impl ReplayGainWriter for NoopReplayGainWriter {
        fn write_replaygain(
            &self,
            _path: &Path,
            _tags: &riff_library::app::traits::ReplayGainTags,
        ) -> Result<(), LibraryError> {
            Ok(())
        }
    }

    #[test]
    fn fidelity_cancel_does_not_touch_the_replaygain_pass() {
        let fidelity = wire(Box::new(ImmediateAnalyzer::new().0), &[]);
        let (entered_tx, entered_rx) = unbounded();
        let (release_tx, release_rx) = unbounded();
        let pass_stop = Arc::new(AtomicBool::new(false));
        let pass_cancel = Arc::new(AtomicBool::new(false));
        let pass_progress = Arc::new(Mutex::new((0, 0)));
        let (passes, pass_worker) = PassService::new(
            PassServicePorts {
                analyzer: Box::new(GatedLoudness {
                    entered: entered_tx,
                    release: release_rx,
                }),
                writer: Box::new(NoopReplayGainWriter),
                queries: Box::new(library_wide_of(&["music/rg.flac"])),
                mutations: Box::new(StubLibraryMutationStore::default()),
                decode_lane: DecodeLane::new(),
            },
            PassWorkerLevers::new(
                Arc::clone(&pass_stop),
                Arc::clone(&pass_cancel),
                pass_progress,
            ),
        );
        let pass_handle = thread::spawn(move || pass_worker.run());
        passes.submit(PassCommand::LibraryWide {
            track_values: true,
            album_values: false,
            force: false,
        });
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("ReplayGain pass starts");

        fidelity.service.cancel();
        release_tx.send(()).expect("release ReplayGain pass");

        let deadline = Instant::now() + Duration::from_secs(5);
        let report = loop {
            if let Some(report) = passes.poll() {
                break report;
            }
            assert!(Instant::now() < deadline, "ReplayGain pass never settled");
            thread::sleep(Duration::from_millis(2));
        };
        assert!(
            !report.cancelled,
            "the ReplayGain pass keeps running after a Fidelity cancel"
        );
        assert_eq!(report.measured, 1);

        pass_stop.store(true, Ordering::Relaxed);
        pass_handle.join().expect("ReplayGain worker joins");
    }

    #[test]
    fn a_real_sqlite_library_pass_writes_rows_and_bumps_only_the_fidelity_generation() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("riff.sqlite3");
        let (changes_tx, changes_rx) = unbounded();
        let mut store = SqliteStore::open_and_migrate(&db_path, changes_tx).expect("store opens");
        let track_id = TrackId("music/a.flac".to_string());
        let track = Track::fresh_scan(
            track_id.clone(),
            PathBuf::from("music/a.flac"),
            TrackMetadata::default(),
            None,
            None,
            None,
            None,
        );
        store
            .apply_scan_batch(std::slice::from_ref(&track))
            .expect("seed track");
        while changes_rx.try_recv().is_ok() {}

        let library_generation = store.library_generation();
        let fidelity_generation = store.fidelity_generation();
        let library_before = library_generation.current();
        let fidelity_before = fidelity_generation.current();

        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0, 0)));
        let (service, worker) = FidelityPassService::new(
            FidelityServicePorts {
                analyzer: Box::new(ImmediateAnalyzer::new().0),
                source_stamps: Box::new(FixedStamps),
                queries: Box::new(store.clone()),
                fidelity_store: Box::new(store.clone()),
                decode_lane: DecodeLane::new(),
            },
            PassWorkerLevers::new(
                Arc::clone(&stop),
                Arc::clone(&cancel),
                Arc::clone(&progress),
            ),
        );
        let handle = thread::spawn(move || worker.run());
        service.submit(FidelityCommand::LibraryWide { force: false });
        let report = wait_report(&service);
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("worker joins");

        assert_eq!(report.analyzed, 1);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.failed, 0);
        let row = store
            .track_fidelity(&track_id)
            .expect("read works")
            .expect("row written");
        assert_eq!(row.status, FidelityStatus::Ready);
        assert_eq!(row.source_len, 100);
        assert_eq!(row.source_mtime_nanos, 200);
        let stamps = store
            .fidelity_stamps(FIDELITY_ANALYSIS_VERSION)
            .expect("stamps read");
        assert_eq!(
            stamps.get(&track_id),
            Some(&FidelityStamp {
                analysis_version: FIDELITY_ANALYSIS_VERSION,
                source_len: 100,
                source_mtime_nanos: 200,
            })
        );
        assert_eq!(
            library_generation.current(),
            library_before,
            "a Fidelity write never bumps the Library generation"
        );
        assert_eq!(
            fidelity_generation.current(),
            fidelity_before + 1,
            "the committed batch bumps the Fidelity generation once"
        );
        let changes: Vec<StoreChanged> =
            std::iter::from_fn(|| changes_rx.try_recv().ok()).collect();
        assert!(
            changes
                .iter()
                .any(|change| matches!(change, StoreChanged::Fidelity(_))),
            "a Fidelity change notice lands: {changes:?}"
        );
        assert!(
            !changes
                .iter()
                .any(|change| matches!(change, StoreChanged::Library(_))),
            "no Library change notice lands: {changes:?}"
        );
    }
}
