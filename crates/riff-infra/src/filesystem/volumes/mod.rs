//! Cross-platform volume observation adapter.
//!
//! [`SystemVolumeObserver`] implements riff-library's [`VolumeObserver`] port
//! over the current platform's mounted-volume facts. Each platform module
//! ([`windows`], [`macos`], [`linux`]) splits into a native observation leaf
//! and pure conversion helpers taking plain native-shaped data, so the neutral
//! shape and identity rules are tested on every host; only the OS leaf is
//! target-specific. Change events are computed by comparing snapshots and are
//! always the neutral [`VolumeChangeEvent`] values, never native handles.
//!
//! Identity rules shared by the adapters:
//! - Windows removable/optical volumes identify by volume GUID path.
//! - macOS removable/optical volumes identify by filesystem UUID.
//! - Linux removable/optical volumes identify by the by-uuid filesystem UUID.
//! - Network mounts (`nfs`, `cifs`, `smb`, ...) identify as
//!   [`VolumeIdentitySource::NetworkIdentity`](riff_library::domain::volume::VolumeIdentitySource::NetworkIdentity)
//!   and are never removable.
//! - A drive letter, `/Volumes` name, or mount path alone never becomes a
//!   removable identity.

pub mod convert;
pub mod linux;
pub mod macos;
pub mod windows;

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use riff_library::app::errors::LibraryError;
use riff_library::domain::volume::{ObservedVolume, VolumeChangeEvent, VolumeSnapshot};
use riff_library::infra::ports::VolumeObserver;

pub use convert::platform_default_policy;
use convert::{COLLECTION_MARKER_FILE, diff_volumes};

#[cfg(target_os = "linux")]
use self::linux as platform;
#[cfg(target_os = "macos")]
use self::macos as platform;
#[cfg(target_os = "windows")]
use self::windows as platform;

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
mod platform {
    use std::io;

    pub(super) fn observe() -> io::Result<Vec<super::ObservedVolume>> {
        Ok(Vec::new())
    }
}

/// The production [`VolumeObserver`] over the current OS's mounted volumes.
///
/// The observer keeps the last successfully observed snapshot as its change
/// baseline. [`VolumeObserver::snapshot`] always enumerates fresh facts;
/// [`VolumeObserver::poll_changes`] enumerates once, diffs against the
/// baseline, and returns the neutral change events. A transient enumeration
/// failure serves the last snapshot instead of falsely unmounting volumes.
#[derive(Debug)]
pub struct SystemVolumeObserver {
    last_snapshot: Mutex<Vec<ObservedVolume>>,
}

impl SystemVolumeObserver {
    /// Build the observer and capture the current mounted-volume baseline.
    #[must_use]
    pub fn new() -> Self {
        let initial = platform::observe().unwrap_or_else(|error| {
            tracing::warn!(%error, "volume observation failed at observer creation");
            Vec::new()
        });
        Self {
            last_snapshot: Mutex::new(initial),
        }
    }
}

impl Default for SystemVolumeObserver {
    fn default() -> Self {
        Self::new()
    }
}

impl VolumeObserver for SystemVolumeObserver {
    fn snapshot(&self) -> VolumeSnapshot {
        let volumes = match platform::observe() {
            Ok(volumes) => volumes,
            Err(error) => {
                tracing::warn!(%error, "volume snapshot enumeration failed; serving the last snapshot");
                self.last_snapshot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone()
            }
        };
        VolumeSnapshot { volumes }
    }

    fn write_collection_marker(
        &self,
        mount_path: &Path,
        marker_id: &str,
    ) -> Result<(), LibraryError> {
        std::fs::write(
            mount_path.join(COLLECTION_MARKER_FILE),
            format!("{marker_id}\n"),
        )
        .map_err(|error| LibraryError::Io(error.to_string()))
    }

    fn poll_changes(&self) -> Vec<VolumeChangeEvent> {
        let current = match platform::observe() {
            Ok(volumes) => volumes,
            Err(error) => {
                tracing::warn!(%error, "volume change enumeration failed; keeping the last snapshot");
                return Vec::new();
            }
        };
        let mut last = self
            .last_snapshot
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let events = diff_volumes(&last, &current);
        *last = current;
        events
    }
}
