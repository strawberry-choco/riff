//! The Library Scan Service: a coordinator running one job per scanning root
//! concurrently over the shared work budget, committing each root's finds
//! into the Application Store as ONE durable batch at a time and reporting
//! progress as pollable outcomes (ADR 0006 pattern).
//!
//! The module splits into two halves wired over unbounded crossbeam channels,
//! exactly like the Tag Edit and Cover services:
//!
//! - [`ScanService`] is the front-end seam the UI holds boxed as
//!   `Box<dyn Scans>`: it requests scans, cancels every running root or one
//!   named root, and polls drained [`ScanOutcome`]s. It never blocks and
//!   never touches the Library Session. It is cheaply shareable (internal
//!   `Arc`), so the watcher thread holds its own clone and answers "is this
//!   root currently scanning" from the same per-path active state — the
//!   single source of truth.
//! - [`ScanWorker`] is the coordinator: it dequeues requests FIFO and starts
//!   one root job for each, so multiple roots scan concurrently. The shared
//!   [`WorkBudget`] is the only concurrency bound: every directory-walk chunk
//!   and every metadata read acquires one background permit through it. Each
//!   root has a child [`CancelToken`], so cancelling one root aborts only that
//!   root's permit waits, walk, and read dispatch while sibling roots keep
//!   running. The coordinator commits the freshness-filtered tracks in
//!   serial ~10-Track durable batches per root, in file order, through the
//!   Library mutation port (whose adapter bumps the session generation per
//!   ADR 0002), and clears the per-root active state when the root's end
//!   settles.
//!
//! No private walk or metadata-read pool exists here: the scanner walks one
//! root at a time and metadata reads run through the ordered parallel runner,
//! taking one background permit per read and releasing it before results are
//! handed back to the root's committing side.

use crate::app::scan::{ReadTrack, read_track};
use crate::app::store::{FullScanSummary, LibraryMutationStore, LibraryQueryStore};
use crate::app::traits::{MetadataReader, RootAvailability};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use riff_load_balancer::app::cancel_token::CancelToken;
use riff_load_balancer::app::work_budget::WorkBudget;
use riff_load_balancer::app::work_runner::{RunControl, run_ordered_parallel};
use riff_persistence::sync::MutexExt;
use riff_persistence::track::{METADATA_VERSION, TrackId};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::SystemTime;

use crate::app::WORKER_POLL;

/// Tracks per durable commit. Every batch commits to the Application Store
/// as ONE immediate transaction first — an interrupted (or cancelled) scan
/// keeps all committed batches (spec user story 3).
pub const SCAN_BATCH_SIZE: usize = 10;

/// Files whose freshness and metadata are prepared together; a multiple of
/// [`SCAN_BATCH_SIZE`] so progress and commit batches stay aligned with the
/// 10-file cadence.
const READ_WINDOW: usize = SCAN_BATCH_SIZE * 200;

/// The filesystem walk, injected as a plain closure so the app layer stays
/// free of infrastructure types: the composition root binds the real scanner
/// to this closure and the app layer never names infra types. It receives the
/// root, that root's own child token, and the shared [`WorkBudget`], so the
/// scanner budgets each directory-walk chunk with one background permit,
/// observes per-root cancellation without touching another root's work, and
/// drops each permit before walking the next chunk. Infallible by design —
/// the infra scanner skips unreadable entries instead of failing. An
/// unavailable root never reaches the walk: availability is checked before
/// queueing-in and again by the root job.
type Walk = Box<dyn Fn(&Path, &CancelToken, &WorkBudget) -> Vec<PathBuf> + Send + Sync>;

/// Why a scan was requested. A manual scan is one the listener asked for;
/// an automatic scan is the watcher's own follow-up. Only a manual scan's
/// settled outcome raises an OS notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanTrigger {
    Manual,
    Automatic,
}

/// One progress report from a running Library Scan: cumulative count of
/// files processed for the scanned root so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanOutcome {
    /// A batch was processed (and any fresh tracks in it committed).
    Progress {
        /// The root being scanned.
        path: PathBuf,
        /// Files processed so far, cumulative.
        files_found: usize,
    },
    /// The whole walk finished; every batch committed.
    Complete {
        /// The root that was scanned.
        path: PathBuf,
        /// Total files discovered under the root.
        total_files: usize,
        /// Whether the listener asked for this scan or the watcher did.
        trigger: ScanTrigger,
    },
    /// The scan did NOT land: a store-commit failed mid-scan. Surfaced as an
    /// outcome instead of dying in a log line, so the UI can tell the user
    /// the collection was not updated. Committed batches from earlier in the
    /// scan stay (durability is per batch).
    Failed {
        /// The root whose scan failed.
        path: PathBuf,
        /// Human-readable reason, fit for the status line.
        reason: String,
        /// Whether the listener asked for this scan or the watcher did.
        trigger: ScanTrigger,
    },
}

/// Seam between the UI/watcher and the background Library Scan flow (ADR
/// 0006): request scans, cancel every root or one root, poll outcomes, query
/// per-path state. Implemented by the real front-end over channels and by
/// mocks in tests; injected boxed into the UI and shared by clone with the
/// watcher.
pub trait Scans: Send {
    /// Ask for an automatic scan of one directory root. Never blocks. Ignored
    /// when that exact path already has a scan in flight.
    fn request(&self, path: PathBuf);

    /// Ask for a scan the listener started. Behaves exactly like
    /// [`Self::request`] except that the settled outcome carries
    /// [`ScanTrigger::Manual`], which the frontend turns into an OS
    /// notification.
    fn request_manual(&self, path: PathBuf);

    /// Cancel every running or queued root scan. The scan service's own token
    /// stays live, so a later request starts normally. Committed batches
    /// stay; no `Complete` outcome is published for a cancelled root.
    fn cancel(&self);

    /// Cancel exactly the scan of `path`, leaving every other root running.
    /// A root cancelled before it starts clears its active state without
    /// publishing `Complete`.
    fn cancel_root(&self, path: &Path);

    /// Drain every outcome published so far, oldest first. Non-blocking: an
    /// empty Vec means nothing new has happened.
    fn poll(&self) -> Vec<ScanOutcome>;

    /// Whether a scan of exactly `path` is currently in flight (from request
    /// time until its final bookkeeping). Thread-safe: the watcher thread
    /// queries this while the worker updates it.
    fn is_scanning(&self, path: &Path) -> bool;
}

/// One queued scan request: the path, why it was started, and the child
/// token that cancels this root alone.
struct ScanRequest {
    path: PathBuf,
    trigger: ScanTrigger,
    cancel: CancelToken,
}

/// Front-end of the Library Scan Service: what the UI holds (boxed as
/// `Box<dyn Scans>`) and what the watcher thread shares by clone. Pairs
/// with a [`ScanWorker`] over channels plus the shared active-root map.
#[derive(Clone)]
pub struct ScanService {
    request_tx: Sender<ScanRequest>,
    outcome_rx: Receiver<ScanOutcome>,
    /// The same outcome sender the worker publishes through, so a manual
    /// request for an unavailable root can report `Failed` immediately
    /// without queueing a scan or reserving the active slot.
    outcome_tx: Sender<ScanOutcome>,
    /// Whether a root may be scanned right now; consulted before queueing.
    root_available: Arc<dyn RootAvailability>,
    /// Paths with a scan in flight and each root's child cancel token — the
    /// single source of truth for [`Scans::is_scanning`], written by the
    /// front-end at request time and cleared by the root job when its end
    /// settles.
    active: Arc<Mutex<HashMap<PathBuf, CancelToken>>>,
    /// This service's own token, a child of the Composition Root's root
    /// token. Cancelling it (root shutdown) cascades into every live root
    /// token; each queued or running root gets a child of this token.
    cancel: CancelToken,
}

impl ScanService {
    /// Wire a matched ([`ScanService`], [`ScanWorker`]) pair over fresh
    /// unbounded channels. Box the returned service as the UI's
    /// `Box<dyn Scans>` handle, share clones with the watcher, and run the
    /// worker on its own thread (`worker.run()`), exactly like the Audio
    /// Engine.
    ///
    /// `cancel` is the scan service token: create it as a child of the
    /// Composition Root's root token so shutdown cascades into every root
    /// job. `budget` is the shared background budget: walk chunks and
    /// metadata reads take permits from it, and it is the only concurrency
    /// bound. `stop` is the Composition Root's shutdown request for the
    /// coordinator itself: a stop lever ends an idle worker and also cancels
    /// `cancel` so in-flight roots abort promptly before the join.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        reader: Box<dyn MetadataReader + Send>,
        queries: Box<dyn LibraryQueryStore + Send>,
        mutations: Box<dyn LibraryMutationStore + Send>,
        root_available: Arc<dyn RootAvailability>,
        cancel: CancelToken,
        budget: WorkBudget,
        stop: Arc<AtomicBool>,
        walk: impl Fn(&Path, &CancelToken, &WorkBudget) -> Vec<PathBuf> + Send + Sync + 'static,
    ) -> (Self, ScanWorker) {
        // The service token observes the worker's stop lever: a stop raised
        // while a root waits for a background permit (walk chunk or metadata
        // read) reads as cancellation through the root's child token, so the
        // wait aborts promptly instead of waiting for the join.
        cancel.observe_stop(Arc::clone(&stop));
        let (request_tx, request_rx) = unbounded();
        let (outcome_tx, outcome_rx) = unbounded();
        let active = Arc::new(Mutex::new(HashMap::new()));
        let ports = Arc::new(ScanPorts {
            reader,
            queries: Mutex::new(queries),
            mutations: Mutex::new(mutations),
            root_available: Arc::clone(&root_available),
            budget,
            outcome_tx: outcome_tx.clone(),
            walk: Box::new(walk),
            active: Arc::clone(&active),
        });
        (
            Self {
                request_tx,
                outcome_rx,
                outcome_tx,
                root_available,
                active,
                cancel: cancel.clone(),
            },
            ScanWorker {
                request_rx,
                ports,
                service_cancel: cancel,
                stop,
            },
        )
    }

    /// Reserve the per-path slot and queue one request. A repeat request for
    /// a path already scanning is dropped here instead of queueing identical
    /// work behind the running scan. Reserving at request time (not at
    /// dequeue time) makes `is_scanning` truthful immediately, which is what
    /// the watcher's deferral logic keys off.
    fn queue(&self, path: PathBuf, trigger: ScanTrigger) {
        if self.cancel.is_cancelled() {
            // Root shutdown has cancelled the service; a late request must
            // not reserve an active slot no worker will ever clear.
            return;
        }
        if !self.root_available.is_path_available(&path) {
            // An automatic request (watcher follow-up) is skipped silently;
            // a manual request gets a clear `Failed` outcome instead of a
            // silent no-op or a successful zero-file scan.
            if trigger == ScanTrigger::Manual {
                let reason = format!("Library Path unavailable: {}", path.display());
                let _ = self.outcome_tx.send(ScanOutcome::Failed {
                    path,
                    reason,
                    trigger,
                });
            }
            return;
        }
        let token = {
            let mut active = self.active.lock_or_recover();
            if active.contains_key(&path) {
                return;
            }
            let token = self.cancel.child();
            active.insert(path.clone(), token.clone());
            token
        };
        // A send fails only when the worker half is gone (shutting down);
        // dropping the request mirrors every other fire-and-forget sender,
        // and clearing the reservation keeps `is_scanning` truthful.
        if self
            .request_tx
            .send(ScanRequest {
                path: path.clone(),
                trigger,
                cancel: token,
            })
            .is_err()
        {
            self.active.lock_or_recover().remove(&path);
        }
    }

    /// Cancel exactly the scan of `path`, leaving every other root running.
    /// A queued root cancelled before it starts clears its active state
    /// without publishing `Complete`.
    pub fn cancel_root(&self, path: &Path) {
        let token = self.active.lock_or_recover().get(path).cloned();
        if let Some(token) = token {
            token.cancel();
        }
    }
}

impl Scans for ScanService {
    fn request(&self, path: PathBuf) {
        self.queue(path, ScanTrigger::Automatic);
    }

    fn request_manual(&self, path: PathBuf) {
        self.queue(path, ScanTrigger::Manual);
    }

    fn cancel(&self) {
        let tokens: Vec<CancelToken> = self.active.lock_or_recover().values().cloned().collect();
        for token in tokens {
            token.cancel();
        }
    }

    fn cancel_root(&self, path: &Path) {
        ScanService::cancel_root(self, path);
    }

    fn poll(&self) -> Vec<ScanOutcome> {
        let mut outcomes = Vec::new();
        while let Ok(outcome) = self.outcome_rx.try_recv() {
            outcomes.push(outcome);
        }
        outcomes
    }

    fn is_scanning(&self, path: &Path) -> bool {
        self.active.lock_or_recover().contains_key(path)
    }
}

/// Shared backend ports for all concurrently running root jobs. Each port is
/// shared behind the mutexes it needs; no session lock is ever held here.
struct ScanPorts {
    reader: Box<dyn MetadataReader + Send>,
    queries: Mutex<Box<dyn LibraryQueryStore + Send>>,
    mutations: Mutex<Box<dyn LibraryMutationStore + Send>>,
    /// Rechecked before walking, before every durable batch commit, and at
    /// the end of a scan, so a volume unplugged (or replaced at the same
    /// mount) mid-scan aborts instead of committing stale paths or
    /// completing as zero files.
    root_available: Arc<dyn RootAvailability>,
    budget: WorkBudget,
    outcome_tx: Sender<ScanOutcome>,
    walk: Walk,
    active: Arc<Mutex<HashMap<PathBuf, CancelToken>>>,
}

/// How one root's scan ended, before mapping onto published outcomes.
enum ScanEnd {
    /// Walk finished; `files` is the total discovered count and `errors`
    /// the discovered files that could not be indexed (design-handoff
    /// issue 12).
    Completed { files: usize, errors: usize },
    /// Cancelled between batches: committed batches stay, nothing publishes.
    Cancelled,
    /// A store commit failed, the root became unavailable, or its job could
    /// not start; the root aborted with the reason.
    Failed(String),
}

/// The blocking coordinator of the Library Scan Service: dequeues requests
/// FIFO, starts one root job per request so roots run concurrently under the
/// shared budget, reaps finished jobs, and joins every live root job when the
/// stop lever ends it. Spawns root jobs only; the composition root runs
/// [`Self::run`] on the dedicated coordinator thread.
pub struct ScanWorker {
    request_rx: Receiver<ScanRequest>,
    ports: Arc<ScanPorts>,
    /// The scan service token; cancelled when the stop lever ends the
    /// coordinator so in-flight roots abort promptly instead of outwaiting
    /// the join.
    service_cancel: CancelToken,
    /// Cooperative stop request from the Composition Root; see [`Self::run`].
    stop: Arc<AtomicBool>,
}

impl ScanWorker {
    /// Process scan requests until a stop request arrives or every
    /// [`ScanService`] front end is dropped. Each accepted request starts its
    /// own root job, so multiple roots scan concurrently; the shared
    /// [`WorkBudget`] bounds the actual walk and read work. Run this on the
    /// dedicated coordinator thread.
    ///
    /// The receive polls on [`WORKER_POLL`] instead of blocking so the stop
    /// flag is observed while idle. A request dequeued in the same instant as
    /// the stop does not start: its active reservation is cleared. On stop,
    /// the service token is cancelled (aborting in-flight roots at their next
    /// boundary, keeping committed batches), queued requests are drained with
    /// their active reservations cleared, and every live root job is joined.
    pub fn run(self) {
        let Self {
            request_rx,
            ports,
            service_cancel,
            stop,
        } = self;
        let mut jobs: Vec<JoinHandle<()>> = Vec::new();
        loop {
            reap_finished(&mut jobs);
            if stop.load(Ordering::Relaxed) {
                break;
            }
            match request_rx.recv_timeout(WORKER_POLL) {
                Ok(request) => {
                    if stop.load(Ordering::Relaxed) {
                        ports.clear_active(&request.path);
                        drain_pending(&request_rx, &ports);
                        break;
                    }
                    if request.cancel.is_cancelled() {
                        ports.clear_active(&request.path);
                        continue;
                    }
                    spawn_job(&mut jobs, &ports, request);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        if stop.load(Ordering::Relaxed) {
            service_cancel.cancel();
            drain_pending(&request_rx, &ports);
        }
        for handle in jobs {
            if let Err(panic) = handle.join() {
                tracing::error!("A scan root job panicked: {panic:?}");
            }
        }
    }
}

/// Start one root job thread. The budget, not a fixed worker count, bounds
/// how much of the job's walk/read work runs at once.
fn spawn_job(jobs: &mut Vec<JoinHandle<()>>, ports: &Arc<ScanPorts>, request: ScanRequest) {
    let path = request.path.clone();
    let trigger = request.trigger;
    let job_ports = Arc::clone(ports);
    match thread::Builder::new()
        .name("library-scan-root".to_string())
        .spawn(move || {
            // Dedicated background root job: record the live profile's OS
            // scheduling class at start; walk chunks and read workers
            // re-evaluate it as each chunk or work item starts.
            let _ = job_ports.budget.refresh_thread_qos(None);
            run_scan_job(&job_ports, request);
        }) {
        Ok(handle) => jobs.push(handle),
        Err(error) => {
            tracing::error!("Failed to spawn a scan job for {:?}: {error}", path);
            ports.settle(
                &path,
                Some(ScanOutcome::Failed {
                    path: path.clone(),
                    reason: format!("Failed to start scan job: {error}"),
                    trigger,
                }),
            );
        }
    }
}

/// Reap finished root job threads so long-lived service state stays bounded.
fn reap_finished(jobs: &mut Vec<JoinHandle<()>>) {
    let mut index = 0;
    while index < jobs.len() {
        if jobs[index].is_finished() {
            let handle = jobs.swap_remove(index);
            if let Err(panic) = handle.join() {
                tracing::error!("A scan root job panicked: {panic:?}");
            }
        } else {
            index += 1;
        }
    }
}

/// Clear active reservations for requests still queued when the coordinator
/// stops; they will never start.
fn drain_pending(request_rx: &Receiver<ScanRequest>, ports: &ScanPorts) {
    while let Ok(request) = request_rx.try_recv() {
        ports.clear_active(&request.path);
    }
}

/// Run one root job and publish its settled outcome. A panic in one root's
/// job is contained so it cannot strand that root's active reservation or
/// take down sibling roots.
fn run_scan_job(ports: &ScanPorts, request: ScanRequest) {
    let path = request.path.clone();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        scan_job(ports, request);
    }));
    if result.is_err() {
        tracing::error!("Scan job for {:?} panicked", path);
        ports.clear_active(&path);
    }
}

/// The entire Library Scan flow for one root request, collapsed into the
/// outcomes it publishes.
fn scan_job(ports: &ScanPorts, request: ScanRequest) {
    let ScanRequest {
        path,
        trigger,
        cancel,
    } = request;
    let end = if cancel.is_cancelled() {
        ScanEnd::Cancelled
    } else {
        ports.scan_directory(&path, &cancel)
    };

    match end {
        ScanEnd::Completed { files, errors } => {
            if cancel.is_cancelled() {
                tracing::info!("Scan of {:?} cancelled", path);
                ports.clear_active(&path);
                return;
            }
            // A completed full scan records its summary (design-handoff
            // issues 05 and 12) so the Settings Library pane can answer
            // "when did I last scan, and what did it see". The batches
            // are already committed, so a record failure only warns: it
            // must not turn a landed scan into a reported failure.
            let summary = FullScanSummary {
                at: SystemTime::now(),
                files,
                errors,
            };
            let summary_result = ports
                .mutations
                .lock_or_recover()
                .record_full_scan_completed(summary);
            if let Err(e) = summary_result {
                tracing::warn!("Failed to record the last-scan summary: {e}");
            }
            // Stamped only here, on the completed branch: a cancelled or
            // failed scan leaves the store behind so the next scan
            // finishes the re-read. Before `Complete` publishes, so an
            // observer of the outcome never sees a lagging version for a
            // scan that already earned the stamp.
            let stamp_result = ports
                .mutations
                .lock_or_recover()
                .stamp_metadata_version(METADATA_VERSION);
            if let Err(e) = stamp_result {
                tracing::warn!("Failed to stamp the metadata version: {e}");
            }
            ports.settle(
                &path,
                Some(ScanOutcome::Complete {
                    path: path.clone(),
                    total_files: files,
                    trigger,
                }),
            );
        }
        ScanEnd::Cancelled => {
            // Cancellation is not failure: committed batches survive
            // (durability is per batch) and no Complete is published.
            tracing::info!("Scan of {:?} cancelled", path);
            ports.clear_active(&path);
        }
        ScanEnd::Failed(reason) => {
            ports.settle(
                &path,
                Some(ScanOutcome::Failed {
                    path: path.clone(),
                    reason,
                    trigger,
                }),
            );
        }
    }
}

impl ScanPorts {
    /// Remove `path` from the active set.
    fn clear_active(&self, path: &Path) {
        self.active.lock_or_recover().remove(path);
    }

    /// Clear `path`'s active reservation and publish a settled outcome while
    /// holding the active lock, so once the outcome is observable through
    /// [`Scans::poll`] the path is already free for a follow-up request.
    fn settle(&self, path: &Path, outcome: Option<ScanOutcome>) {
        let mut active = self.active.lock_or_recover();
        active.remove(path);
        if let Some(outcome) = outcome {
            let _ = self.outcome_tx.send(outcome);
        }
    }

    /// Walk the root, rechecking availability and cancellation around the
    /// walk. Each directory-walk chunk acquires and drops its own background
    /// permit inside the walk closure through the shared budget; no permit
    /// is held across the whole root walk. A cancelled or stopped wait
    /// inside the walk ends it with a partial (or empty) list, which the
    /// root token check turns into a cancelled scan.
    fn walk_root(&self, path: &Path, cancel: &CancelToken) -> Result<Vec<PathBuf>, ScanEnd> {
        if cancel.is_cancelled() {
            return Err(ScanEnd::Cancelled);
        }
        if !self.root_available.is_path_available(path) {
            return Err(ScanEnd::Failed(format!(
                "Library Path unavailable: {}",
                path.display()
            )));
        }
        let files = (self.walk)(path, cancel, &self.budget);
        if cancel.is_cancelled() {
            return Err(ScanEnd::Cancelled);
        }
        Ok(files)
    }

    /// Walk one directory and commit its fresh tracks in ~10-track durable
    /// batches. Every batch commits to the Application Store as ONE durable
    /// transaction first — an interrupted scan keeps all committed batches —
    /// and the mutation adapter bumps the session generation so Session
    /// Projections refetch. Metadata reads run through
    /// [`run_ordered_parallel`] under the shared budget; each read releases
    /// its permit before its result reaches this committing side, and the
    /// results are delivered in file order so batches commit serially per
    /// root in file order. Returns the total discovered file count plus how
    /// many of those could not be indexed (design-handoff issue 12).
    #[allow(clippy::too_many_lines)]
    fn scan_directory(&self, path: &Path, cancel: &CancelToken) -> ScanEnd {
        let files = match self.walk_root(path, cancel) {
            Ok(files) => files,
            Err(end) => return end,
        };
        if cancel.is_cancelled() {
            return ScanEnd::Cancelled;
        }
        let total = files.len();
        let mut errors = 0usize;

        // Whether this store's metadata was written under the shape the binary
        // reads. A store behind the binary re-reads every known path for one
        // scan so a descriptive tag added since its last full scan (a
        // composer, say) reaches a library indexed before that column
        // existed; the completed scan stamps the version forward, which is
        // what bounds the re-read. Read ONCE here, never per path — the filter
        // already costs one indexed lookup per file, and a row fetch per batch
        // would be a regression on a large library.
        let version = self.queries.lock_or_recover().metadata_version();
        let metadata_is_current = match version {
            Ok(version) => version >= METADATA_VERSION,
            Err(e) => {
                // Fail the same way the per-path check below does: re-read.
                // An unanswerable version is not evidence the store is current.
                tracing::warn!("Metadata version check failed: {e}");
                false
            }
        };

        let mut processed = 0usize;
        for window in files.chunks(READ_WINDOW) {
            if cancel.is_cancelled() {
                return ScanEnd::Cancelled;
            }

            // Skip paths the store already knows so rescans don't re-read
            // unchanged metadata. One batched primary-key lookup per window
            // keeps the SQLite round trip off the per-file path. That saving
            // is only safe while the store is current; see
            // `metadata_is_current` above.
            let fresh_indices: Vec<usize> = if metadata_is_current {
                let ids: Vec<TrackId> =
                    window.iter().map(|path| TrackId::from_path(path)).collect();
                let known = self.queries.lock_or_recover().existing_track_ids(&ids);
                match known {
                    Ok(known) => ids
                        .iter()
                        .enumerate()
                        .filter_map(|(index, id)| (!known.contains(id)).then_some(index))
                        .collect(),
                    Err(e) => {
                        // Fail open: when the check fails, scan the paths
                        // anyway — the store upsert is idempotent and
                        // preserves play history.
                        tracing::warn!("Freshness check failed for scan window: {e}");
                        (0..window.len()).collect()
                    }
                }
            } else {
                (0..window.len()).collect()
            };
            if cancel.is_cancelled() {
                return ScanEnd::Cancelled;
            }
            let mut fresh_iter = fresh_indices.into_iter().peekable();
            let mut chunk_start = 0usize;

            for chunk in window.chunks(SCAN_BATCH_SIZE) {
                if cancel.is_cancelled() {
                    return ScanEnd::Cancelled;
                }
                let chunk_end = chunk_start + chunk.len();
                let mut fresh_items = Vec::new();
                while let Some(&index) = fresh_iter.peek() {
                    if index >= chunk_end {
                        break;
                    }
                    fresh_iter.next();
                    fresh_items.push(index);
                }

                let results: Vec<Option<ReadTrack>> = if fresh_items.is_empty() {
                    Vec::new()
                } else {
                    // Out-of-order read completions are re-ordered by the
                    // runner before they reach these slots, so this root's
                    // batch is assembled and committed in file order. The
                    // runner checks the root token before and after each
                    // permit acquisition and drops the permit before sending
                    // a result.
                    let mut slots: Vec<Option<Option<ReadTrack>>> =
                        (0..fresh_items.len()).map(|_| None).collect();
                    let run = run_ordered_parallel(
                        &fresh_items,
                        &self.budget,
                        cancel,
                        &mut slots,
                        |window_index| {
                            read_track(window[*window_index].clone(), self.reader.as_ref())
                        },
                        |slots, index, result| {
                            slots[index] = Some(result);
                            RunControl::Continue
                        },
                        |_, _| RunControl::Continue,
                    );
                    if run.cancelled || cancel.is_cancelled() || run.completed != slots.len() {
                        // A cancelled read aborts this root at the batch
                        // boundary: nothing from the in-flight batch commits
                        // or reports Progress, and no Complete is invented.
                        return ScanEnd::Cancelled;
                    }
                    slots
                        .into_iter()
                        .map(|slot| slot.expect("completed run delivers every result"))
                        .collect()
                };

                let mut tracks = Vec::with_capacity(results.len());
                for result in results {
                    match result {
                        Some(read) => tracks.push(read.into_track(SystemTime::now())),
                        None => errors += 1,
                    }
                }
                if !tracks.is_empty() {
                    // Recheck the root's current availability before every
                    // durable batch: a volume lost mid-scan (or replaced at
                    // the same mount) aborts here, so no late batch can commit
                    // against a changed mount or stale identity.
                    if !self.root_available.is_path_available(path) {
                        return ScanEnd::Failed(format!(
                            "Library Path became unavailable during scan: {}",
                            path.display()
                        ));
                    }
                    // A failed commit aborts this root and surfaces as a
                    // `Failed` outcome — never a silent success behind a later
                    // Complete.
                    let commit = self.mutations.lock_or_recover().apply_scan_batch(&tracks);
                    if let Err(e) = commit {
                        tracing::error!("Scan batch failed to commit: {e}");
                        return ScanEnd::Failed(e.to_string());
                    }
                }
                processed += chunk.len();
                let _ = self.outcome_tx.send(ScanOutcome::Progress {
                    path: path.to_path_buf(),
                    files_found: processed.min(total),
                });
                chunk_start = chunk_end;
            }
        }

        // Even with nothing left to commit, never report a successful scan
        // once the root has vanished: the last batch or an empty directory
        // must not complete after an unplug. Cancellation is not failure
        // either: it ends the root silently.
        if cancel.is_cancelled() {
            return ScanEnd::Cancelled;
        }
        if !self.root_available.is_path_available(path) {
            return ScanEnd::Failed(format!(
                "Library Path became unavailable during scan: {}",
                path.display()
            ));
        }
        if cancel.is_cancelled() {
            return ScanEnd::Cancelled;
        }
        ScanEnd::Completed {
            files: total,
            errors,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::errors::LibraryError;
    use crate::app::store::{
        FullScanSummary, LibraryMutationStore, SmartPlaylistTree, StoreError, TagEditCommit,
    };
    use crate::app::traits::{AudioFormatInfo, MetadataReader, ReplayGainTags, TagEdit};
    use crate::domain::CoverSource;
    use crate::test_support::{AlwaysAvailable, FnRootAvailability};
    use riff_load_balancer::app::work_budget::WorkBudget;
    use riff_load_balancer::domain::load::{LoadProfile, LoadSample};
    use riff_load_balancer::infra::ports::ThreadQosClass;
    use riff_load_balancer::test_support::RecordingThreadQos;
    use riff_persistence::test_support::StubLibraryMutationStore;
    use riff_persistence::track::{Track, TrackId, TrackMetadata};
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    struct MockReader;
    impl MetadataReader for MockReader {
        fn read_all(
            &self,
            _path: &Path,
        ) -> Result<(TrackMetadata, Duration, CoverSource, AudioFormatInfo), LibraryError> {
            Ok((
                TrackMetadata::default(),
                Duration::from_mins(3),
                CoverSource::None,
                AudioFormatInfo {
                    sample_rate: 44100,
                    channels: 2,
                },
            ))
        }

        fn read_cover_source(&self, _path: &Path) -> Result<CoverSource, LibraryError> {
            Ok(CoverSource::None)
        }
    }

    /// The stub queries: every read answers empty; `get_track` resolves
    /// exactly the paths in `known` — the freshness filter's behavior under
    /// test. The shared no-op double carries the other thirty reads.
    fn stub_queries(
        known: Arc<Mutex<HashSet<PathBuf>>>,
    ) -> riff_persistence::test_support::StubLibraryQueryStore {
        riff_persistence::test_support::StubLibraryQueryStore::new(move |id| {
            known
                .lock()
                .unwrap()
                .contains(&PathBuf::from(&id.0))
                .then(|| {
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

    #[allow(
        clippy::type_complexity,
        reason = "mirrors the walk-closure parameter type of ScanService::new"
    )]
    fn make_walk() -> Box<dyn Fn(&Path, &CancelToken, &WorkBudget) -> Vec<PathBuf> + Send + Sync> {
        Box::new(
            |_path: &Path, _cancel: &CancelToken, _budget: &WorkBudget| {
                vec![PathBuf::from("track1.flac"), PathBuf::from("track2.flac")]
            },
        )
    }

    #[test]
    fn scan_service_requests_scan() {
        let (service, _worker) = ScanService::new(
            Box::new(MockReader),
            Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
            Box::new(StubLibraryMutationStore::default()),
            Arc::new(AlwaysAvailable),
            CancelToken::new(),
            WorkBudget::default(),
            Arc::new(AtomicBool::new(false)),
            make_walk(),
        );
        let path = PathBuf::from("/music");
        service.request(path.clone());
        assert!(service.is_scanning(&path));
    }

    #[test]
    fn scan_service_cancel_clears_active() {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let (service, worker) = ScanService::new(
            Box::new(MockReader),
            Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
            Box::new(StubLibraryMutationStore::default()),
            Arc::new(AlwaysAvailable),
            CancelToken::new(),
            WorkBudget::default(),
            stop_worker,
            make_walk(),
        );
        let path = PathBuf::from("/music");
        service.request(path.clone());
        assert!(service.is_scanning(&path));
        service.cancel();
        let handle = std::thread::spawn(move || worker.run());
        let start = std::time::Instant::now();
        while service.is_scanning(&path) && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(2));
        }
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("scan worker joins");
        assert!(
            !service.is_scanning(&path),
            "a root cancelled before it starts clears its active reservation"
        );
        assert!(
            service.poll().is_empty(),
            "a root cancelled before it starts publishes nothing"
        );
    }

    #[test]
    fn scan_outcomes_keep_the_request_trigger() {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let (service, worker) = ScanService::new(
            Box::new(MockReader),
            Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
            Box::new(StubLibraryMutationStore::default()),
            Arc::new(AlwaysAvailable),
            CancelToken::new(),
            WorkBudget::default(),
            stop_worker,
            make_walk(),
        );
        let handle = std::thread::spawn(move || worker.run());
        let manual = PathBuf::from("manual");
        let automatic = PathBuf::from("automatic");
        service.request_manual(manual.clone());
        service.request(automatic.clone());

        let start = std::time::Instant::now();
        let mut outcomes = Vec::new();
        while start.elapsed() < Duration::from_secs(5) {
            outcomes.extend(service.poll());
            if outcomes
                .iter()
                .filter(|outcome| matches!(outcome, ScanOutcome::Complete { .. }))
                .count()
                == 2
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }

        stop.store(true, Ordering::Relaxed);
        handle.join().expect("scan worker joins");

        let completions: HashMap<PathBuf, (ScanTrigger, usize)> = outcomes
            .iter()
            .filter_map(|outcome| match outcome {
                ScanOutcome::Complete {
                    path,
                    total_files,
                    trigger,
                } => Some((path.clone(), (*trigger, *total_files))),
                _ => None,
            })
            .collect();
        assert_eq!(
            completions.get(&manual),
            Some(&(ScanTrigger::Manual, 2)),
            "the root carries its own trigger into its outcome: {outcomes:?}"
        );
        assert_eq!(
            completions.get(&automatic),
            Some(&(ScanTrigger::Automatic, 2)),
            "the root carries its own trigger into its outcome: {outcomes:?}"
        );
    }

    fn gate_for(gate: &Arc<AtomicBool>) -> Arc<dyn RootAvailability> {
        let gate = Arc::clone(gate);
        Arc::new(FnRootAvailability::new(move |_path: &Path| {
            gate.load(Ordering::SeqCst)
        }))
    }

    #[test]
    fn unavailable_manual_request_reports_failed_without_queueing_or_walking() {
        let gate = Arc::new(AtomicBool::new(false));
        let walked = Arc::new(AtomicUsize::new(0));
        let walked_in_walk = Arc::clone(&walked);
        let (service, _worker) = ScanService::new(
            Box::new(MockReader),
            Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
            Box::new(StubLibraryMutationStore::default()),
            gate_for(&gate),
            CancelToken::new(),
            WorkBudget::default(),
            Arc::new(AtomicBool::new(false)),
            move |_path, _cancel, _budget| {
                walked_in_walk.fetch_add(1, Ordering::SeqCst);
                Vec::new()
            },
        );
        let path = PathBuf::from("/music/offline");

        service.request_manual(path.clone());

        assert!(!service.is_scanning(&path), "no active scan is reserved");
        assert_eq!(
            service.poll(),
            vec![ScanOutcome::Failed {
                path: path.clone(),
                reason: "Library Path unavailable: /music/offline".to_string(),
                trigger: ScanTrigger::Manual,
            }],
            "a manual request gets a clear immediate failure"
        );
        assert_eq!(
            walked.load(Ordering::SeqCst),
            0,
            "the walk never runs for an unavailable root"
        );
    }

    #[test]
    fn unavailable_automatic_request_is_skipped_silently() {
        let gate = Arc::new(AtomicBool::new(false));
        let walked = Arc::new(AtomicUsize::new(0));
        let walked_in_walk = Arc::clone(&walked);
        let (service, _worker) = ScanService::new(
            Box::new(MockReader),
            Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
            Box::new(StubLibraryMutationStore::default()),
            gate_for(&gate),
            CancelToken::new(),
            WorkBudget::default(),
            Arc::new(AtomicBool::new(false)),
            move |_path, _cancel, _budget| {
                walked_in_walk.fetch_add(1, Ordering::SeqCst);
                Vec::new()
            },
        );
        let path = PathBuf::from("/music/offline");

        service.request(path.clone());

        assert!(!service.is_scanning(&path));
        assert!(
            service.poll().is_empty(),
            "watcher follow-ups for an unavailable root stay silent"
        );
        assert_eq!(walked.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn root_unavailable_before_worker_starts_fails_without_walking() {
        let gate = Arc::new(AtomicBool::new(true));
        let walked = Arc::new(AtomicUsize::new(0));
        let walked_in_walk = Arc::clone(&walked);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let (service, worker) = ScanService::new(
            Box::new(MockReader),
            Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
            Box::new(StubLibraryMutationStore::default()),
            gate_for(&gate),
            CancelToken::new(),
            WorkBudget::default(),
            stop_worker,
            move |_path, _cancel, _budget| {
                walked_in_walk.fetch_add(1, Ordering::SeqCst);
                vec![PathBuf::from("/music/offline/track.flac")]
            },
        );
        let path = PathBuf::from("/music/offline");
        service.request(path.clone());
        assert!(service.is_scanning(&path));
        gate.store(false, Ordering::SeqCst);
        let handle = std::thread::spawn(move || worker.run());

        let start = std::time::Instant::now();
        let mut outcomes = Vec::new();
        while start.elapsed() < Duration::from_secs(5) {
            outcomes.extend(service.poll());
            if outcomes
                .iter()
                .any(|outcome| matches!(outcome, ScanOutcome::Failed { .. }))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("scan worker joins");

        assert_eq!(walked.load(Ordering::SeqCst), 0, "no walk starts");
        assert_eq!(
            outcomes,
            vec![ScanOutcome::Failed {
                path,
                reason: "Library Path unavailable: /music/offline".to_string(),
                trigger: ScanTrigger::Automatic,
            }]
        );
        assert_eq!(
            service.poll(),
            [] as [crate::app::scan_service::ScanOutcome; 0]
        );
    }

    #[test]
    fn empty_walk_after_root_disappears_fails_not_completes() {
        let gate = Arc::new(AtomicBool::new(true));
        let walked = Arc::new(AtomicUsize::new(0));
        let walked_in_walk = Arc::clone(&walked);
        let walk_gate = Arc::clone(&gate);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let (service, worker) = ScanService::new(
            Box::new(MockReader),
            Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
            Box::new(StubLibraryMutationStore::default()),
            gate_for(&gate),
            CancelToken::new(),
            WorkBudget::default(),
            stop_worker,
            move |_path, _cancel, _budget| {
                walked_in_walk.fetch_add(1, Ordering::SeqCst);
                walk_gate.store(false, Ordering::SeqCst);
                Vec::new()
            },
        );
        let path = PathBuf::from("/music/disappearing");
        let handle = std::thread::spawn(move || worker.run());
        service.request(path.clone());

        let start = std::time::Instant::now();
        let mut outcomes = Vec::new();
        while start.elapsed() < Duration::from_secs(5) {
            outcomes.extend(service.poll());
            if outcomes
                .iter()
                .any(|outcome| matches!(outcome, ScanOutcome::Failed { .. }))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("scan worker joins");

        assert_eq!(walked.load(Ordering::SeqCst), 1, "the walk ran once");
        assert_eq!(
            outcomes,
            vec![ScanOutcome::Failed {
                path,
                reason: "Library Path became unavailable during scan: /music/disappearing"
                    .to_string(),
                trigger: ScanTrigger::Automatic,
            }],
            "an empty walk after an unplug fails instead of completing as zero files"
        );
    }

    struct FlipReader {
        calls: Arc<AtomicUsize>,
        flip_at: usize,
        gate: Arc<AtomicBool>,
    }

    impl MetadataReader for FlipReader {
        fn read_all(
            &self,
            _path: &Path,
        ) -> Result<(TrackMetadata, Duration, CoverSource, AudioFormatInfo), LibraryError> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if call == self.flip_at {
                self.gate.store(false, Ordering::SeqCst);
            }
            Ok((
                TrackMetadata::default(),
                Duration::from_secs(180),
                CoverSource::None,
                AudioFormatInfo {
                    sample_rate: 44_100,
                    channels: 2,
                },
            ))
        }

        fn read_cover_source(&self, _path: &Path) -> Result<CoverSource, LibraryError> {
            Ok(CoverSource::None)
        }
    }

    /// Records every scan batch handed to `apply_scan_batch` and delegates the
    /// other writes as no-ops, so a test can prove a late batch never lands
    /// and inspect the exact file order of each committed batch.
    struct RecordingScanMutations {
        batches: Arc<Mutex<Vec<Vec<PathBuf>>>>,
    }

    impl LibraryMutationStore for RecordingScanMutations {
        fn apply_scan_batch(&mut self, tracks: &[Track]) -> Result<usize, StoreError> {
            self.batches
                .lock()
                .unwrap()
                .push(tracks.iter().map(|track| track.file_path.clone()).collect());
            Ok(tracks.len())
        }

        fn record_track_played(
            &mut self,
            _id: &TrackId,
            _played_at: std::time::SystemTime,
        ) -> Result<bool, StoreError> {
            Ok(false)
        }

        fn set_track_favorite(
            &mut self,
            _id: &TrackId,
            _favorite: bool,
        ) -> Result<bool, StoreError> {
            Ok(false)
        }

        fn apply_tag_edit(
            &mut self,
            _id: &TrackId,
            _edit: &TagEdit,
            _replaygain: &ReplayGainTags,
        ) -> Result<TagEditCommit, StoreError> {
            Ok(TagEditCommit::Unchanged)
        }

        fn apply_replaygain_batch(&mut self, _tracks: &[Track]) -> Result<usize, StoreError> {
            Ok(0)
        }

        fn recompute_track_path_keys(
            &mut self,
            _policy: riff_persistence::path_identity::PathIdentityPolicy,
        ) -> Result<usize, StoreError> {
            Ok(0)
        }

        fn rebuild_track_path_keys(&mut self) -> Result<usize, StoreError> {
            Ok(0)
        }

        fn remove_library_path(&mut self, _root: &Path) -> Result<usize, StoreError> {
            Ok(0)
        }

        fn clear_library(&mut self) -> Result<usize, StoreError> {
            Ok(0)
        }

        fn record_full_scan_completed(
            &mut self,
            _summary: FullScanSummary,
        ) -> Result<(), StoreError> {
            Ok(())
        }

        fn stamp_metadata_version(&mut self, _version: u32) -> Result<(), StoreError> {
            Ok(())
        }

        fn save_smart_playlist(
            &mut self,
            _id: Option<&riff_persistence::playlist::PlaylistId>,
            _name: &str,
            _tree: &SmartPlaylistTree,
        ) -> Result<riff_persistence::playlist::PlaylistId, StoreError> {
            Ok(riff_persistence::playlist::PlaylistId(String::new()))
        }

        fn rename_smart_playlist(
            &mut self,
            _id: &riff_persistence::playlist::PlaylistId,
            _new_name: &str,
        ) -> Result<bool, StoreError> {
            Ok(false)
        }

        fn delete_smart_playlist(
            &mut self,
            _id: &riff_persistence::playlist::PlaylistId,
        ) -> Result<bool, StoreError> {
            Ok(false)
        }

        fn duplicate_smart_playlist(
            &mut self,
            _id: &riff_persistence::playlist::PlaylistId,
        ) -> Result<Option<riff_persistence::playlist::PlaylistId>, StoreError> {
            Ok(None)
        }
    }

    #[test]
    fn root_lost_mid_scan_keeps_committed_batches_and_prevents_the_next_commit() {
        let gate = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let batches = Arc::new(Mutex::new(Vec::new()));
        let files: Vec<PathBuf> = (0..25)
            .map(|index| PathBuf::from(format!("/music/mid/track_{index}.flac")))
            .collect();
        let walked = files.clone();
        let (service, worker) = ScanService::new(
            Box::new(FlipReader {
                calls: Arc::new(AtomicUsize::new(0)),
                flip_at: 11,
                gate: Arc::clone(&gate),
            }),
            Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
            Box::new(RecordingScanMutations {
                batches: Arc::clone(&batches),
            }),
            gate_for(&gate),
            CancelToken::new(),
            WorkBudget::default(),
            stop_worker,
            move |_path, _cancel, _budget| walked.clone(),
        );
        let path = PathBuf::from("/music/mid");
        let handle = std::thread::spawn(move || worker.run());
        service.request(path.clone());

        let start = std::time::Instant::now();
        let mut outcomes = Vec::new();
        while start.elapsed() < Duration::from_secs(5) {
            outcomes.extend(service.poll());
            if outcomes
                .iter()
                .any(|outcome| matches!(outcome, ScanOutcome::Failed { .. }))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("scan worker joins");

        let recorded = batches.lock().unwrap();
        assert_eq!(
            recorded.iter().map(Vec::len).collect::<Vec<_>>(),
            vec![10],
            "only the first batch commits; the second batch never lands"
        );
        assert_eq!(
            recorded[0],
            files[..10],
            "the committed batch carries the first ten files in file order"
        );
        drop(recorded);
        assert_eq!(
            outcomes,
            vec![
                ScanOutcome::Progress {
                    path: path.clone(),
                    files_found: 10,
                },
                ScanOutcome::Failed {
                    path: path.clone(),
                    reason: "Library Path became unavailable during scan: /music/mid".to_string(),
                    trigger: ScanTrigger::Automatic,
                },
            ],
            "the scan fails clearly after the committed batch"
        );
        assert!(!service.is_scanning(&path));
    }

    // --- Multi-root coordination, budget, and per-root cancellation ---------

    const TEST_TIMEOUT: Duration = Duration::from_secs(5);
    const NEGATIVE_WINDOW: Duration = Duration::from_millis(100);

    /// A closable gate shared by gated readers and walks. The bounded wait
    /// keeps a broken test failing an assertion instead of wedging CI.
    struct Gate {
        open: Mutex<bool>,
        changed: Condvar,
    }

    impl Gate {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                open: Mutex::new(false),
                changed: Condvar::new(),
            })
        }

        fn open(&self) {
            *self.open.lock().unwrap() = true;
            self.changed.notify_all();
        }

        fn wait(&self) {
            let mut open = self.open.lock().unwrap();
            while !*open {
                let (guard, timeout) = self.changed.wait_timeout(open, TEST_TIMEOUT).unwrap();
                open = guard;
                if timeout.timed_out() {
                    return;
                }
            }
        }
    }

    fn canned_metadata() -> (TrackMetadata, Duration, CoverSource, AudioFormatInfo) {
        (
            TrackMetadata::default(),
            Duration::from_secs(180),
            CoverSource::None,
            AudioFormatInfo {
                sample_rate: 44_100,
                channels: 2,
            },
        )
    }

    /// Reader that blocks all reads (or reads under one path prefix) until the
    /// gate opens, while recording how many reads are in flight.
    struct GatedReader {
        gate: Arc<Gate>,
        block_prefix: Option<PathBuf>,
        started: Arc<AtomicUsize>,
        active: Arc<AtomicUsize>,
        max_active: Arc<AtomicUsize>,
    }

    impl MetadataReader for GatedReader {
        fn read_all(
            &self,
            path: &Path,
        ) -> Result<(TrackMetadata, Duration, CoverSource, AudioFormatInfo), LibraryError> {
            let blocks = self
                .block_prefix
                .as_ref()
                .is_none_or(|prefix| path.starts_with(prefix));
            if blocks {
                self.started.fetch_add(1, Ordering::SeqCst);
                let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                self.max_active.fetch_max(active, Ordering::SeqCst);
                self.gate.wait();
                self.active.fetch_sub(1, Ordering::SeqCst);
            }
            Ok(canned_metadata())
        }

        fn read_cover_source(&self, _path: &Path) -> Result<CoverSource, LibraryError> {
            Ok(CoverSource::None)
        }
    }

    /// Reader barrier for the two-permit concurrency test: blocks until two
    /// reads are in flight at once, then opens the gate.
    struct OverlapReader {
        gate: Arc<Gate>,
        started: Arc<AtomicUsize>,
        active: Arc<AtomicUsize>,
        max_active: Arc<AtomicUsize>,
        reached: Arc<AtomicBool>,
    }

    impl MetadataReader for OverlapReader {
        fn read_all(
            &self,
            _path: &Path,
        ) -> Result<(TrackMetadata, Duration, CoverSource, AudioFormatInfo), LibraryError> {
            self.started.fetch_add(1, Ordering::SeqCst);
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_active.fetch_max(active, Ordering::SeqCst);
            if active >= 2 {
                self.reached.store(true, Ordering::SeqCst);
                self.gate.open();
            }
            self.gate.wait();
            self.active.fetch_sub(1, Ordering::SeqCst);
            Ok(canned_metadata())
        }

        fn read_cover_source(&self, _path: &Path) -> Result<CoverSource, LibraryError> {
            Ok(CoverSource::None)
        }
    }

    /// Reader that blocks only one named file, leaving every other read
    /// running, so a per-root cancel can be observed against a live sibling.
    struct BlockingPathReader {
        blocked: PathBuf,
        gate: Arc<Gate>,
        blocked_started: Arc<AtomicUsize>,
    }

    impl MetadataReader for BlockingPathReader {
        fn read_all(
            &self,
            path: &Path,
        ) -> Result<(TrackMetadata, Duration, CoverSource, AudioFormatInfo), LibraryError> {
            if path == self.blocked {
                self.blocked_started.fetch_add(1, Ordering::SeqCst);
                self.gate.wait();
            }
            Ok(canned_metadata())
        }

        fn read_cover_source(&self, _path: &Path) -> Result<CoverSource, LibraryError> {
            Ok(CoverSource::None)
        }
    }

    /// Reader whose even-numbered files wait for their odd partner to finish
    /// first, so a batch's reads complete out of order.
    struct ReversePairReader {
        done: Arc<(Mutex<HashSet<PathBuf>>, Condvar)>,
        reordered: Arc<AtomicBool>,
    }

    impl MetadataReader for ReversePairReader {
        fn read_all(
            &self,
            path: &Path,
        ) -> Result<(TrackMetadata, Duration, CoverSource, AudioFormatInfo), LibraryError> {
            let index: usize = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.strip_prefix("track_"))
                .and_then(|digits| digits.parse().ok())
                .expect("track_NN file name");
            if index % 2 == 1 {
                let (done, changed) = &*self.done;
                done.lock().unwrap().insert(path.to_path_buf());
                changed.notify_all();
            } else {
                let odd = path.with_file_name(format!("track_{:02}.flac", index + 1));
                let (done, changed) = &*self.done;
                let guard = done.lock().unwrap();
                let (guard, _) = changed
                    .wait_timeout_while(guard, TEST_TIMEOUT, |done| !done.contains(&odd))
                    .unwrap();
                if guard.contains(&odd) {
                    self.reordered.store(true, Ordering::SeqCst);
                }
            }
            Ok(canned_metadata())
        }

        fn read_cover_source(&self, _path: &Path) -> Result<CoverSource, LibraryError> {
            Ok(CoverSource::None)
        }
    }

    /// Reader that lets the first `gated_after` reads pass and blocks every
    /// later read until the gate opens.
    struct BlockAfterReader {
        gated_after: usize,
        served: Arc<AtomicUsize>,
        gate: Arc<Gate>,
    }

    impl MetadataReader for BlockAfterReader {
        fn read_all(
            &self,
            _path: &Path,
        ) -> Result<(TrackMetadata, Duration, CoverSource, AudioFormatInfo), LibraryError> {
            let call = self.served.fetch_add(1, Ordering::SeqCst) + 1;
            if call > self.gated_after {
                self.gate.wait();
            }
            Ok(canned_metadata())
        }

        fn read_cover_source(&self, _path: &Path) -> Result<CoverSource, LibraryError> {
            Ok(CoverSource::None)
        }
    }

    fn files_under(root: &Path, count: usize) -> Vec<PathBuf> {
        (0..count)
            .map(|index| root.join(format!("track_{index:02}.flac")))
            .collect()
    }

    fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
        let start = Instant::now();
        while !ready() {
            assert!(
                start.elapsed() < TEST_TIMEOUT,
                "timed out waiting for {what}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn collect_until(
        service: &ScanService,
        pred: impl Fn(&[ScanOutcome]) -> bool,
    ) -> Vec<ScanOutcome> {
        let start = Instant::now();
        let mut outcomes = Vec::new();
        while start.elapsed() < TEST_TIMEOUT {
            outcomes.extend(service.poll());
            if pred(&outcomes) {
                return outcomes;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("condition not met within {TEST_TIMEOUT:?}; outcomes so far: {outcomes:?}");
    }

    fn join_within(handle: std::thread::JoinHandle<()>, timeout: Duration) -> bool {
        let (done_tx, done_rx) = crossbeam_channel::unbounded::<()>();
        let joiner = std::thread::spawn(move || {
            let _ = handle.join();
            let _ = done_tx.send(());
        });
        let finished = done_rx.recv_timeout(timeout).is_ok();
        if finished {
            let _ = joiner.join();
        }
        finished
    }

    fn complete_count(outcomes: &[ScanOutcome]) -> usize {
        outcomes
            .iter()
            .filter(|outcome| matches!(outcome, ScanOutcome::Complete { .. }))
            .count()
    }

    #[test]
    fn two_roots_under_one_permit_do_not_overlap_reads_and_both_complete() {
        let gate = Gate::new();
        let started = Arc::new(AtomicUsize::new(0));
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let budget = WorkBudget::with_cores(LoadProfile::Light, 4);
        assert_eq!(budget.background_limit(), 1, "Light allows one permit");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let (service, worker) = ScanService::new(
            Box::new(GatedReader {
                gate: Arc::clone(&gate),
                block_prefix: None,
                started: Arc::clone(&started),
                active: Arc::clone(&active),
                max_active: Arc::clone(&max_active),
            }),
            Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
            Box::new(StubLibraryMutationStore::default()),
            Arc::new(AlwaysAvailable),
            CancelToken::new(),
            budget,
            stop_worker,
            |path, _cancel, _budget| vec![path.join("track_00.flac")],
        );
        let handle = std::thread::spawn(move || worker.run());
        let root_a = PathBuf::from("/music/a");
        let root_b = PathBuf::from("/music/b");
        service.request(root_a.clone());
        service.request(root_b.clone());

        wait_until("one blocked read under the single permit", || {
            started.load(Ordering::SeqCst) == 1
        });
        std::thread::sleep(NEGATIVE_WINDOW);
        assert_eq!(
            started.load(Ordering::SeqCst),
            1,
            "no second read may start while the sole background permit is held"
        );
        assert_eq!(active.load(Ordering::SeqCst), 1);

        gate.open();
        let outcomes = collect_until(&service, |outcomes| complete_count(outcomes) == 2);
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("scan coordinator joins");

        assert_eq!(
            max_active.load(Ordering::SeqCst),
            1,
            "reads from both roots never overlap under a one-permit budget"
        );
        assert_eq!(
            outcomes
                .iter()
                .filter(|outcome| matches!(outcome, ScanOutcome::Complete { .. }))
                .count(),
            2
        );
        assert!(!service.is_scanning(&root_a));
        assert!(!service.is_scanning(&root_b));
    }

    #[test]
    fn two_roots_under_two_permits_read_concurrently() {
        let gate = Gate::new();
        let started = Arc::new(AtomicUsize::new(0));
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let reached_two = Arc::new(AtomicBool::new(false));
        // Full with two logical cores grants exactly two permits; each root
        // has one file, so two active reads prove both roots overlap.
        let budget = WorkBudget::with_cores(LoadProfile::Full, 2);
        assert_eq!(budget.background_limit(), 2);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        // The reader barrier blocks until both roots' reads are in flight,
        // then opens the gate; a one-permit bug never reaches two active and
        // times out to a failed assertion.
        let (service, worker) = ScanService::new(
            Box::new(OverlapReader {
                gate: Arc::clone(&gate),
                started: Arc::clone(&started),
                active: Arc::clone(&active),
                max_active: Arc::clone(&max_active),
                reached: Arc::clone(&reached_two),
            }),
            Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
            Box::new(StubLibraryMutationStore::default()),
            Arc::new(AlwaysAvailable),
            CancelToken::new(),
            budget,
            stop_worker,
            |path, _cancel, _budget| vec![path.join("track_00.flac")],
        );
        let handle = std::thread::spawn(move || worker.run());
        let root_a = PathBuf::from("/music/a");
        let root_b = PathBuf::from("/music/b");
        service.request(root_a.clone());
        service.request(root_b.clone());

        let outcomes = collect_until(&service, |outcomes| complete_count(outcomes) == 2);
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("scan coordinator joins");

        assert!(
            reached_two.load(Ordering::SeqCst),
            "both roots must have reads in flight together under two permits"
        );
        assert_eq!(max_active.load(Ordering::SeqCst), 2);
        assert_eq!(complete_count(&outcomes), 2);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn per_root_cancel_leaves_the_sibling_running_and_keeps_committed_batches() {
        let gate = Gate::new();
        let cancel_root = PathBuf::from("/music/cancel");
        let keep_root = PathBuf::from("/music/keep");
        let cancel_files = files_under(&cancel_root, 11);
        let keep_files = files_under(&keep_root, 15);
        let blocked = cancel_files[10].clone();
        let blocked_started = Arc::new(AtomicUsize::new(0));
        let budget = WorkBudget::with_cores(LoadProfile::Full, 4);
        let batches = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let walk_cancel = cancel_root.clone();
        let walk_cancel_files = cancel_files.clone();
        let walk_keep_files = keep_files.clone();
        let (service, worker) = ScanService::new(
            Box::new(BlockingPathReader {
                blocked,
                gate: Arc::clone(&gate),
                blocked_started: Arc::clone(&blocked_started),
            }),
            Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
            Box::new(RecordingScanMutations {
                batches: Arc::clone(&batches),
            }),
            Arc::new(AlwaysAvailable),
            CancelToken::new(),
            budget,
            stop_worker,
            move |path, _cancel, _budget| {
                if path == walk_cancel {
                    walk_cancel_files.clone()
                } else {
                    walk_keep_files.clone()
                }
            },
        );
        let handle = std::thread::spawn(move || worker.run());
        service.request(cancel_root.clone());
        service.request(keep_root.clone());

        let mut outcomes = collect_until(&service, |outcomes| {
            outcomes.iter().any(|outcome| {
                matches!(
                    outcome,
                    ScanOutcome::Complete { path, .. } if path == &keep_root
                )
            }) && outcomes.iter().any(|outcome| {
                matches!(
                    outcome,
                    ScanOutcome::Progress {
                        path,
                        files_found: 10
                    } if path == &cancel_root
                )
            })
        });
        wait_until("the cancelling root's blocked read starts", || {
            blocked_started.load(Ordering::SeqCst) == 1
        });
        assert!(service.is_scanning(&cancel_root));
        assert!(!service.is_scanning(&keep_root));

        service.cancel_root(&cancel_root);
        gate.open();
        wait_until("the cancelled root clears its active state", || {
            !service.is_scanning(&cancel_root)
        });
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("scan coordinator joins");
        outcomes.extend(service.poll());

        assert!(
            !outcomes.iter().any(|outcome| matches!(
                outcome,
                ScanOutcome::Complete { path, .. } | ScanOutcome::Failed { path, .. }
                    if path == &cancel_root
            )),
            "the cancelled root publishes neither Complete nor Failed: {outcomes:?}"
        );
        assert!(outcomes.iter().any(|outcome| matches!(
            outcome,
            ScanOutcome::Complete {
                path,
                total_files: 15,
                ..
            } if path == &keep_root
        )));

        let recorded = batches.lock().unwrap();
        let cancelled_batches: Vec<&Vec<PathBuf>> = recorded
            .iter()
            .filter(|batch| batch.iter().all(|path| path.starts_with(&cancel_root)))
            .collect();
        assert_eq!(
            cancelled_batches.len(),
            1,
            "only the first cancelled-root batch committed"
        );
        assert_eq!(cancelled_batches[0].as_slice(), &cancel_files[..10]);
        let keep_batches: Vec<Vec<PathBuf>> = recorded
            .iter()
            .filter(|batch| batch.iter().all(|path| path.starts_with(&keep_root)))
            .cloned()
            .collect();
        assert_eq!(
            keep_batches,
            vec![keep_files[..10].to_vec(), keep_files[10..].to_vec()],
            "the sibling root committed every ordered batch in file order"
        );
    }

    #[test]
    fn cancel_all_cancels_every_root_and_leaves_the_service_usable() {
        let gate = Gate::new();
        let started = Arc::new(AtomicUsize::new(0));
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let budget = WorkBudget::with_cores(LoadProfile::Full, 4);
        let batches = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let (service, worker) = ScanService::new(
            Box::new(GatedReader {
                gate: Arc::clone(&gate),
                block_prefix: None,
                started: Arc::clone(&started),
                active: Arc::clone(&active),
                max_active: Arc::clone(&max_active),
            }),
            Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
            Box::new(RecordingScanMutations {
                batches: Arc::clone(&batches),
            }),
            Arc::new(AlwaysAvailable),
            CancelToken::new(),
            budget,
            stop_worker,
            |path, _cancel, _budget| vec![path.join("track_00.flac")],
        );
        let handle = std::thread::spawn(move || worker.run());
        let root_a = PathBuf::from("/music/a");
        let root_b = PathBuf::from("/music/b");
        service.request(root_a.clone());
        service.request(root_b.clone());
        wait_until("both roots reading", || started.load(Ordering::SeqCst) >= 2);
        assert!(service.is_scanning(&root_a));
        assert!(service.is_scanning(&root_b));

        service.cancel();
        gate.open();
        wait_until("both roots clear after cancel-all", || {
            !service.is_scanning(&root_a) && !service.is_scanning(&root_b)
        });
        assert!(
            service.poll().is_empty(),
            "cancel-all publishes no Progress, Complete, or Failed"
        );
        assert!(
            batches.lock().unwrap().is_empty(),
            "no batch commits from a root cancelled before its read returned"
        );

        // Cancel-all cancels every root token but not the service token, so a
        // later request still scans normally.
        let root_c = PathBuf::from("/music/c");
        service.request(root_c.clone());
        let outcomes = collect_until(&service, |outcomes| {
            outcomes.iter().any(|outcome| {
                matches!(
                    outcome,
                    ScanOutcome::Complete { path, total_files: 1, .. } if path == &root_c
                )
            })
        });
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("scan coordinator joins");
        assert_eq!(complete_count(&outcomes), 1);
        assert_eq!(
            *batches.lock().unwrap(),
            vec![vec![root_c.join("track_00.flac")]]
        );
    }

    #[test]
    fn shutdown_root_token_cascades_to_the_scan_service_and_its_roots() {
        let root_token = CancelToken::new();
        let scan_token = root_token.child();
        let budget = WorkBudget::with_cores(LoadProfile::Light, 4);
        budget.set_sample(LoadSample::new(1.0, 1.0, 1.0));
        assert_eq!(budget.background_limit(), 0);
        let walked = Arc::new(AtomicUsize::new(0));
        let walked_in_walk = Arc::clone(&walked);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let (service, worker) = ScanService::new(
            Box::new(MockReader),
            Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
            Box::new(StubLibraryMutationStore::default()),
            Arc::new(AlwaysAvailable),
            scan_token,
            budget,
            stop_worker,
            move |path, cancel, walk_budget| {
                let _permit = walk_budget
                    .acquire_background(cancel)
                    .expect("a cancelled walk waits for no permit");
                walked_in_walk.fetch_add(1, Ordering::SeqCst);
                vec![path.join("track_00.flac")]
            },
        );
        let handle = std::thread::spawn(move || worker.run());
        let root = PathBuf::from("/music/root");
        service.request(root.clone());
        wait_until("root waiting on its permit", || service.is_scanning(&root));
        std::thread::sleep(Duration::from_millis(50));
        root_token.cancel();
        wait_until("root token cascade clears the waiting root", || {
            !service.is_scanning(&root)
        });
        assert_eq!(
            service.poll(),
            [] as [crate::app::scan_service::ScanOutcome; 0]
        );
        assert_eq!(walked.load(Ordering::SeqCst), 0);
        stop.store(true, Ordering::Relaxed);
        assert!(join_within(handle, TEST_TIMEOUT), "coordinator joins");
    }

    #[test]
    fn deduplicated_request_for_an_active_root_is_dropped() {
        let walk_gate = Gate::new();
        let walk_calls = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let gate_in_walk = Arc::clone(&walk_gate);
        let calls = Arc::clone(&walk_calls);
        let (service, worker) = ScanService::new(
            Box::new(MockReader),
            Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
            Box::new(StubLibraryMutationStore::default()),
            Arc::new(AlwaysAvailable),
            CancelToken::new(),
            WorkBudget::default(),
            stop_worker,
            move |path, _cancel, _budget| {
                calls.fetch_add(1, Ordering::SeqCst);
                gate_in_walk.wait();
                vec![path.join("track_00.flac")]
            },
        );
        let handle = std::thread::spawn(move || worker.run());
        let root = PathBuf::from("/music/dedupe");
        service.request(root.clone());
        wait_until("the first walk starts", || {
            walk_calls.load(Ordering::SeqCst) == 1
        });
        assert!(service.is_scanning(&root));

        // Both an automatic watcher request and a manual repeat while the
        // root is active must be dropped at the front end.
        service.request(root.clone());
        service.request_manual(root.clone());
        assert_eq!(walk_calls.load(Ordering::SeqCst), 1);
        assert!(service.is_scanning(&root));

        walk_gate.open();
        let outcomes = collect_until(&service, |outcomes| complete_count(outcomes) == 1);
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("scan coordinator joins");
        assert_eq!(complete_count(&outcomes), 1);
        assert_eq!(walk_calls.load(Ordering::SeqCst), 1);
        assert!(!service.is_scanning(&root));
    }

    #[test]
    fn ordered_ten_track_commits_hold_file_order_when_reads_finish_out_of_order() {
        let reordered = Arc::new(AtomicBool::new(false));
        let budget = WorkBudget::with_cores(LoadProfile::Full, 12);
        assert_eq!(budget.background_limit(), 12);
        let batches = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let (service, worker) = ScanService::new(
            Box::new(ReversePairReader {
                done: Arc::new((Mutex::new(HashSet::new()), Condvar::new())),
                reordered: Arc::clone(&reordered),
            }),
            Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
            Box::new(RecordingScanMutations {
                batches: Arc::clone(&batches),
            }),
            Arc::new(AlwaysAvailable),
            CancelToken::new(),
            budget,
            stop_worker,
            |path, _cancel, _budget| files_under(path, 12),
        );
        let handle = std::thread::spawn(move || worker.run());
        let root_a = PathBuf::from("/music/a");
        let root_b = PathBuf::from("/music/b");
        service.request(root_a.clone());
        service.request(root_b.clone());
        let outcomes = collect_until(&service, |outcomes| complete_count(outcomes) == 2);
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("scan coordinator joins");

        assert_eq!(complete_count(&outcomes), 2);
        assert!(
            reordered.load(Ordering::SeqCst),
            "the pair reader must have completed odd files before even files"
        );
        let recorded = batches.lock().unwrap();
        for root in [&root_a, &root_b] {
            let expected = files_under(root, 12);
            let root_batches: Vec<Vec<PathBuf>> = recorded
                .iter()
                .filter(|batch| batch.iter().all(|path| path.starts_with(root)))
                .cloned()
                .collect();
            assert_eq!(
                root_batches,
                vec![expected[..10].to_vec(), expected[10..].to_vec()],
                "each root commits ordered 10-Track batches in file order"
            );
        }
    }

    #[test]
    fn committed_batches_survive_cancel_and_the_next_scan_finishes() {
        let gate = Gate::new();
        let root = PathBuf::from("/music/durable");
        let files = files_under(&root, 25);
        let batches = Arc::new(Mutex::new(Vec::new()));
        let budget = WorkBudget::with_cores(LoadProfile::Full, 4);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let walked = files.clone();
        let (service, worker) = ScanService::new(
            Box::new(BlockAfterReader {
                gated_after: 10,
                served: Arc::new(AtomicUsize::new(0)),
                gate: Arc::clone(&gate),
            }),
            Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
            Box::new(RecordingScanMutations {
                batches: Arc::clone(&batches),
            }),
            Arc::new(AlwaysAvailable),
            CancelToken::new(),
            budget,
            stop_worker,
            move |_path, _cancel, _budget| walked.clone(),
        );
        let handle = std::thread::spawn(move || worker.run());
        service.request(root.clone());
        collect_until(&service, |outcomes| {
            outcomes.iter().any(|outcome| {
                matches!(
                    outcome,
                    ScanOutcome::Progress {
                        path,
                        files_found: 10
                    } if path == &root
                )
            })
        });

        service.cancel_root(&root);
        gate.open();
        wait_until("cancelled root clears", || !service.is_scanning(&root));
        assert_eq!(
            batches.lock().unwrap().iter().map(Vec::len).sum::<usize>(),
            10,
            "the first committed batch survives cancellation and the in-flight one never lands"
        );

        // The next scan of the same root completes the job and the earlier
        // committed batch is still present in the durable history.
        service.request(root.clone());
        let outcomes = collect_until(&service, |outcomes| {
            outcomes.iter().any(|outcome| {
                matches!(
                    outcome,
                    ScanOutcome::Complete { path, total_files: 25, .. } if path == &root
                )
            })
        });
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("scan coordinator joins");
        assert_eq!(complete_count(&outcomes), 1);
        let recorded = batches.lock().unwrap();
        let unique: HashSet<PathBuf> = recorded.iter().flatten().cloned().collect();
        assert_eq!(unique.len(), 25, "the follow-up scan commits every track");
        assert_eq!(
            recorded.iter().map(Vec::len).sum::<usize>(),
            35,
            "the cancelled scan's committed batch plus the full follow-up"
        );
        assert_eq!(recorded[0], files[..10]);
    }

    #[test]
    fn permit_waits_return_promptly_on_cancel_and_stop_with_zero_permits() {
        let budget = WorkBudget::with_cores(LoadProfile::Light, 4);
        budget.set_sample(LoadSample::new(1.0, 1.0, 1.0));
        assert_eq!(
            budget.background_limit(),
            0,
            "Light + max pressure is zero permits"
        );
        let walked = Arc::new(AtomicUsize::new(0));
        let walked_in_walk = Arc::clone(&walked);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let (service, worker) = ScanService::new(
            Box::new(MockReader),
            Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
            Box::new(StubLibraryMutationStore::default()),
            Arc::new(AlwaysAvailable),
            CancelToken::new(),
            budget,
            stop_worker,
            move |path, cancel, walk_budget| {
                let _permit = walk_budget
                    .acquire_background(cancel)
                    .expect("cancelled or stopped walk waits for no permit");
                walked_in_walk.fetch_add(1, Ordering::SeqCst);
                vec![path.join("track_00.flac")]
            },
        );
        let handle = std::thread::spawn(move || worker.run());
        let root = PathBuf::from("/music/zero");
        service.request(root.clone());
        wait_until("root waiting for a permit", || service.is_scanning(&root));
        std::thread::sleep(NEGATIVE_WINDOW);
        assert_eq!(walked.load(Ordering::SeqCst), 0);

        service.cancel_root(&root);
        wait_until("cancel unblocks the permit wait promptly", || {
            !service.is_scanning(&root)
        });
        assert_eq!(
            service.poll(),
            [] as [crate::app::scan_service::ScanOutcome; 0]
        );
        assert_eq!(walked.load(Ordering::SeqCst), 0);

        let second = PathBuf::from("/music/zero-stop");
        service.request(second.clone());
        wait_until("second root waiting for a permit", || {
            service.is_scanning(&second)
        });
        std::thread::sleep(NEGATIVE_WINDOW);
        stop.store(true, Ordering::Relaxed);
        assert!(
            join_within(handle, TEST_TIMEOUT),
            "stop unblocks the permit wait and the coordinator joins promptly"
        );
        assert!(!service.is_scanning(&second));
        assert_eq!(walked.load(Ordering::SeqCst), 0);
    }

    /// Walk chunks budget from the shared `WorkBudget`: with zero background
    /// permits the walk waits at its first chunk (not finishing), and
    /// restoring the permits resumes the root to Complete.
    #[test]
    fn walk_chunks_wait_for_zero_permits_and_resume_when_permits_return() {
        let budget = WorkBudget::with_cores(LoadProfile::Light, 4);
        budget.set_sample(LoadSample::new(1.0, 1.0, 1.0));
        assert_eq!(budget.background_limit(), 0, "zero background permits");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let walk_budget = budget.clone();
        let (service, worker) = ScanService::new(
            Box::new(MockReader),
            Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
            Box::new(StubLibraryMutationStore::default()),
            Arc::new(AlwaysAvailable),
            CancelToken::new(),
            budget.clone(),
            stop_worker,
            move |path, cancel, walk_budget_arg| {
                assert_eq!(
                    walk_budget_arg.background_limit(),
                    walk_budget.background_limit(),
                    "the walk receives the shared budget"
                );
                let _permit = walk_budget_arg
                    .acquire_background(cancel)
                    .expect("the chunk waits for a permit");
                vec![path.join("track_00.flac")]
            },
        );
        let handle = std::thread::spawn(move || worker.run());
        let root = PathBuf::from("/music/walk-budget");
        service.request(root.clone());
        wait_until("root waits at its walk chunk", || {
            service.is_scanning(&root)
        });
        std::thread::sleep(NEGATIVE_WINDOW);
        assert!(
            service.poll().is_empty(),
            "no progress or Complete while the walk chunk waits for zero permits"
        );

        budget.set_sample(LoadSample::ZERO);
        let outcomes = collect_until(&service, |outcomes| complete_count(outcomes) == 1);
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("scan coordinator joins");
        assert!(outcomes.iter().any(|outcome| matches!(
            outcome,
            ScanOutcome::Complete { path, total_files: 1, .. } if path == &root
        )));
    }

    /// Cancelling the root while its walk chunk waits for a permit returns
    /// promptly and publishes no Complete; stopping the worker does the same.
    #[test]
    fn walk_chunk_permit_wait_aborts_on_root_cancel_and_on_stop() {
        for stop_only in [false, true] {
            let budget = WorkBudget::with_cores(LoadProfile::Light, 4);
            budget.set_sample(LoadSample::new(1.0, 1.0, 1.0));
            assert_eq!(budget.background_limit(), 0);
            let stop = Arc::new(AtomicBool::new(false));
            let stop_worker = Arc::clone(&stop);
            let start = Instant::now();
            let (service, worker) = ScanService::new(
                Box::new(MockReader),
                Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
                Box::new(StubLibraryMutationStore::default()),
                Arc::new(AlwaysAvailable),
                CancelToken::new(),
                budget,
                stop_worker,
                move |path, cancel, walk_budget| {
                    let _permit = walk_budget
                        .acquire_background(cancel)
                        .expect("cancelled wait returns no permit");
                    vec![path.join("track_00.flac")]
                },
            );
            let handle = std::thread::spawn(move || worker.run());
            let root = PathBuf::from("/music/walk-cancel");
            service.request(root.clone());
            wait_until("root waits at its walk chunk", || {
                service.is_scanning(&root)
            });
            std::thread::sleep(NEGATIVE_WINDOW);
            if stop_only {
                stop.store(true, Ordering::Relaxed);
                wait_until("stop aborts the walk permit wait", || {
                    !service.is_scanning(&root)
                });
                assert!(
                    join_within(handle, TEST_TIMEOUT),
                    "the coordinator joins after a stop raised during a walk permit wait"
                );
            } else {
                service.cancel_root(&root);
                wait_until("root cancel aborts the walk permit wait", || {
                    !service.is_scanning(&root)
                });
                stop.store(true, Ordering::Relaxed);
                handle.join().expect("scan coordinator joins");
            }
            assert!(
                start.elapsed() < TEST_TIMEOUT,
                "the walk permit wait aborted promptly"
            );
            assert!(
                service.poll().is_empty(),
                "no Complete or Progress is invented for the aborted walk"
            );
        }
    }

    #[test]
    fn scan_root_and_read_workers_request_the_profiles_thread_qos_class() {
        let cases = [
            (LoadProfile::Light, ThreadQosClass::Background),
            (LoadProfile::Full, ThreadQosClass::Normal),
        ];
        for (profile, expected) in cases {
            let recording = Arc::new(RecordingThreadQos::new());
            let budget = WorkBudget::with_cores(profile, 2).with_thread_qos(Arc::clone(&recording));
            let stop = Arc::new(AtomicBool::new(false));
            let stop_worker = Arc::clone(&stop);
            let (service, worker) = ScanService::new(
                Box::new(MockReader),
                Box::new(stub_queries(Arc::new(Mutex::new(HashSet::new())))),
                Box::new(StubLibraryMutationStore::default()),
                Arc::new(AlwaysAvailable),
                CancelToken::new(),
                budget,
                stop_worker,
                |path, _cancel, _budget| vec![path.join("track_00.flac")],
            );
            let handle = std::thread::spawn(move || worker.run());
            let root = PathBuf::from("/music");
            service.request(root.clone());
            let outcomes = collect_until(&service, |outcomes| complete_count(outcomes) == 1);
            stop.store(true, Ordering::Relaxed);
            handle.join().expect("scan coordinator joins");
            assert!(
                matches!(outcomes.last(), Some(ScanOutcome::Complete { .. })),
                "{profile:?}: the root completes: {outcomes:?}"
            );

            let calls = recording.calls();
            assert!(
                calls.len() >= 2,
                "{profile:?}: the root job thread and its metadata read worker both request a class: {calls:?}"
            );
            assert!(
                calls.iter().all(|(_, class)| *class == expected),
                "{profile:?}: expected {expected:?}, recorded {calls:?}"
            );
            let distinct_threads: HashSet<_> = calls.iter().map(|(id, _)| *id).collect();
            assert!(
                distinct_threads.len() >= 2,
                "{profile:?}: the root job and its read worker are distinct threads: {calls:?}"
            );
            let coordinator = std::thread::current().id();
            assert!(
                calls.iter().all(|(thread, _)| *thread != coordinator),
                "{profile:?}: the coordinator thread never requests a worker class: {calls:?}"
            );
        }
    }
}
