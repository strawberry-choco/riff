// riff-infra — Library Path atomic relocation commit tests (real SQLite).
//
// Ticket 07: one immediate durable Store transaction rewrites every
// path-keyed row together, preserves non-path facts and canonical duplicate
// edge ordering, updates the root record only inside the transaction, and
// refuses stale plans, changed candidate identities, collisions, and forced
// failures while leaving every old path intact and moving no generation.

use super::*;
use riff_persistence::fidelity::{FidelityStatus, TrackFidelity};
use riff_persistence::path_identity::PathIdentityPolicy;
use riff_persistence::store::{
    FidelityStore, LibraryPathKind, LibraryPathRecord, RelocationPlan, RelocationPreviewStore,
    RelocationRequest, RelocationResult, VolumeIdentitySource, WatchState,
};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const CASE_INSENSITIVE: PathIdentityPolicy = PathIdentityPolicy {
    case_insensitive: true,
    unicode_normalizing: false,
};
const NORMALIZING: PathIdentityPolicy = PathIdentityPolicy {
    case_insensitive: false,
    unicode_normalizing: true,
};

fn fresh_store() -> (
    tempfile::TempDir,
    SqliteStore,
    crossbeam_channel::Receiver<StoreChanged>,
) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("riff.sqlite3");
    let (changes_tx, changes_rx) = crossbeam_channel::unbounded::<StoreChanged>();
    let store = SqliteStore::open_and_migrate(&db_path, changes_tx).unwrap();
    (dir, store, changes_rx)
}

fn record(
    id: &str,
    label: &str,
    root: &str,
    policy: PathIdentityPolicy,
    identity: Option<&str>,
) -> LibraryPathRecord {
    LibraryPathRecord {
        id: id.to_string(),
        label: label.to_string(),
        last_mount_path: PathBuf::from(root),
        path_in_volume: String::new(),
        kind: LibraryPathKind::Removable,
        identity_source: VolumeIdentitySource::StableVolumeId,
        identity_value: identity.map(str::to_string),
        path_policy: policy,
        last_seen: None,
        forgotten: false,
        marker_opt_in: false,
        label_confirmed: false,
    }
}

fn make_track(path: &str, metadata: TrackMetadata, date_added: Option<SystemTime>) -> Track {
    Track::fresh_scan(
        TrackId(path.to_string()),
        PathBuf::from(path),
        metadata,
        Some(Duration::from_secs(180)),
        Some(44_100),
        Some(2),
        date_added,
    )
}

fn basic_track(path: &str) -> Track {
    let title = path.rsplit(['/', '\\']).next().unwrap_or(path).to_string();
    make_track(
        path,
        TrackMetadata {
            title: Some(title),
            artist: Some("Fixture Artist".to_string()),
            album: Some("Fixture Album".to_string()),
            album_artist: Some("Fixture Artist".to_string()),
            ..TrackMetadata::default()
        },
        None,
    )
}

fn seed_tracks(store: &mut SqliteStore, tracks: &[Track]) {
    let mut sorted = tracks.to_vec();
    sorted.sort_by(|left, right| left.file_path.cmp(&right.file_path));
    store.apply_scan_batch(&sorted).expect("track seed");
}

fn seed_fingerprints(store: &mut SqliteStore, entries: &[(&str, Vec<u8>)]) {
    let writes: Vec<FingerprintWrite> = entries
        .iter()
        .map(|(path, data)| FingerprintWrite {
            path: TrackId((*path).to_string()),
            algorithm_version: CURRENT_ALGORITHM_VERSION,
            duration_nanos: Some(1_000_000_000),
            source_len: 4_096,
            source_mtime_nanos: Some(77),
            status: FingerprintStatus::Ready,
            fingerprint: Some(data.clone()),
            error: None,
        })
        .collect();
    store
        .apply_fingerprint_batch(&writes)
        .expect("fingerprint seed");
}

fn duplicate_edge(a: &str, b: &str, confidence: f64, overlap_ratio: f64) -> DuplicateEdge {
    let (a, b) = if a <= b { (a, b) } else { (b, a) };
    DuplicateEdge {
        track_a: TrackId(a.to_string()),
        track_b: TrackId(b.to_string()),
        confidence,
        overlap_ratio,
    }
}

fn seed_match(store: &mut SqliteStore, edges: &[DuplicateEdge], matched_paths: &[&str]) {
    let paths: Vec<TrackId> = matched_paths
        .iter()
        .map(|path| TrackId((*path).to_string()))
        .collect();
    store.apply_match_batch(edges, &paths).expect("match seed");
}

fn seed_fidelity(store: &SqliteStore, path: &str) {
    let row = TrackFidelity {
        path: TrackId(path.to_string()),
        analysis_version: 1,
        source_len: 4_242,
        source_mtime_nanos: 777,
        status: FidelityStatus::Ready,
        error: None,
        facts: Some(full_fidelity_facts()),
        computed_at_nanos: 999,
        finding_mask: 0,
        deep_outcome: None,
        deep_version: None,
        deep_scanned_at_nanos: None,
    };
    store.upsert_fidelity_batch(&[row]).expect("fidelity seed");
}

fn create_playlist_with(store: &mut SqliteStore, name: &str, tracks: &[&str]) -> PlaylistId {
    let id = store.create_playlist(name, &[]).expect("playlist create");
    for path in tracks {
        assert!(
            store
                .add_playlist_entry(&id, &TrackId((*path).to_string()))
                .expect("playlist entry"),
            "entry for {path}"
        );
    }
    id
}

/// Every path-keyed and root row a relocation may touch, rendered as text so
/// a refused or failed commit can be proved to have written nothing.
fn store_snapshot(store: &SqliteStore) -> Vec<Vec<String>> {
    store
        .with_connection(|conn| {
            Ok(vec![
                dump_table(
                    conn,
                    "SELECT path, path_key, title, artist, album, album_artist,
                            track_number, disc_number, genre, year, composer, comment,
                            replaygain_track_gain, replaygain_track_peak, duration_nanos,
                            sample_rate, channels, play_count, last_played_nanos,
                            date_added_nanos, search_text, favorite, album_artist_key,
                            album_title_key, replaygain_album_gain, replaygain_album_peak
                     FROM tracks ORDER BY path",
                )?,
                dump_table(
                    conn,
                    "SELECT playlist_id, position, track_id FROM playlist_entries
                     ORDER BY playlist_id, position",
                )?,
                dump_table(
                    conn,
                    "SELECT path, algorithm_version, duration_nanos, source_len,
                            source_mtime_nanos, status, fingerprint, error, matched,
                            computed_at_nanos
                     FROM track_fingerprints ORDER BY path",
                )?,
                dump_table(
                    conn,
                    "SELECT path, analysis_version, source_len, source_mtime_nanos,
                            status, error, codec, codec_lossless, sample_rate, channels,
                            bit_depth, bitrate_bps, loudness_lufs, true_peak_dbtp,
                            sample_peak_dbfs, loudness_range_lu, plr_lu, clipped_samples,
                            clipped_runs, bandwidth_hz, edge_db_per_octave, dead_zone_share,
                            effective_bit_depth, expected_frames, decoded_frames, integrity,
                            computed_at_nanos, finding_mask
                     FROM track_fidelity ORDER BY path",
                )?,
                dump_table(
                    conn,
                    "SELECT track_a, track_b, confidence, overlap_ratio
                     FROM duplicate_edges ORDER BY track_a, track_b",
                )?,
                dump_table(
                    conn,
                    "SELECT id, label, last_mount_path, path_in_volume, kind,
                            identity_source, identity_value, policy_bits, last_seen_nanos,
                            forgotten, position
                     FROM library_path_records ORDER BY id",
                )?,
                dump_table(conn, "SELECT path FROM library_paths ORDER BY path")?,
                dump_table(
                    conn,
                    "SELECT path, state, warning_message FROM watch_states ORDER BY path",
                )?,
            ])
        })
        .expect("store snapshot")
}

fn generation_values(
    library: &StoreGeneration,
    playlist: &StoreGeneration,
    fingerprint: &StoreGeneration,
    fidelity: &StoreGeneration,
) -> (u64, u64, u64, u64) {
    (
        library.current(),
        playlist.current(),
        fingerprint.current(),
        fidelity.current(),
    )
}

/// A two-track relocation fixture with path-keyed rows in every affected
/// table, a root Watch State, and a confirmable preview request.
struct Fixture {
    _dir: tempfile::TempDir,
    store: SqliteStore,
    rx: crossbeam_channel::Receiver<StoreChanged>,
    old_root: &'static str,
    new_root: &'static str,
    track_a: &'static str,
    track_b: &'static str,
    new_a: &'static str,
    new_b: &'static str,
    playlist: PlaylistId,
}

fn fixture() -> Fixture {
    let (dir, mut store, rx) = fresh_store();
    let old_root = "/Volumes/Old/music";
    let new_root = "/Volumes/New/music";
    let track_a = "/Volumes/Old/music/Artist/Track.flac";
    let track_b = "/Volumes/Old/music/Artist/Other.flac";
    let new_a = "/Volumes/New/music/Artist/Track.flac";
    let new_b = "/Volumes/New/music/Artist/Other.flac";

    let path_record = record(
        "lp-reloc",
        "Vacation Drive",
        old_root,
        PathIdentityPolicy::DEFAULT,
        Some("vol-123"),
    );
    store
        .save_library_path_records(std::slice::from_ref(&path_record))
        .expect("record save");
    let mut watch = HashMap::new();
    watch.insert(PathBuf::from(old_root), WatchState::Enabled);
    store.save_watch_states(&watch).expect("watch state save");

    let rich_track = make_track(
        track_a,
        TrackMetadata {
            title: Some("Track".to_string()),
            artist: Some("Fixture Artist".to_string()),
            album: Some("Fixture Album".to_string()),
            album_artist: Some("Fixture Artist".to_string()),
            track_number: Some(2),
            disc_number: Some(1),
            genre: Some("Rock".to_string()),
            year: Some(2020),
            composer: Some("Composer".to_string()),
            comment: Some("Comment".to_string()),
            replaygain_track_gain: Some(-6.5),
            replaygain_track_peak: Some(0.75),
            replaygain_album_gain: Some(-7.25),
            replaygain_album_peak: Some(0.8),
        },
        Some(UNIX_EPOCH + Duration::from_secs(1_600_000_000)),
    );
    seed_tracks(&mut store, &[rich_track, basic_track(track_b)]);
    let playlist = create_playlist_with(&mut store, "Mix", &[track_a, track_b]);
    seed_fingerprints(
        &mut store,
        &[(track_a, vec![1, 2, 3]), (track_b, vec![4, 5, 6])],
    );
    let edge = duplicate_edge(track_a, track_b, 0.9, 0.5);
    seed_match(&mut store, &[edge], &[track_a, track_b]);
    seed_fidelity(&store, track_a);

    Fixture {
        _dir: dir,
        store,
        rx,
        old_root,
        new_root,
        track_a,
        track_b,
        new_a,
        new_b,
        playlist,
    }
}

impl Fixture {
    fn request(&self, expected_identity: Option<&str>) -> RelocationRequest {
        request(
            "lp-reloc",
            self.old_root,
            self.new_root,
            PathIdentityPolicy::DEFAULT,
            PathIdentityPolicy::DEFAULT,
            expected_identity,
        )
    }

    fn plan(&self) -> RelocationPlan {
        let req = self.request(Some("vol-123"));
        let preview = self.store.preview_relocation(&req).expect("preview");
        assert!(
            preview.is_confirmable(),
            "fixture preview must be confirmable: {:?}",
            preview.collisions
        );
        RelocationPlan::from_preview(&preview, req)
    }
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one end-to-end fixture asserting every rewritten table and preserved fact"
)]
fn commit_rewrites_all_path_keyed_rows_and_preserves_non_path_facts() {
    let fixture = fixture();
    let Fixture {
        _dir,
        mut store,
        rx,
        old_root,
        new_root,
        track_a,
        track_b,
        new_a,
        new_b,
        playlist,
    } = fixture;
    let outside = "/Volumes/Nz/Outside.flac";
    let sibling = "/Volumes/Old/music2/Sibling.flac";
    let date_added = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    let played_first = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let played_second = UNIX_EPOCH + Duration::from_secs(1_700_000_360);

    seed_tracks(&mut store, &[basic_track(outside), basic_track(sibling)]);
    seed_fingerprints(
        &mut store,
        &[
            (track_a, vec![1, 2, 3]),
            (track_b, vec![4, 5, 6]),
            (outside, vec![7, 8, 9]),
            (sibling, vec![10, 11, 12]),
        ],
    );
    // inside_b/inside_a, outside/inside_a (canonical order flips after the
    // move), and an unaffected outside pair.
    let edges = vec![
        duplicate_edge(track_b, track_a, 0.91, 0.55),
        duplicate_edge(outside, track_a, 0.77, 0.42),
        duplicate_edge(sibling, outside, 0.6, 0.3),
    ];
    seed_match(&mut store, &edges, &[track_a, track_b, outside, sibling]);
    seed_fidelity(&store, track_a);
    // The fixture already placed one playlist entry per moving track; add a
    // third moving entry so positions across two playlists are exercised.
    let second_playlist = create_playlist_with(&mut store, "Mix Two", &[track_a]);

    assert!(
        store
            .record_track_played(&TrackId(track_a.to_string()), played_first)
            .unwrap()
    );
    assert!(
        store
            .record_track_played(&TrackId(track_a.to_string()), played_second)
            .unwrap()
    );
    assert!(
        store
            .record_track_played(&TrackId(track_b.to_string()), played_first)
            .unwrap()
    );
    assert!(
        store
            .set_track_favorite(&TrackId(track_a.to_string()), true)
            .unwrap()
    );

    let before_track_a = store
        .get_track(&TrackId(track_a.to_string()))
        .unwrap()
        .expect("track a");
    let before_fingerprint_a = store
        .fingerprint_record(&TrackId(track_a.to_string()))
        .unwrap()
        .expect("fingerprint a");
    let before_fidelity_a = store
        .track_fidelity(&TrackId(track_a.to_string()))
        .unwrap()
        .expect("fidelity a");
    assert_eq!(before_track_a.play_count, 2);
    assert_eq!(before_track_a.last_played, Some(played_second));
    assert_eq!(before_track_a.date_added, Some(date_added));
    assert!(before_track_a.favorite);
    assert_eq!(before_track_a.metadata.replaygain_track_gain, Some(-6.5));

    let req = request(
        "lp-reloc",
        old_root,
        new_root,
        PathIdentityPolicy::DEFAULT,
        PathIdentityPolicy::DEFAULT,
        Some("vol-123"),
    );
    let preview = store.preview_relocation(&req).expect("preview");
    assert!(preview.is_confirmable(), "{:?}", preview.collisions);
    assert_eq!(preview.track_count, 2);
    assert_eq!(preview.playlist_entry_count, 3);
    assert_eq!(preview.fingerprint_count, 2);
    assert_eq!(preview.fidelity_count, 1);
    assert_eq!(preview.duplicate_edge_count, 2);
    let plan = RelocationPlan::from_preview(&preview, req);

    drain_changes(&rx);
    let library_gen = store.library_generation();
    let playlist_gen = store.playlist_generation();
    let fingerprint_gen = store.fingerprint_generation();
    let fidelity_gen = store.fidelity_generation();
    let before_generations =
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen);
    let result = store.commit_relocation(&plan).expect("commit");
    assert_eq!(
        result,
        RelocationResult {
            tracks: 2,
            playlist_entries: 3,
            fingerprints: 2,
            fidelity: 1,
            duplicate_edges: 2,
        }
    );
    let after_generations =
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen);
    assert_eq!(
        after_generations,
        (
            before_generations.0 + 1,
            before_generations.1 + 1,
            before_generations.2 + 1,
            before_generations.3 + 1,
        ),
        "each session generation bumps exactly once"
    );
    assert_eq!(
        drain_changes(&rx),
        vec![
            StoreChanged::Library(after_generations.0),
            StoreChanged::Fidelity(after_generations.3),
        ]
    );

    let new_id_a = TrackId(new_a.to_string());
    let new_id_b = TrackId(new_b.to_string());
    let present = store
        .existing_track_ids(&[
            TrackId(track_a.to_string()),
            TrackId(track_b.to_string()),
            new_id_a.clone(),
            new_id_b.clone(),
            TrackId(outside.to_string()),
            TrackId(sibling.to_string()),
        ])
        .unwrap();
    assert!(!present.contains(&TrackId(track_a.to_string())));
    assert!(!present.contains(&TrackId(track_b.to_string())));
    assert!(present.contains(&new_id_a));
    assert!(present.contains(&new_id_b));
    assert!(present.contains(&TrackId(outside.to_string())));
    assert!(present.contains(&TrackId(sibling.to_string())));

    let after_track_a = store.get_track(&new_id_a).unwrap().expect("moved track a");
    assert_eq!(after_track_a.file_path, PathBuf::from(new_a));
    assert_eq!(after_track_a.metadata, before_track_a.metadata);
    assert_eq!(after_track_a.duration, before_track_a.duration);
    assert_eq!(after_track_a.sample_rate, before_track_a.sample_rate);
    assert_eq!(after_track_a.channels, before_track_a.channels);
    assert_eq!(after_track_a.play_count, 2);
    assert_eq!(after_track_a.last_played, Some(played_second));
    assert_eq!(after_track_a.date_added, Some(date_added));
    assert!(after_track_a.favorite);
    let after_track_b = store.get_track(&new_id_b).unwrap().expect("moved track b");
    assert_eq!(after_track_b.play_count, 1);
    assert_eq!(after_track_b.last_played, Some(played_first));
    assert!(!after_track_b.favorite);
    assert_eq!(
        store
            .get_track(&TrackId(outside.to_string()))
            .unwrap()
            .expect("outside track")
            .file_path,
        PathBuf::from(outside)
    );
    assert_eq!(
        store
            .get_track(&TrackId(sibling.to_string()))
            .unwrap()
            .expect("sibling track")
            .file_path,
        PathBuf::from(sibling)
    );

    let entries_one = store.load_playlist_entries(&playlist).unwrap();
    assert_eq!(
        entries_one
            .iter()
            .map(|entry| entry.id.0.as_str())
            .collect::<Vec<_>>(),
        vec![new_a, new_b]
    );
    assert!(
        entries_one
            .iter()
            .all(|entry| entry.valid && entry.track.is_some())
    );
    let entries_two = store.load_playlist_entries(&second_playlist).unwrap();
    assert_eq!(
        entries_two
            .iter()
            .map(|entry| entry.id.0.as_str())
            .collect::<Vec<_>>(),
        vec![new_a]
    );
    assert!(
        entries_two
            .iter()
            .all(|entry| entry.valid && entry.track.is_some())
    );

    let mut expected_fingerprint = before_fingerprint_a.clone();
    expected_fingerprint.path = new_id_a.clone();
    assert_eq!(
        store.fingerprint_record(&new_id_a).unwrap(),
        Some(expected_fingerprint)
    );
    assert!(
        store
            .fingerprint_record(&TrackId(track_a.to_string()))
            .unwrap()
            .is_none()
    );
    let mut expected_fidelity = before_fidelity_a.clone();
    expected_fidelity.path = new_id_a.clone();
    assert_eq!(
        store.track_fidelity(&new_id_a).unwrap(),
        Some(expected_fidelity)
    );
    assert!(
        store
            .track_fidelity(&TrackId(track_a.to_string()))
            .unwrap()
            .is_none()
    );

    let expected_edges = vec![
        duplicate_edge(new_b, new_a, 0.91, 0.55),
        duplicate_edge(new_a, outside, 0.77, 0.42),
        duplicate_edge(sibling, outside, 0.6, 0.3),
    ];
    assert_eq!(store.duplicate_edges().unwrap(), expected_edges);

    let settings = store.load_settings().unwrap();
    assert_eq!(settings.library_path_records.len(), 1);
    let updated_record = &settings.library_path_records[0];
    assert_eq!(updated_record.id, "lp-reloc");
    assert_eq!(updated_record.label, "Vacation Drive");
    assert_eq!(updated_record.last_mount_path, PathBuf::from(new_root));
    assert_eq!(updated_record.path_policy, PathIdentityPolicy::DEFAULT);
    assert_eq!(updated_record.identity_value.as_deref(), Some("vol-123"));
    assert_eq!(updated_record.kind, LibraryPathKind::Removable);
    assert_eq!(
        updated_record.identity_source,
        VolumeIdentitySource::StableVolumeId
    );
    assert!(updated_record.last_seen.is_some());
    assert!(!updated_record.forgotten);
    assert_eq!(settings.library_paths, vec![PathBuf::from(new_root)]);
    assert_eq!(
        settings.watch_states.get(&PathBuf::from(new_root)),
        Some(&WatchState::Enabled)
    );
    assert!(!settings.watch_states.contains_key(&PathBuf::from(old_root)));

    let new_artist = Path::new(new_root).join("Artist");
    assert!(store.folder_has_audio(Path::new(new_root)).unwrap());
    assert!(store.folder_has_audio(&new_artist).unwrap());
    assert_eq!(store.folder_track_count(Path::new(new_root)).unwrap(), 2);
    let mut listed: Vec<String> = store
        .tracks_in_folder(&new_artist)
        .unwrap()
        .into_iter()
        .map(|track| track.id.0)
        .collect();
    listed.sort();
    let mut expected_listed = vec![new_a.to_string(), new_b.to_string()];
    expected_listed.sort();
    assert_eq!(listed, expected_listed);
    assert!(!store.folder_has_audio(Path::new(old_root)).unwrap());
    assert!(
        store
            .tracks_in_folder(&Path::new(old_root).join("Artist"))
            .unwrap()
            .is_empty()
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one end-to-end fixture asserting every rewritten table and canonical edge order"
)]
fn commit_moves_case_different_track_with_dependent_rows() {
    let (_dir, mut store, _rx) = fresh_store();
    let old_root = "M:\\music";
    let new_root = "N:\\music";
    let path_record = record(
        "lp-case",
        "Case Drive",
        old_root,
        CASE_INSENSITIVE,
        Some("vol-case"),
    );
    store
        .save_library_path_records(std::slice::from_ref(&path_record))
        .unwrap();
    let upper = "M:\\music\\Artist\\Track.flac";
    let lower = "m:\\MUSIC\\Artist\\Other.flac";
    let sibling = "M:\\music2\\Sibling.flac";
    let new_upper = "N:\\music\\Artist\\Track.flac";
    let new_lower = "N:\\music\\Artist\\Other.flac";
    seed_tracks(
        &mut store,
        &[basic_track(upper), basic_track(lower), basic_track(sibling)],
    );
    let playlist = create_playlist_with(&mut store, "Case Mix", &[upper, lower, sibling]);
    seed_fingerprints(
        &mut store,
        &[
            (upper, vec![1, 2, 3]),
            (lower, vec![4, 5, 6]),
            (sibling, vec![7, 8, 9]),
        ],
    );
    let edges = vec![
        duplicate_edge(upper, lower, 0.8, 0.5),
        duplicate_edge(lower, sibling, 0.7, 0.4),
    ];
    seed_match(&mut store, &edges, &[upper, lower, sibling]);
    seed_fidelity(&store, lower);

    let req = request(
        "lp-case",
        old_root,
        new_root,
        CASE_INSENSITIVE,
        CASE_INSENSITIVE,
        Some("vol-case"),
    );
    let preview = store.preview_relocation(&req).unwrap();
    assert!(preview.is_confirmable(), "{:?}", preview.collisions);
    assert_eq!(preview.track_count, 2);
    assert_eq!(preview.playlist_entry_count, 2);
    assert_eq!(preview.fingerprint_count, 2);
    assert_eq!(preview.fidelity_count, 1);
    assert_eq!(preview.duplicate_edge_count, 2);
    let plan = RelocationPlan::from_preview(&preview, req);
    let before_fidelity = store
        .track_fidelity(&TrackId(lower.to_string()))
        .unwrap()
        .unwrap();
    let result = store.commit_relocation(&plan).unwrap();
    assert_eq!(
        result,
        RelocationResult {
            tracks: 2,
            playlist_entries: 2,
            fingerprints: 2,
            fidelity: 1,
            duplicate_edges: 2,
        }
    );

    let new_id_upper = TrackId(new_upper.to_string());
    let new_id_lower = TrackId(new_lower.to_string());
    assert!(
        store
            .existing_track_ids(&[TrackId(upper.to_string()), TrackId(lower.to_string())])
            .unwrap()
            .is_empty()
    );
    let present = store
        .existing_track_ids(&[new_id_upper.clone(), new_id_lower.clone()])
        .unwrap();
    assert_eq!(present.len(), 2);
    assert!(
        store
            .get_track(&TrackId(sibling.to_string()))
            .unwrap()
            .is_some(),
        "byte-prefix sibling root stays untouched"
    );

    let entries = store.load_playlist_entries(&playlist).unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.id.0.as_str())
            .collect::<Vec<_>>(),
        vec![new_upper, new_lower, sibling]
    );
    assert!(entries.iter().all(|entry| entry.valid));

    assert!(store.fingerprint_record(&new_id_lower).unwrap().is_some());
    assert!(
        store
            .fingerprint_record(&TrackId(lower.to_string()))
            .unwrap()
            .is_none()
    );
    let mut expected_fidelity = before_fidelity;
    expected_fidelity.path = new_id_lower.clone();
    assert_eq!(
        store.track_fidelity(&new_id_lower).unwrap(),
        Some(expected_fidelity)
    );
    assert!(
        store
            .track_fidelity(&TrackId(lower.to_string()))
            .unwrap()
            .is_none()
    );

    let expected_edges = vec![
        duplicate_edge(sibling, new_lower, 0.7, 0.4),
        duplicate_edge(new_lower, new_upper, 0.8, 0.5),
    ];
    assert_eq!(store.duplicate_edges().unwrap(), expected_edges);

    let folder = Path::new("n:\\MUSIC\\Artist");
    assert!(store.folder_has_audio(folder).unwrap());
    let mut listed: Vec<String> = store
        .tracks_in_folder(folder)
        .unwrap()
        .into_iter()
        .map(|track| track.id.0)
        .collect();
    listed.sort();
    let mut expected_listed = vec![new_lower.to_string(), new_upper.to_string()];
    expected_listed.sort();
    assert_eq!(listed, expected_listed);

    let mut rooted: Vec<String> = store
        .track_ids_under_root_policy(Path::new("N:\\MUSIC"), CASE_INSENSITIVE)
        .unwrap()
        .into_iter()
        .map(|id| id.0)
        .collect();
    rooted.sort();
    assert_eq!(rooted, expected_listed);
    assert!(
        store
            .track_ids_under_root_policy(Path::new(old_root), CASE_INSENSITIVE)
            .unwrap()
            .is_empty(),
        "rewritten keys no longer match the old root"
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one end-to-end fixture asserting Unicode-normalized selection and rewritten dependents"
)]
fn commit_moves_unicode_normalization_different_track_with_dependent_rows() {
    let (_dir, mut store, _rx) = fresh_store();
    let old_root = "/Volumes/Caf\u{00E9}/music"; // NFC
    let new_root = "/Volumes/Ne\u{0301}w/music"; // NFD
    let unicode_diff = "/Volumes/Cafe\u{0301}/music/Artist/Caf\u{00E9}.flac"; // NFD root spelling
    let nfc_root = "/Volumes/Caf\u{00E9}/music/Artist/Other.flac"; // NFC root spelling
    let new_unicode = "/Volumes/Ne\u{0301}w/music/Artist/Caf\u{00E9}.flac";
    let new_other = "/Volumes/Ne\u{0301}w/music/Artist/Other.flac";
    let path_record = record(
        "lp-unicode",
        "Unicode Drive",
        old_root,
        NORMALIZING,
        Some("vol-unicode"),
    );
    store
        .save_library_path_records(std::slice::from_ref(&path_record))
        .unwrap();
    seed_tracks(
        &mut store,
        &[basic_track(unicode_diff), basic_track(nfc_root)],
    );
    let playlist = create_playlist_with(&mut store, "Unicode Mix", &[unicode_diff, nfc_root]);
    seed_fingerprints(&mut store, &[(unicode_diff, vec![1]), (nfc_root, vec![2])]);
    let edge = duplicate_edge(unicode_diff, nfc_root, 0.95, 0.6);
    seed_match(&mut store, &[edge], &[unicode_diff, nfc_root]);
    seed_fidelity(&store, unicode_diff);

    let req = request(
        "lp-unicode",
        old_root,
        new_root,
        NORMALIZING,
        NORMALIZING,
        Some("vol-unicode"),
    );
    let preview = store.preview_relocation(&req).unwrap();
    assert!(preview.is_confirmable(), "{:?}", preview.collisions);
    assert_eq!(preview.track_count, 2);
    assert_eq!(preview.playlist_entry_count, 2);
    assert_eq!(preview.fingerprint_count, 2);
    assert_eq!(preview.fidelity_count, 1);
    assert_eq!(preview.duplicate_edge_count, 1);
    let plan = RelocationPlan::from_preview(&preview, req);
    let before_fidelity = store
        .track_fidelity(&TrackId(unicode_diff.to_string()))
        .unwrap()
        .unwrap();
    let result = store.commit_relocation(&plan).unwrap();
    assert_eq!(
        result,
        RelocationResult {
            tracks: 2,
            playlist_entries: 2,
            fingerprints: 2,
            fidelity: 1,
            duplicate_edges: 1,
        }
    );

    let new_id_unicode = TrackId(new_unicode.to_string());
    let new_id_other = TrackId(new_other.to_string());
    assert!(
        store
            .existing_track_ids(&[
                TrackId(unicode_diff.to_string()),
                TrackId(nfc_root.to_string()),
            ])
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .existing_track_ids(&[new_id_unicode.clone(), new_id_other.clone()])
            .unwrap()
            .len(),
        2
    );
    let entries = store.load_playlist_entries(&playlist).unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.id.0.as_str())
            .collect::<Vec<_>>(),
        vec![new_unicode, new_other]
    );
    assert!(entries.iter().all(|entry| entry.valid));
    let mut expected_fidelity = before_fidelity;
    expected_fidelity.path = new_id_unicode.clone();
    assert_eq!(
        store.track_fidelity(&new_id_unicode).unwrap(),
        Some(expected_fidelity)
    );
    assert_eq!(
        store.duplicate_edges().unwrap(),
        vec![duplicate_edge(new_unicode, new_other, 0.95, 0.6)]
    );

    // The relocated keys were recomputed under the candidate NORMALIZING
    // policy, so an NFC spelling of the NFD destination root finds them.
    let nfc_destination = Path::new("/Volumes/N\u{00E9}w/music/Artist");
    let mut listed: Vec<String> = store
        .tracks_in_folder(nfc_destination)
        .unwrap()
        .into_iter()
        .map(|track| track.id.0)
        .collect();
    listed.sort();
    let mut expected_listed = vec![new_unicode.to_string(), new_other.to_string()];
    expected_listed.sort();
    assert_eq!(listed, expected_listed);
}

#[test]
fn commit_on_empty_store_updates_root_record_and_generations() {
    let (_dir, mut store, rx) = fresh_store();
    let old_root = "/Volumes/Old/empty";
    let new_root = "/Volumes/New/empty";
    let path_record = record(
        "lp-empty",
        "Empty Drive",
        old_root,
        PathIdentityPolicy::DEFAULT,
        None,
    );
    store
        .save_library_path_records(std::slice::from_ref(&path_record))
        .unwrap();
    let req = request(
        "lp-empty",
        old_root,
        new_root,
        PathIdentityPolicy::DEFAULT,
        PathIdentityPolicy::DEFAULT,
        Some("vol-observed"),
    );
    let preview = store.preview_relocation(&req).unwrap();
    assert!(preview.is_confirmable(), "{:?}", preview.collisions);
    assert_eq!(preview.track_count, 0);
    assert_eq!(preview.volume_identity.as_deref(), Some("vol-observed"));
    let plan = RelocationPlan::from_preview(&preview, req);

    drain_changes(&rx);
    let library_gen = store.library_generation();
    let playlist_gen = store.playlist_generation();
    let fingerprint_gen = store.fingerprint_generation();
    let fidelity_gen = store.fidelity_generation();
    let before_generations =
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen);
    let result = store.commit_relocation(&plan).unwrap();
    assert_eq!(result, RelocationResult::default());
    let after_generations =
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen);
    assert_eq!(
        after_generations,
        (
            before_generations.0 + 1,
            before_generations.1 + 1,
            before_generations.2 + 1,
            before_generations.3 + 1,
        )
    );
    assert_eq!(
        drain_changes(&rx),
        vec![
            StoreChanged::Library(after_generations.0),
            StoreChanged::Fidelity(after_generations.3),
        ]
    );

    let settings = store.load_settings().unwrap();
    let updated = &settings.library_path_records[0];
    assert_eq!(updated.last_mount_path, PathBuf::from(new_root));
    assert_eq!(updated.identity_value.as_deref(), Some("vol-observed"));
    assert!(updated.last_seen.is_some());
    assert_eq!(updated.path_policy, PathIdentityPolicy::DEFAULT);
    assert_eq!(settings.library_paths, vec![PathBuf::from(new_root)]);
}

#[test]
fn commit_refuses_stale_preview_when_track_set_changes() {
    let fixture = fixture();
    let plan = fixture.plan();
    let added = "/Volumes/Old/music/Artist/Added.flac";
    let Fixture {
        _dir,
        mut store,
        rx,
        ..
    } = fixture;
    seed_tracks(&mut store, &[basic_track(added)]);
    let snapshot = store_snapshot(&store);
    drain_changes(&rx);
    let library_gen = store.library_generation();
    let playlist_gen = store.playlist_generation();
    let fingerprint_gen = store.fingerprint_generation();
    let fidelity_gen = store.fidelity_generation();
    let before_generations =
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen);

    let error = store
        .commit_relocation(&plan)
        .expect_err("changed track set must refuse the stale plan");
    let message = error.to_string();
    assert!(message.contains("stale"), "{message}");
    assert!(message.contains("Added.flac"), "{message}");
    assert_eq!(store_snapshot(&store), snapshot);
    assert_eq!(
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen),
        before_generations
    );
    assert_eq!(
        drain_changes(&rx),
        [] as [riff_library::domain::StoreChanged; 0]
    );
}

#[test]
fn commit_refuses_stale_preview_when_counts_change() {
    let fixture = fixture();
    let plan = fixture.plan();
    let Fixture {
        _dir,
        mut store,
        rx,
        track_a,
        ..
    } = fixture;
    let _new_playlist = create_playlist_with(&mut store, "Added After Preview", &[track_a]);
    let snapshot = store_snapshot(&store);
    drain_changes(&rx);
    let library_gen = store.library_generation();
    let playlist_gen = store.playlist_generation();
    let fingerprint_gen = store.fingerprint_generation();
    let fidelity_gen = store.fidelity_generation();
    let before_generations =
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen);

    let error = store
        .commit_relocation(&plan)
        .expect_err("changed affected counts must refuse the stale plan");
    let message = error.to_string();
    assert!(message.contains("stale"), "{message}");
    assert!(message.contains("playlist entries"), "{message}");
    assert_eq!(store_snapshot(&store), snapshot);
    assert_eq!(
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen),
        before_generations
    );
    assert_eq!(
        drain_changes(&rx),
        [] as [riff_library::domain::StoreChanged; 0]
    );
}

#[test]
fn commit_refuses_changed_record_policy_after_preview() {
    let fixture = fixture();
    let plan = fixture.plan();
    let Fixture {
        _dir,
        mut store,
        rx,
        old_root,
        ..
    } = fixture;
    let mut changed = record(
        "lp-reloc",
        "Vacation Drive",
        old_root,
        CASE_INSENSITIVE,
        Some("vol-123"),
    );
    changed.id = "lp-reloc".to_string();
    store
        .save_library_path_records(std::slice::from_ref(&changed))
        .unwrap();
    let snapshot = store_snapshot(&store);
    drain_changes(&rx);
    let library_gen = store.library_generation();
    let playlist_gen = store.playlist_generation();
    let fingerprint_gen = store.fingerprint_generation();
    let fidelity_gen = store.fidelity_generation();
    let before_generations =
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen);

    let error = store
        .commit_relocation(&plan)
        .expect_err("changed record policy must refuse the stale plan");
    let message = error.to_string();
    assert!(message.contains("policy"), "{message}");
    assert_eq!(store_snapshot(&store), snapshot);
    assert_eq!(
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen),
        before_generations
    );
    assert_eq!(
        drain_changes(&rx),
        [] as [riff_library::domain::StoreChanged; 0]
    );
}

#[test]
fn commit_refuses_changed_record_root_after_preview() {
    let fixture = fixture();
    let plan = fixture.plan();
    let Fixture {
        _dir,
        mut store,
        rx,
        ..
    } = fixture;
    let mut changed = record(
        "lp-reloc",
        "Vacation Drive",
        "/Volumes/Elsewhere/music",
        PathIdentityPolicy::DEFAULT,
        Some("vol-123"),
    );
    changed.id = "lp-reloc".to_string();
    store
        .save_library_path_records(std::slice::from_ref(&changed))
        .unwrap();
    let snapshot = store_snapshot(&store);
    drain_changes(&rx);
    let library_gen = store.library_generation();
    let playlist_gen = store.playlist_generation();
    let fingerprint_gen = store.fingerprint_generation();
    let fidelity_gen = store.fidelity_generation();
    let before_generations =
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen);

    let error = store
        .commit_relocation(&plan)
        .expect_err("changed record root must refuse the stale plan");
    let message = error.to_string();
    assert!(message.contains("/Volumes/Elsewhere/music"), "{message}");
    assert!(message.contains("/Volumes/Old/music"), "{message}");
    assert_eq!(store_snapshot(&store), snapshot);
    assert_eq!(
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen),
        before_generations
    );
    assert_eq!(
        drain_changes(&rx),
        [] as [riff_library::domain::StoreChanged; 0]
    );
}

#[test]
fn commit_refuses_changed_record_volume_identity() {
    let fixture = fixture();
    let plan = fixture.plan();
    let Fixture {
        _dir,
        mut store,
        rx,
        old_root,
        ..
    } = fixture;
    let mut changed = record(
        "lp-reloc",
        "Vacation Drive",
        old_root,
        PathIdentityPolicy::DEFAULT,
        Some("vol-other"),
    );
    changed.id = "lp-reloc".to_string();
    store
        .save_library_path_records(std::slice::from_ref(&changed))
        .unwrap();
    let snapshot = store_snapshot(&store);
    drain_changes(&rx);
    let library_gen = store.library_generation();
    let playlist_gen = store.playlist_generation();
    let fingerprint_gen = store.fingerprint_generation();
    let fidelity_gen = store.fidelity_generation();
    let before_generations =
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen);

    let error = store
        .commit_relocation(&plan)
        .expect_err("changed record identity must refuse the stale plan");
    let message = error.to_string();
    assert!(message.contains("vol-123"), "{message}");
    assert!(message.contains("vol-other"), "{message}");
    assert!(message.contains("volume identity"), "{message}");
    assert_eq!(store_snapshot(&store), snapshot);
    assert_eq!(
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen),
        before_generations
    );
    assert_eq!(
        drain_changes(&rx),
        [] as [riff_library::domain::StoreChanged; 0]
    );
}

#[test]
fn commit_refuses_changed_candidate_volume_identity() {
    let fixture = fixture();
    let mut plan = fixture.plan();
    let Fixture {
        _dir,
        mut store,
        rx,
        ..
    } = fixture;
    // At confirmation time the caller observes a different candidate volume
    // identity than the preview was built against.
    plan.request.expected_identity = Some("vol-changed".to_string());
    let snapshot = store_snapshot(&store);
    drain_changes(&rx);
    let library_gen = store.library_generation();
    let playlist_gen = store.playlist_generation();
    let fingerprint_gen = store.fingerprint_generation();
    let fidelity_gen = store.fidelity_generation();
    let before_generations =
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen);

    let error = store
        .commit_relocation(&plan)
        .expect_err("changed candidate volume identity must refuse the plan");
    let message = error.to_string();
    assert!(message.contains("vol-changed"), "{message}");
    assert!(message.contains("vol-123"), "{message}");
    assert!(message.contains("volume identity"), "{message}");
    assert_eq!(store_snapshot(&store), snapshot);
    assert_eq!(
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen),
        before_generations
    );
    assert_eq!(
        drain_changes(&rx),
        [] as [riff_library::domain::StoreChanged; 0]
    );
}

#[test]
fn commit_refuses_changed_record_identity_when_preview_had_no_expected_identity() {
    let fixture = fixture();
    let req = fixture.request(None);
    let preview = fixture.store.preview_relocation(&req).unwrap();
    assert!(preview.is_confirmable(), "{:?}", preview.collisions);
    assert_eq!(preview.volume_identity.as_deref(), Some("vol-123"));
    let plan = RelocationPlan::from_preview(&preview, req);
    let Fixture {
        _dir,
        mut store,
        rx,
        old_root,
        ..
    } = fixture;
    let mut changed = record(
        "lp-reloc",
        "Vacation Drive",
        old_root,
        PathIdentityPolicy::DEFAULT,
        Some("vol-new"),
    );
    changed.id = "lp-reloc".to_string();
    store
        .save_library_path_records(std::slice::from_ref(&changed))
        .unwrap();
    let snapshot = store_snapshot(&store);
    drain_changes(&rx);

    let error = store
        .commit_relocation(&plan)
        .expect_err("changed stored identity must refuse the stale plan");
    let message = error.to_string();
    assert!(message.contains("vol-123"), "{message}");
    assert!(message.contains("vol-new"), "{message}");
    assert_eq!(store_snapshot(&store), snapshot);
    assert_eq!(
        drain_changes(&rx),
        [] as [riff_library::domain::StoreChanged; 0]
    );
}

#[test]
fn commit_refuses_collision_outside_the_relocation_set() {
    let fixture = fixture();
    let req = fixture.request(Some("vol-123"));
    let Fixture {
        _dir,
        mut store,
        rx,
        new_a,
        ..
    } = fixture;
    seed_tracks(&mut store, &[basic_track(new_a)]);
    let preview = store.preview_relocation(&req).unwrap();
    assert!(!preview.is_confirmable());
    assert_eq!(preview.track_count, 2);
    let plan = RelocationPlan::from_preview(&preview, req);
    let snapshot = store_snapshot(&store);
    drain_changes(&rx);
    let library_gen = store.library_generation();
    let playlist_gen = store.playlist_generation();
    let fingerprint_gen = store.fingerprint_generation();
    let fidelity_gen = store.fidelity_generation();
    let before_generations =
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen);

    let error = store
        .commit_relocation(&plan)
        .expect_err("a destination collision must refuse the commit");
    let message = error.to_string();
    assert!(message.contains("collision"), "{message}");
    assert!(message.contains(new_a), "{message}");
    assert_eq!(store_snapshot(&store), snapshot);
    assert_eq!(
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen),
        before_generations
    );
    assert_eq!(
        drain_changes(&rx),
        [] as [riff_library::domain::StoreChanged; 0]
    );
}

#[test]
fn commit_refuses_destination_occupied_after_preview() {
    let fixture = fixture();
    let plan = fixture.plan();
    let Fixture {
        _dir,
        mut store,
        rx,
        new_a,
        ..
    } = fixture;
    seed_tracks(&mut store, &[basic_track(new_a)]);
    let snapshot = store_snapshot(&store);
    drain_changes(&rx);
    let library_gen = store.library_generation();
    let playlist_gen = store.playlist_generation();
    let fingerprint_gen = store.fingerprint_generation();
    let fidelity_gen = store.fidelity_generation();
    let before_generations =
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen);

    let error = store
        .commit_relocation(&plan)
        .expect_err("a destination occupied after preview must refuse the stale plan");
    let message = error.to_string();
    assert!(message.contains("collision"), "{message}");
    assert!(message.contains(new_a), "{message}");
    assert_eq!(store_snapshot(&store), snapshot);
    assert_eq!(
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen),
        before_generations
    );
    assert_eq!(
        drain_changes(&rx),
        [] as [riff_library::domain::StoreChanged; 0]
    );
}

#[test]
fn commit_refuses_second_commit_of_the_same_plan() {
    let fixture = fixture();
    let plan = fixture.plan();
    let Fixture {
        _dir,
        mut store,
        rx,
        old_root,
        new_root,
        new_a,
        new_b,
        ..
    } = fixture;
    let first = store.commit_relocation(&plan).expect("first commit");
    assert_eq!(first.tracks, 2);
    let snapshot = store_snapshot(&store);
    drain_changes(&rx);
    let library_gen = store.library_generation();
    let playlist_gen = store.playlist_generation();
    let fingerprint_gen = store.fingerprint_generation();
    let fidelity_gen = store.fidelity_generation();
    let before_generations =
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen);

    let error = store
        .commit_relocation(&plan)
        .expect_err("the same plan must not commit twice");
    let message = error.to_string();
    assert!(message.contains(old_root), "{message}");
    assert!(message.contains(new_root), "{message}");
    assert_eq!(store_snapshot(&store), snapshot);
    assert_eq!(
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen),
        before_generations
    );
    assert_eq!(
        drain_changes(&rx),
        [] as [riff_library::domain::StoreChanged; 0]
    );
    assert_eq!(
        store
            .existing_track_ids(&[TrackId(new_a.to_string()), TrackId(new_b.to_string())])
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn commit_forced_transaction_failure_rolls_back_every_path() {
    let fixture = fixture();
    let plan = fixture.plan();
    let Fixture {
        _dir,
        mut store,
        rx,
        old_root,
        new_root,
        track_a,
        track_b,
        new_a,
        new_b,
        ..
    } = fixture;
    // The fresh preview ignores Watch States; adding a state already at the
    // candidate root passes validation and writes the path rows before the
    // Watch State update refuses and forces the transaction to roll back.
    let mut watch = HashMap::new();
    watch.insert(PathBuf::from(old_root), WatchState::Enabled);
    watch.insert(PathBuf::from(new_root), WatchState::Disabled);
    store.save_watch_states(&watch).unwrap();
    let snapshot = store_snapshot(&store);
    drain_changes(&rx);
    let library_gen = store.library_generation();
    let playlist_gen = store.playlist_generation();
    let fingerprint_gen = store.fingerprint_generation();
    let fidelity_gen = store.fidelity_generation();
    let before_generations =
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen);

    let error = store
        .commit_relocation(&plan)
        .expect_err("the conflicting watch state must fail the transaction");
    let message = error.to_string();
    assert!(message.contains("watch state"), "{message}");
    assert!(message.contains(new_root), "{message}");
    assert_eq!(
        store_snapshot(&store),
        snapshot,
        "a forced mid-transaction failure leaves every old path and root row intact"
    );
    assert_eq!(
        generation_values(&library_gen, &playlist_gen, &fingerprint_gen, &fidelity_gen),
        before_generations
    );
    assert_eq!(
        drain_changes(&rx),
        [] as [riff_library::domain::StoreChanged; 0]
    );
    let present = store
        .existing_track_ids(&[
            TrackId(track_a.to_string()),
            TrackId(track_b.to_string()),
            TrackId(new_a.to_string()),
            TrackId(new_b.to_string()),
        ])
        .unwrap();
    assert!(present.contains(&TrackId(track_a.to_string())));
    assert!(present.contains(&TrackId(track_b.to_string())));
    assert!(!present.contains(&TrackId(new_a.to_string())));
    assert!(!present.contains(&TrackId(new_b.to_string())));
}

#[test]
fn post_relocation_scan_sees_existing_tracks_through_freshness_and_preserves_history() {
    let (_dir, mut store, _rx) = fresh_store();
    let old_root = "/Volumes/Old/music";
    let new_root = "/Volumes/New/music";
    let old_path = "/Volumes/Old/music/Artist/Track.flac";
    let new_path = "/Volumes/New/music/Artist/Track.flac";
    let path_record = record(
        "lp-scan",
        "Scan Drive",
        old_root,
        PathIdentityPolicy::DEFAULT,
        Some("vol-scan"),
    );
    store
        .save_library_path_records(std::slice::from_ref(&path_record))
        .unwrap();
    let date_added = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    let played_at = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let original = make_track(
        old_path,
        TrackMetadata {
            title: Some("Original Title".to_string()),
            artist: Some("Fixture Artist".to_string()),
            album: Some("Fixture Album".to_string()),
            album_artist: Some("Fixture Artist".to_string()),
            replaygain_track_gain: Some(-6.5),
            replaygain_track_peak: Some(0.75),
            replaygain_album_gain: Some(-7.25),
            replaygain_album_peak: Some(0.8),
            ..TrackMetadata::default()
        },
        Some(date_added),
    );
    seed_tracks(&mut store, &[original]);
    assert!(
        store
            .record_track_played(&TrackId(old_path.to_string()), played_at)
            .unwrap()
    );
    assert!(
        store
            .set_track_favorite(&TrackId(old_path.to_string()), true)
            .unwrap()
    );

    let req = request(
        "lp-scan",
        old_root,
        new_root,
        PathIdentityPolicy::DEFAULT,
        PathIdentityPolicy::DEFAULT,
        Some("vol-scan"),
    );
    let preview = store.preview_relocation(&req).unwrap();
    assert!(preview.is_confirmable(), "{:?}", preview.collisions);
    let plan = RelocationPlan::from_preview(&preview, req);
    let result = store.commit_relocation(&plan).unwrap();
    assert_eq!(result.tracks, 1);

    let new_id = TrackId(new_path.to_string());
    assert!(
        store
            .existing_track_ids(std::slice::from_ref(&new_id))
            .unwrap()
            .contains(&new_id),
        "the freshness filter sees the relocated Track at its new path"
    );

    let rescan = make_track(
        new_path,
        TrackMetadata {
            title: Some("Rescanned Title".to_string()),
            artist: Some("Fixture Artist".to_string()),
            album: Some("Fixture Album".to_string()),
            album_artist: Some("Fixture Artist".to_string()),
            replaygain_track_gain: Some(-1.0),
            replaygain_track_peak: Some(0.1),
            replaygain_album_gain: Some(-2.0),
            replaygain_album_peak: Some(0.2),
            ..TrackMetadata::default()
        },
        Some(UNIX_EPOCH + Duration::from_secs(1_900_000_000)),
    );
    store.apply_scan_batch(&[rescan]).unwrap();

    let after = store.get_track(&new_id).unwrap().expect("rescanned track");
    assert_eq!(after.metadata.title.as_deref(), Some("Rescanned Title"));
    assert_eq!(after.metadata.replaygain_track_gain, Some(-6.5));
    assert_eq!(after.metadata.replaygain_track_peak, Some(0.75));
    assert_eq!(after.metadata.replaygain_album_gain, Some(-7.25));
    assert_eq!(after.metadata.replaygain_album_peak, Some(0.8));
    assert_eq!(after.play_count, 1);
    assert_eq!(after.last_played, Some(played_at));
    assert_eq!(after.date_added, Some(date_added));
    assert!(after.favorite);
    assert_eq!(store.folder_track_count(Path::new(new_root)).unwrap(), 1);
    assert!(
        store
            .existing_track_ids(&[TrackId(old_path.to_string())])
            .unwrap()
            .is_empty()
    );
}

/// The tag-edit tables are path-keyed too: a relocation moves a Track's
/// imported base and its stored overrides to the new path, and the user's
/// edit still applies there.
#[test]
fn commit_moves_the_tag_base_and_the_user_edit_to_the_new_path() {
    let fixture = fixture();
    let Fixture {
        _dir,
        mut store,
        old_root,
        new_root,
        track_a,
        new_a,
        ..
    } = fixture;

    let edit = TagEdit {
        title: Some(TagChange::Set("My Title".to_string())),
        genre: Some(TagChange::Clear),
        ..TagEdit::default()
    };
    assert_eq!(
        store
            .apply_tag_edit(
                &TrackId(track_a.to_string()),
                &edit,
                &ReplayGainTags::default()
            )
            .expect("edit applies"),
        TagEditCommit::Applied
    );

    let req = request(
        "lp-reloc",
        old_root,
        new_root,
        PathIdentityPolicy::DEFAULT,
        PathIdentityPolicy::DEFAULT,
        Some("vol-123"),
    );
    let preview = store.preview_relocation(&req).expect("preview");
    assert!(preview.is_confirmable(), "{:?}", preview.collisions);
    let plan = RelocationPlan::from_preview(&preview, req);
    store.commit_relocation(&plan).expect("commit");

    let base: Option<(String, Option<String>)> = store
        .with_connection(|conn| {
            Ok(conn
                .query_row(
                    "SELECT path, title FROM track_source_tags WHERE path = ?1",
                    [new_a],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .ok())
        })
        .expect("reading the moved base row works");
    assert_eq!(
        base,
        Some((new_a.to_string(), Some("Track".to_string()),)),
        "the imported base moved to the new path"
    );

    let overrides: Vec<(String, Option<String>)> = store
        .with_connection(|conn| {
            let mut stmt = conn.prepare(
                "SELECT field, text_value FROM track_tag_edits WHERE path = ?1 ORDER BY field",
            )?;
            let rows = stmt.query_map([new_a], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            })?;
            rows.collect::<Result<Vec<_>, _>>()
        })
        .expect("reading the moved override rows works");
    assert_eq!(
        overrides,
        vec![
            ("genre".to_string(), None),
            ("title".to_string(), Some("My Title".to_string())),
        ],
        "the user's overrides moved with the track"
    );

    let moved = store
        .get_track(&TrackId(new_a.to_string()))
        .unwrap()
        .expect("the relocated track");
    assert_eq!(
        moved.metadata.title.as_deref(),
        Some("My Title"),
        "the edit still applies at the new path"
    );
    assert_eq!(moved.metadata.genre, None, "the clear still applies");
}
