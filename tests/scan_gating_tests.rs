//! Ticket 10 acceptance at the real Store, Library Path availability, scan
//! worker, and analysis-pass seams.
//!
//! An unavailable, relocation-pending, or conflicting Library Path keeps its
//! cataloged Tracks visible through `LibraryQueryStore`, refuses manual and
//! automatic scans, and is skipped by the analysis passes without being
//! reported as an analysis failure. Plugging the identified volume back at the
//! same mount makes the root available again; plugging it at a different mount
//! or a different volume at the old mount does not. A scan after a confirmed
//! relocation finds the relocated Track through freshness and creates no
//! duplicate row.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use riff_backend::app::library_paths::{Availability, LibraryRootAvailability};
use riff_backend::app::scan_service::{ScanOutcome, ScanService, ScanTrigger, Scans};
use riff_backend::app::state::{LibrarySession, LibraryStatus, WatchState};
use riff_backend::app::traits::{
    LibraryPathKind, ObservedVolume, VolumeIdentity, VolumeIdentitySource, VolumeKind,
    VolumeObserver,
};
use riff_infra::store::SqliteStore;
use riff_library::app::decode_lane::DecodeLane;
use riff_library::app::errors::LibraryError;
use riff_library::app::fidelity_pass::{FidelityCommand, FidelityPass};
use riff_library::app::fingerprint_pass::FingerprintPass;
use riff_library::app::replaygain_pass::{PassCommand, ReplayGainPass};
use riff_library::app::traits::{
    AudioFingerprinter, FidelityAnalyzer, FidelitySourceStamps, FingerprintOutcome,
    LoudnessAnalyzer, MetadataReader, RootAvailability, TrackAnalysis, TrackLoudness,
};
use riff_library::test_support::{AlwaysAvailable, FakeVolumeObserver};
use riff_persistence::path_identity::PathIdentityPolicy;
use riff_persistence::store::{
    FidelityStore, LibraryMutationStore, LibraryPathRecord, LibraryQueryStore, RelocationPlan,
    RelocationPreviewStore, RelocationRequest, Settings, SettingsStore, StoreChanged,
    TrackListOrder,
};
use riff_persistence::track::{METADATA_VERSION, Track, TrackId, TrackMetadata};

use crate::mocks::MockMetadataReader;

const OLD_ROOT: &str = r"M:\music";
const MOVED_ROOT: &str = r"N:\music";
const TRACK_PATH: &str = r"M:\music\Artist\Track.flac";

fn fresh_store() -> (tempfile::TempDir, SqliteStore) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("riff.sqlite3");
    let (changes_tx, _changes_rx) = crossbeam_channel::unbounded::<StoreChanged>();
    let store = SqliteStore::open_and_migrate(&db_path, changes_tx).unwrap();
    (dir, store)
}

fn removable_record(id: &str, root: &str, identity: &str) -> LibraryPathRecord {
    LibraryPathRecord {
        id: id.to_string(),
        label: "Vacation Drive".to_string(),
        last_mount_path: PathBuf::from(root),
        path_in_volume: String::new(),
        kind: LibraryPathKind::Removable,
        identity_source: VolumeIdentitySource::StableVolumeId,
        identity_value: Some(identity.to_string()),
        path_policy: PathIdentityPolicy::DEFAULT,
        last_seen: None,
        forgotten: false,
        marker_opt_in: false,
        label_confirmed: false,
    }
}

fn removable_volume(root: &str, identity: &str) -> ObservedVolume {
    ObservedVolume::new(
        PathBuf::from(root),
        VolumeKind::Removable,
        VolumeIdentity::new(VolumeIdentitySource::StableVolumeId, identity.to_string()),
        PathIdentityPolicy::DEFAULT,
    )
    .with_label("Vacation Drive")
}

fn session_with(
    records: Vec<LibraryPathRecord>,
    watches: &[(&Path, WatchState)],
) -> Arc<Mutex<LibrarySession>> {
    let loaded = Settings {
        library_path_records: records,
        library_paths: Vec::new(),
        watch_states: watches
            .iter()
            .map(|(path, state)| (path.to_path_buf(), state.clone()))
            .collect(),
        ..Default::default()
    };
    let session = Arc::new(Mutex::new(LibrarySession::default()));
    session.lock().unwrap().library_paths.hydrate(&loaded);
    session
}

fn apply_snapshot(session: &Arc<Mutex<LibrarySession>>, observer: &FakeVolumeObserver) {
    let snapshot = observer.snapshot();
    let mut settings = crate::mocks::MockSettingsStore::default();
    session
        .lock()
        .unwrap()
        .library_paths
        .apply_volume_snapshot(&snapshot, &mut settings);
}

fn track(path: &str, title: &str) -> Track {
    Track::fresh_scan(
        TrackId(path.to_string()),
        PathBuf::from(path),
        TrackMetadata {
            title: Some(title.to_string()),
            artist: Some("Fixture Artist".to_string()),
            album: Some("Fixture Album".to_string()),
            album_artist: Some("Fixture Artist".to_string()),
            ..TrackMetadata::default()
        },
        Some(Duration::from_secs(180)),
        Some(44_100),
        Some(2),
        Some(UNIX_EPOCH + Duration::from_secs(1_600_000_000)),
    )
}

fn poll_until(
    scans: &ScanService,
    budget: Duration,
    pred: impl Fn(&[ScanOutcome]) -> bool,
) -> Vec<ScanOutcome> {
    let start = Instant::now();
    let mut outcomes = Vec::new();
    while start.elapsed() < budget {
        outcomes.extend(scans.poll());
        if pred(&outcomes) {
            return outcomes;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("scan outcomes did not settle within {budget:?}: {outcomes:?}");
}

fn stop_and_join(stop: &AtomicBool, handle: std::thread::JoinHandle<()>) {
    stop.store(true, Ordering::Relaxed);
    handle.join().expect("scan worker joins");
}

fn counting_loudness() -> (CountingLoudness, Arc<Mutex<Vec<String>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    (CountingLoudness(Arc::clone(&calls)), calls)
}

struct CountingLoudness(Arc<Mutex<Vec<String>>>);

impl LoudnessAnalyzer for CountingLoudness {
    fn measure_track(&self, path: &Path) -> Result<TrackLoudness, LibraryError> {
        self.0
            .lock()
            .unwrap()
            .push(path.to_string_lossy().into_owned());
        Ok(TrackLoudness {
            track_gain_db: -6.0,
            track_peak: 0.5,
        })
    }
}

struct CountingFingerprinter(Arc<Mutex<Vec<String>>>);

impl AudioFingerprinter for CountingFingerprinter {
    fn fingerprint_track(&self, path: &Path) -> Result<FingerprintOutcome, LibraryError> {
        self.0
            .lock()
            .unwrap()
            .push(path.to_string_lossy().into_owned());
        Err(LibraryError::Fingerprint(
            "unavailable path reached the fingerprinter".to_string(),
        ))
    }

    fn compress_fingerprint(&self, raw: &[u32]) -> Result<Vec<u8>, LibraryError> {
        Ok(raw.iter().flat_map(|value| value.to_le_bytes()).collect())
    }

    fn decompress_fingerprint(&self, compressed: &[u8]) -> Result<Vec<u32>, LibraryError> {
        Ok(compressed
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| u32::from_le_bytes(*chunk))
            .collect())
    }
}

struct CountingFidelityAnalyzer(Arc<Mutex<Vec<String>>>);

impl FidelityAnalyzer for CountingFidelityAnalyzer {
    fn analyze_track(&self, path: &Path) -> Result<TrackAnalysis, LibraryError> {
        self.0
            .lock()
            .unwrap()
            .push(path.to_string_lossy().into_owned());
        Err(LibraryError::Fidelity(
            "unavailable path reached the analyzer".to_string(),
        ))
    }
}

struct FixedFidelityStamps;

impl FidelitySourceStamps for FixedFidelityStamps {
    fn stamp(&self, _path: &Path) -> Result<riff_library::app::traits::SourceStamp, LibraryError> {
        Ok(riff_library::app::traits::SourceStamp {
            len: 100,
            mtime_nanos: 200,
        })
    }
}

/// A scan reader that records any call: a freshness hit must skip the file
/// entirely, so a post-relocation scan with current metadata version never
/// reaches it.
struct NeverRead(Arc<AtomicUsize>);

impl MetadataReader for NeverRead {
    fn read_all(
        &self,
        path: &Path,
    ) -> Result<
        (
            TrackMetadata,
            Duration,
            riff_library::domain::CoverSource,
            riff_library::app::traits::AudioFormatInfo,
        ),
        LibraryError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(LibraryError::MetadataRead(format!(
            "freshness should have skipped {}",
            path.display()
        )))
    }

    fn read_cover_source(
        &self,
        _path: &Path,
    ) -> Result<riff_library::domain::CoverSource, LibraryError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(LibraryError::MetadataRead(
            "freshness should have skipped cover read".to_string(),
        ))
    }
}

fn fingerprint_stamp(
    _path: &Path,
) -> Result<riff_library::app::fingerprint_pass::SourceStamp, LibraryError> {
    Ok(riff_library::app::fingerprint_pass::SourceStamp {
        source_len: 1,
        source_mtime_nanos: Some(1),
    })
}

#[test]
fn unavailable_removable_root_keeps_tracks_visible_and_gates_scan_and_passes() {
    let (_dir, mut store) = fresh_store();
    let record = removable_record("lp-vac", OLD_ROOT, "vol-a");
    store
        .save_library_path_records(std::slice::from_ref(&record))
        .unwrap();
    store
        .apply_scan_batch(&[track(TRACK_PATH, "Offline Song")])
        .unwrap();

    let session = session_with(vec![record], &[(Path::new(OLD_ROOT), WatchState::Enabled)]);
    let observer = FakeVolumeObserver::default();
    apply_snapshot(&session, &observer);
    let root = PathBuf::from(OLD_ROOT);
    let track_path = PathBuf::from(TRACK_PATH);
    {
        let library = session.lock().unwrap();
        assert_eq!(
            library.library_paths.readiness(&root),
            LibraryStatus::Offline
        );
        assert_eq!(
            library.library_paths.availability(&root),
            Some(Availability::Unavailable)
        );
        assert!(!library.library_paths.is_path_available(&track_path));
    }

    // The Track stays visible and cataloged while its volume is absent.
    assert_eq!(
        store
            .tracks_page(TrackListOrder::PathAsc, 0, 10)
            .unwrap()
            .total(),
        1
    );
    assert_eq!(
        store.all_track_ids().unwrap(),
        vec![TrackId(TRACK_PATH.to_string())]
    );
    assert_eq!(store.folder_track_count(Path::new(OLD_ROOT)).unwrap(), 1);
    assert_eq!(
        store
            .search_page("offline", TrackListOrder::PathAsc, 0, 10)
            .unwrap()
            .total(),
        1,
        "search still returns the unavailable-root Track"
    );

    let availability: Arc<dyn RootAvailability> =
        Arc::new(LibraryRootAvailability::new(Arc::clone(&session)));
    let walk_calls = Arc::new(Mutex::new(Vec::new()));
    let walk_calls_in_walk = Arc::clone(&walk_calls);
    let stop = Arc::new(AtomicBool::new(false));
    let (scans, worker) = ScanService::new(
        Box::new(MockMetadataReader::default()),
        Box::new(store.clone()),
        Box::new(store.clone()),
        Arc::clone(&availability),
        Arc::new(AtomicBool::new(false)),
        Arc::clone(&stop),
        move |path| {
            walk_calls_in_walk.lock().unwrap().push(path.to_path_buf());
            vec![PathBuf::from(TRACK_PATH)]
        },
    );
    let scan_thread = std::thread::spawn(move || worker.run());

    scans.request(root.clone());
    assert!(!scans.is_scanning(&root));
    assert!(scans.poll().is_empty(), "an automatic request stays silent");

    scans.request_manual(root.clone());
    let outcomes = poll_until(&scans, Duration::from_secs(5), |outcomes| {
        outcomes
            .iter()
            .any(|outcome| matches!(outcome, ScanOutcome::Failed { .. }))
    });
    assert_eq!(
        outcomes,
        vec![ScanOutcome::Failed {
            path: root.clone(),
            reason: format!("Library Path unavailable: {OLD_ROOT}"),
            trigger: ScanTrigger::Manual,
        }]
    );
    assert_eq!(walk_calls.lock().unwrap().len(), 0, "no walk ran");
    assert_eq!(
        store
            .tracks_page(TrackListOrder::PathAsc, 0, 10)
            .unwrap()
            .total(),
        1,
        "no scan commit touched the catalog"
    );

    // The analysis passes skip the unavailable Track without failures.
    let (loudness, loudness_calls) = counting_loudness();
    let mut replaygain = ReplayGainPass::new(
        Box::new(loudness),
        Box::new(store.clone()),
        Box::new(store.clone()),
        Arc::clone(&availability),
    );
    let replaygain_report = replaygain.run(
        &PassCommand::LibraryWide {
            track_values: true,
            album_values: false,
            force: false,
        },
        &AtomicBool::new(false),
        |_, _| {},
    );
    assert_eq!(replaygain_report.measured, 0);
    assert_eq!(replaygain_report.failed, 0);
    assert_eq!(replaygain_report.first_failure, None);
    assert_eq!(replaygain_report.skipped, 1);
    assert!(loudness_calls.lock().unwrap().is_empty());

    let fingerprint_calls = Arc::new(Mutex::new(Vec::new()));
    let mut fingerprints = FingerprintPass::new(
        Box::new(CountingFingerprinter(Arc::clone(&fingerprint_calls))),
        Box::new(store.clone()),
        Box::new(store.clone()),
        Box::new(store.clone()),
        riff_infra::audio::fingerprinter::CURRENT_ALGORITHM_VERSION,
        Box::new(fingerprint_stamp),
        DecodeLane::new(),
        Arc::clone(&availability),
    );
    let fingerprint_report = fingerprints.run(&AtomicBool::new(false), |_, _| {});
    assert_eq!(fingerprint_report.fingerprinted, 0);
    assert_eq!(fingerprint_report.failed, 0);
    assert_eq!(fingerprint_report.first_failure, None);
    assert_eq!(fingerprint_report.skipped, 1);
    assert!(fingerprint_calls.lock().unwrap().is_empty());

    let fidelity_calls = Arc::new(Mutex::new(Vec::new()));
    let fidelity = FidelityPass::new(
        Box::new(CountingFidelityAnalyzer(Arc::clone(&fidelity_calls))),
        Box::new(FixedFidelityStamps),
        Box::new(store.clone()),
        Box::new(store.clone()),
        Arc::clone(&availability),
    );
    let fidelity_targeted = fidelity.run(
        &FidelityCommand::Track(TrackId(TRACK_PATH.to_string())),
        &AtomicBool::new(false),
        |_, _| {},
    );
    assert_eq!(fidelity_targeted.analyzed, 0);
    assert_eq!(fidelity_targeted.failed, 0);
    assert_eq!(fidelity_targeted.flagged, 0);
    assert_eq!(fidelity_targeted.skipped, 1);
    assert!(
        fidelity_targeted
            .first_failure
            .as_deref()
            .is_some_and(|reason| reason.contains("Library Path unavailable"))
    );
    let fidelity_wide = fidelity.run(
        &FidelityCommand::LibraryWide { force: false },
        &AtomicBool::new(false),
        |_, _| {},
    );
    assert_eq!(fidelity_wide.analyzed, 0);
    assert_eq!(fidelity_wide.failed, 0);
    assert_eq!(fidelity_wide.first_failure, None);
    assert!(fidelity_calls.lock().unwrap().is_empty());
    assert!(
        store
            .track_fidelity(&TrackId(TRACK_PATH.to_string()))
            .unwrap()
            .is_none(),
        "no failed Passport row is written for an unavailable root"
    );

    stop_and_join(&stop, scan_thread);
}

#[test]
fn volume_transitions_gate_scans_until_the_identified_volume_returns_to_its_mount() {
    let (_dir, mut store) = fresh_store();
    let record = removable_record("lp-vac", OLD_ROOT, "vol-a");
    store
        .save_library_path_records(std::slice::from_ref(&record))
        .unwrap();
    let root = PathBuf::from(OLD_ROOT);
    let moved = PathBuf::from(MOVED_ROOT);
    let session = session_with(vec![record], &[(Path::new(OLD_ROOT), WatchState::Enabled)]);
    let observer = FakeVolumeObserver::default();
    apply_snapshot(&session, &observer);
    let availability: Arc<dyn RootAvailability> =
        Arc::new(LibraryRootAvailability::new(Arc::clone(&session)));

    let walk_calls = Arc::new(Mutex::new(Vec::new()));
    let walk_calls_in_walk = Arc::clone(&walk_calls);
    let stop = Arc::new(AtomicBool::new(false));
    let (scans, worker) = ScanService::new(
        Box::new(MockMetadataReader::default()),
        Box::new(store.clone()),
        Box::new(store),
        Arc::clone(&availability),
        Arc::new(AtomicBool::new(false)),
        Arc::clone(&stop),
        move |path| {
            walk_calls_in_walk.lock().unwrap().push(path.to_path_buf());
            Vec::new()
        },
    );
    let scan_thread = std::thread::spawn(move || worker.run());

    // Unplugged: Offline, scan refused immediately, no walk.
    scans.request_manual(root.clone());
    let outcomes = poll_until(&scans, Duration::from_secs(5), |outcomes| {
        outcomes
            .iter()
            .any(|outcome| matches!(outcome, ScanOutcome::Failed { .. }))
    });
    assert!(matches!(
        outcomes.as_slice(),
        [ScanOutcome::Failed { path, reason, trigger }]
            if path == &root && reason.contains("unavailable") && *trigger == ScanTrigger::Manual
    ));
    assert!(walk_calls.lock().unwrap().is_empty());

    // Same volume at a different mount: RelocationPending, still refused.
    observer.mount(removable_volume(MOVED_ROOT, "vol-a"));
    apply_snapshot(&session, &observer);
    {
        let library = session.lock().unwrap();
        assert_eq!(
            library.library_paths.availability(&root),
            Some(Availability::RelocationPending {
                candidate_path: moved.clone(),
                identity: "vol-a".to_string(),
            })
        );
        assert_eq!(
            library.library_paths.readiness(&root),
            LibraryStatus::PendingRelocation {
                candidate: moved.clone()
            }
        );
        assert!(
            !library.library_paths.is_path_available(&root),
            "the old root's paths are unavailable while relocation is pending"
        );
    }
    scans.request_manual(root.clone());
    let outcomes = poll_until(&scans, Duration::from_secs(5), |outcomes| {
        outcomes
            .iter()
            .any(|outcome| matches!(outcome, ScanOutcome::Failed { .. }))
    });
    assert!(matches!(
        outcomes.as_slice(),
        [ScanOutcome::Failed { path, reason, trigger }]
            if path == &root && reason.contains("unavailable") && *trigger == ScanTrigger::Manual
    ));
    assert!(walk_calls.lock().unwrap().is_empty());

    // A different volume at the old mount: Conflict, still refused.
    observer.unmount(&moved).expect("moved volume mounted");
    observer.mount(removable_volume(OLD_ROOT, "vol-b"));
    apply_snapshot(&session, &observer);
    {
        let library = session.lock().unwrap();
        assert!(matches!(
            library.library_paths.availability(&root),
            Some(Availability::Conflict { .. })
        ));
        assert!(matches!(
            library.library_paths.readiness(&root),
            LibraryStatus::Conflict { .. }
        ));
    }
    scans.request_manual(root.clone());
    let outcomes = poll_until(&scans, Duration::from_secs(5), |outcomes| {
        outcomes
            .iter()
            .any(|outcome| matches!(outcome, ScanOutcome::Failed { .. }))
    });
    assert!(matches!(
        outcomes.as_slice(),
        [ScanOutcome::Failed { path, reason, trigger }]
            if path == &root && reason.contains("unavailable") && *trigger == ScanTrigger::Manual
    ));
    assert!(walk_calls.lock().unwrap().is_empty());

    // The identified volume returns to its mount: Available, scan runs.
    observer.unmount(&root).expect("other volume mounted");
    observer.mount(removable_volume(OLD_ROOT, "vol-a"));
    apply_snapshot(&session, &observer);
    {
        let library = session.lock().unwrap();
        assert_eq!(
            library.library_paths.availability(&root),
            Some(Availability::Available {
                mount_path: root.clone()
            })
        );
        assert_eq!(library.library_paths.readiness(&root), LibraryStatus::Idle);
        assert!(library.library_paths.is_path_available(&root));
    }
    scans.request_manual(root.clone());
    let outcomes = poll_until(&scans, Duration::from_secs(5), |outcomes| {
        outcomes
            .iter()
            .any(|outcome| matches!(outcome, ScanOutcome::Complete { .. }))
    });
    assert!(outcomes.iter().any(|outcome| matches!(
        outcome,
        ScanOutcome::Complete { path, trigger: ScanTrigger::Manual, .. } if path == &root
    )));
    assert_eq!(
        walk_calls.lock().unwrap().as_slice(),
        std::slice::from_ref(&root),
        "only the available root reached the walk"
    );

    stop_and_join(&stop, scan_thread);
}

#[test]
fn scan_after_confirmed_relocation_uses_freshness_and_creates_no_duplicate_rows() {
    let (_dir, mut store) = fresh_store();
    let old_path = r"M:\music\Artist\Track.flac";
    let new_path = r"N:\music\Artist\Track.flac";
    let record = removable_record("lp-reloc", OLD_ROOT, "vol-reloc");
    store
        .save_library_path_records(std::slice::from_ref(&record))
        .unwrap();
    let original = track(old_path, "Original Title");
    store.apply_scan_batch(&[original]).unwrap();
    let old_id = TrackId(old_path.to_string());
    store
        .record_track_played(&old_id, UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        .unwrap();
    store.set_track_favorite(&old_id, true).unwrap();

    let request = RelocationRequest {
        library_path_id: "lp-reloc".to_string(),
        old_root: PathBuf::from(OLD_ROOT),
        new_root: PathBuf::from(MOVED_ROOT),
        old_policy: PathIdentityPolicy::DEFAULT,
        new_policy: PathIdentityPolicy::DEFAULT,
        expected_identity: Some("vol-reloc".to_string()),
    };
    let preview = store.preview_relocation(&request).unwrap();
    assert!(preview.is_confirmable(), "{:?}", preview.collisions);
    let plan = RelocationPlan::from_preview(&preview, request);
    let result = store.commit_relocation(&plan).unwrap();
    assert_eq!(result.tracks, 1);
    store.stamp_metadata_version(METADATA_VERSION).unwrap();

    let reads = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let new_path_buf = PathBuf::from(new_path);
    let (scans, worker) = ScanService::new(
        Box::new(NeverRead(Arc::clone(&reads))),
        Box::new(store.clone()),
        Box::new(store.clone()),
        Arc::new(AlwaysAvailable),
        Arc::new(AtomicBool::new(false)),
        Arc::clone(&stop),
        move |_path| vec![new_path_buf.clone()],
    );
    let scan_thread = std::thread::spawn(move || worker.run());
    scans.request_manual(PathBuf::from(MOVED_ROOT));
    let outcomes = poll_until(&scans, Duration::from_secs(5), |outcomes| {
        outcomes
            .iter()
            .any(|outcome| matches!(outcome, ScanOutcome::Complete { .. }))
    });

    assert_eq!(
        reads.load(Ordering::SeqCst),
        0,
        "freshness skipped reading the relocated Track"
    );
    assert!(
        outcomes.iter().any(|outcome| matches!(
            outcome,
            ScanOutcome::Complete {
                path,
                total_files: 1,
                trigger: ScanTrigger::Manual,
            } if path == &PathBuf::from(MOVED_ROOT)
        )),
        "{outcomes:?}"
    );
    assert_eq!(
        store
            .tracks_page(TrackListOrder::PathAsc, 0, 10)
            .unwrap()
            .total(),
        1,
        "the relocated Track exists once; no duplicate row is created"
    );
    let new_id = TrackId(new_path.to_string());
    let relocated = store.get_track(&new_id).unwrap().expect("relocated Track");
    assert_eq!(relocated.metadata.title.as_deref(), Some("Original Title"));
    assert_eq!(relocated.play_count, 1);
    assert!(relocated.favorite);
    assert!(store.get_track(&old_id).unwrap().is_none());
    assert_eq!(store.folder_track_count(Path::new(MOVED_ROOT)).unwrap(), 1);
    assert_eq!(
        store
            .existing_track_ids(std::slice::from_ref(&new_id))
            .unwrap()
            .len(),
        1
    );

    stop_and_join(&stop, scan_thread);
}
