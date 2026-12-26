//! The fingerprint store's `SQLite` adapter: migration 25's
//! `track_fingerprints` and `duplicate_edges` tables served through
//! [`FingerprintQueryStore`] and [`FingerprintMutationStore`].
//!
//! The module's load-bearing rules live in the SQL here:
//!
//! * **Selection and coverage never load the BLOB.** [`METADATA_COLUMNS`]
//!   names every column of `track_fingerprints` except `fingerprint`, and the
//!   metadata reads select exactly that list. Only the point record read and
//!   the matcher's bounded, keyset-paged
//!   [`FingerprintQueryStore::ready_fingerprints`] stream bring the compressed
//!   bytes across the port boundary.
//! * **A re-fingerprint is DELETE then INSERT in one transaction.** The batch
//!   commit deletes any existing row for a path before inserting the new
//!   `matched = 0` row. `duplicate_edges` references
//!   `track_fingerprints(path) ON DELETE CASCADE`, so the delete removes every
//!   edge scored against the old fingerprint; an UPDATE, UPSERT, or
//!   `INSERT OR REPLACE` would leave those edges in place.
//! * **Matching commits atoms.** [`apply_match_batch_in_tx`] upserts verified
//!   edges and sets `matched = 1` on the matched Tracks inside one immediate
//!   transaction, refusing the whole batch if a track named as matched has no
//!   ready fingerprint.
//! * **Clearing a root uses the one path-key membership rule.**
//!   [`FingerprintMutationStore::clear_under`] and
//!   [`FingerprintQueryStore::fingerprint_metadata_under`] select the root's
//!   Tracks through the indexed `tracks.path_key` component-boundary
//!   predicate resolved for the root (the same membership folder reads and
//!   `remove_library_path` use), so a case- or Unicode-different stored
//!   spelling is included, a sibling root sharing a byte prefix (`music` vs
//!   `music2`) survives, while nested paths go. Edges cascade through the
//!   foreign keys.
//!
//! Every mutation goes through [`SqliteStore::mutate`] with
//! [`SessionGeneration::Fingerprints`]: one immediate durable transaction, one
//! fingerprint-generation bump on commit, and never a Library or Playlist
//! bump or a `StoreChanged` notice.

use std::path::Path;

use riff_persistence::errors::StoreError;
use riff_persistence::fingerprint::{
    DuplicateEdge, FingerprintMetadata, FingerprintMutationStore, FingerprintQueryStore,
    FingerprintRecord, FingerprintStatus, FingerprintWrite, StoredFingerprint,
};
use riff_persistence::track::TrackId;
use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::sqlite::{
    PATH_KEY_MEMBERSHIP_SQL, SessionGeneration, SqliteStore, folder_membership_params, now_nanos,
    store_refusal,
};

/// The metadata projection of `track_fingerprints`: every column except the
/// compressed `fingerprint` BLOB. Written as a literal macro so the full
/// SELECT statements below can splice it via `concat!` and cannot drift from
/// each other.
macro_rules! metadata_columns_lit {
    () => {
        "path, algorithm_version, duration_nanos, source_len, source_mtime_nanos, \
         status, error, matched, computed_at_nanos"
    };
}

const METADATA_COLUMNS: &str = metadata_columns_lit!();
const METADATA_BY_PATH_SQL: &str = concat!(
    "SELECT ",
    metadata_columns_lit!(),
    " FROM track_fingerprints WHERE path = ?1"
);
const METADATA_ALL_SQL: &str = concat!(
    "SELECT ",
    metadata_columns_lit!(),
    " FROM track_fingerprints ORDER BY path"
);
const RECORD_BY_PATH_SQL: &str = concat!(
    "SELECT ",
    metadata_columns_lit!(),
    ", fingerprint FROM track_fingerprints WHERE path = ?1"
);

fn status_from_column(raw: String, column: usize) -> rusqlite::Result<FingerprintStatus> {
    FingerprintStatus::from_stored(&raw).ok_or_else(|| {
        rusqlite::Error::InvalidColumnType(
            column,
            "track_fingerprints.status".to_string(),
            Type::Text,
        )
    })
}

fn algorithm_version_from_column(raw: i64, column: usize) -> rusqlite::Result<u32> {
    u32::try_from(raw).map_err(|_| {
        rusqlite::Error::InvalidColumnType(
            column,
            "track_fingerprints.algorithm_version".to_string(),
            Type::Integer,
        )
    })
}

/// Decode one row selected with [`METADATA_COLUMNS`] into the BLOB-free
/// metadata shape.
fn metadata_from_row(row: &Row<'_>) -> rusqlite::Result<FingerprintMetadata> {
    let status_raw: String = row.get(5)?;
    Ok(FingerprintMetadata {
        path: TrackId(row.get(0)?),
        algorithm_version: algorithm_version_from_column(row.get(1)?, 1)?,
        duration_nanos: row.get(2)?,
        source_len: row.get(3)?,
        source_mtime_nanos: row.get(4)?,
        status: status_from_column(status_raw, 5)?,
        error: row.get(6)?,
        matched: row.get::<_, i64>(7)? != 0,
        computed_at_nanos: row.get(8)?,
    })
}

/// Decode one row selected with [`RECORD_BY_PATH_SQL`] (metadata columns plus
/// the compressed BLOB as column 9).
fn record_from_row(row: &Row<'_>) -> rusqlite::Result<FingerprintRecord> {
    let metadata = metadata_from_row(row)?;
    Ok(FingerprintRecord {
        path: metadata.path,
        algorithm_version: metadata.algorithm_version,
        duration_nanos: metadata.duration_nanos,
        source_len: metadata.source_len,
        source_mtime_nanos: metadata.source_mtime_nanos,
        status: metadata.status,
        fingerprint: row.get(9)?,
        error: metadata.error,
        matched: metadata.matched,
        computed_at_nanos: metadata.computed_at_nanos,
    })
}

impl FingerprintQueryStore for SqliteStore {
    fn fingerprint_generation(&self) -> riff_persistence::store::StoreGeneration {
        self.fingerprint_generation_handle()
    }

    fn fingerprint_record(&self, path: &TrackId) -> Result<Option<FingerprintRecord>, StoreError> {
        self.with_connection(|conn| {
            conn.prepare_cached(RECORD_BY_PATH_SQL)?
                .query_row([&path.0], record_from_row)
                .optional()
        })
    }

    fn fingerprint_metadata(
        &self,
        path: &TrackId,
    ) -> Result<Option<FingerprintMetadata>, StoreError> {
        self.with_connection(|conn| {
            conn.prepare_cached(METADATA_BY_PATH_SQL)?
                .query_row([&path.0], metadata_from_row)
                .optional()
        })
    }

    fn all_fingerprint_metadata(&self) -> Result<Vec<FingerprintMetadata>, StoreError> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare_cached(METADATA_ALL_SQL)?;
            let rows = stmt.query_map([], metadata_from_row)?;
            rows.collect()
        })
    }

    fn fingerprint_metadata_under(
        &self,
        root: &Path,
    ) -> Result<Vec<FingerprintMetadata>, StoreError> {
        let root_text = root.to_string_lossy().into_owned();
        self.with_connection(|conn| {
            let params = folder_membership_params(conn, &root_text)?;
            // The root's Track paths come from the indexed `path_key`
            // membership; `track_fingerprints` has no key column of its own
            // and its primary key is the raw Track path.
            let mut stmt = conn.prepare(&format!(
                "SELECT {METADATA_COLUMNS} FROM track_fingerprints \
                 WHERE path IN (SELECT path FROM tracks WHERE {PATH_KEY_MEMBERSHIP_SQL}) \
                 ORDER BY path"
            ))?;
            let rows =
                stmt.query_map(params![params[0], params[1], params[2]], metadata_from_row)?;
            rows.collect()
        })
    }

    fn ready_fingerprints(
        &self,
        algorithm_version: u32,
        after: Option<&TrackId>,
        limit: usize,
    ) -> Result<Vec<StoredFingerprint>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let after = after.map(|id| id.0.as_str());
        self.with_connection(|conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT path, duration_nanos, fingerprint
                 FROM track_fingerprints
                 WHERE status = 'ready'
                   AND algorithm_version = ?1
                   AND (?2 IS NULL OR path > ?2)
                   AND fingerprint IS NOT NULL
                 ORDER BY path
                 LIMIT ?3",
            )?;
            let rows =
                stmt.query_map(params![i64::from(algorithm_version), after, limit], |row| {
                    Ok(StoredFingerprint {
                        path: TrackId(row.get(0)?),
                        duration_nanos: row.get(1)?,
                        fingerprint: row.get(2)?,
                    })
                })?;
            rows.collect()
        })
    }

    fn duplicate_edges(&self) -> Result<Vec<DuplicateEdge>, StoreError> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT e.track_a, e.track_b, e.confidence, e.overlap_ratio
                 FROM duplicate_edges e
                 JOIN track_fingerprints a ON a.path = e.track_a
                 JOIN track_fingerprints b ON b.path = e.track_b
                 WHERE a.matched = 1 AND a.status = 'ready'
                   AND b.matched = 1 AND b.status = 'ready'
                 ORDER BY e.track_a, e.track_b",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(DuplicateEdge {
                    track_a: TrackId(row.get(0)?),
                    track_b: TrackId(row.get(1)?),
                    confidence: row.get(2)?,
                    overlap_ratio: row.get(3)?,
                })
            })?;
            rows.collect()
        })
    }
}

impl FingerprintMutationStore for SqliteStore {
    fn apply_fingerprint_batch(
        &mut self,
        writes: &[FingerprintWrite],
    ) -> Result<usize, StoreError> {
        if writes.is_empty() {
            return Ok(0);
        }
        self.mutate(
            SessionGeneration::Fingerprints,
            |written| matches!(written, Ok(count) if *count > 0),
            "failed to apply fingerprint batch",
            |conn| apply_fingerprint_batch_in_tx(conn, writes),
        )
    }

    fn apply_match_batch(
        &mut self,
        edges: &[DuplicateEdge],
        matched_paths: &[TrackId],
    ) -> Result<usize, StoreError> {
        if edges.is_empty() && matched_paths.is_empty() {
            return Ok(0);
        }
        self.mutate(
            SessionGeneration::Fingerprints,
            Result::is_ok,
            "failed to commit fingerprint match batch",
            |conn| apply_match_batch_in_tx(conn, edges, matched_paths),
        )
    }

    fn clear_under(&mut self, root: &Path) -> Result<usize, StoreError> {
        let root_text = root.to_string_lossy().into_owned();
        self.mutate(
            SessionGeneration::Fingerprints,
            |removed| matches!(removed, Ok(count) if *count > 0),
            "failed to clear fingerprint data under a library path",
            |conn| {
                let params = folder_membership_params(conn, &root_text)?;
                conn.execute(
                    &format!(
                        "DELETE FROM track_fingerprints WHERE path IN (
                            SELECT path FROM tracks WHERE {PATH_KEY_MEMBERSHIP_SQL}
                         )"
                    ),
                    params![params[0], params[1], params[2]],
                )
            },
        )
    }
}

/// The DELETE + INSERT loop of one fingerprint batch commit.
///
/// Deleting first is load-bearing: `duplicate_edges` cascades off the
/// fingerprint row, so a changed fingerprint must lose every edge scored
/// against the old one. Never rewrite this into an UPDATE/UPSERT.
fn apply_fingerprint_batch_in_tx(
    conn: &Connection,
    writes: &[FingerprintWrite],
) -> rusqlite::Result<usize> {
    let computed_at = now_nanos();
    let mut delete_row = conn.prepare_cached("DELETE FROM track_fingerprints WHERE path = ?1")?;
    let mut insert_row = conn.prepare_cached(
        "INSERT INTO track_fingerprints(
            path, algorithm_version, duration_nanos, source_len, source_mtime_nanos,
            status, fingerprint, error, matched, computed_at_nanos)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9)",
    )?;
    for write in writes {
        delete_row.execute([&write.path.0])?;
        insert_row.execute(params![
            write.path.0,
            i64::from(write.algorithm_version),
            write.duration_nanos,
            write.source_len,
            write.source_mtime_nanos,
            write.status.as_str(),
            write.fingerprint.as_deref(),
            write.error.as_deref(),
            computed_at,
        ])?;
    }
    Ok(writes.len())
}

/// One matching batch: upsert verified edges, then mark the completed Tracks
/// matched. Both halves share [`SqliteStore::mutate`]'s one transaction.
fn apply_match_batch_in_tx(
    conn: &Connection,
    edges: &[DuplicateEdge],
    matched_paths: &[TrackId],
) -> rusqlite::Result<usize> {
    let mut upsert_edge = conn.prepare_cached(
        "INSERT INTO duplicate_edges(track_a, track_b, confidence, overlap_ratio)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(track_a, track_b) DO UPDATE SET
            confidence = excluded.confidence,
            overlap_ratio = excluded.overlap_ratio",
    )?;
    for edge in edges {
        upsert_edge.execute(params![
            edge.track_a.0,
            edge.track_b.0,
            edge.confidence,
            edge.overlap_ratio,
        ])?;
    }
    let mut mark_matched = conn.prepare_cached(
        "UPDATE track_fingerprints SET matched = 1
         WHERE path = ?1 AND status = 'ready' AND fingerprint IS NOT NULL",
    )?;
    for path in matched_paths {
        if mark_matched.execute([&path.0])? != 1 {
            return Err(store_refusal(format!(
                "cannot mark fingerprint matched: {} has no ready fingerprint",
                path.0
            )));
        }
    }
    Ok(edges.len())
}
