//! Fingerprint Pass clear/reclaim tests that need a real SQLite store.
//!
//! Moved out of `crates/riff-backend/src/app/fingerprint_service.rs`'s
//! `#[cfg(test)]` module so no backend source file names `riff-infra`. The
//! per-path clear's byte-prefix root semantics, bounded vacuum batches, and
//! the WAL checkpoint are store facts: they need the real `SqliteStore`, not
//! a stub.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use riff_backend::app::fingerprint_service::{
    CLEAR_VACUUM_BATCH_PAGES, ClearReport, FingerprintCommand, FingerprintService,
    FingerprintServicePorts, Fingerprints,
};
use riff_backend::app::pass_service::PassWorkerLevers;
use riff_infra::store::SqliteStore;
use riff_library::app::decode_lane::DecodeLane;
use riff_library::app::errors::LibraryError;
use riff_library::app::fingerprint_pass::{FingerprintPassReport, file_source_stamp};
use riff_library::app::store::{
    FingerprintMutationStore, FingerprintQueryStore, LibraryMutationStore, StoreMaintenance,
};
use riff_library::app::traits::{AudioFingerprinter, FingerprintOutcome, TrackFingerprint};
use riff_persistence::errors::StoreError;
use riff_persistence::fingerprint::{
    DuplicateEdge, FingerprintStatus, FingerprintWrite, VacuumBytes,
};
use riff_persistence::store::StoreChanged;
use riff_persistence::track::{Track, TrackId, TrackMetadata};

const TEST_VERSION: u32 = 7;

fn open_test_store() -> (tempfile::TempDir, SqliteStore) {
    let dir = tempfile::tempdir().expect("temp dir");
    let db_path = dir.path().join("riff.sqlite3");
    let (changes_tx, changes_rx) = crossbeam_channel::unbounded::<StoreChanged>();
    let store = SqliteStore::open_and_migrate(&db_path, changes_tx).expect("open test store");
    drop(changes_rx);
    (dir, store)
}

/// Create each Track's file on disk and seed its library row. Real files make
/// the service's real `file_source_stamp` reader (`FingerprintService::new`)
/// see the same stamps the seeded fingerprint rows carry.
fn seed_tracks(store: &mut SqliteStore, paths: &[PathBuf]) {
    let tracks: Vec<Track> = paths
        .iter()
        .map(|path| {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create track dir");
            }
            std::fs::write(path, [0u8; 8]).expect("write track file");
            Track::fresh_scan(
                TrackId(path.to_string_lossy().into_owned()),
                path.clone(),
                TrackMetadata::default(),
                None,
                None,
                None,
                None,
            )
        })
        .collect();
    store.apply_scan_batch(&tracks).expect("seed tracks");
}

/// A ready fingerprint write carrying the file's real current stamp, so a
/// pass over the seeded library sees the row as current (match-only, not
/// re-fingerprinted).
fn ready_write(path: &Path, blob: u8) -> FingerprintWrite {
    let stamp = file_source_stamp(path).expect("stamp seeded track");
    FingerprintWrite {
        path: TrackId(path.to_string_lossy().into_owned()),
        algorithm_version: TEST_VERSION,
        duration_nanos: Some(15_000_000_000),
        source_len: stamp.source_len,
        source_mtime_nanos: stamp.source_mtime_nanos,
        status: FingerprintStatus::Ready,
        fingerprint: Some(vec![blob; 64]),
        error: None,
    }
}

struct RecordingMaintenance {
    batches: Arc<Mutex<Vec<u32>>>,
    checkpoints: Arc<AtomicUsize>,
    replies: Arc<Mutex<VecDeque<VacuumBytes>>>,
}

impl StoreMaintenance for RecordingMaintenance {
    fn incremental_vacuum_pages(&mut self, pages: u32) -> Result<VacuumBytes, StoreError> {
        self.batches.lock().unwrap().push(pages);
        Ok(self.replies.lock().unwrap().pop_front().unwrap_or_default())
    }

    fn checkpoint_truncate(&mut self) -> Result<(), StoreError> {
        self.checkpoints.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

fn wait_clear(service: &FingerprintService) -> ClearReport {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(report) = service.poll_clear() {
            return report;
        }
        assert!(Instant::now() < deadline, "the clear never settled");
        thread::sleep(Duration::from_millis(2));
    }
}

/// One end-to-end test seeds two roots, cancels a live pass, and verifies
/// clear isolation.
#[test]
#[allow(clippy::too_many_lines)]
fn a_clear_during_a_pass_cancels_the_pass_then_clears_only_its_root() {
    let (dir, mut store) = open_test_store();
    let root_a = dir.path().join("music/a");
    let paths = [
        dir.path().join("music/a/a0.flac"),
        dir.path().join("music/a/a1.flac"),
        dir.path().join("music/a/a2.flac"),
        dir.path().join("music/a2/keep.flac"),
        dir.path().join("music/b/b0.flac"),
        dir.path().join("music/b/b1.flac"),
    ];
    seed_tracks(&mut store, &paths);
    store
        .apply_fingerprint_batch(&[
            ready_write(&paths[3], 1),
            ready_write(&paths[4], 2),
            ready_write(&paths[5], 3),
        ])
        .expect("seed sibling fingerprints");
    let id = |path: &Path| TrackId(path.to_string_lossy().into_owned());
    store
        .apply_match_batch(
            &[DuplicateEdge {
                track_a: id(&paths[4]),
                track_b: id(&paths[5]),
                confidence: 0.9,
                overlap_ratio: 0.8,
            }],
            &[id(&paths[3]), id(&paths[4]), id(&paths[5])],
        )
        .expect("seed sibling edges");

    let stop = Arc::new(AtomicBool::new(false));
    let cancel = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(Mutex::new((0, 0)));
    let fingerprinter = Arc::new(Mutex::new(FakeFingerprinter::new()));
    let calls = fingerprinter.lock().unwrap().calls();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let hook_calls = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(Mutex::new(Some(entered_tx)));
    let release = Arc::new(Mutex::new(Some(release_rx)));
    fingerprinter.lock().unwrap().set_hook(Box::new(move || {
        let call = hook_calls.fetch_add(1, Ordering::Relaxed) + 1;
        if call == 2 {
            if let Some(tx) = entered.lock().unwrap().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = release.lock().unwrap().take() {
                let _ = rx.recv();
            }
        }
    }));
    let (service, worker) = FingerprintService::new(
        FingerprintServicePorts {
            fingerprinter: Box::new(Arc::clone(&fingerprinter)),
            queries: Box::new(store.clone()),
            fingerprint_queries: Box::new(store.clone()),
            fingerprint_mutations: Box::new(store.clone()),
            maintenance: Box::new(store.clone()),
            algorithm_version: TEST_VERSION,
            decode_lane: DecodeLane::new(),
            root_availability: Arc::new(riff_library::test_support::AlwaysAvailable),
        },
        PassWorkerLevers::new(Arc::clone(&stop), Arc::clone(&cancel), progress),
    );
    let handle = thread::spawn(move || worker.run());
    service.submit(FingerprintCommand::RunPass);
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the pass reached its second track");
    service.submit(FingerprintCommand::ClearAnalysis {
        root: root_a.clone(),
    });
    release_tx.send(()).expect("release the fingerprinter");
    let pass_report = wait_outcome(&service);
    assert!(pass_report.cancelled, "the clear cancelled the active pass");
    assert_eq!(
        pass_report.fingerprinted, 2,
        "the decoded pair committed before the clear"
    );
    let clear_report = wait_clear(&service);
    assert_eq!(clear_report.root, root_a);
    assert_eq!(clear_report.removed_tracks, 2);
    assert_eq!(clear_report.error, None);
    assert_eq!(calls.lock().unwrap().len(), 2);

    stop.store(true, Ordering::Relaxed);
    handle.join().expect("the worker ends cleanly");

    assert!(
        store
            .fingerprint_metadata_under(&root_a)
            .expect("cleared metadata")
            .is_empty(),
        "no fingerprint under the cleared root remains after the clear"
    );
    assert_eq!(
        store
            .fingerprint_metadata_under(&dir.path().join("music/a2"))
            .expect("byte-prefix sibling metadata")
            .len(),
        1,
        "a byte-prefix sibling root survives"
    );
    let surviving_b = store
        .fingerprint_metadata_under(&dir.path().join("music/b"))
        .expect("sibling metadata");
    assert_eq!(surviving_b.len(), 2);
    assert!(surviving_b.iter().all(|row| row.matched));
    assert_eq!(
        store.duplicate_edges().expect("edges").len(),
        1,
        "the sibling root's edge survives while the cleared root's edges cascade"
    );
}

/// Nothing to clear skips the vacuum and the checkpoint entirely.
#[test]
fn clear_on_an_empty_root_reports_nothing_and_skips_maintenance() {
    let (dir, store) = open_test_store();
    let root = dir.path().join("music/empty");
    let stop = Arc::new(AtomicBool::new(false));
    let cancel = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(Mutex::new((0, 0)));
    let batches = Arc::new(Mutex::new(Vec::new()));
    let checkpoints = Arc::new(AtomicUsize::new(0));
    let fingerprinter = Arc::new(Mutex::new(FakeFingerprinter::new()));
    let (service, worker) = FingerprintService::new(
        FingerprintServicePorts {
            fingerprinter: Box::new(Arc::clone(&fingerprinter)),
            queries: Box::new(store.clone()),
            fingerprint_queries: Box::new(store.clone()),
            fingerprint_mutations: Box::new(store.clone()),
            maintenance: Box::new(RecordingMaintenance {
                batches: Arc::clone(&batches),
                checkpoints: Arc::clone(&checkpoints),
                replies: Arc::new(Mutex::new(VecDeque::new())),
            }),
            algorithm_version: TEST_VERSION,
            decode_lane: DecodeLane::new(),
            root_availability: Arc::new(riff_library::test_support::AlwaysAvailable),
        },
        PassWorkerLevers::new(Arc::clone(&stop), Arc::clone(&cancel), progress),
    );
    let handle = thread::spawn(move || worker.run());
    service.submit(FingerprintCommand::ClearAnalysis { root: root.clone() });
    let report = wait_clear(&service);
    stop.store(true, Ordering::Relaxed);
    handle.join().expect("the worker ends cleanly");

    assert_eq!(report.root, root);
    assert_eq!(report.removed_tracks, 0);
    assert_eq!(report.bytes_reclaimed, 0);
    assert_eq!(report.vacuum_batches, 0);
    assert_eq!(report.error, None);
    assert!(
        batches.lock().unwrap().is_empty(),
        "nothing to clear skips the vacuum"
    );
    assert_eq!(
        checkpoints.load(Ordering::Relaxed),
        0,
        "nothing to clear skips the checkpoint"
    );
    assert_eq!(store.fingerprint_generation().current(), 0);
}

/// One test walks the first bounded clear and a second non-reclaiming clear
/// end to end.
#[test]
#[allow(clippy::too_many_lines)]
fn clear_bumps_generation_and_reclaims_in_bounded_batches_then_checkpoints() {
    let (dir, mut store) = open_test_store();
    let paths = [
        dir.path().join("music/a/track.flac"),
        dir.path().join("music/a2/keep.flac"),
        dir.path().join("music/zero/one.flac"),
    ];
    seed_tracks(&mut store, &paths);
    store
        .apply_fingerprint_batch(&[
            ready_write(&paths[0], 1),
            ready_write(&paths[1], 2),
            ready_write(&paths[2], 3),
        ])
        .expect("seed rows");
    let generation = store.fingerprint_generation();
    let before = generation.current();
    let batches = Arc::new(Mutex::new(Vec::new()));
    let checkpoints = Arc::new(AtomicUsize::new(0));
    let replies = Arc::new(Mutex::new(VecDeque::from([
        VacuumBytes {
            pages_reclaimed: 3,
            bytes_reclaimed: 3 * 4096,
            remaining_free_pages: 2,
        },
        VacuumBytes {
            pages_reclaimed: 2,
            bytes_reclaimed: 2 * 4096,
            remaining_free_pages: 0,
        },
        VacuumBytes::default(),
    ])));
    let stop = Arc::new(AtomicBool::new(false));
    let cancel = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(Mutex::new((0, 0)));
    let fingerprinter = Arc::new(Mutex::new(FakeFingerprinter::new()));
    let (service, worker) = FingerprintService::new(
        FingerprintServicePorts {
            fingerprinter: Box::new(Arc::clone(&fingerprinter)),
            queries: Box::new(store.clone()),
            fingerprint_queries: Box::new(store.clone()),
            fingerprint_mutations: Box::new(store.clone()),
            maintenance: Box::new(RecordingMaintenance {
                batches: Arc::clone(&batches),
                checkpoints: Arc::clone(&checkpoints),
                replies: Arc::clone(&replies),
            }),
            algorithm_version: TEST_VERSION,
            decode_lane: DecodeLane::new(),
            root_availability: Arc::new(riff_library::test_support::AlwaysAvailable),
        },
        PassWorkerLevers::new(Arc::clone(&stop), Arc::clone(&cancel), progress),
    );
    let handle = thread::spawn(move || worker.run());
    service.submit(FingerprintCommand::ClearAnalysis {
        root: dir.path().join("music/a"),
    });
    let report = wait_clear(&service);
    assert_eq!(report.root, dir.path().join("music/a"));
    assert_eq!(report.removed_tracks, 1);
    assert_eq!(report.bytes_reclaimed, 5 * 4096);
    assert_eq!(report.vacuum_batches, 2);
    assert_eq!(report.error, None);
    assert_eq!(
        batches.lock().unwrap().as_slice(),
        &[CLEAR_VACUUM_BATCH_PAGES, CLEAR_VACUUM_BATCH_PAGES]
    );
    assert_eq!(checkpoints.load(Ordering::Relaxed), 1);
    assert_eq!(
        generation.current(),
        before + 1,
        "the clear commit bumps the fingerprint generation once"
    );
    assert!(
        store
            .fingerprint_metadata_under(&dir.path().join("music/a"))
            .expect("cleared metadata")
            .is_empty()
    );
    assert_eq!(
        store
            .fingerprint_metadata_under(&dir.path().join("music/a2"))
            .expect("byte-prefix sibling metadata")
            .len(),
        1,
        "a byte-prefix sibling root survives"
    );

    // A batch that reclaims nothing stops the loop after one call and
    // still checkpoints the cleared commit.
    service.submit(FingerprintCommand::ClearAnalysis {
        root: dir.path().join("music/zero"),
    });
    let second = wait_clear(&service);
    assert_eq!(second.removed_tracks, 1);
    assert_eq!(second.vacuum_batches, 1);
    assert_eq!(second.bytes_reclaimed, 0);
    assert_eq!(second.error, None);
    assert_eq!(batches.lock().unwrap().len(), 3);
    assert_eq!(checkpoints.load(Ordering::Relaxed), 2);
    assert_eq!(generation.current(), before + 2);

    stop.store(true, Ordering::Relaxed);
    handle.join().expect("the worker ends cleanly");
}

// --- Shared test doubles ---------------------------------------------------

/// The fake fingerprinter: instant ready outcomes, plus an optional hook
/// fired on every call so a test can sample the seam mid-pass
/// deterministically (progress on call N, cancel on call N).
struct FakeFingerprinter {
    on_call: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    calls: Arc<Mutex<Vec<String>>>,
}

impl FakeFingerprinter {
    fn new() -> Self {
        Self {
            on_call: Mutex::new(None),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn calls(&self) -> Arc<Mutex<Vec<String>>> {
        Arc::clone(&self.calls)
    }

    fn set_hook(&self, hook: Box<dyn Fn() + Send + Sync>) {
        *self.on_call.lock().unwrap() = Some(hook);
    }
}

impl AudioFingerprinter for FakeFingerprinter {
    fn fingerprint_track(&self, path: &Path) -> Result<FingerprintOutcome, LibraryError> {
        self.calls
            .lock()
            .unwrap()
            .push(path.to_string_lossy().into_owned());
        if let Some(hook) = self.on_call.lock().unwrap().as_ref() {
            hook();
        }
        Ok(FingerprintOutcome::Ready(TrackFingerprint {
            raw: vec![1, 2, 3],
            compressed: vec![1, 2, 3],
            duration: Duration::from_secs(15),
            algorithm_version: TEST_VERSION,
        }))
    }

    fn compress_fingerprint(&self, raw: &[u32]) -> Result<Vec<u8>, LibraryError> {
        Ok(raw
            .iter()
            .map(|value| u8::try_from(*value).unwrap_or(0))
            .collect())
    }

    fn decompress_fingerprint(&self, compressed: &[u8]) -> Result<Vec<u32>, LibraryError> {
        Ok(compressed.iter().map(|value| u32::from(*value)).collect())
    }
}

fn wait_outcome(service: &FingerprintService) -> FingerprintPassReport {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(report) = service.poll() {
            return report;
        }
        assert!(Instant::now() < deadline, "the pass never settled");
        thread::sleep(Duration::from_millis(2));
    }
}
