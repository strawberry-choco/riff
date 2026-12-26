//! **Library Path** — the one fact-set per registered root.
//!
//! A Library Path is not a string: it is the path, its Readiness, its Watch
//! State, its live filesystem watcher, and its rows in the Application Store.
//! Those five facts must move together, so they live behind this module's
//! private fields and the operations below are the only way in. `LibrarySession`
//! holds one [`LibraryPaths`] value; nothing outside this module can update
//! three of the five and leave the rest disagreeing.
//!
//! Both edges of that fact-set are owned here, one operation each:
//! [`LibraryPaths::retire`] gives all five up in the order that leaves the
//! least harmful state after a crash, and [`LibraryPaths::hydrate`] takes
//! them back — a restored Watch State is acted on, so a root the user asked
//! to follow is followed again at launch rather than merely reported as
//! followed.
//!
//! Persistence follows the fact-set rather than the other way round: every
//! mutation that has a durable half commits it here. Reading the store back
//! is the restore edge, which `Preferences` calls on the Settings round-trip
//! the Composition Root performs once at launch.
//!
//! The live half lives here: the watch adapter and the scan front end it
//! requests rescans through are installed as ONE value, and the
//! deferred-rescan ledger sits beside the Watch States it qualifies. The
//! actually-watched roots are not stored a second time — a root is watched
//! exactly when its Watch State is `Enabled`, so the two cannot drift.
//! [`LibraryPaths::install_watcher`] and [`LibraryPaths::clear_watcher`] are
//! wiring operations for the Composition Root and for tests that install a
//! recording adapter; the frontend never calls them. Constructing the real
//! adapter and dropping it at shutdown stay with the Composition Root, which
//! owns the watcher's lifecycle.

use crate::app::scan_service::{ScanService, Scans};
use crate::app::state::{LibraryStatus, WatchState};
use crate::app::store::{Settings, SettingsStore};
use crate::app::traits::FilesystemWatch;
use riff_library::domain::path_identity::{is_within, path_key};
use riff_persistence::path_identity::PathIdentityPolicy;
use riff_persistence::store::{LibraryMutationStore, LibraryPathRecord};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The path identity policy a Local registration starts with: the adapter's
/// platform default (case-insensitive on Windows and macOS, normalizing on
/// macOS, exact bytes elsewhere). The record keeps this policy until a volume
/// observation updates it, so registration never depends on raw path
/// equality. This mirrors `riff_infra::store::platform_default_policy`; the
/// backend's app layer cannot name riff-infra, so the two-rule cfg lives here
/// beside the only app-layer caller.
fn platform_default_policy() -> PathIdentityPolicy {
    #[cfg(target_os = "windows")]
    {
        PathIdentityPolicy {
            case_insensitive: true,
            unicode_normalizing: false,
        }
    }
    #[cfg(target_os = "macos")]
    {
        PathIdentityPolicy {
            case_insensitive: true,
            unicode_normalizing: true,
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        PathIdentityPolicy::DEFAULT
    }
}

/// A stable local id for a newly registered root, derived from its spelling.
fn record_id_for(path: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.to_string_lossy().hash(&mut hasher);
    format!("lp-{:016x}", hasher.finish())
}

/// Whether `record` names `root` by raw spelling or by policy-key equality
/// under the record's own policy.
fn record_matches_root(record: &LibraryPathRecord, root: &Path) -> bool {
    if record.last_mount_path == root {
        return true;
    }
    let record_text = record.last_mount_path.to_string_lossy();
    let root_text = root.to_string_lossy();
    path_key(&record_text, record.path_policy) == path_key(&root_text, record.path_policy)
}

/// The registered roots and their session-held facts.
#[derive(Default)]
pub struct LibraryPaths {
    /// The durable Library Path records, in registration order. Forgotten
    /// records stay here (excluded from matching and from `paths()`).
    records: Vec<LibraryPathRecord>,
    /// The active (non-forgotten) raw mount paths in registration order — the
    /// legacy path-keyed view of `records`, kept in sync on every mutation so
    /// `paths()` and every path-keyed read keep their signatures.
    paths: Vec<PathBuf>,
    /// Per-root Readiness as the scan worker last reported it. A slot this
    /// module exposes, not a value it computes.
    statuses: HashMap<PathBuf, LibraryStatus>,
    watch_states: HashMap<PathBuf, WatchState>,
    /// The installed watch pair: `None` until the Composition Root installs
    /// it, and `None` again after shutdown clears it.
    watch: Option<LiveWatch>,
    /// Roots whose changes arrived while a scan was running and want exactly
    /// one follow-up rescan once it ends.
    pending_rescan: HashSet<PathBuf>,
}

/// The installed watch pair. The adapter and the scan front end are installed
/// and cleared together, so a watch operation can never see one without the
/// other.
struct LiveWatch {
    /// The real watch adapter. `None` keeps the same
    /// `Watcher not initialized` outcome as an uninstalled pair, so the
    /// diagnostic has one spelling.
    watcher: Option<Box<dyn FilesystemWatch>>,
    /// Shared clone of the Library Scan Service front end: rescans are
    /// initiated through [`ScanService::request`] and "is a scan running"
    /// is answered by [`ScanService::is_scanning`] — the service's per-path
    /// state is the single source of truth, so this module keeps no parallel
    /// copy of it (and needs no Complete relay from the UI).
    scans: ScanService,
}

impl LibraryPaths {
    // --- Reads: the whole fact-set, never its pieces -----------------------

    /// The registered roots, in registration order.
    #[must_use]
    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    /// The durable Library Path records, in registration order — including
    /// forgotten records, which are excluded from `paths()` and matching.
    #[must_use]
    pub fn records(&self) -> &[LibraryPathRecord] {
        &self.records
    }

    /// Rebuild the legacy active-path cache from the records: non-forgotten
    /// records' raw last-mount paths in registration order.
    fn sync_paths(&mut self) {
        self.paths = self
            .records
            .iter()
            .filter(|record| !record.forgotten)
            .map(|record| record.last_mount_path.clone())
            .collect();
    }

    /// The root's persisted Watch choice, defaulting to `Disabled`.
    #[must_use]
    pub fn watch_state(&self, root: &Path) -> WatchState {
        self.watch_states
            .get(root)
            .cloned()
            .unwrap_or(WatchState::Disabled)
    }

    /// The root's reported Readiness, defaulting to `Idle` for a root nobody
    /// has reported on yet.
    #[must_use]
    pub fn readiness(&self, root: &Path) -> LibraryStatus {
        self.statuses.get(root).cloned().unwrap_or_default()
    }

    /// Whether any root is being watched — the "watch any" control's state.
    #[must_use]
    pub fn watches_any(&self) -> bool {
        self.paths
            .iter()
            .any(|path| self.watch_state(path) == WatchState::Enabled)
    }

    // --- Wiring: the Composition Root installs and drops the live watcher --

    /// Install the live-watch pair — the watch adapter and the scan front end
    /// it requests rescans through — as one value.
    ///
    /// **Wiring operation.** The Composition Root calls this once at launch,
    /// before [`crate::app::preferences::Preferences::hydrate`], so a restored
    /// `Enabled` root is watched before `spawn` returns; test setups call it
    /// with a recording adapter. The frontend must never call it.
    pub fn install_watcher(
        &mut self,
        watcher: Option<Box<dyn FilesystemWatch>>,
        scans: ScanService,
    ) {
        self.watch = Some(LiveWatch { watcher, scans });
    }

    /// Clear the installed live-watch pair.
    ///
    /// **Wiring operation.** [`crate::composition::RuntimeLifecycle::shutdown`]
    /// calls this while holding the library session; dropping the adapter
    /// drops the watcher's event sender, which is what ends the
    /// filesystem-event forwarder. The frontend must never call it.
    pub fn clear_watcher(&mut self) {
        self.watch = None;
    }

    // --- Mutations: the only way in ----------------------------------------

    /// Register a root as a Local Library Path record: it enters the list
    /// with an empty Readiness slot, a stable local id, a label, the platform
    /// default path identity policy, local-path identity, and the current
    /// last-seen stamp. The record list is committed in one write; a store
    /// failure is logged, not fatal — the session keeps working and the next
    /// save writes the list again.
    ///
    /// Deduplication uses the path identity policy key, not raw equality, so
    /// adding `Music` beside `music` on a case-insensitive volume does not
    /// create a second Library Path. A matching forgotten record is
    /// re-activated rather than duplicated (the raw last-mount path is
    /// unique). Registering starts no Library Scan and no watcher: the screen
    /// that accepts a path requests the scan, and following a root is a
    /// separate choice.
    pub fn register(&mut self, path: PathBuf, settings: &mut dyn SettingsStore) {
        let canonical = std::fs::canonicalize(&path).unwrap_or(path);
        let policy = platform_default_policy();
        let canonical_text = canonical.to_string_lossy();
        if let Some(index) = self.records.iter().position(|record| {
            path_key(
                &record.last_mount_path.to_string_lossy(),
                record.path_policy,
            ) == path_key(&canonical_text, record.path_policy)
        }) {
            if !self.records[index].forgotten {
                return;
            }
            let reactivated_path = {
                let record = &mut self.records[index];
                record.forgotten = false;
                record.path_policy = policy;
                record.last_seen = Some(SystemTime::now());
                record.last_mount_path.clone()
            };
            self.sync_paths();
            self.statuses.entry(reactivated_path).or_default();
            if let Err(e) = settings.save_library_path_records(&self.records) {
                tracing::warn!("Failed to save library path records: {e}");
            }
            return;
        }
        let mut record = LibraryPathRecord::local(canonical.clone());
        record.id = record_id_for(&canonical);
        record.path_policy = policy;
        record.last_seen = Some(SystemTime::now());
        self.records.push(record);
        self.sync_paths();
        self.statuses.entry(canonical).or_default();
        if let Err(e) = settings.save_library_path_records(&self.records) {
            tracing::warn!("Failed to save library path records: {e}");
        }
    }

    /// Retire a root, and with it all five of its facts: its Library Path
    /// record (and legacy path row), the Readiness slot, the Watch State, the
    /// live watcher, and the store rows. The other edge of that fact-set is
    /// [`Self::hydrate`].
    ///
    /// The record is matched by raw spelling or policy key, so retiring a root
    /// spelled with different case/separators still removes its record and
    /// session slots. The two settings writes happen in this order — records
    /// (whose save also syncs `library_paths`), then Watch States — so the
    /// state a crash can leave is "a Watch State with no path", which the next
    /// save rewrites away, rather than "a path that lost its Watch State".
    pub fn retire(
        &mut self,
        root: &Path,
        settings: &mut dyn SettingsStore,
        mutations: &mut dyn LibraryMutationStore,
    ) {
        if let Err(e) = mutations.remove_library_path(root) {
            tracing::error!("Failed to remove {root:?} from store: {e}");
        }
        let matched = self
            .records
            .iter()
            .position(|record| record_matches_root(record, root));
        let mut stored_path = None;
        if let Some(index) = matched {
            let record = self.records.remove(index);
            if record.last_mount_path != root {
                stored_path = Some(record.last_mount_path);
            }
        }
        self.stop_watching(root);
        self.statuses.remove(root);
        self.watch_states.remove(root);
        if let Some(path) = stored_path {
            self.stop_watching(&path);
            self.statuses.remove(&path);
            self.watch_states.remove(&path);
        }
        self.sync_paths();
        self.paths.retain(|path| path != root);

        if let Err(e) = settings.save_library_path_records(&self.records) {
            tracing::warn!("Failed to save library path records: {e}");
        }
        if let Err(e) = settings.save_watch_states(&self.watch_states) {
            tracing::warn!("Failed to save watch states: {e}");
        }
    }

    /// Start or stop following one root and persist the whole Watch State map
    /// as one write. A failed start degrades to a `Warning` carrying the
    /// diagnostic; either way the choice is durable.
    pub fn set_watch(&mut self, root: &Path, watching: bool, settings: &mut dyn SettingsStore) {
        let state = self.drive_watch(root, watching);
        self.watch_states.insert(root.to_path_buf(), state);
        self.save_watch_states(settings);
    }

    /// Watch (or stop watching) every registered root as ONE batch with ONE
    /// durable write — a toggle of many roots is one change of one fact-set,
    /// not a save per root.
    pub fn set_watching_for_all(&mut self, watching: bool, settings: &mut dyn SettingsStore) {
        for index in 0..self.paths.len() {
            let root = self.paths[index].clone();
            let state = self.drive_watch(&root, watching);
            self.watch_states.insert(root, state);
        }
        self.save_watch_states(settings);
    }

    /// Report a root's Readiness. This is the slot the scan worker writes
    /// through instead of reaching into the session; Readiness is volatile
    /// session state, so nothing is persisted here.
    pub fn report_readiness(&mut self, root: &Path, status: LibraryStatus) {
        self.statuses.insert(root.to_path_buf(), status);
    }

    /// Clear Library: the collection data is gone, so no root may keep
    /// claiming it is indexed. The roots themselves and their Watch States are
    /// Settings, and stand.
    pub fn clear_collection_data(&mut self) {
        for status in self.statuses.values_mut() {
            *status = LibraryStatus::default();
        }
    }

    /// The restore edge, and the mirror of [`Self::retire`]: seed the
    /// fact-set from the Settings loaded at launch. Roots present on disk
    /// start `Idle`, ones that left disk while the app was closed are
    /// reported `Unavailable`, and every registered root's recorded Watch
    /// State is **asked for again** rather than copied in.
    ///
    /// The recorded Watch State is the user's standing choice, not a
    /// diagnostic to replay: `Enabled` starts the root's watcher, and
    /// `Warning` is retried, because a Warning is a verdict about a
    /// condition that may have been fixed while the app was closed. Either
    /// way the session lands the verdict THIS attempt produced, so the
    /// Settings View is never reporting a stale one. `Disabled` starts
    /// nothing and is not even asked to drop anything — at launch no
    /// watcher is running yet.
    ///
    /// Nothing is written back. The Application Store's row is the recorded
    /// choice; the fresh verdict is live session state, and re-recording a
    /// diagnostic on every launch would turn a Warning into a habit.
    pub fn hydrate(&mut self, loaded: &Settings) {
        // Records are the authority when present; legacy Settings carrying
        // only the path list (or a test literal without records) hydrate as
        // Local records with the platform default policy.
        let mut records: Vec<LibraryPathRecord> = if loaded.library_path_records.is_empty() {
            loaded
                .library_paths
                .iter()
                .map(|path| {
                    let mut record = LibraryPathRecord::local(path.clone());
                    record.id = record_id_for(path);
                    record.path_policy = platform_default_policy();
                    record
                })
                .collect()
        } else {
            loaded.library_path_records.clone()
        };
        for record in &mut records {
            if record.id.is_empty() {
                record.id = record_id_for(&record.last_mount_path);
            }
        }
        self.records = records;
        self.sync_paths();
        for path in &self.paths {
            let status = if path.exists() {
                LibraryStatus::Idle
            } else {
                LibraryStatus::Unavailable
            };
            self.statuses.insert(path.clone(), status);
        }
        for index in 0..self.paths.len() {
            let root = self.paths[index].clone();
            let recorded = loaded.watch_states.get(&root);
            let wants_watching =
                matches!(recorded, Some(WatchState::Enabled | WatchState::Warning(_)));
            let state = if wants_watching {
                self.drive_watch(&root, true)
            } else {
                WatchState::Disabled
            };
            self.watch_states.insert(root, state);
        }
    }

    // --- Live events: the already-debounced batch and its follow-up pump ---

    /// Consume one already-debounced batch of changed audio-file paths (the
    /// coalescing window lives upstream in the concrete watcher adapter, so no
    /// timing state is kept here). Each distinct watched root gets exactly
    /// one decision per batch:
    ///
    /// - changes landing during a running scan cannot be scanned right now:
    ///   remember the root for exactly one follow-up rescan once the service
    ///   reports the path idle again (checked in [`Self::poll`]);
    /// - otherwise request the rescan immediately.
    ///
    /// The changed path is canonicalized once and matched against the
    /// registered roots whose Watch State is `Enabled`, first match in
    /// registration order. Registered roots are canonical by construction, so
    /// their own second canonicalization is not repeated here.
    pub fn on_fs_events(&mut self, changed_paths: &[PathBuf]) {
        if self.watch.is_none() {
            return;
        }
        let mut roots: Vec<PathBuf> = Vec::new();
        for changed_path in changed_paths {
            if let Some(lib_path) = self.find_library_path(changed_path)
                && !roots.contains(&lib_path)
            {
                roots.push(lib_path);
            }
        }

        for lib_path in roots {
            if self.is_scanning(&lib_path) {
                self.pending_rescan.insert(lib_path);
            } else {
                self.request_scan(lib_path);
            }
        }
    }

    /// Fire deferred follow-ups: a root whose changes landed mid-scan gets
    /// one rescan as soon as the running scan ends. The service's
    /// `is_scanning` is queried directly — no Complete relay needed. Called
    /// once per UI frame, exactly like before, and deliberately uncalled in
    /// production; the integration suite drives it directly.
    pub fn poll(&mut self) {
        let Some(scans) = self.watch.as_ref().map(|watch| &watch.scans) else {
            return;
        };
        let ready: Vec<PathBuf> = self
            .pending_rescan
            .iter()
            .filter(|path| !scans.is_scanning(path))
            .cloned()
            .collect();
        for path in ready {
            self.pending_rescan.remove(&path);
            scans.request(path);
        }
    }

    /// Ask the installed watcher for one root and turn its answer into a
    /// Watch State.
    fn drive_watch(&mut self, root: &Path, watching: bool) -> WatchState {
        if !watching {
            self.stop_watching(root);
            return WatchState::Disabled;
        }
        match self.start_watching(root) {
            Ok(()) => WatchState::Enabled,
            Err(reason) => WatchState::Warning(reason),
        }
    }

    fn start_watching(&mut self, root: &Path) -> Result<(), String> {
        let Some(watch) = self.watch.as_mut() else {
            return Err("Watcher not initialized".to_string());
        };
        let Some(watcher) = watch.watcher.as_mut() else {
            return Err("Watcher not initialized".to_string());
        };
        watcher
            .watch(root)
            .map_err(|e| format!("Watch failed: {e}"))
    }

    fn stop_watching(&mut self, root: &Path) {
        if let Some(watch) = self.watch.as_mut()
            && let Some(watcher) = watch.watcher.as_mut()
        {
            let _ = watcher.unwatch(root);
        }
        self.pending_rescan.remove(root);
    }

    fn find_library_path(&self, changed_path: &Path) -> Option<PathBuf> {
        let canonical =
            std::fs::canonicalize(changed_path).unwrap_or_else(|_| changed_path.to_path_buf());
        let canonical_text = canonical.to_string_lossy();
        self.paths
            .iter()
            .find(|root| {
                let root = root.as_path();
                if !matches!(self.watch_states.get(root), Some(WatchState::Enabled)) {
                    return false;
                }
                let policy = self
                    .records
                    .iter()
                    .find(|record| record.last_mount_path == root)
                    .map_or_else(platform_default_policy, |record| record.path_policy);
                is_within(&root.to_string_lossy(), &canonical_text, policy)
            })
            .cloned()
    }

    fn is_scanning(&self, root: &Path) -> bool {
        self.watch
            .as_ref()
            .is_some_and(|watch| watch.scans.is_scanning(root))
    }

    fn request_scan(&self, root: PathBuf) {
        if let Some(watch) = self.watch.as_ref() {
            watch.scans.request(root);
        }
    }

    fn save_watch_states(&self, settings: &mut dyn SettingsStore) {
        if let Err(e) = settings.save_watch_states(&self.watch_states) {
            tracing::warn!("Failed to save watch states: {e}");
        }
    }
}
