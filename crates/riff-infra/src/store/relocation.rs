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
//! set, each edge counted once). `missing_files` is a filesystem probe over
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

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use riff_library::domain::path_identity::{key_is_within, relocate_raw_path};
use riff_persistence::errors::StoreError;
use riff_persistence::path_identity::PathIdentityPolicy;
use riff_persistence::store::{
    PathRewrite, RelocationCollision, RelocationPreview, RelocationPreviewStore, RelocationRequest,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::sqlite::{
    PATH_KEY_MEMBERSHIP_SQL, SqliteStore, load_library_path_records, membership_params_for_policy,
    op_error, path_key_for,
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

    let params = membership_params_for_policy(&old_root_text, old_policy);

    // Affected Tracks: every row whose derived key lies within the old root
    // under the record's policy. Indexed through `idx_tracks_path_key`; no
    // raw path matching participates in selection.
    let stored_paths: Vec<String> = {
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT path FROM tracks WHERE {PATH_KEY_MEMBERSHIP_SQL} ORDER BY path"
            ))
            .map_err(|e| op_error("failed to select Tracks for relocation", e))?;
        let rows = stmt
            .query_map(params![params[0], params[1], params[2]], |row| {
                row.get::<_, String>(0)
            })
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

    let playlist_entry_count = count_playlist_entries(conn, &params)?;
    let fingerprint_count = count_rows_in_root(conn, "track_fingerprints", &params)?;
    let fidelity_count = count_rows_in_root(conn, "track_fidelity", &params)?;
    let affected_edges = select_affected_edges(conn, &params)?;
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
    params: &[String; 3],
) -> Result<usize, StoreError> {
    let sql = format!(
        "SELECT COUNT(*) FROM {table} WHERE path IN (
            SELECT path FROM tracks WHERE {PATH_KEY_MEMBERSHIP_SQL}
         )"
    );
    let count: i64 = conn
        .query_row(&sql, params![params[0], params[1], params[2]], |row| {
            row.get(0)
        })
        .map_err(|e| op_error("failed to count relocation rows", e))?;
    Ok(usize::try_from(count).unwrap_or(usize::MAX))
}

fn count_playlist_entries(conn: &Connection, params: &[String; 3]) -> Result<usize, StoreError> {
    let sql = format!(
        "SELECT COUNT(*) FROM playlist_entries WHERE track_id IN (
            SELECT path FROM tracks WHERE {PATH_KEY_MEMBERSHIP_SQL}
         )"
    );
    let count: i64 = conn
        .query_row(&sql, params![params[0], params[1], params[2]], |row| {
            row.get(0)
        })
        .map_err(|e| op_error("failed to count relocation playlist entries", e))?;
    Ok(usize::try_from(count).unwrap_or(usize::MAX))
}

fn select_affected_edges(
    conn: &Connection,
    params: &[String; 3],
) -> Result<Vec<(String, String)>, StoreError> {
    let sql = format!(
        "SELECT track_a, track_b FROM duplicate_edges
         WHERE track_a IN (SELECT path FROM tracks WHERE {PATH_KEY_MEMBERSHIP_SQL})
            OR track_b IN (SELECT path FROM tracks WHERE {PATH_KEY_MEMBERSHIP_SQL})
         ORDER BY track_a, track_b"
    );
    let mut stmt = conn
        .prepare_cached(&sql)
        .map_err(|e| op_error("failed to select relocation duplicate edges", e))?;
    let rows = stmt
        .query_map(params![params[0], params[1], params[2]], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|e| op_error("failed to select relocation duplicate edges", e))?;
    rows.collect::<rusqlite::Result<_>>()
        .map_err(|e| op_error("failed to select relocation duplicate edges", e))
}
