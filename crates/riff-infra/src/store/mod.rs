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
//!
//! `sqlite` also owns the derived Track `path_key` beside the raw Track path
//! and the Library Path policy resolution that produces it. A scan-batch
//! upsert computes and binds the key in Rust; migration 030 leaves old rows
//! empty and store open runs the rebuild path; a Library Path record save
//! that changes a root's path, policy, or forgotten flag recomputes the keys
//! of the Tracks under that root through the indexed key range; and every
//! folder read, fingerprint root read/clear, `remove_library_path`, and
//! ticket 06's relocation selection uses that same indexed key membership.
//! `relocation` implements the read-only
//! [`RelocationPreviewStore`](riff_persistence::store::RelocationPreviewStore)
//! port on `SqliteStore`: selection through that indexed key, exact affected
//! counts, destination/root collision reporting, and no writes.
//! [`platform_default_policy`] is the adapter's platform default for a Local
//! Library Path before a volume observation records its observed policy.

mod path_rewrite;
mod relocation;
mod rule_sql;

pub mod fidelity;
pub mod field_columns;
pub mod fingerprints;
pub mod migrations;
pub mod playback_library;
pub mod smart_playlist_tree;
pub mod sqlite;

pub use crate::filesystem::volumes::platform_default_policy;
pub use field_columns::{FIELD_COLUMNS, FieldColumn, field_column, is_genre_set, picker_column};
pub use playback_library::StorePlaybackLibrary;
pub use sqlite::{SqliteStore, default_store_path};
