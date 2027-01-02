//! The Fidelity Passport store's `SQLite` adapter: migration 27's
//! `track_fidelity` table served through [`FidelityStore`].
//!
//! Each Track has at most one Passport row, keyed by its path with
//! `ON DELETE CASCADE`, so removing a Track or clearing the Library removes
//! its Passport with it. The row stores either the full measured fact set
//! (`ready`/`silent`) or a failure reason with every fact column `NULL`
//! (`failed`); optional numbers stay `NULL` rather than becoming zero.
//!
//! Every write goes through [`SqliteStore::mutate`] with
//! [`SessionGeneration::Fidelity`]: one immediate durable transaction for
//! the whole batch, one fidelity-generation bump on commit, and one
//! [`StoreChanged::Fidelity`](riff_persistence::store::StoreChanged::Fidelity)
//! notice beside it — never a Library bump or notice.

use riff_persistence::errors::StoreError;
use riff_persistence::fidelity::{
    AudioCodec, FidelityFacts, FidelityStatus, FlaggedTrack, IntegrityOutcome, TrackFidelity,
};
use riff_persistence::store::{
    FidelityCoverage, FidelityStamp, FidelityStore, ListingWindow, StoreGeneration,
};
use riff_persistence::track::TrackId;
use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::collections::HashMap;

use super::sqlite::{
    SessionGeneration, SqliteStore, store_refusal, track_columns_lit, track_from_row,
};

/// The full `track_fidelity` projection, in schema column order.
const SELECT_BY_PATH_SQL: &str = "SELECT path, analysis_version, source_len,
        source_mtime_nanos, status, error, codec, codec_lossless, sample_rate,
        channels, bit_depth, bitrate_bps, loudness_lufs, true_peak_dbtp,
        sample_peak_dbfs, loudness_range_lu, plr_lu, clipped_samples, clipped_runs,
        bandwidth_hz, edge_db_per_octave, dead_zone_share, effective_bit_depth,
        expected_frames, decoded_frames, integrity, computed_at_nanos, finding_mask
 FROM track_fidelity WHERE path = ?1";

/// The flagged predicate, spelled once: a current-version Passport is
/// flagged when it carries a Finding or its analysis failed. Both
/// statements alias `track_fidelity` as `f`, so the coverage aggregate and
/// the review page's `EXISTS` subquery splice this one text and the count
/// and the rows cannot disagree.
const FLAGGED_PREDICATE_SQL: &str = "f.finding_mask != 0 OR f.status = 'failed'";

/// One aggregate over every Library Track, left-joined to its Passport at the
/// requested version so a stale-version row counts as unanalyzed and each
/// Track is counted once. The flagged aggregate splices
/// [`FLAGGED_PREDICATE_SQL`].
fn coverage_sql() -> String {
    format!(
        "SELECT
        COUNT(*),
        COALESCE(SUM(CASE WHEN f.status = 'ready' THEN 1 ELSE 0 END), 0),
        COALESCE(SUM(CASE WHEN f.status = 'silent' THEN 1 ELSE 0 END), 0),
        COALESCE(SUM(CASE WHEN f.status = 'failed' THEN 1 ELSE 0 END), 0),
        COALESCE(SUM(
            CASE WHEN ({FLAGGED_PREDICATE_SQL}) THEN 1 ELSE 0 END), 0)
     FROM tracks t
     LEFT JOIN track_fidelity f
       ON f.path = t.path AND f.analysis_version = ?1"
    )
}

/// Every current-version Passport's freshness stamp, without loading facts.
const STAMPS_SQL: &str = "SELECT path, analysis_version, source_len,
        source_mtime_nanos
 FROM track_fidelity WHERE analysis_version = ?1";
/// Which keyset shape a flagged window SQL statement takes.
///
/// The listing's own order is `tracks.path ASC`, and its tiebreak identity is
/// the path itself, so the cursor comparison is a strict inequality on the
/// path — there is no secondary tiebreak to advance past, every path is
/// unique.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlaggedWindowShape {
    /// The listing's first window: no anchor, the plain ascending prefix.
    Start,
    /// The rows strictly after the anchor path.
    After,
    /// The rows strictly before the anchor path, returned in listing order.
    Before,
}

impl FlaggedWindowShape {
    fn of(window: &ListingWindow) -> Self {
        match window {
            ListingWindow::Start => Self::Start,
            ListingWindow::After(_) => Self::After,
            ListingWindow::Before(_) => Self::Before,
        }
    }
}

/// One page of the flagged review list, **keyset** (ticket 02): the track
/// rows whose Passport at `?1` is flagged, each joined to that Passport's
/// summary — status, finding mask and error — through three correlated
/// scalar subqueries at the requested version. The flagged predicate is
/// [`FLAGGED_PREDICATE_SQL`] — the one text [`coverage_sql`]'s flagged
/// aggregate splices too — so the count and the rows can never disagree;
/// [`track_columns_lit!`] is spliced unqualified because the outer `FROM`
/// names only `tracks t` — a JOIN would leave both tables' `path` column
/// ambiguous, so the flagged predicate lives in a correlated `EXISTS`
/// subquery over the Passport instead, and the summary columns ride in
/// correlated scalar subqueries over the same Passport row at `?1`.
/// [`flagged_track_from_row`] reads the spliced columns positionally: the
/// 23 track columns, then status (23), finding mask (24) and error (25).
///
/// The window is selected by a cursor anchor over the listing's own total
/// order (`tracks.path` ascending), never by an offset:
///
/// * `Start` — the plain ascending prefix (`LIMIT ?2`), no anchor bound.
/// * `After` — a strict `t.path > ?3` range seek (`LIMIT ?2`).
/// * `Before` — a strict `t.path < ?3` subquery, capped at `?2` and
///   re-ordered ascending, so the rows come back **in listing order** rather
///   than reversed.
///
/// `?1` is the analysis version, `?2` the limit, `?3` the anchor path (bound
/// only by the `After` and `Before` shapes, whose `?3` placeholder SQLite
/// leaves unbound for `Start`). Every shape is `ORDER BY t.path ASC` and
/// range-seeks the `path` index.
pub fn flagged_page_sql(shape: FlaggedWindowShape) -> String {
    let columns = format!(
        "SELECT {}, (
          SELECT f.status FROM track_fidelity f
          WHERE f.path = t.path AND f.analysis_version = ?1
        ), (
          SELECT f.finding_mask FROM track_fidelity f
          WHERE f.path = t.path AND f.analysis_version = ?1
        ), (
          SELECT f.error FROM track_fidelity f
          WHERE f.path = t.path AND f.analysis_version = ?1
        )",
        track_columns_lit!()
    );
    let flagged = format!(
        "WHERE EXISTS (
          SELECT 1 FROM track_fidelity f
          WHERE f.path = t.path
            AND f.analysis_version = ?1
            AND ({FLAGGED_PREDICATE_SQL})
        )"
    );
    match shape {
        FlaggedWindowShape::Start => {
            format!("{columns} FROM tracks t {flagged} ORDER BY t.path ASC LIMIT ?2")
        }
        FlaggedWindowShape::After => format!(
            "{columns} FROM tracks t {flagged} AND t.path > ?3 \
             ORDER BY t.path ASC LIMIT ?2"
        ),
        FlaggedWindowShape::Before => format!(
            "SELECT * FROM (
               {columns} FROM tracks t {flagged} AND t.path < ?3 \
               ORDER BY t.path DESC LIMIT ?2
             ) ORDER BY path ASC"
        ),
    }
}

/// One **key page** of the flagged review list: the ordered tiebreak
/// identities (`tracks.path`) of up to `?2` flagged rows at `?1`, without
/// joining or decoding any Track row. This is the read a cold jump walks
/// with; it is a `path`-ordered range seek over the same flagged predicate
/// and never touches the Track columns. `Start` takes no anchor bound.
pub fn flagged_keys_page_sql(shape: FlaggedWindowShape) -> String {
    let flagged = format!(
        "WHERE EXISTS (
          SELECT 1 FROM track_fidelity f
          WHERE f.path = t.path
            AND f.analysis_version = ?1
            AND ({FLAGGED_PREDICATE_SQL})
        )"
    );
    match shape {
        FlaggedWindowShape::Start => {
            format!("SELECT t.path FROM tracks t {flagged} ORDER BY t.path ASC LIMIT ?2")
        }
        FlaggedWindowShape::After => format!(
            "SELECT t.path FROM tracks t {flagged} AND t.path > ?3 \
             ORDER BY t.path ASC LIMIT ?2"
        ),
        FlaggedWindowShape::Before => format!(
            "SELECT * FROM (
               SELECT t.path FROM tracks t {flagged} AND t.path < ?3 \
               ORDER BY t.path DESC LIMIT ?2
             ) ORDER BY path ASC"
        ),
    }
}

const UPSERT_SQL: &str = "INSERT INTO track_fidelity (
        path, analysis_version, source_len, source_mtime_nanos,
        status, error, codec, codec_lossless, sample_rate, channels,
        bit_depth, bitrate_bps, loudness_lufs, true_peak_dbtp, sample_peak_dbfs,
        loudness_range_lu, plr_lu, clipped_samples, clipped_runs, bandwidth_hz,
        edge_db_per_octave, dead_zone_share, effective_bit_depth, expected_frames,
        decoded_frames, integrity, computed_at_nanos, finding_mask)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
        ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28)
     ON CONFLICT(path) DO UPDATE SET
        analysis_version = excluded.analysis_version,
        source_len = excluded.source_len,
        source_mtime_nanos = excluded.source_mtime_nanos,
        status = excluded.status,
        error = excluded.error,
        codec = excluded.codec,
        codec_lossless = excluded.codec_lossless,
        sample_rate = excluded.sample_rate,
        channels = excluded.channels,
        bit_depth = excluded.bit_depth,
        bitrate_bps = excluded.bitrate_bps,
        loudness_lufs = excluded.loudness_lufs,
        true_peak_dbtp = excluded.true_peak_dbtp,
        sample_peak_dbfs = excluded.sample_peak_dbfs,
        loudness_range_lu = excluded.loudness_range_lu,
        plr_lu = excluded.plr_lu,
        clipped_samples = excluded.clipped_samples,
        clipped_runs = excluded.clipped_runs,
        bandwidth_hz = excluded.bandwidth_hz,
        edge_db_per_octave = excluded.edge_db_per_octave,
        dead_zone_share = excluded.dead_zone_share,
        effective_bit_depth = excluded.effective_bit_depth,
        expected_frames = excluded.expected_frames,
        decoded_frames = excluded.decoded_frames,
        integrity = excluded.integrity,
        computed_at_nanos = excluded.computed_at_nanos,
        finding_mask = excluded.finding_mask";

impl FidelityStore for SqliteStore {
    fn upsert_fidelity_batch(&self, rows: &[TrackFidelity]) -> Result<(), StoreError> {
        if rows.is_empty() {
            return Ok(());
        }
        self.mutate(
            SessionGeneration::Fidelity,
            Result::is_ok,
            "failed to upsert fidelity batch",
            |conn| upsert_fidelity_batch_in_tx(conn, rows),
        )
    }

    fn track_fidelity(&self, id: &TrackId) -> Result<Option<TrackFidelity>, StoreError> {
        self.with_connection(|conn| {
            conn.prepare_cached(SELECT_BY_PATH_SQL)?
                .query_row([&id.0], decode_row)
                .optional()
        })
    }

    fn fidelity_coverage(&self, analysis_version: u32) -> Result<FidelityCoverage, StoreError> {
        self.with_connection(|conn| {
            conn.prepare_cached(&coverage_sql())?
                .query_row([i64::from(analysis_version)], |row| {
                    let total = count_column(row, 0, "coverage.total")?;
                    let ready = count_column(row, 1, "coverage.ready")?;
                    let silent = count_column(row, 2, "coverage.silent")?;
                    let failed = count_column(row, 3, "coverage.failed")?;
                    let flagged = count_column(row, 4, "coverage.flagged")?;
                    Ok(FidelityCoverage {
                        total,
                        ready,
                        silent,
                        failed,
                        flagged,
                        unanalyzed: total - ready - silent - failed,
                    })
                })
        })
    }

    fn fidelity_stamps(
        &self,
        analysis_version: u32,
    ) -> Result<HashMap<TrackId, FidelityStamp>, StoreError> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare_cached(STAMPS_SQL)?;
            let rows = stmt.query_map([i64::from(analysis_version)], |row| {
                let path: String = row.get(0)?;
                Ok((
                    TrackId(path),
                    FidelityStamp {
                        analysis_version: u32_column(row, 1, "analysis_version")?,
                        source_len: u64_column(row, 2, "source_len")?,
                        source_mtime_nanos: row.get(3)?,
                    },
                ))
            })?;
            let mut stamps = HashMap::new();
            for row in rows {
                let (path, stamp) = row?;
                stamps.insert(path, stamp);
            }
            Ok(stamps)
        })
    }

    fn flagged_page(
        &self,
        analysis_version: u32,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<FlaggedTrack>, StoreError> {
        self.with_connection(|conn| {
            let mut stmt =
                conn.prepare_cached(&flagged_page_sql(FlaggedWindowShape::of(&window)))?;
            let rows = flagged_window_rows(
                &mut stmt,
                analysis_version,
                &window,
                limit,
                flagged_track_from_row,
            )?;
            rows.collect()
        })
    }

    fn flagged_keys_page(
        &self,
        analysis_version: u32,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<String>, StoreError> {
        self.with_connection(|conn| {
            let mut stmt =
                conn.prepare_cached(&flagged_keys_page_sql(FlaggedWindowShape::of(&window)))?;
            let rows = flagged_window_rows(&mut stmt, analysis_version, &window, limit, |row| {
                row.get::<_, String>(0)
            })?;
            rows.collect()
        })
    }
    fn fidelity_generation(&self) -> StoreGeneration {
        self.fidelity_generation_handle()
    }
}

/// Bind one flagged keyset window's parameters and run its query: `?1` the
/// analysis version, `?2` the limit, and `?3` the anchor path — bound only by
/// the `After` and `Before` shapes, whose SQL names the placeholder. The
/// `Start` shape binds just the first two, so SQLite never reads `?3`.
fn flagged_window_rows<'conn, T>(
    stmt: &'conn mut rusqlite::Statement<'_>,
    analysis_version: u32,
    window: &ListingWindow,
    limit: usize,
    map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<rusqlite::MappedRows<'conn, impl FnMut(&Row<'_>) -> rusqlite::Result<T>>> {
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let version = i64::from(analysis_version);
    match window {
        ListingWindow::Start => stmt.query_map(params![version, limit], map),
        ListingWindow::After(anchor) | ListingWindow::Before(anchor) => {
            stmt.query_map(params![version, limit, anchor.id.as_str()], map)
        }
    }
}

/// Write every row of one batch inside the caller's transaction. An
/// inconsistent row refuses the whole batch before any write lands.
fn upsert_fidelity_batch_in_tx(conn: &Connection, rows: &[TrackFidelity]) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare_cached(UPSERT_SQL)?;
    for row in rows {
        validate_row(row)?;
        let facts = row.facts.as_ref();
        let codec = facts.map(|facts| facts.codec.stored_name().to_owned());
        let codec_lossless = facts.map(|facts| i64::from(facts.codec.is_lossless()));
        let sample_rate = facts.map(|facts| i64::from(facts.sample_rate));
        let channels = facts.map(|facts| i64::from(facts.channels));
        let bit_depth = facts.and_then(|facts| facts.bit_depth).map(i64::from);
        let bitrate_bps = facts
            .and_then(|facts| facts.bitrate_bps)
            .map(|value| int_param(value, "bitrate_bps"))
            .transpose()?;
        let clipped_samples = facts
            .map(|facts| int_param(facts.clipped_samples, "clipped_samples"))
            .transpose()?;
        let clipped_runs = facts
            .map(|facts| int_param(facts.clipped_runs, "clipped_runs"))
            .transpose()?;
        let effective_bit_depth = facts
            .and_then(|facts| facts.effective_bit_depth)
            .map(i64::from);
        let expected_frames = facts
            .and_then(|facts| facts.expected_frames)
            .map(|value| int_param(value, "expected_frames"))
            .transpose()?;
        let decoded_frames = facts
            .map(|facts| int_param(facts.decoded_frames, "decoded_frames"))
            .transpose()?;
        let integrity = facts.map(|facts| facts.integrity.as_str());

        stmt.execute(params![
            row.path.0,
            i64::from(row.analysis_version),
            int_param(row.source_len, "source_len")?,
            row.source_mtime_nanos,
            row.status.as_str(),
            row.error.as_deref(),
            codec.as_deref(),
            codec_lossless,
            sample_rate,
            channels,
            bit_depth,
            bitrate_bps,
            facts.and_then(|facts| facts.loudness_lufs),
            facts.and_then(|facts| facts.true_peak_dbtp),
            facts.and_then(|facts| facts.sample_peak_dbfs),
            facts.and_then(|facts| facts.loudness_range_lu),
            facts.and_then(|facts| facts.plr_lu),
            clipped_samples,
            clipped_runs,
            facts.and_then(|facts| facts.bandwidth_hz),
            facts.and_then(|facts| facts.edge_db_per_octave),
            facts.and_then(|facts| facts.dead_zone_share),
            effective_bit_depth,
            expected_frames,
            decoded_frames,
            integrity,
            row.computed_at_nanos,
            int_param(row.finding_mask, "finding_mask")?,
        ])?;
    }
    Ok(())
}

/// Enforce the row-shape contract before any column is written: `facts` is
/// present exactly for `Ready`/`Silent` (with no error), and `Failed` carries
/// a reason and no facts.
fn validate_row(row: &TrackFidelity) -> rusqlite::Result<()> {
    match (row.status, row.facts.is_some(), row.error.is_some()) {
        (FidelityStatus::Failed, false, true)
        | (FidelityStatus::Ready | FidelityStatus::Silent, true, false) => Ok(()),
        _ => Err(store_refusal(format!(
            "fidelity row for {} must carry facts and no error for Ready/Silent, \
             or an error and no facts for Failed",
            row.path.0
        ))),
    }
}

/// Decode one row selected with [`flagged_page_sql`]: the 23 track columns
/// through [`track_from_row`], then the flagged Passport's summary at the
/// requested version — status (23), finding mask (24) and error (25).
fn flagged_track_from_row(row: &Row<'_>) -> rusqlite::Result<FlaggedTrack> {
    let track = track_from_row(row)?;
    let status_raw: String = row.get(23)?;
    let status = FidelityStatus::from_stored(&status_raw)
        .ok_or_else(|| invalid_column(23, "track_fidelity.status", Type::Text))?;
    let finding_mask = u64_column(row, 24, "finding_mask")?;
    let error: Option<String> = row.get(25)?;
    Ok(FlaggedTrack {
        track,
        status,
        error,
        finding_mask,
    })
}

/// Decode one row selected with [`SELECT_BY_PATH_SQL`].
fn decode_row(row: &Row<'_>) -> rusqlite::Result<TrackFidelity> {
    let path: String = row.get(0)?;
    let analysis_version = u32_column(row, 1, "analysis_version")?;
    let source_len = u64_column(row, 2, "source_len")?;
    let source_mtime_nanos: i64 = row.get(3)?;
    let status_raw: String = row.get(4)?;
    let status = FidelityStatus::from_stored(&status_raw)
        .ok_or_else(|| invalid_column(4, "track_fidelity.status", Type::Text))?;
    let error: Option<String> = row.get(5)?;
    let facts = match status {
        FidelityStatus::Failed => None,
        FidelityStatus::Ready | FidelityStatus::Silent => Some(decode_facts(row)?),
    };
    let computed_at_nanos: i64 = row.get(26)?;
    let finding_mask = u64_column(row, 27, "finding_mask")?;
    Ok(TrackFidelity {
        path: TrackId(path),
        analysis_version,
        source_len,
        source_mtime_nanos,
        status,
        error,
        facts,
        computed_at_nanos,
        finding_mask,
    })
}

/// Decode columns 7 through 25 of a `Ready`/`Silent` row into its facts.
fn decode_facts(row: &Row<'_>) -> rusqlite::Result<FidelityFacts> {
    let codec_name: Option<String> = row.get(6)?;
    let codec_name =
        codec_name.ok_or_else(|| invalid_column(6, "track_fidelity.codec", Type::Text))?;
    let lossless = row.get::<_, Option<i64>>(7)?.unwrap_or(0) != 0;
    let codec = AudioCodec::from_stored(&codec_name, lossless);
    let integrity_raw: Option<String> = row.get(25)?;
    let integrity = integrity_raw
        .as_deref()
        .and_then(IntegrityOutcome::from_stored)
        .ok_or_else(|| invalid_column(25, "track_fidelity.integrity", Type::Text))?;
    Ok(FidelityFacts {
        codec,
        sample_rate: u32_column(row, 8, "sample_rate")?,
        channels: u16_column(row, 9, "channels")?,
        bit_depth: optional_u16_column(row, 10, "bit_depth")?,
        bitrate_bps: optional_u64_column(row, 11, "bitrate_bps")?,
        loudness_lufs: row.get(12)?,
        true_peak_dbtp: row.get(13)?,
        sample_peak_dbfs: row.get(14)?,
        loudness_range_lu: row.get(15)?,
        plr_lu: row.get(16)?,
        clipped_samples: u64_column(row, 17, "clipped_samples")?,
        clipped_runs: u64_column(row, 18, "clipped_runs")?,
        bandwidth_hz: row.get(19)?,
        edge_db_per_octave: row.get(20)?,
        dead_zone_share: row.get(21)?,
        effective_bit_depth: optional_u16_column(row, 22, "effective_bit_depth")?,
        expected_frames: optional_u64_column(row, 23, "expected_frames")?,
        decoded_frames: u64_column(row, 24, "decoded_frames")?,
        integrity,
    })
}

fn invalid_column(index: usize, column: &str, ty: Type) -> rusqlite::Error {
    rusqlite::Error::InvalidColumnType(index, column.to_owned(), ty)
}

fn int_param(value: u64, column: &'static str) -> rusqlite::Result<i64> {
    i64::try_from(value).map_err(|_| {
        store_refusal(format!(
            "track_fidelity.{column} value {value} exceeds SQLite INTEGER range"
        ))
    })
}

fn count_column(row: &Row<'_>, index: usize, column: &'static str) -> rusqlite::Result<usize> {
    let raw: i64 = row.get(index)?;
    usize::try_from(raw).map_err(|_| invalid_column(index, column, Type::Integer))
}

fn u64_column(row: &Row<'_>, index: usize, column: &'static str) -> rusqlite::Result<u64> {
    let raw: i64 = row.get(index)?;
    u64::try_from(raw)
        .map_err(|_| invalid_column(index, &format!("track_fidelity.{column}"), Type::Integer))
}

fn optional_u64_column(
    row: &Row<'_>,
    index: usize,
    column: &'static str,
) -> rusqlite::Result<Option<u64>> {
    let raw: Option<i64> = row.get(index)?;
    raw.map(|value| {
        u64::try_from(value)
            .map_err(|_| invalid_column(index, &format!("track_fidelity.{column}"), Type::Integer))
    })
    .transpose()
}

fn u32_column(row: &Row<'_>, index: usize, column: &'static str) -> rusqlite::Result<u32> {
    let raw: i64 = row.get(index)?;
    u32::try_from(raw)
        .map_err(|_| invalid_column(index, &format!("track_fidelity.{column}"), Type::Integer))
}

fn u16_column(row: &Row<'_>, index: usize, column: &'static str) -> rusqlite::Result<u16> {
    let raw: i64 = row.get(index)?;
    u16::try_from(raw)
        .map_err(|_| invalid_column(index, &format!("track_fidelity.{column}"), Type::Integer))
}

fn optional_u16_column(
    row: &Row<'_>,
    index: usize,
    column: &'static str,
) -> rusqlite::Result<Option<u16>> {
    let raw: Option<i64> = row.get(index)?;
    raw.map(|value| {
        u16::try_from(value)
            .map_err(|_| invalid_column(index, &format!("track_fidelity.{column}"), Type::Integer))
    })
    .transpose()
}
