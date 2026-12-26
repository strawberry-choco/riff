// riff-infra — Library Path relocation preview tests (real SQLite).
//
// Ticket 06: the relocation preview selects Tracks through the indexed policy
// key, reports exact affected counts, reports every collision that blocks
// confirmation, and writes nothing to the Application Store.

use super::*;
use riff_persistence::path_identity::PathIdentityPolicy;
use riff_persistence::store::{
    LibraryPathKind, LibraryPathRecord, PathRewrite, RelocationCollision, RelocationPreviewStore,
    RelocationRequest, VolumeIdentitySource,
};

const CASE_INSENSITIVE: PathIdentityPolicy = PathIdentityPolicy {
    case_insensitive: true,
    unicode_normalizing: false,
};
const NORMALIZING: PathIdentityPolicy = PathIdentityPolicy {
    case_insensitive: false,
    unicode_normalizing: true,
};

fn fresh_store() -> (tempfile::TempDir, SqliteStore) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("riff.sqlite3");
    let (changes_tx, _changes_rx) =
        crossbeam_channel::unbounded::<riff_persistence::store::StoreChanged>();
    let store = SqliteStore::open_and_migrate(&db_path, changes_tx).unwrap();
    (dir, store)
}

fn record(id: &str, label: &str, root: &str, policy: PathIdentityPolicy) -> LibraryPathRecord {
    LibraryPathRecord {
        id: id.to_string(),
        label: label.to_string(),
        last_mount_path: PathBuf::from(root),
        path_in_volume: String::new(),
        kind: LibraryPathKind::Removable,
        identity_source: VolumeIdentitySource::StableVolumeId,
        identity_value: Some("vol-identity".to_string()),
        path_policy: policy,
        last_seen: None,
        forgotten: false,
        marker_opt_in: false,
        label_confirmed: false,
    }
}

fn request(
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

fn track(path: &str) -> Track {
    let title = path.rsplit(['/', '\\']).next().unwrap_or(path).to_string();
    Track::fresh_scan(
        TrackId(path.to_string()),
        PathBuf::from(path),
        TrackMetadata {
            title: Some(title),
            artist: Some("Fixture Artist".to_string()),
            album: Some("Fixture Album".to_string()),
            ..TrackMetadata::default()
        },
        None,
        None,
        None,
        None,
    )
}

fn seed_tracks(store: &mut SqliteStore, paths: &[&str]) {
    let mut tracks: Vec<Track> = paths.iter().map(|path| track(path)).collect();
    tracks.sort_by(|left, right| left.file_path.cmp(&right.file_path));
    store.apply_scan_batch(&tracks).expect("track seed");
}

fn seed_fingerprint(store: &SqliteStore, path: &str) {
    store
        .with_connection(|conn| {
            conn.execute(
                "INSERT INTO track_fingerprints(
                    path, algorithm_version, source_len, status, fingerprint, matched, computed_at_nanos
                 ) VALUES (?1, 1, 2048, 'ready', X'0102', 1, 123)",
                [path],
            )?;
            Ok(())
        })
        .expect("fingerprint seed");
}

fn seed_edge(store: &SqliteStore, a: &str, b: &str) {
    let (a, b) = if a <= b { (a, b) } else { (b, a) };
    store
        .with_connection(|conn| {
            conn.execute(
                "INSERT INTO duplicate_edges(track_a, track_b, confidence, overlap_ratio)
                 VALUES (?1, ?2, 0.9, 0.8)",
                rusqlite::params![a, b],
            )?;
            Ok(())
        })
        .expect("duplicate edge seed");
}

fn seed_fidelity(store: &SqliteStore, path: &str) {
    store
        .with_connection(|conn| {
            conn.execute(
                "INSERT INTO track_fidelity(
                    path, analysis_version, source_len, source_mtime_nanos, status, computed_at_nanos
                 ) VALUES (?1, 1, 1, 1, 'silent', 1)",
                [path],
            )?;
            Ok(())
        })
        .expect("fidelity seed");
}

fn dump_table(conn: &rusqlite::Connection, sql: &str) -> rusqlite::Result<Vec<String>> {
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

/// Every path-keyed row the relocation could touch, rendered as text so a
/// preview can be proved to have written nothing.
fn store_snapshot(store: &SqliteStore) -> Vec<Vec<String>> {
    store
        .with_connection(|conn| {
            Ok(vec![
                dump_table(
                    conn,
                    "SELECT path, path_key, title, play_count, favorite, search_text
                     FROM tracks ORDER BY path",
                )?,
                dump_table(
                    conn,
                    "SELECT playlist_id, position, track_id FROM playlist_entries
                     ORDER BY playlist_id, position",
                )?,
                dump_table(
                    conn,
                    "SELECT path, status, matched, computed_at_nanos
                     FROM track_fingerprints ORDER BY path",
                )?,
                dump_table(
                    conn,
                    "SELECT path, status, computed_at_nanos FROM track_fidelity ORDER BY path",
                )?,
                dump_table(
                    conn,
                    "SELECT track_a, track_b, confidence FROM duplicate_edges
                     ORDER BY track_a, track_b",
                )?,
                dump_table(
                    conn,
                    "SELECT id, label, last_mount_path, policy_bits, forgotten, position
                     FROM library_path_records ORDER BY id",
                )?,
                dump_table(conn, "SELECT path FROM library_paths ORDER BY path")?,
            ])
        })
        .expect("reading the store snapshot")
}

#[test]
fn preview_reports_exact_counts_and_maps_case_different_root_spelling() {
    let (_dir, mut store) = fresh_store();
    let old_root = "M:\\music";
    let new_root = "N:\\music";
    let mut path_record = record("lp-drive", "Vacation Drive", old_root, CASE_INSENSITIVE);
    path_record.identity_value = Some("vol-123".to_string());
    store
        .save_library_path_records(std::slice::from_ref(&path_record))
        .expect("record save");

    let inside_a = "M:\\music\\Artist\\Track.flac";
    let inside_b = "m:\\MUSIC\\Artist\\Other.flac";
    let sibling = "M:\\music2\\Sibling.flac";
    let outside = "N:\\music\\Existing.flac";
    let flip_outside = "M:\\outside\\Flip.flac";
    seed_tracks(
        &mut store,
        &[inside_a, inside_b, sibling, outside, flip_outside],
    );

    let playlist_one = store.create_playlist("Mix One", &[]).expect("playlist one");
    assert!(
        store
            .add_playlist_entry(&playlist_one, &TrackId(inside_a.to_string()))
            .expect("entry a")
    );
    assert!(
        store
            .add_playlist_entry(&playlist_one, &TrackId(inside_b.to_string()))
            .expect("entry b")
    );
    let playlist_two = store.create_playlist("Mix Two", &[]).expect("playlist two");
    assert!(
        store
            .add_playlist_entry(&playlist_two, &TrackId(inside_a.to_string()))
            .expect("entry a again")
    );
    assert!(
        store
            .add_playlist_entry(&playlist_two, &TrackId(sibling.to_string()))
            .expect("sibling entry")
    );

    for path in [inside_a, inside_b, sibling, flip_outside] {
        seed_fingerprint(&store, path);
    }
    seed_edge(&store, inside_a, inside_b);
    seed_edge(&store, flip_outside, inside_b);
    // Both endpoints outside the relocation set: not counted.
    seed_edge(&store, sibling, flip_outside);
    seed_fidelity(&store, inside_a);
    seed_fidelity(&store, sibling);

    let request = request(
        "lp-drive",
        old_root,
        new_root,
        CASE_INSENSITIVE,
        CASE_INSENSITIVE,
        Some("vol-123"),
    );
    let before = store_snapshot(&store);
    let preview = store.preview_relocation(&request).expect("preview");
    let after = store_snapshot(&store);

    assert_eq!(before, after, "preview must write nothing to the store");
    assert_eq!(preview.library_path_id, "lp-drive");
    assert_eq!(preview.old_root, PathBuf::from(old_root));
    assert_eq!(preview.new_root, PathBuf::from(new_root));
    assert_eq!(preview.volume_identity.as_deref(), Some("vol-123"));
    assert_eq!(preview.policy, CASE_INSENSITIVE);
    assert_eq!(preview.track_count, 2);
    assert_eq!(
        preview.rewrites,
        vec![
            PathRewrite {
                from: PathBuf::from(inside_a),
                to: PathBuf::from("N:\\music\\Artist\\Track.flac"),
            },
            PathRewrite {
                from: PathBuf::from(inside_b),
                to: PathBuf::from("N:\\music\\Artist\\Other.flac"),
            },
        ],
        "case-different root spelling is included and only the root prefix is replaced"
    );
    assert_eq!(preview.playlist_entry_count, 3);
    assert_eq!(preview.fingerprint_count, 2);
    assert_eq!(preview.fidelity_count, 1);
    assert_eq!(preview.duplicate_edge_count, 2);
    assert_eq!(preview.missing_files, 2);
    assert!(
        preview.collisions.is_empty(),
        "no collisions expected, got {:?}",
        preview.collisions
    );
    assert!(preview.is_confirmable());
}

#[test]
fn preview_includes_unicode_normalization_different_spelling() {
    let (_dir, mut store) = fresh_store();
    let old_root = "/Volumes/Caf\u{00E9}/music"; // NFC
    let new_root = "/Volumes/Ne\u{0301}w/music"; // NFD, preserved raw
    let path_record = record("lp-unicode", "Unicode Drive", old_root, NORMALIZING);
    store
        .save_library_path_records(std::slice::from_ref(&path_record))
        .expect("record save");

    let stored = "/Volumes/Cafe\u{0301}/music/Artist/Caf\u{00E9}.flac"; // NFD root
    let sibling = "/Volumes/Cafe\u{0301}/music2/Other.flac";
    seed_tracks(&mut store, &[stored, sibling]);

    let preview = store
        .preview_relocation(&request(
            "lp-unicode",
            old_root,
            new_root,
            NORMALIZING,
            NORMALIZING,
            None,
        ))
        .expect("preview");

    assert_eq!(preview.track_count, 1);
    assert_eq!(
        preview.rewrites,
        vec![PathRewrite {
            from: PathBuf::from(stored),
            to: PathBuf::from("/Volumes/Ne\u{0301}w/music/Artist/Caf\u{00E9}.flac"),
        }],
        "canonical-equivalent spelling is included; raw remainder spelling survives"
    );
    assert_eq!(
        preview.volume_identity.as_deref(),
        Some("vol-identity"),
        "volume identity falls back to the record's last-known identity"
    );
    assert!(preview.collisions.is_empty());
    assert!(preview.is_confirmable());
}

#[test]
fn preview_excludes_sibling_path_sharing_a_byte_prefix() {
    let (_dir, mut store) = fresh_store();
    let old_root = "/Volumes/Old/music";
    let path_record = record(
        "lp-sibling",
        "Sibling Drive",
        old_root,
        PathIdentityPolicy::DEFAULT,
    );
    store
        .save_library_path_records(std::slice::from_ref(&path_record))
        .expect("record save");
    let inside = "/Volumes/Old/music/Track.flac";
    let sibling = "/Volumes/Old/music2/Track.flac";
    seed_tracks(&mut store, &[inside, sibling]);

    let preview = store
        .preview_relocation(&request(
            "lp-sibling",
            old_root,
            "/Volumes/New/music",
            PathIdentityPolicy::DEFAULT,
            PathIdentityPolicy::DEFAULT,
            None,
        ))
        .expect("preview");

    assert_eq!(preview.track_count, 1);
    assert_eq!(
        preview.rewrites,
        vec![PathRewrite {
            from: PathBuf::from(inside),
            to: PathBuf::from("/Volumes/New/music/Track.flac"),
        }],
        "the sibling sharing the byte prefix must stay outside the relocation set"
    );
}

#[test]
fn preview_reports_destination_collision_outside_the_relocation_set() {
    let (_dir, mut store) = fresh_store();
    let old_root = "/Volumes/Old/music";
    let new_root = "/Volumes/New/music";
    let path_record = record("lp-collide", "Drive", old_root, PathIdentityPolicy::DEFAULT);
    store
        .save_library_path_records(std::slice::from_ref(&path_record))
        .expect("record save");
    let moving = "/Volumes/Old/music/Artist/Track.flac";
    let existing = "/Volumes/New/music/Artist/Track.flac";
    seed_tracks(&mut store, &[moving, existing]);

    let preview = store
        .preview_relocation(&request(
            "lp-collide",
            old_root,
            new_root,
            PathIdentityPolicy::DEFAULT,
            PathIdentityPolicy::DEFAULT,
            None,
        ))
        .expect("preview");

    assert_eq!(preview.track_count, 1);
    assert_eq!(preview.rewrites.len(), 1);
    assert_eq!(
        preview.collisions,
        vec![RelocationCollision::DestinationExists {
            source: PathBuf::from(moving),
            destination: PathBuf::from(existing),
        }],
        "collision names both the source and destination spellings"
    );
    assert!(!preview.is_confirmable());
}

#[test]
fn preview_reports_duplicate_destination_and_collapsed_duplicate_edge() {
    let (_dir, mut store) = fresh_store();
    let old_root = "/Volumes/Old/music";
    let new_root = "/Volumes/New/music";
    let path_record = record("lp-dup", "Drive", old_root, CASE_INSENSITIVE);
    store
        .save_library_path_records(std::slice::from_ref(&path_record))
        .expect("record save");
    let first = "/Volumes/Old/music/Artist/Track.flac";
    let second = "/volumes/OLD/MUSIC/Artist/Track.flac";
    seed_tracks(&mut store, &[first, second]);
    seed_fingerprint(&store, first);
    seed_fingerprint(&store, second);
    seed_edge(&store, first, second);

    let preview = store
        .preview_relocation(&request(
            "lp-dup",
            old_root,
            new_root,
            CASE_INSENSITIVE,
            CASE_INSENSITIVE,
            None,
        ))
        .expect("preview");

    let destination = "/Volumes/New/music/Artist/Track.flac";
    assert_eq!(preview.track_count, 2);
    assert_eq!(preview.duplicate_edge_count, 1);
    assert_eq!(
        preview.rewrites,
        vec![
            PathRewrite {
                from: PathBuf::from(first),
                to: PathBuf::from(destination),
            },
            PathRewrite {
                from: PathBuf::from(second),
                to: PathBuf::from(destination),
            },
        ]
    );
    assert_eq!(
        preview.collisions,
        vec![RelocationCollision::DuplicateDestination {
            source_a: PathBuf::from(first),
            source_b: PathBuf::from(second),
            destination: PathBuf::from(destination),
        }],
        "both sources mapping to one destination and the edge collapse report one collision"
    );
    assert!(!preview.is_confirmable());
}

#[test]
fn preview_reports_policy_reinterpretation_and_collapsed_edge_pair() {
    let (_dir, mut store) = fresh_store();
    let root = "/Volumes/music";
    let path_record = record("lp-policy", "Drive", root, PathIdentityPolicy::DEFAULT);
    store
        .save_library_path_records(std::slice::from_ref(&path_record))
        .expect("record save");
    let upper = "/Volumes/music/Artist/A.flac";
    let lower = "/Volumes/music/Artist/a.flac";
    seed_tracks(&mut store, &[upper, lower]);
    seed_fingerprint(&store, upper);
    seed_fingerprint(&store, lower);
    seed_edge(&store, upper, lower);

    // Same root, candidate policy now folds case: the two destination
    // spellings stay distinct raw text but share one new-policy key, and the
    // edge between them would collapse.
    let preview = store
        .preview_relocation(&request(
            "lp-policy",
            root,
            root,
            PathIdentityPolicy::DEFAULT,
            CASE_INSENSITIVE,
            None,
        ))
        .expect("preview");

    assert_eq!(preview.track_count, 2);
    assert_eq!(preview.duplicate_edge_count, 1);
    assert_eq!(
        preview.collisions,
        vec![RelocationCollision::PolicyReinterpretation {
            path_a: PathBuf::from("/Volumes/music/Artist/A.flac"),
            path_b: PathBuf::from("/Volumes/music/Artist/a.flac"),
        }]
    );
    assert!(!preview.is_confirmable());

    // The same tracks under the original case-sensitive policy are distinct
    // files and confirmable.
    let exact = store
        .preview_relocation(&request(
            "lp-policy",
            root,
            root,
            PathIdentityPolicy::DEFAULT,
            PathIdentityPolicy::DEFAULT,
            None,
        ))
        .expect("exact preview");
    assert!(exact.collisions.is_empty(), "{:?}", exact.collisions);
    assert!(exact.is_confirmable());
}

#[test]
fn preview_reports_root_overlap_with_other_library_path_by_case_or_unicode() {
    let (_dir, mut store) = fresh_store();
    let old_root = "/Volumes/Old/music";
    let candidate = "/Volumes/New/music";
    let same_root_other_case = "/Volumes/New/MUSIC";
    let ancestor = "/Volumes/New";
    let unicode_other = "/Volumes/Cafe\u{0301}/music";
    let unicode_candidate = "/Volumes/Caf\u{00E9}/music";

    let relocating = record("lp-a", "Relocating", old_root, CASE_INSENSITIVE);
    let other_case = record("lp-b", "Other Case", same_root_other_case, CASE_INSENSITIVE);
    let parent = record("lp-parent", "Parent", ancestor, CASE_INSENSITIVE);
    let unicode_record = record("lp-u", "Unicode", unicode_other, NORMALIZING);
    store
        .save_library_path_records(&[relocating.clone(), other_case, parent, unicode_record])
        .expect("records save");

    let preview = store
        .preview_relocation(&request(
            "lp-a",
            old_root,
            candidate,
            CASE_INSENSITIVE,
            CASE_INSENSITIVE,
            None,
        ))
        .expect("preview");
    let overlaps: Vec<(&PathBuf, &String)> = preview
        .collisions
        .iter()
        .filter_map(|collision| match collision {
            RelocationCollision::RootOverlap { other_root, detail } => Some((other_root, detail)),
            _ => None,
        })
        .collect();
    assert_eq!(overlaps.len(), 2, "{:?}", preview.collisions);
    assert!(
        preview.collisions.iter().any(|collision| matches!(
            collision,
            RelocationCollision::RootOverlap { other_root, detail }
                if other_root == &PathBuf::from(same_root_other_case)
                    && detail.contains("same comparison key")
        )),
        "case-different other root must overlap: {:?}",
        preview.collisions
    );
    assert!(
        preview.collisions.iter().any(|collision| matches!(
            collision,
            RelocationCollision::RootOverlap { other_root, detail }
                if other_root == &PathBuf::from(ancestor) && detail.contains("lies inside")
        )),
        "ancestor other root must overlap: {:?}",
        preview.collisions
    );
    assert!(!preview.is_confirmable());

    // Unicode-normalization-different roots overlap under the candidate policy.
    let unicode_preview = store
        .preview_relocation(&request(
            "lp-a",
            old_root,
            unicode_candidate,
            CASE_INSENSITIVE,
            NORMALIZING,
            None,
        ))
        .expect("unicode preview");
    assert!(
        unicode_preview.collisions.iter().any(|collision| matches!(
            collision,
            RelocationCollision::RootOverlap { other_root, .. }
                if other_root == &PathBuf::from(unicode_other)
        )),
        "Unicode-equivalent other root must overlap: {:?}",
        unicode_preview.collisions
    );

    // A candidate root that is an ancestor of another active root overlaps too.
    let containing = store
        .preview_relocation(&request(
            "lp-parent",
            ancestor,
            "/Volumes/New",
            CASE_INSENSITIVE,
            CASE_INSENSITIVE,
            None,
        ))
        .expect("containing preview");
    assert!(
        containing.collisions.iter().any(|collision| matches!(
            collision,
            RelocationCollision::RootOverlap { other_root, detail }
                if other_root == &PathBuf::from(same_root_other_case)
                    && detail.contains("contains")
        )),
        "candidate containing another active root must overlap: {:?}",
        containing.collisions
    );
}

#[test]
fn forgotten_library_path_does_not_overlap_a_candidate_root() {
    let (_dir, mut store) = fresh_store();
    let mut forgotten = record(
        "lp-forgotten",
        "Forgotten",
        "/Volumes/New/music",
        CASE_INSENSITIVE,
    );
    forgotten.forgotten = true;
    store
        .save_library_path_records(&[
            record("lp-a", "Relocating", "/Volumes/Old/music", CASE_INSENSITIVE),
            forgotten,
        ])
        .expect("records save");

    let preview = store
        .preview_relocation(&request(
            "lp-a",
            "/Volumes/Old/music",
            "/Volumes/New/music",
            CASE_INSENSITIVE,
            CASE_INSENSITIVE,
            None,
        ))
        .expect("preview");
    assert!(
        preview.collisions.is_empty(),
        "a forgotten record is excluded from matching: {:?}",
        preview.collisions
    );
    assert!(preview.is_confirmable());
}

#[test]
fn preview_reports_missing_destination_files_from_disk() {
    let (dir, mut store) = fresh_store();
    let old_root = dir.path().join("old_music");
    let new_root = dir.path().join("new_music");
    std::fs::create_dir_all(&old_root).unwrap();
    std::fs::create_dir_all(new_root.join("sub")).unwrap();
    let old_root_text = old_root.to_string_lossy().into_owned();
    let new_root_text = new_root.to_string_lossy().into_owned();
    let path_record = record(
        "lp-files",
        "Files Drive",
        &old_root_text,
        PathIdentityPolicy::DEFAULT,
    );
    store
        .save_library_path_records(std::slice::from_ref(&path_record))
        .expect("record save");

    let present_source = old_root.join("present.flac");
    let absent_source = old_root.join("sub").join("absent.flac");
    seed_tracks(
        &mut store,
        &[
            &present_source.to_string_lossy(),
            &absent_source.to_string_lossy(),
        ],
    );
    std::fs::write(new_root.join("present.flac"), b"present").unwrap();

    let preview = store
        .preview_relocation(&request(
            "lp-files",
            &old_root_text,
            &new_root_text,
            PathIdentityPolicy::DEFAULT,
            PathIdentityPolicy::DEFAULT,
            None,
        ))
        .expect("preview");
    assert_eq!(preview.track_count, 2);
    assert_eq!(
        preview.missing_files, 1,
        "only the destination with no file on disk counts as missing"
    );

    std::fs::write(new_root.join("sub").join("absent.flac"), b"now present").unwrap();
    let complete = store
        .preview_relocation(&request(
            "lp-files",
            &old_root_text,
            &new_root_text,
            PathIdentityPolicy::DEFAULT,
            PathIdentityPolicy::DEFAULT,
            None,
        ))
        .expect("preview");
    assert_eq!(complete.missing_files, 0);
    assert!(complete.is_confirmable());
}

#[test]
fn preview_on_an_empty_store_returns_zero_counts() {
    let (_dir, mut store) = fresh_store();
    let mut path_record = record(
        "lp-empty",
        "Empty Drive",
        "/Volumes/Empty/music",
        PathIdentityPolicy::DEFAULT,
    );
    path_record.identity_value = Some("vol-empty".to_string());
    store
        .save_library_path_records(std::slice::from_ref(&path_record))
        .expect("record save");

    let preview = store
        .preview_relocation(&request(
            "lp-empty",
            "/Volumes/Empty/music",
            "/Volumes/Elsewhere/music",
            PathIdentityPolicy::DEFAULT,
            PathIdentityPolicy::DEFAULT,
            None,
        ))
        .expect("preview");

    assert_eq!(preview.library_path_id, "lp-empty");
    assert_eq!(preview.volume_identity.as_deref(), Some("vol-empty"));
    assert!(preview.rewrites.is_empty());
    assert_eq!(preview.track_count, 0);
    assert_eq!(preview.playlist_entry_count, 0);
    assert_eq!(preview.fingerprint_count, 0);
    assert_eq!(preview.fidelity_count, 0);
    assert_eq!(preview.duplicate_edge_count, 0);
    assert_eq!(preview.missing_files, 0);
    assert!(preview.collisions.is_empty());
    assert!(preview.is_confirmable());
}

#[test]
fn preview_rejects_unknown_record_and_stale_root_or_policy() {
    let (_dir, mut store) = fresh_store();
    let path_record = record(
        "lp-stale",
        "Stale Drive",
        "/Volumes/Old/music",
        CASE_INSENSITIVE,
    );
    store
        .save_library_path_records(std::slice::from_ref(&path_record))
        .expect("record save");

    let unknown = store
        .preview_relocation(&request(
            "lp-missing",
            "/Volumes/Old/music",
            "/Volumes/New/music",
            CASE_INSENSITIVE,
            CASE_INSENSITIVE,
            None,
        ))
        .expect_err("unknown Library Path must error");
    assert!(
        unknown.to_string().contains("lp-missing"),
        "error names the missing record: {unknown}"
    );

    let wrong_root = store
        .preview_relocation(&request(
            "lp-stale",
            "/Volumes/Other/music",
            "/Volumes/New/music",
            CASE_INSENSITIVE,
            CASE_INSENSITIVE,
            None,
        ))
        .expect_err("mismatched old root must error");
    assert!(
        wrong_root.to_string().contains("/Volumes/Old/music"),
        "error names the registered root: {wrong_root}"
    );

    let wrong_policy = store
        .preview_relocation(&request(
            "lp-stale",
            "/Volumes/Old/music",
            "/Volumes/New/music",
            PathIdentityPolicy::DEFAULT,
            CASE_INSENSITIVE,
            None,
        ))
        .expect_err("mismatched old policy must error");
    assert!(
        wrong_policy.to_string().contains("policy"),
        "error names the policy mismatch: {wrong_policy}"
    );
}
