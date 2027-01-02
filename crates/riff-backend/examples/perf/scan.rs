//! The scan suite: the real walker, Lofty reader, `SQLite` store, and
//! `ScanService`, wired without `AppRuntime::spawn` and its user-data-dir
//! side effects.

use crate::counters::CountingMetadataReader;
use crate::fixture::{
    FixtureMarker, Workspace, album_dir, database_bytes, open_store, track_path, walk_fixture,
};
use crate::model::{Case, CaseKind, Measurement, Profile, ScanKind, measure_case};
use riff_infra::filesystem::AudioFileScanner;
use riff_infra::media::LoftyMetadataReader;
use riff_infra::store::SqliteStore;
use riff_library::app::scan::build_tracks;
use riff_library::app::scan_service::{SCAN_BATCH_SIZE, ScanOutcome, ScanService, Scans};
use riff_library::app::traits::MetadataReader;
use riff_load_balancer::app::cancel_token::CancelToken;
use riff_load_balancer::app::work_budget::WorkBudget;
use riff_load_balancer::domain::load::LoadProfile;
use riff_persistence::store::{
    LibraryMutationStore, LibraryQueryStore, ListingWindow, ScanOptions, TrackListOrder,
};
use riff_persistence::track::{METADATA_VERSION, TrackId};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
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
    fn start(store: SqliteStore) -> Result<Self, String> {
        Self::start_with(store, Box::new(LoftyMetadataReader::new()), None)
    }

    /// Start one production `ScanService` over `store` with the given reader
    /// and an explicit background-permit count (`None` keeps the default
    /// budget). One shared budget bounds every root the service runs.
    fn start_with(
        store: SqliteStore,
        reader: Box<dyn MetadataReader + Send>,
        cores: Option<usize>,
    ) -> Result<Self, String> {
        let scanner = AudioFileScanner::new();
        let stop = Arc::new(AtomicBool::new(false));
        let budget = cores.map_or_else(WorkBudget::default, |cores| {
            WorkBudget::with_cores(LoadProfile::Full, cores)
        });
        let (scans, worker) = ScanService::new(
            reader,
            Box::new(store.clone()),
            Box::new(store),
            Arc::new(riff_library::test_support::AlwaysAvailable),
            CancelToken::new(),
            budget,
            stop.clone(),
            move |path, cancel, budget| scanner.scan(path, &ScanOptions::default(), cancel, budget),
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

fn scan_track_total(store: &SqliteStore) -> Result<usize, String> {
    store
        .tracks_anchor_page(TrackListOrder::PathAsc, ListingWindow::Start, 0)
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
    let harness = ScanHarness::start(store.clone())?;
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
    let harness = ScanHarness::start(store.clone())?;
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

// ---------------------------------------------------------------------------
// `scan.parallel_roots`: two roots through one `ScanService` and one shared
// `WorkBudget` with two background permits, timed from the first request
// until both roots settle `Complete`.
// ---------------------------------------------------------------------------

/// The `scan.parallel_roots` dataset is `roots=2,files=50000` (smoke
/// `roots=2,files=1000`): `files` counts every file across both roots, so
/// each root gets half.
const PARALLEL_ROOTS: usize = 2;
const PARALLEL_ROOT_NAMES: [&str; PARALLEL_ROOTS] = ["root0", "root1"];
const PARALLEL_PERMIT_CORES: usize = PARALLEL_ROOTS;
const PARALLEL_FIXTURE_KIND: &str = "scan-parallel";
const PARALLEL_FIXTURE_VARIANT: &str = "two-roots-tiny-untagged-wavs-synthetic-layout";
const PARALLEL_NOTES: &str = "two roots scanned concurrently through one ScanService over one shared WorkBudget with two background permits (LoadProfile::Full); one untimed warmup parallel scan over a fresh scratch store warmed the OS file cache and SQLite page cache; each sample uses a fresh scratch directory and fresh empty Application Store; timed from submitting the first root until both roots report Complete; SQLite reaches the DB through WAL; store size is the checkpointed result_bytes";
const REFRESH_FIXTURE_KIND: &str = "scan-refresh";
const REFRESH_FIXTURE_VARIANT: &str = "tiny-untagged-wavs-seeded-store-metadata-current";
const REFRESH_NOTES: &str = "seeded store copied per sample and stamped to METADATA_VERSION - 1, so the freshness filter re-reads every walked file and upserts every Track; one untimed warmup refresh over a copied stamped store warmed the OS file cache and SQLite page cache; the seed scan is untimed fixture generation; timed from submitting the root until Complete; store size is the checkpointed result_bytes";
const WAV_DATA_BYTES: usize = 1_600;

/// One tiny valid PCM WAV: mono 8 kHz 16-bit, `WAV_DATA_BYTES` of silence.
fn tiny_wav_bytes() -> Vec<u8> {
    let data_bytes = u32::try_from(WAV_DATA_BYTES).unwrap_or(u32::MAX);
    let mut bytes = Vec::with_capacity(44 + WAV_DATA_BYTES);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&8_000u32.to_le_bytes());
    bytes.extend_from_slice(&16_000u32.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_bytes.to_le_bytes());
    bytes.resize(44 + WAV_DATA_BYTES, 0);
    bytes
}

/// Write `count` tiny untagged WAVs under `root` in the synthetic
/// artist/album/track layout, reusing the parent directory between
/// consecutive tracks so a 50,000-file fixture does not stat per file.
fn write_tiny_wav_root(root: &Path, count: usize) -> Result<(), String> {
    let wav = tiny_wav_bytes();
    let mut last_dir: Option<PathBuf> = None;
    for index in 0..count {
        let dir = album_dir(root, index);
        if last_dir.as_deref() != Some(dir.as_path()) {
            std::fs::create_dir_all(&dir)
                .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
            last_dir = Some(dir);
        }
        let path = track_path(root, index);
        std::fs::write(&path, &wav)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    }
    Ok(())
}

/// Files per root for the parallel-roots dataset: the dataset's `files` is
/// the total across both roots.
fn parallel_files_per_root(total_files: usize) -> Result<usize, String> {
    if !total_files.is_multiple_of(PARALLEL_ROOTS) {
        return Err(format!(
            "parallel-roots dataset {total_files} is not divisible by {PARALLEL_ROOTS} roots"
        ));
    }
    Ok(total_files / PARALLEL_ROOTS)
}

/// Resolve the `files=<n>` dataset size from a case's dataset string
/// (`files=50000`, `roots=2,files=50000`), so the registry — not this
/// module — owns the profile sizes.
fn dataset_files(case: &Case) -> Result<usize, String> {
    case.dataset
        .split(',')
        .filter_map(|part| part.trim().strip_prefix("files="))
        .find_map(|value| value.trim().parse::<usize>().ok())
        .ok_or_else(|| format!("{} has no usable files=<n> dataset", case.id))
}

/// Ensure the cached `scan-parallel-<total>` fixture: a directory holding
/// `root0/` and `root1/`, each with half the total files.
fn ensure_parallel_roots_fixture(
    workspace: &Workspace,
    total_files: usize,
) -> Result<Vec<PathBuf>, String> {
    let per_root = parallel_files_per_root(total_files)?;
    let marker =
        FixtureMarker::new(PARALLEL_FIXTURE_KIND, total_files).variant(PARALLEL_FIXTURE_VARIANT);
    let dir = marker.ensure_in(workspace, |tmp| {
        for name in PARALLEL_ROOT_NAMES {
            write_tiny_wav_root(&tmp.join(name), per_root)?;
        }
        Ok(())
    })?;
    let roots: Vec<PathBuf> = PARALLEL_ROOT_NAMES
        .iter()
        .map(|name| dir.join(name))
        .collect();
    for root in &roots {
        if !root.is_dir() {
            return Err(format!(
                "parallel-roots fixture root {} is missing",
                root.display()
            ));
        }
    }
    Ok(roots)
}

/// Outcomes gathered while both roots settle, keyed by the submitted root
/// index. A root settles once; a second `Complete` for the same root is an
/// error, and a `Failed` outcome fails the trial.
#[derive(Default)]
struct SettledOutcomes {
    complete: HashMap<usize, usize>,
    progress: [usize; PARALLEL_ROOTS],
}

impl SettledOutcomes {
    fn record(&mut self, roots: &[PathBuf], outcome: ScanOutcome) -> Result<(), String> {
        let (path, files) = match &outcome {
            ScanOutcome::Complete {
                path, total_files, ..
            } => (path, *total_files),
            ScanOutcome::Progress { path, files_found } => (path, *files_found),
            ScanOutcome::Failed { path, reason, .. } => {
                return Err(format!("scan of {} failed: {reason}", path.display()));
            }
        };
        let root = roots
            .iter()
            .position(|candidate| candidate == path)
            .ok_or_else(|| format!("scan outcome for unknown root {}", path.display()))?;
        match outcome {
            ScanOutcome::Complete { .. } => {
                if self.complete.insert(root, files).is_some() {
                    return Err(format!("root {} completed twice", path.display()));
                }
            }
            ScanOutcome::Progress { .. } => {
                if let Some(seen) = self.progress.get_mut(root) {
                    if files < *seen {
                        return Err(format!(
                            "root {} progress went backwards: {files} < {seen}",
                            path.display()
                        ));
                    }
                    *seen = files;
                }
            }
            ScanOutcome::Failed { .. } => unreachable!("handled by the match above"),
        }
        Ok(())
    }

    fn is_settled(&self) -> bool {
        self.complete.len() == PARALLEL_ROOTS
    }

    fn total_files(&self, index: usize) -> Option<usize> {
        self.complete.get(&index).copied()
    }
}

/// Submit both roots to one `ScanService` and time until both settle
/// `Complete`. Returns the elapsed nanoseconds and each root's reported file
/// total in submission order. Fails on `Failed`, a timeout, or a root that
/// reports progress/completion outside the two submitted roots.
fn timed_parallel_scan(
    scans: &ScanService,
    roots: &[PathBuf],
    started: Instant,
) -> Result<(u64, [usize; PARALLEL_ROOTS]), String> {
    let mut settled = SettledOutcomes::default();
    loop {
        for outcome in scans.poll() {
            settled.record(roots, outcome)?;
        }
        if settled.is_settled() {
            let elapsed_ns = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
            let cleanup_start = Instant::now();
            while roots.iter().any(|root| scans.is_scanning(root)) {
                if cleanup_start.elapsed() > Duration::from_secs(5) {
                    return Err(
                        "both roots completed but the worker never cleared them".to_string()
                    );
                }
                std::thread::yield_now();
            }
            let mut reported = [0usize; PARALLEL_ROOTS];
            for (index, slot) in reported.iter_mut().enumerate() {
                *slot = settled
                    .total_files(index)
                    .ok_or_else(|| format!("root index {index} never completed"))?;
            }
            return Ok((elapsed_ns, reported));
        }
        if started.elapsed() > SCAN_TIMEOUT {
            return Err(format!(
                "parallel roots did not settle within {}s",
                SCAN_TIMEOUT.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Verify a settled parallel scan against the store: each root reported its
/// expected total, the store holds exactly `total_files` Tracks, and every
/// stored Track lives under one of the two roots (the folder-tree counts sum
/// to the total with no foreign path left over).
fn verify_parallel_store(
    store: &SqliteStore,
    roots: &[PathBuf],
    reported: &[usize; PARALLEL_ROOTS],
    per_root: usize,
    total_files: usize,
) -> Result<(), String> {
    for (index, files) in reported.iter().enumerate() {
        if *files != per_root {
            return Err(format!(
                "root{index} reported {files} files, expected {per_root}"
            ));
        }
    }
    let stored = scan_track_total(store)?;
    if stored != total_files {
        return Err(format!(
            "parallel scan committed {stored} tracks, expected {total_files}"
        ));
    }
    let all_ids = store
        .all_track_ids()
        .map_err(|error| format!("cannot list stored track ids: {error}"))?;
    if all_ids.len() != total_files {
        return Err(format!(
            "all_track_ids returned {} ids, expected {total_files}",
            all_ids.len()
        ));
    }
    let mut under_roots = 0usize;
    for root in roots {
        let count = store
            .track_ids_in_folder_tree(root)
            .map_err(|error| format!("cannot count tracks under {}: {error}", root.display()))?
            .len();
        if count != per_root {
            return Err(format!(
                "store holds {count} tracks under {}, expected {per_root}",
                root.display()
            ));
        }
        under_roots += count;
    }
    if under_roots != total_files {
        return Err(format!(
            "the two roots hold {under_roots} stored tracks, expected {total_files}; a foreign path exists"
        ));
    }
    Ok(())
}

/// One timed parallel-roots sample: fresh scratch directory + fresh empty
/// store, one `ScanService` with two background permits, submit both roots,
/// wait for both to settle, then verify and checkpoint.
fn parallel_trial(
    workspace: &Workspace,
    roots: &[PathBuf],
    per_root: usize,
    total_files: usize,
) -> Result<(u64, u64, [usize; PARALLEL_ROOTS]), String> {
    let dir = workspace.scratch_dir("perf-parallel-")?;
    let db_path = dir.path().join("scan.sqlite3");
    let store = open_store(&db_path)?;
    let harness = ScanHarness::start_with(
        store.clone(),
        Box::new(LoftyMetadataReader::new()),
        Some(PARALLEL_PERMIT_CORES),
    )?;
    let started = Instant::now();
    for root in roots {
        harness.scans.request(root.clone());
    }
    let (elapsed_ns, reported) = timed_parallel_scan(&harness.scans, roots, started)?;
    verify_parallel_store(&store, roots, &reported, per_root, total_files)?;
    drop(harness);
    checkpoint(&store)?;
    drop(store);
    Ok((elapsed_ns, database_bytes(&db_path), reported))
}

/// Measure `scan.parallel_roots`: one untimed warmup parallel scan, then
/// `runs` timed fresh-store samples. The notes name the warmup and every
/// root/store count.
pub fn parallel_roots_measurement(
    workspace: &Workspace,
    case: &Case,
    runs: usize,
) -> Result<Measurement, String> {
    let total_files = dataset_files(case)?;
    if total_files < PARALLEL_ROOTS {
        return Err(format!(
            "{} dataset {total_files} cannot split across {PARALLEL_ROOTS} roots",
            case.id
        ));
    }
    let per_root = parallel_files_per_root(total_files)?;
    let roots = ensure_parallel_roots_fixture(workspace, total_files)?;
    // Untimed warmup: warms the OS file cache and SQLite page cache.
    let _ = parallel_trial(workspace, &roots, per_root, total_files)?;
    let mut samples = Vec::with_capacity(runs);
    let mut errors = 0usize;
    let mut result_bytes = 0u64;
    let mut reported = [0usize; PARALLEL_ROOTS];
    let mut stored_tracks = 0usize;
    for _ in 0..runs {
        match parallel_trial(workspace, &roots, per_root, total_files) {
            Ok((ns, bytes, roots_reported)) => {
                samples.push(ns);
                result_bytes = result_bytes.max(bytes);
                reported = roots_reported;
                stored_tracks = total_files;
            }
            Err(error) => {
                errors += 1;
                eprintln!("# {} trial failed: {error}", case.id);
            }
        }
    }
    let notes = format!(
        "{PARALLEL_NOTES}; roots={PARALLEL_ROOTS}; files_per_root={per_root}; total_files={total_files}; stored_tracks={stored_tracks}; root0_files={}; root1_files={}",
        reported[0], reported[1]
    );
    let mut measurement = Measurement::from_samples(
        case,
        samples,
        errors,
        runs,
        Some(u64::try_from(total_files).unwrap_or(u64::MAX)),
        Some("files"),
        notes,
    );
    if result_bytes > 0 {
        measurement.result_bytes = Some(result_bytes);
    }
    Ok(measurement)
}

// ---------------------------------------------------------------------------
// `scan.metadata_refresh`: a populated store whose stored metadata_version is
// stale, rescanned through the production pipeline with a counting reader.
// ---------------------------------------------------------------------------

/// A cached `scan-refresh-<files>` fixture: one root of tiny untagged WAVs
/// plus the seeded store snapshot produced by scanning that root once untimed
/// through the production pipeline (metadata version current, checkpointed).
struct RefreshFixture {
    root: PathBuf,
    db_path: PathBuf,
}

fn ensure_refresh_fixture(workspace: &Workspace, files: usize) -> Result<RefreshFixture, String> {
    let marker = FixtureMarker::new(REFRESH_FIXTURE_KIND, files).variant(REFRESH_FIXTURE_VARIANT);
    let dir = marker.ensure_in(workspace, |tmp| build_refresh_fixture(tmp, files))?;
    let root = dir.join("library");
    if !root.is_dir() {
        return Err(format!(
            "scan-refresh fixture {} is missing its root",
            dir.display()
        ));
    }
    let db_path = dir.join("riff.sqlite3");
    if !seeded_store_matches(&db_path, &root, files)? {
        build_seeded_store(&db_path, &root, files)?;
    }
    Ok(RefreshFixture { root, db_path })
}

/// Build the refresh fixture's file tree. The seeded store is built after the
/// cached directory is renamed into place (see [`build_seeded_store`]), so its
/// stored Track paths match the final root instead of the build temp dir.
fn build_refresh_fixture(tmp: &Path, files: usize) -> Result<(), String> {
    write_tiny_wav_root(&tmp.join("library"), files)?;
    Ok(())
}

/// Whether the cached seeded store exists, holds `files` Tracks, and every
/// stored Track path lives under the final fixture `root` (a stale snapshot
/// built against the build temp dir fails this and is rebuilt).
fn seeded_store_matches(db_path: &Path, root: &Path, files: usize) -> Result<bool, String> {
    if !db_path.is_file() {
        return Ok(false);
    }
    let store = open_store(db_path)?;
    let ids = store
        .all_track_ids()
        .map_err(|error| format!("cannot list seeded store tracks: {error}"))?;
    if ids.len() != files {
        return Ok(false);
    }
    Ok(ids.iter().all(|id| Path::new(&id.0).starts_with(root)))
}

/// Build the seeded store snapshot at its final cached path by scanning the
/// final root once untimed through the production pipeline, then checkpoint it
/// so the snapshot has no WAL file.
fn build_seeded_store(db_path: &Path, root: &Path, files: usize) -> Result<(), String> {
    let building = db_path.with_extension("sqlite3.building");
    if building.exists() {
        std::fs::remove_file(&building)
            .map_err(|error| format!("cannot clean {}: {error}", building.display()))?;
    }
    let store = open_store(&building)?;
    let harness =
        ScanHarness::start_with(store.clone(), Box::new(LoftyMetadataReader::new()), None)?;
    let (_, total_files) = timed_scan_with_total(&harness.scans, root)?;
    let stored = scan_track_total(&store)?;
    if total_files != files || stored != files {
        return Err(format!(
            "seeding scan reported {total_files} and stored {stored}, expected {files}"
        ));
    }
    let version = store
        .metadata_version()
        .map_err(|error| format!("cannot read the seeded metadata version: {error}"))?;
    if version != METADATA_VERSION {
        return Err(format!(
            "seeded store metadata version is {version}, expected {METADATA_VERSION}"
        ));
    }
    checkpoint(&store)?;
    drop(harness);
    drop(store);
    std::fs::rename(&building, db_path).map_err(|error| {
        format!(
            "cannot move the seeded store to {}: {error}",
            db_path.display()
        )
    })?;
    Ok(())
}

/// Copy the cached seeded store (no WAL after its checkpoint) into a scratch
/// directory and open it. Fails if the copy does not open cleanly.
fn copy_seeded_store(source: &Path, destination: &Path) -> Result<SqliteStore, String> {
    std::fs::copy(source, destination).map_err(|error| {
        format!(
            "cannot copy the seeded store {} to {}: {error}",
            source.display(),
            destination.display()
        )
    })?;
    let store = open_store(destination)?;
    let version = store
        .metadata_version()
        .map_err(|error| format!("cannot read the copied metadata version: {error}"))?;
    if version != METADATA_VERSION {
        return Err(format!(
            "copied seeded store metadata version is {version}, expected {METADATA_VERSION}"
        ));
    }
    Ok(store)
}

/// One timed metadata-refresh sample: copy the seeded store, stamp its
/// metadata version to `METADATA_VERSION - 1`, run the production scan with a
/// counting reader, then verify the full re-read and the stamped-forward store.
fn refresh_trial(
    workspace: &Workspace,
    fixture: &RefreshFixture,
    files: usize,
) -> Result<(u64, u64, u64), String> {
    let dir = workspace.scratch_dir("perf-refresh-")?;
    let db_path = dir.path().join("riff.sqlite3");
    let mut store = copy_seeded_store(&fixture.db_path, &db_path)?;
    let stale = METADATA_VERSION.saturating_sub(1);
    store
        .stamp_metadata_version(stale)
        .map_err(|error| format!("cannot stamp the metadata version: {error}"))?;
    checkpoint(&store)?;
    let db_size_before = database_bytes(&db_path);
    let reader = CountingMetadataReader::new(LoftyMetadataReader::new());
    let read_counter = reader.counters().read_for_scan.clone();
    let harness = ScanHarness::start_with(store.clone(), Box::new(reader), None)?;
    let (elapsed_ns, total_files) = timed_scan_with_total(&harness.scans, &fixture.root)?;
    if total_files != files {
        return Err(format!(
            "refresh scan reported {total_files} files, expected {files}"
        ));
    }
    let stored = scan_track_total(&store)?;
    if stored != files {
        return Err(format!(
            "refresh scan left {stored} stored tracks, expected {files}"
        ));
    }
    let version = store
        .metadata_version()
        .map_err(|error| format!("cannot read the refreshed metadata version: {error}"))?;
    if version != METADATA_VERSION {
        return Err(format!(
            "refresh left metadata version {version}, expected {METADATA_VERSION}"
        ));
    }
    let reads = read_counter.get();
    if reads != u64::try_from(files).unwrap_or(u64::MAX) {
        return Err(format!(
            "counting reader observed {reads} read_for_scan calls, expected {files}"
        ));
    }
    drop(harness);
    checkpoint(&store)?;
    let db_size_after = database_bytes(&db_path);
    drop(store);
    Ok((elapsed_ns, db_size_before, db_size_after))
}

/// Measure `scan.metadata_refresh`: one untimed warmup refresh over a copied
/// stamped store, then `runs` timed samples. The notes name the warmup and
/// every refresh count.
pub fn metadata_refresh_measurement(
    workspace: &Workspace,
    case: &Case,
    runs: usize,
) -> Result<Measurement, String> {
    let files = dataset_files(case)?;
    let fixture = ensure_refresh_fixture(workspace, files)?;
    // Untimed warmup: warms the OS file cache and SQLite page cache.
    let _ = refresh_trial(workspace, &fixture, files)?;
    let mut samples = Vec::with_capacity(runs);
    let mut errors = 0usize;
    let mut db_size_before = 0u64;
    let mut db_size_after = 0u64;
    for _ in 0..runs {
        match refresh_trial(workspace, &fixture, files) {
            Ok((ns, before, after)) => {
                samples.push(ns);
                db_size_before = before;
                db_size_after = after;
            }
            Err(error) => {
                errors += 1;
                eprintln!("# {} trial failed: {error}", case.id);
            }
        }
    }
    let stale = METADATA_VERSION.saturating_sub(1);
    let notes = format!(
        "{REFRESH_NOTES}; files={files}; metadata_version_from={stale}; metadata_version_to={METADATA_VERSION}; tracks={files}; db_size_before={db_size_before}; db_size_after={db_size_after}"
    );
    let mut measurement = Measurement::from_samples(
        case,
        samples,
        errors,
        runs,
        Some(u64::try_from(files).unwrap_or(u64::MAX)),
        Some("files"),
        notes,
    );
    if db_size_after > 0 {
        measurement.result_bytes = Some(db_size_after);
    }
    Ok(measurement)
}

#[allow(clippy::too_many_lines)]
pub fn run_scan_suite(
    profile: Profile,
    cases: &[Case],
    runs: usize,
    workspace: &Workspace,
) -> Result<Vec<Measurement>, String> {
    let expected = profile.scan_files();
    // The six original scan cases share one 100k-file fixture, a full walk,
    // and (for warm/lookup) a seeded store. A run selecting only the new
    // parallel/refresh cases must not build or walk any of that, so the
    // shared setup is built only when a selected case needs it.
    let needs_shared_fixture = cases.iter().any(|case| {
        matches!(
            case.kind,
            CaseKind::Scan(
                ScanKind::WalkOnly
                    | ScanKind::ColdEndToEnd
                    | ScanKind::WarmEndToEnd
                    | ScanKind::Lookup
                    | ScanKind::MetadataReads
                    | ScanKind::Commit
            )
        )
    });
    let (fixture, walked, seeded) = if needs_shared_fixture {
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
        (Some(fixture), walked, seeded)
    } else {
        (None, Vec::new(), None)
    };
    let shared_root = fixture.as_ref().map(|fixture| fixture.root.as_path());
    let mut measurements = Vec::with_capacity(cases.len());
    for case in cases {
        let measurement = match case.kind {
            CaseKind::Scan(ScanKind::WalkOnly) => {
                let root = shared_root.ok_or("shared scan fixture missing")?;
                let scanner = AudioFileScanner::new();
                let cancel = riff_load_balancer::app::cancel_token::CancelToken::new();
                measure_case(
                    case,
                    runs,
                    Some(u64::try_from(expected).unwrap_or(u64::MAX)),
                    Some("files"),
                    WALK_NOTES,
                    || {
                        let walk_budget =
                            riff_load_balancer::app::work_budget::WorkBudget::default();
                        let found =
                            scanner.scan(root, &ScanOptions::default(), &cancel, &walk_budget);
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
                let root = shared_root.ok_or("shared scan fixture missing")?;
                cold_scan_measurement(workspace, case, root, expected, runs, COLD_NOTES)?
            }
            CaseKind::Scan(ScanKind::WarmEndToEnd) => {
                let root = shared_root.ok_or("shared scan fixture missing")?;
                let seeded = seeded.as_ref().ok_or("seeded scan store missing")?;
                measure_warm_scan(seeded, root, expected, case, runs)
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
            CaseKind::Scan(ScanKind::ParallelRoots) => {
                parallel_roots_measurement(workspace, case, runs)?
            }
            CaseKind::Scan(ScanKind::MetadataRefresh) => {
                metadata_refresh_measurement(workspace, case, runs)?
            }
            // Everything else that is not a scan case is rejected here.
            _ => {
                return Err(format!("{} does not belong to the scan suite", case.id));
            }
        };
        measurements.push(measurement);
    }
    Ok(measurements)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Suite;
    use riff_library::app::scan_service::ScanTrigger;

    fn parallel_case(dataset: &str) -> Case {
        Case {
            id: "scan.parallel_roots",
            group: "scan",
            suite: Suite::Scan,
            dataset: dataset.to_string(),
            tier: "default",
            kind: CaseKind::Scan(ScanKind::ColdEndToEnd),
        }
    }

    #[test]
    fn tiny_wav_is_a_valid_pcm_header() {
        let wav = tiny_wav_bytes();
        assert_eq!(wav.len(), 44 + WAV_DATA_BYTES);
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(
            u32::from_le_bytes(wav[40..44].try_into().unwrap()),
            u32::try_from(WAV_DATA_BYTES).unwrap()
        );
        assert_eq!(
            u32::from_le_bytes(wav[4..8].try_into().unwrap()),
            u32::try_from(36 + WAV_DATA_BYTES).unwrap()
        );
    }

    #[test]
    fn parallel_files_per_root_splits_the_dataset() {
        assert_eq!(parallel_files_per_root(1_000).unwrap(), 500);
        assert_eq!(parallel_files_per_root(50_000).unwrap(), 25_000);
        assert!(parallel_files_per_root(1_001).is_err());
    }

    #[test]
    fn dataset_files_reads_the_files_key_from_either_dataset_shape() {
        assert_eq!(dataset_files(&parallel_case("files=1000")).unwrap(), 1_000);
        assert_eq!(
            dataset_files(&parallel_case("roots=2,files=1000")).unwrap(),
            1_000
        );
        assert_eq!(
            dataset_files(&parallel_case("roots=2,files=50000")).unwrap(),
            50_000
        );
        assert!(dataset_files(&parallel_case("tracks=500")).is_err());
    }

    #[test]
    fn outcome_recorder_requires_both_roots_and_rejects_failures() {
        let roots = vec![PathBuf::from("r0"), PathBuf::from("r1")];
        let mut settled = SettledOutcomes::default();
        settled
            .record(
                &roots,
                ScanOutcome::Progress {
                    path: roots[0].clone(),
                    files_found: 10,
                },
            )
            .unwrap();
        assert!(
            settled
                .record(
                    &roots,
                    ScanOutcome::Progress {
                        path: roots[0].clone(),
                        files_found: 5,
                    },
                )
                .is_err()
        );
        settled
            .record(
                &roots,
                ScanOutcome::Complete {
                    path: roots[0].clone(),
                    total_files: 500,
                    trigger: ScanTrigger::Automatic,
                },
            )
            .unwrap();
        assert!(!settled.is_settled());
        assert!(
            settled
                .record(
                    &roots,
                    ScanOutcome::Failed {
                        path: roots[1].clone(),
                        reason: "boom".to_string(),
                        trigger: ScanTrigger::Automatic,
                    },
                )
                .is_err()
        );
        assert!(
            settled
                .record(
                    &roots,
                    ScanOutcome::Complete {
                        path: PathBuf::from("foreign"),
                        total_files: 0,
                        trigger: ScanTrigger::Automatic,
                    },
                )
                .is_err()
        );
        settled
            .record(
                &roots,
                ScanOutcome::Complete {
                    path: roots[1].clone(),
                    total_files: 500,
                    trigger: ScanTrigger::Automatic,
                },
            )
            .unwrap();
        assert!(settled.is_settled());
        assert_eq!(settled.total_files(0), Some(500));
        assert_eq!(settled.total_files(1), Some(500));
    }
}
