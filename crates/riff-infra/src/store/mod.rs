//! Store adapters: the `SQLite` Application Store implementing
//! riff-persistence's store ports, plus the store's read side narrowed to the
//! Audio Engine's two queries (`StorePlaybackLibrary`, serving
//! riff-playback's
//! [`PlaybackLibrary`](riff_playback::infra::ports::PlaybackLibrary) port).
//!
//! `fingerprints` implements duplicate detection's fingerprint and
//! duplicate-edge store ports over migration 25's two tables.
//!
//! `fidelity` implements the Fidelity Passport store port over migration 27's
//! `track_fidelity` table.
//!
//! `rule_sql` is the Custom Smart Playlist query compiler: the one place a
//! Matchable Field id names a `tracks` column, and the one place a Rule tree
//! becomes one SQL predicate over `tracks`.
//!
//! `migrations` owns the ordered, checksummed schema ledger that `sqlite`
//! applies.

mod rule_sql;

pub mod fidelity;
pub mod field_columns;
pub mod fingerprints;
pub mod migrations;
pub mod playback_library;
pub mod smart_playlist_tree;
pub mod sqlite;

pub use field_columns::{FIELD_COLUMNS, FieldColumn, field_column, is_genre_set, picker_column};
pub use playback_library::StorePlaybackLibrary;
pub use sqlite::{SqliteStore, default_store_path};
