//! The `ReplayGain` Pass service: the library app layer's Pass use case behind
//! a backend app-layer service seam (ADR 0006), on its own worker thread with
//! its own stop flag — spawned and joined by the Composition Root.
//!
//! The front end ([`Passes`]) is the shape every sibling service shares:
//! `submit` a command, poll the outcome, poll the progress. The worker is a
//! parallel coordinator over the shared [`WorkBudget`]: one background
//! command (an Album or the library-wide pass) runs at a time through
//! [`ReplayGainPass::run_with_boundary`], while queued targeted Track commands
//! — the interactive class — are drained at every work-unit boundary and run
//! on the interactive reserve with their own cancel tokens. Background
//! commands submitted during a run queue in order and start after it.
//!
//! Cancellation is a token tree: the worker's run tokens are children of the
//! service token, which is a child of the Composition Root's root token.
//! Front-end `cancel()` cancels the background run in flight (or arms a
//! pending cancel for a background command that is queued but not yet
//! picked up), never an interleaved targeted command; cancelling the service
//! token cancels both.

use riff_library::app::cancel_token::CancelToken;
use riff_library::app::replaygain_pass::{PassCommand, PassReport, ReplayGainPass};
use riff_library::app::traits::{LoudnessAnalyzer, RootAvailability};
use riff_library::app::work_budget::WorkBudget;
use riff_library::app::work_runner::WorkPause;
use riff_persistence::store::{LibraryMutationStore, LibraryQueryStore};
use riff_persistence::track::TrackId;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::app::MutexExt;
use crate::app::WORKER_POLL;
use crate::app::worker_channel::{
    Received, WorkerChannel, WorkerEndpoint, Workflow, worker_channel,
};

/// The shared control cells of one library-wide decode worker: the stop lever
/// that ends the thread, the cancel flag that aborts the pass in flight, and
/// the progress cell the worker's pass writes and the front end polls.
/// Shared by the `ReplayGain` Pass, the Fingerprint Pass, and the Fidelity
/// Pass.
#[derive(Clone)]
pub struct PassWorkerLevers {
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) progress: Arc<Mutex<(usize, usize)>>,
}

impl PassWorkerLevers {
    /// Bundle a worker's `stop`, `cancel`, and `progress` cells.
    #[must_use]
    pub fn new(
        stop: Arc<AtomicBool>,
        cancel: Arc<AtomicBool>,
        progress: Arc<Mutex<(usize, usize)>>,
    ) -> Self {
        Self {
            stop,
            cancel,
            progress,
        }
    }
}

/// The control levers of a budget-coordinated pass service: the stop lever
/// ending the worker thread, the `(done, total)` progress cell the worker
/// writes and the front end polls, and the service's branch of the root
/// [`CancelToken`] tree. The Fingerprint Pass keeps the older
/// [`PassWorkerLevers`] until it moves onto the budget.
#[derive(Clone)]
pub struct PassServiceLevers {
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) progress: Arc<Mutex<(usize, usize)>>,
    pub(crate) service_token: CancelToken,
}

impl PassServiceLevers {
    /// Bundle a budget-coordinated worker's `stop`, `progress`, and service
    /// token cells.
    #[must_use]
    pub fn new(
        stop: Arc<AtomicBool>,
        progress: Arc<Mutex<(usize, usize)>>,
        service_token: CancelToken,
    ) -> Self {
        Self {
            stop,
            progress,
            service_token,
        }
    }
}

/// The background-run cancel state shared by a pass service's front end and
/// its worker: the token of the background run in flight (if any), the count
/// of background commands queued but not yet picked up, and a pending-cancel
/// mark for those queued commands.
///
/// Front-end `cancel()` cancels the active run's token, or — when nothing is
/// running but background work is queued — arms the pending mark so the
/// queued run's fresh token starts already cancelled and cannot start fresh
/// work. A cancel with no background work queued is a no-op, so a past
/// cancel never poisons a later run. One lock closes the race between a
/// cancel landing and the worker picking the queued command up.
#[derive(Clone, Default)]
pub(crate) struct BackgroundCancel {
    state: Arc<Mutex<BackgroundCancelState>>,
}

#[derive(Default)]
struct BackgroundCancelState {
    active: Option<CancelToken>,
    queued: usize,
    pending_cancel: bool,
}

impl BackgroundCancel {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Front end: record one background command submitted to the channel.
    pub(crate) fn background_submitted(&self) {
        self.state.lock_or_recover().queued += 1;
    }

    /// Front end: cancel the running background pass, or arm the pending
    /// cancel for a queued background command. No-op when no background work
    /// is running or queued.
    pub(crate) fn cancel(&self) {
        let mut state = self.state.lock_or_recover();
        if let Some(token) = state.active.as_ref() {
            token.cancel();
        } else if state.queued > 0 {
            state.pending_cancel = true;
        }
    }

    /// Worker: begin one background run. The run gets a fresh child of
    /// `service_token`; a pending cancel from before pickup cancels it
    /// immediately so the run performs no work and reports cancelled.
    pub(crate) fn begin(&self, service_token: &CancelToken) -> CancelToken {
        let mut state = self.state.lock_or_recover();
        state.queued = state.queued.saturating_sub(1);
        let token = service_token.child();
        if std::mem::take(&mut state.pending_cancel) {
            token.cancel();
        }
        state.active = Some(token.clone());
        token
    }

    /// Worker: the background run finished; later runs start fresh.
    pub(crate) fn end(&self) {
        self.state.lock_or_recover().active = None;
    }
}

/// The `ReplayGain` Pass service's ports: the analyzer, the Library query and
/// mutation ports, and the shared work budget.
pub struct PassServicePorts {
    /// Measures each Track's integrated loudness.
    pub analyzer: Box<dyn LoudnessAnalyzer + Send + Sync>,
    /// Reads the Library Tracks a pass measures.
    pub queries: Box<dyn LibraryQueryStore + Send>,
    /// Commits measured Track values and pass records.
    pub mutations: Box<dyn LibraryMutationStore + Send>,
    /// Whether a Track's Library Path is available for analysis right now.
    pub root_availability: Arc<dyn RootAvailability>,
    /// The shared background/interactive permit budget.
    pub work_budget: WorkBudget,
}

/// The `ReplayGain` Pass front end: submit a pass command, poll its progress
/// and its outcome.
pub trait Passes: Send {
    /// Queue one pass. Background commands (Album and library-wide) run one
    /// at a time in submission order; targeted Track commands are
    /// interactive and run promptly, yielding a running background pass at
    /// its next work-unit boundary.
    fn submit(&self, command: PassCommand);

    /// Ask the running background pass to stop at its next work-unit
    /// boundary. Every batch it already committed stays committed; a queued
    /// background command is cancelled before it starts, and an interleaved
    /// targeted Track command is not touched.
    fn cancel(&self);

    /// Whether a pass is currently running.
    fn is_running(&self) -> bool;

    /// Drain the settled outcome of the last pass, if one has finished.
    fn poll(&self) -> Option<PassReport>;

    /// The running pass's `(done, total)` measurement progress. `(0, 0)`
    /// while idle.
    fn poll_progress(&self) -> (usize, usize);
}

/// The [`Passes`] front end over the channels the worker reads.
#[derive(Clone)]
pub struct PassService {
    channel: WorkerChannel<PassCommand, PassReport>,
    running: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
    background_cancel: BackgroundCancel,
}

impl Passes for PassService {
    fn submit(&self, command: PassCommand) {
        if !matches!(command, PassCommand::Track(_)) {
            self.background_cancel.background_submitted();
        }
        self.channel.submit(command);
    }

    fn cancel(&self) {
        self.background_cancel.cancel();
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    fn poll(&self) -> Option<PassReport> {
        self.channel.poll()
    }

    fn poll_progress(&self) -> (usize, usize) {
        *self.progress.lock_or_recover()
    }
}

impl PassService {
    /// Wire one service/worker pair over its ports and shared control cells.
    /// The levers carry the stop flag ending the worker thread, the shared
    /// `(done, total)` progress cell the worker writes and the front end
    /// polls, and the service's cancel-token branch. The worker runs the
    /// app-layer use case with its real adapters already injected, over the
    /// shared work budget.
    pub fn new(ports: PassServicePorts, levers: PassServiceLevers) -> (Self, PassWorker) {
        let PassServicePorts {
            analyzer,
            queries,
            mutations,
            root_availability,
            work_budget,
        } = ports;
        let PassServiceLevers {
            stop,
            progress,
            service_token,
        } = levers;
        let (channel, endpoint) = worker_channel();
        let running = Arc::new(AtomicBool::new(false));
        let background_cancel = BackgroundCancel::new();
        (
            Self {
                channel,
                running: Arc::clone(&running),
                progress: Arc::clone(&progress),
                background_cancel: background_cancel.clone(),
            },
            PassWorker {
                endpoint,
                running,
                progress,
                stop,
                service_token,
                budget: work_budget,
                background_cancel,
                pass: ReplayGainPass::new(
                    Arc::from(analyzer),
                    queries,
                    mutations,
                    root_availability,
                ),
            },
        )
    }
}

/// The blocking half: drains pass commands, running one background pass at a
/// time and yielding it to queued targeted Track commands at work-unit
/// boundaries.
pub struct PassWorker {
    endpoint: WorkerEndpoint<PassCommand, PassReport>,
    running: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
    stop: Arc<AtomicBool>,
    service_token: CancelToken,
    budget: WorkBudget,
    background_cancel: BackgroundCancel,
    pass: ReplayGainPass,
}

impl PassWorker {
    /// Serve pass commands until the stop lever is raised or the front end
    /// disconnects.
    ///
    /// A background command runs to completion through the pass's boundary
    /// loop: queued targeted Track commands run at its work-unit boundaries
    /// on the interactive reserve, and background commands drained during
    /// the run queue in order and start after it finishes. While idle, the
    /// next queued command starts promptly in submission order.
    pub fn run(self) {
        let Self {
            endpoint,
            running,
            progress,
            stop,
            service_token,
            budget,
            background_cancel,
            pass,
        } = self;
        let mut core = PassWorkerCore {
            endpoint,
            running,
            progress,
            stop: Arc::clone(&stop),
            service_token,
            budget,
            background_cancel,
            pass,
            background_queue: VecDeque::new(),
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
    }
}

/// The pass-serving state the worker loop drives: one command at a time, the
/// shared control cells it updates, and the background queue drained during a
/// running background pass.
struct PassWorkerCore {
    endpoint: WorkerEndpoint<PassCommand, PassReport>,
    running: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
    stop: Arc<AtomicBool>,
    service_token: CancelToken,
    budget: WorkBudget,
    background_cancel: BackgroundCancel,
    pass: ReplayGainPass,
    background_queue: VecDeque<PassCommand>,
}

impl PassWorkerCore {
    /// The next command to serve: a background command drained during the
    /// last run first (in arrival order), then the channel.
    fn next_command(&mut self) -> Option<PassCommand> {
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

    fn handle(&mut self, command: PassCommand) -> Workflow<PassReport> {
        // A stop raised while this command waited in the channel wins: do
        // not start a pass the shutdown is already ending.
        if self.stop.load(Ordering::Relaxed) {
            return Workflow::Stop;
        }
        match command {
            PassCommand::Track(id) => self.handle_interactive(&id),
            background => self.handle_background(background),
        }
    }

    /// One targeted Track command on the interactive reserve, with its own
    /// child cancel token of the service token.
    fn handle_interactive(&mut self, id: &TrackId) -> Workflow<PassReport> {
        self.running.store(true, Ordering::Relaxed);
        *self.progress.lock_or_recover() = (0, 0);
        let token = self.service_token.child();
        let progress = Arc::clone(&self.progress);
        let report = self.pass.run_track_interactive(
            id,
            &token,
            &self.budget,
            Some(&mut |done, total| {
                *progress.lock_or_recover() = (done, total);
            }),
        );
        self.running.store(false, Ordering::Relaxed);
        Workflow::Emit(report)
    }

    /// One background pass: its fresh run token, parallel budgeted analysis,
    /// and the boundary poll that drains queued commands into the interactive
    /// path (one at a work-unit boundary) and the background queue (runs
    /// after this pass finishes, in order).
    fn handle_background(&mut self, command: PassCommand) -> Workflow<PassReport> {
        self.running.store(true, Ordering::Relaxed);
        *self.progress.lock_or_recover() = (0, 0);
        let token = self.background_cancel.begin(&self.service_token);
        let progress_cell = Arc::clone(&self.progress);
        let mut progress = |done: usize, total: usize| {
            *progress_cell.lock_or_recover() = (done, total);
        };
        let endpoint = self.endpoint.clone();
        let service_token = self.service_token.clone();
        let budget = self.budget.clone();
        let mut interactive_queue: VecDeque<TrackId> = VecDeque::new();
        let mut boundary = |pass: &mut ReplayGainPass, pause: &WorkPause| {
            while let Some(next) = endpoint.try_request() {
                match next {
                    PassCommand::Track(id) => interactive_queue.push_back(id),
                    other => self.background_queue.push_back(other),
                }
            }
            if let Some(id) = interactive_queue.pop_front() {
                pause.pause();
                // The interleaved command has its own child token of the
                // service token — never the background run's token — and
                // writes no progress, so the background cell stays its own.
                let token = service_token.child();
                let report = pass.run_track_interactive(&id, &token, &budget, None);
                endpoint.publish(report);
                pause.resume();
            }
        };
        let report = self.pass.run_with_boundary(
            &command,
            &token,
            &self.budget,
            &mut progress,
            &mut boundary,
        );
        self.background_cancel.end();
        self.running.store(false, Ordering::Relaxed);
        Workflow::Emit(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::{Receiver, Sender, unbounded};
    use riff_library::app::errors::LibraryError;
    use riff_library::app::traits::TrackLoudness;
    use riff_library::app::work_budget::LoadProfile;
    use riff_library::domain::load::LoadSample;
    use riff_persistence::test_support::{StubLibraryMutationStore, StubLibraryQueryStore};
    use riff_persistence::track::{Track, TrackId, TrackMetadata};
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    // --- Fakes (the pass use case's own suite asserts its rule set; these
    // only need to make the service seam observable) -------------------------

    /// The fake analyzer: instant canned measurements, plus an optional hook
    /// fired on every call so a test can sample the seam mid-pass
    /// deterministically (progress on call N, cancel on call N).
    struct FakeAnalyzer {
        on_call: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    }

    impl FakeAnalyzer {
        fn new() -> Self {
            Self {
                on_call: Mutex::new(None),
            }
        }

        fn set_hook(&self, hook: Box<dyn Fn() + Send + Sync>) {
            *self.on_call.lock().unwrap() = Some(hook);
        }
    }

    impl LoudnessAnalyzer for FakeAnalyzer {
        fn measure_track(&self, _path: &Path) -> Result<TrackLoudness, LibraryError> {
            if let Some(hook) = self.on_call.lock().unwrap().as_ref() {
                hook();
            }
            Ok(TrackLoudness {
                track_gain_db: -6.0,
                track_peak: 0.5,
            })
        }
    }

    /// A gated analyzer: every call announces its path, and the paths in the
    /// gate set block inside the analyzer until the test releases one token,
    /// so a test can hold background or interactive work at a work unit.
    struct GatedAnalyzer {
        /// Paths that block their next entry once and then run freely, so a
        /// later run over the same Track cannot wedge behind a spent gate.
        gated: Mutex<HashSet<String>>,
        entered_tx: Sender<String>,
        release_rx: Receiver<()>,
    }

    struct GatedParts {
        analyzer: GatedAnalyzer,
        entered_rx: Receiver<String>,
        release_tx: Sender<()>,
    }

    fn gated_analyzer(gated: &[&str]) -> GatedParts {
        let (entered_tx, entered_rx) = unbounded();
        let (release_tx, release_rx) = unbounded();
        GatedParts {
            analyzer: GatedAnalyzer {
                gated: Mutex::new(gated.iter().map(|path| (*path).to_string()).collect()),
                entered_tx,
                release_rx,
            },
            entered_rx,
            release_tx,
        }
    }

    impl LoudnessAnalyzer for GatedAnalyzer {
        fn measure_track(&self, path: &Path) -> Result<TrackLoudness, LibraryError> {
            let key = path.to_string_lossy().into_owned();
            let _ = self.entered_tx.send(key.clone());
            if self.gated.lock().unwrap().remove(&key) {
                let _ = self.release_rx.recv();
            }
            Ok(TrackLoudness {
                track_gain_db: -6.0,
                track_peak: 0.5,
            })
        }
    }

    /// A library of `count` unmeasured tracks for the library-wide command.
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

    /// A deterministic single-core budget: one worker and one background
    /// permit, so a pass behaves serially for exact-count tests.
    fn serial_budget() -> WorkBudget {
        WorkBudget::with_cores(LoadProfile::Light, 1)
    }

    /// A budget whose background pool has zero permits (the Light profile
    /// under maximum pressure): background work waits for a permit until
    /// cancelled, while the interactive reserve stays untouched.
    fn zero_permit_budget() -> WorkBudget {
        let budget = WorkBudget::with_cores(LoadProfile::Light, 4);
        budget.set_sample(LoadSample::new(1.0, 1.0, 1.0));
        budget
    }

    struct SpawnedPass {
        service: PassService,
        service_token: CancelToken,
        stop: Arc<AtomicBool>,
        done: mpsc::Receiver<()>,
        handle: thread::JoinHandle<()>,
    }

    impl SpawnedPass {
        fn stop(self) {
            self.stop.store(true, Ordering::Relaxed);
            self.done
                .recv_timeout(Duration::from_secs(5))
                .expect("the worker stops promptly");
            self.handle.join().expect("the worker ends cleanly");
        }
    }

    /// Spawn one real worker over fake ports on `budget`.
    fn spawn_pass_on(
        budget: WorkBudget,
        analyzer: Box<dyn LoudnessAnalyzer + Send + Sync>,
        queries: Box<dyn LibraryQueryStore + Send>,
    ) -> SpawnedPass {
        let stop = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0, 0)));
        let service_token = CancelToken::new();
        let (service, worker) = PassService::new(
            PassServicePorts {
                analyzer,
                queries,
                mutations: Box::new(StubLibraryMutationStore::default()),
                root_availability: Arc::new(riff_library::test_support::AlwaysAvailable),
                work_budget: budget,
            },
            PassServiceLevers::new(
                Arc::clone(&stop),
                Arc::clone(&progress),
                service_token.clone(),
            ),
        );
        let (done_tx, done_rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            worker.run();
            let _ = done_tx.send(());
        });
        SpawnedPass {
            service,
            service_token,
            stop,
            done: done_rx,
            handle,
        }
    }

    fn spawn_pass(
        analyzer: Box<dyn LoudnessAnalyzer + Send + Sync>,
        queries: Box<dyn LibraryQueryStore + Send>,
    ) -> SpawnedPass {
        spawn_pass_on(serial_budget(), analyzer, queries)
    }

    /// A counting analyzer: records how many measurements ran.
    fn counting_analyzer() -> (Arc<Mutex<FakeAnalyzer>>, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let analyzer = FakeAnalyzer::new();
        analyzer.set_hook(Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        (Arc::new(Mutex::new(analyzer)), calls)
    }

    /// The wired service over a real worker thread, with the analyzer's
    /// shared lock cell and the shared `progress` cell kept back for hook
    /// arming.
    #[allow(clippy::type_complexity)]
    fn service_with(
        tracks: usize,
    ) -> (
        PassService,
        Arc<Mutex<FakeAnalyzer>>,
        Arc<Mutex<(usize, usize)>>,
        thread::JoinHandle<()>,
        Arc<AtomicBool>,
    ) {
        let stop = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0, 0)));
        let analyzer = Arc::new(Mutex::new(FakeAnalyzer::new()));
        let (service, worker) = PassService::new(
            PassServicePorts {
                analyzer: Box::new(Arc::clone(&analyzer)),
                queries: Box::new(library_of(tracks)),
                mutations: Box::new(StubLibraryMutationStore::default()),
                root_availability: Arc::new(riff_library::test_support::AlwaysAvailable),
                work_budget: serial_budget(),
            },
            PassServiceLevers::new(Arc::clone(&stop), Arc::clone(&progress), CancelToken::new()),
        );
        let handle = thread::spawn(move || worker.run());
        (service, analyzer, progress, handle, stop)
    }

    /// Poll until the worker settles the outcome (bounded, so a broken seam
    /// fails the test instead of hanging it).
    fn wait_outcome(service: &PassService) -> PassReport {
        wait_outcome_within(service, Duration::from_secs(5))
    }

    fn wait_outcome_within(service: &PassService, timeout: Duration) -> PassReport {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(report) = service.poll() {
                return report;
            }
            assert!(
                Instant::now() < deadline,
                "the pass did not settle within {timeout:?}"
            );
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_until_running(service: &PassService) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !service.is_running() {
            assert!(Instant::now() < deadline, "the pass never started");
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Wait until the analyzer reports it entered `expected`.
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

    fn library_wide_command() -> PassCommand {
        PassCommand::LibraryWide {
            track_values: true,
            album_values: false,
            force: false,
        }
    }

    fn force_wide_command() -> PassCommand {
        PassCommand::LibraryWide {
            track_values: true,
            album_values: false,
            force: true,
        }
    }

    #[test]
    fn a_submitted_pass_runs_and_its_outcome_is_polled() {
        let (service, _analyzer, _progress, handle, stop) = service_with(25);
        service.submit(PassCommand::LibraryWide {
            track_values: true,
            album_values: false,
            force: false,
        });

        let report = wait_outcome(&service);
        assert_eq!(report.measured, 25);
        assert!(!service.is_running(), "the pass is over");

        stop.store(true, Ordering::Relaxed);
        handle.join().expect("the worker ends cleanly");
    }

    /// The running pass's progress is polled and advances monotonically
    /// while it runs, with the final cell at the full count.
    #[test]
    fn progress_counts_up_while_the_pass_runs() {
        let (service, analyzer, progress, handle, stop) = service_with(25);
        let sampled: Arc<Mutex<Vec<(usize, usize)>>> = Arc::new(Mutex::new(Vec::new()));
        let probe = Arc::clone(&sampled);
        let cell = Arc::clone(&progress);
        analyzer.lock().unwrap().set_hook(Box::new(move || {
            probe.lock().unwrap().push(*cell.lock().unwrap());
        }));
        service.submit(PassCommand::LibraryWide {
            track_values: true,
            album_values: false,
            force: false,
        });

        let report = wait_outcome(&service);
        assert_eq!(report.measured, 25);

        let sampled = sampled.lock().unwrap();
        assert_eq!(sampled.len(), 25, "one sample per measurement");
        assert_eq!(
            sampled[0],
            (0, 25),
            "the total is fixed before the first measurement"
        );
        assert!(
            sampled.iter().all(|(_, total)| *total == 25),
            "totals stay fixed: {sampled:?}"
        );
        assert!(
            sampled.windows(2).all(|window| window[0].0 <= window[1].0),
            "progress is monotonic: {sampled:?}"
        );
        assert_eq!(
            service.poll_progress(),
            (25, 25),
            "the final cell carries the full count"
        );

        stop.store(true, Ordering::Relaxed);
        handle.join().expect("the worker ends cleanly");
    }

    /// Cancelling stops the pass at its next measurement boundary and keeps
    /// everything it already committed — the outcome says so.
    #[test]
    fn cancel_stops_a_running_pass_which_keeps_its_committed_batches() {
        let (service, analyzer, _progress, handle, stop) = service_with(25);
        // Cancel the background pass on its tenth measurement: the pass
        // stops at the next boundary, its first ten-track batch committed.
        let svc = service.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        analyzer.lock().unwrap().set_hook(Box::new(move || {
            if calls.fetch_add(1, Ordering::Relaxed) + 1 == 10 {
                svc.cancel();
            }
        }));
        service.submit(PassCommand::LibraryWide {
            track_values: true,
            album_values: false,
            force: false,
        });

        let report = wait_outcome(&service);
        assert!(report.cancelled, "the pass reports its interruption");
        assert_eq!(report.measured, 10, "exactly the committed first batch");

        stop.store(true, Ordering::Relaxed);
        handle.join().expect("the worker ends cleanly");
    }

    /// The stop lever ends an idle worker cleanly — the shutdown contract.
    #[test]
    fn the_stop_lever_ends_an_idle_worker() {
        let (service, _analyzer, _progress, handle, stop) = service_with(3);
        assert!(!service.is_running());
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("an idle worker ends on the lever");
        let _ = service;
    }

    #[test]
    fn two_library_wide_passes_never_decode_concurrently_on_one_permit() {
        let budget = serial_budget();
        let holder_parts = gated_analyzer(&["music/t00.flac"]);
        let holder = spawn_pass_on(
            budget.clone(),
            Box::new(holder_parts.analyzer),
            Box::new(library_of(1)),
        );
        holder.service.submit(library_wide_command());
        expect_entered(&holder_parts.entered_rx, "music/t00.flac");

        let (second_analyzer, second_calls) = counting_analyzer();
        let second = spawn_pass_on(budget, Box::new(second_analyzer), Box::new(library_of(1)));
        second.service.submit(library_wide_command());
        wait_until_running(&second.service);
        thread::sleep(Duration::from_millis(50));
        assert_eq!(
            second_calls.load(Ordering::SeqCst),
            0,
            "the second pass waits for the shared background permit"
        );

        holder_parts
            .release_tx
            .send(())
            .expect("release the first pass");
        assert_eq!(wait_outcome(&holder.service).measured, 1);
        assert_eq!(wait_outcome(&second.service).measured, 1);
        assert_eq!(second_calls.load(Ordering::SeqCst), 1);
        holder.stop();
        second.stop();
    }

    #[test]
    fn cancelling_a_pass_while_it_waits_for_a_permit_returns_promptly() {
        let budget = serial_budget();
        let holder_parts = gated_analyzer(&["music/t00.flac"]);
        let holder = spawn_pass_on(
            budget.clone(),
            Box::new(holder_parts.analyzer),
            Box::new(library_of(1)),
        );
        holder.service.submit(library_wide_command());
        expect_entered(&holder_parts.entered_rx, "music/t00.flac");

        let (waiting_analyzer, waiting_calls) = counting_analyzer();
        let waiting = spawn_pass_on(budget, Box::new(waiting_analyzer), Box::new(library_of(1)));
        waiting.service.submit(library_wide_command());
        wait_until_running(&waiting.service);
        thread::sleep(Duration::from_millis(50));

        let cancelled_at = Instant::now();
        waiting.service.cancel();
        let report = wait_outcome_within(&waiting.service, Duration::from_secs(1));
        assert!(
            report.cancelled,
            "a pass cancelled while waiting for a permit reports cancelled"
        );
        assert_eq!(report.measured, 0);
        assert!(
            cancelled_at.elapsed() < Duration::from_secs(1),
            "the cancelled pass returned while the permit stayed held"
        );
        assert_eq!(
            waiting_calls.load(Ordering::SeqCst),
            0,
            "the cancelled pass never decoded"
        );

        holder_parts
            .release_tx
            .send(())
            .expect("release the holder");
        assert_eq!(wait_outcome(&holder.service).measured, 1);
        holder.stop();
        waiting.stop();
    }

    #[test]
    fn a_pass_waiting_for_a_zero_permit_budget_returns_promptly_when_cancelled() {
        let budget = zero_permit_budget();
        assert_eq!(budget.background_limit(), 0, "no background permits");
        let (analyzer, calls) = counting_analyzer();
        let pass = spawn_pass_on(budget, Box::new(analyzer), Box::new(library_of(3)));
        pass.service.submit(library_wide_command());
        wait_until_running(&pass.service);
        thread::sleep(Duration::from_millis(50));

        let cancelled_at = Instant::now();
        pass.service.cancel();
        let report = wait_outcome_within(&pass.service, Duration::from_secs(1));
        assert!(report.cancelled);
        assert_eq!(report.measured, 0);
        assert!(
            cancelled_at.elapsed() < Duration::from_secs(1),
            "the cancelled wait returned promptly at zero permits"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "no analysis ran without a permit"
        );
        pass.stop();
    }

    #[test]
    fn a_targeted_track_command_proceeds_while_background_permits_are_held() {
        let budget = serial_budget();
        let holder_parts = gated_analyzer(&["music/t00.flac"]);
        let holder = spawn_pass_on(
            budget.clone(),
            Box::new(holder_parts.analyzer),
            Box::new(library_of(1)),
        );
        holder.service.submit(library_wide_command());
        expect_entered(&holder_parts.entered_rx, "music/t00.flac");

        let (targeted_analyzer, targeted_calls) = counting_analyzer();
        let targeted = spawn_pass_on(budget, Box::new(targeted_analyzer), Box::new(library_of(1)));
        targeted
            .service
            .submit(PassCommand::Track(TrackId("music/t00.flac".to_string())));
        let report = wait_outcome_within(&targeted.service, Duration::from_secs(1));
        assert_eq!(report.measured, 1);
        assert!(!report.cancelled);
        assert_eq!(
            targeted_calls.load(Ordering::SeqCst),
            1,
            "the targeted Track command takes the interactive reserve, not a background permit"
        );

        holder_parts
            .release_tx
            .send(())
            .expect("release the holder");
        assert_eq!(wait_outcome(&holder.service).measured, 1);
        holder.stop();
        targeted.stop();
    }

    #[test]
    fn album_wide_commands_wait_for_background_permits() {
        let album_track = Track::fresh_scan(
            TrackId("music/a1.flac".to_string()),
            PathBuf::from("music/a1.flac"),
            TrackMetadata::default(),
            Some(Duration::from_secs(10)),
            None,
            None,
            None,
        );
        let commands = [
            PassCommand::AlbumAggregate {
                album_artist: "Artist".to_string(),
                album_title: "Album".to_string(),
            },
            PassCommand::AlbumTracks {
                album_artist: "Artist".to_string(),
                album_title: "Album".to_string(),
            },
        ];
        for command in commands {
            let budget = serial_budget();
            let holder_parts = gated_analyzer(&["music/t00.flac"]);
            let holder = spawn_pass_on(
                budget.clone(),
                Box::new(holder_parts.analyzer),
                Box::new(library_of(1)),
            );
            holder.service.submit(library_wide_command());
            expect_entered(&holder_parts.entered_rx, "music/t00.flac");

            let (album_analyzer, album_calls) = counting_analyzer();
            let track_for_get = album_track.clone();
            let track_for_album = album_track.clone();
            let queries = StubLibraryQueryStore::new(move |id| {
                (id == &track_for_get.id).then(|| track_for_get.clone())
            })
            .with_album_tracks(move |_, _| vec![track_for_album.clone()]);
            let album = spawn_pass_on(budget, Box::new(album_analyzer), Box::new(queries));
            album.service.submit(command);
            wait_until_running(&album.service);
            thread::sleep(Duration::from_millis(50));
            assert_eq!(
                album_calls.load(Ordering::SeqCst),
                0,
                "an album-wide command waits for the shared background permit"
            );

            holder_parts
                .release_tx
                .send(())
                .expect("release the holder");
            assert_eq!(wait_outcome(&album.service).measured, 1);
            assert_eq!(album_calls.load(Ordering::SeqCst), 1);
            assert_eq!(wait_outcome(&holder.service).measured, 1);
            holder.stop();
            album.stop();
        }
    }

    /// The targeted `ReplayGain` Track command submitted while a library-wide
    /// pass runs starts before that pass completes, at the next work-unit
    /// boundary; the background report and progress cell stay intact.
    #[test]
    fn a_targeted_track_command_yields_a_running_library_pass_at_the_next_boundary() {
        let parts = gated_analyzer(&["music/t00.flac"]);
        let pass = spawn_pass(Box::new(parts.analyzer), Box::new(library_of(3)));
        pass.service.submit(force_wide_command());
        expect_entered(&parts.entered_rx, "music/t00.flac");

        pass.service
            .submit(PassCommand::Track(TrackId("music/t02.flac".to_string())));
        let targeted = wait_outcome_within(&pass.service, Duration::from_secs(1));
        assert_eq!(
            targeted.measured, 1,
            "the targeted Track command ran before the background pass finished"
        );
        assert!(!targeted.cancelled);
        assert!(
            pass.service.is_running(),
            "the background pass is still running while its work unit is held"
        );
        assert_eq!(
            pass.service.poll_progress(),
            (0, 3),
            "the interleaved targeted command did not overwrite the background progress cell"
        );

        parts
            .release_tx
            .send(())
            .expect("release the background analysis");
        let wide = wait_outcome(&pass.service);
        assert_eq!(
            wide.measured, 3,
            "the background pass measured every target"
        );
        assert_eq!(wide.failed, 0);
        assert_eq!(wide.skipped, 0);
        assert!(!wide.cancelled);
        assert_eq!(pass.service.poll_progress(), (3, 3));
        pass.stop();
    }

    /// Interleaving a targeted command leaves the background report counts
    /// identical to an uninterrupted control run, and the targeted report
    /// settles first.
    #[test]
    fn an_interleaved_targeted_command_keeps_the_background_report_counts() {
        let (control_service, _control_analyzer, _control_progress, control_handle, control_stop) =
            service_with(3);
        control_service.submit(force_wide_command());
        let control = wait_outcome(&control_service);
        control_stop.store(true, Ordering::Relaxed);
        control_handle.join().expect("control worker joins");

        let parts = gated_analyzer(&["music/t00.flac"]);
        let pass = spawn_pass(Box::new(parts.analyzer), Box::new(library_of(3)));
        pass.service.submit(force_wide_command());
        expect_entered(&parts.entered_rx, "music/t00.flac");
        pass.service
            .submit(PassCommand::Track(TrackId("music/t02.flac".to_string())));
        let targeted = wait_outcome_within(&pass.service, Duration::from_secs(1));
        assert_eq!(targeted.measured, 1);

        parts
            .release_tx
            .send(())
            .expect("release the background analysis");
        let wide = wait_outcome(&pass.service);
        assert_eq!(
            wide, control,
            "the background report matches the uninterrupted control run"
        );
        pass.stop();
    }

    #[test]
    fn background_commands_submitted_during_a_run_queue_in_order() {
        let parts = gated_analyzer(&["music/t00.flac"]);
        let pass = spawn_pass(Box::new(parts.analyzer), Box::new(library_of(3)));
        let first = force_wide_command();
        // A no-op library-wide command (neither value kind enabled) is
        // distinguishable by its zero count, proving the middle slot.
        let second = PassCommand::LibraryWide {
            track_values: false,
            album_values: false,
            force: false,
        };
        let third = force_wide_command();

        pass.service.submit(first);
        expect_entered(&parts.entered_rx, "music/t00.flac");
        pass.service.submit(second);
        pass.service.submit(third);
        thread::sleep(Duration::from_millis(50));

        parts
            .release_tx
            .send(())
            .expect("release the first background run");
        let r1 = wait_outcome(&pass.service);
        let r2 = wait_outcome(&pass.service);
        let r3 = wait_outcome(&pass.service);
        assert_eq!(
            (r1.measured, r2.measured, r3.measured),
            (3, 0, 3),
            "queued background commands started in submission order after the first finished"
        );
        pass.stop();
    }

    /// Cancelling the background pass leaves an already-started interleaved
    /// targeted command running to completion on its own token; the
    /// background report is cancelled and keeps what it committed.
    #[test]
    fn cancelling_a_background_pass_leaves_an_interleaved_targeted_command_running() {
        let parts = gated_analyzer(&["music/t00.flac", "music/t02.flac"]);
        let pass = spawn_pass(Box::new(parts.analyzer), Box::new(library_of(3)));
        pass.service.submit(force_wide_command());
        expect_entered(&parts.entered_rx, "music/t00.flac");
        pass.service
            .submit(PassCommand::Track(TrackId("music/t02.flac".to_string())));
        expect_entered(&parts.entered_rx, "music/t02.flac");

        pass.service.cancel();
        parts.release_tx.send(()).expect("release t00");
        parts.release_tx.send(()).expect("release t02");

        let targeted = wait_outcome_within(&pass.service, Duration::from_secs(2));
        assert!(
            !targeted.cancelled,
            "the interleaved targeted command has its own cancel token"
        );
        assert_eq!(
            targeted.measured, 1,
            "the targeted command ran to completion"
        );
        let background = wait_outcome(&pass.service);
        assert!(
            background.cancelled,
            "the background pass reports its interruption"
        );
        assert_eq!(
            background.measured, 1,
            "the in-flight background Track settled and committed"
        );
        pass.stop();
    }

    /// The service cancel token reaches both the background run and any
    /// targeted command, and a command submitted after it does no work.
    #[test]
    fn the_service_token_cancels_both_background_and_targeted_commands() {
        let parts = gated_analyzer(&["music/t00.flac", "music/t02.flac"]);
        let pass = spawn_pass(Box::new(parts.analyzer), Box::new(library_of(3)));
        pass.service.submit(force_wide_command());
        expect_entered(&parts.entered_rx, "music/t00.flac");
        pass.service
            .submit(PassCommand::Track(TrackId("music/t02.flac".to_string())));
        expect_entered(&parts.entered_rx, "music/t02.flac");

        pass.service_token.cancel();
        parts.release_tx.send(()).expect("release t00");
        parts.release_tx.send(()).expect("release t02");

        let targeted = wait_outcome_within(&pass.service, Duration::from_secs(2));
        assert!(
            targeted.cancelled,
            "the service token reaches the targeted command's token"
        );
        assert_eq!(
            targeted.measured, 1,
            "the in-flight analyzer finished and committed its Track"
        );
        let background = wait_outcome(&pass.service);
        assert!(background.cancelled);
        assert_eq!(background.measured, 1);

        pass.service
            .submit(PassCommand::Track(TrackId("music/t01.flac".to_string())));
        let after = wait_outcome_within(&pass.service, Duration::from_secs(1));
        assert!(
            after.cancelled,
            "a command after service cancel is cancelled"
        );
        assert_eq!(after.measured, 0, "it cannot start fresh work");
        assert!(
            parts.entered_rx.try_recv().is_err(),
            "the analyzer never started after the token was cancelled"
        );
        pass.stop();
    }

    /// A command waiting for the interactive reserve aborts promptly when
    /// the service token is cancelled.
    #[test]
    fn a_targeted_command_waiting_for_the_interactive_reserve_aborts_on_cancel() {
        let budget = serial_budget();
        let _hold_one = budget
            .acquire_interactive(&CancelToken::new())
            .expect("first interactive permit");
        let _hold_two = budget
            .acquire_interactive(&CancelToken::new())
            .expect("second interactive permit");
        let (analyzer, calls) = counting_analyzer();
        let pass = spawn_pass_on(budget, Box::new(analyzer), Box::new(library_of(1)));
        pass.service
            .submit(PassCommand::Track(TrackId("music/t00.flac".to_string())));
        wait_until_running(&pass.service);
        thread::sleep(Duration::from_millis(50));

        let cancelled_at = Instant::now();
        pass.service_token.cancel();
        let report = wait_outcome_within(&pass.service, Duration::from_secs(1));
        assert!(
            report.cancelled,
            "a targeted command cancelled while waiting for the reserve reports cancelled"
        );
        assert_eq!(report.measured, 0);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "the analyzer never started while the reserve was held"
        );
        assert!(cancelled_at.elapsed() < Duration::from_secs(1));
        pass.stop();
    }

    /// A cancel raised while a background command is queued (no background
    /// run active yet) stops that queued run before it starts any work, and
    /// the next submitted run is fresh.
    #[test]
    fn a_cancel_while_a_background_command_is_queued_stops_it_and_does_not_poison_the_next_run() {
        let parts = gated_analyzer(&["music/t02.flac"]);
        let pass = spawn_pass(Box::new(parts.analyzer), Box::new(library_of(3)));
        // Hold the worker inside an idle targeted command so the background
        // command queues behind it with no active background run.
        pass.service
            .submit(PassCommand::Track(TrackId("music/t02.flac".to_string())));
        expect_entered(&parts.entered_rx, "music/t02.flac");
        pass.service.submit(force_wide_command());

        pass.service.cancel();
        parts
            .release_tx
            .send(())
            .expect("release the targeted command");

        let targeted = wait_outcome_within(&pass.service, Duration::from_secs(2));
        assert!(
            !targeted.cancelled,
            "the cancel targeted the queued background command, not the targeted one"
        );
        assert_eq!(targeted.measured, 1);
        let queued = wait_outcome(&pass.service);
        assert!(
            queued.cancelled,
            "the queued background run started already cancelled"
        );
        assert_eq!(queued.measured, 0, "it performed no work");

        pass.service.submit(force_wide_command());
        let fresh = wait_outcome(&pass.service);
        assert!(
            !fresh.cancelled,
            "a past cancel does not poison a later run"
        );
        assert_eq!(fresh.measured, 3);
        pass.stop();
    }
}
