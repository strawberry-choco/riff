//! The scan suite: the real walker, Lofty reader, `SQLite` store, and
//! `ScanService`, wired without `AppRuntime::spawn` and its user-data-dir
//! side effects.

use crate::fixture::{Workspace, database_bytes, walk_fixture};
use crate::model::{Case, CaseKind, Measurement, Profile, ScanKind, measure_case};
use riff_infra::filesystem::AudioFileScanner;
use riff_infra::media::LoftyMetadataReader;
use riff_infra::store::SqliteStore;
use riff_library::app::scan::build_tracks;
use riff_library::app::scan_service::{SCAN_BATCH_SIZE, ScanOutcome, ScanService, Scans};
use riff_library::app::traits::MetadataReader;
use riff_persistence::store::{
    LibraryMutationStore, LibraryQueryStore, ScanOptions, StoreChanged, TrackListOrder,
};
use riff_persistence::track::TrackId;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const SCAN_TIMEOUT: Duration = Duration::from_secs(3_600);
const COLD_NOTES: &str = "one untimed cold scan warmed the OS file cache; each sample uses a fresh empty DB; SQLite reaches the DB through WAL";
const WARM_NOTES: &str = "seeded store and unchanged rescan; the freshness filter skips metadata reads; the seed scan is untimed";
const WALK_NOTES: &str = "production AudioFileScanner with default ScanOptions; the fixture verification walk already warmed the OS cache";
const LOOKUP_NOTES: &str = "one get_track per walked path against the seeded scan store";
const METADATA_NOTES: &str = "LoftyMetadataReader::read_for_scan over every walked path (the scan read, without cover materialization)";
const COMMIT_NOTES: &str = "build_tracks ran outside the timer; each sample uses a fresh empty DB and commits SCAN_BATCH_SIZE chunks";

struct ScanHarness {
    scans: ScanService,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl ScanHarness {
    fn start(store: SqliteStore, cancel: Arc<AtomicBool>) -> Result<Self, String> {
        let scanner = AudioFileScanner::new(cancel.clone());
        let stop = Arc::new(AtomicBool::new(false));
        let (scans, worker) = ScanService::new(
            Box::new(LoftyMetadataReader::new()),
            Box::new(store.clone()),
            Box::new(store),
            cancel,
            stop.clone(),
            move |path| scanner.scan(path, &ScanOptions::default()),
        );
        let join = std::thread::Builder::new()
            .name("perf-scan-worker".to_string())
            .spawn(move || worker.run())
            .map_err(|error| format!("cannot spawn the scan worker: {error}"))?;
        Ok(Self {
            scans,
            stop,
            join: Some(join),
        })
    }
}

impl Drop for ScanHarness {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

struct SeededScan {
    store: SqliteStore,
    harness: ScanHarness,
    db_bytes: u64,
    _dir: tempfile::TempDir,
}

fn checkpoint(store: &SqliteStore) -> Result<(), String> {
    store
        .with_connection(|conn| conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)"))
        .map_err(|error| format!("cannot checkpoint the scan store: {error}"))
}

fn open_store(db_path: &Path) -> Result<SqliteStore, String> {
    let (changes_tx, changes_rx) = crossbeam_channel::unbounded::<StoreChanged>();
    let store = SqliteStore::open_and_migrate(db_path, changes_tx)
        .map_err(|error| format!("cannot open {}: {error}", db_path.display()))?;
    // The store emits best-effort change notices beside its generation bumps;
    // the harness has no event inbox, and dropped receivers are supported.
    drop(changes_rx);
    Ok(store)
}

fn scan_track_total(store: &SqliteStore) -> Result<usize, String> {
    store
        .tracks_page(TrackListOrder::PathAsc, 0, 0)
        .map(|page| page.total())
        .map_err(|error| format!("cannot count stored tracks: {error}"))
}

fn timed_scan_with_total(scans: &ScanService, root: &Path) -> Result<(u64, usize), String> {
    let start = Instant::now();
    scans.request(root.to_path_buf());
    loop {
        for outcome in scans.poll() {
            match outcome {
                ScanOutcome::Complete {
                    path, total_files, ..
                } if path == root => {
                    let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
                    let cleanup_start = Instant::now();
                    while scans.is_scanning(root) {
                        if cleanup_start.elapsed() > Duration::from_secs(5) {
                            return Err(format!(
                                "scan of {} completed but the worker never cleared it",
                                root.display()
                            ));
                        }
                        std::thread::yield_now();
                    }
                    return Ok((elapsed_ns, total_files));
                }
                ScanOutcome::Failed { path, reason, .. } if path == root => {
                    return Err(format!("scan of {} failed: {reason}", root.display()));
                }
                _ => {}
            }
        }
        if start.elapsed() > SCAN_TIMEOUT {
            return Err(format!(
                "scan of {} did not complete within {}s",
                root.display(),
                SCAN_TIMEOUT.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn cold_trial(workspace: &Workspace, root: &Path, expected: usize) -> Result<(u64, u64), String> {
    let dir = workspace.scratch_dir("perf-cold-")?;
    let db_path = dir.path().join("scan.sqlite3");
    let store = open_store(&db_path)?;
    let harness = ScanHarness::start(store.clone(), Arc::new(AtomicBool::new(false)))?;
    let (elapsed_ns, total_files) = timed_scan_with_total(&harness.scans, root)?;
    let stored = scan_track_total(&store)?;
    if total_files != expected {
        return Err(format!(
            "cold scan reported {total_files} files, expected {expected}"
        ));
    }
    if stored != expected {
        return Err(format!(
            "cold scan committed {stored} tracks, expected {expected}"
        ));
    }
    drop(harness);
    checkpoint(&store)?;
    drop(store);
    Ok((elapsed_ns, database_bytes(&db_path)))
}

/// Measure a cold end-to-end scan: one untimed warmup scan, then fresh empty
/// DBs per sample. Shared with the metadata suite's variant scans.
pub fn cold_scan_measurement(
    workspace: &Workspace,
    case: &Case,
    root: &Path,
    expected: usize,
    runs: usize,
    notes: &str,
) -> Result<Measurement, String> {
    let (_, mut result_bytes) = cold_trial(workspace, root, expected)?;
    let mut samples = Vec::with_capacity(runs);
    let mut errors = 0usize;
    for _ in 0..runs {
        match cold_trial(workspace, root, expected) {
            Ok((ns, bytes)) => {
                samples.push(ns);
                result_bytes = result_bytes.max(bytes);
            }
            Err(error) => {
                errors += 1;
                eprintln!("# {} trial failed: {error}", case.id);
            }
        }
    }
    let mut measurement = Measurement::from_samples(
        case,
        samples,
        errors,
        runs,
        Some(u64::try_from(expected).unwrap_or(u64::MAX)),
        Some("files"),
        notes,
    );
    if result_bytes > 0 {
        measurement.result_bytes = Some(result_bytes);
    }
    Ok(measurement)
}

fn seed_scan(workspace: &Workspace, root: &Path, expected: usize) -> Result<SeededScan, String> {
    let dir = workspace.scratch_dir("perf-seeded-scan-")?;
    let db_path = dir.path().join("scan.sqlite3");
    let store = open_store(&db_path)?;
    let harness = ScanHarness::start(store.clone(), Arc::new(AtomicBool::new(false)))?;
    let (_, total_files) = timed_scan_with_total(&harness.scans, root)?;
    let stored = scan_track_total(&store)?;
    if total_files != expected || stored != expected {
        return Err(format!(
            "seeding scan reported {total_files} and stored {stored}, expected {expected}"
        ));
    }
    checkpoint(&store)?;
    let db_bytes = database_bytes(&db_path);
    Ok(SeededScan {
        store,
        harness,
        db_bytes,
        _dir: dir,
    })
}

fn measure_warm_scan(
    seeded: &SeededScan,
    root: &Path,
    expected: usize,
    case: &Case,
    runs: usize,
) -> Measurement {
    let mut samples = Vec::with_capacity(runs);
    let mut errors = 0usize;
    for _ in 0..runs {
        match timed_scan_with_total(&seeded.harness.scans, root) {
            Ok((ns, total_files)) if total_files == expected => {
                match scan_track_total(&seeded.store) {
                    Ok(stored) if stored == expected => samples.push(ns),
                    Ok(stored) => {
                        errors += 1;
                        eprintln!(
                            "# {} trial failed: stored {stored} tracks, expected {expected}",
                            case.id
                        );
                    }
                    Err(error) => {
                        errors += 1;
                        eprintln!("# {} trial failed: {error}", case.id);
                    }
                }
            }
            Ok((_, total_files)) => {
                errors += 1;
                eprintln!(
                    "# {} trial failed: rescan reported {total_files} files, expected {expected}",
                    case.id
                );
            }
            Err(error) => {
                errors += 1;
                eprintln!("# {} trial failed: {error}", case.id);
            }
        }
    }
    Measurement::from_samples(
        case,
        samples,
        errors,
        runs,
        Some(u64::try_from(expected).unwrap_or(u64::MAX)),
        Some("files"),
        WARM_NOTES,
    )
    .with_result_bytes(seeded.db_bytes)
}

fn commit_trial(
    workspace: &Workspace,
    tracks: &[riff_persistence::track::Track],
    expected: usize,
) -> Result<(u64, u64), String> {
    let dir = workspace.scratch_dir("perf-commit-")?;
    let db_path = dir.path().join("commit.sqlite3");
    let mut store = open_store(&db_path)?;
    let start = Instant::now();
    let mut committed = 0usize;
    for chunk in tracks.chunks(SCAN_BATCH_SIZE) {
        committed += store
            .apply_scan_batch(chunk)
            .map_err(|error| format!("commit batch failed: {error}"))?;
    }
    let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let stored = scan_track_total(&store)?;
    if committed != expected || stored != expected {
        return Err(format!(
            "commit wrote {committed} reported / {stored} stored tracks, expected {expected}"
        ));
    }
    checkpoint(&store)?;
    drop(store);
    Ok((elapsed_ns, database_bytes(&db_path)))
}

fn measure_commit(
    workspace: &Workspace,
    case: &Case,
    tracks: &[riff_persistence::track::Track],
    expected: usize,
    runs: usize,
) -> Measurement {
    let mut samples = Vec::with_capacity(runs);
    let mut errors = 0usize;
    let mut result_bytes = 0u64;
    for _ in 0..runs {
        match commit_trial(workspace, tracks, expected) {
            Ok((ns, bytes)) => {
                samples.push(ns);
                result_bytes = result_bytes.max(bytes);
            }
            Err(error) => {
                errors += 1;
                eprintln!("# {} trial failed: {error}", case.id);
            }
        }
    }
    let mut measurement = Measurement::from_samples(
        case,
        samples,
        errors,
        runs,
        Some(u64::try_from(expected).unwrap_or(u64::MAX)),
        Some("tracks"),
        COMMIT_NOTES,
    );
    if result_bytes > 0 {
        measurement.result_bytes = Some(result_bytes);
    }
    measurement
}

#[allow(clippy::too_many_lines)]
pub fn run_scan_suite(
    profile: Profile,
    cases: &[Case],
    runs: usize,
    workspace: &Workspace,
) -> Result<Vec<Measurement>, String> {
    let expected = profile.scan_files();
    let fixture = workspace.ensure_scan_fixture(expected)?;
    let walked = walk_fixture(&fixture.root, expected)?;
    let needs_seeded = cases.iter().any(|case| {
        matches!(
            case.kind,
            CaseKind::Scan(ScanKind::WarmEndToEnd | ScanKind::Lookup)
        )
    });
    let seeded = if needs_seeded {
        Some(seed_scan(workspace, &fixture.root, expected)?)
    } else {
        None
    };
    let mut measurements = Vec::with_capacity(cases.len());
    for case in cases {
        let measurement = match case.kind {
            CaseKind::Scan(ScanKind::WalkOnly) => {
                let scanner = AudioFileScanner::new(Arc::new(AtomicBool::new(false)));
                measure_case(
                    case,
                    runs,
                    Some(u64::try_from(expected).unwrap_or(u64::MAX)),
                    Some("files"),
                    WALK_NOTES,
                    || {
                        let found = scanner.scan(&fixture.root, &ScanOptions::default());
                        if found.len() == expected {
                            Ok(())
                        } else {
                            Err(format!(
                                "walk found {} files, expected {expected}",
                                found.len()
                            ))
                        }
                    },
                )
            }
            CaseKind::Scan(ScanKind::ColdEndToEnd) => {
                cold_scan_measurement(workspace, case, &fixture.root, expected, runs, COLD_NOTES)?
            }
            CaseKind::Scan(ScanKind::WarmEndToEnd) => {
                let seeded = seeded.as_ref().ok_or("seeded scan store missing")?;
                measure_warm_scan(seeded, &fixture.root, expected, case, runs)
            }
            CaseKind::Scan(ScanKind::Lookup) => {
                let seeded = seeded.as_ref().ok_or("seeded scan store missing")?;
                let ids: Vec<TrackId> =
                    walked.iter().map(|path| TrackId::from_path(path)).collect();
                let mut measurement = measure_case(
                    case,
                    runs,
                    Some(u64::try_from(expected).unwrap_or(u64::MAX)),
                    Some("files"),
                    LOOKUP_NOTES,
                    || {
                        for id in &ids {
                            match seeded.store.get_track(id) {
                                Ok(Some(_)) => {}
                                Ok(None) => {
                                    return Err(format!("lookup missed {}", id.0));
                                }
                                Err(error) => {
                                    return Err(format!("lookup failed: {error}"));
                                }
                            }
                        }
                        Ok(())
                    },
                );
                measurement.result_bytes = Some(seeded.db_bytes);
                measurement
            }
            CaseKind::Scan(ScanKind::MetadataReads) => {
                let reader = LoftyMetadataReader::new();
                measure_case(
                    case,
                    runs,
                    Some(u64::try_from(expected).unwrap_or(u64::MAX)),
                    Some("files"),
                    METADATA_NOTES,
                    || {
                        for path in &walked {
                            if let Err(error) = reader.read_for_scan(path) {
                                return Err(format!(
                                    "metadata read failed for {}: {error}",
                                    path.display()
                                ));
                            }
                        }
                        Ok(())
                    },
                )
            }
            CaseKind::Scan(ScanKind::Commit) => {
                let reader = LoftyMetadataReader::new();
                let tracks = build_tracks(walked.clone(), &reader);
                if tracks.len() != expected {
                    return Err(format!(
                        "build_tracks produced {} tracks, expected {expected}",
                        tracks.len()
                    ));
                }
                measure_commit(workspace, case, &tracks, expected, runs)
            }
            CaseKind::Query(_)
            | CaseKind::Metadata { .. }
            | CaseKind::Fingerprint(_)
            | CaseKind::Duplicates(_) => {
                return Err(format!("{} does not belong to the scan suite", case.id));
            }
        };
        measurements.push(measurement);
    }
    Ok(measurements)
}
