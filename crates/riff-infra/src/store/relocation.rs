//! Library Path relocation preview: selection, counts, and collision report.
//!
//! [`preview_relocation_in_tx`] is the one place that computes what moving a
//! Library Path from its registered root to a candidate mounted root would
//! rewrite. It reads through the indexed `tracks.path_key` column under the
//! record's stored policy — the same policy-key membership rule folder reads
//! and `remove_library_path` use — so a stored Track spelling differing from
//! the root by case or Unicode form is included while a byte-prefix sibling
//! (`m:/music2`) is not. It never compares raw path text to decide
//! membership and never writes to the Store.
//!
//! The preview reports exact counts for every path-keyed fact:
//! `tracks`, `playlist_entries`, `track_fingerprints`, `track_fidelity`, and
//! `duplicate_edges` (edges with at least one endpoint in the relocation
//! set, each edge counted once). `duplicate_ignores` rows move with their
//! endpoint paths too, preserving the listener's ignored-pair decisions. `missing_files` is a filesystem probe over
//! the mapped destinations, performed by [`RelocationPreviewStore`] after
//! the connection lock is released; inside a commit transaction the in-tx
//! preview leaves it at zero.
//!
//! Collisions block confirmation (`RelocationPreview::is_confirmable`):
//!
//! * [`RelocationCollision::RootOverlap`] — the candidate root equals,
//!   contains, or lies inside another active (non-forgotten) Library Path
//!   root under the candidate policy (or that record's stored policy).
//! * [`RelocationCollision::DestinationExists`] — an existing Track outside
//!   the relocation set already occupies a destination, matched through the
//!   indexed raw path (`tracks.path`) or the derived destination key
//!   (`tracks.path_key = path_key(destination, new_policy)`). Existing rows
//!   outside every registered root are keyed under the platform default
//!   policy and rows under a registered root under that root's policy; an
//!   existing row whose key was derived under a weaker policy than the
//!   candidate's is still caught when its raw spelling matches, and a root
//!   overlap with its registered Library Path refuses the relocation.
//! * [`RelocationCollision::DuplicateDestination`] — two moving sources map
//!   to the same raw destination, or a duplicate edge's endpoints collapse
//!   onto one path.
//! * [`RelocationCollision::PolicyReinterpretation`] — two moving sources
//!   keep distinct raw destination spellings that compare equal under the
//!   candidate policy (case or Unicode folding), or a duplicate edge's two
//!   endpoints collapse onto one destination key. This is also the warning
//!   for a policy change on the same root.
//!
//! Duplicate-edge endpoint ordering is recalculated in canonical order for
//! every affected edge while checking for collapse; the preview never
//! writes the reordering (ticket 07's commit applies it).
//!
//! Ticket 07's commit runs [`preview_relocation_in_tx`] inside its single
//! `BEGIN IMMEDIATE` transaction to compare against the plan and detect a
//! stale preview, then rewrites every path-keyed row atomically.
//!
//! [`commit_relocation_in_tx`] handles the schema's delete-cascade-only
//! foreign keys (`track_fingerprints`, `track_fidelity`, `track_source_tags`,
//! and `track_tag_edits` reference `tracks(path)`, and `duplicate_edges`
//! references `track_fingerprints(path)`)
//! with `PRAGMA defer_foreign_keys = ON` inside the transaction plus a
//! temporary-path staging pass: every moving row is first moved to a unique
//! temporary path, then moved to its final destination, so nested roots and
//! destination paths that reuse another moving source path never violate an
//! immediate primary key. Affected `duplicate_edges` rows are captured and
//! deleted before the move, then re-inserted with canonical
//! `track_a < track_b` endpoints and their original confidence and overlap
//! ratio; any collapse or canonical-pair collision refuses the whole commit.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use riff_library::domain::path_identity::{key_is_within, relocate_raw_path};
use riff_persistence::errors::StoreError;
use riff_persistence::path_identity::PathIdentityPolicy;
use riff_persistence::store::{
    LibraryPathRecord, PathRewrite, RelocationCollision, RelocationPlan, RelocationPreview,
    RelocationPreviewStore, RelocationRequest, RelocationResult, VolumeIdentitySource,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::sqlite::{
    RootMembership, SessionGeneration, SqliteStore, load_library_path_records, now_nanos, op_error,
    path_key_for, store_refusal,
};

impl RelocationPreviewStore for SqliteStore {
    fn preview_relocation(
        &self,
        request: &RelocationRequest,
    ) -> Result<RelocationPreview, StoreError> {
        let mut preview =
            self.with_read_connection(|conn| preview_relocation_in_tx(conn, request))?;
        preview.missing_files = preview
            .rewrites
            .iter()
            .filter(|rewrite| std::fs::metadata(&rewrite.to).is_err())
            .count();
        Ok(preview)
    }

    fn commit_relocation(&mut self, plan: &RelocationPlan) -> Result<RelocationResult, StoreError> {
        let result = self.mutate(
            SessionGeneration::Library,
            Result::is_ok,
            "failed to commit relocation",
            |conn| commit_relocation_in_tx(conn, plan),
        )?;
        self.bump_relocation_generations_after_commit();
        Ok(result)
    }
}

/// Apply a confirmed relocation plan as one immediate durable transaction on
/// an already-open connection (called inside [`SqliteStore::mutate`]'s
/// `BEGIN IMMEDIATE` transaction).
///
/// Re-runs [`preview_relocation_in_tx`] against the live Store and refuses a
/// stale plan, a changed Library Path record or candidate volume identity,
/// or any live collision before writing anything. The rewrite then stages
/// every moving row through a unique temporary path under
/// `PRAGMA defer_foreign_keys = ON`, writes final paths and recomputed
/// `path_key` values, re-inserts duplicate edges in canonical order, and
/// updates the Library Path root record, legacy path row, and root Watch
/// State in the same transaction.
#[allow(
    clippy::too_many_lines,
    reason = "one linear transactional pass: validate, stage, finalize, re-insert edges, update root rows"
)]
fn commit_relocation_in_tx(
    conn: &Connection,
    plan: &RelocationPlan,
) -> rusqlite::Result<RelocationResult> {
    let request = &plan.request;
    let fresh = preview_relocation_in_tx(conn, request).map_err(preview_refusal)?;
    let records = load_library_path_records(conn)?;
    let record = records
        .iter()
        .find(|record| record.id == request.library_path_id)
        .ok_or_else(|| {
            store_refusal(format!(
                "Library Path `{}` was not found",
                request.library_path_id
            ))
        })?;
    validate_relocation_plan(plan, &fresh, record).map_err(store_refusal)?;

    let old_root_text = request.old_root.to_string_lossy().into_owned();
    let new_root_text = request.new_root.to_string_lossy().into_owned();
    let membership = RootMembership::for_policy(&old_root_text, request.old_policy);
    let rewrite_pairs: Vec<(String, String)> = plan
        .rewrites
        .iter()
        .map(|rewrite| {
            (
                rewrite.from.to_string_lossy().into_owned(),
                rewrite.to.to_string_lossy().into_owned(),
            )
        })
        .collect();
    let rewrite_map: HashMap<&str, &str> = rewrite_pairs
        .iter()
        .map(|(from, to)| (from.as_str(), to.as_str()))
        .collect();

    // Defer foreign-key enforcement to COMMIT for this transaction only:
    // the moving rows reference each other by path with ON DELETE CASCADE
    // and no ON UPDATE action, and the temporary staging paths below are
    // only valid in the transaction's final committed state.
    conn.execute_batch("PRAGMA defer_foreign_keys = ON;")?;

    let affected_edges = select_relocation_edge_rows(conn, &membership)?;
    let affected_ignores = select_relocation_ignore_rows(conn, &membership)?;
    conn.execute(
        &format!(
            "DELETE FROM duplicate_edges
             WHERE track_a IN (SELECT path FROM tracks WHERE {})
                OR track_b IN (SELECT path FROM tracks WHERE {})",
            RootMembership::SQL,
            RootMembership::SQL
        ),
        membership.params(),
    )?;
    conn.execute(
        &format!(
            "DELETE FROM duplicate_ignores
             WHERE track_a IN (SELECT path FROM tracks WHERE {})
                OR track_b IN (SELECT path FROM tracks WHERE {})",
            RootMembership::SQL,
            RootMembership::SQL
        ),
        membership.params(),
    )?;

    let mut taken_markers: HashSet<String> = HashSet::with_capacity(rewrite_pairs.len() * 3);
    for (from, to) in &rewrite_pairs {
        taken_markers.insert(from.clone());
        taken_markers.insert(to.clone());
    }
    let mut temporary_paths: Vec<String> = Vec::with_capacity(rewrite_pairs.len());
    let mut entry_markers: Vec<String> = Vec::with_capacity(rewrite_pairs.len());
    for (index, (from, _to)) in rewrite_pairs.iter().enumerate() {
        let temp = allocate_relocation_marker(
            conn,
            "\u{1}riff-relocation-tmp",
            index,
            &mut taken_markers,
            "SELECT EXISTS(SELECT 1 FROM tracks WHERE path = ?1)",
        )?;
        let marker = allocate_relocation_marker(
            conn,
            "\u{1}riff-relocation-entry",
            index,
            &mut taken_markers,
            "SELECT EXISTS(SELECT 1 FROM playlist_entries WHERE track_id = ?1)",
        )?;
        temporary_paths.push(temp.clone());
        entry_markers.push(marker.clone());

        let tracks_changed = conn.execute(
            "UPDATE tracks SET path = ?1 WHERE path = ?2",
            params![temp.as_str(), from.as_str()],
        )?;
        if tracks_changed != 1 {
            return Err(store_refusal(format!(
                "relocation preview is stale: Track `{from}` was not found while committing relocation from `{old_root_text}` to `{new_root_text}`"
            )));
        }
        conn.execute(
            "UPDATE track_fingerprints SET path = ?1 WHERE path = ?2",
            params![temp.as_str(), from.as_str()],
        )?;
        conn.execute(
            "UPDATE track_fidelity SET path = ?1 WHERE path = ?2",
            params![temp.as_str(), from.as_str()],
        )?;
        conn.execute(
            "UPDATE track_source_tags SET path = ?1 WHERE path = ?2",
            params![temp.as_str(), from.as_str()],
        )?;
        conn.execute(
            "UPDATE track_tag_edits SET path = ?1 WHERE path = ?2",
            params![temp.as_str(), from.as_str()],
        )?;
        conn.execute(
            "UPDATE playlist_entries SET track_id = ?1 WHERE track_id = ?2",
            params![marker.as_str(), from.as_str()],
        )?;
    }

    let mut result = RelocationResult::default();
    for (index, (from, to)) in rewrite_pairs.iter().enumerate() {
        let temp = &temporary_paths[index];
        let marker = &entry_markers[index];
        let new_key = path_key_for(to, request.new_policy);
        let tracks_changed = conn.execute(
            "UPDATE tracks SET path = ?1, path_key = ?2 WHERE path = ?3",
            params![to.as_str(), new_key.as_str(), temp.as_str()],
        )?;
        if tracks_changed != 1 {
            return Err(store_refusal(format!(
                "Track `{from}` disappeared while committing relocation to `{to}`"
            )));
        }
        result.tracks += tracks_changed;
        result.fingerprints += conn.execute(
            "UPDATE track_fingerprints SET path = ?1 WHERE path = ?2",
            params![to.as_str(), temp.as_str()],
        )?;
        result.fidelity += conn.execute(
            "UPDATE track_fidelity SET path = ?1 WHERE path = ?2",
            params![to.as_str(), temp.as_str()],
        )?;
        conn.execute(
            "UPDATE track_source_tags SET path = ?1 WHERE path = ?2",
            params![to.as_str(), temp.as_str()],
        )?;
        conn.execute(
            "UPDATE track_tag_edits SET path = ?1 WHERE path = ?2",
            params![to.as_str(), temp.as_str()],
        )?;
        result.playlist_entries += conn.execute(
            "UPDATE playlist_entries SET track_id = ?1 WHERE track_id = ?2",
            params![to.as_str(), marker.as_str()],
        )?;
    }

    let mut seen_pairs: HashSet<(String, String)> = HashSet::with_capacity(affected_edges.len());
    for (track_a, track_b, confidence, overlap_ratio) in affected_edges {
        let new_a = rewrite_map
            .get(track_a.as_str())
            .copied()
            .unwrap_or(track_a.as_str());
        let new_b = rewrite_map
            .get(track_b.as_str())
            .copied()
            .unwrap_or(track_b.as_str());
        if new_a == new_b {
            return Err(store_refusal(format!(
                "duplicate edge between `{track_a}` and `{track_b}` collapses onto `{new_a}` during relocation from `{old_root_text}` to `{new_root_text}`"
            )));
        }
        let (first, second) = if new_a <= new_b {
            (new_a, new_b)
        } else {
            (new_b, new_a)
        };
        let pair = (first.to_string(), second.to_string());
        if !seen_pairs.insert(pair) {
            return Err(store_refusal(format!(
                "duplicate edges collapse onto the same canonical pair `{first}` < `{second}` during relocation from `{old_root_text}` to `{new_root_text}`"
            )));
        }
        let occupied: i64 = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM duplicate_edges WHERE track_a = ?1 AND track_b = ?2)",
            params![first, second],
            |row| row.get(0),
        )?;
        if occupied != 0 {
            return Err(store_refusal(format!(
                "duplicate edge `{first}` < `{second}` collides with an existing duplicate edge during relocation from `{old_root_text}` to `{new_root_text}`"
            )));
        }
        conn.execute(
            "INSERT INTO duplicate_edges(track_a, track_b, confidence, overlap_ratio)
             VALUES (?1, ?2, ?3, ?4)",
            params![first, second, confidence, overlap_ratio],
        )?;
        result.duplicate_edges += 1;
    }

    let mut seen_ignored: HashSet<(String, String)> =
        HashSet::with_capacity(affected_ignores.len());
    for (track_a, track_b, ignored_at_nanos) in affected_ignores {
        let new_a = rewrite_map
            .get(track_a.as_str())
            .copied()
            .unwrap_or(track_a.as_str());
        let new_b = rewrite_map
            .get(track_b.as_str())
            .copied()
            .unwrap_or(track_b.as_str());
        if new_a == new_b {
            return Err(store_refusal(format!(
                "ignored duplicate pair between `{track_a}` and `{track_b}` collapses onto `{new_a}` during relocation from `{old_root_text}` to `{new_root_text}`"
            )));
        }
        let (first, second) = if new_a <= new_b {
            (new_a, new_b)
        } else {
            (new_b, new_a)
        };
        if !seen_ignored.insert((first.to_string(), second.to_string())) {
            return Err(store_refusal(format!(
                "ignored duplicate pairs collapse onto `{first}` < `{second}` during relocation from `{old_root_text}` to `{new_root_text}`"
            )));
        }
        let occupied: i64 = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM duplicate_ignores WHERE track_a = ?1 AND track_b = ?2)",
            params![first, second],
            |row| row.get(0),
        )?;
        if occupied != 0 {
            return Err(store_refusal(format!(
                "ignored duplicate pair `{first}` < `{second}` collides with an existing pair during relocation from `{old_root_text}` to `{new_root_text}`"
            )));
        }
        conn.execute(
            "INSERT INTO duplicate_ignores(track_a, track_b, ignored_at_nanos)
             VALUES (?1, ?2, ?3)",
            params![first, second, ignored_at_nanos],
        )?;
    }

    let record_root_text = record.last_mount_path.to_string_lossy().into_owned();
    let old_root_key = path_key_for(&record_root_text, record.path_policy);
    let now = now_nanos();
    let label_confirmed =
        record.label_confirmed || record.identity_source == VolumeIdentitySource::RemovableLabel;
    conn.execute(
        "UPDATE library_path_records
         SET last_mount_path = ?1, policy_bits = ?2, identity_value = ?3, last_seen_nanos = ?4,
             label_confirmed = ?5
         WHERE id = ?6",
        params![
            new_root_text.as_str(),
            i64::from(request.new_policy.bits()),
            plan.volume_identity.as_deref(),
            now,
            i64::from(label_confirmed),
            request.library_path_id.as_str(),
        ],
    )?;
    relocate_legacy_library_path(
        conn,
        &record_root_text,
        &old_root_key,
        request.old_policy,
        &new_root_text,
        !record.forgotten,
    )?;
    relocate_watch_state(
        conn,
        &record_root_text,
        &old_root_key,
        request.old_policy,
        &new_root_text,
    )?;

    Ok(result)
}

/// Turn a preview [`StoreError`] into the transaction-error channel's
/// refusal spelling so [`SqliteStore::mutate`] rolls back and surfaces the
/// same message.
fn preview_refusal(error: StoreError) -> rusqlite::Error {
    let StoreError::InvalidOperation(message) = error;
    store_refusal(message)
}

/// Refuse a stale or inconsistent relocation plan against the live preview
/// and current Library Path record.
#[allow(
    clippy::too_many_lines,
    reason = "one linear staleness check naming the record, collision, identity, rewrite, and count mismatches"
)]
fn validate_relocation_plan(
    plan: &RelocationPlan,
    fresh: &RelocationPreview,
    record: &LibraryPathRecord,
) -> Result<(), String> {
    let request = &plan.request;
    let old_root = request.old_root.display();
    let new_root = request.new_root.display();
    if record.path_policy != request.old_policy {
        return Err(format!(
            "relocation preview is stale: Library Path `{}` stored policy no longer matches the request old policy for relocation from `{old_root}` to `{new_root}`",
            record.id
        ));
    }
    let record_root_text = record.last_mount_path.to_string_lossy();
    let old_root_text = request.old_root.to_string_lossy();
    if path_key_for(record_root_text.as_ref(), record.path_policy)
        != path_key_for(old_root_text.as_ref(), request.old_policy)
    {
        return Err(format!(
            "relocation preview is stale: Library Path `{}` registered root `{}` no longer matches request old root `{}` for relocation to `{new_root}`",
            record.id,
            record.last_mount_path.display(),
            request.old_root.display()
        ));
    }
    if !fresh.collisions.is_empty() {
        return Err(format!(
            "relocation from `{old_root}` to `{new_root}` is refused: {} collision(s) block confirmation: {}",
            fresh.collisions.len(),
            describe_collisions(&fresh.collisions)
        ));
    }
    if fresh.volume_identity != plan.volume_identity {
        return Err(format!(
            "relocation preview is stale: Library Path `{}` volume identity for `{new_root}` changed from {} to {} since preview (old root `{old_root}`)",
            record.id,
            format_identity(plan.volume_identity.as_deref()),
            format_identity(fresh.volume_identity.as_deref())
        ));
    }
    if let Some(expected) = request.expected_identity.as_deref() {
        if plan.volume_identity.as_deref() != Some(expected) {
            return Err(format!(
                "relocation preview is stale: candidate volume identity `{expected}` at `{new_root}` does not match preview volume identity {} for relocation from `{old_root}`",
                format_identity(plan.volume_identity.as_deref())
            ));
        }
        // A collection-marker record keeps its marker pairing as the primary
        // identity, so a volume UUID change (partition rebuild) may update the
        // stored stable id at confirmation. Every other removable identity
        // must still match the stored value.
        let marker_identity = record.identity_source == VolumeIdentitySource::CollectionMarker;
        if let Some(known) = record.identity_value.as_deref()
            && known != expected
            && !marker_identity
        {
            return Err(format!(
                "candidate volume identity `{expected}` at `{new_root}` does not match Library Path `{}` registered volume identity `{known}` for relocation from `{old_root}`",
                record.id
            ));
        }
    } else if record.identity_value != plan.volume_identity {
        return Err(format!(
            "relocation preview is stale: Library Path `{}` stored volume identity changed from {} to {} for relocation from `{old_root}` to `{new_root}`",
            record.id,
            format_identity(plan.volume_identity.as_deref()),
            format_identity(record.identity_value.as_deref())
        ));
    }
    if fresh.rewrites != plan.rewrites {
        return Err(format!(
            "relocation preview is stale for Library Path `{}` from `{old_root}` to `{new_root}`: {}",
            record.id,
            describe_rewrite_mismatch(&plan.rewrites, &fresh.rewrites)
        ));
    }
    check_plan_count(
        "tracks",
        plan.track_count,
        fresh.track_count,
        &request.old_root,
        &request.new_root,
    )?;
    check_plan_count(
        "playlist entries",
        plan.playlist_entry_count,
        fresh.playlist_entry_count,
        &request.old_root,
        &request.new_root,
    )?;
    check_plan_count(
        "fingerprints",
        plan.fingerprint_count,
        fresh.fingerprint_count,
        &request.old_root,
        &request.new_root,
    )?;
    check_plan_count(
        "fidelity",
        plan.fidelity_count,
        fresh.fidelity_count,
        &request.old_root,
        &request.new_root,
    )?;
    check_plan_count(
        "duplicate edges",
        plan.duplicate_edge_count,
        fresh.duplicate_edge_count,
        &request.old_root,
        &request.new_root,
    )?;
    Ok(())
}

fn format_identity(identity: Option<&str>) -> String {
    identity.map_or_else(|| "none".to_string(), |value| format!("`{value}`"))
}

fn check_plan_count(
    label: &str,
    planned: usize,
    live: usize,
    old_root: &std::path::Path,
    new_root: &std::path::Path,
) -> Result<(), String> {
    if planned == live {
        return Ok(());
    }
    Err(format!(
        "relocation preview is stale: {label} count changed from {planned} to {live} for relocation from `{}` to `{}`",
        old_root.display(),
        new_root.display()
    ))
}

fn describe_collisions(collisions: &[RelocationCollision]) -> String {
    collisions
        .iter()
        .map(describe_collision)
        .collect::<Vec<_>>()
        .join("; ")
}

fn describe_collision(collision: &RelocationCollision) -> String {
    match collision {
        RelocationCollision::DestinationExists {
            source,
            destination,
        } => format!(
            "destination `{}` for `{}` already exists outside the relocation set",
            destination.display(),
            source.display()
        ),
        RelocationCollision::DuplicateDestination {
            source_a,
            source_b,
            destination,
        } => format!(
            "`{}` and `{}` both map to `{}`",
            source_a.display(),
            source_b.display(),
            destination.display()
        ),
        RelocationCollision::RootOverlap { other_root, detail } => format!(
            "root overlap with Library Path root `{}`: {detail}",
            other_root.display()
        ),
        RelocationCollision::PolicyReinterpretation { path_a, path_b } => format!(
            "distinct destination spellings `{}` and `{}` compare equal under the candidate policy",
            path_a.display(),
            path_b.display()
        ),
    }
}

fn describe_rewrite_mismatch(expected: &[PathRewrite], live: &[PathRewrite]) -> String {
    for (planned, actual) in expected.iter().zip(live) {
        if planned == actual {
            continue;
        }
        if planned.from != actual.from {
            return format!(
                "planned source `{}` -> `{}` but live selection maps `{}` -> `{}`",
                planned.from.display(),
                planned.to.display(),
                actual.from.display(),
                actual.to.display()
            );
        }
        return format!(
            "source `{}` now maps to `{}` instead of planned `{}`",
            actual.from.display(),
            actual.to.display(),
            planned.to.display()
        );
    }
    if live.len() > expected.len() {
        let extra = &live[expected.len()];
        format!(
            "live selection adds source `{}` -> `{}` not in the preview",
            extra.from.display(),
            extra.to.display()
        )
    } else {
        let missing = &expected[live.len()];
        format!(
            "live selection no longer includes planned source `{}` -> `{}`",
            missing.from.display(),
            missing.to.display()
        )
    }
}

fn select_relocation_edge_rows(
    conn: &Connection,
    membership: &RootMembership,
) -> rusqlite::Result<Vec<(String, String, f64, f64)>> {
    let sql = format!(
        "SELECT track_a, track_b, confidence, overlap_ratio FROM duplicate_edges
         WHERE track_a IN (SELECT path FROM tracks WHERE {})
            OR track_b IN (SELECT path FROM tracks WHERE {})
         ORDER BY track_a, track_b",
        RootMembership::SQL,
        RootMembership::SQL
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map(membership.params(), |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, f64>(2)?,
            row.get::<_, f64>(3)?,
        ))
    })?;
    rows.collect()
}

fn select_relocation_ignore_rows(
    conn: &Connection,
    membership: &RootMembership,
) -> rusqlite::Result<Vec<(String, String, i64)>> {
    let sql = format!(
        "SELECT track_a, track_b, ignored_at_nanos FROM duplicate_ignores
         WHERE track_a IN (SELECT path FROM tracks WHERE {})
            OR track_b IN (SELECT path FROM tracks WHERE {})
         ORDER BY track_a, track_b",
        RootMembership::SQL,
        RootMembership::SQL
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map(membership.params(), |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    rows.collect()
}

fn allocate_relocation_marker(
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

fn relocate_legacy_library_path(
    conn: &Connection,
    record_root_text: &str,
    old_root_key: &str,
    old_policy: PathIdentityPolicy,
    new_root_text: &str,
    active: bool,
) -> rusqlite::Result<()> {
    let stored_paths: Vec<String> = {
        let mut stmt = conn.prepare_cached("SELECT path FROM library_paths ORDER BY path")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut matched = false;
    for stored in &stored_paths {
        if stored.as_str() != record_root_text && path_key_for(stored, old_policy) != old_root_key {
            continue;
        }
        matched = true;
        if stored.as_str() == new_root_text {
            continue;
        }
        if stored_paths
            .iter()
            .any(|path| path.as_str() == new_root_text)
        {
            return Err(store_refusal(format!(
                "legacy library path `{new_root_text}` already exists; cannot relocate `{stored}`"
            )));
        }
        conn.execute(
            "UPDATE library_paths SET path = ?1 WHERE path = ?2",
            params![new_root_text, stored.as_str()],
        )?;
    }
    if !matched
        && active
        && !stored_paths
            .iter()
            .any(|path| path.as_str() == new_root_text)
    {
        conn.execute(
            "INSERT INTO library_paths(path) VALUES (?1)",
            [new_root_text],
        )?;
    }
    Ok(())
}

fn relocate_watch_state(
    conn: &Connection,
    record_root_text: &str,
    old_root_key: &str,
    old_policy: PathIdentityPolicy,
    new_root_text: &str,
) -> rusqlite::Result<()> {
    let stored_paths: Vec<String> = {
        let mut stmt = conn.prepare_cached("SELECT path FROM watch_states ORDER BY path")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let to_move: Vec<&String> = stored_paths
        .iter()
        .filter(|stored| {
            stored.as_str() != new_root_text
                && (stored.as_str() == record_root_text
                    || path_key_for(stored, old_policy) == old_root_key)
        })
        .collect();
    if to_move.is_empty() {
        return Ok(());
    }
    if to_move.len() > 1 {
        return Err(store_refusal(format!(
            "multiple watch states match Library Path root `{record_root_text}`; cannot relocate them to `{new_root_text}`"
        )));
    }
    if stored_paths
        .iter()
        .any(|stored| stored.as_str() == new_root_text)
    {
        return Err(store_refusal(format!(
            "watch state for `{new_root_text}` already exists; cannot relocate watch state for `{}`",
            to_move[0]
        )));
    }
    conn.execute(
        "UPDATE watch_states SET path = ?1 WHERE path = ?2",
        params![new_root_text, to_move[0].as_str()],
    )?;
    Ok(())
}

/// Compute the relocation preview for `request` on an open connection.
///
/// Read-only: every statement is a `SELECT`. The caller owns any transaction
/// context; ticket 07 calls this inside its one `BEGIN IMMEDIATE`
/// transaction, while [`RelocationPreviewStore::preview_relocation`]
/// calls it directly and then fills `missing_files` from the filesystem.
///
/// # Errors
/// Returns [`StoreError::InvalidOperation`] when the record id is unknown,
/// the request's `old_root`/`old_policy` does not match the stored record,
/// or a selected stored Track cannot be mapped under the old root.
#[allow(
    clippy::too_many_lines,
    reason = "one linear read-only pass over the relocation set and its collisions"
)]
pub(crate) fn preview_relocation_in_tx(
    conn: &Connection,
    request: &RelocationRequest,
) -> Result<RelocationPreview, StoreError> {
    let records = load_library_path_records(conn)
        .map_err(|e| op_error("failed to load Library Path records for relocation", e))?;
    let record = records
        .iter()
        .find(|record| record.id == request.library_path_id)
        .ok_or_else(|| {
            StoreError::InvalidOperation(format!(
                "Library Path `{}` was not found",
                request.library_path_id
            ))
        })?;

    let old_policy = record.path_policy;
    let new_policy = request.new_policy;
    let old_root_text = request.old_root.to_string_lossy().into_owned();
    let new_root_text = request.new_root.to_string_lossy().into_owned();
    let record_root_text = record.last_mount_path.to_string_lossy().into_owned();
    let same_root_noop = old_root_text == new_root_text && old_policy == new_policy;

    if request.old_policy != old_policy {
        return Err(StoreError::InvalidOperation(format!(
            "relocation request old policy does not match Library Path `{}` stored policy",
            record.id
        )));
    }
    if path_key_for(&old_root_text, old_policy) != path_key_for(&record_root_text, old_policy) {
        return Err(StoreError::InvalidOperation(format!(
            "relocation request old root `{old_root_text}` does not match Library Path `{}` registered root `{record_root_text}`",
            record.id
        )));
    }

    let membership = RootMembership::for_policy(&old_root_text, old_policy);

    // Affected Tracks: every row whose derived key lies within the old root
    // under the record's policy. Indexed through `idx_tracks_path_key`; no
    // raw path matching participates in selection. A same-root confirmation
    // under the same policy (a label/marker identity confirmation) rewrites
    // no rows at all: the plan carries an empty rewrite map and zero counts.
    let stored_paths: Vec<String> = if same_root_noop {
        Vec::new()
    } else {
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT path FROM tracks WHERE {} ORDER BY path",
                RootMembership::SQL
            ))
            .map_err(|e| op_error("failed to select Tracks for relocation", e))?;
        let rows = stmt
            .query_map(membership.params(), |row| row.get::<_, String>(0))
            .map_err(|e| op_error("failed to select Tracks for relocation", e))?;
        rows.collect::<rusqlite::Result<_>>()
            .map_err(|e| op_error("failed to select Tracks for relocation", e))?
    };

    let mut pairs: Vec<(String, String)> = Vec::with_capacity(stored_paths.len());
    for stored in stored_paths {
        let destination = relocate_raw_path(&stored, &old_root_text, &new_root_text, old_policy)
            .ok_or_else(|| {
                StoreError::InvalidOperation(format!(
                    "stored Track path `{stored}` cannot be mapped under Library Path `{}` root `{old_root_text}`",
                    record.id
                ))
            })?;
        pairs.push((stored, destination));
    }
    let rewrites: Vec<PathRewrite> = pairs
        .iter()
        .map(|(from, to)| PathRewrite {
            from: PathBuf::from(from),
            to: PathBuf::from(to),
        })
        .collect();
    let track_count = rewrites.len();
    // Source raw path -> destination raw path. Used both as the relocation
    // set membership test and to map duplicate-edge endpoints.
    let rewrite_map: HashMap<&str, &str> = pairs
        .iter()
        .map(|(from, to)| (from.as_str(), to.as_str()))
        .collect();

    let (playlist_entry_count, fingerprint_count, fidelity_count, affected_edges) =
        if same_root_noop {
            (0, 0, 0, Vec::new())
        } else {
            (
                count_playlist_entries(conn, &membership)?,
                count_rows_in_root(conn, "track_fingerprints", &membership)?,
                count_rows_in_root(conn, "track_fidelity", &membership)?,
                select_affected_edges(conn, &membership)?,
            )
        };
    let duplicate_edge_count = affected_edges.len();

    let mut collisions = Vec::new();
    let push_duplicate_destination = |collisions: &mut Vec<RelocationCollision>,
                                      source_a: &str,
                                      source_b: &str,
                                      destination: &str| {
        collisions.push(RelocationCollision::DuplicateDestination {
            source_a: PathBuf::from(source_a),
            source_b: PathBuf::from(source_b),
            destination: PathBuf::from(destination),
        });
    };
    let push_policy_reinterpretation =
        |collisions: &mut Vec<RelocationCollision>, path_a: &str, path_b: &str| {
            let (first, second) = if path_a <= path_b {
                (path_a, path_b)
            } else {
                (path_b, path_a)
            };
            collisions.push(RelocationCollision::PolicyReinterpretation {
                path_a: PathBuf::from(first),
                path_b: PathBuf::from(second),
            });
        };

    // 1. Root overlaps with every other active Library Path record.
    for other in &records {
        if other.forgotten || other.id == record.id {
            continue;
        }
        let other_text = other.last_mount_path.to_string_lossy().into_owned();
        if let Some(detail) = root_overlap_detail(
            &other_text,
            &other.label,
            &new_root_text,
            new_policy,
            other.path_policy,
        ) {
            collisions.push(RelocationCollision::RootOverlap {
                other_root: other.last_mount_path.clone(),
                detail,
            });
        }
    }

    // 2. Existing Tracks outside the relocation set occupying a destination.
    //    Matched through the raw path primary key and the indexed derived
    //    destination key under the candidate policy. Only the fact that a
    //    destination is occupied is reported for a given rewrite pair.
    let source_set: HashSet<&str> = rewrite_map.keys().copied().collect();
    {
        let mut select_exact = conn
            .prepare_cached("SELECT path FROM tracks WHERE path = ?1")
            .map_err(|e| op_error("failed to check relocation destinations", e))?;
        let mut select_key = conn
            .prepare_cached("SELECT path FROM tracks WHERE path_key = ?1 ORDER BY path")
            .map_err(|e| op_error("failed to check relocation destinations", e))?;
        for (source, destination) in &pairs {
            let destination_key = path_key_for(destination, new_policy);
            let mut occupied = false;
            let exact: Option<String> = select_exact
                .query_row([destination.as_str()], |row| row.get(0))
                .optional()
                .map_err(|e| op_error("failed to check relocation destinations", e))?;
            if exact.is_some_and(|path| !source_set.contains(path.as_str())) {
                occupied = true;
            }
            if !occupied {
                let rows = select_key
                    .query_map([destination_key.as_str()], |row| row.get::<_, String>(0))
                    .map_err(|e| op_error("failed to check relocation destinations", e))?;
                for row in rows {
                    let path =
                        row.map_err(|e| op_error("failed to check relocation destinations", e))?;
                    if !source_set.contains(path.as_str()) {
                        occupied = true;
                        break;
                    }
                }
            }
            if occupied {
                collisions.push(RelocationCollision::DestinationExists {
                    source: PathBuf::from(source),
                    destination: PathBuf::from(destination),
                });
            }
        }
    }

    // 3. Destination duplicates among the moving set, and policy
    //    reinterpretation: distinct raw destinations whose candidate keys
    //    collide.
    let mut seen_duplicate_destinations: HashSet<(PathBuf, PathBuf, PathBuf)> = HashSet::new();
    let mut seen_policy_pairs: HashSet<(PathBuf, PathBuf)> = HashSet::new();
    let mut first_source_for_dest: HashMap<&str, &str> = HashMap::new();
    let mut first_dest_for_key: HashMap<String, &str> = HashMap::new();
    for (source, destination) in &pairs {
        if let Some(first_source) = first_source_for_dest.get(destination.as_str()) {
            let key = (
                PathBuf::from(*first_source),
                PathBuf::from(source),
                PathBuf::from(destination),
            );
            if seen_duplicate_destinations.insert(key) {
                push_duplicate_destination(&mut collisions, first_source, source, destination);
            }
        } else {
            first_source_for_dest.insert(destination.as_str(), source.as_str());
        }
        let destination_key = path_key_for(destination, new_policy);
        if let Some(first_destination) = first_dest_for_key.get(&destination_key) {
            if *first_destination != destination.as_str() {
                let (first, second) = if *first_destination <= destination.as_str() {
                    (*first_destination, destination.as_str())
                } else {
                    (destination.as_str(), *first_destination)
                };
                let key = (PathBuf::from(first), PathBuf::from(second));
                if seen_policy_pairs.insert(key) {
                    push_policy_reinterpretation(&mut collisions, first, second);
                }
            }
        } else {
            first_dest_for_key.insert(destination_key, destination.as_str());
        }
    }

    // 4. Duplicate-edge collapse: recalculate each affected edge's endpoints
    //    and canonical order, and report any edge whose endpoints meet on one
    //    destination or whose canonical pair an earlier edge already claimed.
    let mut seen_canonical_pairs: HashMap<(String, String), (String, String, String, String)> =
        HashMap::new();
    for (track_a, track_b) in &affected_edges {
        let new_a = rewrite_map
            .get(track_a.as_str())
            .copied()
            .unwrap_or(track_a.as_str());
        let new_b = rewrite_map
            .get(track_b.as_str())
            .copied()
            .unwrap_or(track_b.as_str());
        if new_a == new_b {
            let key = (
                PathBuf::from(track_a),
                PathBuf::from(track_b),
                PathBuf::from(new_a),
            );
            if seen_duplicate_destinations.insert(key) {
                push_duplicate_destination(&mut collisions, track_a, track_b, new_a);
            }
            continue;
        }
        let endpoints_collide_by_key =
            path_key_for(new_a, new_policy) == path_key_for(new_b, new_policy);
        if endpoints_collide_by_key {
            let (first, second) = if new_a <= new_b {
                (new_a, new_b)
            } else {
                (new_b, new_a)
            };
            let key = (PathBuf::from(first), PathBuf::from(second));
            if seen_policy_pairs.insert(key) {
                push_policy_reinterpretation(&mut collisions, first, second);
            }
        }
        let canonical = if new_a <= new_b {
            (new_a.to_string(), new_b.to_string())
        } else {
            (new_b.to_string(), new_a.to_string())
        };
        if let Some((previous_a, previous_b, previous_new_a, previous_new_b)) =
            seen_canonical_pairs.get(&canonical)
        {
            let shared = if new_a == previous_new_a.as_str() || new_a == previous_new_b.as_str() {
                new_a
            } else {
                new_b
            };
            let current_source = if new_a == shared {
                track_a.as_str()
            } else {
                track_b.as_str()
            };
            let previous_source = if previous_new_a == shared {
                previous_a.as_str()
            } else {
                previous_b.as_str()
            };
            // A collapse between two moved endpoints is a duplicate
            // destination on the shared path. When only one endpoint moved,
            // the collision is that destination existing outside the set,
            // which step 2 already reports.
            if current_source != previous_source
                && source_set.contains(current_source)
                && source_set.contains(previous_source)
            {
                let key = (
                    PathBuf::from(current_source),
                    PathBuf::from(previous_source),
                    PathBuf::from(shared),
                );
                if seen_duplicate_destinations.insert(key) {
                    push_duplicate_destination(
                        &mut collisions,
                        current_source,
                        previous_source,
                        shared,
                    );
                }
            }
        } else {
            seen_canonical_pairs.insert(
                canonical,
                (
                    track_a.clone(),
                    track_b.clone(),
                    new_a.to_string(),
                    new_b.to_string(),
                ),
            );
        }
    }

    Ok(RelocationPreview {
        library_path_id: record.id.clone(),
        old_root: request.old_root.clone(),
        new_root: request.new_root.clone(),
        volume_identity: request
            .expected_identity
            .clone()
            .or_else(|| record.identity_value.clone()),
        policy: new_policy,
        rewrites,
        track_count,
        playlist_entry_count,
        fingerprint_count,
        fidelity_count,
        duplicate_edge_count,
        missing_files: 0,
        collisions,
    })
}

/// Describe how another active Library Path root overlaps the candidate
/// root, or `None` when the two roots are disjoint under both the candidate
/// policy and the other record's stored policy.
fn root_overlap_detail(
    other_root: &str,
    other_label: &str,
    candidate_root: &str,
    new_policy: PathIdentityPolicy,
    other_policy: PathIdentityPolicy,
) -> Option<String> {
    let mut policies = vec![new_policy];
    if other_policy != new_policy {
        policies.push(other_policy);
    }
    for policy in policies {
        let other_key = path_key_for(other_root, policy);
        let candidate_key = path_key_for(candidate_root, policy);
        let relation = if other_key == candidate_key {
            "has the same comparison key as"
        } else if key_is_within(&other_key, &candidate_key) {
            "lies inside"
        } else if key_is_within(&candidate_key, &other_key) {
            "contains"
        } else {
            continue;
        };
        return Some(format!(
            "candidate root `{candidate_root}` {relation} Library Path `{other_label}` root `{other_root}`"
        ));
    }
    None
}

fn count_rows_in_root(
    conn: &Connection,
    table: &str,
    membership: &RootMembership,
) -> Result<usize, StoreError> {
    let sql = format!(
        "SELECT COUNT(*) FROM {table} WHERE path IN (
            SELECT path FROM tracks WHERE {}
         )",
        RootMembership::SQL
    );
    let count: i64 = conn
        .query_row(&sql, membership.params(), |row| row.get(0))
        .map_err(|e| op_error("failed to count relocation rows", e))?;
    Ok(usize::try_from(count).unwrap_or(usize::MAX))
}

fn count_playlist_entries(
    conn: &Connection,
    membership: &RootMembership,
) -> Result<usize, StoreError> {
    let sql = format!(
        "SELECT COUNT(*) FROM playlist_entries WHERE track_id IN (
            SELECT path FROM tracks WHERE {}
         )",
        RootMembership::SQL
    );
    let count: i64 = conn
        .query_row(&sql, membership.params(), |row| row.get(0))
        .map_err(|e| op_error("failed to count relocation playlist entries", e))?;
    Ok(usize::try_from(count).unwrap_or(usize::MAX))
}

fn select_affected_edges(
    conn: &Connection,
    membership: &RootMembership,
) -> Result<Vec<(String, String)>, StoreError> {
    let sql = format!(
        "SELECT track_a, track_b FROM duplicate_edges
         WHERE track_a IN (SELECT path FROM tracks WHERE {})
            OR track_b IN (SELECT path FROM tracks WHERE {})
         ORDER BY track_a, track_b",
        RootMembership::SQL,
        RootMembership::SQL
    );
    let mut stmt = conn
        .prepare_cached(&sql)
        .map_err(|e| op_error("failed to select relocation duplicate edges", e))?;
    let rows = stmt
        .query_map(membership.params(), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|e| op_error("failed to select relocation duplicate edges", e))?;
    rows.collect::<rusqlite::Result<_>>()
        .map_err(|e| op_error("failed to select relocation duplicate edges", e))
}
