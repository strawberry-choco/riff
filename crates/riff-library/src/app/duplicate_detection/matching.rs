//! Production matching over stored fingerprints: stream ready payloads one
//! bounded page at a time, block against the transient band index, verify the
//! proposed candidates with the full matcher, and commit verified edges with
//! their matched Tracks atomically.
//!
//! The blocking index holds postings only. Each fingerprint is decompressed,
//! proposed, inserted, and dropped before the next Track is read, so matching
//! memory is bounded by the transient index rather than by the Library's raw
//! fingerprint payloads. The index is rebuilt per pass; V1 persists no band
//! table.
//!
//! Interruption is resumable: a Track is marked `matched = 1` only in the same
//! commit as its verified edges, so a cancelled or failed batch leaves its
//! Tracks at `matched = 0` and the next pass selects them again.

use crate::app::duplicate_detection::blocking::{BlockingIndex, CandidatePair};
use crate::app::duplicate_detection::matcher::match_at_offsets;
use crate::app::store::{
    DuplicateEdge, FingerprintMetadata, FingerprintMutationStore, FingerprintQueryStore,
    FingerprintStatus, StoreError, StoredFingerprint,
};
use crate::app::traits::AudioFingerprinter;
use riff_persistence::track::TrackId;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How many matched Tracks share one durable `apply_match_batch` commit —
/// the same batch size as the Fingerprint Pass, so an interrupted match keeps
/// every batch it already committed.
pub const MATCH_BATCH_SIZE: usize = 10;

/// How many stored fingerprints one `ready_fingerprints` page brings across
/// the store boundary.
pub const MATCH_PAGE_SIZE: usize = 256;

/// How many already-decompressed candidate endpoints the matcher keeps beside
/// the current Track. Bounded so matching memory never scales with the
/// Library's raw payloads.
const CANDIDATE_CACHE_CAP: usize = 64;

/// What one production matching run did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MatchReport {
    /// Candidate pairs proposed by blocking (including pairs between two
    /// already-matched Tracks, which are still proposed before being skipped).
    pub candidates: usize,
    /// Candidate pairs the full matcher verified.
    pub verified_pairs: usize,
    /// Verified edges committed by `apply_match_batch`.
    pub edges_committed: usize,
    /// Pending Tracks marked `matched = 1` by a committed batch.
    pub matched: usize,
    /// Current-version ready Tracks still awaiting matching after this run.
    pub pending_remaining: usize,
    /// Tracks whose decompression or match commit failed.
    pub failed: usize,
    /// The first failure's reason, for the outcome report.
    pub first_failure: Option<String>,
    /// True when cancellation stopped matching before every pending Track was
    /// handled.
    pub cancelled: bool,
}

impl MatchReport {
    fn fail(&mut self, reason: String) {
        self.failed += 1;
        if self.first_failure.is_none() {
            self.first_failure = Some(reason);
        }
    }
}

/// Match every current-version ready Track that still has `matched = 0`,
/// against every other current-version ready Track, committing verified
/// edges and matched flags in atomic batches.
///
/// `progress` receives `(done, total)` where `total` is the number of pending
/// Tracks at the start of matching and `done` counts pending Tracks handled.
/// The callback is only called when there is pending work.
pub fn match_pending(
    fingerprinter: &dyn AudioFingerprinter,
    queries: &dyn FingerprintQueryStore,
    mutations: &mut dyn FingerprintMutationStore,
    algorithm_version: u32,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
) -> MatchReport {
    match_pending_observed(
        fingerprinter,
        queries,
        mutations,
        algorithm_version,
        cancel,
        progress,
        &mut |_, _| {},
    )
}

/// [`match_pending`] with an observer called for every candidate pair blocking
/// proposes, before full verification. Benchmarks use it to prove candidate
/// recall without retaining candidate paths in memory.
#[allow(clippy::too_many_arguments)]
pub fn match_pending_observed(
    fingerprinter: &dyn AudioFingerprinter,
    queries: &dyn FingerprintQueryStore,
    mutations: &mut dyn FingerprintMutationStore,
    algorithm_version: u32,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
    on_candidate: &mut dyn FnMut(&TrackId, &TrackId),
) -> MatchReport {
    let mut report = MatchReport::default();
    let Some(pending) = pending_paths(queries, algorithm_version, &mut report) else {
        return report;
    };
    report.pending_remaining = pending.len();
    if pending.is_empty() {
        return report;
    }

    progress(0, pending.len());
    let mut matcher = Matcher {
        fingerprinter,
        queries,
        mutations,
        cancel,
        on_candidate,
        index: BlockingIndex::new(),
        paths: Vec::new(),
        durations: Vec::new(),
        pending_flags: Vec::new(),
        candidate_cache: HashMap::new(),
        batch_edges: Vec::new(),
        batch_paths: Vec::new(),
        done: 0,
    };
    let mut after: Option<TrackId> = None;
    loop {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        let page =
            match queries.ready_fingerprints(algorithm_version, after.as_ref(), MATCH_PAGE_SIZE) {
                Ok(page) => page,
                Err(error) => {
                    report.fail(format!("failed to read stored fingerprints: {error}"));
                    break;
                }
            };
        if page.is_empty() {
            break;
        }
        let page_len = page.len();
        let last_path = page.last().map(|row| row.path.clone());
        matcher.process_page(page, &pending, progress, &mut report);
        matcher.flush(&mut report);
        if report.cancelled || page_len < MATCH_PAGE_SIZE {
            break;
        }
        after = last_path;
    }
    matcher.flush(&mut report);
    report.pending_remaining = pending.len().saturating_sub(report.matched);
    report
}

/// Mutable streaming state of one matching run: the transient blocking index,
/// the path-indexed Track tables, the bounded candidate cache, and the open
/// match batch.
struct Matcher<'a> {
    fingerprinter: &'a dyn AudioFingerprinter,
    queries: &'a dyn FingerprintQueryStore,
    mutations: &'a mut dyn FingerprintMutationStore,
    cancel: &'a AtomicBool,
    on_candidate: &'a mut dyn FnMut(&TrackId, &TrackId),
    index: BlockingIndex,
    paths: Vec<TrackId>,
    durations: Vec<Duration>,
    pending_flags: Vec<bool>,
    candidate_cache: HashMap<usize, Vec<u32>>,
    batch_edges: Vec<DuplicateEdge>,
    batch_paths: Vec<TrackId>,
    done: usize,
}

impl Matcher<'_> {
    /// Commit the open matching batch, if any.
    fn flush(&mut self, report: &mut MatchReport) {
        flush_match_batch(
            self.mutations,
            &mut self.batch_edges,
            &mut self.batch_paths,
            report,
        );
    }

    /// Process one keyset page of stored fingerprints in path order: propose
    /// against earlier Tracks, verify candidates involving a pending Track,
    /// index the current Track, and flush a full batch.
    fn process_page(
        &mut self,
        page: Vec<StoredFingerprint>,
        pending: &HashSet<String>,
        progress: &mut dyn FnMut(usize, usize),
        report: &mut MatchReport,
    ) {
        for stored in page {
            if self.cancel.load(Ordering::Relaxed) {
                report.cancelled = true;
                break;
            }
            let current = self.paths.len();
            let current_pending = pending.contains(stored.path.0.as_str());
            self.paths.push(stored.path.clone());
            self.pending_flags.push(current_pending);
            self.durations.push(duration_of(&stored));
            let raw = match self
                .fingerprinter
                .decompress_fingerprint(&stored.fingerprint)
            {
                Ok(raw) => raw,
                Err(error) => {
                    report.fail(format!("{}: {error}", stored.path.0));
                    if current_pending {
                        self.done += 1;
                        progress(self.done, pending.len());
                    }
                    continue;
                }
            };
            let duration = self.durations[current];
            let candidates = self.index.propose(current, duration, &raw);
            for candidate in candidates {
                self.verify_candidate(current, current_pending, &raw, candidate, report);
            }
            self.index.insert(current, duration, &raw);
            if current_pending {
                self.batch_paths.push(stored.path);
                self.done += 1;
                progress(self.done, pending.len());
            }
            if self.batch_paths.len() >= MATCH_BATCH_SIZE {
                self.flush(report);
            }
        }
    }

    /// Verify one proposed candidate pair when at least one endpoint is
    /// pending, recording a verified edge in the open batch.
    fn verify_candidate(
        &mut self,
        current: usize,
        current_pending: bool,
        raw: &[u32],
        candidate: CandidatePair,
        report: &mut MatchReport,
    ) {
        report.candidates += 1;
        let CandidatePair { a, b, offsets, .. } = candidate;
        if b != current {
            return;
        }
        if !current_pending && !self.pending_flags.get(a).copied().unwrap_or(false) {
            return;
        }
        (self.on_candidate)(&self.paths[a], &self.paths[b]);
        let other_raw = if a == current {
            raw
        } else {
            let Some(other_raw) = cached_raw(
                a,
                &self.paths,
                self.queries,
                self.fingerprinter,
                &mut self.candidate_cache,
                report,
            ) else {
                return;
            };
            other_raw
        };
        let Some(score) = match_at_offsets(other_raw, raw, &offsets) else {
            return;
        };
        if !score.verified {
            return;
        }
        report.verified_pairs += 1;
        let (track_a, track_b) = if self.paths[a].0 <= self.paths[b].0 {
            (self.paths[a].clone(), self.paths[b].clone())
        } else {
            (self.paths[b].clone(), self.paths[a].clone())
        };
        self.batch_edges.push(DuplicateEdge {
            track_a,
            track_b,
            confidence: score.score,
            overlap_ratio: score.overlap_ratio,
        });
    }
}

/// Read BLOB-free metadata and return the paths of current-version ready rows
/// still awaiting matching. A metadata read failure is recorded on `report`.
fn pending_paths(
    queries: &dyn FingerprintQueryStore,
    algorithm_version: u32,
    report: &mut MatchReport,
) -> Option<HashSet<String>> {
    let rows = match queries.all_fingerprint_metadata() {
        Ok(rows) => rows,
        Err(error) => {
            report.fail(format!("failed to read fingerprint metadata: {error}"));
            return None;
        }
    };
    Some(
        rows.into_iter()
            .filter(|row: &FingerprintMetadata| {
                row.status == FingerprintStatus::Ready
                    && row.algorithm_version == algorithm_version
                    && !row.matched
            })
            .map(|row| row.path.0)
            .collect(),
    )
}

fn duration_of(stored: &StoredFingerprint) -> Duration {
    stored
        .duration_nanos
        .and_then(|nanos| u64::try_from(nanos).ok())
        .map_or(Duration::ZERO, Duration::from_nanos)
}

/// Fetch and decompress one earlier candidate endpoint, keeping a bounded
/// number of recently used raw sequences. A read or decompression failure is
/// recorded on `report` and answers `None`.
fn cached_raw<'a>(
    index: usize,
    paths: &[TrackId],
    queries: &dyn FingerprintQueryStore,
    fingerprinter: &dyn AudioFingerprinter,
    cache: &'a mut HashMap<usize, Vec<u32>>,
    report: &mut MatchReport,
) -> Option<&'a [u32]> {
    if !cache.contains_key(&index) {
        let path = &paths[index];
        let record = match queries.fingerprint_record(path) {
            Ok(Some(record)) => record,
            Ok(None) => {
                report.fail(format!(
                    "{}: fingerprint row vanished during matching",
                    path.0
                ));
                return None;
            }
            Err(error) => {
                report.fail(format!("{}: {error}", path.0));
                return None;
            }
        };
        let Some(blob) = record.fingerprint else {
            report.fail(format!("{}: ready fingerprint has no payload", path.0));
            return None;
        };
        let raw = match fingerprinter.decompress_fingerprint(&blob) {
            Ok(raw) => raw,
            Err(error) => {
                report.fail(format!("{}: {error}", path.0));
                return None;
            }
        };
        if cache.len() >= CANDIDATE_CACHE_CAP {
            cache.clear();
        }
        cache.insert(index, raw);
    }
    cache.get(&index).map(Vec::as_slice)
}

/// Commit one matching batch: edges and matched flags land together or not at
/// all. A failed commit counts every path in the batch as failed and leaves
/// them pending for the next run.
fn flush_match_batch(
    mutations: &mut dyn FingerprintMutationStore,
    edges: &mut Vec<DuplicateEdge>,
    paths: &mut Vec<TrackId>,
    report: &mut MatchReport,
) {
    if edges.is_empty() && paths.is_empty() {
        return;
    }
    let count = paths.len();
    match mutations.apply_match_batch(edges, paths) {
        Ok(committed_edges) => {
            report.matched += count;
            report.edges_committed += committed_edges;
        }
        Err(error) => {
            for _ in 0..count {
                report.fail(format!("failed to commit match batch: {error}"));
            }
        }
    }
    edges.clear();
    paths.clear();
}

/// Marker keeping the public re-export surface honest when only store ports
/// are used here.
#[allow(dead_code)]
fn _store_error_is_used(_: StoreError) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::errors::LibraryError;
    use crate::app::store::{FingerprintWrite, StoreGeneration};
    use crate::app::traits::FingerprintOutcome;
    use riff_persistence::test_support::StubFingerprintQueryStore;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    const VERSION: u32 = 1;

    fn sequence(len: usize, seed: u64) -> Vec<u32> {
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

    /// A fingerprinter whose "compressed" form is the raw u32 sequence in
    /// little-endian bytes.
    struct BytesFingerprinter;

    impl AudioFingerprinter for BytesFingerprinter {
        fn fingerprint_track(&self, _path: &Path) -> Result<FingerprintOutcome, LibraryError> {
            Err(LibraryError::Fingerprint("not used".to_string()))
        }

        fn compress_fingerprint(&self, raw: &[u32]) -> Result<Vec<u8>, LibraryError> {
            Ok(raw.iter().flat_map(|value| value.to_le_bytes()).collect())
        }

        fn decompress_fingerprint(&self, compressed: &[u8]) -> Result<Vec<u32>, LibraryError> {
            if !compressed.len().is_multiple_of(4) {
                return Err(LibraryError::Fingerprint("bad blob".to_string()));
            }
            Ok(compressed
                .as_chunks::<4>()
                .0
                .iter()
                .map(|chunk| u32::from_le_bytes(*chunk))
                .collect())
        }
    }

    fn metadata(path: &str, matched: bool) -> FingerprintMetadata {
        FingerprintMetadata {
            path: TrackId(path.to_string()),
            algorithm_version: VERSION,
            duration_nanos: Some(15_000_000_000),
            source_len: 1,
            source_mtime_nanos: Some(1),
            status: FingerprintStatus::Ready,
            error: None,
            matched,
            computed_at_nanos: 1,
        }
    }

    fn blob(raw: &[u32]) -> Vec<u8> {
        BytesFingerprinter
            .compress_fingerprint(raw)
            .expect("compress")
    }

    #[derive(Default)]
    struct Recorded {
        commits: Vec<(Vec<DuplicateEdge>, Vec<TrackId>)>,
        generation: StoreGeneration,
        fail: bool,
    }

    #[derive(Clone)]
    struct Mutations(Arc<Mutex<Recorded>>);

    impl Mutations {
        fn new() -> Self {
            Self(Arc::new(Mutex::new(Recorded::default())))
        }
        fn failing() -> Self {
            Self(Arc::new(Mutex::new(Recorded {
                fail: true,
                ..Recorded::default()
            })))
        }
        fn commits(&self) -> Vec<(Vec<DuplicateEdge>, Vec<TrackId>)> {
            self.0.lock().unwrap().commits.clone()
        }
    }

    impl FingerprintMutationStore for Mutations {
        fn apply_fingerprint_batch(
            &mut self,
            _writes: &[FingerprintWrite],
        ) -> Result<usize, StoreError> {
            Ok(0)
        }

        fn apply_match_batch(
            &mut self,
            edges: &[DuplicateEdge],
            matched_paths: &[TrackId],
        ) -> Result<usize, StoreError> {
            let mut state = self.0.lock().unwrap();
            if state.fail {
                return Err(StoreError::InvalidOperation("store is dead".to_string()));
            }
            state.commits.push((edges.to_vec(), matched_paths.to_vec()));
            state.generation.bump();
            Ok(edges.len())
        }

        fn clear_under(&mut self, _root: &Path) -> Result<usize, StoreError> {
            Ok(0)
        }
    }

    fn query_store(rows: &[(&str, &[u32], bool)]) -> StubFingerprintQueryStore {
        let mut store = StubFingerprintQueryStore::empty();
        let mut metadata_rows = Vec::new();
        for (path, raw, matched) in rows {
            metadata_rows.push(metadata(path, *matched));
            store = store.with_blob(TrackId(path.to_string()), blob(raw));
        }
        store.with_metadata(metadata_rows)
    }

    #[test]
    fn exact_duplicates_verify_and_mark_both_tracks_matched() {
        let raw = sequence(120, 1);
        let unrelated = sequence(120, 2);
        let store = query_store(&[
            ("music/a.flac", &raw, false),
            ("music/b.flac", &raw, false),
            ("music/c.flac", &unrelated, false),
        ]);
        let mutations = Mutations::new();
        let cancel = AtomicBool::new(false);
        let report = match_pending(
            &BytesFingerprinter,
            &store,
            &mut mutations.clone(),
            VERSION,
            &cancel,
            &mut |_, _| {},
        );
        assert_eq!(report.verified_pairs, 1);
        assert_eq!(report.edges_committed, 1);
        assert_eq!(report.matched, 3);
        assert_eq!(report.pending_remaining, 0);
        assert_eq!(report.failed, 0);
        let commits = mutations.commits();
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].0.len(), 1);
        assert_eq!(commits[0].0[0].track_a.0, "music/a.flac");
        assert_eq!(commits[0].0[0].track_b.0, "music/b.flac");
        assert_eq!(commits[0].1.len(), 3);
    }

    #[test]
    fn a_pending_track_with_no_duplicates_is_still_marked_matched() {
        let store = query_store(&[("music/a.flac", &sequence(120, 3), false)]);
        let mutations = Mutations::new();
        let report = match_pending(
            &BytesFingerprinter,
            &store,
            &mut mutations.clone(),
            VERSION,
            &AtomicBool::new(false),
            &mut |_, _| {},
        );
        assert_eq!(report.matched, 1);
        assert_eq!(report.verified_pairs, 0);
        let commits = mutations.commits();
        assert_eq!(commits.len(), 1);
        assert!(commits[0].0.is_empty());
        assert_eq!(commits[0].1.len(), 1);
    }

    #[test]
    fn already_matched_tracks_are_not_recommitted_but_still_pair_with_pending() {
        let raw = sequence(120, 4);
        let store = query_store(&[("music/a.flac", &raw, true), ("music/b.flac", &raw, false)]);
        let mutations = Mutations::new();
        let report = match_pending(
            &BytesFingerprinter,
            &store,
            &mut mutations.clone(),
            VERSION,
            &AtomicBool::new(false),
            &mut |_, _| {},
        );
        assert_eq!(report.matched, 1, "only the pending track is committed");
        assert_eq!(report.verified_pairs, 1);
        let commits = mutations.commits();
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].1.len(), 1);
        assert_eq!(commits[0].1[0].0, "music/b.flac");
    }

    #[test]
    fn commits_in_batches_of_ten() {
        let rows: Vec<(String, Vec<u32>, bool)> = (0..25usize)
            .map(|i| {
                (
                    format!("music/t{i:02}.flac"),
                    sequence(120, 100 + i as u64),
                    false,
                )
            })
            .collect();
        let refs: Vec<(&str, &[u32], bool)> = rows
            .iter()
            .map(|(path, raw, matched)| (path.as_str(), raw.as_slice(), *matched))
            .collect();
        let store = query_store(&refs);
        let mutations = Mutations::new();
        let report = match_pending(
            &BytesFingerprinter,
            &store,
            &mut mutations.clone(),
            VERSION,
            &AtomicBool::new(false),
            &mut |_, _| {},
        );
        assert_eq!(report.matched, 25);
        let commits = mutations.commits();
        assert_eq!(
            commits
                .iter()
                .map(|(_, paths)| paths.len())
                .collect::<Vec<_>>(),
            vec![10, 10, 5]
        );
    }

    #[test]
    fn cancel_flushes_the_processed_batch_and_leaves_the_rest_pending() {
        let raw = sequence(120, 7);
        let rows: Vec<(String, Vec<u32>, bool)> = (0..25usize)
            .map(|i| {
                let raw = if i == 0 || i == 24 {
                    raw.clone()
                } else {
                    sequence(120, 200 + i as u64)
                };
                (format!("music/t{i:02}.flac"), raw, false)
            })
            .collect();
        let refs: Vec<(&str, &[u32], bool)> = rows
            .iter()
            .map(|(path, raw, matched)| (path.as_str(), raw.as_slice(), *matched))
            .collect();
        let store = query_store(&refs);
        let mutations = Mutations::new();
        let cancel = AtomicBool::new(false);
        let report = match_pending(
            &BytesFingerprinter,
            &store,
            &mut mutations.clone(),
            VERSION,
            &cancel,
            &mut |done, _| {
                if done == 10 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        );
        assert!(report.cancelled);
        assert_eq!(report.matched, 10);
        assert_eq!(report.pending_remaining, 15);
        let commits = mutations.commits();
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].1.len(), 10);
        assert!(
            commits[0].0.is_empty(),
            "the duplicate pair spans the cancelled boundary"
        );

        // Resume over the committed state (the first ten rows are marked
        // matched): the remaining fifteen complete and the pair is found.
        let resumed: Vec<(&str, &[u32], bool)> = rows
            .iter()
            .enumerate()
            .map(|(i, (path, raw, _))| (path.as_str(), raw.as_slice(), i < 10))
            .collect();
        let resumed_store = query_store(&resumed);
        let report = match_pending(
            &BytesFingerprinter,
            &resumed_store,
            &mut mutations.clone(),
            VERSION,
            &AtomicBool::new(false),
            &mut |_, _| {},
        );
        assert!(!report.cancelled);
        assert_eq!(report.matched, 15);
        assert_eq!(report.verified_pairs, 1);
        assert_eq!(report.pending_remaining, 0);
    }

    #[test]
    fn a_commit_failure_marks_nothing_matched_and_keeps_tracks_pending() {
        let store = query_store(&[
            ("music/a.flac", &sequence(120, 8), false),
            ("music/b.flac", &sequence(120, 9), false),
        ]);
        let mutations = Mutations::failing();
        let report = match_pending(
            &BytesFingerprinter,
            &store,
            &mut mutations.clone(),
            VERSION,
            &AtomicBool::new(false),
            &mut |_, _| {},
        );
        assert_eq!(report.matched, 0);
        assert_eq!(report.pending_remaining, 2);
        assert_eq!(report.failed, 2);
        assert!(
            report
                .first_failure
                .as_deref()
                .is_some_and(|reason| reason.contains("failed to commit match batch"))
        );
    }

    #[test]
    fn stale_algorithm_version_rows_are_left_alone() {
        let raw = sequence(120, 10);
        let mut stale = metadata("music/stale.flac", false);
        stale.algorithm_version = VERSION - 1;
        let store = StubFingerprintQueryStore::empty()
            .with_metadata(vec![stale])
            .with_blob(TrackId("music/stale.flac".to_string()), blob(&raw));
        let mutations = Mutations::new();
        let report = match_pending(
            &BytesFingerprinter,
            &store,
            &mut mutations.clone(),
            VERSION,
            &AtomicBool::new(false),
            &mut |_, _| {},
        );
        assert_eq!(report.matched, 0);
        assert!(mutations.commits().is_empty());
    }

    #[test]
    fn candidate_observer_sees_every_proposed_pair() {
        let raw = sequence(120, 11);
        let store = query_store(&[("music/a.flac", &raw, false), ("music/b.flac", &raw, false)]);
        let mutations = Mutations::new();
        let mut seen: Vec<(String, String)> = Vec::new();
        let report = match_pending_observed(
            &BytesFingerprinter,
            &store,
            &mut mutations.clone(),
            VERSION,
            &AtomicBool::new(false),
            &mut |_, _| {},
            &mut |a, b| seen.push((a.0.clone(), b.0.clone())),
        );
        assert_eq!(report.candidates, 1);
        assert_eq!(seen, vec![("music/a.flac".into(), "music/b.flac".into())]);
    }
}
