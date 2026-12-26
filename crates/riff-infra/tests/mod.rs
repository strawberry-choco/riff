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
pub use riff_library::app::traits::TagEdit;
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
    PlaylistEntry, PlaylistStore, ReplayGainWrite, RuleTree, ScalarSettings, ScanOptions, Settings,
    SettingsStore, SmartPlaylistTree, SortDirection, StoreChanged, StoreGeneration,
    StoreMigrations, TrackListOrder, UnreadableRule, WatchState,
};
pub use riff_persistence::track::{
    Album, Artist, CoverSource, GenreCount, SmartPlaylistKind, Track, TrackId, TrackMetadata,
};

// Standard-library names referenced unqualified in some suites.
pub use std::collections::HashMap;
pub use std::path::PathBuf;
pub use std::sync::Arc;
pub use std::sync::atomic::AtomicBool;
pub use std::time::Duration;
