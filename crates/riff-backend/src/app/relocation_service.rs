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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};

use riff_persistence::store::{RelocationPreviewStore, RelocationResult};

use crate::app::MutexExt;
use crate::app::fidelity_service::FidelityService;
use crate::app::fingerprint_service::Fingerprints;
use crate::app::library_paths::{
    RelocationDraft, RelocationError, RelocationWork, complete_relocation_preview,
    relocation_preview_job, validate_relocation_confirmation,
};
use crate::app::pass_service::Passes;
use crate::app::scan_service::Scans;
use crate::app::state::{LibrarySession, PlaybackSession};
use crate::app::store::SettingsStore;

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
}

/// The channel front end over the relocation worker.
pub struct RelocationService {
    request_tx: Sender<RelocationJob>,
    outcome_rx: Receiver<RelocationOutcome>,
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
        let (request_tx, request_rx) = unbounded::<RelocationJob>();
        let (outcome_tx, outcome_rx) = unbounded::<RelocationOutcome>();
        let service = Self {
            request_tx,
            outcome_rx,
        };
        let worker = RelocationWorker {
            library: inputs.library,
            playback: inputs.playback,
            previews: inputs.previews,
            settings: inputs.settings,
            scans: inputs.scans,
            passes: inputs.passes,
            fingerprints: inputs.fingerprints,
            fidelity: inputs.fidelity,
            request_rx,
            outcome_tx,
            stop,
        };
        (service, worker)
    }
}

impl Relocations for RelocationService {
    fn request_preview(&self, request: RelocationPreviewRequest) {
        let _ = self.request_tx.send(RelocationJob::Preview(request));
    }

    fn request_confirm(&self, draft: RelocationDraft) {
        let _ = self
            .request_tx
            .send(RelocationJob::Confirm(Box::new(draft)));
    }

    fn poll(&self) -> Option<RelocationOutcome> {
        self.outcome_rx.try_recv().ok()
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
    playback: Arc<Mutex<PlaybackSession>>,
    previews: Box<dyn RelocationPreviewStore>,
    settings: Box<dyn SettingsStore>,
    scans: Box<dyn Scans>,
    passes: Box<dyn Passes>,
    fingerprints: Box<dyn Fingerprints>,
    fidelity: Arc<dyn FidelityService>,
    request_rx: Receiver<RelocationJob>,
    outcome_tx: Sender<RelocationOutcome>,
    stop: Arc<AtomicBool>,
}

impl RelocationWorker {
    /// Run the worker loop until the stop lever is raised or the front-end
    /// handle (and therefore the request sender) is dropped.
    pub fn run(mut self) {
        loop {
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            match self.request_rx.recv_timeout(WORKER_POLL_SLICE) {
                Ok(job) => self.handle(job),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    fn handle(&mut self, job: RelocationJob) {
        let outcome = match job {
            RelocationJob::Preview(request) => self.preview(request),
            RelocationJob::Confirm(draft) => self.confirm(*draft),
        };
        let _ = self.outcome_tx.send(outcome);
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
        // Clone the playback session first and release its lock, then take
        // the Library Session lock only to validate the draft against live
        // state and the latest applied snapshot; the two session mutexes are
        // never held at once.
        let playback = self.playback.lock_or_recover().clone();
        let validated = {
            let library = self.library.lock_or_recover();
            let snapshot = library.library_paths.snapshot().clone();
            let work = RelocationWork {
                scans: self.scans.as_ref(),
                passes: self.passes.as_ref(),
                fingerprints: self.fingerprints.as_ref(),
                fidelity: self.fidelity.as_ref(),
                playback: &playback,
            };
            validate_relocation_confirmation(&library.library_paths, &draft, &work, &snapshot)
                .map(|plan| (plan, snapshot))
        };
        let (plan, snapshot) = match validated {
            Ok(pair) => pair,
            Err(error) => return RelocationOutcome::ConfirmFailed { draft, error },
        };
        // The Store transaction runs with NO session lock held.
        let result = match self.previews.commit_relocation(&plan) {
            Ok(result) => result,
            Err(error) => {
                return RelocationOutcome::ConfirmFailed {
                    draft,
                    error: RelocationError::Store(error),
                };
            }
        };
        // Re-lock only to apply the session half, then release the lock
        // before persisting the watch-state / policy records.
        let (records, watch_states) = {
            let mut library = self.library.lock_or_recover();
            library
                .library_paths
                .apply_relocation_after_commit_session(&draft, &snapshot)
        };
        if let Some(records) = records
            && let Err(error) = self.settings.save_library_path_records(&records)
        {
            tracing::warn!("Failed to save updated Library Path policies: {error}");
        }
        if let Err(error) = self.settings.save_watch_states(&watch_states) {
            tracing::warn!("Failed to save watch states: {error}");
        }
        RelocationOutcome::Confirmed { draft, result }
    }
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
