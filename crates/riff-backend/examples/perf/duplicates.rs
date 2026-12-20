//! The duplicates suite: production blocking and matching over stored
//! fingerprints at 10,000 and 50,000 Tracks, checked against the fixed Gate 0
//! budgets.
//!
//! The fixture is a fresh `SQLite` Application Store seeded once per work dir:
//! every Track has a distinct deterministic 3-minute-shaped fingerprint
//! (about 1,450 sub-fingerprints, compressed through the production adapter),
//! except every `SEEDED_GROUP_STRIDE`-th Track, which is an exact copy of the
//! previous Track — a seeded duplicate group. Each sample copies the cached
//! fixture, then times production matching (`match_pending_observed`, the
//! function `FingerprintPass::match_pending` calls) through the production
//! store ports. Verification proves every seeded pair was a blocking candidate
//! and verified, the stored edges equal the seeded pairs, candidate pairs stay
//! below the Gate 0 bound, and wall time and peak RSS stay within budget.

use crate::fixture::{Marker, Workspace, fingerprint_track_path};
use crate::model::{Case, CaseKind, DuplicatesKind, Measurement};
use crate::resources::peak_working_set_bytes;
use riff_backend::app::duplicate_detection::{MATCH_PAGE_SIZE, match_pending_observed};
use riff_backend::app::traits::AudioFingerprinter;
use riff_infra::audio::ChromaprintFingerprinter;
use riff_infra::audio::fingerprinter::CURRENT_ALGORITHM_VERSION;
use riff_infra::store::SqliteStore;
use riff_persistence::errors::StoreError;
use riff_persistence::fingerprint::{
    DuplicateEdge, FingerprintMutationStore, FingerprintQueryStore, FingerprintRecord,
    FingerprintStatus, FingerprintWrite, StoredFingerprint,
};
use riff_persistence::store::{LibraryMutationStore, StoreChanged, StoreGeneration};
use riff_persistence::track::{Track, TrackId, TrackMetadata};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Raw sub-fingerprint count of one synthetic 3-minute Track (about 8.08
/// hashes per second for 180 seconds).
const MATCH_HASHES: usize = 1_450;
/// Every Nth Track is a copy of Track N-1; the other Tracks are distinct.
const SEEDED_GROUP_STRIDE: usize = 100;
/// Fingerprint rows committed per `apply_fingerprint_batch` call while
/// building the fixture store.
const SEED_BATCH_SIZE: usize = 500;
/// Gate 0 fixed budgets (docs/engineering/fingerprint-gate0.md).
const TIME_BUDGET_10K_NS: u64 = 15 * 1_000_000_000;
const TIME_BUDGET_50K_NS: u64 = 90 * 1_000_000_000;
const RSS_BUDGET_10K_BYTES: u64 = 768 * 1024 * 1024;
const RSS_BUDGET_50K_BYTES: u64 = 1_536 * 1024 * 1024;
const CANDIDATE_BUDGET_10K: u64 = 50_000;
const CANDIDATE_BUDGET_50K: u64 = 1_250_000;

const MATCH_NOTES: &str = "production SqliteStore fixture with one distinct 3-minute-shaped compressed fingerprint per Track (1450 raw hashes) except every 100th Track, which copies its predecessor; each sample copies the fixture store and times production matching (blocking, decompression, full verification, apply_match_batch commits) through counting store ports; budgets fixed by Gate 0";

/// Deterministic distinct fingerprint sequence for one Track seed.
fn sequence(seed: u64) -> Vec<u32> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..MATCH_HASHES)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 32) as u32
        })
        .collect()
}

fn open_store(db_path: &Path) -> Result<SqliteStore, String> {
    let (changes_tx, changes_rx) = crossbeam_channel::unbounded::<StoreChanged>();
    let store = SqliteStore::open_and_migrate(db_path, changes_tx)
        .map_err(|error| format!("cannot open {}: {error}", db_path.display()))?;
    drop(changes_rx);
    Ok(store)
}

/// Build the fixture store once: `count` Tracks seeded as `tracks` rows with
/// ready, unmatched fingerprint rows and `count / SEEDED_GROUP_STRIDE` seeded
/// duplicate copies.
fn build_fixture_db(db_path: &Path, count: usize) -> Result<(), String> {
    let mut store = open_store(db_path)?;
    let fingerprinter = ChromaprintFingerprinter::new();
    let root = PathBuf::from(crate::fixture::LIBRARY_ROOT);
    let mut blobs: Vec<Vec<u8>> = Vec::with_capacity(count);
    for index in 0..count {
        if index % SEEDED_GROUP_STRIDE == SEEDED_GROUP_STRIDE - 1 {
            blobs.push(blobs[index - 1].clone());
        } else {
            let raw = sequence(index as u64);
            blobs.push(
                fingerprinter
                    .compress_fingerprint(&raw)
                    .map_err(|error| format!("cannot compress fixture fingerprint: {error}"))?,
            );
        }
    }

    for chunk_start in (0..count).step_by(SEED_BATCH_SIZE) {
        let chunk_end = (chunk_start + SEED_BATCH_SIZE).min(count);
        let tracks: Vec<Track> = (chunk_start..chunk_end)
            .map(|index| fixture_track(&root, index))
            .collect();
        store
            .apply_scan_batch(&tracks)
            .map_err(|error| format!("cannot seed fixture Tracks: {error}"))?;
        let writes: Vec<FingerprintWrite> = (chunk_start..chunk_end)
            .map(|index| FingerprintWrite {
                path: TrackId::from_path(&fingerprint_track_path(&root, index)),
                algorithm_version: CURRENT_ALGORITHM_VERSION,
                duration_nanos: Some(180_000_000_000),
                source_len: 1_000_000,
                source_mtime_nanos: Some(1_700_000_000_000_000_000),
                status: FingerprintStatus::Ready,
                fingerprint: Some(blobs[index].clone()),
                error: None,
            })
            .collect();
        store
            .apply_fingerprint_batch(&writes)
            .map_err(|error| format!("cannot seed fixture fingerprints: {error}"))?;
    }
    store
        .with_connection(|conn| conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)"))
        .map_err(|error| format!("cannot checkpoint the fixture store: {error}"))?;
    Ok(())
}

fn fixture_track(root: &Path, index: usize) -> Track {
    let path = fingerprint_track_path(root, index);
    let artist = crate::fixture::artist_name(index / crate::fixture::TRACKS_PER_ARTIST);
    let metadata = TrackMetadata {
        title: Some(format!("Song {index:06}")),
        artist: Some(artist.clone()),
        album: Some(crate::fixture::album_title(
            (index / crate::fixture::TRACKS_PER_ALBUM) % crate::fixture::ALBUMS_PER_ARTIST,
        )),
        album_artist: Some(artist),
        track_number: Some(
            u32::try_from(index % crate::fixture::TRACKS_PER_ALBUM + 1).unwrap_or(1),
        ),
        disc_number: Some(1),
        ..TrackMetadata::default()
    };
    Track::fresh_scan(
        TrackId::from_path(&path),
        path,
        metadata,
        Some(Duration::from_secs(180)),
        Some(44_100),
        Some(2),
        Some(std::time::UNIX_EPOCH + Duration::from_secs(index as u64)),
    )
}

fn ensure_match_fixture(workspace: &Workspace, count: usize) -> Result<PathBuf, String> {
    let marker = Marker::new("duplicates-match", count, Some("3min-xorshift-v1"));
    let dir =
        workspace.ensure_fixture_cached(&format!("duplicates-match-{count}"), &marker, |tmp| {
            build_fixture_db(&tmp.join("riff.sqlite3"), count)
        })?;
    Ok(dir.join("riff.sqlite3"))
}

/// Counting fingerprint query port: delegates to a real store clone and
/// counts every read call matching issues.
struct CountingQueries {
    inner: SqliteStore,
    reads: Arc<AtomicU64>,
}

impl CountingQueries {
    fn count(&self) {
        self.reads.fetch_add(1, Ordering::Relaxed);
    }
}

impl FingerprintQueryStore for CountingQueries {
    fn fingerprint_generation(&self) -> StoreGeneration {
        self.inner.fingerprint_generation()
    }

    fn fingerprint_record(&self, path: &TrackId) -> Result<Option<FingerprintRecord>, StoreError> {
        self.count();
        self.inner.fingerprint_record(path)
    }

    fn fingerprint_metadata(
        &self,
        path: &TrackId,
    ) -> Result<Option<riff_persistence::fingerprint::FingerprintMetadata>, StoreError> {
        self.count();
        self.inner.fingerprint_metadata(path)
    }

    fn all_fingerprint_metadata(
        &self,
    ) -> Result<Vec<riff_persistence::fingerprint::FingerprintMetadata>, StoreError> {
        self.count();
        self.inner.all_fingerprint_metadata()
    }

    fn fingerprint_metadata_under(
        &self,
        root: &Path,
    ) -> Result<Vec<riff_persistence::fingerprint::FingerprintMetadata>, StoreError> {
        self.count();
        self.inner.fingerprint_metadata_under(root)
    }

    fn ready_fingerprints(
        &self,
        algorithm_version: u32,
        after: Option<&TrackId>,
        limit: usize,
    ) -> Result<Vec<StoredFingerprint>, StoreError> {
        self.count();
        self.inner
            .ready_fingerprints(algorithm_version, after, limit)
    }

    fn duplicate_edges(&self) -> Result<Vec<DuplicateEdge>, StoreError> {
        self.count();
        self.inner.duplicate_edges()
    }
}

struct MatchOutcome {
    elapsed_ns: u64,
    candidates: u64,
    verified_pairs: u64,
    sqlite_reads: u64,
    peak_rss_bytes: Option<u64>,
}

fn seeded_pairs(count: usize, root: &Path) -> HashSet<(TrackId, TrackId)> {
    let mut pairs = HashSet::new();
    for index in 0..count {
        if index % SEEDED_GROUP_STRIDE == SEEDED_GROUP_STRIDE - 1 {
            let a = TrackId::from_path(&fingerprint_track_path(root, index - 1));
            let b = TrackId::from_path(&fingerprint_track_path(root, index));
            let key = if a.0 <= b.0 { (a, b) } else { (b, a) };
            pairs.insert(key);
        }
    }
    pairs
}

#[allow(clippy::too_many_lines)]
fn match_trial(
    workspace: &Workspace,
    fixture_db: &Path,
    count: usize,
    budget_ns: u64,
    rss_budget: u64,
    candidate_budget: u64,
) -> Result<MatchOutcome, String> {
    let dir = workspace.scratch_dir("perf-duplicates-match-")?;
    let db_path = dir.path().join("riff.sqlite3");
    std::fs::copy(fixture_db, &db_path)
        .map_err(|error| format!("cannot copy fixture store: {error}"))?;
    let store = open_store(&db_path)?;

    let reads = Arc::new(AtomicU64::new(0));
    let queries = CountingQueries {
        inner: store.clone(),
        reads: Arc::clone(&reads),
    };
    let mut mutations = store.clone();
    let fingerprinter = ChromaprintFingerprinter::new();
    let root = PathBuf::from(crate::fixture::LIBRARY_ROOT);
    let expected_pairs = seeded_pairs(count, &root);
    let mut found_candidates: HashSet<(TrackId, TrackId)> = HashSet::new();
    let mut candidate_count = 0u64;
    let mut on_candidate = |a: &TrackId, b: &TrackId| {
        candidate_count += 1;
        let key = if a.0 <= b.0 {
            (a.clone(), b.clone())
        } else {
            (b.clone(), a.clone())
        };
        if expected_pairs.contains(&key) {
            found_candidates.insert(key);
        }
    };

    let cancel = AtomicBool::new(false);
    let start = Instant::now();
    let report = match_pending_observed(
        &fingerprinter,
        &queries,
        &mut mutations,
        CURRENT_ALGORITHM_VERSION,
        &cancel,
        &mut |_, _| {},
        &mut on_candidate,
    );
    let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let peak_rss_bytes = peak_working_set_bytes();
    let sqlite_reads = reads.load(Ordering::Relaxed);

    if report.failed > 0 {
        return Err(format!(
            "matching reported {} failures: {:?}",
            report.failed, report.first_failure
        ));
    }
    if report.cancelled {
        return Err("matching reported cancellation".to_string());
    }
    if report.matched != count {
        return Err(format!(
            "matching marked {} of {count} Tracks matched",
            report.matched
        ));
    }
    if report.pending_remaining != 0 {
        return Err(format!(
            "{} Tracks remained pending after matching",
            report.pending_remaining
        ));
    }
    if found_candidates.len() != expected_pairs.len() {
        return Err(format!(
            "only {}/{} seeded duplicate pairs were blocking candidates",
            found_candidates.len(),
            expected_pairs.len()
        ));
    }
    if report.verified_pairs != expected_pairs.len() {
        return Err(format!(
            "matching verified {} pairs, expected the {} seeded pairs",
            report.verified_pairs,
            expected_pairs.len()
        ));
    }
    let edges = store
        .duplicate_edges()
        .map_err(|error| format!("cannot read committed duplicate edges: {error}"))?;
    let stored: HashSet<(TrackId, TrackId)> = edges
        .iter()
        .map(|edge| (edge.track_a.clone(), edge.track_b.clone()))
        .collect();
    if stored != expected_pairs {
        return Err(format!(
            "committed edges hold {} pairs, expected the {} seeded pairs",
            stored.len(),
            expected_pairs.len()
        ));
    }
    let candidates = candidate_count;
    if candidates >= candidate_budget {
        return Err(format!(
            "candidate pairs {candidates} reached the Gate 0 bound of {candidate_budget}"
        ));
    }
    if elapsed_ns > budget_ns {
        return Err(format!(
            "wall time {} ms exceeded the Gate 0 budget of {} ms",
            elapsed_ns / 1_000_000,
            budget_ns / 1_000_000
        ));
    }
    if let Some(rss) = peak_rss_bytes
        && rss > rss_budget
    {
        return Err(format!(
            "peak RSS {} MiB exceeded the Gate 0 budget of {} MiB",
            rss / (1024 * 1024),
            rss_budget / (1024 * 1024)
        ));
    }
    Ok(MatchOutcome {
        elapsed_ns,
        candidates,
        verified_pairs: report.verified_pairs as u64,
        sqlite_reads,
        peak_rss_bytes,
    })
}

fn measure_match(
    workspace: &Workspace,
    case: &Case,
    count: usize,
    runs: usize,
) -> Result<Measurement, String> {
    let fixture_db = ensure_match_fixture(workspace, count)?;
    let (budget_ns, rss_budget, candidate_budget) = match count {
        0..=10_000 => (
            TIME_BUDGET_10K_NS,
            RSS_BUDGET_10K_BYTES,
            CANDIDATE_BUDGET_10K,
        ),
        _ => (
            TIME_BUDGET_50K_NS,
            RSS_BUDGET_50K_BYTES,
            CANDIDATE_BUDGET_50K,
        ),
    };
    let mut samples = Vec::with_capacity(runs);
    let mut errors = 0usize;
    let mut last: Option<MatchOutcome> = None;
    for _ in 0..runs {
        match match_trial(
            workspace,
            &fixture_db,
            count,
            budget_ns,
            rss_budget,
            candidate_budget,
        ) {
            Ok(outcome) => {
                samples.push(outcome.elapsed_ns);
                last = Some(outcome);
            }
            Err(error) => {
                errors += 1;
                eprintln!("# {} trial failed: {error}", case.id);
            }
        }
    }
    let work = Some(u64::try_from(count).unwrap_or(u64::MAX));
    let mut measurement = Measurement::from_samples(
        case,
        samples,
        errors,
        runs,
        work,
        Some("tracks"),
        MATCH_NOTES,
    );
    #[allow(clippy::cast_precision_loss)]
    if let Some(outcome) = last {
        measurement = measurement.with_duplicate_metrics(
            outcome.candidates,
            outcome.verified_pairs,
            outcome.sqlite_reads,
            outcome.peak_rss_bytes,
        );
        let seeded = count / SEEDED_GROUP_STRIDE;
        let per_track = if count > 0 {
            outcome.candidates as f64 / count as f64
        } else {
            0.0
        };
        let all_pairs = (count as u128) * (count as u128 - 1) / 2;
        let candidate_share = if all_pairs > 0 {
            outcome.candidates as f64 / all_pairs as f64 * 100.0
        } else {
            0.0
        };
        let rss = outcome
            .peak_rss_bytes
            .map_or_else(|| "unknown".to_string(), crate::model::format_bytes);
        measurement.notes = format!(
            "{MATCH_NOTES}; tracks={count}; seeded_pairs={seeded}; candidate_pairs={}; verified_pairs={}; sqlite_reads={}; candidates_per_track={per_track:.3}; candidates_pct_of_all_pairs={candidate_share:.4}; peak_rss={rss}; page_size={MATCH_PAGE_SIZE}; wall_budget_ms={}",
            outcome.candidates,
            outcome.verified_pairs,
            outcome.sqlite_reads,
            budget_ns / 1_000_000,
        );
    }
    Ok(measurement)
}

pub fn run_duplicates_suite(
    _profile: crate::model::Profile,
    cases: &[Case],
    runs: usize,
    workspace: &Workspace,
) -> Result<Vec<Measurement>, String> {
    let mut measurements = Vec::with_capacity(cases.len());
    for case in cases {
        let CaseKind::Duplicates(DuplicatesKind::Match { tracks }) = case.kind else {
            return Err(format!(
                "{} does not belong to the duplicates suite",
                case.id
            ));
        };
        measurements.push(measure_match(workspace, case, tracks, runs)?);
    }
    Ok(measurements)
}
