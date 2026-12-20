//! Acoustic duplicate detection's persistence contract: fingerprint rows,
//! duplicate edges, and the store ports that serve them.
//!
//! Fingerprints stay **off** [`Track`](crate::track::Track): every Track read
//! would otherwise carry a multi-kilobyte payload it does not need. The
//! duplicate-detection feature therefore owns its own tables
//! (`track_fingerprints` and `duplicate_edges`, migration 25) and its own
//! ports, plus a third session generation beside the Library and Playlist
//! counters.
//!
//! The contract encodes the lifecycle rules the store adapter must preserve:
//!
//! * **Selection reads metadata only.** [`FingerprintMetadata`] is every
//!   column except the compressed BLOB, so a Pass selects work from this
//!   shape at 10k/50k Tracks without loading fingerprint payloads.
//!   [`FingerprintQueryStore::ready_fingerprints`] is the one streaming read
//!   that brings BLOBs across the boundary, one bounded page at a time.
//! * **A re-fingerprint is DELETE then INSERT.** [`FingerprintWrite`] always
//!   lands a `matched = 0` row; the mutation port removes any existing row
//!   first in the same transaction so `duplicate_edges`' `ON DELETE CASCADE`
//!   removes every edge scored against the old fingerprint. An UPDATE, UPSERT,
//!   or `INSERT OR REPLACE` would leave stale edges behind.
//! * **Matching is one commit.** [`FingerprintMutationStore::apply_match_batch`]
//!   writes verified edges and marks the matched Tracks `matched = 1` in one
//!   transaction, so an interrupted match either committed both or neither.
//! * **Generated data is clearable per Library Path.**
//!   [`FingerprintMutationStore::clear_under`] removes only that root's
//!   fingerprint rows (folder-prefix membership, never a byte-prefix), edges
//!   cascading through the foreign keys, and reports the removed row count.
//!   [`StoreMaintenance::incremental_vacuum_pages`] is the bounded disk-reclaim
//!   step that follows the clear.

use std::path::Path;

use crate::errors::StoreError;
use crate::store::StoreGeneration;
use crate::track::TrackId;

/// The typed result of one fingerprint attempt, as stored in
/// `track_fingerprints.status`.
///
/// One enum, not separate booleans: `Ready` carries a fingerprint usable for
/// matching, while `TooShort` and `Unreadable` prevent every later Pass from
/// retrying the same broken file until its source stamp changes or its data is
/// cleared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FingerprintStatus {
    /// The file decoded and produced a fingerprint usable for matching.
    Ready,
    /// The file decoded, but holds less audio than fingerprinting requires.
    TooShort,
    /// The file could not be opened or decoded (corrupt or unsupported).
    Unreadable,
}

impl FingerprintStatus {
    /// The exact text stored in the `status` column: `"ready"`,
    /// `"too_short"`, or `"unreadable"`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::TooShort => "too_short",
            Self::Unreadable => "unreadable",
        }
    }

    /// Parse a stored `status` column value; `None` for a spelling outside the
    /// schema's `CHECK` list.
    #[must_use]
    pub fn from_stored(value: &str) -> Option<Self> {
        match value {
            "ready" => Some(Self::Ready),
            "too_short" => Some(Self::TooShort),
            "unreadable" => Some(Self::Unreadable),
            _ => None,
        }
    }
}

/// One complete `track_fingerprints` row, compressed BLOB included.
///
/// Read by [`FingerprintQueryStore::fingerprint_record`] for a single Track's
/// inspection; selection and coverage use the BLOB-free [`FingerprintMetadata`]
/// instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintRecord {
    /// The Track's path — the row's key, `track_fingerprints.path`.
    pub path: TrackId,
    /// The fingerprint algorithm version that produced this row.
    pub algorithm_version: u32,
    /// Measured duration of the decoded audio, in nanoseconds.
    pub duration_nanos: Option<i64>,
    /// Size of the source file when this row was computed.
    pub source_len: i64,
    /// Source file modification time in UTC epoch nanoseconds when computed.
    pub source_mtime_nanos: Option<i64>,
    /// The typed outcome of the fingerprint attempt.
    pub status: FingerprintStatus,
    /// Compressed fingerprint bytes (`None` unless `status == Ready`).
    pub fingerprint: Option<Vec<u8>>,
    /// Why the file could not be fingerprinted (`None` unless unreadable).
    pub error: Option<String>,
    /// Whether matching has completed for this row.
    pub matched: bool,
    /// When the row was computed, in UTC epoch nanoseconds.
    pub computed_at_nanos: i64,
}

/// One Track's fingerprint metadata **without** the compressed fingerprint
/// BLOB: the shape selection and coverage read.
///
/// Every field is enough to decide whether a Track is selected for
/// fingerprinting (missing row, `algorithm_version`, `source_len` /
/// `source_mtime_nanos`), skipped as a current `TooShort`/`Unreadable`, or
/// pending/complete for matching (`status`, `matched`), without loading a
/// multi-kilobyte payload per Track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintMetadata {
    /// The Track's path — the row's key, `track_fingerprints.path`.
    pub path: TrackId,
    /// The fingerprint algorithm version that produced this row.
    pub algorithm_version: u32,
    /// Measured duration of the decoded audio, in nanoseconds.
    pub duration_nanos: Option<i64>,
    /// Size of the source file when this row was computed.
    pub source_len: i64,
    /// Source file modification time in UTC epoch nanoseconds when computed.
    pub source_mtime_nanos: Option<i64>,
    /// The typed outcome of the fingerprint attempt.
    pub status: FingerprintStatus,
    /// Why the file could not be fingerprinted (`None` unless unreadable).
    pub error: Option<String>,
    /// Whether matching has completed for this row.
    pub matched: bool,
    /// When the row was computed, in UTC epoch nanoseconds.
    pub computed_at_nanos: i64,
}

/// The input to one fingerprint-row write.
///
/// `computed_at_nanos` and `matched` are deliberately absent: the store stamps
/// the row with its own clock and always inserts it with `matched = 0`. A
/// re-fingerprint deletes any existing row for the path first, in the same
/// transaction as the insert, so incident `duplicate_edges` cascade away and
/// no edge scored against the old fingerprint can survive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintWrite {
    /// The Track's path — must reference an existing `tracks.path`.
    pub path: TrackId,
    /// The fingerprint algorithm version that produced this row.
    pub algorithm_version: u32,
    /// Measured duration of the decoded audio, in nanoseconds.
    pub duration_nanos: Option<i64>,
    /// Size of the source file when it was read.
    pub source_len: i64,
    /// Source file modification time in UTC epoch nanoseconds when it was read.
    pub source_mtime_nanos: Option<i64>,
    /// The typed outcome of the fingerprint attempt.
    pub status: FingerprintStatus,
    /// Compressed fingerprint bytes (`None` unless `status == Ready`).
    pub fingerprint: Option<Vec<u8>>,
    /// Failure reason for an unreadable file.
    pub error: Option<String>,
}

/// One ready fingerprint's compressed payload, as streamed to the matcher.
///
/// Deliberately narrower than [`FingerprintRecord`]: matching needs the
/// compressed bytes, the duration for windowing, and the identity — nothing
/// else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredFingerprint {
    /// The Track's path.
    pub path: TrackId,
    /// Measured duration of the decoded audio, in nanoseconds.
    pub duration_nanos: Option<i64>,
    /// The compressed fingerprint bytes persisted by the Pass.
    pub fingerprint: Vec<u8>,
}

/// One verified duplicate pair stored in `duplicate_edges`.
///
/// `track_a` must sort before `track_b` (`track_a < track_b`, byte-wise —
/// the same ordering Rust's `String` comparison and SQLite's default `BINARY`
/// collation share); the schema's `CHECK (track_a < track_b)` enforces it.
#[derive(Debug, Clone, PartialEq)]
pub struct DuplicateEdge {
    /// The first endpoint's Track path (must be `< track_b`).
    pub track_a: TrackId,
    /// The second endpoint's Track path.
    pub track_b: TrackId,
    /// Matcher confidence for the pair.
    pub confidence: f64,
    /// Fraction of the shorter fingerprint that overlapped at the match.
    pub overlap_ratio: f64,
}

/// What one bounded `PRAGMA incremental_vacuum(N)` call reclaimed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VacuumBytes {
    /// Database pages truncated from the database by this call (at most the
    /// call's `pages` bound).
    pub pages_reclaimed: u32,
    /// Logical bytes reclaimed: `pages_reclaimed * page_size`. In WAL mode the
    /// on-disk database file shrinks to match after a checkpoint.
    pub bytes_reclaimed: u64,
    /// Freelist pages still pending after this call. Zero means nothing left
    /// to reclaim; a store not in incremental auto-vacuum mode reports zero
    /// reclaimed pages while freelist pages remain, so callers stop when
    /// either this or `pages_reclaimed` reaches zero.
    pub remaining_free_pages: u32,
}

/// Read side of the fingerprint store.
///
/// All metadata and edge reads take `&self` and never load fingerprint BLOBs
/// except [`Self::fingerprint_record`] (one Track) and
/// [`Self::ready_fingerprints`] (the matcher's bounded, keyset-paged stream).
/// The duplicate projection observes [`Self::fingerprint_generation`] beside
/// the Library generation: fingerprint writes bump it in batches while a Pass
/// runs, so Library listings and detail reads do not refetch for them.
pub trait FingerprintQueryStore {
    /// The session fingerprint generation this handle bumps after each
    /// committed fingerprint mutation (re-fingerprint batch, match commit,
    /// clear-under-root). Clones share the store's one counter; a fresh
    /// session starts at zero.
    #[must_use]
    fn fingerprint_generation(&self) -> StoreGeneration;

    /// One Track's complete fingerprint row, compressed BLOB included, or
    /// `None` when the Track has no row.
    fn fingerprint_record(&self, path: &TrackId) -> Result<Option<FingerprintRecord>, StoreError>;

    /// One Track's fingerprint metadata (no BLOB), or `None` when the Track
    /// has no row — the missing-row input to Pass selection.
    fn fingerprint_metadata(
        &self,
        path: &TrackId,
    ) -> Result<Option<FingerprintMetadata>, StoreError>;

    /// Every stored fingerprint's metadata (no BLOBs), ordered by path — the
    /// snapshot selection and coverage build from.
    fn all_fingerprint_metadata(&self) -> Result<Vec<FingerprintMetadata>, StoreError>;

    /// Stored fingerprint metadata under `root` (folder-prefix membership,
    /// the same rule as folder reads and `clear_under`), ordered by path —
    /// scoped coverage without loading payloads.
    fn fingerprint_metadata_under(
        &self,
        root: &Path,
    ) -> Result<Vec<FingerprintMetadata>, StoreError>;

    /// Stream one bounded page of usable fingerprint payloads, ordered by
    /// path: rows with `status = ready`, the given `algorithm_version`, and a
    /// non-null BLOB. `after` is the exclusive keyset cursor (the last path
    /// the previous page returned); `limit` bounds the page. Callers page
    /// until fewer than `limit` rows come back (or empty), so matching never
    /// holds every fingerprint in memory at once.
    fn ready_fingerprints(
        &self,
        algorithm_version: u32,
        after: Option<&TrackId>,
        limit: usize,
    ) -> Result<Vec<StoredFingerprint>, StoreError>;

    /// Every verified duplicate edge whose two endpoints are currently both
    /// `matched = 1` and `status = ready`, ordered by `(track_a, track_b)`.
    /// Filtering here means a stored row that is pending matching (or not
    /// ready) can never leak a stale edge into a verified Duplicate Group.
    fn duplicate_edges(&self) -> Result<Vec<DuplicateEdge>, StoreError>;
}

/// Write side of the fingerprint store.
///
/// Every mutation commits as one immediate durable transaction and bumps the
/// store's fingerprint generation exactly once when it commits, and never
/// the Library or Playlist generation.
pub trait FingerprintMutationStore {
    /// Commit a batch of fingerprint rows in one transaction (the Pass's
    /// batch commit, roughly ten Tracks).
    ///
    /// Each write deletes any existing row for its path and inserts the new
    /// row with `matched = 0` in that one transaction — never UPDATE, UPSERT,
    /// INSERT OR REPLACE, or ON CONFLICT DO UPDATE — so `duplicate_edges`'
    /// `ON DELETE CASCADE` removes every edge scored against the old
    /// fingerprint and a re-fingerprinted Track starts pending matching.
    /// Returns the number of rows written. An empty batch writes nothing and
    /// does not bump the generation; a failed batch rolls back whole and does
    /// not bump it.
    fn apply_fingerprint_batch(&mut self, writes: &[FingerprintWrite])
    -> Result<usize, StoreError>;

    /// Commit one matching batch in one transaction: insert or refresh every
    /// verified edge and mark each path in `matched_paths` as `matched = 1`
    /// (its matching pass completed, whether or not it found duplicates).
    ///
    /// Each path in `matched_paths` must currently hold a `ready` fingerprint
    /// row with a non-null BLOB; any missing/unready path or edge whose
    /// endpoints violate the schema (`track_a < track_b`, existing fingerprints)
    /// refuses the whole batch and rolls it back. Returns the number of edges
    /// submitted (an empty edge list with non-empty `matched_paths` is valid
    /// and only marks the Tracks matched). An entirely empty call writes
    /// nothing and does not bump the generation.
    fn apply_match_batch(
        &mut self,
        edges: &[DuplicateEdge],
        matched_paths: &[TrackId],
    ) -> Result<usize, StoreError>;

    /// Delete every fingerprint row under `root` — folder-prefix membership
    /// (`FOLDER_PREFIX_SQL`: the root itself or any descendant, never a
    /// byte-prefix sibling) — and return the number of fingerprint rows
    /// removed. Incident `duplicate_edges` cascade through the foreign keys.
    /// The Library Path, Tracks, albums, playlists and other roots' rows are
    /// untouched. `root` is the same spelling `remove_library_path` takes.
    /// A clear that removes nothing does not bump the generation.
    fn clear_under(&mut self, root: &Path) -> Result<usize, StoreError>;
}

/// Store-wide maintenance the clear workflow drives after its commit.
///
/// Bounded page batches keep each store lock short so Session Projections stay
/// responsive while the Fingerprint worker reclaims disk space.
pub trait StoreMaintenance {
    /// Run `PRAGMA incremental_vacuum(N)` with `pages` as the per-call bound
    /// and report what that one call reclaimed.
    ///
    /// `pages == 0` is a no-op. On a store not in incremental auto-vacuum mode
    /// the pragma reclaims nothing (`pages_reclaimed == 0`) — callers stop
    /// when either `pages_reclaimed` or `remaining_free_pages` is zero. In WAL
    /// mode the database file's on-disk size shrinks after a checkpoint.
    fn incremental_vacuum_pages(&mut self, pages: u32) -> Result<VacuumBytes, StoreError>;

    /// Flush the write-ahead log into the database and truncate it to zero
    /// bytes — `PRAGMA wal_checkpoint(TRUNCATE)` — so the pages reclaimed by
    /// the bounded vacuum batches shrink `riff.sqlite3` on disk.
    ///
    /// Fails when the checkpoint cannot complete (for example a busy WAL); on
    /// a store without a write-ahead log it is effectively a no-op.
    fn checkpoint_truncate(&mut self) -> Result<(), StoreError>;
}
