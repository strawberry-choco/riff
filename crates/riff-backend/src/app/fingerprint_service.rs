//! The Fingerprint Pass service: the library app layer's Fingerprint Pass use
//! case behind a backend app-layer service seam (ADR 0006), on its own worker
//! thread with its own stop lever — spawned and joined by the Composition
//! Root.
//!
//! The front end ([`Fingerprints`]) has the shape every sibling pass service
//! shares: submit a command, poll the outcome, poll the progress. The worker
//! drains one command at a time — a pass is long, and a second pass queued
//! behind a running one waits its turn. Extraction and matching run over the
//! shared [`WorkBudget`]; the per-path clear stays outside the budget because
//! it is Store maintenance.
//!
//! Cancellation is a token tree: the Composition Root owns one root token,
//! the service holds a child of it, and each pass run gets a fresh child run
//! token. Front-end `cancel()` cancels the active run (or arms a pending
//! cancel for a queued pass that has not started), while the service token —
//! and so the root — cancels every pass promptly, including a permit wait. A
//! clear submitted during a pass cancels it at its next safe boundary and
//! runs once the pass returns, so no fingerprint for the cleared root commits
//! after the clear.

use riff_library::app::fingerprint_pass::{
    FingerprintPass, FingerprintPassReport, FingerprintPhase, SourceStampFn, file_source_stamp,
};
use riff_library::app::store::{
    FingerprintMutationStore, FingerprintQueryStore, LibraryQueryStore, StoreMaintenance,
};
use riff_library::app::traits::{AudioFingerprinter, RootAvailability};
use riff_load_balancer::app::cancel_token::CancelToken;
use riff_load_balancer::app::work_budget::WorkBudget;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::app::MutexExt;
use crate::app::WORKER_POLL;
use crate::app::pass_service::{PassRunCancel, PassServiceLevers};
use crate::app::worker_channel::{
    OutcomeReceiver, OutcomeSender, Received, WorkerChannel, WorkerEndpoint, outcome_pair,
    worker_channel,
};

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
    /// Run one pass inside `scope` (the whole library when `None`). With
    /// `retry_failed`, only the scope's unreadable Tracks are decoded again.
    RunPassScoped {
        /// The Library Path to analyze, or `None` for the whole library.
        scope: Option<PathBuf>,
        /// Retry only current-version Tracks whose fingerprint read failed.
        retry_failed: bool,
    },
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

    /// The running pass's `(done, total)` progress for its current phase.
    /// `(0, 0)` while idle.
    fn poll_progress(&self) -> (usize, usize);

    /// Which phase the current `(done, total)` pair belongs to.
    fn poll_phase(&self) -> FingerprintPhase;
}

/// The [`Fingerprints`] front end over the channels the worker reads.
#[derive(Clone)]
pub struct FingerprintService {
    channel: WorkerChannel<FingerprintCommand, FingerprintPassReport>,
    clear_rx: OutcomeReceiver<ClearReport>,
    pass_cancel: PassRunCancel,
    running: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
    phase: Arc<Mutex<FingerprintPhase>>,
}

/// The Fingerprint Pass service's ports: the fingerprinter, the Library and
/// fingerprint query/mutation ports, the store maintenance port the per-path
/// clear drives, the algorithm version, and the shared work budget.
pub struct FingerprintServicePorts {
    /// Fingerprints decoded Tracks.
    pub fingerprinter: Box<dyn AudioFingerprinter + Send + Sync>,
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
    /// The shared background/interactive permit budget.
    pub budget: WorkBudget,
    /// Whether a Track's Library Path is available for analysis right now.
    pub root_availability: Arc<dyn RootAvailability>,
}

impl Fingerprints for FingerprintService {
    fn submit(&self, command: FingerprintCommand) {
        let is_clear = matches!(command, FingerprintCommand::ClearAnalysis { .. });
        if !is_clear {
            self.pass_cancel.submitted();
        }
        self.channel.submit(command);
        if is_clear {
            // A clear queued behind or during a pass cancels the pass at its
            // next safe boundary. Sending before cancelling means the worker's
            // start-of-pass drain and clear priority cannot lose the request
            // (see `FingerprintWorker::run`).
            self.pass_cancel.cancel();
        }
    }

    fn cancel(&self) {
        self.pass_cancel.cancel();
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    fn poll(&self) -> Option<FingerprintPassReport> {
        self.channel.poll()
    }

    fn poll_clear(&self) -> Option<ClearReport> {
        self.clear_rx.poll()
    }

    fn poll_progress(&self) -> (usize, usize) {
        *self.progress.lock_or_recover()
    }

    fn poll_phase(&self) -> FingerprintPhase {
        *self.phase.lock_or_recover()
    }
}

impl FingerprintService {
    /// Wire one service/worker pair over its ports and shared control cells.
    /// The levers carry the stop flag ending the worker thread, the shared
    /// `(done, total)` progress cell, and the service's cancel-token branch.
    /// The ports carry the shared work budget extraction and matching take
    /// their background permits from.
    pub fn new(
        ports: FingerprintServicePorts,
        levers: PassServiceLevers,
    ) -> (Self, FingerprintWorker) {
        Self::with_source_stamp(ports, levers, Box::new(file_source_stamp))
    }

    /// The same wiring with an injected source-stamp reader, so a test can
    /// simulate changed or vanishing files without touching the filesystem.
    fn with_source_stamp(
        ports: FingerprintServicePorts,
        levers: PassServiceLevers,
        source_stamp: SourceStampFn,
    ) -> (Self, FingerprintWorker) {
        let FingerprintServicePorts {
            fingerprinter,
            queries,
            fingerprint_queries,
            fingerprint_mutations,
            maintenance,
            algorithm_version,
            budget,
            root_availability,
        } = ports;
        let PassServiceLevers {
            stop,
            progress,
            service_token,
        } = levers;
        // The service token observes the worker's stop lever: a stop raised
        // during a permit wait (extraction or matching) reads as cancellation
        // through the run's child token, so the wait aborts promptly.
        service_token.observe_stop(Arc::clone(&stop));
        let (channel, endpoint) = worker_channel();
        let (clear_tx, clear_rx) = outcome_pair();
        let running = Arc::new(AtomicBool::new(false));
        let phase = Arc::new(Mutex::new(FingerprintPhase::default()));
        let pass_cancel = PassRunCancel::new();
        (
            Self {
                channel,
                clear_rx,
                pass_cancel: pass_cancel.clone(),
                running: Arc::clone(&running),
                progress: Arc::clone(&progress),
                phase: Arc::clone(&phase),
            },
            FingerprintWorker {
                endpoint,
                clear_tx,
                maintenance,
                pass_cancel,
                service_token,
                budget,
                running,
                progress,
                phase,
                stop,
                pass: FingerprintPass::new(
                    fingerprinter,
                    queries,
                    fingerprint_queries,
                    fingerprint_mutations,
                    algorithm_version,
                    source_stamp,
                    root_availability,
                ),
            },
        )
    }
}

/// The blocking half: drains one command at a time to completion.
pub struct FingerprintWorker {
    endpoint: WorkerEndpoint<FingerprintCommand, FingerprintPassReport>,
    clear_tx: OutcomeSender<ClearReport>,
    maintenance: Box<dyn StoreMaintenance + Send>,
    pass_cancel: PassRunCancel,
    service_token: CancelToken,
    budget: WorkBudget,
    running: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
    phase: Arc<Mutex<FingerprintPhase>>,
    stop: Arc<AtomicBool>,
    pass: FingerprintPass,
}

impl FingerprintWorker {
    /// Serve commands until the stop lever is raised or the front end
    /// disconnects.
    ///
    /// A waiting clear has priority over a pass that has not started (moving
    /// that pass behind the clear), and a clear that arrives during a pass
    /// cancels the pass run's child `CancelToken` so the pass returns at its
    /// next Track or candidate-batch boundary. The clear then executes
    /// serially after the pass has returned, so no pass commit can land
    /// after it.
    pub fn run(self) {
        let Self {
            endpoint,
            clear_tx,
            maintenance,
            pass_cancel,
            service_token,
            budget,
            running,
            progress,
            phase,
            stop,
            pass,
        } = self;
        let mut worker = FingerprintWorkerCore {
            endpoint: endpoint.clone(),
            clear_tx,
            maintenance,
            pass_cancel,
            service_token,
            budget,
            running,
            progress,
            phase,
            stop: Arc::clone(&stop),
            pass,
        };
        let mut pending: VecDeque<FingerprintCommand> = VecDeque::new();
        while !worker.stop.load(Ordering::Relaxed) {
            if pending.is_empty() {
                match endpoint.receive(WORKER_POLL) {
                    Received::Request(command) => pending.push_back(command),
                    Received::Idle => continue,
                    Received::Closed => break,
                }
            }
            // Absorb whatever else queued so a clear is visible before a
            // pass starts.
            while let Some(command) = endpoint.try_request() {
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
            if worker.stop.load(Ordering::Relaxed) {
                break;
            }
            match command {
                FingerprintCommand::ClearAnalysis { root } => {
                    // A clear only cancels the pass it interrupted; a pass
                    // still queued behind it starts fresh.
                    worker.pass_cancel.clear_pending();
                    let report = worker.clear_root(&root);
                    worker.clear_tx.publish(report);
                }
                command @ (FingerprintCommand::RunPass
                | FingerprintCommand::RunPassScoped { .. }) => {
                    // Absorb whatever queued before starting: a clear
                    // submitted before this point runs first, and the pass
                    // then starts fresh. A clear submitted after this drain
                    // cancels the run token armed by `begin`.
                    while let Some(command) = endpoint.try_request() {
                        pending.push_back(command);
                    }
                    if pending
                        .iter()
                        .any(|command| matches!(command, FingerprintCommand::ClearAnalysis { .. }))
                    {
                        pending.push_front(command.clone());
                        continue;
                    }
                    let (scope, retry_failed) = match &command {
                        FingerprintCommand::RunPass => (None, false),
                        FingerprintCommand::RunPassScoped {
                            scope,
                            retry_failed,
                        } => (scope.clone(), *retry_failed),
                        FingerprintCommand::ClearAnalysis { .. } => unreachable!(),
                    };
                    let token = worker.pass_cancel.begin(&worker.service_token);
                    worker.running.store(true, Ordering::Relaxed);
                    *worker.progress.lock_or_recover() = (0, 0);
                    *worker.phase.lock_or_recover() = FingerprintPhase::default();
                    let report = worker.pass.run_scoped(
                        &token,
                        &worker.budget,
                        scope.as_deref(),
                        retry_failed,
                        |phase, done, total| {
                            *worker.progress.lock_or_recover() = (done, total);
                            *worker.phase.lock_or_recover() = phase;
                        },
                    );
                    worker.pass_cancel.end();
                    worker.running.store(false, Ordering::Relaxed);
                    worker.endpoint.publish(report);
                }
            }
        }
    }
}

/// The worker state the Fingerprint queue loop serves: its endpoint, the clear
/// result channel, the shared control cells, the budget, and the pass use
/// case.
struct FingerprintWorkerCore {
    endpoint: WorkerEndpoint<FingerprintCommand, FingerprintPassReport>,
    clear_tx: OutcomeSender<ClearReport>,
    maintenance: Box<dyn StoreMaintenance + Send>,
    pass_cancel: PassRunCancel,
    service_token: CancelToken,
    budget: WorkBudget,
    running: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
    phase: Arc<Mutex<FingerprintPhase>>,
    stop: Arc<AtomicBool>,
    pass: FingerprintPass,
}

impl FingerprintWorkerCore {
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
    use riff_library::app::errors::LibraryError;
    use riff_library::app::store::{FingerprintMetadata, FingerprintStatus};
    use riff_library::app::traits::{FingerprintOutcome, TrackFingerprint};
    use riff_load_balancer::app::work_budget::{LoadProfile, LoadSample};
    use riff_persistence::errors::StoreError;
    use riff_persistence::fingerprint::{DuplicateEdge, FingerprintWrite, VacuumBytes};
    use riff_persistence::test_support::{
        StubFingerprintMutationStore, StubFingerprintQueryStore, StubLibraryQueryStore,
        StubStoreMaintenance,
    };
    use riff_persistence::track::{Track, TrackId, TrackMetadata};
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::Condvar;
    use std::sync::atomic::AtomicUsize;
    use std::thread;
    use std::time::{Duration, Instant};

    const TEST_VERSION: u32 = 7;

    /// One background permit and one worker: deterministic serial baseline.
    fn serial_budget() -> WorkBudget {
        WorkBudget::with_cores(LoadProfile::Light, 1)
    }

    /// `cores` background permits and worker threads, ignoring pressure.
    fn full_budget(cores: usize) -> WorkBudget {
        WorkBudget::with_cores(LoadProfile::Full, cores)
    }

    /// A Light budget with saturated pressure, so background permits are zero
    /// until the sample drops.
    fn zero_permit_budget() -> WorkBudget {
        let budget = WorkBudget::with_cores(LoadProfile::Light, 2);
        budget.set_sample(LoadSample::new(1.0, 1.0, 1.0));
        budget
    }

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

    fn library_with(paths: &[&str]) -> StubLibraryQueryStore {
        let all: Arc<Vec<String>> =
            Arc::new(paths.iter().map(|path| (*path).to_string()).collect());
        let ids = Arc::clone(&all);
        let lookup = Arc::clone(&all);
        StubLibraryQueryStore::new(move |id| {
            lookup.contains(&id.0).then(|| {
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

    /// A library of `count` Tracks for the library-wide command.
    fn library_of(count: usize) -> StubLibraryQueryStore {
        let tracks: Vec<String> = (0..count).map(|i| format!("music/t{i:02}.flac")).collect();
        let refs: Vec<&str> = tracks.iter().map(String::as_str).collect();
        library_with(&refs)
    }

    fn fixed_stamps() -> SourceStampFn {
        Box::new(|_| {
            Ok(riff_library::app::fingerprint_pass::SourceStamp {
                source_len: 100,
                source_mtime_nanos: Some(200),
            })
        })
    }

    /// A fingerprinter with per-path gates and concurrency/order probes.
    #[derive(Default)]
    struct GateState {
        blocked: HashMap<String, bool>,
        calls: Vec<String>,
        completed: Vec<String>,
        active: usize,
        peak: usize,
    }

    #[derive(Clone)]
    struct GatedFingerprinter {
        state: Arc<Mutex<GateState>>,
        changed: Arc<Condvar>,
    }

    impl GatedFingerprinter {
        fn new(blocked: &[&str]) -> Self {
            Self {
                state: Arc::new(Mutex::new(GateState {
                    blocked: blocked
                        .iter()
                        .map(|path| ((*path).to_string(), true))
                        .collect(),
                    ..GateState::default()
                })),
                changed: Arc::new(Condvar::new()),
            }
        }

        fn open(&self, path: &str) {
            self.state
                .lock()
                .unwrap()
                .blocked
                .insert(path.to_string(), false);
            self.changed.notify_all();
        }

        fn open_all(&self) {
            let mut state = self.state.lock().unwrap();
            for open in state.blocked.values_mut() {
                *open = false;
            }
            self.changed.notify_all();
        }

        fn wait_until(&self, mut ready: impl FnMut(&GateState) -> bool) -> bool {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut state = self.state.lock().unwrap();
            while !ready(&state) {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return false;
                }
                let (guard, timeout) = self
                    .changed
                    .wait_timeout(state, remaining.min(Duration::from_millis(50)))
                    .unwrap();
                state = guard;
                if timeout.timed_out() && Instant::now() >= deadline {
                    return false;
                }
            }
            true
        }

        fn wait_active(&self, expected: usize) -> bool {
            self.wait_until(|state| state.active == expected)
        }

        fn wait_completed(&self, path: &str) -> bool {
            self.wait_until(|state| state.completed.iter().any(|done| done == path))
        }

        fn calls(&self) -> Vec<String> {
            self.state.lock().unwrap().calls.clone()
        }

        fn peak(&self) -> usize {
            self.state.lock().unwrap().peak
        }
    }

    impl AudioFingerprinter for GatedFingerprinter {
        fn fingerprint_track(&self, path: &Path) -> Result<FingerprintOutcome, LibraryError> {
            let key = path.to_string_lossy().into_owned();
            let mut state = self.state.lock().unwrap();
            state.calls.push(key.clone());
            state.active += 1;
            state.peak = state.peak.max(state.active);
            self.changed.notify_all();
            while state.blocked.get(&key).copied().unwrap_or(false) {
                let (guard, timeout) = self
                    .changed
                    .wait_timeout(state, Duration::from_secs(5))
                    .unwrap();
                state = guard;
                if timeout.timed_out() {
                    break;
                }
            }
            state.active -= 1;
            state.completed.push(key.clone());
            self.changed.notify_all();
            drop(state);
            Ok(FingerprintOutcome::Ready(TrackFingerprint {
                raw: vec![1, 2, 3],
                compressed: key.into_bytes(),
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

    #[derive(Default)]
    struct RecordedMutations {
        batches: Vec<Vec<FingerprintWrite>>,
        match_batches: Vec<(Vec<DuplicateEdge>, Vec<TrackId>)>,
        clears: Vec<PathBuf>,
        clear_removed: usize,
    }

    #[derive(Clone, Default)]
    struct RecordingMutations(Arc<Mutex<RecordedMutations>>);

    impl RecordingMutations {
        fn new() -> Self {
            Self::default()
        }

        fn with_clear_removed(removed: usize) -> Self {
            let mutations = Self::new();
            mutations.0.lock().unwrap().clear_removed = removed;
            mutations
        }

        fn batches(&self) -> Vec<Vec<FingerprintWrite>> {
            self.0.lock().unwrap().batches.clone()
        }

        fn match_batches(&self) -> Vec<(Vec<DuplicateEdge>, Vec<TrackId>)> {
            self.0.lock().unwrap().match_batches.clone()
        }

        fn clears(&self) -> Vec<PathBuf> {
            self.0.lock().unwrap().clears.clone()
        }
    }

    impl FingerprintMutationStore for RecordingMutations {
        fn apply_fingerprint_batch(
            &mut self,
            writes: &[FingerprintWrite],
        ) -> Result<usize, StoreError> {
            if !writes.is_empty() {
                self.0.lock().unwrap().batches.push(writes.to_vec());
            }
            Ok(writes.len())
        }

        fn apply_match_batch(
            &mut self,
            edges: &[DuplicateEdge],
            matched_paths: &[TrackId],
        ) -> Result<usize, StoreError> {
            if !edges.is_empty() || !matched_paths.is_empty() {
                self.0
                    .lock()
                    .unwrap()
                    .match_batches
                    .push((edges.to_vec(), matched_paths.to_vec()));
            }
            Ok(edges.len())
        }

        fn clear_under(&mut self, root: &Path) -> Result<usize, StoreError> {
            let mut state = self.0.lock().unwrap();
            state.clears.push(root.to_path_buf());
            Ok(state.clear_removed)
        }
    }

    /// Maintenance that parks the clear's first bounded vacuum batch until
    /// the test releases it, so commands queued during a clear are
    /// deterministic.
    struct GatedMaintenance {
        entered: Mutex<Option<std::sync::mpsc::Sender<()>>>,
        release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    impl StoreMaintenance for GatedMaintenance {
        fn incremental_vacuum_pages(&mut self, _pages: u32) -> Result<VacuumBytes, StoreError> {
            if let Some(tx) = self.entered.lock().unwrap().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = self.release.lock().unwrap().take() {
                let _ = rx.recv();
            }
            Ok(VacuumBytes {
                pages_reclaimed: 0,
                bytes_reclaimed: 0,
                remaining_free_pages: 0,
            })
        }

        fn checkpoint_truncate(&mut self) -> Result<(), StoreError> {
            Ok(())
        }
    }

    struct WiredService {
        service: FingerprintService,
        progress: Arc<Mutex<(usize, usize)>>,
        stop: Arc<AtomicBool>,
        service_token: CancelToken,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl WiredService {
        fn shutdown(mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(handle) = self.handle.take() {
                handle.join().expect("the worker ends cleanly");
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_wired(
        fingerprinter: Box<dyn AudioFingerprinter + Send + Sync>,
        queries: Box<dyn LibraryQueryStore + Send>,
        fingerprint_queries: Box<dyn FingerprintQueryStore + Send>,
        fingerprint_mutations: Box<dyn FingerprintMutationStore + Send>,
        maintenance: Box<dyn StoreMaintenance + Send>,
        budget: WorkBudget,
        source_stamp: SourceStampFn,
    ) -> WiredService {
        let stop = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0, 0)));
        let service_token = CancelToken::new();
        let (service, worker) = FingerprintService::with_source_stamp(
            FingerprintServicePorts {
                fingerprinter,
                queries,
                fingerprint_queries,
                fingerprint_mutations,
                maintenance,
                algorithm_version: TEST_VERSION,
                budget,
                root_availability: Arc::new(riff_library::test_support::AlwaysAvailable),
            },
            PassServiceLevers::new(
                Arc::clone(&stop),
                Arc::clone(&progress),
                service_token.clone(),
            ),
            source_stamp,
        );
        let handle = thread::spawn(move || worker.run());
        WiredService {
            service,
            progress,
            stop,
            service_token,
            handle: Some(handle),
        }
    }

    /// The wired service over one real worker thread with the default fakes.
    #[allow(clippy::type_complexity)]
    fn service_with(
        tracks: usize,
    ) -> (
        WiredService,
        Arc<Mutex<FakeFingerprinter>>,
        Arc<Mutex<Vec<String>>>,
    ) {
        let fingerprinter = Arc::new(Mutex::new(FakeFingerprinter::new()));
        let calls = fingerprinter.lock().unwrap().calls();
        let wired = spawn_wired(
            Box::new(Arc::clone(&fingerprinter)),
            Box::new(library_of(tracks)),
            Box::new(StubFingerprintQueryStore::empty()),
            Box::new(StubFingerprintMutationStore::new()),
            Box::new(StubStoreMaintenance),
            serial_budget(),
            fixed_stamps(),
        );
        (wired, fingerprinter, calls)
    }

    /// Poll until the worker settles the pass outcome (bounded, so a broken
    /// seam fails the test instead of hanging it).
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

    fn wait_until_running(service: &FingerprintService) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !service.is_running() {
            assert!(Instant::now() < deadline, "the pass never started");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_submitted_pass_runs_and_its_outcome_is_polled() {
        let (wired, _fingerprinter, _calls) = service_with(25);
        wired.service.submit(FingerprintCommand::RunPass);

        let report = wait_outcome(&wired.service);
        assert_eq!(report.fingerprinted, 25);
        assert_eq!(report.ready, 25);
        assert!(!wired.service.is_running(), "the pass is over");

        wired.shutdown();
    }

    /// The running pass's progress cell advances monotonically as decodes
    /// complete, against the fixed decode total.
    #[test]
    fn progress_counts_up_while_the_pass_runs() {
        let (wired, fingerprinter, _calls) = service_with(25);
        let sampled: Arc<Mutex<Vec<(usize, usize)>>> = Arc::new(Mutex::new(Vec::new()));
        let probe = Arc::clone(&sampled);
        let cell = Arc::clone(&wired.progress);
        fingerprinter.lock().unwrap().set_hook(Box::new(move || {
            probe.lock().unwrap().push(*cell.lock().unwrap());
        }));
        wired.service.submit(FingerprintCommand::RunPass);

        let report = wait_outcome(&wired.service);
        assert_eq!(report.fingerprinted, 25);

        let sampled = sampled.lock().unwrap();
        assert_eq!(sampled.len(), 25, "one sample per decode");
        assert!(
            sampled.iter().all(|(_, total)| *total == 25),
            "the decode total stays fixed: {sampled:?}"
        );
        assert!(
            sampled.windows(2).all(|pair| pair[0].0 <= pair[1].0),
            "progress never moves backwards: {sampled:?}"
        );
        assert!(
            sampled.last().is_some_and(|(done, _)| *done < 25),
            "the final decode is not yet counted while it runs"
        );
        drop(sampled);
        assert_eq!(
            wired.service.poll_progress(),
            (25, 25),
            "matching has no pending rows in this fixture, so decode progress is final"
        );
        wired.shutdown();
    }

    /// Cancelling stops the pass at its next boundary and keeps everything
    /// it already committed — the outcome says so.
    #[test]
    fn cancel_stops_a_running_pass_which_keeps_its_committed_batches() {
        let (wired, fingerprinter, calls) = service_with(25);
        let cancel_service = wired.service.clone();
        let seen = Arc::new(AtomicUsize::new(0));
        fingerprinter.lock().unwrap().set_hook(Box::new(move || {
            if seen.fetch_add(1, Ordering::Relaxed) + 1 == 10 {
                cancel_service.cancel();
            }
        }));
        wired.service.submit(FingerprintCommand::RunPass);

        let report = wait_outcome(&wired.service);
        assert!(report.cancelled, "the pass reports its interruption");
        assert_eq!(
            report.fingerprinted, 10,
            "exactly the committed first batch"
        );
        assert_eq!(calls.lock().unwrap().len(), 10);

        wired.shutdown();
    }

    /// The stop lever ends an idle worker cleanly — the shutdown contract.
    #[test]
    fn the_stop_lever_ends_an_idle_worker() {
        let (wired, _fingerprinter, _calls) = service_with(3);
        assert!(!wired.service.is_running());
        wired.shutdown();
    }

    fn parallel_service_with_gate(
        ids: &[&str],
        gate: &GatedFingerprinter,
        budget: WorkBudget,
        mutations: &RecordingMutations,
    ) -> WiredService {
        spawn_wired(
            Box::new(gate.clone()),
            Box::new(library_with(ids)),
            Box::new(StubFingerprintQueryStore::empty()),
            Box::new(mutations.clone()),
            Box::new(StubStoreMaintenance),
            budget,
            fixed_stamps(),
        )
    }

    /// Extraction runs several Tracks at once, up to the background permit
    /// limit, and commits them together in work-list order.
    #[test]
    fn parallel_extraction_runs_up_to_the_background_limit() {
        let ids = [
            "music/t0.flac",
            "music/t1.flac",
            "music/t2.flac",
            "music/t3.flac",
        ];
        let gate = GatedFingerprinter::new(&ids);
        let mutations = RecordingMutations::new();
        let wired = parallel_service_with_gate(&ids, &gate, full_budget(3), &mutations);
        wired.service.submit(FingerprintCommand::RunPass);

        assert!(
            gate.wait_active(3),
            "three Tracks decode under three permits"
        );
        assert_eq!(gate.calls().len(), 3, "the fourth waits for a permit");
        gate.open_all();
        let report = wait_outcome(&wired.service);
        assert_eq!(report.fingerprinted, 4);
        assert_eq!(gate.peak(), 3);
        let batches = mutations.batches();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].len(), 4);
        wired.shutdown();
    }

    /// Light allows one background permit even with several cores/workers.
    #[test]
    fn light_profile_extraction_runs_one_track_at_a_time() {
        let ids = ["music/t0.flac", "music/t1.flac", "music/t2.flac"];
        let gate = GatedFingerprinter::new(&ids);
        let mutations = RecordingMutations::new();
        let wired = parallel_service_with_gate(
            &ids,
            &gate,
            WorkBudget::with_cores(LoadProfile::Light, 4),
            &mutations,
        );
        wired.service.submit(FingerprintCommand::RunPass);

        assert!(gate.wait_active(1), "the one permit is used");
        gate.open_all();
        let report = wait_outcome(&wired.service);
        assert_eq!(report.fingerprinted, 3);
        assert_eq!(gate.peak(), 1, "Light allows one background permit");
        wired.shutdown();
    }

    /// A later Track finishing first still commits in work-list order and
    /// yields the same rows and report as the serial control run.
    #[test]
    fn out_of_order_completion_matches_the_serial_outcome() {
        let ids = ["music/t0.flac", "music/t1.flac"];

        let serial_gate = GatedFingerprinter::new(&[]);
        let serial_mutations = RecordingMutations::new();
        let serial =
            parallel_service_with_gate(&ids, &serial_gate, serial_budget(), &serial_mutations);
        serial.service.submit(FingerprintCommand::RunPass);
        let serial_report = wait_outcome(&serial.service);
        serial.shutdown();

        let gate = GatedFingerprinter::new(&["music/t0.flac"]);
        let mutations = RecordingMutations::new();
        let wired = parallel_service_with_gate(&ids, &gate, full_budget(2), &mutations);
        wired.service.submit(FingerprintCommand::RunPass);
        assert!(
            gate.wait_completed("music/t1.flac"),
            "the later Track finishes first"
        );
        gate.open("music/t0.flac");
        let report = wait_outcome(&wired.service);
        wired.shutdown();

        assert_eq!(report, serial_report);
        assert_eq!(mutations.batches(), serial_mutations.batches());
        let batches = mutations.batches();
        assert_eq!(batches.len(), 1);
        let order: Vec<&str> = batches[0]
            .iter()
            .map(|write| write.path.0.as_str())
            .collect();
        assert_eq!(order, vec!["music/t0.flac", "music/t1.flac"]);
    }

    /// Cancelling while extraction items are in flight stops new dispatch,
    /// lets the in-flight items settle, and commits them in work-list order.
    #[test]
    fn cancellation_stops_parallel_dispatch_and_keeps_settled_results() {
        let ids = [
            "music/t0.flac",
            "music/t1.flac",
            "music/t2.flac",
            "music/t3.flac",
            "music/t4.flac",
        ];
        let gate = GatedFingerprinter::new(&ids);
        let mutations = RecordingMutations::new();
        let wired = parallel_service_with_gate(&ids, &gate, full_budget(2), &mutations);
        wired.service.submit(FingerprintCommand::RunPass);

        assert!(gate.wait_active(2), "two Tracks are in flight");
        wired.service.cancel();
        gate.open_all();
        let report = wait_outcome(&wired.service);
        assert!(report.cancelled);
        assert_eq!(
            gate.calls(),
            vec!["music/t0.flac".to_string(), "music/t1.flac".to_string()],
            "no new Track is dispatched after cancellation"
        );
        assert_eq!(report.fingerprinted, 2, "the settled pair stays committed");
        let batches = mutations.batches();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].len(), 2);
        wired.shutdown();
    }

    /// A clear submitted during a pass cancels that pass, runs before a pass
    /// already queued behind it, and the later pass starts fresh.
    #[test]
    fn a_clear_cancels_the_active_pass_runs_first_and_a_later_pass_starts_fresh() {
        let ids = ["music/t0.flac", "music/t1.flac"];
        let gate = GatedFingerprinter::new(&ids);
        let mutations = RecordingMutations::new();
        let wired = parallel_service_with_gate(&ids, &gate, serial_budget(), &mutations);

        wired.service.submit(FingerprintCommand::RunPass);
        assert!(gate.wait_active(1), "the first pass is decoding");
        wired.service.submit(FingerprintCommand::RunPass);
        wired.service.submit(FingerprintCommand::ClearAnalysis {
            root: PathBuf::from("music"),
        });
        gate.open_all();

        let first = wait_outcome(&wired.service);
        assert!(first.cancelled, "the clear cancelled the active pass");
        assert_eq!(first.fingerprinted, 1, "the settled Track is committed");
        let clear = wait_clear(&wired.service);
        assert_eq!(clear.root, PathBuf::from("music"));
        assert_eq!(clear.removed_tracks, 0);
        assert_eq!(clear.error, None);
        let second = wait_outcome(&wired.service);
        assert!(!second.cancelled, "the pass behind the clear starts fresh");
        assert_eq!(second.fingerprinted, 2);
        assert_eq!(
            mutations.clears(),
            vec![PathBuf::from("music")],
            "the clear ran between the passes"
        );
        wired.shutdown();
    }

    /// A cancel raised while a pass is queued behind Store maintenance marks
    /// that pass cancelled before pickup, so it starts no fresh work.
    #[test]
    fn cancelling_a_queued_pass_before_pickup_prevents_fresh_work() {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let fingerprinter = Arc::new(Mutex::new(FakeFingerprinter::new()));
        let calls = fingerprinter.lock().unwrap().calls();
        let mutations = RecordingMutations::with_clear_removed(1);
        let wired = spawn_wired(
            Box::new(Arc::clone(&fingerprinter)),
            Box::new(library_of(1)),
            Box::new(StubFingerprintQueryStore::empty()),
            Box::new(mutations.clone()),
            Box::new(GatedMaintenance {
                entered: Mutex::new(Some(entered_tx)),
                release: Mutex::new(Some(release_rx)),
            }),
            serial_budget(),
            fixed_stamps(),
        );

        wired.service.submit(FingerprintCommand::ClearAnalysis {
            root: PathBuf::from("music"),
        });
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the clear reached its bounded vacuum");
        wired.service.submit(FingerprintCommand::RunPass);
        wired.service.cancel();
        release_tx.send(()).expect("release the clear");

        let clear = wait_clear(&wired.service);
        assert_eq!(clear.removed_tracks, 1);
        let report = wait_outcome(&wired.service);
        assert!(report.cancelled, "the queued pass started cancelled");
        assert_eq!(report.fingerprinted, 0);
        assert!(calls.lock().unwrap().is_empty(), "no fresh work started");
        wired.shutdown();
    }

    fn pending_row(path: &str) -> FingerprintMetadata {
        FingerprintMetadata {
            path: TrackId(path.to_string()),
            algorithm_version: TEST_VERSION,
            duration_nanos: Some(15_000_000_000),
            source_len: 100,
            source_mtime_nanos: Some(200),
            status: FingerprintStatus::Ready,
            error: None,
            matched: false,
            computed_at_nanos: 1,
        }
    }

    fn pending_match_service(budget: WorkBudget) -> (WiredService, RecordingMutations) {
        let mutations = RecordingMutations::new();
        let queries = StubFingerprintQueryStore::empty()
            .with_metadata(vec![pending_row("music/pending.flac")])
            .with_blob(TrackId("music/pending.flac".to_string()), vec![1, 2, 3, 4]);
        let fingerprinter = Arc::new(Mutex::new(FakeFingerprinter::new()));
        let wired = spawn_wired(
            Box::new(Arc::clone(&fingerprinter)),
            Box::new(library_with(&["music/pending.flac"])),
            Box::new(queries),
            Box::new(mutations.clone()),
            Box::new(StubStoreMaintenance),
            budget,
            fixed_stamps(),
        );
        (wired, mutations)
    }

    /// Matching waits for one background permit; once the budget has one it
    /// runs the streaming matcher and commits the matched flag.
    #[test]
    fn matching_waits_for_a_background_permit_until_pressure_drops() {
        let budget = zero_permit_budget();
        let (wired, mutations) = pending_match_service(budget.clone());
        wired.service.submit(FingerprintCommand::RunPass);
        wait_until_running(&wired.service);
        thread::sleep(Duration::from_millis(50));
        assert!(
            mutations.match_batches().is_empty(),
            "matching does not start without a background permit"
        );
        budget.set_sample(LoadSample::ZERO);
        let report = wait_outcome(&wired.service);
        assert!(!report.cancelled);
        assert_eq!(report.matched, 1);
        assert_eq!(report.match_pending, 0);
        assert_eq!(report.fingerprinted, 0, "a current ready row is match-only");
        let batches = mutations.match_batches();
        assert_eq!(batches.len(), 1);
        assert_eq!(
            batches[0].1,
            vec![TrackId("music/pending.flac".to_string())]
        );
        wired.shutdown();
    }

    /// Cancelling the active pass while matching waits for its permit returns
    /// promptly with a cancelled report and commits nothing.
    #[test]
    fn matching_permit_wait_returns_promptly_when_the_pass_is_cancelled() {
        let (wired, mutations) = pending_match_service(zero_permit_budget());
        wired.service.submit(FingerprintCommand::RunPass);
        wait_until_running(&wired.service);
        thread::sleep(Duration::from_millis(50));
        assert_eq!(
            mutations.match_batches(),
            [] as [(
                std::vec::Vec<riff_persistence::fingerprint::DuplicateEdge>,
                std::vec::Vec<riff_persistence::track::TrackId>
            ); 0]
        );
        let started = Instant::now();
        wired.service.cancel();
        let report = wait_outcome(&wired.service);
        assert!(report.cancelled);
        assert_eq!(report.match_pending, 1);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "cancelling a permit wait returns promptly"
        );
        assert_eq!(
            mutations.match_batches(),
            [] as [(
                std::vec::Vec<riff_persistence::fingerprint::DuplicateEdge>,
                std::vec::Vec<riff_persistence::track::TrackId>
            ); 0]
        );
        wired.shutdown();
    }

    /// A stop raised on the worker lever alone (no token cancelled) aborts a
    /// matching permit wait promptly, joins the worker, and commits nothing.
    #[test]
    fn matching_permit_wait_aborts_promptly_on_the_stop_lever_alone() {
        let (wired, mutations) = pending_match_service(zero_permit_budget());
        wired.service.submit(FingerprintCommand::RunPass);
        wait_until_running(&wired.service);
        thread::sleep(Duration::from_millis(50));
        assert_eq!(
            mutations.match_batches(),
            [] as [(
                std::vec::Vec<riff_persistence::fingerprint::DuplicateEdge>,
                std::vec::Vec<riff_persistence::track::TrackId>
            ); 0]
        );

        let started = Instant::now();
        let handle = wired.handle;
        wired.stop.store(true, Ordering::Relaxed);
        handle
            .expect("worker handle")
            .join()
            .expect("the worker joins promptly after stop");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "stop alone aborted the permit wait promptly"
        );
        assert!(
            mutations.match_batches().is_empty(),
            "no match batch was invented for the stopped wait"
        );
        let report = wired
            .service
            .poll()
            .expect("the stopped waiting pass publishes its cancelled report");
        assert!(
            report.cancelled,
            "the stopped waiting pass reports cancelled, not a fresh complete"
        );
        assert_eq!(report.fingerprinted, 0, "it performed no work");
    }

    /// Cancelling the service stop token cascades to the active run token and
    /// returns the waiting matching run promptly.
    #[test]
    fn matching_permit_wait_returns_promptly_when_the_service_token_is_cancelled() {
        let (wired, mutations) = pending_match_service(zero_permit_budget());
        wired.service.submit(FingerprintCommand::RunPass);
        wait_until_running(&wired.service);
        thread::sleep(Duration::from_millis(50));
        assert_eq!(
            mutations.match_batches(),
            [] as [(
                std::vec::Vec<riff_persistence::fingerprint::DuplicateEdge>,
                std::vec::Vec<riff_persistence::track::TrackId>
            ); 0]
        );
        let started = Instant::now();
        wired.service_token.cancel();
        let report = wait_outcome(&wired.service);
        assert!(report.cancelled);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "cancelling the service token returns promptly"
        );
        assert_eq!(
            mutations.match_batches(),
            [] as [(
                std::vec::Vec<riff_persistence::fingerprint::DuplicateEdge>,
                std::vec::Vec<riff_persistence::track::TrackId>
            ); 0]
        );
        wired.shutdown();
    }
}
