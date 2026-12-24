//! The Fingerprint Pass service: the library app layer's Fingerprint Pass use
//! case behind a backend app-layer service seam (ADR 0006), on its own worker
//! thread with its own stop and cancel flags — spawned and joined by the
//! Composition Root.
//!
//! The front end ([`Fingerprints`]) has the shape every sibling pass service
//! shares: submit a command, poll the outcome, poll the progress. The worker
//! drains one command at a time to completion — a pass is long, and a second
//! pass queued behind a running one waits its turn. The per-path clear
//! command travels the same serial channel: a clear submitted during a pass
//! cancels the pass at its next safe boundary and runs once the pass returns,
//! so only the worker thread can order a clear against an in-flight pass and
//! no fingerprint for the cleared root commits after the clear.

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use riff_library::app::decode_lane::DecodeLane;
use riff_library::app::fingerprint_pass::{
    FingerprintPass, FingerprintPassReport, SourceStampFn, file_source_stamp,
};
use riff_library::app::store::{
    FingerprintMutationStore, FingerprintQueryStore, LibraryQueryStore, StoreMaintenance,
};
use riff_library::app::traits::AudioFingerprinter;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::app::MutexExt;
use crate::app::WORKER_POLL;
use crate::app::pass_service::PassWorkerLevers;

/// Pages one bounded `PRAGMA incremental_vacuum(N)` call reclaims while the
/// worker clears analysis data: 256 pages (1 MiB at the default 4 KiB page
/// size) keeps each store lock short enough for Session Projections to answer
/// between batches.
pub const CLEAR_VACUUM_BATCH_PAGES: u32 = 256;

/// Upper bound on bounded vacuum batches for one clear, so a misbehaving
/// store cannot spin the worker forever (about 4 GiB at the default page
/// size).
const MAX_CLEAR_VACUUM_BATCHES: usize = 4096;

/// One command on the Fingerprint worker's serial channel.
///
/// [`Self::RunPass`] runs the library-wide Fingerprint Pass. The per-path
/// clear splits into two: cancels any active pass at its next safe boundary,
/// deletes that root's generated fingerprint rows and edges, then reclaims
/// disk in bounded batches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FingerprintCommand {
    /// Run the library-wide Fingerprint Pass over every selected Track.
    RunPass,
    /// Cancel any active pass at its next safe boundary, then clear the
    /// generated fingerprint rows and edges under `root` and reclaim disk.
    ClearAnalysis { root: PathBuf },
}

/// The settled outcome of one per-path clear command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClearReport {
    /// The Library Path root that was cleared, as submitted.
    pub root: PathBuf,
    /// Fingerprint rows removed under `root` (their edges cascade).
    pub removed_tracks: usize,
    /// Logical bytes reclaimed by the bounded incremental-vacuum batches.
    pub bytes_reclaimed: u64,
    /// How many bounded `incremental_vacuum_pages` calls ran (zero when the
    /// root had nothing to clear).
    pub vacuum_batches: usize,
    /// The first failure (clear commit, vacuum, or checkpoint), if any.
    pub error: Option<String>,
}

/// The Fingerprint Pass front end: submit a command, poll its progress and
/// its outcome.
pub trait Fingerprints: Send {
    /// Queue one command. A command submitted while another runs waits its
    /// turn: the worker is serial. Submitting a clear while a pass runs also
    /// stops that pass at its next Track or candidate-batch boundary.
    fn submit(&self, command: FingerprintCommand);

    /// Ask the running pass to stop at its next Track or batch boundary.
    /// Every batch it already committed stays committed; resumption is just
    /// running it again.
    fn cancel(&self);

    /// Whether a pass is currently running.
    fn is_running(&self) -> bool;

    /// Drain the settled outcome of the last pass, if one has finished.
    fn poll(&self) -> Option<FingerprintPassReport>;

    /// Drain the settled outcome of the last per-path clear, if one has
    /// finished or failed.
    fn poll_clear(&self) -> Option<ClearReport>;

    /// The running pass's `(done, total)` decode progress. `(0, 0)` while
    /// idle.
    fn poll_progress(&self) -> (usize, usize);
}

/// The [`Fingerprints`] front end over the channels the worker reads.
pub struct FingerprintService {
    request_tx: Sender<FingerprintCommand>,
    outcome_rx: Receiver<FingerprintPassReport>,
    clear_rx: Receiver<ClearReport>,
    cancel: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
}

/// The Fingerprint Pass service's ports: the fingerprinter, the Library and
/// fingerprint query/mutation ports, the store maintenance port the per-path
/// clear drives, the algorithm version, and the decode lane shared with the
/// `ReplayGain` Pass.
pub struct FingerprintServicePorts {
    /// Fingerprints decoded Tracks.
    pub fingerprinter: Box<dyn AudioFingerprinter + Send>,
    /// Reads the Library Tracks a pass selects and fingerprints.
    pub queries: Box<dyn LibraryQueryStore + Send>,
    /// Reads stored fingerprint metadata, records, and edges.
    pub fingerprint_queries: Box<dyn FingerprintQueryStore + Send>,
    /// Commits fingerprint batches, match batches, and per-path clears.
    pub fingerprint_mutations: Box<dyn FingerprintMutationStore + Send>,
    /// Reclaims freed pages after a per-path clear.
    pub maintenance: Box<dyn StoreMaintenance + Send>,
    /// The fingerprint algorithm version rows are selected and matched under.
    pub algorithm_version: u32,
    /// The lane serializing library-wide decoding.
    pub decode_lane: DecodeLane,
}

impl Fingerprints for FingerprintService {
    fn submit(&self, command: FingerprintCommand) {
        let is_clear = matches!(command, FingerprintCommand::ClearAnalysis { .. });
        let _ = self.request_tx.send(command);
        if is_clear {
            // A clear queued behind or during a pass stops the pass at its
            // next safe boundary. Sending before raising the lever means the
            // worker's start-of-pass reset and channel drain cannot lose the
            // request (see `FingerprintWorker::run`).
            self.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    fn poll(&self) -> Option<FingerprintPassReport> {
        self.outcome_rx.try_recv().ok()
    }

    fn poll_clear(&self) -> Option<ClearReport> {
        self.clear_rx.try_recv().ok()
    }

    fn poll_progress(&self) -> (usize, usize) {
        *self.progress.lock_or_recover()
    }
}

impl FingerprintService {
    /// Wire one service/worker pair over its ports and shared control cells.
    /// The levers carry the stop flag ending the worker thread, the cancel
    /// flag aborting the pass in flight, and the shared `(done, total)`
    /// progress cell the worker writes and the front end polls. The ports'
    /// decode lane is shared with the `ReplayGain` Pass so only one
    /// library-wide decode runs at a time.
    pub fn new(
        ports: FingerprintServicePorts,
        levers: PassWorkerLevers,
    ) -> (Self, FingerprintWorker) {
        Self::with_source_stamp(ports, levers, Box::new(file_source_stamp))
    }

    /// The same wiring with an injected source-stamp reader, so a test can
    /// simulate changed or vanishing files without touching the filesystem.
    fn with_source_stamp(
        ports: FingerprintServicePorts,
        levers: PassWorkerLevers,
        source_stamp: SourceStampFn,
    ) -> (Self, FingerprintWorker) {
        let FingerprintServicePorts {
            fingerprinter,
            queries,
            fingerprint_queries,
            fingerprint_mutations,
            maintenance,
            algorithm_version,
            decode_lane,
        } = ports;
        let PassWorkerLevers {
            stop,
            cancel,
            progress,
        } = levers;
        let (request_tx, request_rx) = unbounded();
        let (outcome_tx, outcome_rx) = unbounded();
        let (clear_tx, clear_rx) = unbounded();
        let running = Arc::new(AtomicBool::new(false));
        (
            Self {
                request_tx,
                outcome_rx,
                clear_rx,
                cancel: Arc::clone(&cancel),
                running: Arc::clone(&running),
                progress: Arc::clone(&progress),
            },
            FingerprintWorker {
                request_rx,
                outcome_tx,
                clear_tx,
                maintenance,
                cancel,
                running,
                progress,
                stop,
                pass: FingerprintPass::new(
                    fingerprinter,
                    queries,
                    fingerprint_queries,
                    fingerprint_mutations,
                    algorithm_version,
                    source_stamp,
                    decode_lane,
                ),
            },
        )
    }
}

/// The blocking half: drains one command at a time to completion.
pub struct FingerprintWorker {
    request_rx: Receiver<FingerprintCommand>,
    outcome_tx: Sender<FingerprintPassReport>,
    clear_tx: Sender<ClearReport>,
    maintenance: Box<dyn StoreMaintenance + Send>,
    cancel: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
    stop: Arc<AtomicBool>,
    pass: FingerprintPass,
}

impl FingerprintWorker {
    /// Serve commands until the stop lever is raised or the front end
    /// disconnects.
    ///
    /// A waiting clear has priority over a pass that has not started (moving
    /// that pass behind the clear), and a clear that arrives during a pass
    /// raises the shared cancel lever so the pass returns at its next Track
    /// or candidate-batch boundary. The clear then executes serially after
    /// the pass has returned, so no pass commit can land after it.
    pub fn run(mut self) {
        let mut pending: VecDeque<FingerprintCommand> = VecDeque::new();
        while !self.stop.load(Ordering::Relaxed) {
            if pending.is_empty() {
                match self.request_rx.recv_timeout(WORKER_POLL) {
                    Ok(command) => pending.push_back(command),
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            // Absorb whatever else queued so a clear is visible before a
            // pass starts.
            while let Ok(command) = self.request_rx.try_recv() {
                pending.push_back(command);
            }
            let clear_index = pending
                .iter()
                .position(|command| matches!(command, FingerprintCommand::ClearAnalysis { .. }));
            let Some(command) = pending.remove(clear_index.unwrap_or(0)) else {
                continue;
            };
            // A stop raised while this command waited in the channel wins:
            // do not start work the shutdown is already ending.
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            match command {
                FingerprintCommand::ClearAnalysis { root } => {
                    self.cancel.store(false, Ordering::Relaxed);
                    let report = self.clear_root(&root);
                    let _ = self.clear_tx.send(report);
                }
                FingerprintCommand::RunPass => {
                    // Reset the cancel lever before the final drain: a clear
                    // submitted before this reset is already in the channel
                    // and caught by the drain, and one submitted after it
                    // raises the lever after its send so this pass sees it.
                    self.cancel.store(false, Ordering::Relaxed);
                    while let Ok(command) = self.request_rx.try_recv() {
                        pending.push_back(command);
                    }
                    if pending
                        .iter()
                        .any(|command| matches!(command, FingerprintCommand::ClearAnalysis { .. }))
                    {
                        pending.push_front(FingerprintCommand::RunPass);
                        continue;
                    }
                    self.running.store(true, Ordering::Relaxed);
                    *self.progress.lock_or_recover() = (0, 0);
                    let report = self.pass.run(&self.cancel, |done, total| {
                        *self.progress.lock_or_recover() = (done, total);
                    });
                    self.running.store(false, Ordering::Relaxed);
                    let _ = self.outcome_tx.send(report);
                }
            }
        }
    }

    /// Clear one root's generated data and reclaim its freed pages.
    ///
    /// The clear transaction commits first (bumping the fingerprint
    /// generation when rows were removed). A root with nothing to clear skips
    /// maintenance entirely. Otherwise bounded `incremental_vacuum_pages`
    /// batches run until the freelist is drained (or the safety bound is hit),
    /// interleaved with the store's short-lock rule, and a WAL checkpoint
    /// truncates the log so the on-disk database file shrinks.
    fn clear_root(&mut self, root: &Path) -> ClearReport {
        let mut report = ClearReport {
            root: root.to_path_buf(),
            removed_tracks: 0,
            bytes_reclaimed: 0,
            vacuum_batches: 0,
            error: None,
        };
        match self.pass.clear_under(root) {
            Ok(removed) => report.removed_tracks = removed,
            Err(error) => {
                report.error = Some(format!("failed to clear analysis data: {error}"));
                return report;
            }
        }
        if report.removed_tracks == 0 {
            return report;
        }
        let mut vacuum_drained = false;
        for _ in 0..MAX_CLEAR_VACUUM_BATCHES {
            if self.stop.load(Ordering::Relaxed) {
                return report;
            }
            match self
                .maintenance
                .incremental_vacuum_pages(CLEAR_VACUUM_BATCH_PAGES)
            {
                Ok(reclaimed) => {
                    report.vacuum_batches += 1;
                    report.bytes_reclaimed = report
                        .bytes_reclaimed
                        .saturating_add(reclaimed.bytes_reclaimed);
                    if reclaimed.pages_reclaimed == 0 || reclaimed.remaining_free_pages == 0 {
                        vacuum_drained = true;
                        break;
                    }
                }
                Err(error) => {
                    report.error = Some(format!("failed to reclaim analysis storage: {error}"));
                    return report;
                }
            }
        }
        if !vacuum_drained {
            report.error = Some(format!(
                "incremental vacuum stopped after {MAX_CLEAR_VACUUM_BATCHES} batches with free pages remaining"
            ));
            return report;
        }
        if let Err(error) = self.maintenance.checkpoint_truncate() {
            report.error = Some(format!("failed to checkpoint analysis storage: {error}"));
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::pass_service::{PassService, PassServicePorts, Passes};
    use riff_infra::store::SqliteStore;
    use riff_library::app::errors::LibraryError;
    use riff_library::app::replaygain_pass::{PassCommand, PassReport};
    use riff_library::app::store::{
        FingerprintMutationStore, FingerprintQueryStore, LibraryMutationStore, StoreError,
        StoreMaintenance,
    };
    use riff_library::app::traits::{
        FingerprintOutcome, LoudnessAnalyzer, ReplayGainTags, ReplayGainWriter, TrackFingerprint,
        TrackLoudness,
    };
    use riff_persistence::fingerprint::{
        DuplicateEdge, FingerprintStatus, FingerprintWrite, VacuumBytes,
    };
    use riff_persistence::store::StoreChanged;
    use riff_persistence::test_support::{
        StubFingerprintMutationStore, StubFingerprintQueryStore, StubLibraryMutationStore,
        StubLibraryQueryStore, StubStoreMaintenance,
    };
    use riff_persistence::track::{Track, TrackId, TrackMetadata};
    use std::collections::VecDeque;
    use std::path::{Path, PathBuf};
    use std::thread;
    use std::time::{Duration, Instant};

    const TEST_VERSION: u32 = 7;

    /// The fake fingerprinter: instant ready outcomes, plus an optional hook
    /// fired on every call so a test can sample the seam mid-pass
    /// deterministically (progress on call N, cancel on call N).
    struct FakeFingerprinter {
        on_call: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl FakeFingerprinter {
        fn new() -> Self {
            Self {
                on_call: Mutex::new(None),
                calls: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn calls(&self) -> Arc<Mutex<Vec<String>>> {
            Arc::clone(&self.calls)
        }

        fn set_hook(&self, hook: Box<dyn Fn() + Send + Sync>) {
            *self.on_call.lock().unwrap() = Some(hook);
        }
    }

    impl AudioFingerprinter for FakeFingerprinter {
        fn fingerprint_track(&self, path: &Path) -> Result<FingerprintOutcome, LibraryError> {
            self.calls
                .lock()
                .unwrap()
                .push(path.to_string_lossy().into_owned());
            if let Some(hook) = self.on_call.lock().unwrap().as_ref() {
                hook();
            }
            Ok(FingerprintOutcome::Ready(TrackFingerprint {
                raw: vec![1, 2, 3],
                compressed: vec![1, 2, 3],
                duration: Duration::from_secs(15),
                algorithm_version: TEST_VERSION,
            }))
        }

        fn compress_fingerprint(&self, raw: &[u32]) -> Result<Vec<u8>, LibraryError> {
            Ok(raw
                .iter()
                .map(|value| u8::try_from(*value).unwrap_or(0))
                .collect())
        }

        fn decompress_fingerprint(&self, compressed: &[u8]) -> Result<Vec<u32>, LibraryError> {
            Ok(compressed.iter().map(|value| u32::from(*value)).collect())
        }
    }

    /// A library of `count` Tracks for the library-wide command.
    fn library_of(count: usize) -> StubLibraryQueryStore {
        let tracks: Arc<Vec<String>> =
            Arc::new((0..count).map(|i| format!("music/t{i:02}.flac")).collect());
        let ids = Arc::clone(&tracks);
        StubLibraryQueryStore::new(move |id| {
            tracks.contains(&id.0).then(|| {
                Track::fresh_scan(
                    TrackId(id.0.clone()),
                    std::path::PathBuf::from(&id.0),
                    TrackMetadata::default(),
                    None,
                    None,
                    None,
                    None,
                )
            })
        })
        .with_all_track_ids(move || ids.iter().cloned().map(TrackId).collect())
    }

    fn fixed_stamps() -> SourceStampFn {
        Box::new(|_| {
            Ok(riff_library::app::fingerprint_pass::SourceStamp {
                source_len: 100,
                source_mtime_nanos: Some(200),
            })
        })
    }

    /// The wired service over a real worker thread, with the shared
    /// `cancel`/`progress` cells kept back for hook arming.
    #[allow(clippy::type_complexity)]
    fn service_with(
        tracks: usize,
    ) -> (
        FingerprintService,
        Arc<Mutex<FakeFingerprinter>>,
        Arc<Mutex<Vec<String>>>,
        Arc<AtomicBool>,
        Arc<Mutex<(usize, usize)>>,
        thread::JoinHandle<()>,
        Arc<AtomicBool>,
    ) {
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0, 0)));
        let fingerprinter = Arc::new(Mutex::new(FakeFingerprinter::new()));
        let calls = fingerprinter.lock().unwrap().calls();
        let (service, worker) = FingerprintService::with_source_stamp(
            FingerprintServicePorts {
                fingerprinter: Box::new(Arc::clone(&fingerprinter)),
                queries: Box::new(library_of(tracks)),
                fingerprint_queries: Box::new(StubFingerprintQueryStore::empty()),
                fingerprint_mutations: Box::new(StubFingerprintMutationStore::new()),
                maintenance: Box::new(StubStoreMaintenance),
                algorithm_version: TEST_VERSION,
                decode_lane: DecodeLane::new(),
            },
            PassWorkerLevers::new(
                Arc::clone(&stop),
                Arc::clone(&cancel),
                Arc::clone(&progress),
            ),
            fixed_stamps(),
        );
        let handle = thread::spawn(move || worker.run());
        (
            service,
            fingerprinter,
            calls,
            cancel,
            progress,
            handle,
            stop,
        )
    }

    /// Poll until the worker settles the outcome (bounded, so a broken seam
    /// fails the test instead of hanging it).
    fn wait_outcome(service: &FingerprintService) -> FingerprintPassReport {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(report) = service.poll() {
                return report;
            }
            assert!(Instant::now() < deadline, "the pass never settled");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_pass_outcome(service: &PassService) -> PassReport {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(report) = service.poll() {
                return report;
            }
            assert!(
                Instant::now() < deadline,
                "the ReplayGain pass never settled"
            );
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_clear(service: &FingerprintService) -> ClearReport {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(report) = service.poll_clear() {
                return report;
            }
            assert!(Instant::now() < deadline, "the clear never settled");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn open_test_store() -> (tempfile::TempDir, SqliteStore) {
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("riff.sqlite3");
        let (changes_tx, changes_rx) = crossbeam_channel::unbounded::<StoreChanged>();
        let store = SqliteStore::open_and_migrate(&db_path, changes_tx).expect("open test store");
        drop(changes_rx);
        (dir, store)
    }

    fn seed_tracks(store: &mut SqliteStore, paths: &[&str]) {
        let tracks: Vec<Track> = paths
            .iter()
            .map(|path| {
                Track::fresh_scan(
                    TrackId((*path).to_string()),
                    PathBuf::from(path),
                    TrackMetadata::default(),
                    None,
                    None,
                    None,
                    None,
                )
            })
            .collect();
        store.apply_scan_batch(&tracks).expect("seed tracks");
    }

    fn ready_write(path: &str, blob: u8) -> FingerprintWrite {
        FingerprintWrite {
            path: TrackId(path.to_string()),
            algorithm_version: TEST_VERSION,
            duration_nanos: Some(15_000_000_000),
            source_len: 100,
            source_mtime_nanos: Some(200),
            status: FingerprintStatus::Ready,
            fingerprint: Some(vec![blob; 64]),
            error: None,
        }
    }

    struct RecordingMaintenance {
        batches: Arc<Mutex<Vec<u32>>>,
        checkpoints: Arc<std::sync::atomic::AtomicUsize>,
        replies: Arc<Mutex<VecDeque<VacuumBytes>>>,
    }

    impl StoreMaintenance for RecordingMaintenance {
        fn incremental_vacuum_pages(&mut self, pages: u32) -> Result<VacuumBytes, StoreError> {
            self.batches.lock().unwrap().push(pages);
            Ok(self.replies.lock().unwrap().pop_front().unwrap_or_default())
        }

        fn checkpoint_truncate(&mut self) -> Result<(), StoreError> {
            self.checkpoints
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(())
        }
    }

    #[test]
    fn a_submitted_pass_runs_and_its_outcome_is_polled() {
        let (service, _fingerprinter, _calls, _cancel, _progress, handle, stop) = service_with(25);
        service.submit(FingerprintCommand::RunPass);

        let report = wait_outcome(&service);
        assert_eq!(report.fingerprinted, 25);
        assert_eq!(report.ready, 25);
        assert!(!service.is_running(), "the pass is over");

        stop.store(true, Ordering::Relaxed);
        handle.join().expect("the worker ends cleanly");
    }

    /// The running pass's progress is polled: call *n* of a 25-track pass
    /// samples `n − 1` completed decodes against the target.
    #[test]
    fn progress_counts_up_while_the_pass_runs() {
        let (service, fingerprinter, _calls, _cancel, progress, handle, stop) = service_with(25);
        let sampled: Arc<Mutex<Vec<(usize, usize)>>> = Arc::new(Mutex::new(Vec::new()));
        let probe = Arc::clone(&sampled);
        let cell = Arc::clone(&progress);
        fingerprinter.lock().unwrap().set_hook(Box::new(move || {
            probe.lock().unwrap().push(*cell.lock().unwrap());
        }));
        service.submit(FingerprintCommand::RunPass);

        let report = wait_outcome(&service);
        assert_eq!(report.fingerprinted, 25);

        let sampled = sampled.lock().unwrap();
        assert_eq!(sampled.len(), 25, "one sample per decode");
        assert_eq!(sampled[1], (1, 25), "call two sees one landed decode");
        assert_eq!(*sampled.last().unwrap(), (24, 25));

        stop.store(true, Ordering::Relaxed);
        handle.join().expect("the worker ends cleanly");
    }

    /// Cancelling stops the pass at its next boundary and keeps everything
    /// it already committed — the outcome says so.
    #[test]
    fn cancel_stops_a_running_pass_which_keeps_its_committed_batches() {
        let (service, fingerprinter, calls, cancel, _progress, handle, stop) = service_with(25);
        let flag = Arc::clone(&cancel);
        fingerprinter.lock().unwrap().set_hook(Box::new(move || {
            static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            if CALLS.fetch_add(1, Ordering::Relaxed) + 1 == 10 {
                flag.store(true, Ordering::Relaxed);
            }
        }));
        service.submit(FingerprintCommand::RunPass);

        let report = wait_outcome(&service);
        assert!(report.cancelled, "the pass reports its interruption");
        assert_eq!(
            report.fingerprinted, 10,
            "exactly the committed first batch"
        );
        assert_eq!(calls.lock().unwrap().len(), 10);

        stop.store(true, Ordering::Relaxed);
        handle.join().expect("the worker ends cleanly");
    }

    /// The stop lever ends an idle worker cleanly — the shutdown contract.
    #[test]
    fn the_stop_lever_ends_an_idle_worker() {
        let (service, _fingerprinter, _calls, _cancel, _progress, handle, stop) = service_with(3);
        assert!(!service.is_running());
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("an idle worker ends on the lever");
        let _ = service;
    }

    // --- Per-path clear and bounded disk reclaim --------------------------

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one end-to-end test seeds two roots, cancels a live pass, and verifies clear isolation"
    )]
    fn a_clear_during_a_pass_cancels_the_pass_then_clears_only_its_root() {
        let (_dir, mut store) = open_test_store();
        let root_a = PathBuf::from("music/a");
        let paths = [
            "music/a/a0.flac",
            "music/a/a1.flac",
            "music/a/a2.flac",
            "music/a2/keep.flac",
            "music/b/b0.flac",
            "music/b/b1.flac",
        ];
        seed_tracks(&mut store, &paths);
        store
            .apply_fingerprint_batch(&[
                ready_write("music/a2/keep.flac", 1),
                ready_write("music/b/b0.flac", 2),
                ready_write("music/b/b1.flac", 3),
            ])
            .expect("seed sibling fingerprints");
        store
            .apply_match_batch(
                &[DuplicateEdge {
                    track_a: TrackId("music/b/b0.flac".to_string()),
                    track_b: TrackId("music/b/b1.flac".to_string()),
                    confidence: 0.9,
                    overlap_ratio: 0.8,
                }],
                &[
                    TrackId("music/a2/keep.flac".to_string()),
                    TrackId("music/b/b0.flac".to_string()),
                    TrackId("music/b/b1.flac".to_string()),
                ],
            )
            .expect("seed sibling edges");

        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0, 0)));
        let fingerprinter = Arc::new(Mutex::new(FakeFingerprinter::new()));
        let calls = fingerprinter.lock().unwrap().calls();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let hook_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let entered = Arc::new(Mutex::new(Some(entered_tx)));
        let release = Arc::new(Mutex::new(Some(release_rx)));
        fingerprinter.lock().unwrap().set_hook(Box::new(move || {
            let call = hook_calls.fetch_add(1, Ordering::Relaxed) + 1;
            if call == 2 {
                if let Some(tx) = entered.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = release.lock().unwrap().take() {
                    let _ = rx.recv();
                }
            }
        }));
        let (service, worker) = FingerprintService::with_source_stamp(
            FingerprintServicePorts {
                fingerprinter: Box::new(Arc::clone(&fingerprinter)),
                queries: Box::new(store.clone()),
                fingerprint_queries: Box::new(store.clone()),
                fingerprint_mutations: Box::new(store.clone()),
                maintenance: Box::new(store.clone()),
                algorithm_version: TEST_VERSION,
                decode_lane: DecodeLane::new(),
            },
            PassWorkerLevers::new(
                Arc::clone(&stop),
                Arc::clone(&cancel),
                Arc::clone(&progress),
            ),
            fixed_stamps(),
        );
        let handle = thread::spawn(move || worker.run());
        service.submit(FingerprintCommand::RunPass);
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the pass reached its second track");
        service.submit(FingerprintCommand::ClearAnalysis {
            root: root_a.clone(),
        });
        release_tx.send(()).expect("release the fingerprinter");
        let pass_report = wait_outcome(&service);
        assert!(pass_report.cancelled, "the clear cancelled the active pass");
        assert_eq!(
            pass_report.fingerprinted, 2,
            "the decoded pair committed before the clear"
        );
        let clear_report = wait_clear(&service);
        assert_eq!(clear_report.root, root_a);
        assert_eq!(clear_report.removed_tracks, 2);
        assert_eq!(clear_report.error, None);
        assert_eq!(calls.lock().unwrap().len(), 2);

        stop.store(true, Ordering::Relaxed);
        handle.join().expect("the worker ends cleanly");

        assert!(
            store
                .fingerprint_metadata_under(&root_a)
                .expect("cleared metadata")
                .is_empty(),
            "no fingerprint under the cleared root remains after the clear"
        );
        assert_eq!(
            store
                .fingerprint_metadata_under(Path::new("music/a2"))
                .expect("byte-prefix sibling metadata")
                .len(),
            1,
            "a byte-prefix sibling root survives"
        );
        let surviving_b = store
            .fingerprint_metadata_under(Path::new("music/b"))
            .expect("sibling metadata");
        assert_eq!(surviving_b.len(), 2);
        assert!(surviving_b.iter().all(|row| row.matched));
        assert_eq!(
            store.duplicate_edges().expect("edges").len(),
            1,
            "the sibling root's edge survives while the cleared root's edges cascade"
        );
    }

    #[test]
    fn clear_on_an_empty_root_reports_nothing_and_skips_maintenance() {
        let (_dir, store) = open_test_store();
        let root = PathBuf::from("music/empty");
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0, 0)));
        let batches = Arc::new(Mutex::new(Vec::new()));
        let checkpoints = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let fingerprinter = Arc::new(Mutex::new(FakeFingerprinter::new()));
        let (service, worker) = FingerprintService::with_source_stamp(
            FingerprintServicePorts {
                fingerprinter: Box::new(Arc::clone(&fingerprinter)),
                queries: Box::new(store.clone()),
                fingerprint_queries: Box::new(store.clone()),
                fingerprint_mutations: Box::new(store.clone()),
                maintenance: Box::new(RecordingMaintenance {
                    batches: Arc::clone(&batches),
                    checkpoints: Arc::clone(&checkpoints),
                    replies: Arc::new(Mutex::new(VecDeque::new())),
                }),
                algorithm_version: TEST_VERSION,
                decode_lane: DecodeLane::new(),
            },
            PassWorkerLevers::new(
                Arc::clone(&stop),
                Arc::clone(&cancel),
                Arc::clone(&progress),
            ),
            fixed_stamps(),
        );
        let handle = thread::spawn(move || worker.run());
        service.submit(FingerprintCommand::ClearAnalysis { root: root.clone() });
        let report = wait_clear(&service);
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("the worker ends cleanly");

        assert_eq!(report.root, root);
        assert_eq!(report.removed_tracks, 0);
        assert_eq!(report.bytes_reclaimed, 0);
        assert_eq!(report.vacuum_batches, 0);
        assert_eq!(report.error, None);
        assert!(
            batches.lock().unwrap().is_empty(),
            "nothing to clear skips the vacuum"
        );
        assert_eq!(
            checkpoints.load(Ordering::Relaxed),
            0,
            "nothing to clear skips the checkpoint"
        );
        assert_eq!(store.fingerprint_generation().current(), 0);
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one test walks the first bounded clear and a second non-reclaiming clear end to end"
    )]
    fn clear_bumps_generation_and_reclaims_in_bounded_batches_then_checkpoints() {
        let (_dir, mut store) = open_test_store();
        seed_tracks(
            &mut store,
            &[
                "music/a/track.flac",
                "music/a2/keep.flac",
                "music/zero/one.flac",
            ],
        );
        store
            .apply_fingerprint_batch(&[
                ready_write("music/a/track.flac", 1),
                ready_write("music/a2/keep.flac", 2),
                ready_write("music/zero/one.flac", 3),
            ])
            .expect("seed rows");
        let generation = store.fingerprint_generation();
        let before = generation.current();
        let batches = Arc::new(Mutex::new(Vec::new()));
        let checkpoints = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let replies = Arc::new(Mutex::new(VecDeque::from([
            VacuumBytes {
                pages_reclaimed: 3,
                bytes_reclaimed: 3 * 4096,
                remaining_free_pages: 2,
            },
            VacuumBytes {
                pages_reclaimed: 2,
                bytes_reclaimed: 2 * 4096,
                remaining_free_pages: 0,
            },
            VacuumBytes::default(),
        ])));
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0, 0)));
        let fingerprinter = Arc::new(Mutex::new(FakeFingerprinter::new()));
        let (service, worker) = FingerprintService::with_source_stamp(
            FingerprintServicePorts {
                fingerprinter: Box::new(Arc::clone(&fingerprinter)),
                queries: Box::new(store.clone()),
                fingerprint_queries: Box::new(store.clone()),
                fingerprint_mutations: Box::new(store.clone()),
                maintenance: Box::new(RecordingMaintenance {
                    batches: Arc::clone(&batches),
                    checkpoints: Arc::clone(&checkpoints),
                    replies: Arc::clone(&replies),
                }),
                algorithm_version: TEST_VERSION,
                decode_lane: DecodeLane::new(),
            },
            PassWorkerLevers::new(
                Arc::clone(&stop),
                Arc::clone(&cancel),
                Arc::clone(&progress),
            ),
            fixed_stamps(),
        );
        let handle = thread::spawn(move || worker.run());
        service.submit(FingerprintCommand::ClearAnalysis {
            root: PathBuf::from("music/a"),
        });
        let report = wait_clear(&service);
        assert_eq!(report.root, PathBuf::from("music/a"));
        assert_eq!(report.removed_tracks, 1);
        assert_eq!(report.bytes_reclaimed, 5 * 4096);
        assert_eq!(report.vacuum_batches, 2);
        assert_eq!(report.error, None);
        assert_eq!(
            batches.lock().unwrap().as_slice(),
            &[CLEAR_VACUUM_BATCH_PAGES, CLEAR_VACUUM_BATCH_PAGES]
        );
        assert_eq!(checkpoints.load(Ordering::Relaxed), 1);
        assert_eq!(
            generation.current(),
            before + 1,
            "the clear commit bumps the fingerprint generation once"
        );
        assert!(
            store
                .fingerprint_metadata_under(Path::new("music/a"))
                .expect("cleared metadata")
                .is_empty()
        );
        assert_eq!(
            store
                .fingerprint_metadata_under(Path::new("music/a2"))
                .expect("byte-prefix sibling metadata")
                .len(),
            1,
            "a byte-prefix sibling root survives"
        );

        // A batch that reclaims nothing stops the loop after one call and
        // still checkpoints the cleared commit.
        service.submit(FingerprintCommand::ClearAnalysis {
            root: PathBuf::from("music/zero"),
        });
        let second = wait_clear(&service);
        assert_eq!(second.removed_tracks, 1);
        assert_eq!(second.vacuum_batches, 1);
        assert_eq!(second.bytes_reclaimed, 0);
        assert_eq!(second.error, None);
        assert_eq!(batches.lock().unwrap().len(), 3);
        assert_eq!(checkpoints.load(Ordering::Relaxed), 2);
        assert_eq!(generation.current(), before + 2);

        stop.store(true, Ordering::Relaxed);
        handle.join().expect("the worker ends cleanly");
    }

    // --- Shared decode lane with the ReplayGain Pass -----------------------

    struct BlockingAnalyzer {
        entered: Arc<Mutex<Option<std::sync::mpsc::Sender<()>>>>,
        release: Arc<Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
    }

    impl LoudnessAnalyzer for BlockingAnalyzer {
        fn measure_track(&self, _path: &Path) -> Result<TrackLoudness, LibraryError> {
            if let Some(tx) = self.entered.lock().unwrap().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = self.release.lock().unwrap().take() {
                let _ = rx.recv();
            }
            Ok(TrackLoudness {
                track_gain_db: -6.0,
                track_peak: 0.5,
            })
        }
    }

    struct NoopWriter;

    impl ReplayGainWriter for NoopWriter {
        fn write_replaygain(
            &self,
            _path: &Path,
            _tags: &ReplayGainTags,
        ) -> Result<(), LibraryError> {
            Ok(())
        }
    }

    /// The `ReplayGain` Pass and the Fingerprint Pass share one decode lane:
    /// while a `ReplayGain` pass is decoding, a submitted Fingerprint Pass waits
    /// for the lane and does not decode, and runs once the lane is released.
    #[test]
    fn replaygain_and_fingerprint_passes_share_one_decode_lane() {
        let lane = DecodeLane::new();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();

        // The ReplayGain service and its worker, holding the shared lane.
        let rg_stop = Arc::new(AtomicBool::new(false));
        let rg_cancel = Arc::new(AtomicBool::new(false));
        let rg_progress = Arc::new(Mutex::new((0, 0)));
        let analyzer = BlockingAnalyzer {
            entered: Arc::new(Mutex::new(Some(entered_tx))),
            release: Arc::new(Mutex::new(Some(release_rx))),
        };
        let (rg_service, rg_worker) = PassService::new(
            PassServicePorts {
                analyzer: Box::new(analyzer),
                writer: Box::new(NoopWriter),
                queries: Box::new(library_of(1)),
                mutations: Box::new(StubLibraryMutationStore::default()),
                decode_lane: lane.clone(),
            },
            PassWorkerLevers::new(Arc::clone(&rg_stop), Arc::clone(&rg_cancel), rg_progress),
        );
        let rg_handle = thread::spawn(move || rg_worker.run());
        rg_service.submit(PassCommand::LibraryWide {
            track_values: true,
            album_values: false,
            force: false,
        });

        // Wait until the ReplayGain pass is inside its decode.
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the ReplayGain pass started decoding");

        // The Fingerprint service, sharing the same lane.
        let fp_stop = Arc::new(AtomicBool::new(false));
        let fp_cancel = Arc::new(AtomicBool::new(false));
        let fp_progress = Arc::new(Mutex::new((0, 0)));
        let fingerprinter = Arc::new(Mutex::new(FakeFingerprinter::new()));
        let calls = fingerprinter.lock().unwrap().calls();
        let (service, worker) = FingerprintService::with_source_stamp(
            FingerprintServicePorts {
                fingerprinter: Box::new(Arc::clone(&fingerprinter)),
                queries: Box::new(library_of(1)),
                fingerprint_queries: Box::new(StubFingerprintQueryStore::empty()),
                fingerprint_mutations: Box::new(StubFingerprintMutationStore::new()),
                maintenance: Box::new(StubStoreMaintenance),
                algorithm_version: TEST_VERSION,
                decode_lane: lane.clone(),
            },
            PassWorkerLevers::new(
                Arc::clone(&fp_stop),
                Arc::clone(&fp_cancel),
                Arc::clone(&fp_progress),
            ),
            fixed_stamps(),
        );
        let fp_handle = thread::spawn(move || worker.run());
        service.submit(FingerprintCommand::RunPass);

        // While the ReplayGain pass holds the lane, the Fingerprint Pass
        // waits: it has not decoded anything yet.
        thread::sleep(Duration::from_millis(100));
        assert!(
            calls.lock().unwrap().is_empty(),
            "the Fingerprint Pass must wait for the ReplayGain Pass's decode lane"
        );

        release_tx.send(()).expect("release the ReplayGain decode");
        let rg_report = wait_pass_outcome(&rg_service);
        assert_eq!(rg_report.measured, 1);
        let report = wait_outcome(&service);
        assert_eq!(report.fingerprinted, 1);
        assert_eq!(calls.lock().unwrap().len(), 1);

        fp_stop.store(true, Ordering::Relaxed);
        fp_handle.join().expect("the worker ends cleanly");
        rg_stop.store(true, Ordering::Relaxed);
        rg_handle
            .join()
            .expect("the ReplayGain worker ends cleanly");
    }
}
