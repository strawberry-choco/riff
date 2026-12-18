//! Scan-side Track construction: drives the [`MetadataReader`] port over
//! discovered file paths to produce domain [`Track`]s ready for an
//! [`LibraryMutationStore`](crate::app::store::LibraryMutationStore) batch commit.
//!
//! This is app-layer logic on purpose: it orchestrates a port over pure
//! domain values and owns scan policy (per-file failures never abort a
//! scan; first-add stamping). The filesystem walk itself lives in
//! infrastructure (`riff_infra::filesystem::AudioFileScanner`); the durable commit
//! lives behind the mutation port.

use crate::app::traits::MetadataReader;
use riff_persistence::track::{Track, TrackId, TrackMetadata};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

/// Metadata read for one scan path, before the serial first-add timestamp is
/// stamped by the ordering thread.
pub(crate) struct ReadTrack {
    path: PathBuf,
    metadata: TrackMetadata,
    duration: Duration,
    sample_rate: u32,
    channels: u16,
}

impl ReadTrack {
    pub(crate) fn into_track(self, added_at: SystemTime) -> Track {
        Track::fresh_scan(
            TrackId::from_path(&self.path),
            self.path,
            self.metadata,
            Some(self.duration),
            Some(self.sample_rate),
            Some(self.channels),
            Some(added_at),
        )
    }
}

/// Read one path's metadata, logging and skipping per-file errors so a scan
/// never aborts on one bad file.
pub(crate) fn read_track(path: PathBuf, reader: &dyn MetadataReader) -> Option<ReadTrack> {
    match reader.read_for_scan(&path) {
        Ok((metadata, duration, audio_format)) => Some(ReadTrack {
            path,
            metadata,
            duration,
            sample_rate: audio_format.sample_rate,
            channels: audio_format.channels,
        }),
        Err(e) => {
            tracing::error!("Failed to read metadata for {:?}: {}", path, e);
            None
        }
    }
}

/// Read metadata for `paths` into Track values, skipping (and logging)
/// per-file failures so a scan never aborts on one bad file. The caller
/// commits the resulting batch as one durable transaction through the
/// store's mutation port.
pub fn build_tracks(paths: Vec<PathBuf>, reader: &dyn MetadataReader) -> Vec<Track> {
    paths
        .into_iter()
        .filter_map(|path| read_track(path, reader))
        .map(|read| read.into_track(SystemTime::now()))
        .collect()
}
