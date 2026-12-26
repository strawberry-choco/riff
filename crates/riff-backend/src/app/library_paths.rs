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
//! deferred-rescan ledger sits beside the Watch States it qualifies.
//! Availability is decided by the pure [`availability_for`] /
//! [`evaluate_availability`] pair against a volume snapshot, never by the UI:
//! [`LibraryPaths::hydrate`] and [`LibraryPaths::apply_volume_snapshot`] feed
//! the decision into readiness, `last_seen`, and the live watchers. The
//! standing Watch State choice (`watch_states`) and the roots the watcher is
//! actually following (`active_watches`) are separate facts: an unavailable
//! volume keeps its `Enabled` choice while its watcher is stopped, so a
//! volume that returns resumes being followed without a second user toggle.
//! [`LibraryPaths::install_watcher`] and [`LibraryPaths::clear_watcher`] are
//! wiring operations for the Composition Root and for tests that install a
//! recording adapter; the frontend never calls them. Constructing the real
//! adapter and dropping it at shutdown stay with the Composition Root, which
//! owns the watcher's lifecycle.

use crate::app::scan_service::{ScanService, Scans};
use crate::app::state::{LibrarySession, LibraryStatus, WatchState};
use crate::app::store::{Settings, SettingsStore};
use crate::app::traits::{
    FilesystemWatch, LibraryPathKind, ObservedVolume, RootAvailability, VolumeIdentity,
    VolumeIdentitySource, VolumeKind, VolumeSnapshot,
};
use riff_library::domain::path_identity::{is_within, path_key};
use riff_persistence::path_identity::PathIdentityPolicy;
use riff_persistence::store::{LibraryMutationStore, LibraryPathRecord};
use riff_persistence::sync::MutexExt;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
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

// --- Availability: the pure decision ---------------------------------------

/// The availability of one Library Path against one observed volume snapshot.
///
/// This is a pure decision: computing it never writes the Application Store,
/// starts a watcher, scans, or renders. [`LibraryPaths`] applies the result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    /// The Library Path's root is reachable at `mount_path` (the observed
    /// mount spelling, or the record's own path when it exists on disk).
    Available {
        /// The mounted path the root is reachable at.
        mount_path: PathBuf,
    },
    /// No volume currently establishes the root's availability.
    Unavailable,
    /// The same volume identity is observed at a different mount path; an
    /// explicit relocation is required before the root is usable again.
    RelocationPending {
        /// Where the identified volume is currently mounted.
        candidate_path: PathBuf,
        /// The matched volume identity value.
        identity: String,
    },
    /// A different volume occupies the root's last mount path, so the path
    /// cannot be trusted even if it exists.
    Conflict {
        /// Human-readable diagnostic naming the conflicting volume.
        detail: String,
    },
}

/// Whether `mount_path` is the record's last mount path under the record's
/// path identity policy (raw equality fast path, then policy keys).
fn same_mount(record: &LibraryPathRecord, mount_path: &Path) -> bool {
    if record.last_mount_path == mount_path {
        return true;
    }
    path_key(
        &record.last_mount_path.to_string_lossy(),
        record.path_policy,
    ) == path_key(&mount_path.to_string_lossy(), record.path_policy)
}

/// The identity a removable record can be matched by, when it has one.
///
/// A removable root needs a stable volume id, collection marker, or label
/// fallback; a path-only (or network/local) identity never matches a
/// removable volume.
fn removable_record_identity(record: &LibraryPathRecord) -> Option<VolumeIdentity> {
    let value = record.identity_value.as_deref()?.trim();
    if value.is_empty() {
        return None;
    }
    if !matches!(
        record.identity_source,
        VolumeIdentitySource::StableVolumeId
            | VolumeIdentitySource::CollectionMarker
            | VolumeIdentitySource::RemovableLabel
    ) {
        return None;
    }
    Some(VolumeIdentity::new(
        record.identity_source,
        value.to_owned(),
    ))
}

/// A short user-facing description of an observed volume: its label when
/// reported, otherwise its identity value.
fn describe_volume(volume: &ObservedVolume) -> String {
    volume
        .label
        .as_deref()
        .filter(|label| !label.trim().is_empty())
        .map_or_else(|| volume.identity.value.clone(), str::to_owned)
}

/// The `Conflict` outcome for a volume occupying a root's last mount path.
fn conflict_at(volume: &ObservedVolume) -> Availability {
    Availability::Conflict {
        detail: format!(
            "different volume at {} ({})",
            volume.mount_path.display(),
            describe_volume(volume)
        ),
    }
}

/// Local roots establish availability by path: an observed volume at the same
/// mount, or the configured path existing on disk.
fn local_availability(record: &LibraryPathRecord, snapshot: &VolumeSnapshot) -> Availability {
    if let Some(observed) = snapshot
        .volumes
        .iter()
        .find(|volume| same_mount(record, &volume.mount_path))
    {
        return Availability::Available {
            mount_path: observed.mount_path.clone(),
        };
    }
    if record.last_mount_path.exists() {
        return Availability::Available {
            mount_path: record.last_mount_path.clone(),
        };
    }
    Availability::Unavailable
}

/// Removable roots require volume identity: the same identity at the same
/// mount is available, at a different mount is relocation-pending, and a
/// different volume at the last mount is a conflict. A path match alone never
/// establishes removable availability.
fn removable_availability(record: &LibraryPathRecord, snapshot: &VolumeSnapshot) -> Availability {
    let Some(identity) = removable_record_identity(record) else {
        return Availability::Unavailable;
    };
    let mut moved: Option<&ObservedVolume> = None;
    for volume in &snapshot.volumes {
        if volume.identity != identity {
            continue;
        }
        if same_mount(record, &volume.mount_path) {
            return Availability::Available {
                mount_path: volume.mount_path.clone(),
            };
        }
        if moved.is_none() {
            moved = Some(volume);
        }
    }
    if let Some(volume) = moved {
        return Availability::RelocationPending {
            candidate_path: volume.mount_path.clone(),
            identity: identity.value,
        };
    }
    if let Some(conflict) = snapshot
        .volumes
        .iter()
        .find(|volume| same_mount(record, &volume.mount_path))
    {
        return conflict_at(conflict);
    }
    Availability::Unavailable
}

/// Whether an observed volume is a network volume for path-only network
/// matching.
fn is_network_volume(volume: &ObservedVolume) -> bool {
    volume.kind == VolumeKind::Network
        || volume.identity.source == VolumeIdentitySource::NetworkIdentity
}

/// Network roots match a configured network identity when one is set, else
/// path-only against a network volume at the configured path. A different
/// volume at the configured path is a conflict; a matching identity at a
/// different path is relocation-pending.
fn network_availability(record: &LibraryPathRecord, snapshot: &VolumeSnapshot) -> Availability {
    let configured = if record.identity_source == VolumeIdentitySource::NetworkIdentity {
        record
            .identity_value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
    } else {
        None
    };
    if let Some(value) = configured {
        let identity = VolumeIdentity::new(VolumeIdentitySource::NetworkIdentity, value.to_owned());
        let mut moved: Option<&ObservedVolume> = None;
        for volume in &snapshot.volumes {
            if volume.identity != identity {
                continue;
            }
            if same_mount(record, &volume.mount_path) {
                return Availability::Available {
                    mount_path: volume.mount_path.clone(),
                };
            }
            if moved.is_none() {
                moved = Some(volume);
            }
        }
        if let Some(volume) = moved {
            return Availability::RelocationPending {
                candidate_path: volume.mount_path.clone(),
                identity: value.to_owned(),
            };
        }
        if let Some(conflict) = snapshot
            .volumes
            .iter()
            .find(|volume| same_mount(record, &volume.mount_path))
        {
            return conflict_at(conflict);
        }
        return Availability::Unavailable;
    }
    if let Some(observed) = snapshot
        .volumes
        .iter()
        .find(|volume| is_network_volume(volume) && same_mount(record, &volume.mount_path))
    {
        return Availability::Available {
            mount_path: observed.mount_path.clone(),
        };
    }
    if let Some(conflict) = snapshot
        .volumes
        .iter()
        .find(|volume| same_mount(record, &volume.mount_path))
    {
        return conflict_at(conflict);
    }
    Availability::Unavailable
}

/// Decide one Library Path's availability against one volume snapshot.
///
/// Pure: it reads only the record and snapshot (plus `path.exists()` for a
/// Local root's on-disk fallback), and never writes the Store, starts a
/// watcher, or renders anything. Forgotten records are excluded from matching
/// and report [`Availability::Unavailable`].
///
/// Rules:
/// - **Local**: an observed volume at the same mount path (using the record's
///   path identity policy) establishes availability, as does the root path
///   existing on disk.
/// - **Removable**: only volume identity establishes availability. A record
///   without a known removable identity is `Unavailable`. The same identity
///   at the same mount is `Available`; at a different mount it is
///   `RelocationPending`; a different volume at the last mount is `Conflict`.
///   A path match alone is never availability.
/// - **Network**: a configured network identity matches the observed volume's
///   identity; without one, a network volume at the configured path is
///   enough. The matching identity at another path is `RelocationPending`,
///   and a different volume at the configured path is `Conflict`.
#[must_use]
pub fn availability_for(record: &LibraryPathRecord, snapshot: &VolumeSnapshot) -> Availability {
    if record.forgotten {
        return Availability::Unavailable;
    }
    match record.kind {
        LibraryPathKind::Local => local_availability(record, snapshot),
        LibraryPathKind::Removable => removable_availability(record, snapshot),
        LibraryPathKind::Network => network_availability(record, snapshot),
    }
}

/// Evaluate every active (non-forgotten) Library Path record against
/// `snapshot`, returning `(record id, availability)` in registration order.
/// Forgotten records are excluded from matching.
#[must_use]
pub fn evaluate_availability(
    records: &[LibraryPathRecord],
    snapshot: &VolumeSnapshot,
) -> Vec<(String, Availability)> {
    records
        .iter()
        .filter(|record| !record.forgotten)
        .map(|record| (record.id.clone(), availability_for(record, snapshot)))
        .collect()
}

/// Map an availability decision to the Readiness the Settings view shows.
///
/// An `Available` root keeps a live `Scanning`/`Scanned` verdict — a probe
/// must not erase a scan that just finished — and otherwise lands `Idle`. A
/// root whose volume is gone lands `Offline`, a moved volume
/// `PendingRelocation`, and an occupied old mount `Conflict`.
fn readiness_for_availability(
    current: Option<&LibraryStatus>,
    availability: &Availability,
) -> LibraryStatus {
    match availability {
        Availability::Available { .. } => match current {
            Some(status @ (LibraryStatus::Scanning { .. } | LibraryStatus::Scanned(_))) => {
                status.clone()
            }
            _ => LibraryStatus::Idle,
        },
        Availability::Unavailable => LibraryStatus::Offline,
        Availability::RelocationPending { candidate_path, .. } => {
            LibraryStatus::PendingRelocation {
                candidate: candidate_path.clone(),
            }
        }
        Availability::Conflict { detail } => LibraryStatus::Conflict {
            detail: detail.clone(),
        },
    }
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
    /// Per-root Readiness: the scan worker's verdict, overlaid by the latest
    /// availability decision. A slot this module exposes.
    statuses: HashMap<PathBuf, LibraryStatus>,
    /// The standing Watch State choice per root. An unavailable volume keeps
    /// its choice (`Enabled`/`Warning`) even though its watcher is stopped.
    watch_states: HashMap<PathBuf, WatchState>,
    /// The latest availability decision per active (non-forgotten) record id.
    availabilities: HashMap<String, Availability>,
    /// Roots the live watcher is actually following right now. Kept separate
    /// from `watch_states` so an unavailable root keeps its standing choice
    /// without the module mistaking it for a running watch.
    active_watches: HashSet<PathBuf>,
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

    /// The latest availability decision for `root`'s Library Path, when a
    /// volume snapshot (or launch hydration) has evaluated it. Forgotten
    /// records report `None`.
    #[must_use]
    pub fn availability(&self, root: &Path) -> Option<Availability> {
        let record = self
            .records
            .iter()
            .find(|record| !record.forgotten && record_matches_root(record, root))?;
        self.availabilities.get(&record.id).cloned()
    }

    /// The latest availability decision for the record with `id`, when one
    /// has been evaluated. Forgotten records have no entry.
    #[must_use]
    pub fn availability_by_id(&self, id: &str) -> Option<Availability> {
        self.availabilities.get(id).cloned()
    }

    /// Whether `path` may be scanned or analysed right now.
    ///
    /// Paths outside every active (non-forgotten) Library Path record are
    /// eligible: ad-hoc roots were never bound to a volume identity. A path
    /// inside a record is eligible only when that record's latest availability
    /// decision is [`Availability::Available`] — an `Unavailable` volume, a
    /// `RelocationPending` root at its old mount, or a `Conflict` at the same
    /// mount all report false. A record never evaluated yet (no snapshot has
    /// settled it) does not block. The most specific (longest key) matching
    /// root decides, so a nested available root is not disabled by an
    /// unavailable outer root.
    #[must_use]
    pub fn is_path_available(&self, path: &Path) -> bool {
        let candidate = path.to_string_lossy();
        let mut matching: Option<(&LibraryPathRecord, usize)> = None;
        for record in &self.records {
            if record.forgotten {
                continue;
            }
            let root = record.last_mount_path.to_string_lossy();
            if !is_within(&root, &candidate, record.path_policy) {
                continue;
            }
            let key_len = path_key(&root, record.path_policy).len();
            if matching.is_none_or(|(_, best)| key_len > best) {
                matching = Some((record, key_len));
            }
        }
        let Some((record, _)) = matching else {
            return true;
        };
        match self.availabilities.get(&record.id) {
            None => true,
            Some(availability) => matches!(availability, Availability::Available { .. }),
        }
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
        self.active_watches.clear();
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
            self.availabilities.remove(&record.id);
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

    /// Apply one observed volume snapshot to every active Library Path.
    ///
    /// This is the probe-driven edge of the fact-set: availability, readiness,
    /// `last_seen`, and the live watchers follow the pure
    /// [`evaluate_availability`] decision without a manual rescan and without
    /// writing the Application Store. An available root with a standing
    /// `Enabled` (or retried `Warning`) Watch State is watched if it is not
    /// already; a root whose volume left is unwatched while its Watch State
    /// choice, record, and Store rows stand. `Enabled` roots on unavailable
    /// volumes are never asked to start, so they do not degrade to `Warning`
    /// and a volume that returns later starts following again. Forgotten
    /// records are excluded from matching and are not watched.
    pub fn apply_volume_snapshot(&mut self, snapshot: &VolumeSnapshot) {
        let decisions = evaluate_availability(&self.records, snapshot);
        let now = SystemTime::now();
        let mut availabilities = HashMap::with_capacity(decisions.len());
        let mut roots = Vec::with_capacity(decisions.len());
        for (id, availability) in decisions {
            let Some(record) = self.records.iter_mut().find(|record| record.id == id) else {
                continue;
            };
            if matches!(availability, Availability::Available { .. }) {
                record.last_seen = Some(now);
            }
            let root = record.last_mount_path.clone();
            availabilities.insert(id, availability.clone());
            roots.push((root, availability));
        }
        self.availabilities = availabilities;

        let mut available_roots = HashSet::new();
        let mut to_start = Vec::new();
        for (root, availability) in &roots {
            let current = self.statuses.get(root);
            let status = readiness_for_availability(current, availability);
            self.statuses.insert(root.clone(), status);
            if matches!(availability, Availability::Available { .. }) {
                available_roots.insert(root.clone());
                if matches!(
                    self.watch_states.get(root),
                    Some(WatchState::Enabled | WatchState::Warning(_))
                ) && !self.active_watches.contains(root)
                {
                    to_start.push(root.clone());
                }
            }
        }

        let no_longer_available: Vec<PathBuf> = self
            .active_watches
            .iter()
            .filter(|root| !available_roots.contains(*root))
            .cloned()
            .collect();
        for root in no_longer_available {
            self.stop_watching(&root);
        }
        for root in to_start {
            let verdict = self.drive_watch(&root, true);
            self.watch_states.insert(root, verdict);
        }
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
    /// fact-set from the Settings loaded at launch. Availability is evaluated
    /// against an empty snapshot, so a Local root present on disk starts
    /// `Idle`, a root that left disk is reported `Offline`, and removable or
    /// network roots start `Offline` until the Composition Root applies the
    /// first observed volume snapshot. Every registered root's recorded Watch
    /// State is **asked for again** rather than copied in — only for roots
    /// currently available.
    ///
    /// The recorded Watch State is the user's standing choice, not a
    /// diagnostic to replay: on an available root `Enabled` starts the
    /// root's watcher and `Warning` is retried, because a Warning is a
    /// verdict about a condition that may have been fixed while the app was
    /// closed. Either way the session lands the verdict THIS attempt
    /// produced, so the Settings View is never reporting a stale one. On an
    /// unavailable root the standing choice (`Enabled`) is kept but no watch
    /// is started — the root would otherwise fail on a missing mount and
    /// degrade to `Warning`; when the volume returns,
    /// [`Self::apply_volume_snapshot`] starts the watcher. `Disabled` starts
    /// nothing and is not even asked to drop anything — at launch no watcher
    /// is running yet.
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
        self.statuses.clear();
        self.watch_states.clear();
        self.availabilities.clear();
        self.active_watches.clear();
        self.pending_rescan.clear();

        let decisions = evaluate_availability(&self.records, &VolumeSnapshot::default());
        for (id, availability) in decisions {
            let Some(root) = self
                .records
                .iter()
                .find(|record| record.id == id)
                .map(|record| record.last_mount_path.clone())
            else {
                continue;
            };
            self.availabilities.insert(id, availability.clone());
            let status = readiness_for_availability(None, &availability);
            self.statuses.insert(root.clone(), status);
            let recorded = loaded.watch_states.get(&root);
            let wants_watching =
                matches!(recorded, Some(WatchState::Enabled | WatchState::Warning(_)));
            let state = if !wants_watching {
                WatchState::Disabled
            } else if matches!(availability, Availability::Available { .. }) {
                self.drive_watch(&root, true)
            } else {
                WatchState::Enabled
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
        let to_request = self.collect_fs_event_rescans(changed_paths);
        for lib_path in to_request {
            self.request_scan(lib_path);
        }
    }

    /// The collect half of [`Self::on_fs_events`]: match one debounced batch
    /// to roots, defer roots that are mid-scan, and return the roots that
    /// should be requested now WITHOUT issuing the scan request.
    ///
    /// **Wiring operation.** The Composition Root's filesystem-event
    /// forwarder calls this under the Library Session lock, drops the lock,
    /// and only then requests the returned roots. That order matters because
    /// the Scan Service consults [`LibraryRootAvailability`], which locks the
    /// same session: requesting while the lock is held would deadlock.
    pub fn collect_fs_event_rescans(&mut self, changed_paths: &[PathBuf]) -> Vec<PathBuf> {
        if self.watch.is_none() {
            return Vec::new();
        }
        let mut roots: Vec<PathBuf> = Vec::new();
        for changed_path in changed_paths {
            if let Some(lib_path) = self.find_library_path(changed_path)
                && !roots.contains(&lib_path)
            {
                roots.push(lib_path);
            }
        }

        let mut to_request = Vec::new();
        for lib_path in roots {
            if self.is_scanning(&lib_path) {
                self.pending_rescan.insert(lib_path);
            } else {
                to_request.push(lib_path);
            }
        }
        to_request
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
    /// Watch State. A known-unavailable root records the standing `Enabled`
    /// choice without asking the watcher to start: watching a missing mount
    /// would only produce a stale `Warning`, and
    /// [`Self::apply_volume_snapshot`] starts the watch once the volume is
    /// back.
    fn drive_watch(&mut self, root: &Path, watching: bool) -> WatchState {
        if !watching {
            self.stop_watching(root);
            return WatchState::Disabled;
        }
        if let Some(availability) = self.availability(root)
            && !matches!(availability, Availability::Available { .. })
        {
            self.stop_watching(root);
            return WatchState::Enabled;
        }
        match self.start_watching(root) {
            Ok(()) => {
                self.active_watches.insert(root.to_path_buf());
                WatchState::Enabled
            }
            Err(reason) => {
                self.active_watches.remove(root);
                WatchState::Warning(reason)
            }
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
        let was_active = self.active_watches.remove(root);
        if was_active
            && let Some(watch) = self.watch.as_mut()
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
                if let Some(availability) = self.availability(root)
                    && !matches!(availability, Availability::Available { .. })
                {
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

/// [`RootAvailability`] over the live Library Session for the scan and
/// analysis workers.
///
/// The workers run off the UI thread and never hold the Library Session lock
/// while doing scan or analysis work, so this adapter locks the session only
/// for the availability lookup itself and asks
/// [`LibraryPaths::is_path_available`]. Callers that already hold the Library
/// Session lock must not call it directly (the Composition Root's watcher
/// forwarder collects scan roots under the lock and requests them after
/// dropping it).
pub struct LibraryRootAvailability {
    library: Arc<Mutex<LibrarySession>>,
}

impl LibraryRootAvailability {
    /// Build the live adapter over the shared Library Session.
    #[must_use]
    pub fn new(library: Arc<Mutex<LibrarySession>>) -> Self {
        Self { library }
    }
}

impl RootAvailability for LibraryRootAvailability {
    fn is_path_available(&self, path: &Path) -> bool {
        self.library
            .lock_or_recover()
            .library_paths
            .is_path_available(path)
    }
}
