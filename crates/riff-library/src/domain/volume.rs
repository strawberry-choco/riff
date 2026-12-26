//! Observed volumes: the facts a volume observation reports, and the neutral
//! change events it emits.
//!
//! These are pure domain data. An observer (the
//! [`VolumeObserver`](crate::infra::ports::VolumeObserver) port, implemented
//! by the platform adapters in `riff-infra` and by the fake
//! [`FakeVolumeObserver`](crate::test_support::FakeVolumeObserver) in tests)
//! reports mounted volumes, a stable identity where available, mount paths,
//! volume kind, read-only state, observed path policy, and neutral change
//! events. It never decides which Library Path is available, never touches
//! the Application Store, and carries no UI types.

use std::path::PathBuf;

pub use riff_persistence::path_identity::PathIdentityPolicy;
pub use riff_persistence::store::{LibraryPathKind, VolumeIdentitySource};

/// The kind of volume a mounted volume is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VolumeKind {
    /// Local disk.
    Local,
    /// Removable media (USB drive, memory card, optical disc).
    Removable,
    /// Mounted network share.
    Network,
    /// Optical disc.
    Optical,
    /// The observer could not classify the volume.
    Unknown,
}

/// A volume identity value together with the source it came from.
///
/// Equality is on `(source, value)`. A path-only identity
/// ([`VolumeIdentitySource::LocalPath`]) is never a removable identity: a
/// mount path alone never establishes removable-volume identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VolumeIdentity {
    /// Where the identity value came from.
    pub source: VolumeIdentitySource,
    /// The identity value: a volume GUID / UUID, a label, a configured
    /// network identity, a collection-marker value, or a local path.
    pub value: String,
}

impl VolumeIdentity {
    /// Build an identity value from its source and string value.
    #[must_use]
    pub fn new(source: VolumeIdentitySource, value: impl Into<String>) -> Self {
        Self {
            source,
            value: value.into(),
        }
    }

    /// Whether this identity can establish removable-volume identity.
    ///
    /// Stable volume identifiers, removable labels, and collection markers
    /// qualify. A network identity is for network Library Paths, and a local
    /// path is for local Library Paths; neither is a removable identity.
    #[must_use]
    pub fn is_removable(&self) -> bool {
        matches!(
            self.source,
            VolumeIdentitySource::StableVolumeId
                | VolumeIdentitySource::RemovableLabel
                | VolumeIdentitySource::CollectionMarker
        )
    }
}

/// One mounted volume observed by a volume observer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedVolume {
    /// Where the volume is mounted right now.
    pub mount_path: PathBuf,
    /// The kind of volume.
    pub kind: VolumeKind,
    /// The volume's identity and the source it came from.
    pub identity: VolumeIdentity,
    /// The user-facing volume label, when the volume reports one.
    pub label: Option<String>,
    /// Whether the volume is mounted read-only.
    pub read_only: bool,
    /// The path-identity policy observed for this volume.
    pub path_policy: PathIdentityPolicy,
    /// The id read from a collection marker file (`<mount>/.riff-library`)
    /// when one is present. Read-only observation: the observer never writes
    /// a marker file.
    pub marker_id: Option<String>,
}

impl ObservedVolume {
    /// Build an observed volume with no label and read-write access.
    #[must_use]
    pub fn new(
        mount_path: PathBuf,
        kind: VolumeKind,
        identity: VolumeIdentity,
        path_policy: PathIdentityPolicy,
    ) -> Self {
        Self {
            mount_path,
            kind,
            identity,
            label: None,
            read_only: false,
            path_policy,
            marker_id: None,
        }
    }

    /// Set the user-facing volume label.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Mark the volume as mounted read-only.
    #[must_use]
    pub fn with_read_only(mut self) -> Self {
        self.read_only = true;
        self
    }

    /// Attach the collection-marker id observed on the volume, when present.
    #[must_use]
    pub fn with_marker_id(mut self, marker_id: Option<String>) -> Self {
        self.marker_id = marker_id;
        self
    }
}

/// The set of volumes mounted at one observation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VolumeSnapshot {
    /// The observed mounted volumes, in the order the observer reported them.
    pub volumes: Vec<ObservedVolume>,
}

/// A neutral change to the set of mounted volumes.
///
/// The same event shape is reported on every platform; the event says what
/// happened to the volume set, not which Library Path is affected.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum VolumeChangeEvent {
    /// A volume appeared at `mount_path`.
    Mounted {
        /// The mount path the volume appeared at.
        mount_path: PathBuf,
    },
    /// The volume at `mount_path` disappeared.
    Unmounted {
        /// The mount path the volume disappeared from.
        mount_path: PathBuf,
    },
    /// A different volume now occupies `mount_path`.
    Replaced {
        /// The mount path whose occupying volume changed.
        mount_path: PathBuf,
    },
}
