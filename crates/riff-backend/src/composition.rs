//! The Composition Root — the one place that knows both ports and concrete
//! adapters. [`AppRuntime::spawn`] opens the Application Store, constructs
//! every real adapter from `riff-infra`, wires them into the slice-defined
//! ports, and spawns the worker threads (audio engine, playback coordinator,
//! scan worker, watcher forwarder, tag-edit, cover, `ReplayGain` Pass,
//! Fingerprint Pass, and manual update-check workers) exactly as the
//! frontend's binary entry point did before backend-crate-split
//! issue 08.
//!
//! It returns two halves. [`AppRuntime`] is what the frontend renders with;
//! [`RuntimeLifecycle`] owns the worker threads and the levers that end
//! them, so the process that spawns the workers is also the process that
//! joins them. The frontend becomes a thin composition over both.
//!
//! The runtime is also where the Application Store's Settings land: the
//! restored Library Paths have their watchers started and the audio engine
//! starts at the restored volume before this function returns, so neither
//! waits on the frontend drawing a frame.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::unbounded;

use riff_infra::audio::loudness_analyzer::Ebur128LoudnessAnalyzer;
use riff_infra::audio::{
    CURRENT_ALGORITHM_VERSION, ChromaprintFingerprinter, CpalAudioOutput, SymphoniaDecoder,
    SymphoniaFidelityAnalyzer, SymphoniaFidelityInspector,
};
use riff_infra::filesystem::{
    AudioFileScanner, FileSourceStamps, FilesystemWatcher, SystemVolumeObserver,
};
use riff_infra::media::{FileThumbnailCache, ImageCoverLoader, LoftyMetadataReader};
use riff_infra::store::{SqliteStore, StorePlaybackLibrary};
use riff_infra::system::{HttpsUpdateCheckClient, SystemLoadMonitor, SystemThreadQos};
use riff_persistence::errors::StoreError;
use riff_persistence::store::{LibraryMutationStore, PlaylistStore, ScanOptions, SettingsStore};
use riff_persistence::thumbnail::ThumbnailCache;

use riff_library::app::cover_service::{CoverPolicy, CoverService};
use riff_library::app::scan_service::{ScanService, Scans};
use riff_library::infra::ports::{RootAvailability, VolumeObserver};
use riff_load_balancer::app::cancel_token::CancelToken;
use riff_load_balancer::app::load_coordinator::{
    LOAD_TICK_INTERVAL, LoadCoordinator, spawn_load_monitor_worker,
};
use riff_load_balancer::app::work_budget::WorkBudget;
use riff_load_balancer::domain::load::LoadProfile;

use riff_playback::app::playback_coordinator::PlaybackCoordinator;
use riff_playback::app::transport::{ChannelTransport, Transport};
use riff_playback::infra::audio_engine::AudioEngine;
use riff_playback::infra::ports::DecoderFactory;

use crate::app::MutexExt;
use crate::app::events::BackendEvents;
use crate::app::fidelity_inspect_service::{FidelityInspectHandle, FidelityInspectService};
use crate::app::fidelity_service::{FidelityPassService, FidelityService, FidelityServicePorts};
use crate::app::fingerprint_service::{FingerprintService, FingerprintServicePorts, Fingerprints};
use crate::app::library_paths::{LibraryRootAvailability, apply_and_persist_volume_snapshot};
use crate::app::pass_service::{PassService, PassServiceLevers, PassServicePorts};
use crate::app::preferences::Preferences;
use crate::app::relocation_service::{
    RelocationWorkerInputs, Relocations, spawn_relocation_worker,
};
use crate::app::state::{LibrarySession, PlaybackSession};
use crate::app::tag_edit_service::TagEditService;
use crate::app::update_check::{UpdateCheck, UpdateCheckOutcome, classify_version};
use crate::app::views::SessionViews;
use crate::app::worker_channel::worker_channel;

pub use riff_infra::store::default_store_path;

pub use riff_infra::system::attach_parent_console;

/// Whether this build carries the deep lossless verification feature (the
/// `deep-fidelity` Cargo feature, which compiles in `choon`). Re-exported
/// from the adapter crate so the Settings surfaces can omit the toggle and
/// the About page can omit the component when the feature is compiled out.
pub use riff_infra::audio::deep_fidelity_available;

/// The lightweight read-only view over the Application Store: the store
/// opened and migrated, the one read seam ([`SessionViews`]) wired over it,
/// and the settings store for reads.
///
/// It is the counterpart to [`AppRuntime::spawn`] for callers that only
/// read: a console command that lists the collection, or reads a setting,
/// needs the store and the read seam, and nothing else. This constructor
/// starts **no** worker thread, **no** filesystem watcher, **no** volume
/// poller and **no** audio host, so a read costs one SQLite connection and
/// no threads.
///
/// The two session kinds are deliberate: [`AppRuntime::spawn`] costs
/// fourteen worker threads, an audio host, and a launch volume pass, none of
/// which a read needs. Everything that mutates state or runs background
/// work uses the full runtime instead, and shuts it down through
/// [`RuntimeLifecycle::shutdown`] on every exit path.
pub struct ViewSession {
    /// The UI's single read seam over the Application Store (ADR 0002).
    pub session_views: SessionViews,
    /// The Settings section of the Application Store, for reads.
    pub settings: Box<dyn SettingsStore>,
}

impl ViewSession {
    /// Open the Application Store at `store_path`, migrate it, and wire the
    /// read seam over it.
    ///
    /// The store is opened and migrated exactly as the launch path opens
    /// it, so a command sees the same schema the app sees. The fingerprint
    /// algorithm version is the adapter's current one, so the duplicate
    /// projection reads the same rows the app reads.
    ///
    /// # Errors
    ///
    /// Returns the store's error when the Application Store cannot be
    /// opened or migrated. Never a silent fallback: a command that cannot
    /// read the store has nothing to report.
    pub fn open(store_path: &Path) -> Result<Self, StoreError> {
        let (
            settings_store,
            library_query_store,
            playlist_store,
            fingerprint_query_store,
            fidelity_store,
        ) = open_view_store(store_path)?;

        // The UI's single read seam over the Application Store (ADR 0002).
        // It derives its two session generations itself, from these ports.
        let mut session_views = SessionViews::new(
            Box::new(library_query_store),
            Box::new(playlist_store),
            Box::new(fingerprint_query_store),
            Box::new(fidelity_store),
        );
        session_views.set_fingerprint_algorithm_version(CURRENT_ALGORITHM_VERSION);

        Ok(Self {
            session_views,
            settings: Box::new(settings_store),
        })
    }
}

/// The composed application: every handle the frontend renders with — one
/// half of what [`AppRuntime::spawn`] returns. The worker threads that drive
/// this state belong to the other half, [`RuntimeLifecycle`].
pub struct AppRuntime {
    /// The shared playback session (engine, coordinator, transport, tray).
    pub playback: Arc<Mutex<PlaybackSession>>,
    /// The shared library session (library use cases and UI state).
    pub library: Arc<Mutex<LibrarySession>>,
    /// The backend's event inbox: both transports record dispatched
    /// commands onto it, and the frontend drains it each frame.
    pub backend_events: Arc<Mutex<BackendEvents>>,
    /// The UI's command transport: every dispatch is recorded onto the
    /// event inbox before being forwarded to the audio engine.
    pub ui_transport: Box<dyn Transport>,
    /// The tray's command transport — same event inbox, same command channel.
    pub tray_transport: ChannelTransport,
    /// The Settings round-trip, already hydrated: the sessions carry the
    /// stored Settings and the restored Library Paths are being watched by
    /// the time `spawn` returns. The frontend diff-commits through this
    /// handle at frame end; it never hydrates.
    pub preferences: Preferences,
    /// The one shared background-work budget: seeded from the persisted
    /// Background load profile before any worker thread starts, lowered
    /// under system pressure by the load coordinator's monitor worker, and
    /// updated immediately when a saved Settings change publishes a new
    /// profile. The background services take their permits from it.
    pub work_budget: WorkBudget,
    /// The Library Scan port (`Box<dyn Scans>`), injected boxed into the UI;
    /// the session's Library Path module holds its own clone of the concrete
    /// front end, installed inside `spawn`.
    pub scans: Box<dyn Scans>,
    /// The volume observation port: the host's production observer. The
    /// runtime's volume poll worker polls it for mount/unmount/replace changes
    /// so availability and watchers follow without a manual rescan. The UI
    /// never calls [`VolumeObserver::snapshot`] on the UI thread; it reads the
    /// cached snapshot the Library Path module applied.
    pub volume_observer: Arc<dyn VolumeObserver>,
    /// Set by the UI/tray to request application shutdown.
    pub quit_flag: Arc<AtomicBool>,
    /// Settings section of the Application Store.
    pub settings: Box<dyn SettingsStore>,
    /// Playlists section of the Application Store (mutations commit here).
    pub playlists: Box<dyn PlaylistStore>,
    /// Library mutation section of the Application Store.
    pub library_mutations: Box<dyn LibraryMutationStore>,
    /// The background relocation service front end: preview and confirm jobs
    /// run on the relocation worker thread, never on the UI thread.
    pub relocations: Box<dyn Relocations>,
    /// The UI's single read seam over the Application Store (ADR 0002).
    pub session_views: SessionViews,
    /// The Tag Edit service front-end handle.
    pub tag_edits: Box<dyn crate::app::tag_edit_service::TagEdits>,
    /// The `ReplayGain` Pass service front-end handle.
    pub passes: Box<dyn crate::app::pass_service::Passes>,
    /// The Fingerprint Pass service front-end handle.
    pub fingerprints: Box<dyn Fingerprints>,
    /// The Fidelity Pass service front-end handle.
    pub fidelity: Arc<dyn FidelityService>,
    /// The Fidelity inspect worker front-end handle.
    pub fidelity_inspect: Arc<dyn FidelityInspectService>,
    /// The Cover service front-end handle.
    pub covers: Box<dyn riff_library::app::cover_service::Covers>,
    /// The persistent Thumbnail cache, shared with the Cover worker.
    ///
    /// `AppRuntime` holds a handle rather than the Cover service owning it alone,
    /// because clearing it is a user action (`06`) and the cache outlives any one
    /// of its consumers. The port is `Send + Sync`, so one `Arc` is genuinely one
    /// cache — which a second instance pointing at the same directory would not be.
    pub thumbnail_cache: Arc<dyn ThumbnailCache>,
    /// The manual update-check service front end: submits one request on an
    /// explicit About-page press and polls settled outcomes on the pump tick.
    /// A dedicated worker thread performs the bounded HTTPS request.
    pub update_checks: Box<dyn crate::app::update_check::UpdateChecks>,
}

/// The other half of [`AppRuntime::spawn`]: the worker threads the runtime
/// started, plus every lever that ends them.
///
/// It holds no UI-rendered value of its own; the shared library session is
/// held solely so shutdown can clear the Library Path module's installed
/// watch pair inside that session's one lock. It has no `Drop` impl: shutdown
/// is an explicit call, so a runtime is never torn down as a side effect of a
/// value going out of scope. That also keeps `shutdown` idempotent — each
/// cell's join handle is `take()`n before it is joined, so a second call finds
/// nothing left to do and returns immediately.
///
/// There is exactly one method, [`Self::shutdown`].
pub struct RuntimeLifecycle {
    /// The audio engine thread cell. Joined first: its exit drops the update
    /// sender, which is what ends the coordinator.
    audio: WorkerCell,
    /// The Playback Coordinator thread cell. No stop lever: it exits when
    /// the audio engine's exit drops its update channel.
    coordinator: WorkerCell,
    /// The Library Scan worker thread cell.
    scan: WorkerCell,
    /// The Tag Edit worker thread cell.
    tag_edit: WorkerCell,
    /// The Cover worker thread cell.
    cover: WorkerCell,
    /// The `ReplayGain` Pass worker thread cell.
    pass: WorkerCell,
    /// The Fingerprint Pass worker thread cell.
    fingerprint: WorkerCell,
    /// The Fidelity analysis worker thread cell.
    fidelity: WorkerCell,
    /// The Fidelity inspect worker thread cell.
    fidelity_inspect: WorkerCell,
    /// The filesystem-event forwarder thread cell. No stop lever: it exits
    /// when clearing the watcher drops the event sender it is parked on.
    fs_forwarder: WorkerCell,
    /// The volume-observer poll worker thread cell. Its stop lever is raised
    /// in shutdown and it is joined before the watcher is cleared, so no
    /// snapshot lands after the watch pair is gone.
    volume_poll: WorkerCell,
    /// The relocation worker thread cell (preview reads and commit
    /// transactions run off the UI thread).
    relocation: WorkerCell,
    /// The load monitor worker thread cell: samples CPU, memory, and disk
    /// I/O pressure on the fixed tick and feeds the smoothed sample to the
    /// shared work budget. Its stop lever is raised in shutdown; the worker
    /// holds no channel and no session lock, so it exits within one short
    /// sleep slice.
    load_monitor: WorkerCell,
    /// The manual update-check worker thread cell. Holds no session lock and
    /// no Store handle; its stop lever is raised in shutdown and the worker
    /// finishes any in-flight bounded request before joining.
    update_check: WorkerCell,
    /// The root of the cancel-token tree: the scan service token and its
    /// per-root child tokens, the `ReplayGain`, Fingerprint, and Fidelity
    /// service tokens and their per-run children, and the Fidelity inspect
    /// service token are all its descendants. Held here rather than reached
    /// through `Scans::cancel`, so shutdown does not depend on a front-end
    /// handle the UI may already have moved or dropped, and one cancel at
    /// shutdown cascades to every scan root, pass run, and inspection
    /// promptly.
    root_cancel: CancelToken,
    /// The shared library session, held solely for shutdown's clear of the
    /// Library Path module's installed watch pair. Clearing it there drops
    /// the filesystem watcher, which drops the event sender the forwarder is
    /// parked on.
    library: Arc<Mutex<LibrarySession>>,
}

/// One worker thread's lifecycle cell: the optional cooperative stop lever
/// shutdown raises to end it, plus its join handle.
///
/// Workers that stop by lever hold a cell with a lever — the audio engine,
/// the library scan worker, the tag-edit worker, the cover worker, and the
/// manual update-check worker — each returns at its next poll once the lever
/// is raised. Workers that exit when
/// their upstream channel closes hold a cell without one — the playback
/// coordinator (its update channel disconnects when the audio engine's exit
/// drops the sender) and the filesystem-event forwarder (clearing the
/// watcher drops the event sender it is parked on). Those exceptions are a
/// property of each cell, not of the shutdown sequence.
struct WorkerCell {
    /// The cooperative stop lever, `None` for workers that end when their
    /// upstream channel closes.
    stop: Option<Arc<AtomicBool>>,
    /// The worker thread's join handle; taken by [`Self::join`], so a second
    /// shutdown finds no handle left to wait on.
    join: Option<JoinHandle<()>>,
}

impl WorkerCell {
    /// One worker thread: `stop` is the lever shutdown raises to end it, or
    /// `None` when the worker exits on its upstream channel closing.
    fn new(stop: Option<Arc<AtomicBool>>, join: JoinHandle<()>) -> Self {
        Self {
            stop,
            join: Some(join),
        }
    }

    /// Raise this cell's stop lever, if it has one. Workers without a lever
    /// (the playback coordinator, the filesystem-event forwarder) exit when
    /// their upstream channel closes instead.
    fn raise_stop(&self) {
        if let Some(stop) = &self.stop {
            stop.store(true, Ordering::Relaxed);
        }
    }

    /// Join this cell's worker thread, naming the stage. A worker that
    /// panicked is reported here rather than taking the shutting-down process
    /// with it, and the log line names the stage, which is the only way to
    /// tell a wedged join from a slow one. A second call finds no handle and
    /// returns immediately.
    fn join(&mut self, stage: &str) {
        let Some(handle) = self.join.take() else {
            // Already joined: a repeated `shutdown` finds no handle to wait on.
            return;
        };
        tracing::debug!("Joining the {stage} thread");
        if let Err(panic) = handle.join() {
            tracing::error!("The {stage} thread panicked: {panic:?}");
        }
    }
}

impl RuntimeLifecycle {
    /// Stop every worker thread and wait for it to return.
    ///
    /// The sequence matters:
    ///
    /// 1. Raise the stop levers, so each request-channel worker returns at
    ///    its next poll. The update-check worker finishes any bounded
    ///    request already in flight before it observes the lever. The
    ///    coordinator and the forwarder hold no lever: they exit when their
    ///    upstream channel closes.
    /// 2. Cancel the root cancellation token, which cascades into the scan
    ///    service token and every scanning root's child token and into the
    ///    `ReplayGain`, Fingerprint, and Fidelity service tokens and their
    ///    per-run children. In-flight roots and passes abort at their next
    ///    boundary (including a blocked permit wait), and the batches already
    ///    committed stay — durability is per batch, so an interrupted scan or
    ///    pass never rolls work back (spec user story 3).
    /// 3. Join the volume-observer poll worker, so no later snapshot can
    ///    restart a watcher while shutdown is tearing the watch pair down.
    /// 4. Clear the Library Path module's installed watch pair inside the one
    ///    library-session lock. Releasing that lock drops the filesystem
    ///    watcher and therefore the event sender the forwarder is blocked on,
    ///    so that loop exits without needing a flag of its own. The clear's
    ///    lock is released before any join.
    /// 5. Join, in dependency order: the audio engine first, because its exit
    ///    is what disconnects the coordinator's update channel. The manual
    ///    update-check worker is joined with the other request-channel
    ///    workers; the load monitor is joined last: it holds no channel and
    ///    no session lock, and its stop lever ends it within one poll slice.
    ///
    /// A second call is a no-op: every handle has already been taken.
    pub fn shutdown(&mut self) {
        self.audio.raise_stop();
        self.scan.raise_stop();
        self.tag_edit.raise_stop();
        self.cover.raise_stop();
        self.pass.raise_stop();
        self.fingerprint.raise_stop();
        self.fidelity.raise_stop();
        self.fidelity_inspect.raise_stop();
        self.volume_poll.raise_stop();
        self.relocation.raise_stop();
        self.load_monitor.raise_stop();
        self.update_check.raise_stop();

        // Cancel the root token: it cascades into the scan service token and
        // every scanning root's child token and into the `ReplayGain`,
        // Fingerprint, and Fidelity service tokens and every run child of
        // them. In-flight roots abort at their next boundary (including a
        // blocked permit wait), queued roots never start, and every pass
        // (and any interleaved targeted command, including an active or
        // queued Fingerprint pass) aborts at its next work-unit boundary.
        // What each already committed stays: durability is per batch, so
        // neither an interrupted scan nor an interrupted pass rolls work
        // back.
        self.root_cancel.cancel();

        self.volume_poll.join("volume observer poll worker");
        {
            let mut library = self.library.lock_or_recover();
            library.library_paths.clear_watcher();
        }

        self.audio.join("audio engine");
        self.coordinator.join("playback coordinator");
        self.scan.join("library scan worker");
        self.tag_edit.join("tag-edit worker");
        self.cover.join("cover worker");
        self.pass.join("ReplayGain pass worker");
        self.fingerprint.join("Fingerprint pass worker");
        self.fidelity.join("Fidelity analysis worker");
        self.fidelity_inspect.join("Fidelity inspect worker");
        self.fs_forwarder.join("filesystem-event forwarder");
        self.relocation.join("relocation worker");
        self.update_check.join("update-check worker");
        self.load_monitor.join("load monitor worker");
    }
}

impl AppRuntime {
    /// Open the Application Store at `store_path`, wire every real adapter
    /// into its port, and spawn the worker threads. Store open/migration
    /// failures are returned to the caller — never silent fallbacks.
    ///
    /// Returns the runtime and its lifecycle as two halves: the frontend
    /// builds the app from the first and keeps the second to stop the worker
    /// threads with. See [`RuntimeLifecycle::shutdown`].
    // One linear wiring sequence, and the order is load-bearing: every
    // handle's clones — including each worker's stop flag — must be taken
    // before its consumer moves it. Splitting it into helpers would hide
    // that order behind call boundaries.
    #[allow(clippy::too_many_lines)]
    pub fn spawn(store_path: &Path) -> Result<(Self, RuntimeLifecycle), StoreError> {
        // The store: one shared connection behind an internal mutex serves
        // every store port; both session generations bump inside the store's
        // mutation impls, and the change channel feeds the event inbox.
        let (
            settings_store,
            playlist_store,
            library_mutation_store,
            library_query_store,
            fingerprint_query_store,
            fidelity_store,
            changes_rx,
        ) = open_application_store(store_path)?;

        // Background load: the persisted profile seeds ONE shared WorkBudget
        // and its LoadCoordinator here, BEFORE any worker thread starts.
        // `Preferences::hydrate` runs late in this composition (the watcher
        // install must precede it and the transports must exist), so the one
        // fact the workers need at their first poll — the stored profile — is
        // read from the same scalar row here. A read failure leaves the
        // budget at the Balanced default, the same fallback hydrate applies,
        // so background work starts rather than blocking.
        //
        // `work_budget` stays in scope for the service wiring that takes
        // permits from it; `load_coordinator` is attached to Preferences after
        // hydration (so a saved profile change reaches the budget) and handed
        // to the monitor worker below (so the smoothed sample does too).
        let hydrated_profile = settings_store.load_settings().map_or_else(
            |e| {
                tracing::warn!("Failed to read the Background load profile from the store: {e}");
                LoadProfile::default()
            },
            |settings| LoadProfile::from_store_code(settings.scalars.load_profile),
        );
        let work_budget =
            WorkBudget::new(hydrated_profile).with_thread_qos(Arc::new(SystemThreadQos::new()));
        let load_coordinator = LoadCoordinator::new(
            work_budget.clone(),
            Arc::new(SystemLoadMonitor::new()),
            hydrated_profile,
        );

        // The UI's `Box<dyn Transport>` and the tray's transport are
        // `ChannelTransport`s over the same command channel; a dispatch is one
        // send. The inbox's inputs are the store's `StoreChanged` stream and
        // playback errors, which surface as typed notices (issue 01 seam fix):
        // the coordinator sends keyed detail messages over that channel and
        // `BackendEvents` stamps them with playback source + error severity.
        let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
        let (notice_tx, notice_rx) = unbounded::<riff_persistence::messages::DetailMessage>();
        {
            let mut f = backend_events.lock_or_recover();
            f.subscribe_to_backend_changes(changes_rx);
            f.subscribe_playback_notices(notice_rx);
        }

        // The UI's single read seam over the Application Store (ADR 0002).
        // It derives its two session generations itself, from these ports.
        let mut session_views = SessionViews::new(
            Box::new(library_query_store.clone()),
            Box::new(playlist_store.clone()),
            Box::new(fingerprint_query_store.clone()),
            Box::new(fidelity_store.clone()),
        );
        session_views.set_fingerprint_algorithm_version(CURRENT_ALGORITHM_VERSION);

        let playback = Arc::new(Mutex::new(PlaybackSession::default()));
        let library = Arc::new(Mutex::new(LibrarySession::default()));
        // The one root-availability adapter the scan and analysis workers
        // consult: it reads the Library Session's current availability
        // decisions, so a volume unplugged or replaced mid-scan/pass gates
        // the next check. Workers never hold this session lock themselves.
        let root_availability: Arc<dyn RootAvailability> =
            Arc::new(LibraryRootAvailability::new(Arc::clone(&library)));
        let (cmd_tx, cmd_rx) = unbounded::<riff_playback::domain::PlaybackCommand>();
        let (update_tx, update_rx) = unbounded::<riff_playback::domain::PlaybackUpdate>();

        // Clone senders for different consumers before cmd_tx is moved.
        let ui_cmd_tx = cmd_tx.clone();
        let tray_cmd_tx = cmd_tx.clone();
        let engine_cmd_tx = cmd_tx.clone();
        let app_state = playback.clone();
        let engine_queries = library_query_store.clone();
        // Stop flags for the request-channel workers. Each one is raised by
        // `RuntimeLifecycle::shutdown`; the lifecycle keeps the original and
        // the worker gets the clone.
        let engine_stop = Arc::new(AtomicBool::new(false));
        let engine_stop_worker = Arc::clone(&engine_stop);
        let audio_thread = thread::spawn(move || {
            run_engine_thread(
                cmd_rx,
                engine_cmd_tx,
                update_tx,
                app_state,
                engine_queries,
                engine_stop_worker,
            );
        });

        // Playback Coordinator: applies Playback Updates to session state —
        // play history first, then **Continuation**'s answer — on its
        // dedicated thread. It needs
        // no stop flag — the engine thread's exit drops `update_tx` and
        // disconnects this loop.
        let coordinator = PlaybackCoordinator::spawn(
            playback.clone(),
            update_rx,
            cmd_tx.clone(),
            Box::new(library_mutation_store.clone()),
            notice_tx,
        );

        // Library Scan Service (ADR 0006 pattern): the Scan coordinator and
        // its per-root jobs run the whole Library Scan flow — walk, freshness
        // filter, durable ~10-track batch commits, per-root cancellation, and
        // per-path scan state — behind the `Scans` seam under the shared
        // background work budget. `root_cancel` is the Composition Root's
        // cancellation root; the scan service token is its child and each
        // root job gets a child of that token. The walk closure binds the
        // real infra scanner and hands each root its own child token, so the
        // app layer never names infra types.
        let root_cancel = CancelToken::new();
        let scan_cancel = root_cancel.child();
        let scanner = AudioFileScanner::new();
        // A settings clone bound into the walk so each scan reads the
        // Library Scan options fresh — the Settings pane's toggles and
        // format chips take effect on the next scan without a restart
        // (design-handoff issue 12). A read failure falls back to the
        // historical defaults rather than failing the scan.
        let scan_settings = settings_store.clone();
        let scan_stop = Arc::new(AtomicBool::new(false));
        let scan_stop_worker = Arc::clone(&scan_stop);
        let (scans, scan_worker) = ScanService::new(
            Box::new(LoftyMetadataReader::new()),
            Box::new(library_query_store.clone()),
            Box::new(library_mutation_store.clone()),
            Arc::clone(&root_availability),
            scan_cancel,
            work_budget.clone(),
            scan_stop_worker,
            move |path, cancel, budget| {
                let options = scan_settings.load_settings().map_or_else(
                    |e| {
                        tracing::warn!("Failed to read the scan options from the store: {e}");
                        ScanOptions::default()
                    },
                    |settings| ScanOptions::from(&settings.scalars),
                );
                scanner.scan(path, &options, cancel, budget)
            },
        );
        let scan = thread::spawn(move || scan_worker.run());

        // Install the watch pair into the session before hydration below, so a
        // restored `Enabled` root can be watched before `spawn` returns.
        let fs_forwarder = spawn_fs_watcher(Arc::clone(&library), scans.clone());

        // Background services (ADR 0006): real adapters, dedicated worker
        // threads — spawned here exactly like the Audio Engine.
        let tag_edit_stop = Arc::new(AtomicBool::new(false));
        let cover_stop = Arc::new(AtomicBool::new(false));
        let pass_stop = Arc::new(AtomicBool::new(false));
        let pass_progress = Arc::new(Mutex::new((0, 0)));
        let fingerprint_stop = Arc::new(AtomicBool::new(false));
        let fingerprint_progress = Arc::new(Mutex::new((0, 0)));
        let fidelity_stop = Arc::new(AtomicBool::new(false));
        let fidelity_progress = Arc::new(Mutex::new((0, 0)));
        // Pass service tokens are children of the root token created before
        // the scan wiring, so one cancel cascades through every scan root and
        // every pass run.
        let pass_service_token = root_cancel.child();
        let fingerprint_service_token = root_cancel.child();
        let fidelity_service_token = root_cancel.child();
        // The Thumbnail cache lives beside the Application Store, so a
        // development store under `.tmp` brings its covers with it and never
        // reads or clears the production cache.
        let thumbnail_cache: Arc<dyn ThumbnailCache> = Arc::new(FileThumbnailCache::with_root(
            store_path.parent().map_or_else(
                || std::path::PathBuf::from("covers"),
                |dir| dir.join("covers"),
            ),
        ));
        let pass_levers =
            PassServiceLevers::new(Arc::clone(&pass_stop), pass_progress, pass_service_token);
        let fingerprint_levers = PassServiceLevers::new(
            Arc::clone(&fingerprint_stop),
            fingerprint_progress,
            fingerprint_service_token,
        );
        let fidelity_levers = PassServiceLevers::new(
            Arc::clone(&fidelity_stop),
            fidelity_progress,
            fidelity_service_token,
        );
        let (
            tag_edits,
            covers,
            passes,
            fingerprints,
            fidelity_service,
            tag_edit,
            cover,
            pass,
            fingerprint,
            fidelity_worker,
        ) = spawn_background_services(BackgroundServiceInputs {
            library_queries: library_query_store.clone(),
            library_mutations: library_mutation_store.clone(),
            thumbnail_cache: Arc::clone(&thumbnail_cache),
            root_availability,
            tag_edit_stop: Arc::clone(&tag_edit_stop),
            cover_stop: Arc::clone(&cover_stop),
            pass_levers,
            fingerprint_levers,
            fidelity_levers,
            work_budget: work_budget.clone(),
            fidelity_store,
        });

        // The Fidelity inspect worker: one decode at a time into the bounded
        // spectrogram grid and short-term loudness histogram. Latest request
        // wins; it takes one interactive-reserve permit from the shared work
        // budget around the inspector call, never a background permit, never
        // touches the store, and its token is a child of the shutdown root.
        let fidelity_inspect_stop = Arc::new(AtomicBool::new(false));
        let fidelity_inspect_token = root_cancel.child();
        let (fidelity_inspect, fidelity_inspect_worker) = FidelityInspectHandle::new(
            Arc::new(SymphoniaFidelityInspector::new()),
            Arc::clone(&fidelity_inspect_stop),
            work_budget.clone(),
            fidelity_inspect_token,
        );
        let fidelity_inspect_thread = thread::spawn(move || fidelity_inspect_worker.run());
        let fidelity_inspect: Arc<dyn FidelityInspectService> = Arc::new(fidelity_inspect);

        // The production volume observer: constructed before hydration so its
        // change baseline is captured at launch, then polled below so a
        // mount, unmount, or replacement re-evaluates Library Path
        // availability without a manual rescan.
        let volume_observer: Arc<dyn VolumeObserver> = Arc::new(SystemVolumeObserver::new());

        // Inject the adapter's platform path-identity default before
        // hydration, so newly registered/legacy Local Library Paths start
        // with the platform policy the app layer no longer hard-codes.
        {
            let mut session = library.lock_or_recover();
            session
                .library_paths
                .set_default_policy(riff_infra::filesystem::volumes::platform_default_policy());
        }

        // The UI's `Box<dyn Transport>` and the tray's transport are plain
        // `ChannelTransport`s over the same command channel: every UI and tray
        // intent is one send to the engine, with no inbox lock on the path.
        let ui_transport: Box<dyn Transport> = Box::new(ChannelTransport::new(ui_cmd_tx));
        let tray_transport = ChannelTransport::new(tray_cmd_tx);

        // The Settings round-trip is hydrated HERE, and not on a frame, for
        // one reason: it is the last thing in the composition that needs
        // something built above it, and the two halves it lands are exactly
        // those two things.
        //
        // The volume half needs a Transport to dispatch its restored
        // `SetVolume` through, so the engine starts at the persisted level
        // while the runtime is still being assembled rather than after a
        // window opens. The Library Path half needs the watch pair the
        // Composition Root just installed on the session, so a root the user
        // enabled watching on is being followed by the time this function
        // returns — watching is a property of the running application, not of
        // whether a frame has been drawn. Splitting the two halves across here
        // and the frontend would hand the seam back to the caller, which is the
        // leak this placement exists to close.
        let mut preferences =
            Preferences::hydrate(&playback, &library, &settings_store, ui_transport.as_ref());

        // Attach the hydrated Preferences to the live load coordinator so a
        // successful frame-end commit of a changed Background load profile
        // reaches the shared budget immediately. The coordinator was seeded
        // from the same stored row before any worker started, so this is the
        // publish edge, not a second seed.
        preferences.attach_load_coordinator(load_coordinator.clone());

        // The load monitor worker: samples CPU, memory, and disk I/O pressure
        // through the production adapter on the fixed tick and feeds the
        // smoothed sample to the shared work budget. It holds no session lock
        // and no channel; shutdown raises `load_monitor_stop` and joins it.
        let load_monitor_stop = Arc::new(AtomicBool::new(false));
        let load_monitor_thread = spawn_load_monitor_worker(
            load_coordinator,
            Arc::clone(&load_monitor_stop),
            LOAD_TICK_INTERVAL,
        );

        // Launch availability pass: hydration evaluated the restored Library
        // Paths against an empty snapshot (Local path existence only); the
        // first real observation settles removable and network roots and
        // starts the watchers of `Enabled` roots whose volumes are present.
        {
            let snapshot = volume_observer.snapshot();
            let mut launch_settings = settings_store.clone();
            apply_and_persist_volume_snapshot(&library, &snapshot, &mut launch_settings);
        }

        // Volume observation poll worker: drains the observer's change events
        // and re-applies a fresh snapshot when anything changed, so readiness
        // and watchers follow volume transitions. It also persists any
        // observed path-policy update through the Store.
        let volume_stop = Arc::new(AtomicBool::new(false));
        let volume_stop_worker = Arc::clone(&volume_stop);
        let volume_observer_worker = Arc::clone(&volume_observer);
        let volume_library = Arc::clone(&library);
        let volume_settings = settings_store.clone();
        let volume_poll = thread::spawn(move || {
            run_volume_poll_thread(
                volume_observer_worker,
                volume_library,
                volume_settings,
                volume_stop_worker,
            );
        });

        // The background relocation worker: preview reads (SQLite + metadata
        // probes) and the relocation commit transaction run off the UI thread.
        let relocation_fidelity: Arc<dyn FidelityService> = Arc::new(fidelity_service);
        let (relocation_service, relocation_thread, relocation_stop) =
            spawn_relocation_worker(RelocationWorkerInputs {
                library: Arc::clone(&library),
                playback: Arc::clone(&playback),
                previews: Box::new(settings_store.clone()),
                settings: Box::new(settings_store.clone()),
                scans: Box::new(scans.clone()),
                passes: Box::new(passes.clone()),
                fingerprints: Box::new(fingerprints.clone()),
                fidelity: Arc::clone(&relocation_fidelity),
            });

        // The manual update check: one dedicated worker thread over the
        // HTTPS `latest.json` client, with a front-end handle the bridge
        // requests on explicit About-page presses and polls each tick. No
        // network activity happens at startup or on any other event.
        let (update_checks, update_check_endpoint) = worker_channel::<(), UpdateCheckOutcome>();
        let update_check_port: Box<dyn UpdateCheck> = Box::new(InfraUpdateCheck::new());
        let update_check_stop = Arc::new(AtomicBool::new(false));
        let update_check_stop_worker = Arc::clone(&update_check_stop);
        let update_check_thread = thread::spawn(move || {
            crate::app::update_check::run_update_check_worker(
                update_check_port,
                update_check_endpoint,
                &update_check_stop_worker,
            );
        });

        let quit_flag = Arc::new(AtomicBool::new(false));
        let lifecycle_library = Arc::clone(&library);

        let runtime = Self {
            playback,
            library,
            backend_events,
            ui_transport,
            tray_transport,
            preferences,
            work_budget,
            scans: Box::new(scans),
            volume_observer,
            quit_flag,
            settings: Box::new(settings_store.clone()),
            playlists: Box::new(playlist_store),
            library_mutations: Box::new(library_mutation_store),
            relocations: Box::new(relocation_service),
            session_views,
            tag_edits: Box::new(tag_edits),
            passes: Box::new(passes),
            fingerprints: Box::new(fingerprints),
            fidelity: relocation_fidelity,
            fidelity_inspect,
            covers: Box::new(covers),
            thumbnail_cache,
            update_checks: Box::new(update_checks),
        };

        let lifecycle = RuntimeLifecycle {
            audio: WorkerCell::new(Some(engine_stop), audio_thread),
            coordinator: WorkerCell::new(None, coordinator),
            scan: WorkerCell::new(Some(scan_stop), scan),
            tag_edit: WorkerCell::new(Some(tag_edit_stop), tag_edit),
            cover: WorkerCell::new(Some(cover_stop), cover),
            pass: WorkerCell::new(Some(pass_stop), pass),
            fingerprint: WorkerCell::new(Some(fingerprint_stop), fingerprint),
            fidelity: WorkerCell::new(Some(fidelity_stop), fidelity_worker),
            fidelity_inspect: WorkerCell::new(Some(fidelity_inspect_stop), fidelity_inspect_thread),
            fs_forwarder: WorkerCell::new(None, fs_forwarder),
            volume_poll: WorkerCell::new(Some(volume_stop), volume_poll),
            relocation: WorkerCell::new(Some(relocation_stop), relocation_thread),
            load_monitor: WorkerCell::new(Some(load_monitor_stop), load_monitor_thread),
            update_check: WorkerCell::new(Some(update_check_stop), update_check_thread),
            root_cancel,
            library: lifecycle_library,
        };

        Ok((runtime, lifecycle))
    }
}

/// How often the volume poll worker drains the observer's change events.
const VOLUME_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// Longest sleep slice of the volume poll worker before it re-checks its stop
/// lever, so shutdown joins promptly instead of waiting out the poll interval.
const VOLUME_POLL_STOP_SLICE: Duration = Duration::from_millis(50);

/// Poll the volume observer for mount/unmount/replace events and apply a fresh
/// snapshot to the library session when any arrive. The thread starts no
/// watcher itself and writes no Store rows: it feeds the availability state
/// machine so readiness and watcher start/stop follow volume transitions.
fn run_volume_poll_thread(
    observer: Arc<dyn VolumeObserver>,
    library: Arc<Mutex<LibrarySession>>,
    mut settings: SqliteStore,
    stop: Arc<AtomicBool>,
) {
    while !stop.load(Ordering::Relaxed) {
        if !observer.poll_changes().is_empty() {
            let snapshot = observer.snapshot();
            apply_and_persist_volume_snapshot(&library, &snapshot, &mut settings);
        }
        let mut waited = Duration::ZERO;
        while waited < VOLUME_POLL_INTERVAL && !stop.load(Ordering::Relaxed) {
            let remaining = VOLUME_POLL_INTERVAL.saturating_sub(waited);
            let slice = VOLUME_POLL_STOP_SLICE.min(remaining);
            if slice.is_zero() {
                break;
            }
            thread::sleep(slice);
            waited += slice;
        }
    }
}

/// Open the Application Store before anything else and wire every store port
/// over its one shared connection. Returns one clone of the shared store
/// handle per port in their UI/thread wiring order; the read seam derives
/// its session generations from the ports it is handed.
#[allow(clippy::type_complexity)]
fn open_application_store(
    store_path: &Path,
) -> Result<
    (
        SqliteStore,
        SqliteStore,
        SqliteStore,
        SqliteStore,
        SqliteStore,
        SqliteStore,
        crossbeam_channel::Receiver<crate::app::store::StoreChanged>,
    ),
    StoreError,
> {
    let (changes_tx, changes_rx) =
        crossbeam_channel::unbounded::<crate::app::store::StoreChanged>();
    let store = SqliteStore::open_and_migrate(store_path, changes_tx)?;
    Ok((
        store.clone(),
        store.clone(),
        store.clone(),
        store.clone(),
        store.clone(),
        store.clone(),
        changes_rx,
    ))
}

/// Open the Application Store for the view session and wire the read ports
/// over its one shared connection.
///
/// The store is opened and migrated exactly as the launch path opens it —
/// same adapter, same migrations — so a view session and a full runtime see
/// the same schema. One clone of the shared store handle goes to each port
/// the read seam consumes; the settings store keeps the same handle for
/// reads.
fn open_view_store(
    store_path: &Path,
) -> Result<
    (
        SqliteStore,
        SqliteStore,
        SqliteStore,
        SqliteStore,
        SqliteStore,
    ),
    StoreError,
> {
    // The change channel is the store's notification stream. The view
    // session has no event inbox to feed, so the receiver is dropped here:
    // a send on a disconnected channel is a no-op in the store adapter, and
    // no worker thread consumes it.
    let (changes_tx, _changes_rx) =
        crossbeam_channel::unbounded::<crate::app::store::StoreChanged>();
    let store = SqliteStore::open_and_migrate(store_path, changes_tx)?;
    Ok((
        store.clone(),
        store.clone(),
        store.clone(),
        store.clone(),
        store.clone(),
    ))
}

/// Create the real filesystem watcher, install it with the shared scan front
/// end into the session's Library Path module, and spawn the thread that
/// forwards watch events. Returns the forwarder's join handle.
///
/// The pair is installed here, before `Preferences::hydrate`, so a restored
/// `Enabled` root is watched before `spawn` returns. A construction failure
/// installs no pair: the module then answers the same
/// `Warning("Watcher not initialized")` a process with no watcher reports
/// today.
///
/// The forwarder has no stop flag by design: [`RuntimeLifecycle::shutdown`]
/// clears the installed pair under the one library-session lock, which drops
/// the watcher, which drops `fs_event_tx`, which makes the `recv()` below
/// error out and end the loop. Every delivered batch is processed under that
/// same one library lock.
fn spawn_fs_watcher(library: Arc<Mutex<LibrarySession>>, scans: ScanService) -> JoinHandle<()> {
    let (fs_event_tx, fs_event_rx) = unbounded::<Vec<std::path::PathBuf>>();
    let watcher: Option<Box<dyn crate::app::traits::FilesystemWatch>> =
        match FilesystemWatcher::new(fs_event_tx) {
            Ok(w) => Some(Box::new(w)),
            Err(e) => {
                tracing::warn!("Failed to create filesystem watcher: {}", e);
                None
            }
        };

    // The watcher forwarder collects under the one Library Session lock and
    // requests the returned roots only after dropping it: the Scan Service
    // consults the root-availability adapter, which locks the same session.
    let request_scans = scans.clone();
    if let Some(watcher) = watcher {
        library
            .lock_or_recover()
            .library_paths
            .install_watcher(Some(watcher), scans);
    }
    thread::spawn(move || {
        while let Ok(changed_paths) = fs_event_rx.recv() {
            let rescan_paths = library
                .lock_or_recover()
                .library_paths
                .collect_fs_event_rescans(&changed_paths);
            for path in rescan_paths {
                request_scans.request(path);
            }
        }
    })
}

/// The ports, stop levers, progress cells, and shared work budget the
/// background service workers are built over.
struct BackgroundServiceInputs {
    library_queries: SqliteStore,
    library_mutations: SqliteStore,
    thumbnail_cache: Arc<dyn ThumbnailCache>,
    root_availability: Arc<dyn RootAvailability>,
    tag_edit_stop: Arc<AtomicBool>,
    cover_stop: Arc<AtomicBool>,
    pass_levers: PassServiceLevers,
    fingerprint_levers: PassServiceLevers,
    fidelity_levers: PassServiceLevers,
    work_budget: WorkBudget,
    fidelity_store: SqliteStore,
}

/// Composition-root wiring for the background services (ADR 0006): construct
/// the real Tag Edit, Cover, `ReplayGain` Pass, Fingerprint Pass, and
/// Fidelity Pass service pairs over real adapters and run each
/// blocking worker on its dedicated thread — exactly like the Audio Engine.
/// Returns the front-end handles the UI holds boxed (`Box<dyn TagEdits>`,
/// `Box<dyn Covers>`, `Box<dyn Passes>`, `Box<dyn Fingerprints>`,
/// `Arc<dyn FidelityService>`) plus each worker's join handle, in that order.
#[allow(clippy::type_complexity)]
fn spawn_background_services(
    inputs: BackgroundServiceInputs,
) -> (
    TagEditService,
    CoverService,
    PassService,
    FingerprintService,
    FidelityPassService,
    JoinHandle<()>,
    JoinHandle<()>,
    JoinHandle<()>,
    JoinHandle<()>,
    JoinHandle<()>,
) {
    let BackgroundServiceInputs {
        library_queries,
        library_mutations,
        thumbnail_cache,
        root_availability,
        tag_edit_stop,
        cover_stop,
        pass_levers,
        fingerprint_levers,
        fidelity_levers,
        work_budget,
        fidelity_store,
    } = inputs;
    // The cover worker reads the artwork policy fresh per resolution so
    // the Settings pane's "Read embedded artwork" toggle applies
    // immediately (design-handoff issue 12); a read failure falls back to
    // the historical read-embedded default.
    let cover_settings = library_queries.clone();
    let (tag_edits, tag_worker) =
        TagEditService::new(Box::new(library_mutations.clone()), tag_edit_stop);
    let tag_edit = thread::spawn(move || tag_worker.run());

    let cover_policy: CoverPolicy = Box::new(move || {
        cover_settings.load_settings().map_or_else(
            |e| {
                tracing::warn!("Failed to read the artwork policy from the store: {e}");
                true
            },
            |settings| settings.scalars.read_embedded_artwork,
        )
    });
    let (covers, cover_worker) = CoverService::new(
        Box::new(LoftyMetadataReader::new()),
        Box::new(ImageCoverLoader::new()),
        thumbnail_cache,
        cover_policy,
        cover_stop,
    );
    let cover = thread::spawn(move || cover_worker.run());

    // The `ReplayGain` Pass worker: the use case over the real analyzer
    // (decode + `ebur128`) and the store, on its own thread. Background
    // commands analyze Tracks in parallel under the shared work budget and
    // yield to targeted Track commands; the worker's run tokens are children
    // of the root cancel token.
    let (passes, pass_worker) = PassService::new(
        PassServicePorts {
            analyzer: Box::new(Ebur128LoudnessAnalyzer::new()),
            queries: Box::new(library_queries.clone()),
            mutations: Box::new(library_mutations.clone()),
            root_availability: Arc::clone(&root_availability),
            work_budget: work_budget.clone(),
        },
        pass_levers,
    );
    let pass = thread::spawn(move || pass_worker.run());

    // The Fidelity Pass worker: the use case over the real analyzer (decode
    // + `ebur128` + streamed `realfft`), the real filesystem source-stamp
    // reader, the shared Library query handle, and the shared store handle's
    // Fidelity port, on its own thread. A library-wide command analyzes in
    // parallel under the shared work budget and yields to targeted Track
    // commands.
    let (fidelity_service, fidelity_worker) = FidelityPassService::new(
        FidelityServicePorts {
            analyzer: Box::new(SymphoniaFidelityAnalyzer::new()),
            source_stamps: Box::new(FileSourceStamps::new()),
            queries: Box::new(library_queries.clone()),
            fidelity_store: Box::new(fidelity_store),
            root_availability: Arc::clone(&root_availability),
            work_budget: work_budget.clone(),
            deep_scanner: riff_infra::audio::deep_fidelity_scanner(),
        },
        fidelity_levers,
    );
    let fidelity_worker = thread::spawn(move || fidelity_worker.run());

    // The Fingerprint Pass worker: the use case over the real fingerprinter
    // (`chromaprint-next` behind `AudioFingerprinter`), the store's Library
    // and fingerprint ports, on its own thread with its own stop lever and
    // cancel-token branch of the root token tree. Extraction and matching
    // take background permits from the one shared work budget; the clear
    // stays outside it. A clone of the same store handle supplies the
    // bounded vacuum and checkpoint maintenance the per-path clear drives.
    let store_maintenance = library_mutations.clone();
    let (fingerprints, fingerprint_worker) = FingerprintService::new(
        FingerprintServicePorts {
            fingerprinter: Box::new(ChromaprintFingerprinter::new()),
            queries: Box::new(library_queries.clone()),
            fingerprint_queries: Box::new(library_queries),
            fingerprint_mutations: Box::new(library_mutations),
            maintenance: Box::new(store_maintenance),
            algorithm_version: CURRENT_ALGORITHM_VERSION,
            budget: work_budget,
            root_availability,
        },
        fingerprint_levers,
    );
    let fingerprint = thread::spawn(move || fingerprint_worker.run());

    (
        tag_edits,
        covers,
        passes,
        fingerprints,
        fidelity_service,
        tag_edit,
        cover,
        pass,
        fingerprint,
        fidelity_worker,
    )
}

/// Composition-root wiring for the audio engine thread: construct the real
/// adapters (decoder factory, cpal output, store query port) and run the
/// engine loop on the calling thread. Every decoder mints its own codec
/// registry, so the factory needs nothing but `new()`.
fn run_engine_thread(
    cmd_rx: crossbeam_channel::Receiver<riff_playback::domain::PlaybackCommand>,
    cmd_tx: crossbeam_channel::Sender<riff_playback::domain::PlaybackCommand>,
    update_tx: crossbeam_channel::Sender<riff_playback::domain::PlaybackUpdate>,
    state: Arc<Mutex<PlaybackSession>>,
    library_queries: SqliteStore,
    stop: Arc<AtomicBool>,
) {
    let decoder_factory: DecoderFactory = Box::new(|| Box::new(SymphoniaDecoder::new()));
    let engine = AudioEngine::new(
        cmd_rx,
        cmd_tx,
        update_tx,
        // The engine reads the Library through its own two-query port, so the
        // store is wrapped to fit rather than coerced: the port's narrowing is
        // the adapter's (ADR 0012), and this is the one production site that
        // constructs it.
        Box::new(StorePlaybackLibrary::new(library_queries)),
        decoder_factory,
        Box::new(CpalAudioOutput::new()),
        state,
        stop,
    );
    engine.run();
}

/// The local adapter implementing the backend's `UpdateCheck` port over the
/// `riff-infra` HTTPS client: classify the fetched `version` with the
/// backend's semver helper and reduce every failure to `Unavailable`, logging
/// the reason at `debug!` only (no toast or notification).
struct InfraUpdateCheck {
    client: HttpsUpdateCheckClient,
}

impl InfraUpdateCheck {
    fn new() -> Self {
        Self {
            client: HttpsUpdateCheckClient::new(),
        }
    }
}

impl UpdateCheck for InfraUpdateCheck {
    fn check(&self) -> UpdateCheckOutcome {
        match self.client.fetch_latest_version() {
            Ok(latest) => classify_version(&latest, env!("CARGO_PKG_VERSION"))
                .unwrap_or(UpdateCheckOutcome::Unavailable),
            Err(e) => {
                tracing::debug!("Manual update check unavailable: {e}");
                UpdateCheckOutcome::Unavailable
            }
        }
    }
}
