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
    VolumeIdentitySource, VolumeKind, VolumeObserver, VolumeSnapshot,
};
use riff_library::domain::path_identity::{is_within, key_is_within, path_key};
use riff_persistence::errors::StoreError;
use riff_persistence::path_identity::{PathIdentityPolicy, peel_verbatim_prefix};
use riff_persistence::store::{
    LibraryMutationStore, LibraryPathRecord, RelocationCollision, RelocationPlan,
    RelocationPreview, RelocationPreviewStore, RelocationRequest, library_path_id_for,
};
use riff_persistence::sync::MutexExt;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// A typed failure of the explicit relocation preview/confirmation flow.
#[derive(Debug, Clone)]
pub enum RelocationError {
    /// The Store refused or failed the preview or commit.
    Store(StoreError),
    /// The Store failed to preview a specific Library Path.
    PreviewFailed {
        /// User-facing label of the Library Path.
        label: String,
        /// Underlying store failure.
        error: StoreError,
    },
    /// The addressed Library Path is missing or forgotten.
    NotActive {
        /// The record id that was addressed.
        id: String,
    },
    /// No observed volume covers the candidate folder.
    NoObservedVolume {
        /// Candidate folder that no observed volume covers.
        candidate: PathBuf,
        /// The Library Path's label.
        label: String,
    },
    /// The observed volume does not match the Library Path's kind or identity.
    VolumeMismatch {
        /// The observed mount path.
        mount: PathBuf,
        /// The Library Path's label.
        label: String,
    },
    /// The preview carries blocking collisions.
    NotConfirmable {
        /// Number of blocking collisions.
        collisions: usize,
    },
    /// The preview or record is stale relative to live state.
    Stale(String),
    /// Concurrent work blocks confirmation.
    Blocked(String),
}

impl fmt::Display for RelocationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(error) => write!(f, "{error}"),
            Self::PreviewFailed { label, error } => {
                write!(f, "Failed to preview relocation for {label}: {error}")
            }
            Self::NotActive { id } => {
                write!(f, "Library Path `{id}` is not an active registration")
            }
            Self::NoObservedVolume { candidate, label } => write!(
                f,
                "No observed volume is mounted at {} for Library Path `{label}`",
                candidate.display()
            ),
            Self::VolumeMismatch { mount, label } => write!(
                f,
                "The volume at {} does not match Library Path `{label}`",
                mount.display()
            ),
            Self::NotConfirmable { collisions } => write!(
                f,
                "Relocation is blocked by {collisions} collision(s); resolve them before confirming"
            ),
            Self::Stale(message) | Self::Blocked(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for RelocationError {}

/// A typed failure of a Library Path configuration action (configured network
/// identity or the collection-marker opt-in).
#[derive(Debug, Clone)]
pub enum LibraryPathActionError {
    /// The Store failed to persist the record change.
    Store(StoreError),
    /// No active Library Path matched the root.
    NotActive,
    /// The action applies only to a Network Library Path.
    NotNetwork,
    /// The action applies only to a Removable (or optical) Library Path.
    NotRemovable,
    /// A collection marker needs a stable volume identity to pair with.
    NoStableIdentity,
    /// The mounted volume does not match this Library Path's stored identity.
    IdentityMismatch,
    /// The root is not currently mounted as the matching removable volume.
    NotMounted,
    /// The volume observer failed to write the marker file.
    MarkerWrite(String),
}

impl fmt::Display for LibraryPathActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(error) => write!(f, "{error}"),
            Self::NotActive => f.write_str("No active Library Path matches this folder"),
            Self::NotNetwork => {
                f.write_str("Network identity applies only to Network Library Paths")
            }
            Self::NotRemovable => {
                f.write_str("Collection markers apply only to Removable Library Paths")
            }
            Self::NoStableIdentity => {
                f.write_str("A collection marker requires a stable volume identity")
            }
            Self::IdentityMismatch => {
                f.write_str("The mounted volume does not match this Library Path's volume identity")
            }
            Self::NotMounted => f.write_str(
                "The removable volume must be mounted and available to write a collection marker",
            ),
            Self::MarkerWrite(reason) => {
                write!(f, "Could not write the collection marker: {reason}")
            }
        }
    }
}

impl std::error::Error for LibraryPathActionError {}

/// The marker file write a collection-marker opt-in needs: the volume mount
/// root, the Library Path record id to write, and the stable volume id that
/// becomes the record's volume check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkerWrite {
    /// The mounted volume root where `.riff-library` is written.
    pub mount_path: PathBuf,
    /// The Library Path record id written into the marker file.
    pub record_id: String,
    /// The observed stable volume id kept as the record's identity value.
    pub stable_id: String,
}

/// `path`'s policy key with the convertible Windows verbatim forms peeled
/// off through the shared [`peel_verbatim_prefix`] — a drive-letter or UNC
/// spelling compares as its plain form, while a volume-GUID or other
/// identity spelling stays verbatim, so comparison never mangles it.
fn comparable_key(path: &Path, policy: PathIdentityPolicy) -> String {
    path_key(&peel_verbatim_prefix(&path.to_string_lossy()), policy)
}

/// The deepest observed volume whose mount covers `root` (the mount is
/// `root` itself or an ancestor of it) under `policy`.
fn observed_volume_covering<'a>(
    snapshot: &'a VolumeSnapshot,
    root: &Path,
    policy: PathIdentityPolicy,
) -> Option<&'a ObservedVolume> {
    let root_key = comparable_key(root, policy);
    snapshot
        .volumes
        .iter()
        .filter(|volume| key_is_within(&comparable_key(&volume.mount_path, policy), &root_key))
        .max_by_key(|volume| comparable_key(&volume.mount_path, policy).len())
}

/// Whether `a` and `b` name the same path under `policy` (raw equality fast
/// path, then policy-key equality).
fn paths_match(a: &Path, b: &Path, policy: PathIdentityPolicy) -> bool {
    if a == b {
        return true;
    }
    comparable_key(a, policy) == comparable_key(b, policy)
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

/// Whether the volume mounted at `mount_path` carries the record's root: the
/// mount is the root itself or an ancestor of it. A Library Path is a folder on
/// a volume (for example `E:\Music` on the drive mounted at `E:\`), so the
/// volume that answers for it is the one mounted at the root or above it.
fn mount_carries_root(record: &LibraryPathRecord, mount_path: &Path) -> bool {
    let mount_key = comparable_key(mount_path, record.path_policy);
    let root_key = comparable_key(&record.last_mount_path, record.path_policy);
    key_is_within(&mount_key, &root_key)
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

/// Whether an observed volume is removable media or an optical disc.
fn is_removable_kind(volume: &ObservedVolume) -> bool {
    matches!(volume.kind, VolumeKind::Removable | VolumeKind::Optical)
}

/// Whether `volume` is the collection-marker candidate for `record`: the
/// marker file names the record id, the volume is removable/optical, and it
/// carries a real stable volume identity (a path or bare label is never a
/// marker volume check).
fn marker_matches_record(record: &LibraryPathRecord, volume: &ObservedVolume) -> bool {
    record.marker_opt_in
        && is_removable_kind(volume)
        && volume.identity.source == VolumeIdentitySource::StableVolumeId
        && !volume.identity.value.trim().is_empty()
        && volume.marker_id.as_deref() == Some(record.id.as_str())
}

/// Whether a label-only record's label matches `volume` (either the volume
/// label or an identity value carrying the same text).
fn label_matches_record(record: &LibraryPathRecord, volume: &ObservedVolume) -> bool {
    let Some(label) = record
        .identity_value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return false;
    };
    volume
        .label
        .as_deref()
        .is_some_and(|volume_label| volume_label.trim() == label)
        || volume.identity.value.trim() == label
}

/// The shared identity-match decision: find observed volumes matching the
/// record's identity (predicate), prefer an available same-mount match when
/// the identity source allows automatic availability, otherwise surface the
/// first matching volume as a relocation candidate, then a different volume at
/// the old mount as a conflict, then unavailable. A label-only identity never
/// takes the automatic same-mount path (`same_mount_available == false`).
fn identity_match_availability(
    record: &LibraryPathRecord,
    snapshot: &VolumeSnapshot,
    identity: &str,
    is_match: impl Fn(&ObservedVolume) -> bool,
    same_mount_available: bool,
) -> Availability {
    let mut moved: Option<&ObservedVolume> = None;
    for volume in &snapshot.volumes {
        if !is_match(volume) {
            continue;
        }
        if same_mount_available && mount_carries_root(record, &volume.mount_path) {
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
            identity: identity.to_owned(),
        };
    }
    if let Some(conflict) = snapshot
        .volumes
        .iter()
        .find(|volume| mount_carries_root(record, &volume.mount_path))
    {
        return conflict_at(conflict);
    }
    Availability::Unavailable
}

/// Collection-marker availability: the marker file must name this record on
/// a removable/optical volume with a stable volume identity. Same mount plus
/// the stored stable id is available; anything else the marker identifies is
/// a user-reviewable relocation candidate (a UUID change or a copied marker
/// never becomes silently available). Non-removable or path-only volumes are
/// ignored even if they carry the marker text.
fn marker_availability(record: &LibraryPathRecord, snapshot: &VolumeSnapshot) -> Availability {
    let stored_id = record
        .identity_value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if stored_id.is_none() {
        return Availability::Unavailable;
    }
    let candidates: Vec<&ObservedVolume> = snapshot
        .volumes
        .iter()
        .filter(|volume| marker_matches_record(record, volume))
        .collect();
    if let Some(available) = candidates.iter().find(|volume| {
        stored_id == Some(volume.identity.value.trim())
            && mount_carries_root(record, &volume.mount_path)
    }) {
        return Availability::Available {
            mount_path: available.mount_path.clone(),
        };
    }
    if let Some(candidate) = candidates
        .iter()
        .find(|volume| mount_carries_root(record, &volume.mount_path))
        .or_else(|| candidates.first())
    {
        return Availability::RelocationPending {
            candidate_path: candidate.mount_path.clone(),
            identity: candidate.identity.value.clone(),
        };
    }
    if let Some(conflict) = snapshot
        .volumes
        .iter()
        .find(|volume| mount_carries_root(record, &volume.mount_path))
    {
        return conflict_at(conflict);
    }
    Availability::Unavailable
}

/// The path identity policy of the observed volume that matches `record`
/// for policy refresh, if any: Local by mount path, Removable by marker,
/// identity, or label-at-mount, Network by configured identity or
/// path-only network mount.
fn observed_policy_for_record(
    record: &LibraryPathRecord,
    snapshot: &VolumeSnapshot,
) -> Option<PathIdentityPolicy> {
    let volume = match record.kind {
        LibraryPathKind::Local => snapshot.volumes.iter().find(|volume| {
            paths_match(
                &record.last_mount_path,
                &volume.mount_path,
                record.path_policy,
            )
        }),
        LibraryPathKind::Removable => {
            if record.marker_opt_in
                || record.identity_source == VolumeIdentitySource::CollectionMarker
            {
                snapshot
                    .volumes
                    .iter()
                    .find(|volume| marker_matches_record(record, volume))
            } else {
                let identity = removable_record_identity(record)?;
                snapshot.volumes.iter().find(|volume| {
                    volume.identity == identity
                        || (record.identity_source == VolumeIdentitySource::RemovableLabel
                            && is_removable_kind(volume)
                            && label_matches_record(record, volume)
                            && mount_carries_root(record, &volume.mount_path))
                })
            }
        }
        LibraryPathKind::Network => {
            if let Some(value) = configured_network_identity(record) {
                let identity =
                    VolumeIdentity::new(VolumeIdentitySource::NetworkIdentity, value.to_owned());
                snapshot
                    .volumes
                    .iter()
                    .find(|volume| volume.identity == identity)
            } else {
                snapshot.volumes.iter().find(|volume| {
                    is_network_volume(volume) && mount_carries_root(record, &volume.mount_path)
                })
            }
        }
    };
    volume.map(|volume| volume.path_policy)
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

/// Local roots establish availability by path: an observed volume whose mount
/// carries the root, or the configured path existing on disk.
fn local_availability(record: &LibraryPathRecord, snapshot: &VolumeSnapshot) -> Availability {
    if let Some(observed) = snapshot
        .volumes
        .iter()
        .find(|volume| mount_carries_root(record, &volume.mount_path))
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

/// Removable roots require volume identity. A stable volume id (or a
/// collection marker paired with a stable volume check) at the same mount is
/// available; at a different mount it is relocation-pending; a different
/// volume at the last mount is a conflict. A label-only identity never
/// auto-matches: it is always a user-reviewable relocation candidate until the
/// user explicitly confirms it (and then only when it is the sole volume with
/// that label). A path match alone never establishes removable availability.
fn removable_availability(record: &LibraryPathRecord, snapshot: &VolumeSnapshot) -> Availability {
    if record.marker_opt_in || record.identity_source == VolumeIdentitySource::CollectionMarker {
        return marker_availability(record, snapshot);
    }
    let Some(identity) = removable_record_identity(record) else {
        return Availability::Unavailable;
    };
    if record.identity_source == VolumeIdentitySource::RemovableLabel {
        let matches: Vec<&ObservedVolume> = snapshot
            .volumes
            .iter()
            .filter(|volume| volume.identity == identity)
            .collect();
        if record.label_confirmed
            && matches.len() == 1
            && mount_carries_root(record, &matches[0].mount_path)
            && matches[0].identity == identity
        {
            return Availability::Available {
                mount_path: matches[0].mount_path.clone(),
            };
        }
        return identity_match_availability(
            record,
            snapshot,
            &identity.value,
            |volume| volume.identity == identity,
            false,
        );
    }
    identity_match_availability(
        record,
        snapshot,
        &identity.value,
        |volume| volume.identity == identity,
        true,
    )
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
        return identity_match_availability(
            record,
            snapshot,
            value,
            |volume| volume.identity == identity,
            true,
        );
    }
    if let Some(observed) = snapshot
        .volumes
        .iter()
        .find(|volume| is_network_volume(volume) && mount_carries_root(record, &volume.mount_path))
    {
        return Availability::Available {
            mount_path: observed.mount_path.clone(),
        };
    }
    if let Some(conflict) = snapshot
        .volumes
        .iter()
        .find(|volume| mount_carries_root(record, &volume.mount_path))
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
        LibraryPathKind::Removable => {
            if record.marker_opt_in
                || record.identity_source == VolumeIdentitySource::CollectionMarker
            {
                marker_matches_record(record, volume)
            } else {
                match removable_record_identity(record) {
                    None => volume.identity.is_removable(),
                    Some(identity) => {
                        volume.identity == identity
                            || (record.identity_source == VolumeIdentitySource::RemovableLabel
                                && is_removable_kind(volume)
                                && label_matches_record(record, volume))
                    }
                }
            }
        }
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
    /// The candidate is a different location for the record's volume; it is
    /// pinned as `RelocationPending` for ticket 08's preview/confirm flow.
    RelocationPending {
        /// The chosen candidate folder.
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

/// The one owner of the "persist what an observed-snapshot apply changed"
/// policy: save the updated Library Path records when the apply produced any,
/// and the Watch State map when the caller asks for it (the relocation
/// confirm moves a Watch State as well as a record). A save failure is logged
/// as a warning and never panics; a failing records save does not stop the
/// watch-state save.
#[allow(
    clippy::implicit_hasher,
    reason = "the SettingsStore port itself takes a std-Hasher HashMap"
)]
pub fn persist_snapshot_changes(
    settings: &mut dyn SettingsStore,
    records: Option<Vec<LibraryPathRecord>>,
    watch_states: Option<&HashMap<PathBuf, WatchState>>,
) {
    if let Some(records) = records
        && let Err(error) = settings.save_library_path_records(&records)
    {
        tracing::warn!("Failed to save updated Library Path policies: {error}");
    }
    if let Some(watch_states) = watch_states
        && let Err(error) = settings.save_watch_states(watch_states)
    {
        tracing::warn!("Failed to save watch states: {error}");
    }
}

/// Apply an observed volume snapshot to the live Library Session and persist
/// whatever the apply changed: the session half runs under the Library
/// Session lock, the Store saves run after the lock is released. The one
/// entry point the launch availability pass and the volume poll worker use.
pub fn apply_and_persist_volume_snapshot(
    library: &Arc<Mutex<LibrarySession>>,
    snapshot: &VolumeSnapshot,
    settings: &mut dyn SettingsStore,
) {
    let records = library
        .lock_or_recover()
        .library_paths
        .apply_volume_snapshot_session(snapshot);
    persist_snapshot_changes(settings, records, None);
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
    /// The default path identity policy new/legacy Local records start with.
    /// Injected by the Composition Root from the platform adapter's fact; the
    /// app layer names no `#[cfg]` and defaults to exact-byte comparison.
    default_policy: PathIdentityPolicy,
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

    /// Inject the default path identity policy for Local registrations. The
    /// Composition Root calls this before hydration with the adapter's
    /// platform default; tests may set it explicitly.
    pub fn set_default_policy(&mut self, policy: PathIdentityPolicy) {
        self.default_policy = policy;
    }

    /// Builder form of [`Self::set_default_policy`].
    #[must_use]
    pub fn with_default_policy(mut self, policy: PathIdentityPolicy) -> Self {
        self.default_policy = policy;
        self
    }

    /// The latest observed volume snapshot this module applied. A cheap
    /// in-memory read for callers (UI candidate lists, diagnostics) that must
    /// not call `VolumeObserver::snapshot` on the UI thread.
    #[must_use]
    pub fn snapshot(&self) -> &VolumeSnapshot {
        &self.snapshot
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

    /// The latest observed volume carrying `root` under the matching record's
    /// path identity policy, when one has been observed: the volume mounted at
    /// `root` or at an ancestor of it, since a Library Path is a folder on a
    /// volume (for example `E:\Music` on the volume mounted at `E:\`).
    #[must_use]
    pub fn observed_volume(&self, root: &Path) -> Option<&ObservedVolume> {
        let policy = self
            .records
            .iter()
            .find(|record| record_matches_root(record, root))
            .map_or(self.default_policy, |record| record.path_policy);
        self.observed_volume_at(root, policy)
    }

    fn observed_volume_at(
        &self,
        root: &Path,
        policy: PathIdentityPolicy,
    ) -> Option<&ObservedVolume> {
        observed_volume_covering(&self.snapshot, root, policy)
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
        // `std::fs::canonicalize` returns the verbatim spelling on Windows
        // (`\\?\C:\Music`), and the plain spelling is what riff stores: peel
        // it at this boundary so the record, its id and its readiness slot
        // all carry the plain path. A volume-GUID or over-long spelling is
        // left verbatim by the peel.
        let canonical = std::fs::canonicalize(&path).unwrap_or(path);
        let canonical = PathBuf::from(peel_verbatim_prefix(&canonical.to_string_lossy()));
        let policy = self.default_policy;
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
        record.id = library_path_id_for(&canonical);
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
        self.apply_volume_snapshot(&snapshot, settings);
    }

    /// Resolve an explicit Locate choice for record `id` at `candidate_root`.
    ///
    /// A forgotten record is re-enabled at the chosen folder (its stored mount
    /// path becomes `candidate_root`, the records are saved, and the latest
    /// snapshot is applied). An active record whose covering volume matches
    /// its identity and already carries the stored root re-applies the
    /// snapshot; at any other location the chosen folder is pinned as
    /// `RelocationPending` for ticket 08's preview/confirm flow, never
    /// rewriting the stored path here. A candidate that no observed volume
    /// covers, or whose volume does not match, leaves the record unchanged.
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
        let same = mount_carries_root(&record, candidate_root);
        let mut adopted = false;
        if record.kind == LibraryPathKind::Removable && volume.identity.is_removable() {
            let lacks_identity = removable_record_identity(&record).is_none();
            let label_upgrade = record.identity_source == VolumeIdentitySource::RemovableLabel
                && volume.identity.source != VolumeIdentitySource::RemovableLabel;
            let target = &mut self.records[index];
            if lacks_identity {
                // An explicit Locate choice may establish the removable
                // identity a path-only registration lacked; this is the
                // user's selection, not an automatic path match.
                target.identity_source = volume.identity.source;
                target.identity_value = Some(volume.identity.value.clone());
                target.label_confirmed = false;
                adopted = true;
            } else if label_upgrade
                && target.identity_value.as_deref() != Some(&volume.identity.value)
            {
                // The user explicitly chose a volume whose stable id now
                // supersedes the label fallback.
                target.identity_source = volume.identity.source;
                target.identity_value = Some(volume.identity.value.clone());
                target.label_confirmed = false;
                adopted = true;
            }
        }
        if adopted && let Err(e) = settings.save_library_path_records(&self.records) {
            tracing::warn!("Failed to save library path records: {e}");
        }
        if same {
            let snapshot = self.snapshot.clone();
            self.apply_volume_snapshot(&snapshot, settings);
            match self.availability_by_id(id) {
                Some(Availability::Available { .. }) => return LocateOutcome::Reapplied,
                Some(Availability::RelocationPending { identity, .. }) => {
                    self.set_relocation_candidate(id, candidate_root.to_path_buf(), identity);
                    return LocateOutcome::RelocationPending {
                        candidate: candidate_root.to_path_buf(),
                    };
                }
                _ => return LocateOutcome::NoMatch,
            }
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
        self.apply_volume_snapshot(&snapshot, settings);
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
    pub fn clear_relocation_candidate(&mut self, id: &str, settings: &mut dyn SettingsStore) {
        if self.relocation_candidates.remove(id).is_none() {
            return;
        }
        let snapshot = self.snapshot.clone();
        self.apply_volume_snapshot(&snapshot, settings);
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

    /// Configure or clear a Network Library Path's explicit identity value.
    ///
    /// `Some(non-empty)` sets `NetworkIdentity` with that value (an identity
    /// match across mounts instead of path-only matching); `None` (or an empty
    /// string) returns the record to path-only Network matching while keeping
    /// its kind `Network`. The records are persisted and availability is
    /// re-evaluated against the latest snapshot.
    pub fn set_network_identity(
        &mut self,
        root: &Path,
        identity: Option<String>,
        settings: &mut dyn SettingsStore,
    ) -> Result<(), LibraryPathActionError> {
        let Some(index) = self
            .records
            .iter()
            .position(|record| !record.forgotten && record_matches_root(record, root))
        else {
            return Err(LibraryPathActionError::NotActive);
        };
        if self.records[index].kind != LibraryPathKind::Network {
            return Err(LibraryPathActionError::NotNetwork);
        }
        let previous = self.records.clone();
        let trimmed = identity
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        {
            let record = &mut self.records[index];
            record.identity_source = VolumeIdentitySource::NetworkIdentity;
            record.identity_value = trimmed;
        }
        if let Err(error) = settings.save_library_path_records(&self.records) {
            self.records = previous;
            return Err(LibraryPathActionError::Store(error));
        }
        let snapshot = self.snapshot.clone();
        self.apply_volume_snapshot(&snapshot, settings);
        Ok(())
    }

    /// Validate that the active Removable Library Path at `root` can opt into
    /// a collection marker and return the marker write to perform off the
    /// Library Session lock. Pure over session state: no I/O, no Store write.
    pub fn prepare_marker_opt_in(
        &self,
        root: &Path,
    ) -> Result<MarkerWrite, LibraryPathActionError> {
        let Some(record) = self
            .records
            .iter()
            .find(|record| !record.forgotten && record_matches_root(record, root))
        else {
            return Err(LibraryPathActionError::NotActive);
        };
        if record.kind != LibraryPathKind::Removable {
            return Err(LibraryPathActionError::NotRemovable);
        }
        let volume = self
            .observed_volume(root)
            .ok_or(LibraryPathActionError::NotMounted)?;
        if !is_removable_kind(volume) {
            return Err(LibraryPathActionError::NotMounted);
        }
        if volume.identity.source != VolumeIdentitySource::StableVolumeId
            || volume.identity.value.trim().is_empty()
        {
            return Err(LibraryPathActionError::NoStableIdentity);
        }
        let has_stable_identity = record.identity_source == VolumeIdentitySource::StableVolumeId
            && record
                .identity_value
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty());
        if has_stable_identity
            && record.identity_value.as_deref() != Some(volume.identity.value.as_str())
        {
            return Err(LibraryPathActionError::IdentityMismatch);
        }
        Ok(MarkerWrite {
            mount_path: volume.mount_path.clone(),
            record_id: record.id.clone(),
            stable_id: volume.identity.value.clone(),
        })
    }

    /// Commit an already-written collection marker (`prepared`): adopt the
    /// stable id as the volume check (`CollectionMarker` identity source) and
    /// persist the record. The caller wrote the marker file outside the
    /// Library Session lock; this re-locates the active record, persists the
    /// record change, updates the cached snapshot's marker id, and re-evaluates
    /// availability.
    pub fn commit_marker_opt_in(
        &mut self,
        root: &Path,
        prepared: &MarkerWrite,
        settings: &mut dyn SettingsStore,
    ) -> Result<(), LibraryPathActionError> {
        let Some(index) = self
            .records
            .iter()
            .position(|record| !record.forgotten && record_matches_root(record, root))
        else {
            return Err(LibraryPathActionError::NotActive);
        };
        if self.records[index].kind != LibraryPathKind::Removable {
            return Err(LibraryPathActionError::NotRemovable);
        }
        if self.records[index].id != prepared.record_id {
            return Err(LibraryPathActionError::NotActive);
        }
        let previous = self.records.clone();
        let policy = self.records[index].path_policy;
        let record_id = self.records[index].id.clone();
        {
            let target = &mut self.records[index];
            target.marker_opt_in = true;
            target.identity_source = VolumeIdentitySource::CollectionMarker;
            target.identity_value = Some(prepared.stable_id.clone());
            target.label_confirmed = false;
        }
        if let Err(error) = settings.save_library_path_records(&self.records) {
            self.records = previous;
            return Err(LibraryPathActionError::Store(error));
        }
        // The cached snapshot now observes the marker just written, so the
        // re-evaluation below sees it without calling the observer's snapshot
        // on the UI thread.
        if let Some(observed) = self
            .snapshot
            .volumes
            .iter_mut()
            .find(|candidate| paths_match(&candidate.mount_path, &prepared.mount_path, policy))
        {
            observed.marker_id = Some(record_id);
        }
        let snapshot = self.snapshot.clone();
        self.apply_volume_snapshot(&snapshot, settings);
        Ok(())
    }

    /// Enable or disable the opt-in collection marker for a Removable Library
    /// Path.
    ///
    /// Enabling requires a mounted removable volume carrying a stable volume
    /// identity; the stable id becomes the record's volume check
    /// (`identity_value`) while `identity_source` becomes `CollectionMarker`,
    /// and `<mount>/.riff-library` is written with the record id. Disabling
    /// clears the opt-in and restores the stable-id identity source; the
    /// existing marker file is left alone (riff never deletes user-visible
    /// files on a volume). Nothing is ever written without this explicit call.
    pub fn set_marker_opt_in(
        &mut self,
        root: &Path,
        enabled: bool,
        observer: &dyn VolumeObserver,
        settings: &mut dyn SettingsStore,
    ) -> Result<(), LibraryPathActionError> {
        if enabled {
            let prepared = self.prepare_marker_opt_in(root)?;
            observer
                .write_collection_marker(&prepared.mount_path, &prepared.record_id)
                .map_err(|error| LibraryPathActionError::MarkerWrite(error.to_string()))?;
            return self.commit_marker_opt_in(root, &prepared, settings);
        }
        let Some(index) = self
            .records
            .iter()
            .position(|record| !record.forgotten && record_matches_root(record, root))
        else {
            return Err(LibraryPathActionError::NotActive);
        };
        if self.records[index].kind != LibraryPathKind::Removable {
            return Err(LibraryPathActionError::NotRemovable);
        }
        let previous = self.records.clone();
        {
            let target = &mut self.records[index];
            target.marker_opt_in = false;
            if target.identity_source == VolumeIdentitySource::CollectionMarker {
                target.identity_source = VolumeIdentitySource::StableVolumeId;
            }
        }
        if let Err(error) = settings.save_library_path_records(&self.records) {
            self.records = previous;
            return Err(LibraryPathActionError::Store(error));
        }
        let snapshot = self.snapshot.clone();
        self.apply_volume_snapshot(&snapshot, settings);
        Ok(())
    }

    /// Apply one observed volume snapshot to every active Library Path.
    ///
    /// Before deciding availability, each active record adopts the observed
    /// volume's path identity policy when it differs, so a root recorded on
    /// one OS is never permanently locked to that OS's case/normalization
    /// rules; a changed policy is persisted (one record save, which also
    /// recomputes affected `tracks.path_key` rows) through `settings` unless
    /// the caller uses [`Self::apply_volume_snapshot_session`].
    ///
    /// This is the probe-driven edge of the fact-set: availability, readiness,
    /// `last_seen`, and the live watchers follow the pure
    /// [`evaluate_availability`] decision without a manual rescan. An
    /// available root with a standing `Enabled` (or retried `Warning`) Watch
    /// State is watched if it is not already; a root whose volume left is
    /// unwatched while its Watch State choice, record, and Store rows stand.
    /// `Enabled` roots on unavailable volumes are never asked to start, so
    /// they do not degrade to `Warning` and a volume that returns later
    /// starts following again. Forgotten records are excluded from matching
    /// and are not watched.
    pub fn apply_volume_snapshot(
        &mut self,
        snapshot: &VolumeSnapshot,
        settings: &mut dyn SettingsStore,
    ) {
        let records = self.apply_volume_snapshot_session(snapshot);
        persist_snapshot_changes(settings, records, None);
    }

    /// The session half of [`Self::apply_volume_snapshot`]: refresh observed
    /// path policies and apply availability/readiness/watchers, returning the
    /// updated record list when a policy changed and needs persisting. A
    /// worker can call this under the session lock and save the returned
    /// records after releasing it.
    pub fn apply_volume_snapshot_session(
        &mut self,
        snapshot: &VolumeSnapshot,
    ) -> Option<Vec<LibraryPathRecord>> {
        self.snapshot = snapshot.clone();
        let mut policies_changed = false;
        for record in &mut self.records {
            if record.forgotten {
                continue;
            }
            if let Some(policy) = observed_policy_for_record(record, snapshot)
                && policy != record.path_policy
            {
                record.path_policy = policy;
                policies_changed = true;
            }
        }
        // An explicit Locate pin stands only while the observed snapshot still
        // shows the pinned volume covering the candidate folder for an active
        // record. The candidate is the folder itself, so the volume mount may
        // be the folder or one of its ancestors.
        self.relocation_candidates
            .retain(|id, (candidate, identity)| {
                let Some(record) = self
                    .records
                    .iter()
                    .find(|record| &record.id == id && !record.forgotten)
                else {
                    return false;
                };
                observed_volume_covering(snapshot, candidate, record.path_policy)
                    .is_some_and(|volume| volume.identity.value == *identity)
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
        policies_changed.then(|| self.records.clone())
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
                    record.id = library_path_id_for(path);
                    record.path_policy = self.default_policy;
                    record
                })
                .collect()
        } else {
            loaded.library_path_records.clone()
        };
        for record in &mut records {
            if record.id.is_empty() {
                record.id = library_path_id_for(&record.last_mount_path);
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
        // The same canonicalize-then-peel the registration boundary applies,
        // so a changed path compares against plain stored roots (comparison
        // only — the matched root returned is the stored spelling).
        let canonical =
            std::fs::canonicalize(changed_path).unwrap_or_else(|_| changed_path.to_path_buf());
        let canonical_text = peel_verbatim_prefix(&canonical.to_string_lossy());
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
                    .map_or(self.default_policy, |record| record.path_policy);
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
    /// the standing choice asks for one. Returns the records needing a save
    /// (when the snapshot refresh changed a policy) and the updated Watch
    /// State map, so a worker can persist both after releasing the session
    /// lock.
    pub(crate) fn apply_relocation_after_commit_session(
        &mut self,
        draft: &RelocationDraft,
        snapshot: &VolumeSnapshot,
    ) -> (Option<Vec<LibraryPathRecord>>, HashMap<PathBuf, WatchState>) {
        let request = &draft.request;
        let Some(index) = self
            .records
            .iter()
            .position(|record| record.id == request.library_path_id && !record.forgotten)
        else {
            return (None, self.watch_states.clone());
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
            if record.identity_source == VolumeIdentitySource::RemovableLabel
                && record.kind == LibraryPathKind::Removable
            {
                // Explicit confirmation of a label-only identity is what lets
                // the confirmed label match the volume at this mount.
                record.label_confirmed = true;
            }
            record.last_seen = Some(SystemTime::now());
        }
        self.watch_states.insert(request.new_root.clone(), watch);
        self.statuses.remove(&request.new_root);
        self.sync_paths();
        let records = self.apply_volume_snapshot_session(snapshot);
        self.bump();
        (records, self.watch_states.clone())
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

/// The app-layer half of a relocation preview request: everything known from
/// the record and the cached volume snapshot, before any Store read. Built
/// under the Library Session lock (cheap) and handed to the background
/// relocation worker, which drops the lock before calling the Store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelocationPreviewJob {
    /// The Library Path record id.
    pub library_path_id: String,
    /// The Library Path's user-facing label.
    pub label: String,
    /// The Store preview request.
    pub request: RelocationRequest,
    /// The candidate volume's observed identity value.
    pub candidate_identity: String,
}

/// Build the Store preview request for active Library Path `id` to the folder
/// on the observed volume covering `candidate_root`. The chosen folder is the
/// request's new root. Pure over the session state: no Store read, no
/// filesystem access, no lock held after return.
///
/// # Errors
/// Returns [`RelocationError`] when the record is missing or forgotten, no
/// observed volume covers the candidate folder, or that volume does not
/// match the Library Path's kind or identity.
pub fn relocation_preview_job(
    paths: &LibraryPaths,
    id: &str,
    candidate_root: &Path,
) -> Result<RelocationPreviewJob, RelocationError> {
    let record = paths
        .records
        .iter()
        .find(|record| record.id == id && !record.forgotten)
        .ok_or_else(|| RelocationError::NotActive { id: id.to_owned() })?;
    let volume = paths
        .observed_volume_at(candidate_root, record.path_policy)
        .ok_or_else(|| RelocationError::NoObservedVolume {
            candidate: candidate_root.to_path_buf(),
            label: record.label.clone(),
        })?;
    if !locatable_volume(record, volume) {
        return Err(RelocationError::VolumeMismatch {
            mount: volume.mount_path.clone(),
            label: record.label.clone(),
        });
    }
    let expected_identity = match record.kind {
        LibraryPathKind::Removable => Some(volume.identity.value.clone()),
        LibraryPathKind::Network if record.identity_value.is_some() => {
            Some(volume.identity.value.clone())
        }
        LibraryPathKind::Local | LibraryPathKind::Network => None,
    };
    Ok(RelocationPreviewJob {
        library_path_id: record.id.clone(),
        label: record.label.clone(),
        request: RelocationRequest {
            library_path_id: record.id.clone(),
            old_root: record.last_mount_path.clone(),
            new_root: candidate_root.to_path_buf(),
            old_policy: record.path_policy,
            new_policy: volume.path_policy,
            expected_identity,
        },
        candidate_identity: volume.identity.value.clone(),
    })
}

/// Complete a preview job by reading the Store's read-only preview. No
/// Library Session lock is held here.
///
/// # Errors
/// Returns [`RelocationError::PreviewFailed`] when the Store refuses the
/// preview.
pub fn complete_relocation_preview(
    store: &dyn RelocationPreviewStore,
    job: &RelocationPreviewJob,
) -> Result<RelocationDraft, RelocationError> {
    let preview =
        store
            .preview_relocation(&job.request)
            .map_err(|error| RelocationError::PreviewFailed {
                label: job.label.clone(),
                error,
            })?;
    Ok(RelocationDraft {
        library_path_id: job.library_path_id.clone(),
        label: job.label.clone(),
        request: job.request.clone(),
        preview,
        candidate_identity: job.candidate_identity.clone(),
    })
}

/// Build the relocation preview for active Library Path `id` to the folder on
/// the observed volume covering `candidate_root`.
///
/// The record supplies the old root and stored path identity policy; the
/// covering candidate volume in the session's latest snapshot supplies the new
/// policy, the observed identity, and the compatibility check (a path match
/// alone never qualifies a removable volume). The chosen folder is the new
/// root, and the Store preview is read-only.
///
/// # Errors
/// Returns [`RelocationError`] when the record is missing or forgotten, no
/// observed volume covers the candidate folder, that volume does not match
/// the Library Path's kind or identity, or the Store refuses the preview.
pub fn build_relocation_preview(
    paths: &LibraryPaths,
    store: &dyn RelocationPreviewStore,
    id: &str,
    candidate_root: &Path,
) -> Result<RelocationDraft, RelocationError> {
    let job = relocation_preview_job(paths, id, candidate_root)?;
    complete_relocation_preview(store, &job)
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

/// Validate `draft` against the live Library Path state, the concurrent-work
/// gate, and the fresh `snapshot`, returning the Store plan to commit.
///
/// Pure and cheap (reads session state and the snapshot only); a worker calls
/// this under the Library Session lock, drops the lock, and commits the plan
/// off the lock. Refuses without writing anything when the preview has
/// collisions, the concurrent-work gate is blocked, the Library Path record
/// or pinned candidate changed since the preview, or the fresh `snapshot` no
/// longer shows the same selected volume (identity and path policy) at the
/// candidate root.
///
/// # Errors
/// Returns [`RelocationError`] naming the refusal or staleness reason.
#[allow(
    clippy::too_many_lines,
    reason = "one linear staleness validation walk naming each refusal reason"
)]
pub fn validate_relocation_confirmation(
    paths: &LibraryPaths,
    draft: &RelocationDraft,
    work: &RelocationWork<'_>,
    snapshot: &VolumeSnapshot,
) -> Result<RelocationPlan, RelocationError> {
    if !draft.preview.is_confirmable() {
        return Err(RelocationError::NotConfirmable {
            collisions: draft.preview.collisions.len(),
        });
    }
    if let Some(reason) = confirm_block_reason(draft, work) {
        return Err(RelocationError::Blocked(reason));
    }
    let Some(record) = paths
        .records
        .iter()
        .find(|record| record.id == draft.library_path_id && !record.forgotten)
        .cloned()
    else {
        return Err(RelocationError::Stale(format!(
            "Relocation preview is stale: Library Path `{}` is no longer active",
            draft.library_path_id
        )));
    };
    let request = &draft.request;
    if record.path_policy != request.old_policy
        || !paths_match(
            &record.last_mount_path,
            &request.old_root,
            record.path_policy,
        )
    {
        return Err(RelocationError::Stale(format!(
            "Relocation preview is stale: Library Path `{}` root or path policy changed since the preview",
            record.label
        )));
    }
    let marker_record =
        record.marker_opt_in || record.identity_source == VolumeIdentitySource::CollectionMarker;
    let identity_matches = if marker_record {
        request
            .expected_identity
            .as_deref()
            .is_none_or(|expected| expected == draft.candidate_identity)
            && draft.preview.volume_identity.as_deref() == Some(draft.candidate_identity.as_str())
    } else {
        match (
            record.identity_value.as_deref(),
            request.expected_identity.as_deref(),
        ) {
            (Some(known), Some(expected)) => known == expected,
            (known, None) => known == draft.preview.volume_identity.as_deref(),
            (None, Some(_)) => true,
        }
    };
    if !identity_matches {
        return Err(RelocationError::Stale(format!(
            "Relocation preview is stale: Library Path `{}` volume identity changed since the preview",
            record.label
        )));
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
        return Err(RelocationError::Stale(format!(
            "Relocation preview is stale: the selected mount {} is no longer pending for {}",
            request.new_root.display(),
            record.label
        )));
    }
    let Some(volume) = observed_volume_covering(snapshot, &request.new_root, request.new_policy)
    else {
        return Err(RelocationError::Stale(format!(
            "Relocation preview is stale: the selected volume is no longer mounted at {}",
            request.new_root.display()
        )));
    };
    if volume.identity.value != draft.candidate_identity {
        return Err(RelocationError::Stale(format!(
            "Relocation preview is stale: the selected volume at {} changed since the preview",
            request.new_root.display()
        )));
    }
    if marker_record {
        if !marker_matches_record(&record, volume) {
            return Err(RelocationError::Stale(format!(
                "Relocation preview is stale: the collection marker at {} no longer matches {}",
                request.new_root.display(),
                record.label
            )));
        }
    } else if record.kind == LibraryPathKind::Removable
        && record.identity_source == VolumeIdentitySource::RemovableLabel
        && !locatable_volume(&record, volume)
    {
        return Err(RelocationError::Stale(format!(
            "Relocation preview is stale: the label volume at {} no longer matches {}",
            request.new_root.display(),
            record.label
        )));
    }
    if volume.path_policy != request.new_policy {
        return Err(RelocationError::Stale(format!(
            "Relocation preview is stale: the selected volume's path policy at {} changed since the preview",
            request.new_root.display()
        )));
    }
    Ok(RelocationPlan::from_preview(
        &draft.preview,
        request.clone(),
    ))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A recording `SettingsStore` that can be switched to fail every save.
    struct RecordingSettings {
        saved_records: AtomicUsize,
        saved_watch_states: AtomicUsize,
        fail: bool,
    }

    impl RecordingSettings {
        fn new(fail: bool) -> Self {
            Self {
                saved_records: AtomicUsize::new(0),
                saved_watch_states: AtomicUsize::new(0),
                fail,
            }
        }
    }

    impl SettingsStore for RecordingSettings {
        fn load_settings(&self) -> Result<Settings, StoreError> {
            Ok(Settings::default())
        }

        fn save_scalars(
            &mut self,
            _scalars: &crate::app::state::ScalarSettings,
        ) -> Result<(), StoreError> {
            Ok(())
        }

        fn save_library_paths(&mut self, _paths: &[PathBuf]) -> Result<(), StoreError> {
            Ok(())
        }

        fn save_library_path_records(
            &mut self,
            _records: &[LibraryPathRecord],
        ) -> Result<(), StoreError> {
            self.saved_records.fetch_add(1, Ordering::Relaxed);
            if self.fail {
                return Err(StoreError::InvalidOperation("settings save failed".into()));
            }
            Ok(())
        }

        fn save_watch_states(
            &mut self,
            _states: &HashMap<PathBuf, WatchState>,
        ) -> Result<(), StoreError> {
            self.saved_watch_states.fetch_add(1, Ordering::Relaxed);
            if self.fail {
                return Err(StoreError::InvalidOperation("settings save failed".into()));
            }
            Ok(())
        }
    }

    fn snapshot_with_policy_change(mount: &Path, policy: PathIdentityPolicy) -> VolumeSnapshot {
        VolumeSnapshot {
            volumes: vec![ObservedVolume::new(
                mount.to_path_buf(),
                VolumeKind::Local,
                VolumeIdentity::new(
                    VolumeIdentitySource::LocalPath,
                    mount.to_string_lossy().into_owned(),
                ),
                policy,
            )],
        }
    }

    fn paths_with_local_record(mount: &Path) -> LibraryPaths {
        let mut paths = LibraryPaths::default();
        let mut record = LibraryPathRecord::local(mount.to_path_buf());
        record.id = "lp-test".to_owned();
        paths.hydrate(&Settings {
            library_path_records: vec![record],
            ..Settings::default()
        });
        paths
    }

    #[test]
    fn a_policy_change_persists_once_through_the_session_helper() {
        let mount = PathBuf::from("/mnt/policy-change");
        let session = Arc::new(Mutex::new(LibrarySession {
            library_paths: paths_with_local_record(&mount),
            ..LibrarySession::default()
        }));
        let snapshot = snapshot_with_policy_change(
            &mount,
            PathIdentityPolicy {
                case_insensitive: true,
                unicode_normalizing: false,
            },
        );
        let mut settings = RecordingSettings::new(false);
        apply_and_persist_volume_snapshot(&session, &snapshot, &mut settings);
        assert_eq!(settings.saved_records.load(Ordering::Relaxed), 1);
        assert_eq!(settings.saved_watch_states.load(Ordering::Relaxed), 0);
        // A second apply of the same snapshot is a no-op: the policy already
        // matches, so nothing is saved again.
        apply_and_persist_volume_snapshot(&session, &snapshot, &mut settings);
        assert_eq!(settings.saved_records.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_save_failure_only_warns_and_leaves_the_session_lock_healthy() {
        let mount = PathBuf::from("/mnt/save-failure");
        let session = Arc::new(Mutex::new(LibrarySession {
            library_paths: paths_with_local_record(&mount),
            ..LibrarySession::default()
        }));
        let snapshot = snapshot_with_policy_change(
            &mount,
            PathIdentityPolicy {
                case_insensitive: true,
                unicode_normalizing: false,
            },
        );
        let store = Mutex::new(RecordingSettings::new(true));
        {
            let mut settings = store.lock_or_recover();
            apply_and_persist_volume_snapshot(&session, &snapshot, &mut *settings);
            assert_eq!(settings.saved_records.load(Ordering::Relaxed), 1);
        }
        // Neither the session lock nor the settings lock was poisoned.
        assert!(!store.is_poisoned());
        assert!(!session.is_poisoned());
        assert_ne!(
            session.lock_or_recover().library_paths.records,
            [] as [riff_persistence::store::LibraryPathRecord; 0]
        );
    }

    #[test]
    fn persist_snapshot_changes_saves_records_and_watch_states_once_each() {
        let mut settings = RecordingSettings::new(false);
        let watch_states = HashMap::from([(PathBuf::from("/mnt/a"), WatchState::Enabled)]);
        persist_snapshot_changes(&mut settings, Some(Vec::new()), Some(&watch_states));
        assert_eq!(settings.saved_records.load(Ordering::Relaxed), 1);
        assert_eq!(settings.saved_watch_states.load(Ordering::Relaxed), 1);
    }

    /// Regression pin for the real pre-fix Diagnostics "Path key:" string.
    ///
    /// A record stored with a Windows verbatim spelling — what `register`
    /// used to persist on Windows, because `canonicalize` returns it — was
    /// handed to `path_key` unpeeled. `normalize_separators` collapses the
    /// leading `\\` to one `/`, so `\\?\C:\Music` under a case-insensitive
    /// policy renders `/?/c:/music`, not the plain `c:/music`.
    ///
    /// `path_key_for_record` itself does not peel (the standalone fix was
    /// dropped); Phase 2 rewrites stored data and Phase 1's ingestion peel
    /// stops new verbatim rows, so this string is the pre-fix behavior the
    /// end-to-end Diagnostics check must never see again.
    #[test]
    fn prefixed_stored_record_renders_the_pre_fix_diagnostics_key_string() {
        let mut record = LibraryPathRecord::local(PathBuf::from(r"\\?\C:\Music"));
        record.path_policy = PathIdentityPolicy {
            case_insensitive: true,
            unicode_normalizing: false,
        };
        assert_eq!(path_key_for_record(&record), "/?/c:/music");
    }

    /// The form-aware peel: a volume-GUID root has no plain equivalent, so
    /// `comparable_key` keeps it verbatim (the old unconditional strip turned
    /// it into the invalid `Volume{GUID}\Music`).
    #[test]
    fn comparable_key_keeps_a_volume_guid_root_verbatim() {
        let policy = PathIdentityPolicy::DEFAULT;
        let volume = Path::new(r"\\?\Volume{6f9a7c1e-2b3d-4f5a-9c8e-1a2b3c4d5e6f}\Music");
        assert_eq!(
            comparable_key(volume, policy),
            r"/?/Volume{6f9a7c1e-2b3d-4f5a-9c8e-1a2b3c4d5e6f}/Music"
        );
    }

    /// A drive-letter or UNC verbatim spelling still peels for comparison, so
    /// `\\?\C:\Music` and `C:\Music` share one key.
    #[test]
    fn comparable_key_peels_a_convertible_verbatim_spelling() {
        let policy = PathIdentityPolicy {
            case_insensitive: true,
            unicode_normalizing: false,
        };
        assert_eq!(
            comparable_key(Path::new(r"\\?\C:\Music"), policy),
            "c:/music"
        );
        assert_eq!(comparable_key(Path::new(r"C:\Music"), policy), "c:/music");
        // `normalize_separators` collapses the leading `\\` to one `/`.
        assert_eq!(
            comparable_key(Path::new(r"\\?\UNC\server\share\Music"), policy),
            "/server/share/music"
        );
    }
}
