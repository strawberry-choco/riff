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

use crate::fixture::{
    FixtureMarker, Marker, Workspace, database_bytes, duplicate_fixture_track,
    fingerprint_track_path, open_store,
};
use crate::model::{Case, CaseKind, DuplicatesKind, Measurement};
use crate::resources::peak_working_set_bytes;
use riff_backend::app::duplicate_detection::{MATCH_PAGE_SIZE, match_pending_observed};
use riff_backend::app::fingerprint_service::{
    CLEAR_VACUUM_BATCH_PAGES, ClearReport, FingerprintCommand, FingerprintService,
    FingerprintServicePorts, Fingerprints,
};
use riff_backend::app::pass_service::PassServiceLevers;
use riff_backend::app::traits::AudioFingerprinter;
use riff_backend::app::views::{
    DuplicateCoverage, DuplicateGroupView, DuplicateScope, DuplicateScopedView, SessionViews,
};
use riff_infra::audio::ChromaprintFingerprinter;
use riff_infra::audio::fingerprinter::CURRENT_ALGORITHM_VERSION;
use riff_infra::store::SqliteStore;
use riff_load_balancer::app::cancel_token::CancelToken;
use riff_load_balancer::app::work_budget::{LoadProfile, WorkBudget};
use riff_persistence::errors::StoreError;
use riff_persistence::fingerprint::{
    DuplicateEdge, FingerprintMutationStore, FingerprintQueryStore, FingerprintRecord,
    FingerprintStatus, FingerprintWrite, StoreMaintenance, StoredFingerprint, VacuumBytes,
};
use riff_persistence::store::{
    LibraryMutationStore, LibraryQueryStore, PlaylistStore, StoreGeneration,
};
use riff_persistence::track::{Track, TrackId};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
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
/// Copies in every seeded Duplicate Group of the views fixture.
const VIEWS_GROUP_COPIES: usize = 3;
/// Distinct compressed 3-minute-shaped BLOB payloads cycled across the views
/// fixture rows; the projection never reads them, but each row carries a real
/// compressed payload so a BLOB scan would be expensive and observable.
const VIEWS_BLOB_POOL: usize = 8;
/// Matched paths marked per `apply_match_batch` call while building the views
/// fixture store.
const VIEWS_MATCH_BATCH: usize = 500;
/// Warm duplicate projection reads per sample (both `duplicate_groups` and
/// `duplicate_coverage` are called per iteration).
const VIEWS_WARM_CALLS: usize = 1_000;
const VIEWS_EDGE_CONFIDENCE: f64 = 0.92;
const VIEWS_EDGE_OVERLAP: f64 = 0.95;

const MATCH_NOTES: &str = "production SqliteStore fixture with one distinct 3-minute-shaped compressed fingerprint per Track (1450 raw hashes) except every 100th Track, which copies its predecessor; each sample copies the fixture store and times production matching (blocking, decompression, full verification, apply_match_batch commits) through counting store ports; budgets fixed by Gate 0";
const VIEWS_NOTES: &str = "production SqliteStore fixture with 3-copy Duplicate Groups, distinct ready/matched Tracks, pending-match, pending-fingerprint, too-short, and unreadable rows plus non-null compressed fingerprint BLOBs; each sample opens a fresh store connection and times SessionViews construction plus the first duplicate_groups and duplicate_coverage reads, verifies exact groups, sizes, members, evidence, and coverage, and proves via a SQLite authorizer (with a fingerprint_record positive control) that the first read reads no fingerprint BLOB column; warm read time is 1000 cached duplicate_groups + duplicate_coverage pairs per sample";

/// Deterministic distinct fingerprint sequence for one Track seed.
fn sequence(seed: u64) -> Vec<u32> {
    riff_library::test_support::sequence(MATCH_HASHES, seed)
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
            .map(|index| duplicate_fixture_track(&root, index))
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

    let cancel = CancelToken::new();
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
        let measurement = match case.kind {
            CaseKind::Duplicates(DuplicatesKind::Match { tracks }) => {
                measure_match(workspace, case, tracks, runs)?
            }
            CaseKind::Duplicates(DuplicatesKind::Views { tracks }) => {
                measure_views(workspace, case, tracks, runs)?
            }
            CaseKind::Duplicates(DuplicatesKind::Clear { tracks }) => {
                measure_clear(workspace, case, tracks, runs)?
            }
            CaseKind::Duplicates(DuplicatesKind::ViewsScoped { tracks }) => {
                measure_views_scoped(workspace, case, tracks, runs)?
            }
            CaseKind::Duplicates(DuplicatesKind::ViewsDense { tracks, groups }) => {
                measure_views_dense(workspace, case, tracks, groups, runs)?
            }
            _ => {
                return Err(format!(
                    "{} does not belong to the duplicates suite",
                    case.id
                ));
            }
        };
        measurements.push(measurement);
    }
    Ok(measurements)
}

/// One row's seeded fingerprint state in the views fixture. Every 100-Track
/// block holds one 3-copy Duplicate Group (indices 0..3), 93 distinct
/// ready/matched Tracks, one ready row awaiting matching, one Track with no
/// fingerprint row, one too-short row, and one unreadable row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SeedRowKind {
    ReadyMatched,
    ReadyUnmatched,
    Missing,
    TooShort,
    Unreadable,
}

fn seed_row_kind(index: usize) -> SeedRowKind {
    match index % SEEDED_GROUP_STRIDE {
        0..=95 => SeedRowKind::ReadyMatched,
        96 => SeedRowKind::ReadyUnmatched,
        97 => SeedRowKind::Missing,
        98 => SeedRowKind::TooShort,
        _ => SeedRowKind::Unreadable,
    }
}

/// A deterministic ~3-minute-shaped compressed fingerprint. `seed` varies the
/// sequence so the views fixture carries a small pool of realistic-size BLOBs
/// without re-running audio decoding; every BLOB is non-empty and much larger
/// than an empty placeholder, so a BLOB scan would be observable.
fn views_blob_pool(fingerprinter: ChromaprintFingerprinter) -> Result<Vec<Vec<u8>>, String> {
    let mut blobs = Vec::with_capacity(VIEWS_BLOB_POOL);
    for seed in 0..VIEWS_BLOB_POOL {
        let raw = sequence(seed as u64);
        blobs.push(
            fingerprinter
                .compress_fingerprint(&raw)
                .map_err(|error| format!("cannot compress views fixture fingerprint: {error}"))?,
        );
    }
    Ok(blobs)
}

/// The seeded ground truth for one views dataset, kept independent of the
/// projection so verification compares against the fixture's own contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExpectedCoverage {
    total: usize,
    analyzed: usize,
    matched: usize,
    pending_fingerprint: usize,
    pending_match: usize,
    too_short: usize,
    failed: usize,
}

fn expected_group_starts(count: usize) -> Vec<usize> {
    (0..count)
        .step_by(SEEDED_GROUP_STRIDE)
        .filter(|&start| start + VIEWS_GROUP_COPIES <= count)
        .collect()
}

fn expected_group_paths(root: &Path, start: usize) -> Vec<TrackId> {
    (start..start + VIEWS_GROUP_COPIES)
        .map(|index| TrackId::from_path(&fingerprint_track_path(root, index)))
        .collect()
}

fn seeded_group_edges(root: &Path, start: usize) -> Vec<DuplicateEdge> {
    let ids = expected_group_paths(root, start);
    let mut edges = Vec::new();
    for left in 0..ids.len() {
        for right in left + 1..ids.len() {
            let (track_a, track_b) = if ids[left].0 <= ids[right].0 {
                (ids[left].clone(), ids[right].clone())
            } else {
                (ids[right].clone(), ids[left].clone())
            };
            edges.push(DuplicateEdge {
                track_a,
                track_b,
                confidence: VIEWS_EDGE_CONFIDENCE,
                overlap_ratio: VIEWS_EDGE_OVERLAP,
            });
        }
    }
    edges
}

fn seeded_views_edges(count: usize, root: &Path) -> Vec<DuplicateEdge> {
    expected_group_starts(count)
        .into_iter()
        .flat_map(|start| seeded_group_edges(root, start))
        .collect()
}

fn expected_views_coverage(count: usize) -> ExpectedCoverage {
    let mut coverage = ExpectedCoverage {
        total: count,
        analyzed: 0,
        matched: 0,
        pending_fingerprint: 0,
        pending_match: 0,
        too_short: 0,
        failed: 0,
    };
    for index in 0..count {
        match seed_row_kind(index) {
            SeedRowKind::ReadyMatched => {
                coverage.analyzed += 1;
                coverage.matched += 1;
            }
            SeedRowKind::ReadyUnmatched => {
                coverage.analyzed += 1;
                coverage.pending_match += 1;
            }
            SeedRowKind::Missing => coverage.pending_fingerprint += 1,
            SeedRowKind::TooShort => {
                coverage.analyzed += 1;
                coverage.too_short += 1;
            }
            SeedRowKind::Unreadable => coverage.failed += 1,
        }
    }
    coverage
}

fn build_views_fixture_db(db_path: &Path, count: usize) -> Result<(), String> {
    let mut store = open_store(db_path)?;
    let blobs = views_blob_pool(ChromaprintFingerprinter::new())?;
    let root = PathBuf::from(crate::fixture::LIBRARY_ROOT);
    for chunk_start in (0..count).step_by(SEED_BATCH_SIZE) {
        let chunk_end = (chunk_start + SEED_BATCH_SIZE).min(count);
        let tracks: Vec<Track> = (chunk_start..chunk_end)
            .map(|index| duplicate_fixture_track(&root, index))
            .collect();
        store
            .apply_scan_batch(&tracks)
            .map_err(|error| format!("cannot seed views fixture Tracks: {error}"))?;
        let mut writes = Vec::with_capacity(chunk_end - chunk_start);
        for index in chunk_start..chunk_end {
            let kind = seed_row_kind(index);
            if kind == SeedRowKind::Missing {
                continue;
            }
            let (status, fingerprint, error, duration_nanos) = match kind {
                SeedRowKind::ReadyMatched | SeedRowKind::ReadyUnmatched => (
                    FingerprintStatus::Ready,
                    Some(blobs[index % VIEWS_BLOB_POOL].clone()),
                    None,
                    Some(180_000_000_000),
                ),
                SeedRowKind::TooShort => (
                    FingerprintStatus::TooShort,
                    None,
                    None,
                    Some(15_000_000_000),
                ),
                SeedRowKind::Unreadable => (
                    FingerprintStatus::Unreadable,
                    None,
                    Some("fixture file could not be decoded".to_string()),
                    None,
                ),
                SeedRowKind::Missing => unreachable!("missing rows are skipped above"),
            };
            writes.push(FingerprintWrite {
                path: TrackId::from_path(&fingerprint_track_path(&root, index)),
                algorithm_version: CURRENT_ALGORITHM_VERSION,
                duration_nanos,
                source_len: 1_000_000,
                source_mtime_nanos: Some(1_700_000_000_000_000_000),
                status,
                fingerprint,
                error,
            });
        }
        if !writes.is_empty() {
            store
                .apply_fingerprint_batch(&writes)
                .map_err(|error| format!("cannot seed views fixture fingerprints: {error}"))?;
        }
    }
    let edges = seeded_views_edges(count, &root);
    if !edges.is_empty() {
        store
            .apply_match_batch(&edges, &[])
            .map_err(|error| format!("cannot seed views fixture edges: {error}"))?;
    }
    let matched_paths: Vec<TrackId> = (0..count)
        .filter(|&index| seed_row_kind(index) == SeedRowKind::ReadyMatched)
        .map(|index| TrackId::from_path(&fingerprint_track_path(&root, index)))
        .collect();
    for chunk in matched_paths.chunks(VIEWS_MATCH_BATCH) {
        store
            .apply_match_batch(&[], chunk)
            .map_err(|error| format!("cannot mark views fixture Tracks matched: {error}"))?;
    }
    store
        .with_connection(|conn| conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)"))
        .map_err(|error| format!("cannot checkpoint the views fixture store: {error}"))?;
    Ok(())
}

fn ensure_views_fixture(workspace: &Workspace, count: usize) -> Result<PathBuf, String> {
    let marker = Marker::new("duplicates-views", count, Some("3min-xorshift-pool8-v1"));
    let dir =
        workspace.ensure_fixture_cached(&format!("duplicates-views-{count}"), &marker, |tmp| {
            build_views_fixture_db(&tmp.join("riff.sqlite3"), count)
        })?;
    Ok(dir.join("riff.sqlite3"))
}

fn verify_views_result(
    groups: &[DuplicateGroupView],
    coverage: DuplicateCoverage,
    count: usize,
    root: &Path,
) -> Result<(), String> {
    let starts = expected_group_starts(count);
    if groups.len() != starts.len() {
        return Err(format!(
            "duplicate projection returned {} groups, expected {}",
            groups.len(),
            starts.len()
        ));
    }
    for (position, (group, &start)) in groups.iter().zip(starts.iter()).enumerate() {
        let expected_paths = expected_group_paths(root, start);
        let actual_paths: Vec<&str> = group
            .copies
            .iter()
            .map(|copy| copy.track.id.0.as_str())
            .collect();
        let expected_ids: Vec<&str> = expected_paths.iter().map(|id| id.0.as_str()).collect();
        if actual_paths != expected_ids {
            return Err(format!(
                "group {position} holds Tracks {actual_paths:?}, expected {expected_ids:?}"
            ));
        }
        let expected_title = format!("Song {start:06}");
        let expected_artist =
            crate::fixture::artist_name(start / crate::fixture::TRACKS_PER_ARTIST);
        if group.title != expected_title || group.artist != expected_artist {
            return Err(format!(
                "group {position} displays {:?} by {:?}, expected {expected_title:?} by {expected_artist:?}",
                group.title, group.artist
            ));
        }
        if (group.confidence - VIEWS_EDGE_CONFIDENCE).abs() > 1e-9
            || (group.overlap_ratio - VIEWS_EDGE_OVERLAP).abs() > 1e-9
        {
            return Err(format!(
                "group {position} evidence is confidence {} overlap {}, expected {VIEWS_EDGE_CONFIDENCE} / {VIEWS_EDGE_OVERLAP}",
                group.confidence, group.overlap_ratio
            ));
        }
    }
    let expected = expected_views_coverage(count);
    let actual = ExpectedCoverage {
        total: coverage.total,
        analyzed: coverage.analyzed,
        matched: coverage.matched,
        pending_fingerprint: coverage.pending_fingerprint,
        pending_match: coverage.pending_match,
        too_short: coverage.too_short,
        failed: coverage.failed,
    };
    if actual != expected {
        return Err(format!(
            "duplicate coverage is {actual:?}, expected {expected:?}"
        ));
    }
    if coverage.pending() != expected.pending_fingerprint + expected.pending_match {
        return Err(format!(
            "duplicate coverage pending() is {}, expected {}",
            coverage.pending(),
            expected.pending_fingerprint + expected.pending_match
        ));
    }
    if coverage.is_complete() {
        return Err("views fixture coverage unexpectedly reports complete".to_string());
    }
    Ok(())
}

struct ViewsOutcome {
    first_read_ns: u64,
    warm_ns_per_call: u64,
    groups: usize,
    group_tracks: usize,
    coverage: DuplicateCoverage,
    blob_reads: u64,
    metadata_reads: u64,
}

#[allow(clippy::too_many_lines)]
fn views_trial(fixture_db: &Path, count: usize) -> Result<ViewsOutcome, String> {
    let store = open_store(fixture_db)?;
    let root = PathBuf::from(crate::fixture::LIBRARY_ROOT);
    let blob_reads = Arc::new(AtomicU64::new(0));
    let metadata_reads = Arc::new(AtomicU64::new(0));
    {
        let blob_counter = Arc::clone(&blob_reads);
        let metadata_counter = Arc::clone(&metadata_reads);
        store
            .with_connection(|conn| {
                conn.authorizer(Some(move |ctx: rusqlite::hooks::AuthContext<'_>| {
                    if let rusqlite::hooks::AuthAction::Read {
                        table_name,
                        column_name,
                    } = ctx.action
                        && table_name == "track_fingerprints"
                    {
                        metadata_counter.fetch_add(1, Ordering::Relaxed);
                        if column_name == "fingerprint" {
                            blob_counter.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    rusqlite::hooks::Authorization::Allow
                }))?;
                Ok(())
            })
            .map_err(|error| format!("cannot register the SQLite authorizer: {error}"))?;
    }

    // Positive control: a full record read must trip the BLOB counter, proving
    // the authorizer is watching this connection's prepared statements.
    let first_path = TrackId::from_path(&fingerprint_track_path(&root, 0));
    let record = store
        .fingerprint_record(&first_path)
        .map_err(|error| format!("positive-control record read failed: {error}"))?
        .ok_or_else(|| "positive-control fingerprint row is missing".to_string())?;
    if record.fingerprint.as_deref().is_none_or(<[u8]>::is_empty) {
        return Err("positive-control fingerprint record returned no BLOB".to_string());
    }
    if blob_reads.load(Ordering::Relaxed) == 0 {
        return Err(
            "the SQLite authorizer did not observe the positive-control fingerprint BLOB read"
                .to_string(),
        );
    }
    store
        .with_connection(|conn| {
            conn.flush_prepared_statement_cache();
            Ok(())
        })
        .map_err(|error| format!("cannot flush the statement cache before timing: {error}"))?;
    blob_reads.store(0, Ordering::Relaxed);
    metadata_reads.store(0, Ordering::Relaxed);

    let start = Instant::now();
    let mut views = SessionViews::new(
        Box::new(store.clone()) as Box<dyn LibraryQueryStore>,
        Box::new(store.clone()) as Box<dyn PlaylistStore>,
        Box::new(store.clone()) as Box<dyn FingerprintQueryStore>,
        Box::new(store.clone()) as Box<dyn riff_backend::app::store::FidelityStore>,
    );
    views.set_fingerprint_algorithm_version(CURRENT_ALGORITHM_VERSION);
    let groups = views.duplicate_groups(&DuplicateScope::All);
    let coverage = views.duplicate_coverage(&DuplicateScope::All);
    let first_read_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let observed_blob_reads = blob_reads.load(Ordering::Relaxed);
    let observed_metadata_reads = metadata_reads.load(Ordering::Relaxed);
    if observed_blob_reads != 0 {
        return Err(format!(
            "first projection read read the fingerprint BLOB column {observed_blob_reads} times"
        ));
    }
    if observed_metadata_reads == 0 {
        return Err(
            "the SQLite authorizer observed no track_fingerprints metadata reads on the first projection read"
                .to_string(),
        );
    }
    verify_views_result(&groups, coverage, count, &root)?;

    blob_reads.store(0, Ordering::Relaxed);
    metadata_reads.store(0, Ordering::Relaxed);
    let warm_start = Instant::now();
    let mut warm_groups = Arc::clone(&groups);
    let mut warm_coverage = coverage;
    for _ in 0..VIEWS_WARM_CALLS {
        warm_groups = std::hint::black_box(views.duplicate_groups(&DuplicateScope::All));
        warm_coverage = std::hint::black_box(views.duplicate_coverage(&DuplicateScope::All));
    }
    let warm_ns_per_call = u64::try_from(warm_start.elapsed().as_nanos()).unwrap_or(u64::MAX)
        / u64::try_from(VIEWS_WARM_CALLS).unwrap_or(1);
    verify_views_result(&warm_groups, warm_coverage, count, &root)?;
    if blob_reads.load(Ordering::Relaxed) != 0 {
        return Err("warm projection read read the fingerprint BLOB column".to_string());
    }
    if metadata_reads.load(Ordering::Relaxed) != 0 {
        return Err(format!(
            "warm projection read issued {} track_fingerprints metadata reads",
            metadata_reads.load(Ordering::Relaxed)
        ));
    }

    Ok(ViewsOutcome {
        first_read_ns,
        warm_ns_per_call,
        groups: groups.len(),
        group_tracks: groups.iter().map(DuplicateGroupView::track_count).sum(),
        coverage,
        blob_reads: observed_blob_reads,
        metadata_reads: observed_metadata_reads,
    })
}

fn measure_views(
    workspace: &Workspace,
    case: &Case,
    count: usize,
    runs: usize,
) -> Result<Measurement, String> {
    let fixture_db = ensure_views_fixture(workspace, count)?;
    let mut samples = Vec::with_capacity(runs);
    let mut warm_samples = Vec::with_capacity(runs);
    let mut errors = 0usize;
    let mut last: Option<ViewsOutcome> = None;
    for _ in 0..runs {
        match views_trial(&fixture_db, count) {
            Ok(outcome) => {
                samples.push(outcome.first_read_ns);
                warm_samples.push(outcome.warm_ns_per_call);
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
        VIEWS_NOTES,
    );
    if let Some(outcome) = last {
        let warm_median =
            crate::model::summarize(&warm_samples).map_or(0, |summary| summary.median);
        let coverage = outcome.coverage;
        measurement.notes = format!(
            "{VIEWS_NOTES}; tracks={count}; groups={}; group_tracks={}; group_size={VIEWS_GROUP_COPIES}; coverage_total={}; coverage_analyzed={}; coverage_matched={}; coverage_pending_fingerprint={}; coverage_pending_match={}; coverage_too_short={}; coverage_failed={}; blob_reads={}; metadata_reads={}; warm_reads_per_sample={VIEWS_WARM_CALLS}; warm_read_ns_per_call={warm_median}",
            outcome.groups,
            outcome.group_tracks,
            coverage.total,
            coverage.analyzed,
            coverage.matched,
            coverage.pending_fingerprint,
            coverage.pending_match,
            coverage.too_short,
            coverage.failed,
            outcome.blob_reads,
            outcome.metadata_reads,
        );
    }
    Ok(measurement)
}

// --- duplicates.clear: per-path clear and bounded disk reclaim ------------

/// Copies in every seeded duplicate group of the clear fixture.
const CLEAR_GROUP_COPIES: usize = 3;
/// Every duplicate group in the clear fixture starts at a multiple of this
/// stride within its root.
const CLEAR_GROUP_STRIDE: usize = 100;
/// A fresh duplicate-projection read between bounded vacuum batches must
/// finish under this responsiveness bound.
const CLEAR_PROJECTION_READ_BUDGET_NS: u64 = 500_000_000;

const CLEAR_NOTES: &str = "production FingerprintService worker clears one 5,000-Track root of a cached 10,000-Track two-root fixture store through clear_under, bounded PRAGMA incremental_vacuum(256) batches, and PRAGMA wal_checkpoint(TRUNCATE); every 100 Tracks in each root holds a seeded 3-copy Duplicate Group (clique edges) and every row carries a distinct ~3-minute-shaped compressed fingerprint BLOB except the seeded copies; each sample copies the fixture store, lets the production worker cancel/clear serially, answers a fresh SessionViews duplicate_groups + duplicate_coverage read between bounded vacuum batches, and verifies exact sibling row/edge/group counts, cleared-root removal, projection coverage, Track survival, and on-disk riff.sqlite3 shrink";

fn clear_roots() -> (PathBuf, PathBuf) {
    let base = PathBuf::from(crate::fixture::LIBRARY_ROOT);
    (base.join("cleared"), base.join("keep"))
}

fn clear_half(tracks: usize) -> usize {
    tracks / 2
}

fn clear_group_starts(half: usize) -> Vec<usize> {
    (0..half)
        .step_by(CLEAR_GROUP_STRIDE)
        .filter(|start| start + CLEAR_GROUP_COPIES <= half)
        .collect()
}

fn clear_track_place<'a>(
    index: usize,
    half: usize,
    root_a: &'a Path,
    root_b: &'a Path,
) -> (&'a Path, usize) {
    if index < half {
        (root_a, index)
    } else {
        (root_b, index - half)
    }
}

fn clear_seeded_edges(half: usize, root_a: &Path, root_b: &Path) -> Vec<DuplicateEdge> {
    let mut edges = Vec::new();
    for root in [root_a, root_b] {
        for start in clear_group_starts(half) {
            let ids: Vec<TrackId> = (start..start + CLEAR_GROUP_COPIES)
                .map(|index| TrackId::from_path(&fingerprint_track_path(root, index)))
                .collect();
            for left in 0..ids.len() {
                for right in left + 1..ids.len() {
                    edges.push(DuplicateEdge {
                        track_a: ids[left].clone(),
                        track_b: ids[right].clone(),
                        confidence: VIEWS_EDGE_CONFIDENCE,
                        overlap_ratio: VIEWS_EDGE_OVERLAP,
                    });
                }
            }
        }
    }
    edges
}

fn clear_expected_groups(tracks: usize) -> usize {
    clear_group_starts(clear_half(tracks)).len()
}

fn clear_expected_edges(tracks: usize) -> usize {
    clear_expected_groups(tracks) * (CLEAR_GROUP_COPIES * (CLEAR_GROUP_COPIES - 1) / 2)
}

#[allow(clippy::too_many_lines)]
fn build_clear_fixture_db(db_path: &Path, tracks: usize) -> Result<(), String> {
    let mut store = open_store(db_path)?;
    let fingerprinter = ChromaprintFingerprinter::new();
    let (root_a, root_b) = clear_roots();
    let half = clear_half(tracks);
    let mut blobs: Vec<Vec<u8>> = Vec::with_capacity(tracks);
    for index in 0..tracks {
        let local = if index < half { index } else { index - half };
        let in_group = local % CLEAR_GROUP_STRIDE;
        if in_group != 0 && in_group < CLEAR_GROUP_COPIES && index > 0 {
            blobs.push(blobs[index - 1].clone());
        } else {
            let raw = sequence(index as u64);
            blobs.push(
                fingerprinter.compress_fingerprint(&raw).map_err(|error| {
                    format!("cannot compress clear fixture fingerprint: {error}")
                })?,
            );
        }
    }

    for chunk_start in (0..tracks).step_by(SEED_BATCH_SIZE) {
        let chunk_end = (chunk_start + SEED_BATCH_SIZE).min(tracks);
        let mut scan_tracks = Vec::with_capacity(chunk_end - chunk_start);
        let mut writes = Vec::with_capacity(chunk_end - chunk_start);
        for (index, blob) in blobs.iter().enumerate().take(chunk_end).skip(chunk_start) {
            let (root, local) = clear_track_place(index, half, &root_a, &root_b);
            let path = fingerprint_track_path(root, local);
            scan_tracks.push(duplicate_fixture_track(root, local));
            writes.push(FingerprintWrite {
                path: TrackId::from_path(&path),
                algorithm_version: CURRENT_ALGORITHM_VERSION,
                duration_nanos: Some(180_000_000_000),
                source_len: 1_000_000,
                source_mtime_nanos: Some(1_700_000_000_000_000_000),
                status: FingerprintStatus::Ready,
                fingerprint: Some(blob.clone()),
                error: None,
            });
        }
        store
            .apply_scan_batch(&scan_tracks)
            .map_err(|error| format!("cannot seed clear fixture Tracks: {error}"))?;
        store
            .apply_fingerprint_batch(&writes)
            .map_err(|error| format!("cannot seed clear fixture fingerprints: {error}"))?;
    }
    let edges = clear_seeded_edges(half, &root_a, &root_b);
    if !edges.is_empty() {
        store
            .apply_match_batch(&edges, &[])
            .map_err(|error| format!("cannot seed clear fixture edges: {error}"))?;
    }
    let matched_paths: Vec<TrackId> = (0..tracks)
        .map(|index| {
            let (root, local) = clear_track_place(index, half, &root_a, &root_b);
            TrackId::from_path(&fingerprint_track_path(root, local))
        })
        .collect();
    for chunk in matched_paths.chunks(VIEWS_MATCH_BATCH) {
        store
            .apply_match_batch(&[], chunk)
            .map_err(|error| format!("cannot mark clear fixture Tracks matched: {error}"))?;
    }
    store
        .with_connection(|conn| conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)"))
        .map_err(|error| format!("cannot checkpoint the clear fixture store: {error}"))?;
    Ok(())
}

fn ensure_clear_fixture(workspace: &Workspace, tracks: usize) -> Result<PathBuf, String> {
    let marker = Marker::new(
        "duplicates-clear",
        tracks,
        Some("two-roots-3min-xorshift-v1"),
    );
    let dir =
        workspace.ensure_fixture_cached(&format!("duplicates-clear-{tracks}"), &marker, |tmp| {
            build_clear_fixture_db(&tmp.join("riff.sqlite3"), tracks)
        })?;
    Ok(dir.join("riff.sqlite3"))
}

fn elapsed_ns(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

fn session_views_over(store: &SqliteStore) -> SessionViews {
    let mut views = SessionViews::new(
        Box::new(store.clone()) as Box<dyn LibraryQueryStore>,
        Box::new(store.clone()) as Box<dyn PlaylistStore>,
        Box::new(store.clone()) as Box<dyn FingerprintQueryStore>,
        Box::new(store.clone()) as Box<dyn riff_backend::app::store::FidelityStore>,
    );
    views.set_fingerprint_algorithm_version(CURRENT_ALGORITHM_VERSION);
    views
}

#[derive(Debug, Clone, Copy)]
struct VacuumCall {
    requested_pages: u32,
    call_ns: u64,
    bytes_reclaimed: u64,
    remaining_free_pages: u32,
}

#[derive(Debug, Clone, Default)]
struct ClearMetrics {
    clear_tx_ns: u64,
    clear_removed: usize,
    vacuum_calls: Vec<VacuumCall>,
    total_vacuum_bytes: u64,
    checkpoint_ns: u64,
    projection_reads: usize,
    max_projection_read_ns: u64,
    projection_group_counts: Vec<usize>,
    projection_coverages: Vec<DuplicateCoverage>,
}

struct TimedMutations {
    store: SqliteStore,
    metrics: Arc<Mutex<ClearMetrics>>,
}

impl FingerprintMutationStore for TimedMutations {
    fn apply_fingerprint_batch(
        &mut self,
        writes: &[FingerprintWrite],
    ) -> Result<usize, StoreError> {
        self.store.apply_fingerprint_batch(writes)
    }

    fn apply_match_batch(
        &mut self,
        edges: &[DuplicateEdge],
        matched_paths: &[TrackId],
    ) -> Result<usize, StoreError> {
        self.store.apply_match_batch(edges, matched_paths)
    }

    fn clear_under(&mut self, root: &Path) -> Result<usize, StoreError> {
        let start = Instant::now();
        let result = self.store.clear_under(root);
        let elapsed = elapsed_ns(start);
        let mut metrics = self
            .metrics
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        metrics.clear_tx_ns = elapsed;
        if let Ok(removed) = &result {
            metrics.clear_removed = *removed;
        }
        result
    }
}

struct TimedMaintenance {
    store: SqliteStore,
    metrics: Arc<Mutex<ClearMetrics>>,
}

impl StoreMaintenance for TimedMaintenance {
    fn incremental_vacuum_pages(&mut self, pages: u32) -> Result<VacuumBytes, StoreError> {
        let start = Instant::now();
        let result = self.store.incremental_vacuum_pages(pages);
        let call_ns = elapsed_ns(start);
        {
            let mut metrics = self
                .metrics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match &result {
                Ok(reclaimed) => {
                    metrics.total_vacuum_bytes = metrics
                        .total_vacuum_bytes
                        .saturating_add(reclaimed.bytes_reclaimed);
                    metrics.vacuum_calls.push(VacuumCall {
                        requested_pages: pages,
                        call_ns,
                        bytes_reclaimed: reclaimed.bytes_reclaimed,
                        remaining_free_pages: reclaimed.remaining_free_pages,
                    });
                }
                Err(_) => metrics.vacuum_calls.push(VacuumCall {
                    requested_pages: pages,
                    call_ns,
                    bytes_reclaimed: 0,
                    remaining_free_pages: 0,
                }),
            }
        }
        // The bounded vacuum call has released the store lock: a fresh
        // duplicate projection read proves projections stay answerable
        // between reclaim batches.
        let read_start = Instant::now();
        let mut views = session_views_over(&self.store);
        let groups = views.duplicate_groups(&DuplicateScope::All);
        let coverage = views.duplicate_coverage(&DuplicateScope::All);
        let read_ns = elapsed_ns(read_start);
        {
            let mut metrics = self
                .metrics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            metrics.projection_reads += 1;
            metrics.max_projection_read_ns = metrics.max_projection_read_ns.max(read_ns);
            metrics.projection_group_counts.push(groups.len());
            metrics.projection_coverages.push(coverage);
        }
        result
    }

    fn checkpoint_truncate(&mut self) -> Result<(), StoreError> {
        let start = Instant::now();
        let result = self.store.checkpoint_truncate();
        let elapsed = elapsed_ns(start);
        self.metrics
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .checkpoint_ns = elapsed;
        result
    }
}

struct ClearOutcome {
    total_ns: u64,
    clear_tx_ns: u64,
    longest_vacuum_batch_ns: u64,
    checkpoint_ns: u64,
    longest_lock_ns: u64,
    vacuum_batches: usize,
    vacuum_batch_pages: u32,
    bytes_reclaimed: u64,
    file_shrink_bytes: u64,
    size_before: u64,
    size_after: u64,
    removed_fingerprint_rows: usize,
    surviving_fingerprint_rows: usize,
    surviving_edges: usize,
    surviving_groups: usize,
    tracks_total: usize,
    projection_reads: usize,
    max_projection_read_ns: u64,
    coverage: DuplicateCoverage,
}

#[allow(clippy::too_many_lines)]
fn clear_trial(
    workspace: &Workspace,
    fixture_db: &Path,
    tracks: usize,
) -> Result<ClearOutcome, String> {
    let dir = workspace.scratch_dir("perf-duplicates-clear-")?;
    let db_path = dir.path().join("riff.sqlite3");
    std::fs::copy(fixture_db, &db_path)
        .map_err(|error| format!("cannot copy clear fixture store: {error}"))?;
    let store = open_store(&db_path)?;
    let (root_cleared, root_sibling) = clear_roots();
    let half = clear_half(tracks);
    let expected_groups = clear_expected_groups(tracks);
    let expected_edges = clear_expected_edges(tracks);
    let expected_coverage = DuplicateCoverage {
        total: tracks,
        analyzed: half,
        matched: half,
        pending_fingerprint: half,
        pending_match: 0,
        too_short: 0,
        failed: 0,
    };
    let size_before = std::fs::metadata(&db_path)
        .map_err(|error| format!("cannot read the clear fixture store size: {error}"))?
        .len();

    let metrics = Arc::new(Mutex::new(ClearMetrics::default()));
    let stop = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(Mutex::new((0, 0)));
    let (service, worker) = FingerprintService::new(
        FingerprintServicePorts {
            fingerprinter: Box::new(ChromaprintFingerprinter::new()),
            queries: Box::new(store.clone()) as Box<dyn LibraryQueryStore + Send>,
            fingerprint_queries: Box::new(store.clone()) as Box<dyn FingerprintQueryStore + Send>,
            fingerprint_mutations: Box::new(TimedMutations {
                store: store.clone(),
                metrics: Arc::clone(&metrics),
            }) as Box<dyn FingerprintMutationStore + Send>,
            maintenance: Box::new(TimedMaintenance {
                store: store.clone(),
                metrics: Arc::clone(&metrics),
            }) as Box<dyn StoreMaintenance + Send>,
            algorithm_version: CURRENT_ALGORITHM_VERSION,
            budget: WorkBudget::with_cores(LoadProfile::Light, 1),
            root_availability: Arc::new(riff_library::test_support::AlwaysAvailable),
        },
        PassServiceLevers::new(Arc::clone(&stop), progress, CancelToken::new()),
    );
    let worker_handle = thread::spawn(move || worker.run());
    let start = Instant::now();
    service.submit(FingerprintCommand::ClearAnalysis {
        root: root_cleared.clone(),
    });
    let report: ClearReport = loop {
        if let Some(report) = service.poll_clear() {
            break report;
        }
        if start.elapsed() > Duration::from_secs(120) {
            stop.store(true, Ordering::Relaxed);
            let _ = worker_handle.join();
            return Err("the per-path clear did not settle within 120 s".to_string());
        }
        thread::sleep(Duration::from_millis(1));
    };
    let total_ns = elapsed_ns(start);
    stop.store(true, Ordering::Relaxed);
    worker_handle
        .join()
        .map_err(|_| "the fingerprint worker panicked during the clear".to_string())?;
    let metrics = metrics
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let size_after = std::fs::metadata(&db_path)
        .map_err(|error| format!("cannot read the post-clear store size: {error}"))?
        .len();
    let file_shrink_bytes = size_before.saturating_sub(size_after);

    if let Some(error) = &report.error {
        return Err(format!("clear reported a failure: {error}"));
    }
    if report.root != root_cleared {
        return Err(format!(
            "clear report names {}, expected {}",
            report.root.display(),
            root_cleared.display()
        ));
    }
    if report.removed_tracks != half || metrics.clear_removed != half {
        return Err(format!(
            "clear removed {} (transaction {}) rows, expected {half}",
            report.removed_tracks, metrics.clear_removed
        ));
    }
    if size_after >= size_before || file_shrink_bytes == 0 {
        return Err(format!(
            "riff.sqlite3 did not shrink after clear and checkpoint (before {size_before}, after {size_after})"
        ));
    }
    if metrics.vacuum_calls.is_empty() || report.vacuum_batches != metrics.vacuum_calls.len() {
        return Err(format!(
            "vacuum calls {:?} disagree with report batches {}",
            metrics.vacuum_calls.len(),
            report.vacuum_batches
        ));
    }
    if metrics
        .vacuum_calls
        .iter()
        .any(|call| call.requested_pages != CLEAR_VACUUM_BATCH_PAGES)
    {
        return Err(format!(
            "a bounded vacuum call requested a page count other than {CLEAR_VACUUM_BATCH_PAGES}"
        ));
    }
    let summed_call_bytes = metrics
        .vacuum_calls
        .iter()
        .fold(0u64, |sum, call| sum.saturating_add(call.bytes_reclaimed));
    if metrics.total_vacuum_bytes != report.bytes_reclaimed
        || summed_call_bytes != report.bytes_reclaimed
        || report.bytes_reclaimed == 0
    {
        return Err(format!(
            "reported {} reclaimed bytes disagree with the summed bounded batches {} ({summed_call_bytes})",
            report.bytes_reclaimed, metrics.total_vacuum_bytes
        ));
    }
    if metrics
        .vacuum_calls
        .last()
        .is_some_and(|call| call.remaining_free_pages != 0)
    {
        return Err(format!(
            "the bounded vacuum stopped with {} free pages remaining",
            metrics
                .vacuum_calls
                .last()
                .map_or(0, |call| call.remaining_free_pages)
        ));
    }
    if metrics.checkpoint_ns == 0 {
        return Err("the clear did not checkpoint the store".to_string());
    }
    if metrics.projection_reads != metrics.vacuum_calls.len() || metrics.projection_reads == 0 {
        return Err(format!(
            "only {} projection reads ran between {} vacuum batches",
            metrics.projection_reads,
            metrics.vacuum_calls.len()
        ));
    }
    if metrics.max_projection_read_ns > CLEAR_PROJECTION_READ_BUDGET_NS {
        return Err(format!(
            "a projection read between vacuum batches took {} ms, over the {} ms bound",
            metrics.max_projection_read_ns / 1_000_000,
            CLEAR_PROJECTION_READ_BUDGET_NS / 1_000_000
        ));
    }
    if metrics
        .projection_group_counts
        .iter()
        .any(|&count| count != expected_groups)
    {
        return Err(format!(
            "a projection read between vacuum batches returned {:?} groups, expected {expected_groups}",
            metrics.projection_group_counts
        ));
    }
    if metrics
        .projection_coverages
        .iter()
        .any(|&coverage| coverage != expected_coverage)
    {
        return Err(format!(
            "a projection read between vacuum batches returned coverage {:?}, expected {expected_coverage:?}",
            metrics.projection_coverages
        ));
    }

    let cleared_rows = store
        .fingerprint_metadata_under(&root_cleared)
        .map_err(|error| format!("cannot read cleared-root rows: {error}"))?;
    if !cleared_rows.is_empty() {
        return Err(format!(
            "{} fingerprint rows remain under the cleared root",
            cleared_rows.len()
        ));
    }
    let surviving_rows = store
        .fingerprint_metadata_under(&root_sibling)
        .map_err(|error| format!("cannot read sibling-root rows: {error}"))?;
    if surviving_rows.len() != half {
        return Err(format!(
            "sibling root holds {} fingerprint rows, expected {half}",
            surviving_rows.len()
        ));
    }
    let total_rows = store
        .all_fingerprint_metadata()
        .map_err(|error| format!("cannot read all fingerprint rows: {error}"))?;
    if total_rows.len() != half {
        return Err(format!(
            "store holds {} fingerprint rows after clear, expected {half}",
            total_rows.len()
        ));
    }
    let surviving_edges = store
        .duplicate_edges()
        .map_err(|error| format!("cannot read surviving duplicate edges: {error}"))?;
    if surviving_edges.len() != expected_edges {
        return Err(format!(
            "sibling root holds {} duplicate edges, expected {expected_edges}",
            surviving_edges.len()
        ));
    }
    let tracks_after = store
        .all_track_ids()
        .map_err(|error| format!("cannot read surviving tracks: {error}"))?;
    if tracks_after.len() != tracks {
        return Err(format!(
            "{} Tracks survived the clear, expected {tracks}",
            tracks_after.len()
        ));
    }
    let mut final_views = session_views_over(&store);
    let final_groups = final_views.duplicate_groups(&DuplicateScope::All);
    let final_coverage = final_views.duplicate_coverage(&DuplicateScope::All);
    if final_groups.len() != expected_groups
        || final_groups
            .iter()
            .any(|group| group.track_count() != CLEAR_GROUP_COPIES)
    {
        return Err(format!(
            "final duplicate projection returned {} groups, expected {expected_groups} of {CLEAR_GROUP_COPIES} copies",
            final_groups.len()
        ));
    }
    if final_coverage != expected_coverage {
        return Err(format!(
            "final duplicate coverage is {final_coverage:?}, expected {expected_coverage:?}"
        ));
    }

    let longest_vacuum_batch_ns = metrics
        .vacuum_calls
        .iter()
        .map(|call| call.call_ns)
        .max()
        .unwrap_or(0);
    let mut longest_lock_ns = metrics.clear_tx_ns.max(metrics.checkpoint_ns);
    for call in &metrics.vacuum_calls {
        longest_lock_ns = longest_lock_ns.max(call.call_ns);
    }
    if longest_lock_ns == 0 {
        return Err("the clear measured no store lock time".to_string());
    }
    Ok(ClearOutcome {
        total_ns,
        clear_tx_ns: metrics.clear_tx_ns,
        longest_vacuum_batch_ns,
        checkpoint_ns: metrics.checkpoint_ns,
        longest_lock_ns,
        vacuum_batches: report.vacuum_batches,
        vacuum_batch_pages: metrics
            .vacuum_calls
            .first()
            .map_or(0, |call| call.requested_pages),
        bytes_reclaimed: report.bytes_reclaimed,
        file_shrink_bytes,
        size_before,
        size_after,
        removed_fingerprint_rows: report.removed_tracks,
        surviving_fingerprint_rows: surviving_rows.len(),
        surviving_edges: surviving_edges.len(),
        surviving_groups: final_groups.len(),
        tracks_total: tracks_after.len(),
        projection_reads: metrics.projection_reads,
        max_projection_read_ns: metrics.max_projection_read_ns,
        coverage: final_coverage,
    })
}

fn measure_clear(
    workspace: &Workspace,
    case: &Case,
    tracks: usize,
    runs: usize,
) -> Result<Measurement, String> {
    let fixture_db = ensure_clear_fixture(workspace, tracks)?;
    let mut samples = Vec::with_capacity(runs);
    let mut errors = 0usize;
    let mut last: Option<ClearOutcome> = None;
    for _ in 0..runs {
        match clear_trial(workspace, &fixture_db, tracks) {
            Ok(outcome) => {
                samples.push(outcome.total_ns);
                last = Some(outcome);
            }
            Err(error) => {
                errors += 1;
                eprintln!("# {} trial failed: {error}", case.id);
            }
        }
    }
    let work = Some(u64::try_from(tracks).unwrap_or(u64::MAX));
    let mut measurement = Measurement::from_samples(
        case,
        samples,
        errors,
        runs,
        work,
        Some("tracks"),
        CLEAR_NOTES,
    );
    if let Some(outcome) = last {
        measurement.result_bytes = Some(outcome.bytes_reclaimed);
        measurement.notes = format!(
            "{CLEAR_NOTES}; tracks={tracks}; removed_fingerprint_rows={}; surviving_fingerprint_rows={}; surviving_edges={}; surviving_groups={}; surviving_tracks={}; clear_transaction_ms={}; longest_vacuum_batch_ms={}; checkpoint_ms={}; longest_store_lock_ms={}; vacuum_batches={}; vacuum_batch_pages={}; vacuum_batch_pages_constant={CLEAR_VACUUM_BATCH_PAGES}; bytes_reclaimed={}; file_size_before={}; file_size_after={}; file_shrink_bytes={}; checkpoint_after_clear=true; projection_reads_between_batches={}; max_projection_read_ms={}; coverage_total={}; coverage_analyzed={}; coverage_matched={}; coverage_pending_fingerprint={}; coverage_pending_match={}; coverage_failed={}",
            outcome.removed_fingerprint_rows,
            outcome.surviving_fingerprint_rows,
            outcome.surviving_edges,
            outcome.surviving_groups,
            outcome.tracks_total,
            outcome.clear_tx_ns / 1_000_000,
            outcome.longest_vacuum_batch_ns / 1_000_000,
            outcome.checkpoint_ns / 1_000_000,
            outcome.longest_lock_ns / 1_000_000,
            outcome.vacuum_batches,
            outcome.vacuum_batch_pages,
            outcome.bytes_reclaimed,
            outcome.size_before,
            outcome.size_after,
            outcome.file_shrink_bytes,
            outcome.projection_reads,
            outcome.max_projection_read_ns / 1_000_000,
            outcome.coverage.total,
            outcome.coverage.analyzed,
            outcome.coverage.matched,
            outcome.coverage.pending_fingerprint,
            outcome.coverage.pending_match,
            outcome.coverage.failed,
        );
    }
    Ok(measurement)
}

// --- duplicates.views.scoped and duplicates.views.dense_groups --------------

/// Copies in every seeded Duplicate Group of the dense-groups fixture.
const DENSE_GROUP_COPIES: usize = 20;

const SCOPED_NOTES: &str = "production SqliteStore two-root fixture with half the Tracks per root (25,000 each at core/full, 1,000 each at smoke), a seeded 3-copy Duplicate Group every 100 Tracks in each root, distinct ready/matched Tracks, pending-match, pending-fingerprint, too-short, and unreadable rows plus non-null compressed fingerprint BLOBs; each sample opens a fresh store connection and times SessionViews construction plus the first duplicate_view and duplicate_coverage reads for DuplicateScope::Root(root_a), verifies exact root-a groups, sizes, members, order, title, artist, evidence, coverage, sibling-root absence, and a Root(root_b) read, and proves via a SQLite authorizer (with a fingerprint_record positive control) that the first read reads no fingerprint BLOB column while metadata reads occur; warm read time is 1000 cached duplicate_view + duplicate_coverage pairs per sample with zero metadata reads";

const DENSE_NOTES: &str = "production SqliteStore fixture with dense Duplicate Groups of 20 copies each (full clique edges) plus distinct ready/matched Tracks, every row carrying a non-null compressed fingerprint BLOB so an accidental BLOB scan is observable; each sample opens a fresh store connection and times SessionViews construction plus the first duplicate_groups and duplicate_coverage reads for DuplicateScope::All, verifies exact groups, member sets, order, title, artist, evidence, and coverage, and proves via a SQLite authorizer (with a fingerprint_record positive control) that the first read reads no fingerprint BLOB column; warm read time is 1000 cached duplicate_groups + duplicate_coverage pairs per sample";

/// One side of the scoped fixture's expected answer, derived from the layout
/// independent of the projection.
struct ScopedExpected {
    groups: usize,
    group_tracks: usize,
    coverage: ExpectedCoverage,
    /// Every group's ordered member paths, in the projection's group order.
    group_paths: Vec<Vec<TrackId>>,
    /// One representative group start index per group for title/artist checks.
    group_starts: Vec<usize>,
}

/// The scoped fixture's deterministic layout for one Track index: which root
/// it belongs to and its local index within that root.
fn scoped_track_place<'a>(
    index: usize,
    half: usize,
    root_a: &'a Path,
    root_b: &'a Path,
) -> (&'a Path, usize) {
    if index < half {
        (root_a, index)
    } else {
        (root_b, index - half)
    }
}

/// The local indices that start a 3-copy Duplicate Group within a root of
/// `half` Tracks.
fn scoped_group_starts(half: usize) -> Vec<usize> {
    (0..half)
        .step_by(SEEDED_GROUP_STRIDE)
        .filter(|&start| start + VIEWS_GROUP_COPIES <= half)
        .collect()
}

/// The expected group member paths for one group start in `root`, ordered by
/// path ascending (the projection orders each group's members by path).
fn scoped_group_paths(root: &Path, start: usize) -> Vec<TrackId> {
    let mut ids: Vec<TrackId> = (start..start + VIEWS_GROUP_COPIES)
        .map(|index| TrackId::from_path(&fingerprint_track_path(root, index)))
        .collect();
    ids.sort_by(|a, b| a.0.cmp(&b.0));
    ids
}

/// The seeded clique edges for one group start in `root`.
fn scoped_group_edges(root: &Path, start: usize) -> Vec<DuplicateEdge> {
    let ids = scoped_group_paths(root, start);
    let mut edges = Vec::new();
    for left in 0..ids.len() {
        for right in left + 1..ids.len() {
            let (track_a, track_b) = if ids[left].0 <= ids[right].0 {
                (ids[left].clone(), ids[right].clone())
            } else {
                (ids[right].clone(), ids[left].clone())
            };
            edges.push(DuplicateEdge {
                track_a,
                track_b,
                confidence: VIEWS_EDGE_CONFIDENCE,
                overlap_ratio: VIEWS_EDGE_OVERLAP,
            });
        }
    }
    edges
}

/// The seeded clique edges for every group in one root of `half` Tracks.
fn scoped_root_edges(half: usize, root: &Path) -> Vec<DuplicateEdge> {
    scoped_group_starts(half)
        .into_iter()
        .flat_map(|start| scoped_group_edges(root, start))
        .collect()
}

/// The expected coverage for one root of `half` Tracks: every 100-Track block
/// holds one 3-copy group (`ReadyMatched`), 93 distinct `ReadyMatched`, one
/// `ReadyUnmatched`, one `Missing`, one `TooShort`, and one `Unreadable` row.
fn scoped_root_coverage(half: usize) -> ExpectedCoverage {
    let mut coverage = ExpectedCoverage {
        total: half,
        analyzed: 0,
        matched: 0,
        pending_fingerprint: 0,
        pending_match: 0,
        too_short: 0,
        failed: 0,
    };
    for local in 0..half {
        match seed_row_kind(local) {
            SeedRowKind::ReadyMatched => {
                coverage.analyzed += 1;
                coverage.matched += 1;
            }
            SeedRowKind::ReadyUnmatched => {
                coverage.analyzed += 1;
                coverage.pending_match += 1;
            }
            SeedRowKind::Missing => coverage.pending_fingerprint += 1,
            SeedRowKind::TooShort => {
                coverage.analyzed += 1;
                coverage.too_short += 1;
            }
            SeedRowKind::Unreadable => coverage.failed += 1,
        }
    }
    coverage
}

/// The expected scoped answer for one root: its groups in the projection's
/// order (by each group's member path list ascending) and its coverage.
fn scoped_expected(half: usize, root: &Path) -> ScopedExpected {
    let mut group_paths: Vec<Vec<TrackId>> = scoped_group_starts(half)
        .into_iter()
        .map(|start| scoped_group_paths(root, start))
        .collect();
    let group_starts = scoped_group_starts(half);
    let mut order: Vec<usize> = (0..group_paths.len()).collect();
    order.sort_by(|&a, &b| {
        let a_paths: Vec<&str> = group_paths[a].iter().map(|id| id.0.as_str()).collect();
        let b_paths: Vec<&str> = group_paths[b].iter().map(|id| id.0.as_str()).collect();
        a_paths.cmp(&b_paths)
    });
    let ordered_paths: Vec<Vec<TrackId>> = order.iter().map(|&i| group_paths[i].clone()).collect();
    let ordered_starts: Vec<usize> = order.iter().map(|&i| group_starts[i]).collect();
    group_paths = ordered_paths;
    let coverage = scoped_root_coverage(half);
    let group_tracks = group_paths.iter().map(Vec::len).sum();
    ScopedExpected {
        groups: group_paths.len(),
        group_tracks,
        coverage,
        group_paths,
        group_starts: ordered_starts,
    }
}

/// The two distinct sibling roots of the scoped fixture.
fn scoped_roots() -> (PathBuf, PathBuf) {
    let base = PathBuf::from(crate::fixture::LIBRARY_ROOT);
    (base.join("root_a"), base.join("root_b"))
}

fn scoped_half(count: usize) -> usize {
    count / 2
}

/// Seed the two-root scoped fixture store: `count` Tracks split evenly across
/// `root_a` and `root_b`, each root mirroring the views layout scaled to half
/// the Tracks.
#[allow(clippy::too_many_lines)]
fn build_scoped_fixture_db(db_path: &Path, count: usize) -> Result<(), String> {
    let mut store = open_store(db_path)?;
    let blobs = views_blob_pool(ChromaprintFingerprinter::new())?;
    let (root_a, root_b) = scoped_roots();
    let half = scoped_half(count);
    for chunk_start in (0..count).step_by(SEED_BATCH_SIZE) {
        let chunk_end = (chunk_start + SEED_BATCH_SIZE).min(count);
        let tracks: Vec<Track> = (chunk_start..chunk_end)
            .map(|index| {
                let (root, local) = scoped_track_place(index, half, &root_a, &root_b);
                duplicate_fixture_track(root, local)
            })
            .collect();
        store
            .apply_scan_batch(&tracks)
            .map_err(|error| format!("cannot seed scoped fixture Tracks: {error}"))?;
        let mut writes = Vec::with_capacity(chunk_end - chunk_start);
        for index in chunk_start..chunk_end {
            let (root, local) = scoped_track_place(index, half, &root_a, &root_b);
            let kind = seed_row_kind(local);
            if kind == SeedRowKind::Missing {
                continue;
            }
            let (status, fingerprint, error, duration_nanos) = match kind {
                SeedRowKind::ReadyMatched | SeedRowKind::ReadyUnmatched => (
                    FingerprintStatus::Ready,
                    Some(blobs[index % VIEWS_BLOB_POOL].clone()),
                    None,
                    Some(180_000_000_000),
                ),
                SeedRowKind::TooShort => (
                    FingerprintStatus::TooShort,
                    None,
                    None,
                    Some(15_000_000_000),
                ),
                SeedRowKind::Unreadable => (
                    FingerprintStatus::Unreadable,
                    None,
                    Some("fixture file could not be decoded".to_string()),
                    None,
                ),
                SeedRowKind::Missing => unreachable!("missing rows are skipped above"),
            };
            writes.push(FingerprintWrite {
                path: TrackId::from_path(&fingerprint_track_path(root, local)),
                algorithm_version: CURRENT_ALGORITHM_VERSION,
                duration_nanos,
                source_len: 1_000_000,
                source_mtime_nanos: Some(1_700_000_000_000_000_000),
                status,
                fingerprint,
                error,
            });
        }
        if !writes.is_empty() {
            store
                .apply_fingerprint_batch(&writes)
                .map_err(|error| format!("cannot seed scoped fixture fingerprints: {error}"))?;
        }
    }
    let mut edges = scoped_root_edges(half, &root_a);
    edges.extend(scoped_root_edges(half, &root_b));
    if !edges.is_empty() {
        store
            .apply_match_batch(&edges, &[])
            .map_err(|error| format!("cannot seed scoped fixture edges: {error}"))?;
    }
    let mut matched_paths: Vec<TrackId> = Vec::with_capacity(count);
    for index in 0..count {
        let (root, local) = scoped_track_place(index, half, &root_a, &root_b);
        if seed_row_kind(local) == SeedRowKind::ReadyMatched {
            matched_paths.push(TrackId::from_path(&fingerprint_track_path(root, local)));
        }
    }
    for chunk in matched_paths.chunks(VIEWS_MATCH_BATCH) {
        store
            .apply_match_batch(&[], chunk)
            .map_err(|error| format!("cannot mark scoped fixture Tracks matched: {error}"))?;
    }
    store
        .with_connection(|conn| conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)"))
        .map_err(|error| format!("cannot checkpoint the scoped fixture store: {error}"))?;
    Ok(())
}

fn ensure_scoped_fixture(workspace: &Workspace, count: usize) -> Result<PathBuf, String> {
    let marker = FixtureMarker::new("duplicates-views-scoped", count)
        .variant("two-roots-3min-xorshift-pool8-v1");
    let dir = marker.ensure_in(workspace, |tmp| {
        build_scoped_fixture_db(&tmp.join("riff.sqlite3"), count)
    })?;
    Ok(dir.join("riff.sqlite3"))
}

/// Verify a scoped Duplicate Tracks answer: the exact expected groups (in
/// order, with ordered members, title, artist, and evidence) and the exact
/// coverage. `expected` is derived from the layout, never from the projection.
fn verify_scoped_result(
    groups: &[DuplicateGroupView],
    coverage: DuplicateCoverage,
    expected: &ScopedExpected,
    root: &Path,
) -> Result<(), String> {
    if groups.len() != expected.groups {
        return Err(format!(
            "scoped duplicate projection returned {} groups, expected {}",
            groups.len(),
            expected.groups
        ));
    }
    for (position, (group, expected_paths)) in
        groups.iter().zip(expected.group_paths.iter()).enumerate()
    {
        let actual_paths: Vec<&str> = group
            .copies
            .iter()
            .map(|copy| copy.track.id.0.as_str())
            .collect();
        let expected_ids: Vec<&str> = expected_paths.iter().map(|id| id.0.as_str()).collect();
        if actual_paths != expected_ids {
            return Err(format!(
                "scoped group {position} holds Tracks {actual_paths:?}, expected {expected_ids:?}"
            ));
        }
        let start = expected.group_starts[position];
        let expected_title = format!("Song {start:06}");
        let expected_artist =
            crate::fixture::artist_name(start / crate::fixture::TRACKS_PER_ARTIST);
        if group.title != expected_title || group.artist != expected_artist {
            return Err(format!(
                "scoped group {position} displays {:?} by {:?}, expected {expected_title:?} by {expected_artist:?}",
                group.title, group.artist
            ));
        }
        if (group.confidence - VIEWS_EDGE_CONFIDENCE).abs() > 1e-9
            || (group.overlap_ratio - VIEWS_EDGE_OVERLAP).abs() > 1e-9
        {
            return Err(format!(
                "scoped group {position} evidence is confidence {} overlap {}, expected {VIEWS_EDGE_CONFIDENCE} / {VIEWS_EDGE_OVERLAP}",
                group.confidence, group.overlap_ratio
            ));
        }
        // Every returned member path must live under the requested root: the
        // sibling root's groups are absent. The exact-member comparison above
        // already pins the members; this guard makes the sibling-absence
        // contract explicit.
        let root_text = root.to_string_lossy();
        for id in &actual_paths {
            if !id.contains(root_text.as_ref()) {
                return Err(format!(
                    "scoped group {position} member {id:?} is outside root {}",
                    root.display()
                ));
            }
        }
    }
    let actual_tracks: usize = groups.iter().map(DuplicateGroupView::track_count).sum();
    if actual_tracks != expected.group_tracks {
        return Err(format!(
            "scoped duplicate projection returned {actual_tracks} group Tracks, expected {}",
            expected.group_tracks
        ));
    }
    let actual = ExpectedCoverage {
        total: coverage.total,
        analyzed: coverage.analyzed,
        matched: coverage.matched,
        pending_fingerprint: coverage.pending_fingerprint,
        pending_match: coverage.pending_match,
        too_short: coverage.too_short,
        failed: coverage.failed,
    };
    if actual != expected.coverage {
        return Err(format!(
            "scoped duplicate coverage is {actual:?}, expected {:?}",
            expected.coverage
        ));
    }
    Ok(())
}

/// The scoped trial's verified outcome for one sample.
struct ScopedOutcome {
    first_read_ns: u64,
    warm_ns_per_call: u64,
    groups: usize,
    group_tracks: usize,
    coverage: DuplicateCoverage,
    blob_reads: u64,
    metadata_reads: u64,
}

/// One timed sample of `duplicates.views.scoped`: fresh connection to the
/// cached fixture store, authorizer with a `fingerprint_record` positive
/// control, first `duplicate_view` + `duplicate_coverage` for
/// `DuplicateScope::Root(root_a)`, then a `Root(root_b)` read, then 1,000 warm
/// pairs.
#[allow(clippy::too_many_lines)]
fn scoped_trial(fixture_db: &Path, count: usize) -> Result<ScopedOutcome, String> {
    let store = open_store(fixture_db)?;
    let (root_a, root_b) = scoped_roots();
    let half = scoped_half(count);
    let expected_a = scoped_expected(half, &root_a);
    let expected_b = scoped_expected(half, &root_b);

    let blob_reads = Arc::new(AtomicU64::new(0));
    let metadata_reads = Arc::new(AtomicU64::new(0));
    {
        let blob_counter = Arc::clone(&blob_reads);
        let metadata_counter = Arc::clone(&metadata_reads);
        store
            .with_connection(|conn| {
                conn.authorizer(Some(move |ctx: rusqlite::hooks::AuthContext<'_>| {
                    if let rusqlite::hooks::AuthAction::Read {
                        table_name,
                        column_name,
                    } = ctx.action
                        && table_name == "track_fingerprints"
                    {
                        metadata_counter.fetch_add(1, Ordering::Relaxed);
                        if column_name == "fingerprint" {
                            blob_counter.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    rusqlite::hooks::Authorization::Allow
                }))?;
                Ok(())
            })
            .map_err(|error| format!("cannot register the SQLite authorizer: {error}"))?;
    }

    // Positive control: a full record read must trip the BLOB counter, proving
    // the authorizer watches this connection's prepared statements.
    let first_path = TrackId::from_path(&fingerprint_track_path(&root_a, 0));
    let record = store
        .fingerprint_record(&first_path)
        .map_err(|error| format!("positive-control record read failed: {error}"))?
        .ok_or_else(|| "positive-control fingerprint row is missing".to_string())?;
    if record.fingerprint.as_deref().is_none_or(<[u8]>::is_empty) {
        return Err("positive-control fingerprint record returned no BLOB".to_string());
    }
    if blob_reads.load(Ordering::Relaxed) == 0 {
        return Err(
            "the SQLite authorizer did not observe the positive-control fingerprint BLOB read"
                .to_string(),
        );
    }
    store
        .with_connection(|conn| {
            conn.flush_prepared_statement_cache();
            Ok(())
        })
        .map_err(|error| format!("cannot flush the statement cache before timing: {error}"))?;
    blob_reads.store(0, Ordering::Relaxed);
    metadata_reads.store(0, Ordering::Relaxed);

    let scope_a = DuplicateScope::Root(root_a.clone());
    let start = Instant::now();
    let mut views = session_views_over(&store);
    let view: Arc<DuplicateScopedView> = views.duplicate_view(&scope_a);
    let coverage = views.duplicate_coverage(&scope_a);
    let first_read_ns = elapsed_ns(start);
    let observed_blob_reads = blob_reads.load(Ordering::Relaxed);
    let observed_metadata_reads = metadata_reads.load(Ordering::Relaxed);
    if observed_blob_reads != 0 {
        return Err(format!(
            "first scoped projection read read the fingerprint BLOB column {observed_blob_reads} times"
        ));
    }
    if observed_metadata_reads == 0 {
        return Err(
            "the SQLite authorizer observed no track_fingerprints metadata reads on the first scoped projection read"
                .to_string(),
        );
    }
    verify_scoped_result(&view.groups, view.coverage, &expected_a, &root_a)?;
    if coverage != view.coverage {
        return Err(format!(
            "scoped coverage {coverage:?} disagrees with the scoped view coverage {:?}",
            view.coverage
        ));
    }
    // The sibling root's groups are absent: a Root(root_b) read returns its own
    // exact set (outside the timed window).
    let scope_b = DuplicateScope::Root(root_b.clone());
    let view_b = views.duplicate_view(&scope_b);
    verify_scoped_result(&view_b.groups, view_b.coverage, &expected_b, &root_b)?;

    blob_reads.store(0, Ordering::Relaxed);
    metadata_reads.store(0, Ordering::Relaxed);
    let warm_start = Instant::now();
    let mut warm_groups = Arc::clone(&view.groups);
    let mut warm_coverage = coverage;
    for _ in 0..VIEWS_WARM_CALLS {
        warm_groups = std::hint::black_box(views.duplicate_view(&scope_a).groups.clone());
        warm_coverage = std::hint::black_box(views.duplicate_coverage(&scope_a));
    }
    let warm_ns_per_call = elapsed_ns(warm_start) / u64::try_from(VIEWS_WARM_CALLS).unwrap_or(1);
    verify_scoped_result(&warm_groups, warm_coverage, &expected_a, &root_a)?;
    if blob_reads.load(Ordering::Relaxed) != 0 {
        return Err("warm scoped projection read read the fingerprint BLOB column".to_string());
    }
    if metadata_reads.load(Ordering::Relaxed) != 0 {
        return Err(format!(
            "warm scoped projection read issued {} track_fingerprints metadata reads",
            metadata_reads.load(Ordering::Relaxed)
        ));
    }

    Ok(ScopedOutcome {
        first_read_ns,
        warm_ns_per_call,
        groups: view.groups.len(),
        group_tracks: view
            .groups
            .iter()
            .map(DuplicateGroupView::track_count)
            .sum(),
        coverage,
        blob_reads: observed_blob_reads,
        metadata_reads: observed_metadata_reads,
    })
}

pub fn measure_views_scoped(
    workspace: &Workspace,
    case: &Case,
    count: usize,
    runs: usize,
) -> Result<Measurement, String> {
    let fixture_db = ensure_scoped_fixture(workspace, count)?;
    let result_bytes = database_bytes(&fixture_db);
    let half = scoped_half(count);
    let mut samples = Vec::with_capacity(runs);
    let mut warm_samples = Vec::with_capacity(runs);
    let mut errors = 0usize;
    let mut last: Option<ScopedOutcome> = None;
    for _ in 0..runs {
        match scoped_trial(&fixture_db, count) {
            Ok(outcome) => {
                samples.push(outcome.first_read_ns);
                warm_samples.push(outcome.warm_ns_per_call);
                last = Some(outcome);
            }
            Err(error) => {
                errors += 1;
                eprintln!("# {} trial failed: {error}", case.id);
            }
        }
    }
    let work = Some(u64::try_from(half).unwrap_or(u64::MAX));
    let mut measurement = Measurement::from_samples(
        case,
        samples,
        errors,
        runs,
        work,
        Some("tracks"),
        SCOPED_NOTES,
    );
    if let Some(outcome) = last {
        let warm_median =
            crate::model::summarize(&warm_samples).map_or(0, |summary| summary.median);
        let coverage = outcome.coverage;
        measurement = measurement.with_result_bytes(result_bytes);
        measurement.notes = format!(
            "{SCOPED_NOTES}; tracks={count}; scope=root; scope_tracks={half}; groups={}; group_tracks={}; group_size={VIEWS_GROUP_COPIES}; coverage_total={}; coverage_analyzed={}; coverage_matched={}; coverage_pending_fingerprint={}; coverage_pending_match={}; coverage_too_short={}; coverage_failed={}; blob_reads={}; metadata_reads={}; warm_reads_per_sample={VIEWS_WARM_CALLS}; warm_read_ns_per_call={warm_median}",
            outcome.groups,
            outcome.group_tracks,
            coverage.total,
            coverage.analyzed,
            coverage.matched,
            coverage.pending_fingerprint,
            coverage.pending_match,
            coverage.too_short,
            coverage.failed,
            outcome.blob_reads,
            outcome.metadata_reads,
        );
    }
    Ok(measurement)
}

// --- duplicates.views.dense_groups -----------------------------------------

/// The dense-groups fixture's deterministic layout: `groups` consecutive
/// cliques of `group_size` copies occupy the first `groups * group_size`
/// local indices; the remaining Tracks are distinct ready/matched rows.
fn dense_group_starts(groups: usize, group_size: usize) -> Vec<usize> {
    (0..groups).map(|g| g * group_size).collect()
}

/// The ordered member paths of one dense group at `start` (path ascending).
fn dense_group_paths(root: &Path, start: usize, group_size: usize) -> Vec<TrackId> {
    let mut ids: Vec<TrackId> = (start..start + group_size)
        .map(|index| TrackId::from_path(&fingerprint_track_path(root, index)))
        .collect();
    ids.sort_by(|a, b| a.0.cmp(&b.0));
    ids
}

/// The seeded full-clique edges for one dense group.
fn dense_group_edges(root: &Path, start: usize, group_size: usize) -> Vec<DuplicateEdge> {
    let ids = dense_group_paths(root, start, group_size);
    let mut edges = Vec::new();
    for left in 0..ids.len() {
        for right in left + 1..ids.len() {
            let (track_a, track_b) = if ids[left].0 <= ids[right].0 {
                (ids[left].clone(), ids[right].clone())
            } else {
                (ids[right].clone(), ids[left].clone())
            };
            edges.push(DuplicateEdge {
                track_a,
                track_b,
                confidence: VIEWS_EDGE_CONFIDENCE,
                overlap_ratio: VIEWS_EDGE_OVERLAP,
            });
        }
    }
    edges
}

/// The expected dense answer: one group per clique of `group_size` copies in
/// the projection's group order (by member path list), and coverage where
/// every Track is ready and matched.
struct DenseExpected {
    groups: usize,
    group_tracks: usize,
    group_paths: Vec<Vec<TrackId>>,
    group_starts: Vec<usize>,
    coverage: ExpectedCoverage,
}

fn dense_expected(tracks: usize, groups: usize, group_size: usize, root: &Path) -> DenseExpected {
    let starts = dense_group_starts(groups, group_size);
    let mut group_paths: Vec<Vec<TrackId>> = starts
        .iter()
        .map(|&start| dense_group_paths(root, start, group_size))
        .collect();
    let mut order: Vec<usize> = (0..group_paths.len()).collect();
    order.sort_by(|&a, &b| {
        let a_paths: Vec<&str> = group_paths[a].iter().map(|id| id.0.as_str()).collect();
        let b_paths: Vec<&str> = group_paths[b].iter().map(|id| id.0.as_str()).collect();
        a_paths.cmp(&b_paths)
    });
    let ordered_paths: Vec<Vec<TrackId>> = order.iter().map(|&i| group_paths[i].clone()).collect();
    let ordered_starts: Vec<usize> = order.iter().map(|&i| starts[i]).collect();
    group_paths = ordered_paths;
    let group_tracks = group_paths.iter().map(Vec::len).sum();
    DenseExpected {
        groups: group_paths.len(),
        group_tracks,
        group_paths,
        group_starts: ordered_starts,
        coverage: ExpectedCoverage {
            total: tracks,
            analyzed: tracks,
            matched: tracks,
            pending_fingerprint: 0,
            pending_match: 0,
            too_short: 0,
            failed: 0,
        },
    }
}

#[allow(clippy::too_many_lines)]
fn build_dense_fixture_db(db_path: &Path, tracks: usize, groups: usize) -> Result<(), String> {
    let mut store = open_store(db_path)?;
    let blobs = views_blob_pool(ChromaprintFingerprinter::new())?;
    let root = PathBuf::from(crate::fixture::LIBRARY_ROOT);
    let group_size = DENSE_GROUP_COPIES;
    let starts = dense_group_starts(groups, group_size);

    for chunk_start in (0..tracks).step_by(SEED_BATCH_SIZE) {
        let chunk_end = (chunk_start + SEED_BATCH_SIZE).min(tracks);
        let scan_tracks: Vec<Track> = (chunk_start..chunk_end)
            .map(|index| duplicate_fixture_track(&root, index))
            .collect();
        store
            .apply_scan_batch(&scan_tracks)
            .map_err(|error| format!("cannot seed dense fixture Tracks: {error}"))?;
        let writes: Vec<FingerprintWrite> = (chunk_start..chunk_end)
            .map(|index| FingerprintWrite {
                path: TrackId::from_path(&fingerprint_track_path(&root, index)),
                algorithm_version: CURRENT_ALGORITHM_VERSION,
                duration_nanos: Some(180_000_000_000),
                source_len: 1_000_000,
                source_mtime_nanos: Some(1_700_000_000_000_000_000),
                status: FingerprintStatus::Ready,
                fingerprint: Some(blobs[index % VIEWS_BLOB_POOL].clone()),
                error: None,
            })
            .collect();
        store
            .apply_fingerprint_batch(&writes)
            .map_err(|error| format!("cannot seed dense fixture fingerprints: {error}"))?;
    }

    let mut edges: Vec<DuplicateEdge> = Vec::new();
    for &start in &starts {
        edges.extend(dense_group_edges(&root, start, group_size));
    }
    if !edges.is_empty() {
        store
            .apply_match_batch(&edges, &[])
            .map_err(|error| format!("cannot seed dense fixture edges: {error}"))?;
    }
    // Every row is ready and matched, including the grouped copies.
    let matched_paths: Vec<TrackId> = (0..tracks)
        .map(|index| TrackId::from_path(&fingerprint_track_path(&root, index)))
        .collect();
    for chunk in matched_paths.chunks(VIEWS_MATCH_BATCH) {
        store
            .apply_match_batch(&[], chunk)
            .map_err(|error| format!("cannot mark dense fixture Tracks matched: {error}"))?;
    }
    store
        .with_connection(|conn| conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)"))
        .map_err(|error| format!("cannot checkpoint the dense fixture store: {error}"))?;
    Ok(())
}

fn ensure_dense_fixture(
    workspace: &Workspace,
    tracks: usize,
    groups: usize,
) -> Result<PathBuf, String> {
    let variant = format!("dense-groups-{groups}-x{DENSE_GROUP_COPIES}-v1");
    let marker = FixtureMarker::new("duplicates-views-dense", tracks).variant(&variant);
    let dir = marker.ensure_in(workspace, |tmp| {
        build_dense_fixture_db(&tmp.join("riff.sqlite3"), tracks, groups)
    })?;
    Ok(dir.join("riff.sqlite3"))
}

fn verify_dense_result(
    groups: &[DuplicateGroupView],
    coverage: DuplicateCoverage,
    expected: &DenseExpected,
) -> Result<(), String> {
    if groups.len() != expected.groups {
        return Err(format!(
            "dense duplicate projection returned {} groups, expected {}",
            groups.len(),
            expected.groups
        ));
    }
    for (position, (group, expected_paths)) in
        groups.iter().zip(expected.group_paths.iter()).enumerate()
    {
        let actual_paths: Vec<&str> = group
            .copies
            .iter()
            .map(|copy| copy.track.id.0.as_str())
            .collect();
        let expected_ids: Vec<&str> = expected_paths.iter().map(|id| id.0.as_str()).collect();
        if actual_paths != expected_ids {
            return Err(format!(
                "dense group {position} holds Tracks {actual_paths:?}, expected {expected_ids:?}"
            ));
        }
        let start = expected.group_starts[position];
        let expected_title = format!("Song {start:06}");
        let expected_artist =
            crate::fixture::artist_name(start / crate::fixture::TRACKS_PER_ARTIST);
        if group.title != expected_title || group.artist != expected_artist {
            return Err(format!(
                "dense group {position} displays {:?} by {:?}, expected {expected_title:?} by {expected_artist:?}",
                group.title, group.artist
            ));
        }
        if (group.confidence - VIEWS_EDGE_CONFIDENCE).abs() > 1e-9
            || (group.overlap_ratio - VIEWS_EDGE_OVERLAP).abs() > 1e-9
        {
            return Err(format!(
                "dense group {position} evidence is confidence {} overlap {}, expected {VIEWS_EDGE_CONFIDENCE} / {VIEWS_EDGE_OVERLAP}",
                group.confidence, group.overlap_ratio
            ));
        }
    }
    let actual_tracks: usize = groups.iter().map(DuplicateGroupView::track_count).sum();
    if actual_tracks != expected.group_tracks {
        return Err(format!(
            "dense duplicate projection returned {actual_tracks} group Tracks, expected {}",
            expected.group_tracks
        ));
    }
    let actual = ExpectedCoverage {
        total: coverage.total,
        analyzed: coverage.analyzed,
        matched: coverage.matched,
        pending_fingerprint: coverage.pending_fingerprint,
        pending_match: coverage.pending_match,
        too_short: coverage.too_short,
        failed: coverage.failed,
    };
    if actual != expected.coverage {
        return Err(format!(
            "dense duplicate coverage is {actual:?}, expected {:?}",
            expected.coverage
        ));
    }
    Ok(())
}

struct DenseOutcome {
    first_read_ns: u64,
    warm_ns_per_call: u64,
    groups: usize,
    group_tracks: usize,
    coverage: DuplicateCoverage,
    blob_reads: u64,
    metadata_reads: u64,
}

#[allow(clippy::too_many_lines)]
fn dense_trial(fixture_db: &Path, tracks: usize, groups: usize) -> Result<DenseOutcome, String> {
    let store = open_store(fixture_db)?;
    let root = PathBuf::from(crate::fixture::LIBRARY_ROOT);
    let expected = dense_expected(tracks, groups, DENSE_GROUP_COPIES, &root);

    let blob_reads = Arc::new(AtomicU64::new(0));
    let metadata_reads = Arc::new(AtomicU64::new(0));
    {
        let blob_counter = Arc::clone(&blob_reads);
        let metadata_counter = Arc::clone(&metadata_reads);
        store
            .with_connection(|conn| {
                conn.authorizer(Some(move |ctx: rusqlite::hooks::AuthContext<'_>| {
                    if let rusqlite::hooks::AuthAction::Read {
                        table_name,
                        column_name,
                    } = ctx.action
                        && table_name == "track_fingerprints"
                    {
                        metadata_counter.fetch_add(1, Ordering::Relaxed);
                        if column_name == "fingerprint" {
                            blob_counter.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    rusqlite::hooks::Authorization::Allow
                }))?;
                Ok(())
            })
            .map_err(|error| format!("cannot register the SQLite authorizer: {error}"))?;
    }
    let first_path = TrackId::from_path(&fingerprint_track_path(&root, 0));
    let record = store
        .fingerprint_record(&first_path)
        .map_err(|error| format!("positive-control record read failed: {error}"))?
        .ok_or_else(|| "positive-control fingerprint row is missing".to_string())?;
    if record.fingerprint.as_deref().is_none_or(<[u8]>::is_empty) {
        return Err("positive-control fingerprint record returned no BLOB".to_string());
    }
    if blob_reads.load(Ordering::Relaxed) == 0 {
        return Err(
            "the SQLite authorizer did not observe the positive-control fingerprint BLOB read"
                .to_string(),
        );
    }
    store
        .with_connection(|conn| {
            conn.flush_prepared_statement_cache();
            Ok(())
        })
        .map_err(|error| format!("cannot flush the statement cache before timing: {error}"))?;
    blob_reads.store(0, Ordering::Relaxed);
    metadata_reads.store(0, Ordering::Relaxed);

    let start = Instant::now();
    let mut views = session_views_over(&store);
    let first_groups = views.duplicate_groups(&DuplicateScope::All);
    let coverage = views.duplicate_coverage(&DuplicateScope::All);
    let first_read_ns = elapsed_ns(start);
    let observed_blob_reads = blob_reads.load(Ordering::Relaxed);
    let observed_metadata_reads = metadata_reads.load(Ordering::Relaxed);
    if observed_blob_reads != 0 {
        return Err(format!(
            "first dense projection read read the fingerprint BLOB column {observed_blob_reads} times"
        ));
    }
    verify_dense_result(&first_groups, coverage, &expected)?;

    blob_reads.store(0, Ordering::Relaxed);
    metadata_reads.store(0, Ordering::Relaxed);
    let warm_start = Instant::now();
    let mut warm_groups = Arc::clone(&first_groups);
    let mut warm_coverage = coverage;
    for _ in 0..VIEWS_WARM_CALLS {
        warm_groups = std::hint::black_box(views.duplicate_groups(&DuplicateScope::All));
        warm_coverage = std::hint::black_box(views.duplicate_coverage(&DuplicateScope::All));
    }
    let warm_ns_per_call = elapsed_ns(warm_start) / u64::try_from(VIEWS_WARM_CALLS).unwrap_or(1);
    verify_dense_result(&warm_groups, warm_coverage, &expected)?;
    if blob_reads.load(Ordering::Relaxed) != 0 {
        return Err("warm dense projection read read the fingerprint BLOB column".to_string());
    }
    if metadata_reads.load(Ordering::Relaxed) != 0 {
        return Err(format!(
            "warm dense projection read issued {} track_fingerprints metadata reads",
            metadata_reads.load(Ordering::Relaxed)
        ));
    }

    Ok(DenseOutcome {
        first_read_ns,
        warm_ns_per_call,
        groups: first_groups.len(),
        group_tracks: first_groups
            .iter()
            .map(DuplicateGroupView::track_count)
            .sum(),
        coverage,
        blob_reads: observed_blob_reads,
        metadata_reads: observed_metadata_reads,
    })
}

pub fn measure_views_dense(
    workspace: &Workspace,
    case: &Case,
    tracks: usize,
    groups: usize,
    runs: usize,
) -> Result<Measurement, String> {
    let fixture_db = ensure_dense_fixture(workspace, tracks, groups)?;
    let result_bytes = database_bytes(&fixture_db);
    let mut samples = Vec::with_capacity(runs);
    let mut warm_samples = Vec::with_capacity(runs);
    let mut errors = 0usize;
    let mut last: Option<DenseOutcome> = None;
    for _ in 0..runs {
        match dense_trial(&fixture_db, tracks, groups) {
            Ok(outcome) => {
                samples.push(outcome.first_read_ns);
                warm_samples.push(outcome.warm_ns_per_call);
                last = Some(outcome);
            }
            Err(error) => {
                errors += 1;
                eprintln!("# {} trial failed: {error}", case.id);
            }
        }
    }
    let work = Some(u64::try_from(tracks).unwrap_or(u64::MAX));
    let mut measurement = Measurement::from_samples(
        case,
        samples,
        errors,
        runs,
        work,
        Some("tracks"),
        DENSE_NOTES,
    );
    if let Some(outcome) = last {
        let warm_median =
            crate::model::summarize(&warm_samples).map_or(0, |summary| summary.median);
        let coverage = outcome.coverage;
        measurement = measurement.with_result_bytes(result_bytes);
        measurement.notes = format!(
            "{DENSE_NOTES}; tracks={tracks}; groups={}; group_size={DENSE_GROUP_COPIES}; group_tracks={}; coverage_total={}; coverage_analyzed={}; coverage_matched={}; coverage_pending_fingerprint={}; coverage_pending_match={}; coverage_too_short={}; coverage_failed={}; blob_reads={}; metadata_reads={}; warm_reads_per_sample={VIEWS_WARM_CALLS}; warm_read_ns_per_call={warm_median}",
            outcome.groups,
            outcome.group_tracks,
            coverage.total,
            coverage.analyzed,
            coverage.matched,
            coverage.pending_fingerprint,
            coverage.pending_match,
            coverage.too_short,
            coverage.failed,
            outcome.blob_reads,
            outcome.metadata_reads,
        );
    }
    Ok(measurement)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_seed_groups_and_coverage_match_pinned_ground_truth() {
        let starts = expected_group_starts(10_000);
        assert_eq!(starts.len(), 100);
        assert_eq!(&starts[..3], &[0, 100, 200]);
        assert_eq!(*starts.last().expect("last group"), 9_900);

        let coverage = expected_views_coverage(10_000);
        assert_eq!(
            coverage,
            ExpectedCoverage {
                total: 10_000,
                analyzed: 9_800,
                matched: 9_600,
                pending_fingerprint: 100,
                pending_match: 100,
                too_short: 100,
                failed: 100,
            }
        );

        let starts_50k = expected_group_starts(50_000);
        assert_eq!(starts_50k.len(), 500);
        assert_eq!(*starts_50k.last().expect("last group"), 49_900);
        let coverage_50k = expected_views_coverage(50_000);
        assert_eq!(
            coverage_50k,
            ExpectedCoverage {
                total: 50_000,
                analyzed: 49_000,
                matched: 48_000,
                pending_fingerprint: 500,
                pending_match: 500,
                too_short: 500,
                failed: 500,
            }
        );
    }

    #[test]
    fn views_seed_layout_keeps_group_members_ready_and_matched() {
        for start in expected_group_starts(10_000) {
            for index in start..start + VIEWS_GROUP_COPIES {
                assert_eq!(seed_row_kind(index), SeedRowKind::ReadyMatched);
            }
        }
        assert_eq!(seed_row_kind(996), SeedRowKind::ReadyUnmatched);
        assert_eq!(seed_row_kind(997), SeedRowKind::Missing);
        assert_eq!(seed_row_kind(998), SeedRowKind::TooShort);
        assert_eq!(seed_row_kind(999), SeedRowKind::Unreadable);
        assert_eq!(seed_row_kind(1_000), SeedRowKind::ReadyMatched);
    }

    #[test]
    fn views_seed_groups_exclude_partial_trailing_groups() {
        assert_eq!(expected_group_starts(2), Vec::<usize>::new());
        assert_eq!(expected_group_starts(3), vec![0]);
        assert_eq!(expected_group_starts(250), vec![0, 100, 200]);
    }

    #[test]
    fn views_expected_group_paths_and_edges_are_ordered() {
        let root = Path::new(crate::fixture::LIBRARY_ROOT);
        let ids = expected_group_paths(root, 100);
        assert_eq!(ids.len(), 3);
        assert!(ids[0].0 < ids[1].0 && ids[1].0 < ids[2].0);
        assert_eq!(
            ids[0],
            TrackId::from_path(&fingerprint_track_path(root, 100))
        );

        let edges = seeded_group_edges(root, 100);
        assert_eq!(edges.len(), 3);
        assert!(edges.iter().all(|edge| edge.track_a.0 < edge.track_b.0));
        assert!(
            edges
                .iter()
                .all(|edge| (edge.confidence - VIEWS_EDGE_CONFIDENCE).abs() < 1e-9)
        );
        assert!(
            edges
                .iter()
                .all(|edge| (edge.overlap_ratio - VIEWS_EDGE_OVERLAP).abs() < 1e-9)
        );
    }

    #[test]
    fn views_blob_pool_is_non_empty_and_sized_for_a_three_minute_track() {
        let blobs = views_blob_pool(ChromaprintFingerprinter::new()).expect("blob pool");
        assert_eq!(blobs.len(), VIEWS_BLOB_POOL);
        for blob in &blobs {
            assert!(
                blob.len() > 100,
                "a 1450-hash compressed fingerprint should be well over 100 bytes, got {}",
                blob.len()
            );
        }
    }

    #[test]
    fn clear_seed_groups_and_edges_split_evenly_across_two_roots() {
        let (root_a, root_b) = clear_roots();
        assert_eq!(clear_half(10_000), 5_000);
        assert_eq!(clear_expected_groups(10_000), 50);
        assert_eq!(clear_expected_edges(10_000), 150);
        let edges = clear_seeded_edges(5_000, &root_a, &root_b);
        assert_eq!(edges.len(), 300);
        assert!(edges.iter().all(|edge| edge.track_a.0 < edge.track_b.0));
        let root_a = root_a.to_string_lossy();
        let root_b = root_b.to_string_lossy();
        assert!(
            edges[..150]
                .iter()
                .all(|edge| edge.track_a.0.contains(root_a.as_ref())),
            "the first half of the seeded edges belongs to the cleared root"
        );
        assert!(
            edges[150..]
                .iter()
                .all(|edge| edge.track_a.0.contains(root_b.as_ref())),
            "the second half of the seeded edges belongs to the sibling root"
        );
    }

    #[test]
    fn scoped_layout_splits_evenly_and_keeps_groups_within_one_root() {
        let (root_a, root_b) = scoped_roots();
        assert_eq!(scoped_half(10_000), 5_000);
        assert_eq!(scoped_group_starts(5_000).len(), 50);
        assert_eq!(scoped_root_edges(5_000, &root_a).len(), 150);
        assert_eq!(scoped_root_edges(5_000, &root_b).len(), 150);

        let expected_a = scoped_expected(5_000, &root_a);
        assert_eq!(expected_a.groups, 50);
        assert_eq!(expected_a.group_tracks, 150);
        assert_eq!(
            expected_a.coverage,
            ExpectedCoverage {
                total: 5_000,
                analyzed: 4_900,
                matched: 4_800,
                pending_fingerprint: 50,
                pending_match: 50,
                too_short: 50,
                failed: 50,
            }
        );
        let root_a_text = root_a.to_string_lossy();
        for group in &expected_a.group_paths {
            assert_eq!(group.len(), 3);
            assert!(group[0].0 < group[1].0 && group[1].0 < group[2].0);
            assert!(
                group.iter().all(|id| id.0.contains(root_a_text.as_ref())),
                "every root-a group member stays under root_a"
            );
        }
        // The two roots' member sets are disjoint.
        let sibling_text = root_b.to_string_lossy();
        for group in &expected_a.group_paths {
            assert!(
                group.iter().all(|id| !id.0.contains(sibling_text.as_ref())),
                "no root-a group leaks into root_b"
            );
        }
    }

    #[test]
    fn scoped_expected_order_is_by_member_path_list() {
        let (root_a, _) = scoped_roots();
        let expected = scoped_expected(5_000, &root_a);
        for pair in expected.group_paths.windows(2) {
            let left: Vec<&str> = pair[0].iter().map(|id| id.0.as_str()).collect();
            let right: Vec<&str> = pair[1].iter().map(|id| id.0.as_str()).collect();
            assert!(left <= right, "scoped groups are in path order");
        }
    }

    #[test]
    fn dense_layout_yields_exact_cliques_and_full_coverage() {
        let root = Path::new(crate::fixture::LIBRARY_ROOT);
        assert_eq!(dense_group_starts(100, 20).len(), 100);
        assert_eq!(dense_group_starts(100, 20)[0], 0);
        assert_eq!(dense_group_starts(100, 20)[1], 20);
        assert_eq!(*dense_group_starts(100, 20).last().expect("last"), 1_980);

        let expected = dense_expected(10_000, 100, DENSE_GROUP_COPIES, root);
        assert_eq!(expected.groups, 100);
        assert_eq!(expected.group_tracks, 2_000);
        assert_eq!(
            expected.coverage,
            ExpectedCoverage {
                total: 10_000,
                analyzed: 10_000,
                matched: 10_000,
                pending_fingerprint: 0,
                pending_match: 0,
                too_short: 0,
                failed: 0,
            }
        );
        for group in &expected.group_paths {
            assert_eq!(group.len(), DENSE_GROUP_COPIES);
            assert!(group.windows(2).all(|pair| pair[0].0 < pair[1].0));
        }

        // Smoke shape: 20 groups of 20 = 400 grouped Tracks.
        let smoke = dense_expected(2_000, 20, DENSE_GROUP_COPIES, root);
        assert_eq!(smoke.groups, 20);
        assert_eq!(smoke.group_tracks, 400);
    }

    #[test]
    fn dense_edges_are_full_cliques_of_confidence_and_overlap() {
        let root = Path::new(crate::fixture::LIBRARY_ROOT);
        let edges = dense_group_edges(root, 0, DENSE_GROUP_COPIES);
        assert_eq!(
            edges.len(),
            DENSE_GROUP_COPIES * (DENSE_GROUP_COPIES - 1) / 2
        );
        assert!(edges.iter().all(|edge| edge.track_a.0 < edge.track_b.0));
        assert!(
            edges
                .iter()
                .all(|edge| (edge.confidence - VIEWS_EDGE_CONFIDENCE).abs() < 1e-9)
        );
        assert!(
            edges
                .iter()
                .all(|edge| (edge.overlap_ratio - VIEWS_EDGE_OVERLAP).abs() < 1e-9)
        );
    }
}
