//! Store-level tests for duplicate resolution: ignored pair persistence,
//! restore, and the Track removal cascade.

use super::*;

fn seeded_track(path: &str, title: &str) -> Track {
    Track::fresh_scan(
        TrackId::from_path(std::path::Path::new(path)),
        std::path::PathBuf::from(path),
        TrackMetadata {
            title: Some(title.to_string()),
            artist: Some("Artist".to_string()),
            album: Some("Album".to_string()),
            ..TrackMetadata::default()
        },
        None,
        None,
        None,
        None,
    )
}

fn open_seeded() -> (tempfile::TempDir, SqliteStore) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("riff.sqlite3");
    let (changes_tx, _changes_rx) = crossbeam_channel::unbounded::<StoreChanged>();
    let mut store = SqliteStore::open_and_migrate(&db_path, changes_tx).unwrap();
    store
        .apply_scan_batch(&[
            seeded_track("/music/a.flac", "A"),
            seeded_track("/music/b.flac", "B"),
        ])
        .expect("tracks seed");
    (dir, store)
}

#[test]
fn ignored_pairs_persist_restore_and_cascade_with_the_track() {
    let (_dir, mut store) = open_seeded();
    let pairs = vec![(
        TrackId("/music/a.flac".to_string()),
        TrackId("/music/b.flac".to_string()),
    )];

    assert_eq!(store.ignore_duplicate_pairs(&pairs).expect("ignore"), 1);
    assert_eq!(
        store.duplicate_ignores().expect("list ignores"),
        pairs,
        "the pair round-trips in path order"
    );
    assert_eq!(
        store.ignore_duplicate_pairs(&pairs).expect("repeat ignore"),
        0,
        "a repeated ignore is a no-op"
    );
    assert_eq!(store.restore_duplicate_pairs(&pairs).expect("restore"), 1);
    assert_eq!(
        store.duplicate_ignores().expect("list"),
        [] as [(riff_library::domain::TrackId, riff_library::domain::TrackId); 0]
    );

    store.ignore_duplicate_pairs(&pairs).expect("re-ignore");
    assert_eq!(
        store
            .remove_tracks(&[TrackId("/music/a.flac".to_string())])
            .expect("remove one"),
        1
    );
    assert!(
        store
            .get_track(&TrackId("/music/a.flac".to_string()))
            .unwrap()
            .is_none(),
        "the removed Track leaves the collection"
    );
    assert!(
        store.duplicate_ignores().expect("list").is_empty(),
        "removing a Track cascades its ignore pair"
    );
    assert_eq!(
        store
            .remove_tracks(&[TrackId("/missing.flac".to_string())])
            .expect("unknown removal"),
        0
    );
}
