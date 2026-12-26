//! Production duplicate detection over the real `SQLite` Application Store
//! and the committed Gate 0 corpus: matching recall, atomic commits and
//! resume, maximal-clique grouping, and the two-generation Duplicate Tracks
//! projection through `SessionViews`.

#[cfg(test)]
mod tests {
    use riff_backend::app::duplicate_detection::{
        MATCH_BATCH_SIZE, MatchReport, match_pending_observed,
    };
    use riff_backend::app::fingerprint_pass::{FingerprintPass, SourceStamp, SourceStampFn};
    use riff_backend::app::projection::DEFAULT_ALGORITHM_VERSION;
    use riff_backend::app::store::{
        DuplicateEdge, FingerprintMutationStore, FingerprintQueryStore, LibraryMutationStore,
        LibraryQueryStore, StoreChanged, StoreMaintenance,
    };
    use riff_backend::app::traits::AudioFingerprinter;
    use riff_backend::app::views::{
        DuplicateCoverage, DuplicateGroupView, DuplicateScope, SessionViews,
    };
    use riff_infra::audio::ChromaprintFingerprinter;
    use riff_infra::audio::fingerprinter::CURRENT_ALGORITHM_VERSION;
    use riff_infra::store::SqliteStore;
    use riff_library::app::decode_lane::DecodeLane;
    use riff_persistence::fingerprint::{FingerprintStatus, FingerprintWrite};
    use riff_persistence::track::{Track, TrackId, TrackMetadata};
    use serde_json::Value;
    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    fn corpus_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/duplicate-detection")
    }

    fn open_store(db_path: &Path) -> SqliteStore {
        let (changes_tx, changes_rx) = crossbeam_channel::unbounded::<StoreChanged>();
        let store = SqliteStore::open_and_migrate(db_path, changes_tx).expect("open store");
        drop(changes_rx);
        store
    }

    fn fresh_store() -> (tempfile::TempDir, SqliteStore) {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = open_store(&dir.path().join("riff.sqlite3"));
        (dir, store)
    }

    /// One corpus Track inserted into the store as a `tracks` row at `path`.
    fn seed_track(store: &mut SqliteStore, path: &Path, title: &str) {
        let metadata = TrackMetadata {
            title: Some(title.to_string()),
            artist: Some("Corpus Artist".to_string()),
            ..TrackMetadata::default()
        };
        let track = Track::fresh_scan(
            TrackId::from_path(path),
            path.to_path_buf(),
            metadata,
            Some(Duration::from_secs(15)),
            Some(44_100),
            Some(2),
            None,
        );
        store.apply_scan_batch(&[track]).expect("seed scan batch");
    }

    /// Fingerprint a corpus file and commit it as a ready, unmatched row.
    fn seed_fingerprint(
        store: &mut SqliteStore,
        fingerprinter: &ChromaprintFingerprinter,
        source: &Path,
        path: &Path,
    ) {
        let riff_backend::app::traits::FingerprintOutcome::Ready(fp) = fingerprinter
            .fingerprint_track(source)
            .expect("fingerprint corpus file")
        else {
            panic!("corpus file {} is not ready", source.display());
        };
        let write = FingerprintWrite {
            path: TrackId::from_path(path),
            algorithm_version: CURRENT_ALGORITHM_VERSION,
            duration_nanos: Some(fp.duration.as_nanos().try_into().unwrap_or(i64::MAX)),
            source_len: 1,
            source_mtime_nanos: Some(1),
            status: FingerprintStatus::Ready,
            fingerprint: Some(fp.compressed),
            error: None,
        };
        store
            .apply_fingerprint_batch(&[write])
            .expect("seed fingerprint");
    }

    fn seeded_sequence(len: usize, seed: u64) -> Vec<u32> {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 32) as u32
            })
            .collect()
    }

    /// Commit a ready, unmatched fingerprint row with pre-built compressed
    /// bytes.
    fn seed_raw_blob(store: &mut SqliteStore, path: &Path, blob: Vec<u8>) {
        let write = FingerprintWrite {
            path: TrackId::from_path(path),
            algorithm_version: CURRENT_ALGORITHM_VERSION,
            duration_nanos: Some(15_000_000_000),
            source_len: 1,
            source_mtime_nanos: Some(1),
            status: FingerprintStatus::Ready,
            fingerprint: Some(blob),
            error: None,
        };
        store
            .apply_fingerprint_batch(&[write])
            .expect("seed raw blob");
    }

    fn manifest_files() -> Vec<(String, String, String)> {
        let manifest: Value = serde_json::from_str(
            &std::fs::read_to_string(corpus_dir().join("manifest.json")).expect("manifest"),
        )
        .expect("manifest json");
        manifest["files"]
            .as_array()
            .expect("files")
            .iter()
            .map(|file| {
                (
                    file["id"].as_str().unwrap().to_string(),
                    file["path"].as_str().unwrap().to_string(),
                    file["analysis_status"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    fn labels() -> Vec<(String, String, bool)> {
        let labels: Value = serde_json::from_str(
            &std::fs::read_to_string(corpus_dir().join("labels.json")).expect("labels"),
        )
        .expect("labels json");
        labels["pairs"]
            .as_array()
            .expect("pairs")
            .iter()
            .map(|pair| {
                (
                    pair["a"].as_str().unwrap().to_string(),
                    pair["b"].as_str().unwrap().to_string(),
                    pair["duplicate"].as_bool().unwrap(),
                )
            })
            .collect()
    }

    fn views_over(store: &SqliteStore) -> SessionViews {
        let mut views = SessionViews::new(
            Box::new(store.clone()),
            Box::new(store.clone()),
            Box::new(store.clone()),
            Box::new(store.clone()),
        );
        views.set_fingerprint_algorithm_version(CURRENT_ALGORITHM_VERSION);
        views
    }

    #[test]
    fn production_matching_reproduces_the_corpus_labels_and_candidate_recall() {
        let (_dir, mut store) = fresh_store();
        let fingerprinter = ChromaprintFingerprinter::new();
        let music = PathBuf::from("C:/music");
        let mut path_to_id: HashMap<TrackId, String> = HashMap::new();
        for (id, rel, status) in manifest_files() {
            let dest = music.join(format!(
                "{id}.{}",
                Path::new(&rel).extension().unwrap().to_str().unwrap()
            ));
            seed_track(&mut store, &dest, &id);
            let track_id = TrackId::from_path(&dest);
            path_to_id.insert(track_id.clone(), id);
            if status == "ready" {
                seed_fingerprint(&mut store, &fingerprinter, &corpus_dir().join(&rel), &dest);
            } else {
                let (typed, error) = if status == "too_short" {
                    (FingerprintStatus::TooShort, None)
                } else {
                    (
                        FingerprintStatus::Unreadable,
                        Some("unreadable".to_string()),
                    )
                };
                store
                    .apply_fingerprint_batch(&[FingerprintWrite {
                        path: track_id,
                        algorithm_version: CURRENT_ALGORITHM_VERSION,
                        duration_nanos: None,
                        source_len: 1,
                        source_mtime_nanos: Some(1),
                        status: typed,
                        fingerprint: None,
                        error,
                    }])
                    .expect("seed non-ready row");
            }
        }

        // Candidate recall: observe every proposed pair through the same
        // streaming production path that verifies and commits them.
        let mut candidates: HashSet<(String, String)> = HashSet::new();
        let mut seen: Vec<(TrackId, TrackId)> = Vec::new();
        let report: MatchReport = {
            let mut mutations = store.clone();
            let cancel = AtomicBool::new(false);
            match_pending_observed(
                &fingerprinter,
                &store.clone(),
                &mut mutations,
                CURRENT_ALGORITHM_VERSION,
                &cancel,
                &mut |_, _| {},
                &mut |a, b| seen.push((a.clone(), b.clone())),
            )
        };
        for (a, b) in seen {
            let (Some(ia), Some(ib)) = (path_to_id.get(&a), path_to_id.get(&b)) else {
                continue;
            };
            let key = if ia <= ib {
                (ia.clone(), ib.clone())
            } else {
                (ib.clone(), ia.clone())
            };
            candidates.insert(key);
        }
        assert_eq!(
            report.failed, 0,
            "matching had no failures: {:?}",
            report.first_failure
        );
        assert_eq!(report.matched, 8, "eight ready Tracks are matched");
        assert_eq!(
            report.edges_committed, 10,
            "the five main variants form 10 pairs"
        );

        // Every labeled duplicate pair is a blocking candidate.
        for (a, b, duplicate) in labels() {
            let key = if a <= b {
                (a.clone(), b.clone())
            } else {
                (b.clone(), a.clone())
            };
            if duplicate {
                assert!(
                    candidates.contains(&key),
                    "labeled duplicate pair {a}/{b} must be a candidate"
                );
            }
        }
        assert_eq!(
            candidates.len(),
            10,
            "only the labeled duplicates are candidates"
        );

        // Stored edges match the labels exactly: 10 true pairs, 0 false.
        let edges = store.duplicate_edges().expect("edges");
        let stored: HashSet<(String, String)> = edges
            .iter()
            .map(|edge| {
                (
                    path_to_id[&edge.track_a].clone(),
                    path_to_id[&edge.track_b].clone(),
                )
            })
            .collect();
        let expected: HashSet<(String, String)> = labels()
            .into_iter()
            .filter(|(_, _, duplicate)| *duplicate)
            .map(|(a, b, _)| if a <= b { (a, b) } else { (b, a) })
            .collect();
        assert_eq!(stored, expected, "verified edges match the labels exactly");

        // Projection: one 5-copy group; pending/too_short/unreadable excluded.
        let mut views = views_over(&store);
        let groups = views.duplicate_groups(&DuplicateScope::All);
        assert_eq!(groups.len(), 1, "one verified group");
        let group: &DuplicateGroupView = &groups[0];
        assert_eq!(group.copy_count(), 5);
        assert!(group.confidence >= 0.5);
        assert!(group.overlap_ratio >= 0.5);
        let coverage = views.duplicate_coverage(&DuplicateScope::All);
        assert_eq!(
            coverage,
            DuplicateCoverage {
                total: 10,
                analyzed: 9,
                matched: 8,
                pending_fingerprint: 0,
                pending_match: 0,
                too_short: 1,
                failed: 1,
            }
        );
        assert!(coverage.is_complete());
    }

    #[test]
    fn a_full_pass_fingerprints_and_matches_a_real_store_library() {
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("riff.sqlite3");
        let music = dir.path().join("music");
        std::fs::create_dir_all(&music).unwrap();
        let corpus = corpus_dir().join("audio");
        let files = [
            "main.flac",
            "main_mp3_320.mp3",
            "live.flac",
            "too_short.flac",
        ];
        let mut store = open_store(&db_path);
        for name in files {
            let dest = music.join(name);
            std::fs::copy(corpus.join(name), &dest).expect("copy corpus fixture");
            seed_track(&mut store, &dest, name);
        }
        // Use the real file stamp so a second pass sees the files unchanged.
        let stamp: SourceStampFn = Box::new(|path| {
            let metadata = std::fs::metadata(path).map_err(|e| {
                riff_library::app::errors::LibraryError::Io(format!("{}: {e}", path.display()))
            })?;
            Ok(SourceStamp {
                source_len: i64::try_from(metadata.len()).unwrap_or(i64::MAX),
                source_mtime_nanos: metadata
                    .modified()
                    .ok()
                    .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                    .and_then(|d| i64::try_from(d.as_nanos()).ok()),
            })
        });
        let mut pass = FingerprintPass::new(
            Box::new(ChromaprintFingerprinter::new()),
            Box::new(store.clone()),
            Box::new(store.clone()),
            Box::new(store.clone()),
            CURRENT_ALGORITHM_VERSION,
            stamp,
            DecodeLane::new(),
            std::sync::Arc::new(riff_library::test_support::AlwaysAvailable),
        );

        let report = pass.run(&AtomicBool::new(false), |_, _| {});
        assert_eq!(report.fingerprinted, 4);
        assert_eq!(report.ready, 3);
        assert_eq!(report.too_short, 1);
        assert_eq!(report.failed, 0);
        assert_eq!(report.matched, 3);
        assert_eq!(report.edges_committed, 1);
        assert_eq!(report.match_pending, 0);
        assert!(!report.cancelled);

        let mut views = views_over(&store);
        let groups = views.duplicate_groups(&DuplicateScope::All);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].copy_count(), 2);
        let coverage = views.duplicate_coverage(&DuplicateScope::All);
        assert_eq!(coverage.total, 4);
        assert_eq!(
            coverage.analyzed, 4,
            "the too-short clip counts as analyzed coverage"
        );
        assert_eq!(coverage.matched, 3);
        assert_eq!(coverage.too_short, 1);
        assert_eq!(coverage.pending(), 0);

        // Second pass: nothing decoded, nothing pending, all skipped.
        let second = pass.run(&AtomicBool::new(false), |_, _| {});
        assert_eq!(second.fingerprinted, 0);
        assert_eq!(second.skipped, 4);
        assert_eq!(second.match_pending, 0);
        assert_eq!(second.matched, 0);
    }

    #[test]
    fn an_interrupted_match_resumes_from_matched_zero_without_stale_groups() {
        let (_dir, mut store) = fresh_store();
        let fingerprinter = ChromaprintFingerprinter::new();
        let corpus = corpus_dir().join("audio");
        let music = PathBuf::from("C:/music");
        // Seed the five main variants plus eight unrelated live/unrelated
        // copies in distinct paths so cancellation lands mid-pass.
        let mut sources: Vec<(Option<&str>, String)> = vec![
            (Some("main.flac"), "main_a".to_string()),
            (Some("main_mp3_320.mp3"), "main_b".to_string()),
            (Some("main_mp3_128.mp3"), "main_c".to_string()),
            (Some("main_aac.m4a"), "main_d".to_string()),
            (Some("main_master.flac"), "main_e".to_string()),
        ];
        for i in 0..8 {
            sources.push((None, format!("other_{i}")));
        }
        for (i, (source, stem)) in sources.iter().enumerate() {
            let dest = music.join(format!("{stem}.flac"));
            seed_track(&mut store, &dest, stem);
            match source {
                Some(source) => {
                    seed_fingerprint(&mut store, &fingerprinter, &corpus.join(source), &dest);
                }
                None => {
                    let raw = seeded_sequence(140, 1000 + i as u64);
                    let blob = fingerprinter.compress_fingerprint(&raw).expect("compress");
                    seed_raw_blob(&mut store, &dest, blob);
                }
            }
        }

        // Cancel after the first batch of matched Tracks commits.
        let cancel = AtomicBool::new(false);
        let report = {
            let mut mutations = store.clone();
            match_pending_observed(
                &fingerprinter,
                &store.clone(),
                &mut mutations,
                CURRENT_ALGORITHM_VERSION,
                &cancel,
                &mut |done, _| {
                    if done >= MATCH_BATCH_SIZE {
                        cancel.store(true, Ordering::Relaxed);
                    }
                },
                &mut |_, _| {},
            )
        };
        assert!(report.cancelled, "the run stops at the cancel boundary");
        assert_eq!(
            report.matched, 0,
            "no pending Track is marked matched before the scan completes"
        );
        assert_eq!(report.edges_committed, 0);
        assert_eq!(report.pending_remaining, sources.len());
        assert_eq!(report.failed, 0);

        // The interrupted state shows no stale group: every pending Track
        // stays matched = 0 and no edge was committed.
        let pending_rows = store
            .all_fingerprint_metadata()
            .expect("metadata")
            .into_iter()
            .filter(|row| !row.matched)
            .count();
        assert_eq!(pending_rows, report.pending_remaining);
        let mut views = views_over(&store);
        let coverage = views.duplicate_coverage(&DuplicateScope::All);
        assert_eq!(coverage.pending_match, report.pending_remaining);
        assert_eq!(coverage.matched, 0);
        let groups_mid = views.duplicate_groups(&DuplicateScope::All);
        assert!(
            groups_mid.is_empty(),
            "no verified group is visible mid-run"
        );
        for group in groups_mid.iter() {
            for track in group.tracks.iter() {
                let record = store
                    .fingerprint_record(&track.id)
                    .expect("record")
                    .expect("row");
                assert!(
                    record.matched,
                    "no pending Track appears in a verified group"
                );
            }
        }

        // Resume: run matching again; the pending rows complete and the
        // 5-copy group appears.
        let resumed = {
            let mut mutations = store.clone();
            match_pending_observed(
                &fingerprinter,
                &store.clone(),
                &mut mutations,
                CURRENT_ALGORITHM_VERSION,
                &AtomicBool::new(false),
                &mut |_, _| {},
                &mut |_, _| {},
            )
        };
        assert!(!resumed.cancelled);
        assert_eq!(resumed.pending_remaining, 0);
        assert_eq!(resumed.failed, 0);
        let coverage = views.duplicate_coverage(&DuplicateScope::All);
        assert_eq!(coverage.pending_match, 0);
        assert_eq!(coverage.matched, sources.len());
        let groups = views.duplicate_groups(&DuplicateScope::All);
        assert_eq!(groups.len(), 1, "the five main variants form one group");
        assert_eq!(groups[0].copy_count(), 5);
    }

    #[test]
    fn duplicate_projection_observes_both_generations_and_scopes_by_folder_tree() {
        let (_dir, mut store) = fresh_store();
        let fingerprinter = ChromaprintFingerprinter::new();
        let corpus = corpus_dir().join("audio");
        // Root `C:/music` holds two main variants; root `C:/music2` holds one
        // more main variant (the sibling-prefix trap: `music` must not
        // include `music2`).
        let paths = [
            (PathBuf::from("C:/music/a.flac"), "main.flac", "Title A"),
            (
                PathBuf::from("C:/music/sub/b.flac"),
                "main_mp3_320.mp3",
                "Title B",
            ),
            (
                PathBuf::from("C:/music2/c.flac"),
                "main_mp3_128.mp3",
                "Title C",
            ),
            (
                PathBuf::from("C:/music/live.flac"),
                "live.flac",
                "Title Live",
            ),
        ];
        for (path, source, title) in &paths {
            seed_track(&mut store, path, title);
            seed_fingerprint(&mut store, &fingerprinter, &corpus.join(source), path);
        }
        {
            let mut mutations = store.clone();
            let report = match_pending_observed(
                &fingerprinter,
                &store.clone(),
                &mut mutations,
                CURRENT_ALGORITHM_VERSION,
                &AtomicBool::new(false),
                &mut |_, _| {},
                &mut |_, _| {},
            );
            assert_eq!(report.failed, 0);
        }
        let mut views = views_over(&store);

        // All folders: one 3-copy group; coverage total 4, analyzed 4.
        let all = views.duplicate_groups(&DuplicateScope::All);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].copy_count(), 3);
        assert_eq!(
            all[0].title, "Title A",
            "first Track by path names the group"
        );
        assert_eq!(views.duplicate_coverage(&DuplicateScope::All).total, 4);

        // Root `C:/music`: only the group whose every Track is under it — the
        // 3-copy group spans into `C:/music2` so it does not appear.
        let music = DuplicateScope::Root(PathBuf::from("C:/music"));
        assert!(
            views.duplicate_groups(&music).is_empty(),
            "a group spanning two roots appears only under All folders"
        );
        let coverage = views.duplicate_coverage(&music);
        assert_eq!(coverage.total, 3, "music2 is a sibling, not under music");
        assert_eq!(coverage.analyzed, 3);

        // Root `C:/music2`: its single Track is not a group.
        let music2 = DuplicateScope::Root(PathBuf::from("C:/music2"));
        assert!(views.duplicate_groups(&music2).is_empty());
        assert_eq!(views.duplicate_coverage(&music2).total, 1);

        // Library generation moves (a new Track lands): coverage total moves
        // even though the fingerprint generation did not.
        let new_path = PathBuf::from("C:/music/new.flac");
        seed_track(&mut store, &new_path, "New");
        let coverage = views.duplicate_coverage(&DuplicateScope::All);
        assert_eq!(coverage.total, 5);
        assert_eq!(coverage.pending_fingerprint, 1);
        assert!(!coverage.is_complete());

        // Fingerprint generation moves (the new Track fingerprints and
        // matches as a copy): the projection refreshes and the group grows.
        seed_fingerprint(
            &mut store,
            &fingerprinter,
            &corpus.join("main_master.flac"),
            &new_path,
        );
        let mut mutations = store.clone();
        match_pending_observed(
            &fingerprinter,
            &store.clone(),
            &mut mutations,
            CURRENT_ALGORITHM_VERSION,
            &AtomicBool::new(false),
            &mut |_, _| {},
            &mut |_, _| {},
        );
        let all = views.duplicate_groups(&DuplicateScope::All);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].copy_count(), 4);
        let coverage = views.duplicate_coverage(&DuplicateScope::All);
        assert_eq!(coverage.total, 5);
        assert_eq!(coverage.matched, 5);
        assert_eq!(coverage.pending(), 0);
    }

    #[test]
    fn the_duplicate_projection_never_reads_fingerprint_blobs() {
        use riff_persistence::test_support::{StubFingerprintQueryStore, StubLibraryQueryStore};
        let music = PathBuf::from("C:/music");
        let a = music.join("a.flac");
        let b = music.join("b.flac");
        let id_a = TrackId::from_path(&a);
        let id_b = TrackId::from_path(&b);
        let metadata = vec![
            riff_persistence::fingerprint::FingerprintMetadata {
                path: id_a.clone(),
                algorithm_version: DEFAULT_ALGORITHM_VERSION,
                duration_nanos: Some(15_000_000_000),
                source_len: 1,
                source_mtime_nanos: Some(1),
                status: FingerprintStatus::Ready,
                error: None,
                matched: true,
                computed_at_nanos: 1,
            },
            riff_persistence::fingerprint::FingerprintMetadata {
                path: id_b.clone(),
                algorithm_version: DEFAULT_ALGORITHM_VERSION,
                duration_nanos: Some(15_000_000_000),
                source_len: 1,
                source_mtime_nanos: Some(1),
                status: FingerprintStatus::Ready,
                error: None,
                matched: true,
                computed_at_nanos: 1,
            },
        ];
        let edge = DuplicateEdge {
            track_a: id_a.clone(),
            track_b: id_b.clone(),
            confidence: 0.9,
            overlap_ratio: 1.0,
        };
        let fingerprint_store = StubFingerprintQueryStore::empty()
            .with_metadata(metadata)
            .with_edges(vec![edge])
            .with_blob(id_a.clone(), vec![0xAB; 4096])
            .with_blob(id_b.clone(), vec![0xCD; 4096]);
        let blob_reads = fingerprint_store.blob_reads();

        let tracks: Vec<Track> = [(&id_a, &a), (&id_b, &b)]
            .into_iter()
            .map(|(id, path)| {
                Track::fresh_scan(
                    id.clone(),
                    path.clone(),
                    TrackMetadata {
                        title: Some("Song".to_string()),
                        artist: Some("Artist".to_string()),
                        ..TrackMetadata::default()
                    },
                    Some(Duration::from_secs(15)),
                    None,
                    None,
                    None,
                )
            })
            .collect();
        let ids = vec![id_a.clone(), id_b.clone()];
        let library = StubLibraryQueryStore::new({
            let tracks = tracks.clone();
            move |id| tracks.iter().find(|track| &track.id == id).cloned()
        })
        .with_all_track_ids(move || ids.clone())
        .with_folder_tree_ids({
            let tracks = tracks.clone();
            move |folder| {
                tracks
                    .iter()
                    .filter(|track| track.file_path.starts_with(folder))
                    .map(|track| track.id.clone())
                    .collect()
            }
        });
        let mut views = SessionViews::new(
            Box::new(library),
            Box::new(crate::mocks::MockPlaylistStore::default()),
            Box::new(fingerprint_store),
            Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
        );
        let groups = views.duplicate_groups(&DuplicateScope::All);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].copy_count(), 2);
        let coverage = views.duplicate_coverage(&DuplicateScope::All);
        assert_eq!(coverage.analyzed, 2);
        assert_eq!(
            blob_reads.load(Ordering::Relaxed),
            0,
            "the duplicate projection must never read fingerprint BLOBs"
        );
    }

    #[test]
    fn removing_a_library_path_refreshes_the_core_snapshot_across_a_rescan() {
        let (_dir, mut store) = fresh_store();
        let fingerprinter = ChromaprintFingerprinter::new();
        let raw = seeded_sequence(140, 41);
        let blob = fingerprinter.compress_fingerprint(&raw).expect("compress");
        let root_a = PathBuf::from("C:/music/a");
        let root_b = PathBuf::from("C:/music/b");
        let a_paths = [root_a.join("a1.flac"), root_a.join("a2.flac")];
        let b_paths = [root_b.join("b1.flac"), root_b.join("b2.flac")];
        for path in a_paths.iter().chain(b_paths.iter()) {
            seed_track(&mut store, path, "Song");
            seed_raw_blob(&mut store, path, blob.clone());
        }
        let mut mutations = store.clone();
        let report = match_pending_observed(
            &fingerprinter,
            &store.clone(),
            &mut mutations,
            CURRENT_ALGORITHM_VERSION,
            &AtomicBool::new(false),
            &mut |_, _| {},
            &mut |_, _| {},
        );
        assert_eq!(report.failed, 0, "{:?}", report.first_failure);
        assert_eq!(report.verified_pairs, 6, "four copies form a clique");

        let mut views = views_over(&store);
        let all = views.duplicate_groups(&DuplicateScope::All);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].copy_count(), 4);
        let coverage = views.duplicate_coverage(&DuplicateScope::All);
        assert_eq!(coverage.total, 4);
        assert_eq!(coverage.analyzed, 4);
        assert_eq!(coverage.matched, 4);

        // Removing the root deletes its Tracks and cascades their fingerprint
        // rows and edges through the foreign keys; only the Library
        // generation moves.
        let fingerprint_before = store.fingerprint_generation().current();
        assert_eq!(
            store.remove_library_path(&root_a).expect("remove root a"),
            2
        );
        assert_eq!(
            store.fingerprint_generation().current(),
            fingerprint_before,
            "the cascade bumps only the Library generation"
        );
        let remaining = views.duplicate_groups(&DuplicateScope::All);
        assert_eq!(
            remaining.len(),
            1,
            "the surviving sibling copies still form their group"
        );
        assert_eq!(remaining[0].copy_count(), 2);
        let coverage = views.duplicate_coverage(&DuplicateScope::All);
        assert_eq!(coverage.total, 2);
        assert_eq!(coverage.analyzed, 2);
        assert_eq!(coverage.matched, 2);

        // Re-scanning the same paths adds the Tracks without fingerprints:
        // the projection must not resurrect the old clique or coverage.
        for path in &a_paths {
            seed_track(&mut store, path, "Song");
        }
        assert!(
            views.duplicate_groups(&DuplicateScope::All).len() == 1
                && views.duplicate_groups(&DuplicateScope::All)[0].copy_count() == 2,
            "a rescan shows no stale four-copy group before re-fingerprinting"
        );
        let coverage = views.duplicate_coverage(&DuplicateScope::All);
        assert_eq!(
            coverage,
            DuplicateCoverage {
                total: 4,
                analyzed: 2,
                matched: 2,
                pending_fingerprint: 2,
                pending_match: 0,
                too_short: 0,
                failed: 0,
            }
        );

        // Re-fingerprinting and matching the rescanned Tracks restores the
        // four-copy clique through a clean second match.
        for path in &a_paths {
            seed_raw_blob(&mut store, path, blob.clone());
        }
        let mut mutations = store.clone();
        let report = match_pending_observed(
            &fingerprinter,
            &store.clone(),
            &mut mutations,
            CURRENT_ALGORITHM_VERSION,
            &AtomicBool::new(false),
            &mut |_, _| {},
            &mut |_, _| {},
        );
        assert_eq!(report.failed, 0, "{:?}", report.first_failure);
        let all = views.duplicate_groups(&DuplicateScope::All);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].copy_count(), 4);
        assert_eq!(views.duplicate_coverage(&DuplicateScope::All).matched, 4);
    }

    #[test]
    fn clear_library_refreshes_the_core_snapshot_before_a_rescan() {
        let (_dir, mut store) = fresh_store();
        let fingerprinter = ChromaprintFingerprinter::new();
        let raw = seeded_sequence(140, 42);
        let blob = fingerprinter.compress_fingerprint(&raw).expect("compress");
        let paths = [
            PathBuf::from("C:/music/a/a1.flac"),
            PathBuf::from("C:/music/b/b1.flac"),
        ];
        for path in &paths {
            seed_track(&mut store, path, "Song");
            seed_raw_blob(&mut store, path, blob.clone());
        }
        let mut mutations = store.clone();
        match_pending_observed(
            &fingerprinter,
            &store.clone(),
            &mut mutations,
            CURRENT_ALGORITHM_VERSION,
            &AtomicBool::new(false),
            &mut |_, _| {},
            &mut |_, _| {},
        );
        let mut views = views_over(&store);
        assert_eq!(views.duplicate_groups(&DuplicateScope::All).len(), 1);

        assert_eq!(store.clear_library().expect("clear library"), 2);
        assert!(views.duplicate_groups(&DuplicateScope::All).is_empty());
        let coverage = views.duplicate_coverage(&DuplicateScope::All);
        assert_eq!(coverage.total, 0);
        assert_eq!(coverage.analyzed, 0);

        for path in &paths {
            seed_track(&mut store, path, "Song");
        }
        assert!(
            views.duplicate_groups(&DuplicateScope::All).is_empty(),
            "the rescan has no fingerprints and must not show the cleared group"
        );
        let coverage = views.duplicate_coverage(&DuplicateScope::All);
        assert_eq!(coverage.total, 2);
        assert_eq!(coverage.analyzed, 0);
        assert_eq!(coverage.pending_fingerprint, 2);
        assert_eq!(coverage.pending(), 2);
    }

    #[test]
    fn cancel_before_a_later_matched_partner_keeps_the_pending_track_pending() {
        let (_dir, mut store) = fresh_store();
        let fingerprinter = ChromaprintFingerprinter::new();
        let raw = seeded_sequence(140, 51);
        let blob = fingerprinter.compress_fingerprint(&raw).expect("compress");
        let p_path = PathBuf::from("C:/music/a_pending.flac");
        let q_path = PathBuf::from("C:/music/b_matched.flac");
        seed_track(&mut store, &p_path, "Song");
        seed_track(&mut store, &q_path, "Song");
        seed_raw_blob(&mut store, &p_path, blob.clone());
        seed_raw_blob(&mut store, &q_path, blob);
        // Q already finished matching; P still sorts before it and can only
        // be paired when Q's later scan position proposes the pair.
        store
            .apply_match_batch(&[], &[TrackId::from_path(&q_path)])
            .expect("mark Q matched");

        let cancel = AtomicBool::new(false);
        let report = {
            let mut mutations = store.clone();
            match_pending_observed(
                &fingerprinter,
                &store.clone(),
                &mut mutations,
                CURRENT_ALGORITHM_VERSION,
                &cancel,
                &mut |done, _| {
                    if done == 1 {
                        cancel.store(true, Ordering::Relaxed);
                    }
                },
                &mut |_, _| {},
            )
        };
        assert!(report.cancelled);
        assert_eq!(report.matched, 0);
        assert_eq!(report.edges_committed, 0);
        assert_eq!(report.pending_remaining, 1);
        assert!(store.duplicate_edges().expect("edges").is_empty());
        assert!(
            !store
                .fingerprint_metadata(&TrackId::from_path(&p_path))
                .expect("metadata")
                .expect("row")
                .matched,
            "P stays pending instead of being marked matched without its later partner"
        );

        let resumed = {
            let mut mutations = store.clone();
            match_pending_observed(
                &fingerprinter,
                &store.clone(),
                &mut mutations,
                CURRENT_ALGORITHM_VERSION,
                &AtomicBool::new(false),
                &mut |_, _| {},
                &mut |_, _| {},
            )
        };
        assert!(!resumed.cancelled);
        assert_eq!(resumed.failed, 0, "{:?}", resumed.first_failure);
        assert_eq!(resumed.matched, 1);
        assert_eq!(resumed.verified_pairs, 1);
        assert_eq!(resumed.edges_committed, 1);
        assert_eq!(resumed.pending_remaining, 0);
        let edges = store.duplicate_edges().expect("edges");
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].track_a, TrackId::from_path(&p_path));
        assert_eq!(edges[0].track_b, TrackId::from_path(&q_path));
        let mut views = views_over(&store);
        assert_eq!(views.duplicate_groups(&DuplicateScope::All).len(), 1);
        assert_eq!(views.duplicate_coverage(&DuplicateScope::All).matched, 2);
    }

    #[test]
    fn a_too_short_only_library_reports_complete_coverage() {
        let (_dir, mut store) = fresh_store();
        let path = PathBuf::from("C:/music/short.flac");
        seed_track(&mut store, &path, "Short");
        store
            .apply_fingerprint_batch(&[FingerprintWrite {
                path: TrackId::from_path(&path),
                algorithm_version: CURRENT_ALGORITHM_VERSION,
                duration_nanos: None,
                source_len: 1,
                source_mtime_nanos: Some(1),
                status: FingerprintStatus::TooShort,
                fingerprint: None,
                error: None,
            }])
            .expect("seed too-short row");
        let mut views = views_over(&store);
        assert!(views.duplicate_groups(&DuplicateScope::All).is_empty());
        let coverage = views.duplicate_coverage(&DuplicateScope::All);
        assert_eq!(
            coverage,
            DuplicateCoverage {
                total: 1,
                analyzed: 1,
                matched: 0,
                pending_fingerprint: 0,
                pending_match: 0,
                too_short: 1,
                failed: 0,
            }
        );
        assert!(coverage.is_complete());
        assert!(!coverage.is_untouched());
    }

    #[test]
    fn match_batches_commit_edges_and_matched_flags_together() {
        let (_dir, mut store) = fresh_store();
        let fingerprinter = ChromaprintFingerprinter::new();
        let corpus = corpus_dir().join("audio");
        let a = PathBuf::from("C:/music/a.flac");
        let b = PathBuf::from("C:/music/b.flac");
        seed_track(&mut store, &a, "A");
        seed_track(&mut store, &b, "B");
        seed_fingerprint(&mut store, &fingerprinter, &corpus.join("main.flac"), &a);
        seed_fingerprint(&mut store, &fingerprinter, &corpus.join("main.flac"), &b);

        // An invalid matched path (no ready row) refuses the whole batch:
        // neither the edge nor the valid path's matched flag lands.
        let edge = DuplicateEdge {
            track_a: TrackId::from_path(&a),
            track_b: TrackId::from_path(&b),
            confidence: 1.0,
            overlap_ratio: 1.0,
        };
        let bogus = TrackId("C:/music/missing.flac".to_string());
        let refused = store.apply_match_batch(
            std::slice::from_ref(&edge),
            &[TrackId::from_path(&a), bogus],
        );
        assert!(refused.is_err(), "a missing endpoint refuses the batch");
        assert!(store.duplicate_edges().expect("edges").is_empty());
        let row = store
            .fingerprint_metadata(&TrackId::from_path(&a))
            .expect("metadata")
            .expect("row");
        assert!(!row.matched, "a refused batch leaves matched = 0");

        // A valid batch commits both halves together and bumps generation.
        let before = store.fingerprint_generation().current();
        let committed = store
            .apply_match_batch(
                std::slice::from_ref(&edge),
                &[TrackId::from_path(&a), TrackId::from_path(&b)],
            )
            .expect("valid batch");
        assert_eq!(committed, 1);
        assert_eq!(store.fingerprint_generation().current(), before + 1);
        assert_eq!(store.duplicate_edges().expect("edges").len(), 1);
        for path in [&a, &b] {
            let row = store
                .fingerprint_metadata(&TrackId::from_path(path))
                .expect("metadata")
                .expect("row");
            assert!(row.matched);
        }
    }

    #[test]
    fn matching_a_real_store_with_many_ready_rows_streams_beyond_one_page() {
        // Exercise more ready rows than one page so keyset pagination and
        // cross-page duplicate pairs are covered on the real store.
        let (_dir, mut store) = fresh_store();
        let fingerprinter = ChromaprintFingerprinter::new();
        let count = riff_backend::app::duplicate_detection::MATCH_PAGE_SIZE + 5;
        let mut writes = Vec::with_capacity(count);
        let mut tracks = Vec::with_capacity(count);
        let copy_raw = seeded_sequence(140, 7);
        let copy_blob = fingerprinter
            .compress_fingerprint(&copy_raw)
            .expect("compress");
        for i in 0..count {
            let path = PathBuf::from(format!("C:/music/track_{i:04}.flac"));
            let id = TrackId::from_path(&path);
            tracks.push(Track::fresh_scan(
                id.clone(),
                path,
                TrackMetadata::default(),
                Some(Duration::from_secs(15)),
                None,
                None,
                None,
            ));
            // Distinct fingerprints per Track except for one seeded copy
            // across the page boundary (first and last Track share it).
            let blob = if i == 0 || i == count - 1 {
                copy_blob.clone()
            } else {
                let raw = seeded_sequence(140, 100 + i as u64);
                fingerprinter.compress_fingerprint(&raw).expect("compress")
            };
            writes.push(FingerprintWrite {
                path: id,
                algorithm_version: CURRENT_ALGORITHM_VERSION,
                duration_nanos: Some(15_000_000_000),
                source_len: 1,
                source_mtime_nanos: Some(1),
                status: FingerprintStatus::Ready,
                fingerprint: Some(blob),
                error: None,
            });
        }
        store.apply_scan_batch(&tracks).expect("seed tracks");
        store.apply_fingerprint_batch(&writes).expect("seed rows");
        let mut mutations = store.clone();
        let report = match_pending_observed(
            &fingerprinter,
            &store.clone(),
            &mut mutations,
            CURRENT_ALGORITHM_VERSION,
            &AtomicBool::new(false),
            &mut |_, _| {},
            &mut |_, _| {},
        );
        assert_eq!(
            report.failed, 0,
            "matching had no failures: {:?}",
            report.first_failure
        );
        assert_eq!(report.matched, count);
        assert_eq!(
            report.verified_pairs, 1,
            "the pair across the page boundary"
        );
        assert_eq!(store.duplicate_edges().expect("edges").len(), 1);
    }

    #[test]
    fn clear_under_one_root_bumps_generation_updates_projection_and_survives_bounded_vacuum() {
        let (dir, mut store) = fresh_store();
        let root_a = PathBuf::from("C:/music/a");
        let root_b = PathBuf::from("C:/music/b");
        let a_paths: Vec<PathBuf> = (0..3)
            .map(|index| root_a.join(format!("a{index}.flac")))
            .collect();
        let b_paths: Vec<PathBuf> = (0..2)
            .map(|index| root_b.join(format!("b{index}.flac")))
            .collect();
        for (index, path) in a_paths.iter().enumerate() {
            seed_track(&mut store, path, &format!("A{index}"));
        }
        for (index, path) in b_paths.iter().enumerate() {
            seed_track(&mut store, path, &format!("B{index}"));
        }
        for path in &a_paths {
            seed_raw_blob(&mut store, path, vec![0x11; 32 * 1024]);
        }
        for path in &b_paths {
            seed_raw_blob(&mut store, path, vec![0x22; 32 * 1024]);
        }
        let mut edges = Vec::new();
        for left in 0..a_paths.len() {
            for right in left + 1..a_paths.len() {
                let first = TrackId::from_path(&a_paths[left]);
                let second = TrackId::from_path(&a_paths[right]);
                let (track_a, track_b) = if first.0 <= second.0 {
                    (first, second)
                } else {
                    (second, first)
                };
                edges.push(DuplicateEdge {
                    track_a,
                    track_b,
                    confidence: 0.9,
                    overlap_ratio: 0.8,
                });
            }
        }
        edges.push(DuplicateEdge {
            track_a: TrackId::from_path(&b_paths[0]),
            track_b: TrackId::from_path(&b_paths[1]),
            confidence: 0.9,
            overlap_ratio: 0.8,
        });
        let matched: Vec<TrackId> = a_paths
            .iter()
            .chain(b_paths.iter())
            .map(|path| TrackId::from_path(path))
            .collect();
        store
            .apply_match_batch(&edges, &matched)
            .expect("seed duplicate edges");
        store
            .checkpoint_truncate()
            .expect("checkpoint before measuring");

        let db_path = dir.path().join("riff.sqlite3");
        let size_before = std::fs::metadata(&db_path).expect("db metadata").len();
        let mut views = views_over(&store);
        assert_eq!(views.duplicate_groups(&DuplicateScope::All).len(), 2);
        let before_coverage = views.duplicate_coverage(&DuplicateScope::All);
        assert_eq!(before_coverage.total, 5);
        assert_eq!(before_coverage.analyzed, 5);

        let generation = store.fingerprint_generation();
        let before = generation.current();
        assert_eq!(store.clear_under(&root_a).expect("clear root a"), 3);
        assert_eq!(
            generation.current(),
            before + 1,
            "the clear commit bumps the fingerprint generation once"
        );
        let after_clear = views.duplicate_groups(&DuplicateScope::All);
        assert_eq!(
            after_clear.len(),
            1,
            "the cleared root's groups drop while the sibling root's group remains"
        );
        assert_eq!(after_clear[0].copy_count(), 2);
        let after_coverage = views.duplicate_coverage(&DuplicateScope::All);
        assert_eq!(
            after_coverage,
            DuplicateCoverage {
                total: 5,
                analyzed: 2,
                matched: 2,
                pending_fingerprint: 3,
                pending_match: 0,
                too_short: 0,
                failed: 0,
            }
        );

        let mut reclaimed_bytes = 0u64;
        let mut batches = 0usize;
        loop {
            batches += 1;
            assert!(batches < 256, "bounded vacuum must terminate");
            let reclaimed = store
                .incremental_vacuum_pages(16)
                .expect("bounded incremental vacuum");
            reclaimed_bytes += reclaimed.bytes_reclaimed;
            let groups = views.duplicate_groups(&DuplicateScope::All);
            assert_eq!(
                groups.len(),
                1,
                "the projection stays answerable between vacuum batches"
            );
            assert_eq!(
                views.duplicate_coverage(&DuplicateScope::All),
                after_coverage
            );
            if reclaimed.pages_reclaimed == 0 || reclaimed.remaining_free_pages == 0 {
                break;
            }
        }
        assert!(reclaimed_bytes > 0, "the clear freed pages for vacuum");
        store
            .checkpoint_truncate()
            .expect("checkpoint after vacuum");
        let size_after = std::fs::metadata(&db_path).expect("db metadata").len();
        assert!(
            size_after < size_before,
            "riff.sqlite3 shrank on disk after clear, vacuum, and checkpoint (before {size_before}, after {size_after})"
        );
        assert!(
            store
                .fingerprint_metadata_under(&root_a)
                .expect("cleared metadata")
                .is_empty()
        );
        assert_eq!(
            store
                .fingerprint_metadata_under(&root_b)
                .expect("sibling metadata")
                .len(),
            2,
            "the sibling root's fingerprint rows survive"
        );
        assert_eq!(
            store.duplicate_edges().expect("edges").len(),
            1,
            "only the sibling root's edge survives"
        );
        assert_eq!(
            store.all_track_ids().expect("tracks").len(),
            5,
            "clearing generated data never removes Tracks"
        );
    }

    #[test]
    fn refingerprinting_one_side_restores_the_edge_on_the_next_pass() {
        let (_dir, mut store) = fresh_store();
        let fingerprinter = ChromaprintFingerprinter::new();
        let corpus = corpus_dir().join("audio");
        let a = PathBuf::from("C:/music/a.flac");
        let b = PathBuf::from("C:/music/b.flac");
        seed_track(&mut store, &a, "A");
        seed_track(&mut store, &b, "B");
        seed_fingerprint(&mut store, &fingerprinter, &corpus.join("main.flac"), &a);
        seed_fingerprint(&mut store, &fingerprinter, &corpus.join("main.flac"), &b);

        let first = {
            let mut mutations = store.clone();
            match_pending_observed(
                &fingerprinter,
                &store.clone(),
                &mut mutations,
                CURRENT_ALGORITHM_VERSION,
                &AtomicBool::new(false),
                &mut |_, _| {},
                &mut |_, _| {},
            )
        };
        assert_eq!(first.verified_pairs, 1);
        assert_eq!(store.duplicate_edges().expect("edges").len(), 1);

        // Re-fingerprint B: delete+insert cascades the edge and leaves B
        // unmatched, while A stays matched and is not re-selected.
        seed_fingerprint(&mut store, &fingerprinter, &corpus.join("main.flac"), &b);
        assert!(
            store.duplicate_edges().expect("edges").is_empty(),
            "the re-fingerprint cascades the incident edge"
        );
        assert!(
            store
                .fingerprint_metadata(&TrackId::from_path(&a))
                .expect("metadata")
                .expect("row")
                .matched
        );
        assert!(
            !store
                .fingerprint_metadata(&TrackId::from_path(&b))
                .expect("metadata")
                .expect("row")
                .matched
        );

        // The next pass indexes A (already matched) against pending B and
        // restores the edge.
        let second = {
            let mut mutations = store.clone();
            match_pending_observed(
                &fingerprinter,
                &store.clone(),
                &mut mutations,
                CURRENT_ALGORITHM_VERSION,
                &AtomicBool::new(false),
                &mut |_, _| {},
                &mut |_, _| {},
            )
        };
        assert_eq!(second.failed, 0, "{:?}", second.first_failure);
        assert_eq!(second.matched, 1);
        assert_eq!(second.verified_pairs, 1);
        let edges = store.duplicate_edges().expect("edges");
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].track_a, TrackId::from_path(&a));
        assert_eq!(edges[0].track_b, TrackId::from_path(&b));
        let mut views = views_over(&store);
        let groups = views.duplicate_groups(&DuplicateScope::All);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].copy_count(), 2);
    }
}
