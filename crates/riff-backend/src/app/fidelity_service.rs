//! The Fidelity Pass service: the library app layer's [`FidelityPass`] use
//! case behind a backend app-layer service seam (ADR 0006), on its own worker
//! thread with its own stop lever — spawned and joined by the Composition
//! Root.
//!
//! The front end ([`FidelityService`]) accepts a command, exposes whether a
//! command is queued or running, reports progress, and drains the settled
//! [`FidelityReport`]. The worker is a parallel coordinator over the shared
//! [`WorkBudget`]: one library-wide command runs at a time through
//! [`FidelityPass::run_with_boundary`], while queued targeted Track commands
//! — the interactive class — are drained at every work-unit boundary and run
//! on the interactive reserve with their own cancel tokens. A duplicate
//! library-wide command while one is queued or running is dropped. The worker
//! checks its stop flag at least every [`WORKER_POLL`] while idle and never
//! takes a session lock, so analysis never blocks session reads or playback.
//!
//! Cancellation is a token tree: the run tokens are children of the service
//! token, a child of the Composition Root's root token. Front-end `cancel()`
//! cancels the library-wide run in flight (or arms a pending cancel for one
//! queued but not yet picked up), never an interleaved targeted command;
//! cancelling the service token cancels both.

use riff_library::app::fidelity_pass::{FidelityCommand, FidelityPass, FidelityReport};
use riff_library::app::traits::{
    DeepFidelityScanner, FidelityAnalyzer, FidelitySourceStamps, RootAvailability,
};
use riff_load_balancer::app::cancel_token::CancelToken;
use riff_load_balancer::app::work_budget::WorkBudget;
use riff_load_balancer::app::work_runner::WorkPause;
use riff_persistence::store::{FidelityStore, LibraryQueryStore};
use riff_persistence::track::TrackId;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::app::MutexExt;
use crate::app::WORKER_POLL;
use crate::app::pass_service::{PassRunCancel, PassServiceLevers};
use crate::app::worker_channel::{
    Received, WorkerChannel, WorkerEndpoint, Workflow, worker_channel,
};

/// The Fidelity Pass front end: submit a command, cancel, observe queued or
/// running state and progress, and poll the settled report.
pub trait FidelityService: Send + Sync {
    /// Queue one command. A duplicate library-wide command while one is
    /// queued or running is dropped; a targeted command waits in the serial
    /// queue.
    fn submit(&self, command: FidelityCommand);

    /// Ask the running library-wide pass to stop at its next boundary.
    /// Cancels only the Fidelity background run's child `CancelToken`; the
    /// `ReplayGain` pass is untouched.
    fn cancel(&self);

    /// Whether a command is currently queued or running.
    fn is_running(&self) -> bool;

    /// Drain the settled outcome of the last finished command, if one has
    /// finished and has not been polled yet.
    fn poll(&self) -> Option<FidelityReport>;

    /// The running pass's `(done, total)` work progress. `(0, 0)` while idle.
    fn poll_progress(&self) -> (usize, usize);
}

/// The Fidelity Pass service's ports: the analyzer, the source-stamp reader,
/// the Library query port, the Fidelity store, and the shared work budget.
pub struct FidelityServicePorts {
    /// Decodes and measures one Track.
    pub analyzer: Box<dyn FidelityAnalyzer + Send + Sync>,
    /// Reads the file stamp stored beside each row.
    pub source_stamps: Box<dyn FidelitySourceStamps + Send + Sync>,
    /// Resolves the Tracks a command names.
    pub queries: Box<dyn LibraryQueryStore + Send>,
    /// Persists Fidelity Passport batches.
    pub fidelity_store: Box<dyn FidelityStore>,
    /// Whether a Track's Library Path is available for analysis right now.
    pub root_availability: Arc<dyn RootAvailability>,
    /// The shared background/interactive permit budget.
    pub work_budget: WorkBudget,
    /// The deep verification scanner, when the build carries the
    /// `deep-fidelity` feature. `None` in a build without it: the deep phase
    /// never runs.
    pub deep_scanner: Option<Box<dyn DeepFidelityScanner + Send + Sync>>,
}

/// The [`FidelityService`] front end over the channels the worker reads.
#[derive(Clone)]
pub struct FidelityPassService {
    channel: WorkerChannel<FidelityCommand, FidelityReport>,
    outstanding: Arc<AtomicUsize>,
    library_wide_active: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
    background_cancel: PassRunCancel,
}

impl FidelityService for FidelityPassService {
    fn submit(&self, command: FidelityCommand) {
        let library_wide = matches!(command, FidelityCommand::LibraryWide { .. });
        if library_wide && self.library_wide_active.swap(true, Ordering::SeqCst) {
            return;
        }
        self.outstanding.fetch_add(1, Ordering::SeqCst);
        if library_wide {
            self.background_cancel.submitted();
        }
        if !self.channel.submit_checked(command) {
            self.outstanding.fetch_sub(1, Ordering::SeqCst);
            if library_wide {
                self.library_wide_active.store(false, Ordering::SeqCst);
            }
        }
    }

    fn cancel(&self) {
        self.background_cancel.cancel();
    }

    fn is_running(&self) -> bool {
        self.outstanding.load(Ordering::SeqCst) > 0
    }

    fn poll(&self) -> Option<FidelityReport> {
        self.channel.poll()
    }

    fn poll_progress(&self) -> (usize, usize) {
        *self.progress.lock_or_recover()
    }
}

impl FidelityPassService {
    /// Wire one service/worker pair over its ports and shared control cells.
    /// The levers carry the stop flag ending the worker thread, the shared
    /// `(done, total)` progress cell the front end polls, and the service's
    /// cancel-token branch.
    pub fn new(
        ports: FidelityServicePorts,
        levers: PassServiceLevers,
    ) -> (Self, FidelityPassWorker) {
        let FidelityServicePorts {
            analyzer,
            source_stamps,
            queries,
            fidelity_store,
            root_availability,
            work_budget,
            deep_scanner,
        } = ports;
        let PassServiceLevers {
            stop,
            progress,
            service_token,
        } = levers;
        // The service token observes the worker's stop lever: a stop raised
        // during a permit wait reads as cancellation through the run's child
        // token, so the wait aborts promptly instead of waiting for the join.
        service_token.observe_stop(Arc::clone(&stop));
        let (channel, endpoint) = worker_channel();
        let outstanding = Arc::new(AtomicUsize::new(0));
        let library_wide_active = Arc::new(AtomicBool::new(false));
        let background_cancel = PassRunCancel::new();
        (
            Self {
                channel,
                outstanding: Arc::clone(&outstanding),
                library_wide_active: Arc::clone(&library_wide_active),
                progress: Arc::clone(&progress),
                background_cancel: background_cancel.clone(),
            },
            FidelityPassWorker {
                endpoint,
                outstanding,
                library_wide_active,
                progress,
                stop,
                service_token,
                budget: work_budget,
                background_cancel,
                pass: {
                    let pass = FidelityPass::new(
                        analyzer,
                        source_stamps,
                        queries,
                        fidelity_store,
                        root_availability,
                    );
                    match deep_scanner {
                        Some(scanner) => pass.with_deep_scanner(Arc::from(scanner)),
                        None => pass,
                    }
                },
            },
        )
    }
}

/// The blocking half: drains commands, running one library-wide pass at a
/// time and yielding it to queued targeted Track commands at work-unit
/// boundaries.
pub struct FidelityPassWorker {
    endpoint: WorkerEndpoint<FidelityCommand, FidelityReport>,
    outstanding: Arc<AtomicUsize>,
    library_wide_active: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
    stop: Arc<AtomicBool>,
    service_token: CancelToken,
    budget: WorkBudget,
    background_cancel: PassRunCancel,
    pass: FidelityPass,
}

impl FidelityPassWorker {
    /// Serve commands until the stop flag is raised or the front end
    /// disconnects. A stop raised while a command runs wins after that
    /// command settles: the next queued command never starts.
    pub fn run(self) {
        let Self {
            endpoint,
            outstanding,
            library_wide_active,
            progress,
            stop,
            service_token,
            budget,
            background_cancel,
            pass,
        } = self;
        let mut core = FidelityWorkerCore {
            endpoint,
            outstanding,
            library_wide_active,
            progress,
            stop: Arc::clone(&stop),
            service_token,
            budget,
            background_cancel,
            pass,
            background_queue: VecDeque::new(),
            interactive_queue: VecDeque::new(),
        };
        loop {
            if core.stop.load(Ordering::Relaxed) {
                break;
            }
            let Some(command) = core.next_command() else {
                break;
            };
            match core.handle(command) {
                Workflow::Emit(report) => core.endpoint.publish(report),
                Workflow::Continue => {}
                Workflow::Stop => break,
            }
        }
        // Commands the stop lever ended are never served: release their
        // `outstanding` slots so `is_running` cannot stick true.
        core.abandon_queued();
    }
}

/// The Fidelity pass state the worker loop drives: one command at a time,
/// the shared bookkeeping it updates, and the background queue drained during
/// a running library-wide pass.
struct FidelityWorkerCore {
    endpoint: WorkerEndpoint<FidelityCommand, FidelityReport>,
    outstanding: Arc<AtomicUsize>,
    library_wide_active: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
    stop: Arc<AtomicBool>,
    service_token: CancelToken,
    budget: WorkBudget,
    background_cancel: PassRunCancel,
    pass: FidelityPass,
    /// Background commands drained during a run, served in arrival order
    /// after it finishes.
    background_queue: VecDeque<FidelityCommand>,
    /// Targeted Track commands drained during a run but not yet served at a
    /// boundary. Persisted so a command drained at the last boundary, or
    /// behind another one, still runs after the library-wide pass finishes
    /// and its `outstanding` slot is released exactly once.
    interactive_queue: VecDeque<TrackId>,
}

impl FidelityWorkerCore {
    /// The next command to serve: leftover targeted Track commands drained
    /// during the last run first (so every accepted targeted command runs
    /// promptly, FIFO), then a background command drained during the last
    /// run (in arrival order), then the channel.
    fn next_command(&mut self) -> Option<FidelityCommand> {
        if let Some(id) = self.interactive_queue.pop_front() {
            return Some(FidelityCommand::Track(id));
        }
        if let Some(command) = self.background_queue.pop_front() {
            return Some(command);
        }
        loop {
            if self.stop.load(Ordering::Relaxed) {
                return None;
            }
            match self.endpoint.receive(WORKER_POLL) {
                Received::Request(command) => return Some(command),
                Received::Idle => {}
                Received::Closed => return None,
            }
        }
    }

    /// Release one command's queue slot and its duplicate guard.
    fn finish_command(&self, library_wide: bool) {
        self.outstanding.fetch_sub(1, Ordering::SeqCst);
        if library_wide {
            self.library_wide_active.store(false, Ordering::SeqCst);
        }
    }

    /// Release `outstanding` (and the duplicate guard) for every queued
    /// command the worker will never serve because the stop lever ended it.
    fn abandon_queued(&mut self) {
        let interactive: Vec<TrackId> = self.interactive_queue.drain(..).collect();
        let background: Vec<FidelityCommand> = self.background_queue.drain(..).collect();
        for _ in interactive {
            self.finish_command(false);
        }
        for command in background {
            self.finish_command(matches!(command, FidelityCommand::LibraryWide { .. }));
        }
    }

    /// Serve one command to completion. A stop raised while the command
    /// waited wins after that command settles: the next queued command never
    /// starts.
    fn handle(&mut self, command: FidelityCommand) -> Workflow<FidelityReport> {
        let library_wide = matches!(command, FidelityCommand::LibraryWide { .. });
        if self.stop.load(Ordering::Relaxed) {
            self.finish_command(library_wide);
            return Workflow::Stop;
        }
        match command {
            FidelityCommand::Track(id) => self.handle_interactive(&id),
            FidelityCommand::LibraryWide { force, deep_verify } => {
                self.handle_background(force, deep_verify)
            }
        }
    }

    /// One targeted Track command on the interactive reserve, with its own
    /// child cancel token of the service token.
    fn handle_interactive(&mut self, id: &TrackId) -> Workflow<FidelityReport> {
        *self.progress.lock_or_recover() = (0, 0);
        let token = self.service_token.child();
        let report = self.pass.run_track_interactive(id, &token, &self.budget);
        self.finish_command(false);
        Workflow::Emit(report)
    }

    /// One library-wide pass: its fresh run token, parallel budgeted
    /// analysis, and the boundary poll that drains queued commands into the
    /// interactive path (one at a work-unit boundary) and the background
    /// queue (runs after this pass finishes, in order).
    #[allow(clippy::too_many_lines)]
    fn handle_background(&mut self, force: bool, deep_verify: bool) -> Workflow<FidelityReport> {
        *self.progress.lock_or_recover() = (0, 0);
        let token = self.background_cancel.begin(&self.service_token);
        let progress_cell = Arc::clone(&self.progress);
        let mut progress = |done: usize, total: usize| {
            *progress_cell.lock_or_recover() = (done, total);
        };
        let endpoint = self.endpoint.clone();
        let service_token = self.service_token.clone();
        let budget = self.budget.clone();
        let outstanding = Arc::clone(&self.outstanding);
        // The queues live on the core so commands drained during this run
        // survive it: `next_command` serves leftover targeted commands
        // before the next background command.
        let interactive_queue = &mut self.interactive_queue;
        let background_queue = &mut self.background_queue;
        let mut boundary = |pass: &FidelityPass, pause: &WorkPause| {
            while let Some(next) = endpoint.try_request() {
                match next {
                    FidelityCommand::Track(id) => interactive_queue.push_back(id),
                    other @ FidelityCommand::LibraryWide { .. } => {
                        background_queue.push_back(other);
                    }
                }
            }
            if let Some(id) = interactive_queue.pop_front() {
                pause.pause();
                // The interleaved command has its own child token of the
                // service token — never the library-wide run's token — and
                // publishes a targeted report (library_wide == false).
                let token = service_token.child();
                let report = pass.run_track_interactive(&id, &token, &budget);
                endpoint.publish(report);
                outstanding.fetch_sub(1, Ordering::SeqCst);
                pause.resume();
            }
        };
        let report = self.pass.run_with_boundary(
            &FidelityCommand::LibraryWide { force, deep_verify },
            &token,
            &self.budget,
            &mut progress,
            &mut boundary,
        );
        self.background_cancel.end();
        self.finish_command(true);
        Workflow::Emit(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::fidelity_inspect_service::{
        FidelityInspectHandle, FidelityInspectResult, FidelityInspectService,
    };
    use crate::app::pass_service::{PassService, PassServiceLevers, PassServicePorts, Passes};
    use crate::app::state::LibrarySession;
    use crossbeam_channel::{Receiver, Sender, unbounded};
    use riff_library::app::errors::LibraryError;
    use riff_library::app::replaygain_pass::PassCommand;
    use riff_library::app::traits::{LoudnessAnalyzer, SourceStamp, TrackAnalysis, TrackLoudness};
    use riff_library::infra::ports::{FidelityInspector, Spectrogram, TrackInspection};
    use riff_load_balancer::app::work_budget::LoadProfile;
    use riff_load_balancer::domain::load::LoadSample;
    use riff_persistence::fidelity::{AudioCodec, FidelityFacts, FidelityStatus, IntegrityOutcome};
    use riff_persistence::test_support::{
        StubFidelityStore, StubLibraryMutationStore, StubLibraryQueryStore,
    };
    use riff_persistence::track::{Track, TrackId, TrackMetadata};
    use std::collections::HashSet;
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
            cutoff_hz: Some(22_050.0),
            cutoff_stability_share: Some(0.95),
            cutoff_spread_khz: Some(0.4),
            spectral_hole_density: Some(0.0),
            resample_fingerprint: None,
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

    /// A gated analyzer: announces each entered call and blocks the paths in
    /// the gate set until the test releases a token, so ordering, running
    /// state, and interactive interleaving are sampled deterministically at
    /// a work unit.
    struct GatedAnalyzer {
        calls: Arc<Mutex<Vec<String>>>,
        /// Paths that block their next entry once and then run freely, so a
        /// later run over the same Track cannot wedge behind a spent gate.
        gated: Mutex<HashSet<String>>,
        entered_tx: Sender<String>,
        release_rx: Receiver<()>,
    }

    type GatedParts = (
        GatedAnalyzer,
        Arc<Mutex<Vec<String>>>,
        Receiver<String>,
        Sender<()>,
    );

    fn gated_analyzer(gated: &[&str]) -> GatedParts {
        let (entered_tx, entered_rx) = unbounded();
        let (release_tx, release_rx) = unbounded();
        let calls = Arc::new(Mutex::new(Vec::new()));
        (
            GatedAnalyzer {
                calls: Arc::clone(&calls),
                gated: Mutex::new(gated.iter().map(|path| (*path).to_string()).collect()),
                entered_tx,
                release_rx,
            },
            calls,
            entered_rx,
            release_tx,
        )
    }

    impl FidelityAnalyzer for GatedAnalyzer {
        fn analyze_track(&self, path: &Path) -> Result<TrackAnalysis, LibraryError> {
            let path = path.to_string_lossy().into_owned();
            self.calls.lock().unwrap().push(path.clone());
            let _ = self.entered_tx.send(path.clone());
            if self.gated.lock().unwrap().remove(&path) {
                let _ = self.release_rx.recv();
            }
            Ok(ready_analysis())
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

    /// A deterministic single-core budget: one worker and one background
    /// permit, so a library-wide pass behaves serially for exact-count tests.
    fn serial_budget() -> WorkBudget {
        WorkBudget::with_cores(LoadProfile::Light, 1)
    }

    /// A budget whose background pool has zero permits (the Light profile
    /// under maximum pressure): background work waits for a permit, while
    /// the interactive reserve stays untouched.
    fn zero_permit_budget() -> WorkBudget {
        let budget = WorkBudget::with_cores(LoadProfile::Light, 4);
        budget.set_sample(LoadSample::new(1.0, 1.0, 1.0));
        budget
    }

    struct Harness {
        service: Arc<FidelityPassService>,
        store: StubFidelityStore,
        stop: Arc<AtomicBool>,
        service_token: CancelToken,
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
        analyzer: Box<dyn FidelityAnalyzer + Send + Sync>,
        queries: StubLibraryQueryStore,
        budget: WorkBudget,
    ) -> Harness {
        let stop = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0, 0)));
        let service_token = CancelToken::new();
        let store = StubFidelityStore::default();
        let (service, worker) = FidelityPassService::new(
            FidelityServicePorts {
                analyzer,
                source_stamps: Box::new(FixedStamps),
                queries: Box::new(queries),
                fidelity_store: Box::new(store.clone()),
                root_availability: Arc::new(riff_library::test_support::AlwaysAvailable),
                work_budget: budget,

                deep_scanner: None,
            },
            PassServiceLevers::new(
                Arc::clone(&stop),
                Arc::clone(&progress),
                service_token.clone(),
            ),
        );
        let handle = thread::spawn(move || worker.run());
        Harness {
            service: Arc::new(service),
            store,
            stop,
            service_token,
            handle: Some(handle),
        }
    }

    fn wire(analyzer: Box<dyn FidelityAnalyzer + Send + Sync>, tracks: &[&str]) -> Harness {
        wire_with(analyzer, library_of(tracks), serial_budget())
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

    fn wait_progress(service: &FidelityPassService, expected: (usize, usize)) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let observed = service.poll_progress();
            if observed == expected {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "progress never reached {expected:?}; last saw {observed:?}"
            );
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_inspection(service: &FidelityInspectHandle) -> FidelityInspectResult {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(result) = service.poll() {
                return result;
            }
            assert!(Instant::now() < deadline, "the inspection never settled");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn submit_wide(service: &FidelityPassService, force: bool) {
        service.submit(FidelityCommand::LibraryWide {
            force,
            deep_verify: false,
        });
    }

    fn expect_entered(entered: &Receiver<String>, expected: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match entered.recv_timeout(Duration::from_millis(50)) {
                Ok(path) if path == expected => return,
                Ok(_) => {}
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                    assert!(
                        Instant::now() < deadline,
                        "expected {expected} to enter the analyzer"
                    );
                }
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                    panic!("the analyzer dropped its entered channel");
                }
            }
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
        assert!(!report.library_wide, "a targeted command reports targeted");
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
        let (analyzer, _calls, entered_rx, release_tx) = gated_analyzer(&["music/a.flac"]);
        let harness = wire(Box::new(analyzer), &["music/a.flac"]);

        submit(&harness, "music/a.flac");
        expect_entered(&entered_rx, "music/a.flac");
        assert!(harness.service.is_running(), "running while analyzing");
        assert!(harness.service.poll().is_none(), "no report yet");

        release_tx.send(()).expect("release analysis");
        let report = wait_report(&harness.service);
        assert_eq!(report.analyzed, 1);
        assert!(!harness.service.is_running());
    }

    #[test]
    fn commands_run_one_at_a_time_in_submission_order() {
        let (analyzer, calls, entered_rx, release_tx) =
            gated_analyzer(&["music/a.flac", "music/b.flac"]);
        let harness = wire(Box::new(analyzer), &["music/a.flac", "music/b.flac"]);

        submit(&harness, "music/a.flac");
        submit(&harness, "music/b.flac");
        expect_entered(&entered_rx, "music/a.flac");
        assert!(
            entered_rx.try_recv().is_err(),
            "the second command must not start while the first runs"
        );
        assert_eq!(calls.lock().unwrap().as_slice(), ["music/a.flac"]);

        release_tx.send(()).expect("release first analysis");
        expect_entered(&entered_rx, "music/b.flac");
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
        let (analyzer, calls, entered_rx, release_tx) =
            gated_analyzer(&["music/a.flac", "music/b.flac"]);
        let mut harness = wire(Box::new(analyzer), &["music/a.flac", "music/b.flac"]);

        submit(&harness, "music/a.flac");
        expect_entered(&entered_rx, "music/a.flac");
        submit(&harness, "music/b.flac");
        harness.stop.store(true, Ordering::Relaxed);
        release_tx.send(()).expect("release first analysis");

        let handle = harness.handle.take().expect("worker handle");
        let (done_tx, done_rx) = unbounded();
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
        let (analyzer, _calls, entered_rx, release_tx) = gated_analyzer(&["music/a.flac"]);
        let harness = wire(Box::new(analyzer), &["music/a.flac"]);
        let session = Mutex::new(LibrarySession::default());

        submit(&harness, "music/a.flac");
        expect_entered(&entered_rx, "music/a.flac");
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
        let (analyzer, _calls, entered_rx, release_tx) =
            gated_analyzer(&["music/a.flac", "music/b.flac", "music/c.flac"]);
        let harness = wire_with(
            Box::new(analyzer),
            library_wide_of(&["music/a.flac", "music/b.flac", "music/c.flac"]),
            serial_budget(),
        );

        submit_wide(&harness.service, false);
        assert!(
            harness.service.is_running(),
            "running is true from submission while queued or running"
        );
        expect_entered(&entered_rx, "music/a.flac");
        wait_progress(&harness.service, (0, 3));

        release_tx.send(()).expect("release first analysis");
        expect_entered(&entered_rx, "music/b.flac");
        wait_progress(&harness.service, (1, 3));
        release_tx.send(()).expect("release second analysis");
        expect_entered(&entered_rx, "music/c.flac");
        wait_progress(&harness.service, (2, 3));
        release_tx.send(()).expect("release third analysis");

        let report = wait_report(&harness.service);
        assert_eq!(report.analyzed, 3);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.failed, 0);
        assert!(!report.cancelled);
        assert_eq!(harness.service.poll_progress(), (3, 3));
        assert!(report.library_wide, "the settled report is library-wide");
        assert!(!harness.service.is_running(), "idle after settling");
    }

    #[test]
    fn cancelling_a_running_library_pass_stops_at_the_next_boundary() {
        let (analyzer, calls, entered_rx, release_tx) = gated_analyzer(&["music/t00.flac"]);
        let ids: Vec<String> = (0..25).map(|i| format!("music/t{i:02}.flac")).collect();
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let harness = wire_with(
            Box::new(analyzer),
            library_wide_of(&id_refs),
            serial_budget(),
        );

        submit_wide(&harness.service, false);
        expect_entered(&entered_rx, "music/t00.flac");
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
        let (analyzer, calls, entered_rx, release_tx) = gated_analyzer(&["music/a.flac"]);
        let harness = wire_with(
            Box::new(analyzer),
            library_wide_of(&["music/a.flac"]),
            serial_budget(),
        );

        submit_wide(&harness.service, false);
        expect_entered(&entered_rx, "music/a.flac");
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

        // With the first pass settled the duplicate guard is cleared, so a
        // later library-wide submission runs fresh.
        submit_wide(&harness.service, true);
        let next = wait_report(&harness.service);
        assert!(next.library_wide);
        assert!(!next.cancelled);
        assert_eq!(next.analyzed, 1, "the later library pass ran");
        assert_eq!(calls.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_stale_cancel_does_not_eat_a_library_pass_submitted_after_a_targeted_command() {
        let (analyzer, calls, entered_rx, release_tx) = gated_analyzer(&["music/a.flac"]);
        let queries = library_of(&["music/a.flac", "music/b.flac"]);
        let all = vec![
            TrackId("music/a.flac".to_string()),
            TrackId("music/b.flac".to_string()),
        ];
        let harness = wire_with(
            Box::new(analyzer),
            queries.with_all_track_ids(move || all.clone()),
            serial_budget(),
        );

        submit(&harness, "music/a.flac");
        expect_entered(&entered_rx, "music/a.flac");
        // Cancel while a targeted command is in flight, then submit the
        // library-wide command: the targeted command keeps its own token,
        // and the accepted pass must not start cancelled.
        harness.service.cancel();
        submit_wide(&harness.service, false);
        release_tx.send(()).expect("release targeted analysis");

        let targeted = wait_report(&harness.service);
        assert_eq!(targeted.analyzed, 1);
        assert!(!targeted.library_wide, "the first report is targeted");
        assert!(!targeted.cancelled);
        expect_entered(&entered_rx, "music/b.flac");
        release_tx.send(()).expect("release library analysis");

        let wide = wait_report(&harness.service);
        assert!(wide.library_wide);
        assert!(
            !wide.cancelled,
            "a stale cancel must not abort the accepted library pass"
        );
        assert_eq!(wide.analyzed, 1, "the library pass analyzed real work");
        assert_eq!(wide.skipped, 1);
        assert_eq!(wide.failed, 0);
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            ["music/a.flac", "music/b.flac"]
        );
    }

    #[test]
    fn two_library_wide_fidelity_passes_never_decode_concurrently_on_one_permit() {
        let budget = serial_budget();
        let (holder_analyzer, _holder_calls, entered_rx, release_tx) =
            gated_analyzer(&["music/a.flac"]);
        let holder = wire_with(
            Box::new(holder_analyzer),
            library_wide_of(&["music/a.flac"]),
            budget.clone(),
        );
        let (second_analyzer, second_calls) = ImmediateAnalyzer::new();
        let second = wire_with(
            Box::new(second_analyzer),
            library_wide_of(&["music/b.flac"]),
            budget,
        );

        submit_wide(&holder.service, false);
        expect_entered(&entered_rx, "music/a.flac");
        submit_wide(&second.service, false);
        wait_running(&second.service);
        thread::sleep(Duration::from_millis(50));
        assert!(
            second_calls.lock().unwrap().is_empty(),
            "the second library-wide pass waits for the shared background permit"
        );

        release_tx.send(()).expect("release holder");
        assert_eq!(wait_report(&holder.service).analyzed, 1);
        assert_eq!(wait_report(&second.service).analyzed, 1);
        assert_eq!(second_calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_library_wide_pass_cancelled_while_waiting_returns_promptly() {
        let budget = serial_budget();
        let (holder_analyzer, _holder_calls, entered_rx, release_tx) =
            gated_analyzer(&["music/a.flac"]);
        let holder = wire_with(
            Box::new(holder_analyzer),
            library_wide_of(&["music/a.flac"]),
            budget.clone(),
        );
        let (waiting_analyzer, waiting_calls) = ImmediateAnalyzer::new();
        let waiting = wire_with(
            Box::new(waiting_analyzer),
            library_wide_of(&["music/b.flac"]),
            budget,
        );

        submit_wide(&holder.service, false);
        expect_entered(&entered_rx, "music/a.flac");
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
            "the cancelled pass returned while the permit stayed held"
        );
        assert!(waiting_calls.lock().unwrap().is_empty());

        release_tx.send(()).expect("release holder");
        assert_eq!(wait_report(&holder.service).analyzed, 1);
    }

    #[test]
    fn a_targeted_command_proceeds_while_background_permits_are_held() {
        let budget = serial_budget();
        let (holder_analyzer, _holder_calls, entered_rx, release_tx) =
            gated_analyzer(&["music/a.flac"]);
        let holder = wire_with(
            Box::new(holder_analyzer),
            library_wide_of(&["music/a.flac"]),
            budget.clone(),
        );
        let (targeted_analyzer, targeted_calls) = ImmediateAnalyzer::new();
        let targeted = wire_with(
            Box::new(targeted_analyzer),
            library_of(&["music/b.flac"]),
            budget,
        );

        submit_wide(&holder.service, false);
        expect_entered(&entered_rx, "music/a.flac");
        submit(&targeted, "music/b.flac");
        let report = wait_report_within(&targeted.service, Duration::from_secs(1));
        assert_eq!(report.analyzed, 1);
        assert!(!report.library_wide);
        assert_eq!(targeted_calls.lock().unwrap().len(), 1);

        release_tx.send(()).expect("release holder");
        assert_eq!(wait_report(&holder.service).analyzed, 1);
    }

    /// The targeted Fidelity Track command submitted while a library-wide
    /// pass runs starts before that pass completes, at the next work-unit
    /// boundary; the background report and progress cell stay intact.
    #[test]
    fn a_targeted_track_command_yields_a_running_library_pass_at_the_next_boundary() {
        let (analyzer, _calls, entered_rx, release_tx) = gated_analyzer(&["music/t00.flac"]);
        let harness = wire_with(
            Box::new(analyzer),
            library_wide_of(&["music/t00.flac", "music/t01.flac", "music/t02.flac"]),
            serial_budget(),
        );
        submit_wide(&harness.service, false);
        expect_entered(&entered_rx, "music/t00.flac");

        submit(&harness, "music/t02.flac");
        let targeted = wait_report_within(&harness.service, Duration::from_secs(1));
        assert!(
            !targeted.library_wide,
            "the targeted report settled before the library-wide pass finished"
        );
        assert_eq!(targeted.analyzed, 1);
        assert!(!targeted.cancelled);
        assert!(
            harness.service.is_running(),
            "the library-wide pass is still running while its work unit is held"
        );
        assert_eq!(
            harness.service.poll_progress(),
            (0, 3),
            "the interleaved targeted command did not overwrite the background progress cell"
        );

        release_tx.send(()).expect("release background analysis");
        let wide = wait_report_within(&harness.service, Duration::from_secs(5));
        assert!(wide.library_wide);
        assert_eq!(
            wide.analyzed, 3,
            "the background pass analyzed every target"
        );
        assert_eq!(wide.skipped, 0);
        assert_eq!(wide.failed, 0);
        assert!(!wide.cancelled);
        assert_eq!(harness.service.poll_progress(), (3, 3));
    }

    /// Interleaving a targeted command leaves the library-wide report
    /// identical to an uninterrupted control run.
    #[test]
    fn an_interleaved_targeted_command_keeps_the_background_report_counts() {
        let (control_analyzer, _control_calls) = ImmediateAnalyzer::new();
        let control_harness = wire_with(
            Box::new(control_analyzer),
            library_wide_of(&["music/t00.flac", "music/t01.flac", "music/t02.flac"]),
            serial_budget(),
        );
        submit_wide(&control_harness.service, false);
        let control = wait_report(&control_harness.service);

        let (analyzer, _calls, entered_rx, release_tx) = gated_analyzer(&["music/t00.flac"]);
        let harness = wire_with(
            Box::new(analyzer),
            library_wide_of(&["music/t00.flac", "music/t01.flac", "music/t02.flac"]),
            serial_budget(),
        );
        submit_wide(&harness.service, false);
        expect_entered(&entered_rx, "music/t00.flac");
        submit(&harness, "music/t02.flac");
        let targeted = wait_report_within(&harness.service, Duration::from_secs(1));
        assert!(!targeted.library_wide);
        assert_eq!(targeted.analyzed, 1);

        release_tx.send(()).expect("release background analysis");
        let wide = wait_report(&harness.service);
        assert_eq!(
            wide, control,
            "the background report matches the uninterrupted control run"
        );
    }

    /// With zero background permits the library-wide pass waits, while a
    /// targeted command completes on the interactive reserve; restoring the
    /// permits resumes the background pass.
    #[test]
    fn a_targeted_command_uses_the_interactive_reserve_while_background_wait_for_permits() {
        let budget = zero_permit_budget();
        assert_eq!(budget.background_limit(), 0, "no background permits");
        let (analyzer, calls) = ImmediateAnalyzer::new();
        let harness = wire_with(
            Box::new(analyzer),
            library_wide_of(&["music/t00.flac", "music/t01.flac", "music/t02.flac"]),
            budget.clone(),
        );
        submit_wide(&harness.service, false);
        wait_running(&harness.service);
        wait_progress(&harness.service, (0, 3));
        thread::sleep(Duration::from_millis(50));
        assert!(
            calls.lock().unwrap().is_empty(),
            "the library-wide pass waits for a background permit"
        );

        submit(&harness, "music/t02.flac");
        let targeted = wait_report_within(&harness.service, Duration::from_secs(1));
        assert!(!targeted.library_wide);
        assert_eq!(
            targeted.analyzed, 1,
            "the targeted command took the interactive reserve"
        );
        assert!(
            calls
                .lock()
                .unwrap()
                .contains(&"music/t02.flac".to_string()),
            "the targeted analyzer ran while background permits were zero"
        );
        assert!(
            !calls
                .lock()
                .unwrap()
                .contains(&"music/t00.flac".to_string()),
            "the background pass stays paused at zero permits"
        );
        assert_eq!(harness.service.poll_progress(), (0, 3));

        // Restoring the permits resumes background dispatch.
        budget.set_sample(LoadSample::ZERO);
        let wide = wait_report(&harness.service);
        assert!(wide.library_wide);
        assert_eq!(wide.analyzed, 3);
    }

    #[test]
    fn pressure_clamped_library_wide_pass_waits_and_cancels_promptly() {
        let budget = zero_permit_budget();
        assert_eq!(budget.background_limit(), 0, "no background permits");
        let (analyzer, calls) = ImmediateAnalyzer::new();
        let harness = wire_with(
            Box::new(analyzer),
            library_wide_of(&["music/t00.flac", "music/t01.flac", "music/t02.flac"]),
            budget,
        );
        submit_wide(&harness.service, false);
        wait_running(&harness.service);
        wait_progress(&harness.service, (0, 3));
        thread::sleep(Duration::from_millis(50));
        assert!(
            calls.lock().unwrap().is_empty(),
            "zero effective background permits hold the pass at its start"
        );

        let cancelled_at = Instant::now();
        harness.service.cancel();
        let report = wait_report_within(&harness.service, Duration::from_secs(1));
        assert!(report.cancelled);
        assert_eq!(report.analyzed, 0);
        assert_eq!(report.failed, 0);
        assert_eq!(report.skipped, 0);
        assert!(calls.lock().unwrap().is_empty());
        assert!(
            cancelled_at.elapsed() < Duration::from_secs(1),
            "a pressure-blocked pass returns promptly when cancelled"
        );
        assert!(harness.store.row("music/t00.flac").is_none());
    }

    #[test]
    fn pressure_clamped_library_wide_pass_starts_when_pressure_drops() {
        let budget = zero_permit_budget();
        let (analyzer, calls) = ImmediateAnalyzer::new();
        let harness = wire_with(
            Box::new(analyzer),
            library_wide_of(&["music/t00.flac", "music/t01.flac"]),
            budget.clone(),
        );
        submit_wide(&harness.service, false);
        wait_progress(&harness.service, (0, 2));
        thread::sleep(Duration::from_millis(50));
        assert!(
            calls.lock().unwrap().is_empty(),
            "the pass waits for a clamped background permit"
        );

        budget.set_sample(LoadSample::ZERO);
        let report = wait_report_within(&harness.service, Duration::from_secs(5));
        assert!(report.library_wide);
        assert!(!report.cancelled);
        assert_eq!(report.analyzed, 2);
        assert_eq!(calls.lock().unwrap().len(), 2);
        assert!(harness.store.row("music/t00.flac").is_some());
        assert!(harness.store.row("music/t01.flac").is_some());
    }

    struct GatedInspector {
        calls: Arc<Mutex<Vec<String>>>,
        entered_tx: Sender<String>,
        release_rx: Receiver<()>,
    }

    impl FidelityInspector for GatedInspector {
        fn inspect_track(&self, id: &TrackId) -> Result<TrackInspection, LibraryError> {
            self.calls.lock().unwrap().push(id.0.clone());
            let _ = self.entered_tx.send(id.0.clone());
            let _ = self.release_rx.recv();
            Ok(TrackInspection {
                track_id: id.clone(),
                spectrogram: Spectrogram {
                    width: 1,
                    height: 1,
                    values: vec![0],
                    max_frequency_hz: 22_050,
                    duration_secs: 1.0,
                },
                loudness_histogram: vec![0; 120],
            })
        }
    }

    #[test]
    fn the_pane_inspector_completes_while_a_library_wide_pass_saturates_the_background_pool() {
        let budget = WorkBudget::with_cores(LoadProfile::Full, 1);
        assert_eq!(budget.background_limit(), 1);
        let (pass_analyzer, _pass_calls, entered_rx, release_tx) =
            gated_analyzer(&["music/a.flac"]);
        let pass_harness = wire_with(
            Box::new(pass_analyzer),
            library_wide_of(&["music/a.flac", "music/b.flac"]),
            budget.clone(),
        );
        submit_wide(&pass_harness.service, false);
        expect_entered(&entered_rx, "music/a.flac");
        assert!(
            pass_harness.service.is_running(),
            "the library-wide pass holds the only background permit"
        );

        let (inspect_entered_tx, inspect_entered_rx) = unbounded();
        let (inspect_release_tx, inspect_release_rx) = unbounded();
        let inspect_calls = Arc::new(Mutex::new(Vec::new()));
        let inspect_stop = Arc::new(AtomicBool::new(false));
        let (inspect, inspect_worker) = FidelityInspectHandle::new(
            Arc::new(GatedInspector {
                calls: Arc::clone(&inspect_calls),
                entered_tx: inspect_entered_tx,
                release_rx: inspect_release_rx,
            }),
            Arc::clone(&inspect_stop),
            budget.clone(),
            CancelToken::new(),
        );
        let inspect_thread = thread::spawn(move || inspect_worker.run());

        inspect.inspect(TrackId("music/inspect-one.flac".to_string()));
        expect_entered(&inspect_entered_rx, "music/inspect-one.flac");
        // Latest request wins: two submissions while one is in flight leave
        // only the newest pending.
        inspect.inspect(TrackId("music/inspect-two.flac".to_string()));
        inspect.inspect(TrackId("music/inspect-three.flac".to_string()));
        inspect_release_tx
            .send(())
            .expect("release first inspection");
        expect_entered(&inspect_entered_rx, "music/inspect-three.flac");
        assert!(
            inspect_entered_rx.try_recv().is_err(),
            "the superseded pending request is dropped"
        );
        inspect_release_tx
            .send(())
            .expect("release second inspection");

        let first = wait_inspection(&inspect);
        assert_eq!(
            first.track_id,
            TrackId("music/inspect-one.flac".to_string())
        );
        assert!(first.result.is_ok());
        let second = wait_inspection(&inspect);
        assert_eq!(
            second.track_id,
            TrackId("music/inspect-three.flac".to_string())
        );
        assert!(second.result.is_ok());
        assert_eq!(
            *inspect_calls.lock().unwrap(),
            ["music/inspect-one.flac", "music/inspect-three.flac"],
            "inspections take the interactive reserve with latest-wins while background permits are saturated"
        );
        assert!(
            pass_harness.service.is_running(),
            "the library-wide pass is still blocked on its background Track"
        );
        assert_eq!(
            pass_harness.service.poll_progress(),
            (0, 2),
            "the inspector never touched the pass progress"
        );

        inspect_stop.store(true, Ordering::Relaxed);
        inspect_thread.join().expect("inspector worker joins");
        assert!(inspect.poll().is_none());

        release_tx.send(()).expect("release background analysis");
        let wide = wait_report(&pass_harness.service);
        assert!(wide.library_wide);
        assert_eq!(wide.analyzed, 2);
        assert!(!wide.cancelled);
    }

    /// Cancelling the library-wide pass leaves an already-started
    /// interleaved targeted command running to completion on its own token;
    /// the library-wide report is cancelled and keeps what it committed.
    #[test]
    fn cancelling_a_library_pass_leaves_an_interleaved_targeted_command_running() {
        let (analyzer, _calls, entered_rx, release_tx) =
            gated_analyzer(&["music/t00.flac", "music/t02.flac"]);
        let harness = wire_with(
            Box::new(analyzer),
            library_wide_of(&["music/t00.flac", "music/t01.flac", "music/t02.flac"]),
            serial_budget(),
        );
        submit_wide(&harness.service, false);
        expect_entered(&entered_rx, "music/t00.flac");
        submit(&harness, "music/t02.flac");
        expect_entered(&entered_rx, "music/t02.flac");

        harness.service.cancel();
        release_tx.send(()).expect("release t00");
        release_tx.send(()).expect("release t02");

        let targeted = wait_report_within(&harness.service, Duration::from_secs(2));
        assert!(
            !targeted.library_wide,
            "the targeted report arrives first, before the cancelled pass settles"
        );
        assert!(
            !targeted.cancelled,
            "the interleaved targeted command has its own cancel token"
        );
        assert_eq!(targeted.analyzed, 1);
        let wide = wait_report(&harness.service);
        assert!(wide.library_wide);
        assert!(
            wide.cancelled,
            "the library-wide pass reports its interruption"
        );
        assert_eq!(
            wide.analyzed, 1,
            "the in-flight background Track settled and committed"
        );
        assert!(harness.store.row("music/t00.flac").is_some());
        assert!(harness.store.row("music/t01.flac").is_none());
    }

    /// The service cancel token reaches both the library-wide run and any
    /// targeted command, and a command submitted after it does no work.
    #[test]
    fn the_service_token_cancels_both_background_and_targeted_commands() {
        let (analyzer, calls, entered_rx, release_tx) =
            gated_analyzer(&["music/t00.flac", "music/t02.flac"]);
        let harness = wire_with(
            Box::new(analyzer),
            library_wide_of(&["music/t00.flac", "music/t01.flac", "music/t02.flac"]),
            serial_budget(),
        );
        submit_wide(&harness.service, false);
        expect_entered(&entered_rx, "music/t00.flac");
        submit(&harness, "music/t02.flac");
        expect_entered(&entered_rx, "music/t02.flac");

        harness.service_token.cancel();
        release_tx.send(()).expect("release t00");
        release_tx.send(()).expect("release t02");

        let targeted = wait_report_within(&harness.service, Duration::from_secs(2));
        assert!(!targeted.library_wide);
        assert!(
            targeted.cancelled,
            "the service token reaches the targeted command's token"
        );
        assert_eq!(
            targeted.analyzed, 1,
            "the in-flight analyzer finished and its row landed"
        );
        let wide = wait_report(&harness.service);
        assert!(wide.library_wide);
        assert!(wide.cancelled);
        assert_eq!(wide.analyzed, 1);

        submit(&harness, "music/t01.flac");
        let after = wait_report_within(&harness.service, Duration::from_secs(1));
        assert!(!after.library_wide);
        assert!(
            after.cancelled,
            "a command after service cancel is cancelled"
        );
        assert_eq!(after.analyzed, 0, "it cannot start fresh work");
        assert!(
            !calls
                .lock()
                .unwrap()
                .contains(&"music/t01.flac".to_string()),
            "the analyzer never started after the token was cancelled"
        );
    }

    /// A targeted command waiting for the interactive reserve aborts
    /// promptly when the service token is cancelled.
    #[test]
    fn a_targeted_command_waiting_for_the_interactive_reserve_aborts_on_cancel() {
        let budget = serial_budget();
        let _hold_one = budget
            .acquire_interactive(&CancelToken::new())
            .expect("first interactive permit");
        let _hold_two = budget
            .acquire_interactive(&CancelToken::new())
            .expect("second interactive permit");
        let (analyzer, calls) = ImmediateAnalyzer::new();
        let harness = wire_with(Box::new(analyzer), library_of(&["music/a.flac"]), budget);
        submit(&harness, "music/a.flac");
        wait_running(&harness.service);
        thread::sleep(Duration::from_millis(50));

        let cancelled_at = Instant::now();
        harness.service_token.cancel();
        let report = wait_report_within(&harness.service, Duration::from_secs(1));
        assert!(
            report.cancelled,
            "a targeted command cancelled while waiting for the reserve reports cancelled"
        );
        assert_eq!(report.analyzed, 0);
        assert!(
            calls.lock().unwrap().is_empty(),
            "the analyzer never started while the reserve was held"
        );
        assert!(cancelled_at.elapsed() < Duration::from_secs(1));
    }

    /// A cancel raised while a library-wide command is queued (no run active
    /// yet) stops it before it starts any work, and the next submitted run is
    /// fresh.
    #[test]
    fn a_cancel_while_a_background_command_is_queued_stops_it_and_does_not_poison_the_next_run() {
        let (analyzer, calls, entered_rx, release_tx) = gated_analyzer(&["music/a.flac"]);
        let queries = library_of(&["music/a.flac", "music/b.flac"]);
        let all = vec![
            TrackId("music/a.flac".to_string()),
            TrackId("music/b.flac".to_string()),
        ];
        let harness = wire_with(
            Box::new(analyzer),
            queries.with_all_track_ids(move || all.clone()),
            serial_budget(),
        );
        // Hold the worker inside an idle targeted command so the library-wide
        // command queues behind it with no active background run.
        submit(&harness, "music/a.flac");
        expect_entered(&entered_rx, "music/a.flac");
        submit_wide(&harness.service, true);

        harness.service.cancel();
        release_tx.send(()).expect("release the targeted command");

        let targeted = wait_report_within(&harness.service, Duration::from_secs(2));
        assert!(!targeted.library_wide);
        assert!(
            !targeted.cancelled,
            "the cancel targeted the queued library pass, not the targeted command"
        );
        assert_eq!(targeted.analyzed, 1);
        let queued = wait_report(&harness.service);
        assert!(queued.library_wide);
        assert!(
            queued.cancelled,
            "the queued pass started already cancelled"
        );
        assert_eq!(queued.analyzed, 0, "it performed no work");
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            ["music/a.flac"],
            "no work ran for the cancelled library pass"
        );

        submit_wide(&harness.service, true);
        let fresh = wait_report(&harness.service);
        assert!(fresh.library_wide);
        assert!(
            !fresh.cancelled,
            "a past cancel does not poison a later run"
        );
        assert_eq!(fresh.analyzed, 2);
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

    #[test]
    fn fidelity_cancel_does_not_touch_the_replaygain_pass() {
        let fidelity = wire(Box::new(ImmediateAnalyzer::new().0), &[]);
        let (entered_tx, entered_rx) = unbounded();
        let (release_tx, release_rx) = unbounded();
        let pass_stop = Arc::new(AtomicBool::new(false));
        let pass_progress = Arc::new(Mutex::new((0, 0)));
        let (passes, pass_worker) = PassService::new(
            PassServicePorts {
                analyzer: Box::new(GatedLoudness {
                    entered: entered_tx,
                    release: release_rx,
                }),
                queries: Box::new(library_wide_of(&["music/rg.flac"])),
                mutations: Box::new(StubLibraryMutationStore::default()),
                root_availability: Arc::new(riff_library::test_support::AlwaysAvailable),
                work_budget: serial_budget(),
            },
            PassServiceLevers::new(Arc::clone(&pass_stop), pass_progress, CancelToken::new()),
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
}
