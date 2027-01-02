//! Shared-ownership forwarding implementations for the collection
//! capability's loudness-analysis and file-write ports: any
//! [`LoudnessAnalyzer`], [`MetadataWriter`], or [`ReplayGainWriter`] behind a
//! shared lock cell implements its port, so a suite that hands the Tag Edit
//! worker its write port or the `ReplayGain` Pass its analyzer keeps a
//! handle to the recording mock behind it instead of re-spelling the port as
//! a lock-and-delegate adapter.
//!
//! They are test-only by convention — nothing in production constructs one —
//! and they sit in this crate because the orphan rule pins an implementation
//! of these ports for `std`'s `Arc<Mutex<T>>` to the crate that owns the
//! ports.

use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::app::errors::LibraryError;
use crate::infra::ports::{
    AudioFingerprinter, FingerprintOutcome, LoudnessAnalyzer, MetadataWriter, ReplayGainTags,
    ReplayGainWriter, TagEdit, TrackLoudness,
};

// The distinction from the narrow-port ADR (ADR 0012,
// `docs/adr/0012-narrow-port-gets-a-real-adapter.md`): these are test-support
// forwarding implementations at the ports' own width for shared ownership —
// they narrow nothing, no seam goes hypothetical, and no production path
// constructs one. ADR 0012 forbids the other thing: a production blanket
// impl that coerces a wide port into a narrow one and thereby erases a real
// seam. Each forwards its port's every method by locking and delegating, and
// the forwarding knowledge dies when the port dies.

/// [`MetadataWriter`] for any metadata writer behind a shared lock cell: the
/// seam under test owns one handle of the cell and the test keeps the other,
/// so the mock's recording stays readable after the hand-over. Forwards the
/// port at its own width by locking and delegating — see the section comment
/// above for the ADR 0012 distinction.
impl<T: MetadataWriter + ?Sized> MetadataWriter for Arc<Mutex<T>> {
    fn write_tags(&self, path: &Path, edit: &TagEdit) -> Result<(), LibraryError> {
        self.lock().unwrap().write_tags(path, edit)
    }
}

/// [`ReplayGainWriter`] for any `ReplayGain` writer behind a shared lock
/// cell — the same shared-ownership forwarding implementation as the
/// Metadata write port's, for the same reason and under the same ADR 0012
/// distinction: the port's own width, test support only, nothing narrowed,
/// nothing hypothetical.
impl<T: ReplayGainWriter + ?Sized> ReplayGainWriter for Arc<Mutex<T>> {
    fn write_replaygain(&self, path: &Path, tags: &ReplayGainTags) -> Result<(), LibraryError> {
        self.lock().unwrap().write_replaygain(path, tags)
    }
}

/// [`LoudnessAnalyzer`] for any loudness analyzer behind a shared lock cell —
/// the same shared-ownership forwarding implementation as the two file-write
/// ports', for the same reason and under the same ADR 0012 distinction: the
/// port's own width, test support only, nothing narrowed, nothing
/// hypothetical.
impl<T: LoudnessAnalyzer + ?Sized> LoudnessAnalyzer for Arc<Mutex<T>> {
    fn measure_track(&self, path: &Path) -> Result<TrackLoudness, LibraryError> {
        self.lock().unwrap().measure_track(path)
    }
}

/// [`AudioFingerprinter`] for any fingerprinter behind a shared lock cell —
/// the same shared-ownership forwarding implementation as the loudness
/// analyzer's, for the same reason and under the same ADR 0012 distinction.
impl<T: AudioFingerprinter + ?Sized> AudioFingerprinter for Arc<Mutex<T>> {
    fn fingerprint_track(&self, path: &Path) -> Result<FingerprintOutcome, LibraryError> {
        self.lock().unwrap().fingerprint_track(path)
    }

    fn compress_fingerprint(&self, raw: &[u32]) -> Result<Vec<u8>, LibraryError> {
        self.lock().unwrap().compress_fingerprint(raw)
    }

    fn decompress_fingerprint(&self, compressed: &[u8]) -> Result<Vec<u32>, LibraryError> {
        self.lock().unwrap().decompress_fingerprint(compressed)
    }
}

// --- Deterministic fingerprint sequences -------------------------------------

/// Deterministic pseudo-random sub-fingerprints, distinct per index, from a
/// small xorshift generator seeded by `seed`. Shared by the duplicate
/// detection tests and the duplicate perf example so every fixture draws the
/// same sequence for the same `(len, seed)`.
#[must_use]
pub fn sequence(len: usize, seed: u64) -> Vec<u32> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 32) as u32
        })
        .collect()
}

// --- Keyset window slicing (stub flagged page) ------------------------------

use riff_persistence::store::ListingWindow;

/// One keyset window of `rows` already in listing order — the stub's Rust
/// form of the adapter's keyset predicate: strict inequality on the anchor's
/// path, `before` returned in listing order (not reversed), capped by
/// `limit`. `key` reads a row's tiebreak identity (its path).
///
/// Shared by the flagged-page fakes so a stub page and a stub key page slice
/// exactly like the real store's `flagged_page` / `flagged_keys_page`.
#[must_use]
pub fn listing_window<T: Clone>(
    rows: &[T],
    window: &ListingWindow,
    limit: usize,
    key: impl Fn(&T) -> &str,
) -> Vec<T> {
    let slice = match window {
        ListingWindow::Start => {
            let end = limit.min(rows.len());
            &rows[..end]
        }
        ListingWindow::After(anchor) => {
            let start = rows
                .iter()
                .position(|row| key(row) > anchor.id.as_str())
                .unwrap_or(rows.len());
            let end = start.saturating_add(limit).min(rows.len());
            &rows[start..end]
        }
        ListingWindow::Before(anchor) => {
            let end = rows
                .iter()
                .position(|row| key(row) >= anchor.id.as_str())
                .unwrap_or(rows.len());
            let start = end.saturating_sub(limit);
            &rows[start..end]
        }
    };
    slice.to_vec()
}

// --- Track fixture ----------------------------------------------------------

use riff_persistence::track::{Track, TrackId, TrackMetadata};

/// A minimal scanned [`Track`] owning its id as its path: every optional
/// analysis field is unset. Shared by the pass test modules so every fixture
/// draws the same track shape for the same `id`.
#[must_use]
pub fn track(id: &str) -> Track {
    Track::fresh_scan(
        TrackId(id.to_string()),
        std::path::PathBuf::from(id),
        TrackMetadata::default(),
        None,
        None,
        None,
        None,
    )
}

// --- Fake volume observation ------------------------------------------------

use crate::domain::volume::{ObservedVolume, VolumeChangeEvent, VolumeSnapshot};
use crate::infra::ports::VolumeObserver;

#[derive(Default)]
struct FakeVolumeState {
    volumes: Vec<ObservedVolume>,
    pending: Vec<VolumeChangeEvent>,
}

/// In-memory [`VolumeObserver`] for lifecycle tests: reports a volume snapshot
/// and neutral change events without touching a real removable device or OS
/// API.
///
/// The fake owns no Library Path logic and writes no Store facts. A test sets
/// the initial snapshot with [`Self::with_volumes`] or [`Self::new`], then
/// drives mount, unmount, and replacement transitions through
/// [`Self::mount`], [`Self::unmount`], and [`Self::replace`]. Events queue
/// until [`Self::poll_changes`] drains them. It is not cfg-gated: production
/// code never constructs one, and every suite can.
#[derive(Default)]
pub struct FakeVolumeObserver {
    state: Mutex<FakeVolumeState>,
}

impl FakeVolumeObserver {
    /// A fresh observer with no mounted volumes and no pending events.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// An observer whose initial snapshot holds `volumes`, with no pending
    /// change events: the volumes are already mounted at launch.
    #[must_use]
    pub fn with_volumes(volumes: impl IntoIterator<Item = ObservedVolume>) -> Self {
        Self {
            state: Mutex::new(FakeVolumeState {
                volumes: volumes.into_iter().collect(),
                pending: Vec::new(),
            }),
        }
    }

    /// Set (or clear) the collection-marker id observed on the volume at
    /// `mount_path`, when one is mounted there.
    pub fn set_marker(&self, mount_path: &Path, marker_id: Option<String>) {
        let mut state = self.state.lock().unwrap();
        if let Some(volume) = state
            .volumes
            .iter_mut()
            .find(|volume| volume.mount_path == mount_path)
        {
            volume.marker_id = marker_id;
        }
    }

    /// Replace the snapshot silently, emitting no change events. Use this to
    /// arrange an initial state before testing transitions.
    pub fn set_volumes(&self, volumes: impl IntoIterator<Item = ObservedVolume>) {
        self.state.lock().unwrap().volumes = volumes.into_iter().collect();
    }

    /// A volume appeared at its mount path. If a different volume already
    /// occupies the path, it is replaced and [`VolumeChangeEvent::Replaced`]
    /// is reported; if the same volume is already there, nothing changes.
    pub fn mount(&self, volume: ObservedVolume) {
        let mut state = self.state.lock().unwrap();
        Self::place(&mut state, volume);
    }

    /// A volume at an occupied mount path was swapped for `volume`: reports
    /// [`VolumeChangeEvent::Replaced`] when a different volume was there, or
    /// mounts it when the path was empty.
    pub fn replace(&self, volume: ObservedVolume) {
        let mut state = self.state.lock().unwrap();
        Self::place(&mut state, volume);
    }

    /// The volume at `mount_path` disappeared. Returns the removed volume, or
    /// `None` when nothing was mounted there; reports
    /// [`VolumeChangeEvent::Unmounted`] only when one was removed.
    pub fn unmount(&self, mount_path: &Path) -> Option<ObservedVolume> {
        let mut state = self.state.lock().unwrap();
        let index = state
            .volumes
            .iter()
            .position(|volume| volume.mount_path == mount_path)?;
        let removed = state.volumes.remove(index);
        state.pending.push(VolumeChangeEvent::Unmounted {
            mount_path: mount_path.to_path_buf(),
        });
        Some(removed)
    }

    fn place(state: &mut FakeVolumeState, volume: ObservedVolume) {
        let mount_path = volume.mount_path.clone();
        match state
            .volumes
            .iter_mut()
            .find(|existing| existing.mount_path == mount_path)
        {
            Some(existing) if existing.identity == volume.identity => {
                // Same volume: refresh the reported facts, no event.
                *existing = volume;
            }
            Some(existing) => {
                *existing = volume;
                state
                    .pending
                    .push(VolumeChangeEvent::Replaced { mount_path });
            }
            None => {
                state.volumes.push(volume);
                state
                    .pending
                    .push(VolumeChangeEvent::Mounted { mount_path });
            }
        }
    }
}

impl VolumeObserver for FakeVolumeObserver {
    fn write_collection_marker(
        &self,
        mount_path: &Path,
        marker_id: &str,
    ) -> Result<(), crate::app::errors::LibraryError> {
        std::fs::write(mount_path.join(".riff-library"), format!("{marker_id}\n"))
            .map_err(|error| crate::app::errors::LibraryError::Io(error.to_string()))?;
        self.set_marker(mount_path, Some(marker_id.to_owned()));
        Ok(())
    }
    fn snapshot(&self) -> VolumeSnapshot {
        VolumeSnapshot {
            volumes: self.state.lock().unwrap().volumes.clone(),
        }
    }

    fn poll_changes(&self) -> Vec<VolumeChangeEvent> {
        std::mem::take(&mut self.state.lock().unwrap().pending)
    }
}

// --- Root availability for scan and analysis tests ---------------------------

pub use crate::infra::ports::AlwaysAvailable;
use crate::infra::ports::RootAvailability;

/// [`RootAvailability`] backed by a closure, for tests that flip individual
/// roots available or unavailable while a scan or analysis pass runs.
///
/// Production code uses the backend's Library Path adapter or
/// [`AlwaysAvailable`]; this closure adapter keeps the port simple and lets
/// every suite express one root gate in a line.
pub struct FnRootAvailability {
    check: Box<dyn Fn(&Path) -> bool + Send + Sync>,
}

impl FnRootAvailability {
    /// Build a root-availability check from `check`.
    pub fn new(check: impl Fn(&Path) -> bool + Send + Sync + 'static) -> Self {
        Self {
            check: Box::new(check),
        }
    }
}

impl RootAvailability for FnRootAvailability {
    fn is_path_available(&self, path: &Path) -> bool {
        (self.check)(path)
    }
}
