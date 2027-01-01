//! The path-keyed rewrite core: the table inventory, the staging discipline,
//! and the duplicate-edge re-insertion shared by every transaction that moves
//! stored paths.
//!
//! Two writers move stored paths: Library Path relocation
//! ([`commit_relocation_in_tx`](super::relocation)) and the one-time verbatim
//! spelling normalization pass ([`super::sqlite::SqliteStore`]). Both obey
//! the same schema facts:
//!
//! * `tracks.path` is a primary key; `track_fingerprints`, `track_fidelity`,
//!   `track_source_tags`, and `track_tag_edits` reference it with
//!   `ON DELETE CASCADE` and no `ON UPDATE` action; `duplicate_edges`
//!   references `track_fingerprints(path)`, and `duplicate_ignores`
//!   references `tracks(path)`. A path that moves must therefore move in every
//!   table together, and foreign-key enforcement has to be deferred to
//!   `COMMIT` (`PRAGMA defer_foreign_keys = ON`) so the temporary staging
//!   spellings below never trip an immediate check.
//! * Staging moves every source path to a unique temporary spelling first
//!   (primary keys are immediate), then moves each temporary spelling to its
//!   final destination, so a destination that equals another moving source —
//!   nested roots, a swap, a spelling that peels onto a sibling — never
//!   collides while the rows are in flight.
//! * `duplicate_edges` and `duplicate_ignores` carry `CHECK (track_a <
//!   track_b)` and a composite primary key over the pair, so their rows are
//!   captured and deleted before the move, then re-inserted with canonical
//!   endpoints. A move that collapses an edge onto one path, or maps two
//!   pairs onto the same canonical pair, is refused as a whole transaction.
//! * `playlist_entries.track_id` carries no enforced link to `tracks`
//!   (dangling references are valid product behavior), but a resolvable entry
//!   still has to follow its Track or the playlist would point at a row that
//!   no longer exists.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, params};

/// One staged move: a source spelling and the spelling it moves to. `from`
/// is what every path-keyed row holds today; `to` is what the row will hold
/// at `COMMIT`.
pub(crate) struct PathMove {
    pub(crate) from: String,
    pub(crate) to: String,
}

/// The `duplicate_edges` row captured before the move and re-inserted after:
/// its endpoints as stored plus the two facts the table carries.
pub(crate) struct EdgeRow {
    pub(crate) track_a: String,
    pub(crate) track_b: String,
    pub(crate) confidence: f64,
    pub(crate) overlap_ratio: f64,
}

/// The `duplicate_ignores` row captured before the move and re-inserted
/// after: its endpoints as stored plus when the listener ignored the pair.
pub(crate) struct IgnoreRow {
    pub(crate) track_a: String,
    pub(crate) track_b: String,
    pub(crate) ignored_at_nanos: i64,
}

/// Counts of the rows one rewrite moved, per path-keyed table.
#[derive(Default)]
pub(crate) struct PathRewriteCounts {
    pub(crate) tracks: usize,
    pub(crate) fingerprints: usize,
    pub(crate) fidelity: usize,
    pub(crate) source_tags: usize,
    pub(crate) tag_edits: usize,
    pub(crate) playlist_entries: usize,
}

/// Turn `moves` into a source→destination lookup for re-inserting captured
/// duplicate rows. A captured endpoint that is not in the map keeps its
/// spelling (an edge or ignore pair whose other endpoint moved only).
fn destination_map(moves: &[PathMove]) -> HashMap<&str, &str> {
    moves
        .iter()
        .map(|movement| (movement.from.as_str(), movement.to.as_str()))
        .collect()
}

/// Resolve one captured endpoint through the move map.
fn resolved<'a>(map: &HashMap<&'a str, &'a str>, raw: &'a str) -> &'a str {
    map.get(raw).copied().unwrap_or(raw)
}

/// Order a resolved pair canonically (`track_a < track_b`), the table's
/// `CHECK` and the shape the duplicate projection reads.
fn canonical_pair<'a>(first: &'a str, second: &'a str) -> (&'a str, &'a str) {
    if first <= second {
        (first, second)
    } else {
        (second, first)
    }
}

/// Defer foreign-key enforcement to `COMMIT` for the current transaction.
///
/// The staged temporary spellings are only valid in the transaction's final
/// committed state, and every path-keyed table references `tracks(path)` with
/// `ON DELETE CASCADE` and no `ON UPDATE` action: an immediate check would
/// refuse the first staging move. The pragma is transaction-local (it resets
/// at `COMMIT`/`ROLLBACK`).
pub(crate) fn defer_foreign_keys(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch("PRAGMA defer_foreign_keys = ON;")
}

/// Allocate a unique temporary spelling beside every spelling the move
/// already touches and every row of the table `exists_sql` probes. `prefix`
/// is the staging marker's stem, `index` the move's ordinal — the marker is
/// stable for a given move so a failure's error names a reproducible path.
pub(crate) fn allocate_marker(
    conn: &Connection,
    prefix: &str,
    index: usize,
    taken: &mut HashSet<String>,
    exists_sql: &str,
) -> rusqlite::Result<String> {
    let mut attempt = 0usize;
    loop {
        let candidate = if attempt == 0 {
            format!("{prefix}-{index}")
        } else {
            format!("{prefix}-{index}-{attempt}")
        };
        attempt += 1;
        if taken.contains(&candidate) {
            continue;
        }
        let exists: i64 = conn.query_row(exists_sql, [candidate.as_str()], |row| row.get(0))?;
        if exists == 0 {
            taken.insert(candidate.clone());
            return Ok(candidate);
        }
    }
}

/// The taken-spelling set every marker allocation in one transaction shares:
/// every move's source and destination, so a staging marker can never land on
/// a path another row will occupy at `COMMIT`.
pub(crate) fn taken_spellings(moves: &[PathMove]) -> HashSet<String> {
    let mut taken: HashSet<String> = HashSet::with_capacity(moves.len() * 2);
    for movement in moves {
        taken.insert(movement.from.clone());
        taken.insert(movement.to.clone());
    }
    taken
}

/// Stage every move through its temporary spelling: `tracks.path` and every
/// path-keyed child move from `from` to `temp`, and `playlist_entries.track_id`
/// moves from `from` to its entry marker. Returns the two temporary spellings
/// per move, in move order, for [`finalize_staged_moves`].
///
/// `missing_error` spells the refusal when a source Track is gone (the caller's
/// staleness message); a Track that was never there is a refusal, not a silent
/// skip, because the caller's move set is derived from live rows.
pub(crate) fn stage_moves(
    conn: &Connection,
    moves: &[PathMove],
    prefix: &str,
    taken: &mut HashSet<String>,
    missing_error: impl Fn(&str) -> rusqlite::Error,
) -> rusqlite::Result<(Vec<String>, Vec<String>)> {
    let mut temporary_paths: Vec<String> = Vec::with_capacity(moves.len());
    let mut entry_markers: Vec<String> = Vec::with_capacity(moves.len());
    for (index, movement) in moves.iter().enumerate() {
        let temp = allocate_marker(
            conn,
            &format!("{prefix}-tmp"),
            index,
            taken,
            "SELECT EXISTS(SELECT 1 FROM tracks WHERE path = ?1)",
        )?;
        let marker = allocate_marker(
            conn,
            &format!("{prefix}-entry"),
            index,
            taken,
            "SELECT EXISTS(SELECT 1 FROM playlist_entries WHERE track_id = ?1)",
        )?;
        temporary_paths.push(temp.clone());
        entry_markers.push(marker.clone());

        let tracks_changed = conn.execute(
            "UPDATE tracks SET path = ?1 WHERE path = ?2",
            params![temp.as_str(), movement.from.as_str()],
        )?;
        if tracks_changed != 1 {
            return Err(missing_error(&movement.from));
        }
        for table in PATH_KEYED_TRACK_CHILDREN {
            conn.execute(
                &format!("UPDATE {table} SET path = ?1 WHERE path = ?2"),
                params![temp.as_str(), movement.from.as_str()],
            )?;
        }
        conn.execute(
            "UPDATE playlist_entries SET track_id = ?1 WHERE track_id = ?2",
            params![marker.as_str(), movement.from.as_str()],
        )?;
    }
    Ok((temporary_paths, entry_markers))
}

/// The path-keyed child tables that follow `tracks(path)` one-for-one. Every
/// one has `path` as its primary key referencing `tracks(path) ON DELETE
/// CASCADE`; a table added to that chain must be listed here and in
/// [`stage_moves`]/[`finalize_staged_moves`].
const PATH_KEYED_TRACK_CHILDREN: &[&str] = &[
    "track_fingerprints",
    "track_fidelity",
    "track_source_tags",
    "track_tag_edits",
];

/// Move each staged row from its temporary spelling to its final destination
/// and write the recomputed `path_key` beside the Track's final raw path.
/// Returns the number of rows moved per table.
pub(crate) fn finalize_staged_moves(
    conn: &Connection,
    moves: &[PathMove],
    temporary_paths: &[String],
    entry_markers: &[String],
    path_key_for: impl Fn(&str) -> String,
) -> rusqlite::Result<PathRewriteCounts> {
    let mut counts = PathRewriteCounts::default();
    for (index, movement) in moves.iter().enumerate() {
        let temp = &temporary_paths[index];
        let marker = &entry_markers[index];
        let new_key = path_key_for(&movement.to);
        let tracks_changed = conn.execute(
            "UPDATE tracks SET path = ?1, path_key = ?2 WHERE path = ?3",
            params![movement.to.as_str(), new_key.as_str(), temp.as_str()],
        )?;
        if tracks_changed != 1 {
            return Err(super::sqlite::store_refusal(
                "a staged Track disappeared while finalizing a path rewrite".to_string(),
            ));
        }
        counts.tracks += tracks_changed;
        counts.fingerprints += conn.execute(
            "UPDATE track_fingerprints SET path = ?1 WHERE path = ?2",
            params![movement.to.as_str(), temp.as_str()],
        )?;
        counts.fidelity += conn.execute(
            "UPDATE track_fidelity SET path = ?1 WHERE path = ?2",
            params![movement.to.as_str(), temp.as_str()],
        )?;
        counts.source_tags += conn.execute(
            "UPDATE track_source_tags SET path = ?1 WHERE path = ?2",
            params![movement.to.as_str(), temp.as_str()],
        )?;
        counts.tag_edits += conn.execute(
            "UPDATE track_tag_edits SET path = ?1 WHERE path = ?2",
            params![movement.to.as_str(), temp.as_str()],
        )?;
        counts.playlist_entries += conn.execute(
            "UPDATE playlist_entries SET track_id = ?1 WHERE track_id = ?2",
            params![movement.to.as_str(), marker.as_str()],
        )?;
    }
    Ok(counts)
}

/// Re-insert the captured `duplicate_edges` rows with canonical endpoints,
/// resolving each endpoint through the move map (an endpoint that did not
/// move keeps its spelling).
///
/// Refuses — as the whole transaction, like every refusal here — a move that
/// collapses an edge's two endpoints onto one path, two edges that collapse
/// onto the same canonical pair, or a canonical pair an existing edge already
/// occupies. `collision_error` spells each refusal for the caller's context.
pub(crate) fn reinsert_edges(
    conn: &Connection,
    edges: &[EdgeRow],
    moves: &[PathMove],
    collision: &impl DuplicateCollision,
) -> rusqlite::Result<usize> {
    let map = destination_map(moves);
    let mut seen_pairs: HashSet<(String, String)> = HashSet::with_capacity(edges.len());
    let mut inserted = 0usize;
    for edge in edges {
        let new_a = resolved(&map, edge.track_a.as_str());
        let new_b = resolved(&map, edge.track_b.as_str());
        if new_a == new_b {
            return Err(collision.refuse(
                "duplicate edge",
                &edge.track_a,
                &edge.track_b,
                EdgeKind::Collapse,
                new_a,
            ));
        }
        let (first, second) = canonical_pair(new_a, new_b);
        let pair = (first.to_string(), second.to_string());
        if !seen_pairs.insert(pair) {
            return Err(collision.refuse(
                "duplicate edge",
                &edge.track_a,
                &edge.track_b,
                EdgeKind::DuplicatePair,
                first,
            ));
        }
        let occupied: i64 = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM duplicate_edges WHERE track_a = ?1 AND track_b = ?2)",
            params![first, second],
            |row| row.get(0),
        )?;
        if occupied != 0 {
            return Err(collision.refuse(
                "duplicate edge",
                &edge.track_a,
                &edge.track_b,
                EdgeKind::Collision,
                first,
            ));
        }
        conn.execute(
            "INSERT INTO duplicate_edges(track_a, track_b, confidence, overlap_ratio)
             VALUES (?1, ?2, ?3, ?4)",
            params![first, second, edge.confidence, edge.overlap_ratio],
        )?;
        inserted += 1;
    }
    Ok(inserted)
}

/// The three shapes a captured duplicate row can collide in while a move is
/// re-inserted. The caller spells each refusal for its own context (relocation
/// names the old and new roots; normalization names the spelling change) by
/// implementing [`DuplicateCollision`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EdgeKind {
    /// Both endpoints of one pair resolved to the same path.
    Collapse,
    /// Two captured pairs resolved onto the same canonical pair.
    DuplicatePair,
    /// A captured pair's canonical form is occupied by an existing row.
    Collision,
}

/// The refusal channel for a duplicate-row collision: the caller turns the
/// collision facts into its own transaction error (relocation names the roots;
/// normalization names the spelling change).
pub(crate) trait DuplicateCollision {
    /// Refuse the captured pair `track_a` < `track_b` that resolved to the
    /// shape `kind` against `resolved` (the collapsed endpoint or the
    /// canonical pair's first endpoint).
    fn refuse(
        &self,
        what: &str,
        track_a: &str,
        track_b: &str,
        kind: EdgeKind,
        resolved: &str,
    ) -> rusqlite::Error;
}

/// One refusal's message for a captured duplicate row that collided while its
/// endpoints moved.
pub(crate) fn edge_collision_message(
    what: &str,
    track_a: &str,
    track_b: &str,
    kind: EdgeKind,
    resolved: &str,
) -> String {
    match kind {
        EdgeKind::Collapse => {
            format!("{what} between `{track_a}` and `{track_b}` collapses onto `{resolved}`")
        }
        EdgeKind::DuplicatePair => {
            format!("{what}s collapse onto the same canonical pair `{resolved}`")
        }
        EdgeKind::Collision => format!("{what} `{resolved}` collides with an existing row"),
    }
}

/// Re-insert the captured `duplicate_ignores` rows with canonical endpoints,
/// refusing the same three collision shapes as [`reinsert_edges`].
pub(crate) fn reinsert_ignores(
    conn: &Connection,
    ignores: &[IgnoreRow],
    moves: &[PathMove],
    collision: &impl DuplicateCollision,
) -> rusqlite::Result<usize> {
    let map = destination_map(moves);
    let mut seen_pairs: HashSet<(String, String)> = HashSet::with_capacity(ignores.len());
    let mut inserted = 0usize;
    for ignore in ignores {
        let new_a = resolved(&map, ignore.track_a.as_str());
        let new_b = resolved(&map, ignore.track_b.as_str());
        if new_a == new_b {
            return Err(collision.refuse(
                "ignored duplicate pair",
                &ignore.track_a,
                &ignore.track_b,
                EdgeKind::Collapse,
                new_a,
            ));
        }
        let (first, second) = canonical_pair(new_a, new_b);
        let pair = (first.to_string(), second.to_string());
        if !seen_pairs.insert(pair) {
            return Err(collision.refuse(
                "ignored duplicate pair",
                &ignore.track_a,
                &ignore.track_b,
                EdgeKind::DuplicatePair,
                first,
            ));
        }
        let occupied: i64 = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM duplicate_ignores WHERE track_a = ?1 AND track_b = ?2)",
            params![first, second],
            |row| row.get(0),
        )?;
        if occupied != 0 {
            return Err(collision.refuse(
                "ignored duplicate pair",
                &ignore.track_a,
                &ignore.track_b,
                EdgeKind::Collision,
                first,
            ));
        }
        conn.execute(
            "INSERT INTO duplicate_ignores(track_a, track_b, ignored_at_nanos)
             VALUES (?1, ?2, ?3)",
            params![first, second, ignore.ignored_at_nanos],
        )?;
        inserted += 1;
    }
    Ok(inserted)
}

/// Delete every `duplicate_edges` row whose `track_a` or `track_b` is one of
/// `spellings`, returning the rows as captured (so they can be re-inserted
/// with canonical endpoints after the move).
pub(crate) fn capture_and_delete_edges(
    conn: &Connection,
    spellings: &HashSet<String>,
) -> rusqlite::Result<Vec<EdgeRow>> {
    let mut stmt = conn.prepare_cached(
        "SELECT track_a, track_b, confidence, overlap_ratio FROM duplicate_edges
         ORDER BY track_a, track_b",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, f64>(2)?,
            row.get::<_, f64>(3)?,
        ))
    })?;
    let captured: Vec<EdgeRow> = rows
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter(|(a, b, _, _)| spellings.contains(a) || spellings.contains(b))
        .map(|(track_a, track_b, confidence, overlap_ratio)| EdgeRow {
            track_a,
            track_b,
            confidence,
            overlap_ratio,
        })
        .collect();
    for edge in &captured {
        conn.execute(
            "DELETE FROM duplicate_edges WHERE track_a = ?1 AND track_b = ?2",
            params![edge.track_a.as_str(), edge.track_b.as_str()],
        )?;
    }
    Ok(captured)
}

/// Delete every `duplicate_ignores` row whose `track_a` or `track_b` is one
/// of `spellings`, returning the rows as captured.
pub(crate) fn capture_and_delete_ignores(
    conn: &Connection,
    spellings: &HashSet<String>,
) -> rusqlite::Result<Vec<IgnoreRow>> {
    let mut stmt = conn.prepare_cached(
        "SELECT track_a, track_b, ignored_at_nanos FROM duplicate_ignores
         ORDER BY track_a, track_b",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    let captured: Vec<IgnoreRow> = rows
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter(|(a, b, _)| spellings.contains(a) || spellings.contains(b))
        .map(|(track_a, track_b, ignored_at_nanos)| IgnoreRow {
            track_a,
            track_b,
            ignored_at_nanos,
        })
        .collect();
    for ignore in &captured {
        conn.execute(
            "DELETE FROM duplicate_ignores WHERE track_a = ?1 AND track_b = ?2",
            params![ignore.track_a.as_str(), ignore.track_b.as_str()],
        )?;
    }
    Ok(captured)
}
