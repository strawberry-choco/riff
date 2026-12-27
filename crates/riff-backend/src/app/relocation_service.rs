//! Background relocation service (ADR 0006 pattern): the Library Path
//! relocation preview and confirmation run on one dedicated worker thread
//! owned by the Composition Root, so the UI thread never performs Store reads,
//! Store transactions, or filesystem metadata probes.
//!
//! The front end ([`RelocationService`]) is a pair of crossbeam channels:
//! the UI submits a [`RelocationJob`] and polls settled [`RelocationOutcome`]s
//! each pump tick. The worker ([`RelocationWorker`]) builds the preview
//! request under the Library Session lock, releases the lock before calling
//! the Store's `preview_relocation` (SQLite reads plus destination existence
//! probes), and on confirmation releases the lock before the Store's
//! `commit_relocation` transaction, re-locking only to apply the session half
//! of the committed relocation. The two session mutexes are never held at
//! once: the playback snapshot is cloned before the Library Session lock is
//! taken.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use riff_persistence::store::{RelocationPlan, RelocationPreviewStore, RelocationResult};

use crate::app::MutexExt;
use crate::app::fidelity_service::FidelityService;
use crate::app::fingerprint_service::Fingerprints;
use crate::app::library_paths::{
    RelocationDraft, RelocationError, RelocationWork, complete_relocation_preview,
    confirm_block_reason, relocation_preview_job, validate_relocation_confirmation,
};
use crate::app::pass_service::Passes;
use crate::app::scan_service::Scans;
use crate::app::state::{LibrarySession, PlaybackSession};
use crate::app::store::SettingsStore;
use crate::app::traits::VolumeSnapshot;
use crate::app::worker_channel::{WorkerChannel, WorkerEndpoint, Workflow, worker_channel};

/// How long the worker waits for a job before re-checking its stop flag, so
/// shutdown joins promptly.
const WORKER_POLL_SLICE: Duration = Duration::from_millis(20);

/// A preview request as the UI submits it: the record id and the candidate
/// mount root. The worker builds the request from live session state under
/// the Library Session lock so no stale job data crosses the channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelocationPreviewRequest {
    /// The Library Path record id.
    pub library_path_id: String,
    /// The candidate mount root the user selected.
    pub candidate: PathBuf,
}

/// One unit of relocation work for the background worker.
#[derive(Debug, Clone)]
pub enum RelocationJob {
    /// Build a preview for `library_path_id` at `candidate`.
    Preview(RelocationPreviewRequest),
    /// Confirm a previously previewed draft.
    Confirm(Box<RelocationDraft>),
}

/// The settled outcome of one relocation job, polled by the pump.
#[derive(Debug, Clone)]
pub enum RelocationOutcome {
    /// The preview was built and can be shown for confirmation.
    PreviewReady {
        /// The computed preview draft.
        draft: RelocationDraft,
    },
    /// The preview could not be built; the pinned candidate should be cleared.
    PreviewFailed {
        /// The Library Path record id the request addressed.
        library_path_id: String,
        /// Why the preview failed.
        error: RelocationError,
    },
    /// The relocation committed; the session record and watcher moved.
    Confirmed {
        /// The confirmed preview draft (label and new root for status text).
        draft: RelocationDraft,
        /// What the Store rewrote, by table.
        result: RelocationResult,
    },
    /// The confirmation was refused or failed; the preview stays open.
    ConfirmFailed {
        /// The draft the confirmation addressed.
        draft: RelocationDraft,
        /// Why the confirmation failed.
        error: RelocationError,
    },
}

/// The relocation service front end the UI holds: submit requests, poll
/// settled outcomes. Non-blocking on both sides.
pub trait Relocations: Send + Sync {
    /// Submit a preview request for a Library Path at a candidate mount.
    fn request_preview(&self, request: RelocationPreviewRequest);

    /// Submit a confirmation for a previewed draft.
    fn request_confirm(&self, draft: RelocationDraft);

    /// Take the next settled outcome, if one is ready. Non-blocking.
    fn poll(&self) -> Option<RelocationOutcome>;

    /// The concurrent-work gate for `draft`: why confirming it is blocked
    /// right now, or `None` when nothing is in flight.
    fn block_reason(&self, draft: &RelocationDraft) -> Option<String>;
}

/// The live front ends of the other workers and the session snapshot the
/// relocation concurrent-work gate reads. One value owned by `RelocationService`
/// and `RelocationWorker`, so the UI and the worker ask the same gate.
struct RelocationGate {
    playback: Arc<Mutex<PlaybackSession>>,
    scans: Box<dyn Scans>,
    passes: Box<dyn Passes>,
    fingerprints: Box<dyn Fingerprints>,
    fidelity: Arc<dyn FidelityService>,
}

impl RelocationGate {
    /// Clone the playback session and release its lock. Callers do this
    /// before taking the Library Session lock, so the two session mutexes are
    /// never held at once.
    fn playback_snapshot(&self) -> PlaybackSession {
        self.playback.lock_or_recover().clone()
    }

    /// The concurrent-work gate's view over the live front ends and the
    /// already-cloned `playback` snapshot.
    fn work<'a>(&'a self, playback: &'a PlaybackSession) -> RelocationWork<'a> {
        RelocationWork {
            scans: self.scans.as_ref(),
            passes: self.passes.as_ref(),
            fingerprints: self.fingerprints.as_ref(),
            fidelity: self.fidelity.as_ref(),
            playback,
        }
    }

    fn block_reason(&self, draft: &RelocationDraft) -> Option<String> {
        let playback = self.playback_snapshot();
        confirm_block_reason(draft, &self.work(&playback))
    }
}

/// The channel front end over the relocation worker.
pub struct RelocationService {
    channel: WorkerChannel<RelocationJob, RelocationOutcome>,
    gate: Arc<Mutex<RelocationGate>>,
}

impl RelocationService {
    /// Build the front end/worker channel pair from `inputs` and the worker's
    /// stop lever. The caller spawns `worker.run()` on its dedicated thread
    /// and raises `stop` in [`crate::composition::RuntimeLifecycle::shutdown`].
    #[must_use]
    pub fn spawn(
        inputs: RelocationWorkerInputs,
        stop: Arc<AtomicBool>,
    ) -> (Self, RelocationWorker) {
        let (channel, endpoint) = worker_channel();
        let gate = Arc::new(Mutex::new(RelocationGate {
            playback: inputs.playback,
            scans: inputs.scans,
            passes: inputs.passes,
            fingerprints: inputs.fingerprints,
            fidelity: inputs.fidelity,
        }));
        let service = Self {
            channel,
            gate: Arc::clone(&gate),
        };
        let worker = RelocationWorker {
            library: inputs.library,
            previews: inputs.previews,
            settings: inputs.settings,
            gate,
            endpoint,
            stop,
        };
        (service, worker)
    }
}

impl Relocations for RelocationService {
    fn request_preview(&self, request: RelocationPreviewRequest) {
        self.channel.submit(RelocationJob::Preview(request));
    }

    fn request_confirm(&self, draft: RelocationDraft) {
        self.channel.submit(RelocationJob::Confirm(Box::new(draft)));
    }

    fn poll(&self) -> Option<RelocationOutcome> {
        self.channel.poll()
    }

    fn block_reason(&self, draft: &RelocationDraft) -> Option<String> {
        self.gate.lock_or_recover().block_reason(draft)
    }
}

/// The ports and shared session handles the relocation worker owns. Every
/// store handle is a clone over the Application Store's one connection; the
/// gate handles (`scans`, `passes`, `fingerprints`, `fidelity`) are the same
/// live front ends the UI and the other workers read, so the confirmation
/// gate sees in-flight work.
pub struct RelocationWorkerInputs {
    /// The shared Library Session.
    pub library: Arc<Mutex<LibrarySession>>,
    /// The shared Playback Session (snapshotted for the queue-work gate).
    pub playback: Arc<Mutex<PlaybackSession>>,
    /// The Store's relocation preview/commit port.
    pub previews: Box<dyn RelocationPreviewStore>,
    /// The Store's Settings port (saves the session watch-state/policy half).
    pub settings: Box<dyn SettingsStore>,
    /// The Library Scan front end.
    pub scans: Box<dyn Scans>,
    /// The `ReplayGain` Pass front end.
    pub passes: Box<dyn Passes>,
    /// The Fingerprint Pass front end.
    pub fingerprints: Box<dyn Fingerprints>,
    /// The Fidelity Pass front end.
    pub fidelity: Arc<dyn FidelityService>,
}

/// The relocation worker loop. Runs on its own thread; stop is honored
/// between jobs and once the request channel disconnects.
pub struct RelocationWorker {
    library: Arc<Mutex<LibrarySession>>,
    previews: Box<dyn RelocationPreviewStore>,
    settings: Box<dyn SettingsStore>,
    gate: Arc<Mutex<RelocationGate>>,
    endpoint: WorkerEndpoint<RelocationJob, RelocationOutcome>,
    stop: Arc<AtomicBool>,
}

impl RelocationWorker {
    /// Run the worker loop until the stop lever is raised or the front-end
    /// handle (and therefore the request sender) is dropped.
    pub fn run(self) {
        let Self {
            library,
            previews,
            settings,
            gate,
            endpoint,
            stop,
        } = self;
        let mut core = RelocationCore {
            library,
            previews,
            settings,
            gate,
        };
        endpoint.serve(&stop, WORKER_POLL_SLICE, |job| {
            Workflow::Emit(core.handle(job))
        });
    }
}

/// The relocation work the worker loop serves: one preview or confirm job,
/// returning the outcome to publish.
struct RelocationCore {
    library: Arc<Mutex<LibrarySession>>,
    previews: Box<dyn RelocationPreviewStore>,
    settings: Box<dyn SettingsStore>,
    gate: Arc<Mutex<RelocationGate>>,
}

impl RelocationCore {
    fn handle(&mut self, job: RelocationJob) -> RelocationOutcome {
        match job {
            RelocationJob::Preview(request) => self.preview(request),
            RelocationJob::Confirm(draft) => self.confirm(*draft),
        }
    }

    fn preview(&mut self, request: RelocationPreviewRequest) -> RelocationOutcome {
        // Build the cheap request under the Library Session lock, then drop
        // the lock before the Store's read + filesystem probes.
        let job = {
            let library = self.library.lock_or_recover();
            relocation_preview_job(
                &library.library_paths,
                &request.library_path_id,
                &request.candidate,
            )
        };
        match job {
            Ok(job) => match complete_relocation_preview(self.previews.as_ref(), &job) {
                Ok(draft) => RelocationOutcome::PreviewReady { draft },
                Err(error) => RelocationOutcome::PreviewFailed {
                    library_path_id: request.library_path_id,
                    error,
                },
            },
            Err(error) => RelocationOutcome::PreviewFailed {
                library_path_id: request.library_path_id,
                error,
            },
        }
    }

    fn confirm(&mut self, draft: RelocationDraft) -> RelocationOutcome {
        // The gate guard covers validation only (cheap session and front-end
        // reads). It is dropped before the Store transaction, so a UI frame
        // calling `block_reason` never waits on the relocation commit.
        let validated = {
            let gate = self.gate.lock_or_recover();
            let playback = gate.playback_snapshot();
            let work = gate.work(&playback);
            let library = self.library.lock_or_recover();
            let snapshot = library.library_paths.snapshot().clone();
            validate_relocation_confirmation(&library.library_paths, &draft, &work, &snapshot)
                .map(|plan| (plan, snapshot))
        };
        let (plan, snapshot) = match validated {
            Ok(pair) => pair,
            Err(error) => return RelocationOutcome::ConfirmFailed { draft, error },
        };
        match commit_relocation_plan(
            &self.library,
            self.previews.as_mut(),
            self.settings.as_mut(),
            &draft,
            &plan,
            &snapshot,
        ) {
            Ok(result) => RelocationOutcome::Confirmed { draft, result },
            Err(error) => RelocationOutcome::ConfirmFailed { draft, error },
        }
    }
}

/// The one relocation confirm sequence, used by the worker and the tests:
/// validate the draft against the live session under the Library Session
/// lock, commit the Store transaction with that lock released, then re-lock
/// only to apply the session half before persisting the policy records and
/// watch states outside the lock.
///
/// The two session mutexes are never held at once: `work` carries an
/// already-cloned playback snapshot, so this function takes only the Library
/// Session lock.
///
/// # Errors
/// Returns [`RelocationError`]; on any error the Store and the Library Path
/// session state are unchanged.
#[allow(
    clippy::too_many_arguments,
    reason = "the confirm sequence manages two channels' worth of handles; callers pass their own"
)]
pub fn confirm_relocation(
    library: &Arc<Mutex<LibrarySession>>,
    store: &mut dyn RelocationPreviewStore,
    settings: &mut dyn SettingsStore,
    draft: &RelocationDraft,
    work: &RelocationWork<'_>,
    snapshot: &VolumeSnapshot,
) -> Result<RelocationResult, RelocationError> {
    let plan = {
        let library = library.lock_or_recover();
        validate_relocation_confirmation(&library.library_paths, draft, work, snapshot)?
    };
    commit_relocation_plan(library, store, settings, draft, &plan, snapshot)
}

/// The post-validation half of a relocation confirm: commit the Store
/// transaction with NO session lock held, re-lock only to apply the session
/// half, then persist the watch-state / policy records outside the lock.
fn commit_relocation_plan(
    library: &Arc<Mutex<LibrarySession>>,
    store: &mut dyn RelocationPreviewStore,
    settings: &mut dyn SettingsStore,
    draft: &RelocationDraft,
    plan: &RelocationPlan,
    snapshot: &VolumeSnapshot,
) -> Result<RelocationResult, RelocationError> {
    let result = store
        .commit_relocation(plan)
        .map_err(RelocationError::Store)?;
    let (records, watch_states) = {
        let mut library = library.lock_or_recover();
        library
            .library_paths
            .apply_relocation_after_commit_session(draft, snapshot)
    };
    crate::app::library_paths::persist_snapshot_changes(settings, records, Some(&watch_states));
    Ok(result)
}

/// Spawn the worker on its own thread, returning the service front end, the
/// worker's join handle, and its stop lever (for the lifecycle cell).
#[must_use]
pub fn spawn_relocation_worker(
    inputs: RelocationWorkerInputs,
) -> (RelocationService, JoinHandle<()>, Arc<AtomicBool>) {
    let stop = Arc::new(AtomicBool::new(false));
    let (service, worker) = RelocationService::spawn(inputs, Arc::clone(&stop));
    let handle = std::thread::spawn(move || worker.run());
    (service, handle, stop)
}
