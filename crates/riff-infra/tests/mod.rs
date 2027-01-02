//! riff-infra — adapter test suite.
//!
//! Single integration-test crate rooted at `tests/mod.rs` (`autotests =
//! false`, one `[[test]]` target), mirroring the workspace-root suite's
//! layout. It hosts the adapter tests that moved with the crate
//! (backend-crate-split issue 07): real `SQLite` against tempfile scratch
//! databases, real lofty tag round-trips, the real decoder/watcher/scanner
//! construction surface. Assertions are unchanged from their pre-extraction
//! form; only import paths were rewired.
//!
//! Run:
//!   cargo test -p riff-infra
//!   cargo test -p riff-infra `store_tests`

pub mod adapter_tests;
pub mod duplicate_detection_fixtures_tests;
pub mod duplicate_resolution_store_tests;
pub mod fidelity_analyzer_tests;
pub mod fidelity_fixtures_tests;
pub mod fidelity_inspector_tests;
pub mod fidelity_store_tests;
pub mod fingerprint_adapter_tests;
pub mod fingerprint_gate0_tests;
pub mod loudness_tests;
pub mod playlist_name_uniqueness_tests;
pub mod relocation_commit_tests;
pub mod relocation_tests;
pub mod replaygain_tags_tests;
pub mod rule_tree_generator_tests;
pub mod smart_playlist_tables_tests;
pub mod smart_playlist_writes_tests;
pub mod source_stamp_tests;
pub mod store_tests;
pub mod thumbnail_path_tests;
pub mod thumbnail_store_tests;

// --- Library re-exports -----------------------------------------------------
//
// Bring the persisted entities and store ports into the test crate root so
// qualified paths such as `crate::Track` resolve from inside the test
// modules (via `use super::*`), mirroring the workspace-root suite's prelude.
pub use riff_infra::audio::fingerprinter::CURRENT_ALGORITHM_VERSION;
pub use riff_infra::audio::{ChromaprintFingerprinter, SymphoniaDecoder};
pub use riff_infra::filesystem::{AudioFileScanner, FilesystemWatcher};
pub use riff_infra::media::{
    ImageCoverLoader, LoftyMetadataReader, LoftyMetadataWriter, parse_replaygain_gain,
};
pub use riff_infra::store::SqliteStore;
pub use riff_library::app::errors::LibraryError;
pub use riff_library::app::traits::{
    ReplayGainTags, TagChange, TagEdit, TagField, TagOverride, TagValue,
};
pub use riff_persistence::errors::StoreError;
pub use riff_persistence::field_catalog::{LOSSLESS_EXTENSIONS, LOSSY_EXTENSIONS};
pub use riff_persistence::fingerprint::{
    DuplicateEdge, FingerprintMetadata, FingerprintMutationStore, FingerprintQueryStore,
    FingerprintRecord, FingerprintStatus, FingerprintWrite, StoreMaintenance, StoredFingerprint,
    VacuumBytes,
};
pub use riff_persistence::playlist::{Playlist, PlaylistId};
pub use riff_persistence::rule::{CivilDateTime, RuleValue};
pub use riff_persistence::store::{
    CustomSmartPlaylist, LOST_GEMS_THRESHOLD, LibraryMutationStore, LibraryQueryStore, Page,
    PlaylistEntry, PlaylistStore, RuleTree, ScalarSettings, ScanOptions, Settings, SettingsStore,
    SmartPlaylistTree, SortDirection, StoreChanged, StoreGeneration, StoreMigrations,
    TagEditCommit, TrackListOrder, UnreadableRule, WatchState,
};
pub use riff_persistence::track::{
    Album, Artist, CoverSource, GenreCount, SmartPlaylistKind, Track, TrackId, TrackMetadata,
};

// --- Shared test helpers ----------------------------------------------------
/// `PRAGMA table_info` for one table: each column's name, declared type,
/// `NOT NULL` flag and primary-key position, in declaration order.
pub fn table_info(store: &SqliteStore, table: &str) -> Vec<(String, String, bool, i64)> {
    store
        .with_connection(|conn| {
            let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)? != 0,
                    row.get::<_, i64>(5)?,
                ))
            })?;
            rows.collect()
        })
        .expect("reading a table's column info must work")
}

// Standard-library names referenced unqualified in some suites.
pub use std::collections::HashMap;
pub use std::path::{Path, PathBuf};
pub use std::sync::Arc;
pub use std::sync::atomic::AtomicBool;
pub use std::time::Duration;

// --- Shared test helpers ----------------------------------------------------

use riff_persistence::fidelity::{AudioCodec, FidelityFacts, IntegrityOutcome};
use riff_persistence::path_identity::PathIdentityPolicy;
use riff_persistence::store::RelocationRequest;

pub fn assert_fidelity_error(error: &LibraryError, path: &Path) {
    match error {
        LibraryError::Fidelity(message) => {
            let path_text = path.display().to_string();
            assert!(
                message.contains(&path_text),
                "the error must name the path {path_text}: {message}"
            );
            let reason = message
                .strip_prefix(&path_text)
                .unwrap_or("")
                .trim_start_matches([':', ' ']);
            assert!(
                !reason.is_empty(),
                "the error must name a reason: {message}"
            );
        }
        other => panic!("expected LibraryError::Fidelity, got {other:?}"),
    }
}

pub fn full_fidelity_facts() -> FidelityFacts {
    FidelityFacts {
        codec: AudioCodec::Flac,
        sample_rate: 96_000,
        channels: 2,
        bit_depth: Some(24),
        bitrate_bps: None,
        loudness_lufs: Some(-14.2),
        true_peak_dbtp: Some(-0.4),
        sample_peak_dbfs: Some(-0.9),
        loudness_range_lu: Some(6.1),
        plr_lu: Some(13.8),
        clipped_samples: 12,
        clipped_runs: 2,
        bandwidth_hz: Some(21_400.0),
        edge_db_per_octave: Some(17.5),
        dead_zone_share: Some(0.0),
        cutoff_hz: None,
        cutoff_stability_share: None,
        cutoff_spread_khz: None,
        spectral_hole_density: None,
        resample_fingerprint: None,
        effective_bit_depth: Some(24),
        expected_frames: Some(288_000_000),
        decoded_frames: 288_000_000,
        integrity: IntegrityOutcome::Verified,
    }
}

/// The corpus directory, addressed from this crate's manifest so the test
/// works from any working directory.
pub fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/duplicate-detection")
}

pub const AUDIO_FIXTURE_DIR: &str = "../../tests/fixtures/duplicate-detection/audio";

pub fn fixture_audio(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(AUDIO_FIXTURE_DIR)
        .join(name)
}

/// Every notice the change channel has queued so far, in arrival order.
pub fn drain_changes(rx: &crossbeam_channel::Receiver<StoreChanged>) -> Vec<StoreChanged> {
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    events
}

/// The refusal's reason, or a panic naming what came back instead.
///
/// A store refusal has exactly one spelling — [`StoreError::InvalidOperation`]
/// carrying a human-readable reason — so this also pins "not a new variant,
/// and not a panic".
pub fn refusal<T: std::fmt::Debug>(outcome: Result<T, StoreError>, what: &str) -> String {
    match outcome {
        Err(StoreError::InvalidOperation(reason)) => reason,
        other => {
            panic!("{what} must be refused as a `StoreError::InvalidOperation`, got {other:?}")
        }
    }
}

pub fn read_json(name: &str) -> serde_json::Value {
    let path = corpus_dir().join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("invalid JSON in {}: {e}", path.display()))
}

pub fn files(manifest: &serde_json::Value) -> &Vec<serde_json::Value> {
    manifest["files"]
        .as_array()
        .expect("manifest.json must carry a `files` array")
}

pub fn request(
    library_path_id: &str,
    old_root: &str,
    new_root: &str,
    old_policy: PathIdentityPolicy,
    new_policy: PathIdentityPolicy,
    expected_identity: Option<&str>,
) -> RelocationRequest {
    RelocationRequest {
        library_path_id: library_path_id.to_string(),
        old_root: PathBuf::from(old_root),
        new_root: PathBuf::from(new_root),
        old_policy,
        new_policy,
        expected_identity: expected_identity.map(str::to_string),
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

pub fn dump_table(conn: &rusqlite::Connection, sql: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(sql)?;
    let columns = stmt.column_count();
    let rows = stmt.query_map([], |row| {
        let mut cells = Vec::with_capacity(columns);
        for index in 0..columns {
            cells.push(format!(
                "{:?}",
                row.get::<_, rusqlite::types::Value>(index)?
            ));
        }
        Ok(cells.join("|"))
    })?;
    rows.collect()
}
