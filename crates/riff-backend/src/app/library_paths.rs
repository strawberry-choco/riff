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

use crate::app::fidelity_service::FidelityService;
use crate::app::fingerprint_service::Fingerprints;
use crate::app::pass_service::Passes;
use crate::app::scan_service::{ScanService, Scans};
use crate::app::state::{LibrarySession, LibraryStatus, PlaybackSession, WatchState};
use crate::app::store::{Settings, SettingsStore};
use crate::app::traits::{
    FilesystemWatch, LibraryPathKind, ObservedVolume, RootAvailability, VolumeIdentity,
    VolumeIdentitySource, VolumeKind, VolumeSnapshot,
};
use riff_library::domain::path_identity::{is_within, path_key};
use riff_persistence::path_identity::PathIdentityPolicy;
use riff_persistence::store::{
    LibraryMutationStore, LibraryPathRecord, RelocationCollision, RelocationPlan,
    RelocationPreview, RelocationPreviewStore, RelocationRequest, RelocationResult,
};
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

/// Whether `a` and `b` name the same path under `policy` (raw equality fast
/// path, then policy-key equality).
fn paths_match(a: &Path, b: &Path, policy: PathIdentityPolicy) -> bool {
    if a == b {
        return true;
    }
    path_key(&a.to_string_lossy(), policy) == path_key(&b.to_string_lossy(), policy)
}

/// Whether `record` names `root` by raw spelling or by policy-key equality
/// under the record's own policy.
fn record_matches_root(record: &LibraryPathRecord, root: &Path) -> bool {
    paths_match(&record.last_mount_path, root, record.path_policy)
}

/// The normalized comparison key for `record`'s stored path under its own
/// path identity policy — the path key Diagnostics shows.
#[must_use]
pub fn path_key_for_record(record: &LibraryPathRecord) -> String {
    path_key(
        &record.last_mount_path.to_string_lossy(),
        record.path_policy,
    )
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
    paths_match(&record.last_mount_path, mount_path, record.path_policy)
}

/// Whether `source` can establish removable-volume identity.
fn is_removable_identity_source(source: VolumeIdentitySource) -> bool {
    matches!(
        source,
        VolumeIdentitySource::StableVolumeId
            | VolumeIdentitySource::CollectionMarker
            | VolumeIdentitySource::RemovableLabel
    )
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
    if !is_removable_identity_source(record.identity_source) {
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

/// A network record's explicitly configured identity value, when one is set.
fn configured_network_identity(record: &LibraryPathRecord) -> Option<&str> {
    if record.identity_source != VolumeIdentitySource::NetworkIdentity {
        return None;
    }
    record
        .identity_value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// Network roots match a configured network identity when one is set, else
/// path-only against a network volume at the configured path. A different
/// volume at the configured path is a conflict; a matching identity at a
/// different path is relocation-pending.
fn network_availability(record: &LibraryPathRecord, snapshot: &VolumeSnapshot) -> Availability {
    let configured = configured_network_identity(record);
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

/// The automatic Path Type suggestion for a Library Path at `path`: the
/// observed volume's kind when the snapshot has one, else the mount path's
/// shape (`/Volumes`, `/media`, `/run/media`, `/mnt`, or a non-system Windows
/// drive suggest Removable). Advisory only — the persisted record kind stays
/// the user's choice.
#[must_use]
pub fn suggest_kind(volume: Option<&ObservedVolume>, path: &Path) -> LibraryPathKind {
    match volume.map(|volume| volume.kind) {
        Some(VolumeKind::Removable | VolumeKind::Optical) => LibraryPathKind::Removable,
        Some(VolumeKind::Network) => LibraryPathKind::Network,
        Some(VolumeKind::Local) => LibraryPathKind::Local,
        Some(VolumeKind::Unknown) | None => {
            if path_looks_removable(path) {
                LibraryPathKind::Removable
            } else {
                LibraryPathKind::Local
            }
        }
    }
}

/// Whether `path`'s spelling looks like a removable mount point when no
/// observed volume kind is available.
fn path_looks_removable(path: &Path) -> bool {
    let text = path.to_string_lossy().replace('\\', "/");
    if text.starts_with("/Volumes/")
        || text.starts_with("/media/")
        || text.starts_with("/run/media/")
        || text.starts_with("/mnt/")
    {
        return true;
    }
    let bytes = text.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && !bytes[0].eq_ignore_ascii_case(&b'C')
}

/// Whether an observed volume can be the explicit Locate choice for
/// `record`: a Local record accepts any volume at the chosen root, a
/// Removable record needs its identity (or adopts one when it had none), and
/// a Network record matches its configured identity or a network volume when
/// path-only.
fn locatable_volume(record: &LibraryPathRecord, volume: &ObservedVolume) -> bool {
    match record.kind {
        LibraryPathKind::Local => true,
        LibraryPathKind::Removable => removable_record_identity(record)
            .map_or(volume.identity.is_removable(), |identity| {
                identity == volume.identity
            }),
        LibraryPathKind::Network => match configured_network_identity(record) {
            Some(value) => {
                volume.identity
                    == VolumeIdentity::new(VolumeIdentitySource::NetworkIdentity, value.to_owned())
            }
            None => is_network_volume(volume),
        },
    }
}

/// What an explicit Locate candidate selection did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocateOutcome {
    /// The candidate mounted the record's identity at its registered mount;
    /// the snapshot was re-applied and the root is available again.
    Reapplied,
    /// A forgotten record was re-enabled at `root` with the chosen mount path.
    Reenabled {
        /// The mount path the record now names.
        root: PathBuf,
    },
    /// The candidate is a different mount for the record's volume; it is
    /// pinned as `RelocationPending` for ticket 08's preview/confirm flow.
    RelocationPending {
        /// The chosen candidate mount path.
        candidate: PathBuf,
    },
    /// The candidate does not match the record's identity or kind.
    NoMatch,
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
    /// The latest observed volume snapshot. Kept so Path Type suggestions,
    /// Diagnostics, and Locate candidate checks read the same observation the
    /// availability decision did.
    snapshot: VolumeSnapshot,
    /// Explicit Locate candidates pinned per active record id until the
    /// observed volume leaves or the relocation preview/confirm flow clears
    /// them (ticket 08).
    relocation_candidates: HashMap<String, (PathBuf, String)>,
    /// Monotonic revision of the Settings-facing Library Path state; the
    /// frontend pump rebuilds its row views when it moves.
    revision: u64,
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

    /// The Settings-facing Library Path state's monotonic revision: bumped on
    /// every record, availability, readiness, or watch-state change so the
    /// frontend pump rebuilds its rows without waiting for a scan.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    /// The latest observed volume mounted at `root` under the matching
    /// record's path identity policy, when one has been observed.
    #[must_use]
    pub fn observed_volume(&self, root: &Path) -> Option<&ObservedVolume> {
        let policy = self
            .records
            .iter()
            .find(|record| record_matches_root(record, root))
            .map_or_else(platform_default_policy, |record| record.path_policy);
        self.observed_volume_at(root, policy)
    }

    fn observed_volume_at(
        &self,
        root: &Path,
        policy: PathIdentityPolicy,
    ) -> Option<&ObservedVolume> {
        self.snapshot
            .volumes
            .iter()
            .find(|volume| paths_match(root, &volume.mount_path, policy))
    }

    /// The automatic Path Type suggestion for `root`: reads the latest
    /// observed volume at the root and falls back to the path shape. Advisory
    /// only; the record's persisted kind is never changed by this read.
    #[must_use]
    pub fn suggested_kind(&self, root: &Path) -> LibraryPathKind {
        suggest_kind(self.observed_volume(root), root)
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
            self.bump();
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
        self.bump();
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
            self.relocation_candidates.remove(&record.id);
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
        self.bump();
    }

    /// Forget the Library Path at `root`: mark its record forgotten, stop
    /// following it, and persist the records, keeping the record and its
    /// catalog rows for a later Locate. The root leaves `paths()` and
    /// automatic matching, availability, and watchers; Remove (`retire`) is
    /// the only operation that deletes rows. Returns whether an active record
    /// was forgotten.
    pub fn forget(&mut self, root: &Path, settings: &mut dyn SettingsStore) -> bool {
        let Some(index) = self
            .records
            .iter()
            .position(|record| !record.forgotten && record_matches_root(record, root))
        else {
            return false;
        };
        let stored_path = self.records[index].last_mount_path.clone();
        let id = self.records[index].id.clone();
        self.records[index].forgotten = true;
        self.stop_watching(root);
        if stored_path != root {
            self.stop_watching(&stored_path);
        }
        self.availabilities.remove(&id);
        self.relocation_candidates.remove(&id);
        for path in [root, stored_path.as_path()] {
            self.statuses.remove(path);
            self.watch_states.remove(path);
        }
        self.sync_paths();
        if let Err(e) = settings.save_library_path_records(&self.records) {
            tracing::warn!("Failed to save library path records: {e}");
        }
        if let Err(e) = settings.save_watch_states(&self.watch_states) {
            tracing::warn!("Failed to save watch states: {e}");
        }
        self.bump();
        true
    }

    /// Choose the Path Type for the active Library Path at `root`, persist the
    /// record, and re-evaluate availability against the latest observed
    /// snapshot.
    ///
    /// Choosing `Removable` adopts a removable identity observed at the root
    /// when the record has none (a path alone never identifies a removable
    /// volume, so without one the root stays `Unavailable`); choosing
    /// `Network` keeps path-only matching until a network identity is
    /// explicitly configured; choosing `Local` returns to path-based
    /// availability. The stored mount path and every catalog row are
    /// untouched.
    pub fn set_kind(
        &mut self,
        root: &Path,
        kind: LibraryPathKind,
        settings: &mut dyn SettingsStore,
    ) {
        let observed = self.observed_volume(root).cloned();
        let Some(index) = self
            .records
            .iter()
            .position(|record| !record.forgotten && record_matches_root(record, root))
        else {
            tracing::warn!(
                "No active Library Path matches {}; Path Type unchanged",
                root.display()
            );
            return;
        };
        let record = &mut self.records[index];
        record.kind = kind;
        match kind {
            LibraryPathKind::Local => {
                record.identity_source = VolumeIdentitySource::LocalPath;
                record.identity_value = None;
            }
            LibraryPathKind::Network => {
                if record.identity_source != VolumeIdentitySource::NetworkIdentity {
                    record.identity_source = VolumeIdentitySource::NetworkIdentity;
                    record.identity_value = None;
                }
            }
            LibraryPathKind::Removable => {
                let has_identity = is_removable_identity_source(record.identity_source)
                    && record
                        .identity_value
                        .as_deref()
                        .is_some_and(|value| !value.trim().is_empty());
                if !has_identity {
                    if let Some(volume) = observed.filter(|volume| volume.identity.is_removable()) {
                        record.identity_source = volume.identity.source;
                        record.identity_value = Some(volume.identity.value.clone());
                    } else {
                        record.identity_source = VolumeIdentitySource::StableVolumeId;
                        record.identity_value = None;
                    }
                }
            }
        }
        if let Err(e) = settings.save_library_path_records(&self.records) {
            tracing::warn!("Failed to save library path records: {e}");
        }
        let snapshot = self.snapshot.clone();
        self.apply_volume_snapshot(&snapshot);
    }

    /// Resolve an explicit Locate choice for record `id` at `candidate_root`.
    ///
    /// A forgotten record is re-enabled at the chosen root (its stored mount
    /// path becomes `candidate_root`, the records are saved, and the latest
    /// snapshot is applied). An active record whose candidate volume matches
    /// its identity at the same mount re-applies the snapshot; at a different
    /// mount the candidate is pinned as `RelocationPending` for ticket 08's
    /// preview/confirm flow, never rewriting the stored path here. A
    /// candidate that does not match leaves the record unchanged.
    pub fn locate_candidate(
        &mut self,
        id: &str,
        candidate_root: &Path,
        settings: &mut dyn SettingsStore,
    ) -> LocateOutcome {
        let Some(index) = self.records.iter().position(|record| record.id == id) else {
            return LocateOutcome::NoMatch;
        };
        let record = self.records[index].clone();
        if record.forgotten {
            return if self.restore_forgotten(id, candidate_root, settings) {
                LocateOutcome::Reenabled {
                    root: candidate_root.to_path_buf(),
                }
            } else {
                LocateOutcome::NoMatch
            };
        }
        let Some(volume) = self
            .observed_volume_at(candidate_root, record.path_policy)
            .cloned()
        else {
            return LocateOutcome::NoMatch;
        };
        if !locatable_volume(&record, &volume) {
            return LocateOutcome::NoMatch;
        }
        let same = same_mount(&record, candidate_root);
        let mut adopted = false;
        if record.kind == LibraryPathKind::Removable && removable_record_identity(&record).is_none()
        {
            // An explicit Locate choice may establish the removable identity a
            // path-only registration lacked; this is the user's selection, not
            // an automatic path match.
            let target = &mut self.records[index];
            target.identity_source = volume.identity.source;
            target.identity_value = Some(volume.identity.value.clone());
            adopted = true;
        }
        if adopted && let Err(e) = settings.save_library_path_records(&self.records) {
            tracing::warn!("Failed to save library path records: {e}");
        }
        if same {
            let snapshot = self.snapshot.clone();
            self.apply_volume_snapshot(&snapshot);
            return if matches!(
                self.availability_by_id(id),
                Some(Availability::Available { .. })
            ) {
                LocateOutcome::Reapplied
            } else {
                LocateOutcome::NoMatch
            };
        }
        self.set_relocation_candidate(id, candidate_root.to_path_buf(), volume.identity.value);
        LocateOutcome::RelocationPending {
            candidate: candidate_root.to_path_buf(),
        }
    }

    /// Re-enable a forgotten record at `root`: un-forget it, adopt `root` as
    /// its stored mount path (and the observed volume's policy, when one is
    /// mounted there), save the records, and re-apply the latest snapshot.
    /// Returns whether a forgotten record with `id` existed.
    pub fn restore_forgotten(
        &mut self,
        id: &str,
        root: &Path,
        settings: &mut dyn SettingsStore,
    ) -> bool {
        let Some(index) = self
            .records
            .iter()
            .position(|record| record.id == id && record.forgotten)
        else {
            return false;
        };
        let policy = self
            .observed_volume_at(root, self.records[index].path_policy)
            .map(|volume| volume.path_policy);
        self.records[index].forgotten = false;
        self.records[index].last_mount_path = root.to_path_buf();
        if let Some(policy) = policy {
            self.records[index].path_policy = policy;
        }
        self.sync_paths();
        if let Err(e) = settings.save_library_path_records(&self.records) {
            tracing::warn!("Failed to save library path records: {e}");
        }
        let snapshot = self.snapshot.clone();
        self.apply_volume_snapshot(&snapshot);
        true
    }

    /// Pin `candidate` as record `id`'s Locate selection and surface
    /// `RelocationPending` readiness. Session state only: neither the record's
    /// stored path nor any Track/Playlist row moves. The preview/confirm flow
    /// (ticket 08) extends this hook and clears it with
    /// [`Self::clear_relocation_candidate`] on cancel. A candidate whose
    /// observed volume leaves is dropped by [`Self::apply_volume_snapshot`].
    pub fn set_relocation_candidate(&mut self, id: &str, candidate: PathBuf, identity: String) {
        let Some(index) = self
            .records
            .iter()
            .position(|record| record.id == id && !record.forgotten)
        else {
            return;
        };
        let root = self.records[index].last_mount_path.clone();
        self.relocation_candidates
            .insert(id.to_owned(), (candidate.clone(), identity.clone()));
        self.availabilities.insert(
            id.to_owned(),
            Availability::RelocationPending {
                candidate_path: candidate.clone(),
                identity,
            },
        );
        self.stop_watching(&root);
        self.statuses
            .insert(root, LibraryStatus::PendingRelocation { candidate });
        self.bump();
    }

    /// Clear a pinned Locate/relocation candidate (cancel or a closed preview
    /// — ticket 08) and re-evaluate availability against the latest snapshot.
    pub fn clear_relocation_candidate(&mut self, id: &str) {
        if self.relocation_candidates.remove(id).is_none() {
            return;
        }
        let snapshot = self.snapshot.clone();
        self.apply_volume_snapshot(&snapshot);
    }

    /// Start or stop following one root and persist the whole Watch State map
    /// as one write. A failed start degrades to a `Warning` carrying the
    /// diagnostic; either way the choice is durable.
    pub fn set_watch(&mut self, root: &Path, watching: bool, settings: &mut dyn SettingsStore) {
        let state = self.drive_watch(root, watching);
        self.watch_states.insert(root.to_path_buf(), state);
        self.save_watch_states(settings);
        self.bump();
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
        self.bump();
    }

    /// Report a root's Readiness. This is the slot the scan worker writes
    /// through instead of reaching into the session; Readiness is volatile
    /// session state, so nothing is persisted here.
    pub fn report_readiness(&mut self, root: &Path, status: LibraryStatus) {
        self.statuses.insert(root.to_path_buf(), status);
        self.bump();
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
        self.snapshot = snapshot.clone();
        // An explicit Locate pin stands only while the observed snapshot still
        // mounts that volume at the candidate path for an active record.
        self.relocation_candidates
            .retain(|id, (candidate, identity)| {
                self.records
                    .iter()
                    .any(|record| &record.id == id && !record.forgotten)
                    && snapshot.volumes.iter().any(|volume| {
                        volume.identity.value == *identity && &volume.mount_path == candidate
                    })
            });
        let decisions = evaluate_availability(&self.records, snapshot);
        let now = SystemTime::now();
        let mut availabilities = HashMap::with_capacity(decisions.len());
        let mut roots = Vec::with_capacity(decisions.len());
        let mut stale_pins = Vec::new();
        for (id, mut availability) in decisions {
            let pinned = self.relocation_candidates.get(&id).cloned();
            let Some(record) = self.records.iter_mut().find(|record| record.id == id) else {
                continue;
            };
            if let Some((candidate, identity)) = pinned {
                if matches!(availability, Availability::Available { .. }) {
                    stale_pins.push(id.clone());
                } else {
                    availability = Availability::RelocationPending {
                        candidate_path: candidate,
                        identity,
                    };
                }
            }
            if matches!(availability, Availability::Available { .. }) {
                record.last_seen = Some(now);
            }
            let root = record.last_mount_path.clone();
            availabilities.insert(id, availability.clone());
            roots.push((root, availability));
        }
        for id in stale_pins {
            self.relocation_candidates.remove(&id);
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
        self.bump();
    }

    /// Clear Library: the collection data is gone, so no root may keep
    /// claiming it is indexed. The roots themselves and their Watch States are
    /// Settings, and stand.
    pub fn clear_collection_data(&mut self) {
        for status in self.statuses.values_mut() {
            *status = LibraryStatus::default();
        }
        self.bump();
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
        self.relocation_candidates.clear();
        self.snapshot = VolumeSnapshot::default();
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
        self.bump();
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

    /// Apply the session half of a committed relocation: move the root
    /// record to the new mount and policy, move its Watch State and
    /// Readiness slots, stop watching the old root, and re-evaluate the given
    /// observed volume snapshot so the watcher rebinds to the new mount when
    /// the standing choice asks for one.
    ///
    /// The Application Store already committed the durable half in its one
    /// relocation transaction, so nothing here writes path rows or records.
    /// Only the Watch State map (which may record a watcher-start `Warning`
    /// for the new mount) is persisted through `settings`.
    fn apply_relocation_after_commit(
        &mut self,
        draft: &RelocationDraft,
        snapshot: &VolumeSnapshot,
        settings: &mut dyn SettingsStore,
    ) {
        let request = &draft.request;
        let Some(index) = self
            .records
            .iter()
            .position(|record| record.id == request.library_path_id && !record.forgotten)
        else {
            return;
        };
        let old_root = self.records[index].last_mount_path.clone();
        let watch = self
            .watch_states
            .remove(&old_root)
            .or_else(|| self.watch_states.remove(&request.old_root))
            .unwrap_or(WatchState::Disabled);
        self.watch_states.remove(&request.old_root);
        self.stop_watching(&old_root);
        if old_root != request.old_root {
            self.stop_watching(&request.old_root);
        }
        self.statuses.remove(&old_root);
        self.statuses.remove(&request.old_root);
        self.relocation_candidates.remove(&request.library_path_id);
        {
            let record = &mut self.records[index];
            record.last_mount_path.clone_from(&request.new_root);
            record.path_policy = request.new_policy;
            record
                .identity_value
                .clone_from(&draft.preview.volume_identity);
            record.last_seen = Some(SystemTime::now());
        }
        self.watch_states.insert(request.new_root.clone(), watch);
        self.statuses.remove(&request.new_root);
        self.sync_paths();
        let observed = snapshot.clone();
        self.apply_volume_snapshot(&observed);
        self.save_watch_states(settings);
        self.bump();
    }
}

// --- Relocation preview and confirmation (ticket 08) -----------------------

/// A relocation preview computed for one active Library Path and the
/// observed volume mounted at a candidate root, ready to display and
/// confirm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelocationDraft {
    /// The durable record id of the Library Path being relocated.
    pub library_path_id: String,
    /// The Library Path's user-facing label, for status wording.
    pub label: String,
    /// The request the Store previewed.
    pub request: RelocationRequest,
    /// The Store's read-only preview result (rewrites, counts, collisions).
    pub preview: RelocationPreview,
    /// The identity value observed for the candidate volume when the preview
    /// was built, even when the request leaves `expected_identity` unset
    /// for a path-only Local or Network Library Path.
    pub candidate_identity: String,
}

/// The live work the confirmation gate consults before a relocation may
/// commit: an active scan, analysis pass, or playback queue holding an
/// affected Track.
pub struct RelocationWork<'a> {
    /// The Library Scan front end.
    pub scans: &'a dyn Scans,
    /// The `ReplayGain` Pass front end.
    pub passes: &'a dyn Passes,
    /// The Fingerprint Pass front end.
    pub fingerprints: &'a dyn Fingerprints,
    /// The Fidelity Pass front end.
    pub fidelity: &'a dyn FidelityService,
    /// The playback session snapshot to inspect for affected queued Tracks.
    pub playback: &'a PlaybackSession,
}

/// Build the relocation preview for active Library Path `id` to the observed
/// volume at `candidate_root`.
///
/// The record supplies the old root and stored path identity policy; the
/// candidate volume in the session's latest snapshot supplies the new policy,
/// the observed identity, and the compatibility check (a path match alone
/// never qualifies a removable volume). The Store preview is read-only.
///
/// # Errors
/// Returns a user-facing message when the record is missing or forgotten, no
/// observed volume is mounted at the candidate root, that volume does not
/// match the Library Path's kind or identity, or the Store refuses the
/// preview.
pub fn build_relocation_preview(
    paths: &LibraryPaths,
    store: &dyn RelocationPreviewStore,
    id: &str,
    candidate_root: &Path,
) -> Result<RelocationDraft, String> {
    let record = paths
        .records
        .iter()
        .find(|record| record.id == id && !record.forgotten)
        .ok_or_else(|| format!("Library Path `{id}` is not an active registration"))?;
    let volume = paths
        .observed_volume_at(candidate_root, record.path_policy)
        .ok_or_else(|| {
            format!(
                "No observed volume is mounted at {} for Library Path `{}`",
                candidate_root.display(),
                record.label
            )
        })?;
    if !locatable_volume(record, volume) {
        return Err(format!(
            "The volume at {} does not match Library Path `{}`",
            volume.mount_path.display(),
            record.label
        ));
    }
    let expected_identity = match record.kind {
        LibraryPathKind::Removable => Some(volume.identity.value.clone()),
        LibraryPathKind::Network if record.identity_value.is_some() => {
            Some(volume.identity.value.clone())
        }
        LibraryPathKind::Local | LibraryPathKind::Network => None,
    };
    let request = RelocationRequest {
        library_path_id: record.id.clone(),
        old_root: record.last_mount_path.clone(),
        new_root: volume.mount_path.clone(),
        old_policy: record.path_policy,
        new_policy: volume.path_policy,
        expected_identity,
    };
    let preview = store
        .preview_relocation(&request)
        .map_err(|error| format!("Failed to preview relocation for {}: {error}", record.label))?;
    Ok(RelocationDraft {
        library_path_id: record.id.clone(),
        label: record.label.clone(),
        request,
        preview,
        candidate_identity: volume.identity.value.clone(),
    })
}

/// One collision rendered in user-facing words naming both spellings and the
/// reason it blocks confirmation.
#[must_use]
pub fn describe_relocation_collision(collision: &RelocationCollision) -> String {
    match collision {
        RelocationCollision::DestinationExists {
            source,
            destination,
        } => format!(
            "Destination already exists: {} would move to {}, which is occupied outside the relocation set",
            source.display(),
            destination.display()
        ),
        RelocationCollision::DuplicateDestination {
            source_a,
            source_b,
            destination,
        } => format!(
            "Two sources map to the same destination: {} and {} would both become {}",
            source_a.display(),
            source_b.display(),
            destination.display()
        ),
        RelocationCollision::RootOverlap { other_root, detail } => {
            format!("Root overlap with {}: {detail}", other_root.display())
        }
        RelocationCollision::PolicyReinterpretation { path_a, path_b } => format!(
            "Destination spellings compare equal under the new policy: {} and {}",
            path_a.display(),
            path_b.display()
        ),
    }
}

/// Why confirming `draft` is currently blocked by concurrent work, if it is.
///
/// A scan of the old or candidate root, any running analysis pass
/// (`ReplayGain`, Fingerprint, or Fidelity — conservative: an unrelated
/// pass also waits), or a playback queue that holds a Track under the old
/// root all refuse confirmation so no writer races the relocation rewrite or
/// keeps a stale Track identity.
#[must_use]
pub fn confirm_block_reason(draft: &RelocationDraft, work: &RelocationWork<'_>) -> Option<String> {
    let request = &draft.request;
    if work.scans.is_scanning(&request.old_root) || work.scans.is_scanning(&request.new_root) {
        return Some("A scan is running".to_owned());
    }
    if work.passes.is_running() || work.fingerprints.is_running() || work.fidelity.is_running() {
        return Some("An analysis pass is running".to_owned());
    }
    let root_text = request.old_root.to_string_lossy();
    let affected = |path: &str| is_within(&root_text, path, request.old_policy);
    if work.playback.queue.tracks.iter().any(|id| affected(&id.0))
        || work
            .playback
            .queue
            .current_track()
            .is_some_and(|id| affected(&id.0))
    {
        return Some("The playback queue contains a track under this Library Path".to_owned());
    }
    None
}

/// Confirm `draft`, applying its relocation to the Application Store as one
/// transaction and then moving the session's Library Path record, readiness,
/// Watch State, and watcher to the new mount.
///
/// Refuses without writing anything when the preview has collisions, the
/// concurrent-work gate is blocked, the Library Path record or pinned
/// candidate changed since the preview, or the fresh `snapshot` no longer
/// shows the same selected volume (identity and path policy) at the
/// candidate root. The Store additionally re-validates the rewrite set and
/// counts inside its commit transaction, so a catalog change after the
/// preview also refuses and leaves every row untouched.
///
/// # Errors
/// Returns a user-facing refusal or failure message; on any error the Store
/// and the Library Path session state are unchanged.
pub fn confirm_relocation(
    paths: &mut LibraryPaths,
    store: &mut dyn RelocationPreviewStore,
    settings: &mut dyn SettingsStore,
    draft: &RelocationDraft,
    work: &RelocationWork<'_>,
    snapshot: &VolumeSnapshot,
) -> Result<RelocationResult, String> {
    if !draft.preview.is_confirmable() {
        return Err(format!(
            "Relocation is blocked by {} collision(s); resolve them before confirming",
            draft.preview.collisions.len()
        ));
    }
    if let Some(reason) = confirm_block_reason(draft, work) {
        return Err(reason);
    }
    let Some(record) = paths
        .records
        .iter()
        .find(|record| record.id == draft.library_path_id && !record.forgotten)
        .cloned()
    else {
        return Err(format!(
            "Relocation preview is stale: Library Path `{}` is no longer active",
            draft.library_path_id
        ));
    };
    let request = &draft.request;
    if record.path_policy != request.old_policy
        || !paths_match(
            &record.last_mount_path,
            &request.old_root,
            record.path_policy,
        )
    {
        return Err(format!(
            "Relocation preview is stale: Library Path `{}` root or path policy changed since the preview",
            record.label
        ));
    }
    let identity_matches = match (
        record.identity_value.as_deref(),
        request.expected_identity.as_deref(),
    ) {
        (Some(known), Some(expected)) => known == expected,
        (known, None) => known == draft.preview.volume_identity.as_deref(),
        (None, Some(_)) => true,
    };
    if !identity_matches {
        return Err(format!(
            "Relocation preview is stale: Library Path `{}` volume identity changed since the preview",
            record.label
        ));
    }
    let pinned = matches!(
        paths.availability_by_id(&draft.library_path_id),
        Some(Availability::RelocationPending {
            candidate_path,
            identity,
        }) if paths_match(&candidate_path, &request.new_root, request.old_policy)
            && identity == draft.candidate_identity
    );
    if !pinned {
        return Err(format!(
            "Relocation preview is stale: the selected mount {} is no longer pending for {}",
            request.new_root.display(),
            record.label
        ));
    }
    let Some(volume) = snapshot
        .volumes
        .iter()
        .find(|volume| paths_match(&volume.mount_path, &request.new_root, request.new_policy))
    else {
        return Err(format!(
            "Relocation preview is stale: the selected volume is no longer mounted at {}",
            request.new_root.display()
        ));
    };
    if volume.identity.value != draft.candidate_identity {
        return Err(format!(
            "Relocation preview is stale: the selected volume at {} changed since the preview",
            request.new_root.display()
        ));
    }
    if volume.path_policy != request.new_policy {
        return Err(format!(
            "Relocation preview is stale: the selected volume's path policy at {} changed since the preview",
            request.new_root.display()
        ));
    }

    let plan = RelocationPlan::from_preview(&draft.preview, request.clone());
    let result = store
        .commit_relocation(&plan)
        .map_err(|error| format!("Relocation failed: {error}"))?;
    paths.apply_relocation_after_commit(draft, snapshot, settings);
    Ok(result)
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
