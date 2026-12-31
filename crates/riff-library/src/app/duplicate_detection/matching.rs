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
//! Interruption is resumable: no pending Track is marked `matched = 1` until
//! the streaming scan over every current-version ready row finishes cleanly.
//! Verified edges involving pending Tracks are buffered during the scan; on a
//! clean completion they commit with the pending Tracks' matched flags in
//! atomic [`MATCH_BATCH_SIZE`] batches. Cancellation, a read failure, or a
//! decompression failure discards the buffers and leaves every still-pending
//! Track at `matched = 0`, because an earlier-path pending Track may still
//! meet its partner at a later path that was not scanned yet. The next run
//! selects every `matched = 0` Track again while already-matched Tracks stay
//! indexed, so resuming still pairs against them.

use crate::app::duplicate_detection::blocking::{BlockingIndex, CandidatePair};
use crate::app::duplicate_detection::matcher::match_at_offsets;
use crate::app::store::{
    DuplicateEdge, FingerprintMetadata, FingerprintMutationStore, FingerprintQueryStore,
    FingerprintStatus, StoredFingerprint,
};
use crate::app::traits::AudioFingerprinter;
use riff_load_balancer::app::cancel_token::CancelToken;
use riff_persistence::track::TrackId;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// How many pending Tracks share one durable `apply_match_batch` commit after
/// the scan completes cleanly — the same batch size as the Fingerprint Pass,
/// so a resumed match keeps every batch it already committed.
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
/// edges and matched flags in atomic batches after a clean scan.
///
/// `progress` receives `(done, total)` where `total` is the number of pending
/// Tracks at the start of matching and `done` counts pending Tracks handled.
/// The callback is only called when there is pending work.
pub fn match_pending(
    fingerprinter: &dyn AudioFingerprinter,
    queries: &dyn FingerprintQueryStore,
    mutations: &mut dyn FingerprintMutationStore,
    algorithm_version: u32,
    cancel: &CancelToken,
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
pub fn match_pending_observed(
    fingerprinter: &dyn AudioFingerprinter,
    queries: &dyn FingerprintQueryStore,
    mutations: &mut dyn FingerprintMutationStore,
    algorithm_version: u32,
    cancel: &CancelToken,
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
        buffered_edges: Vec::new(),
        pending_seen: Vec::new(),
        done: 0,
    };
    let mut after: Option<TrackId> = None;
    loop {
        if cancel.is_cancelled() {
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
        if report.cancelled || page_len < MATCH_PAGE_SIZE {
            break;
        }
        after = last_path;
    }
    if !report.cancelled && report.failed == 0 {
        matcher.commit_batches(&mut report);
    } else {
        matcher.discard_buffers();
    }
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
    cancel: &'a CancelToken,
    on_candidate: &'a mut dyn FnMut(&TrackId, &TrackId),
    index: BlockingIndex,
    paths: Vec<TrackId>,
    durations: Vec<Duration>,
    pending_flags: Vec<bool>,
    candidate_cache: HashMap<usize, Vec<u32>>,
    buffered_edges: Vec<DuplicateEdge>,
    pending_seen: Vec<TrackId>,
    done: usize,
}

impl Matcher<'_> {
    /// Commit the buffered verified edges and pending Tracks' matched flags
    /// after a clean scan, in batches of [`MATCH_BATCH_SIZE`] pending Tracks.
    ///
    /// Each batch carries every buffered edge incident to its pending Tracks
    /// and that chunk's matched flags, so one `apply_match_batch` call lands
    /// the edges and flags atomically. An edge between two pending Tracks
    /// rides in the batch that marks the earlier of them and becomes visible
    /// once both are matched. A failed batch leaves its Tracks pending.
    fn commit_batches(&mut self, report: &mut MatchReport) {
        if self.pending_seen.is_empty() && self.buffered_edges.is_empty() {
            return;
        }
        let chunks: Vec<Vec<TrackId>> = self
            .pending_seen
            .chunks(MATCH_BATCH_SIZE)
            .map(<[TrackId]>::to_vec)
            .collect();
        let mut by_chunk: Vec<Vec<DuplicateEdge>> = vec![Vec::new(); chunks.len()];
        {
            let mut chunk_of: HashMap<&str, usize> = HashMap::new();
            for (index, chunk) in chunks.iter().enumerate() {
                for path in chunk {
                    chunk_of.insert(path.0.as_str(), index);
                }
            }
            for edge in self.buffered_edges.drain(..) {
                let a = chunk_of.get(edge.track_a.0.as_str()).copied();
                let b = chunk_of.get(edge.track_b.0.as_str()).copied();
                if let Some(index) = match (a, b) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                } {
                    by_chunk[index].push(edge);
                }
            }
        }
        self.pending_seen.clear();
        for (mut paths, mut edges) in chunks.into_iter().zip(by_chunk) {
            flush_match_batch(self.mutations, &mut edges, &mut paths, report);
        }
    }

    /// Drop the buffered work after an interrupted or failed scan: nothing is
    /// committed, so every pending Track stays `matched = 0` for the next run.
    fn discard_buffers(&mut self) {
        self.buffered_edges.clear();
        self.pending_seen.clear();
    }

    /// Process one keyset page of stored fingerprints in path order: propose
    /// against earlier Tracks, verify candidates involving a pending Track,
    /// and index the current Track.
    fn process_page(
        &mut self,
        page: Vec<StoredFingerprint>,
        pending: &HashSet<String>,
        progress: &mut dyn FnMut(usize, usize),
        report: &mut MatchReport,
    ) {
        for stored in page {
            if self.cancel.is_cancelled() {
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
                self.pending_seen.push(stored.path);
                self.done += 1;
                progress(self.done, pending.len());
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
        self.buffered_edges.push(DuplicateEdge {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::errors::LibraryError;
    use crate::app::store::{FingerprintWrite, StoreError, StoreGeneration};
    use crate::app::traits::FingerprintOutcome;
    use crate::test_support::sequence;
    use riff_persistence::test_support::StubFingerprintQueryStore;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    const VERSION: u32 = 1;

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
        let cancel = CancelToken::new();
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
            &CancelToken::new(),
            &mut |_, _| {},
        );
        assert_eq!(report.matched, 1);
        assert_eq!(report.verified_pairs, 0);
        let commits = mutations.commits();
        assert_eq!(commits.len(), 1);
        assert_eq!(
            commits[0].0,
            [] as [riff_persistence::fingerprint::DuplicateEdge; 0]
        );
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
            &CancelToken::new(),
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
            &CancelToken::new(),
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
    fn cancel_discards_buffered_matches_and_leaves_every_pending_track_unmatched() {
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
        let cancel = CancelToken::new();
        let report = match_pending(
            &BytesFingerprinter,
            &store,
            &mut mutations.clone(),
            VERSION,
            &cancel,
            &mut |done, _| {
                if done == 10 {
                    cancel.cancel();
                }
            },
        );
        assert!(report.cancelled);
        assert_eq!(
            report.matched, 0,
            "no pending Track is marked matched before the scan completes"
        );
        assert_eq!(report.edges_committed, 0);
        assert_eq!(report.pending_remaining, 25);
        assert!(
            mutations.commits().is_empty(),
            "the buffered edges and matched flags are discarded"
        );

        // Resume over the unchanged all-pending state: the scan completes,
        // all 25 Tracks are marked matched, and the pair is found.
        let resumed_store = query_store(&refs);
        let report = match_pending(
            &BytesFingerprinter,
            &resumed_store,
            &mut mutations.clone(),
            VERSION,
            &CancelToken::new(),
            &mut |_, _| {},
        );
        assert!(!report.cancelled);
        assert_eq!(report.matched, 25);
        assert_eq!(report.verified_pairs, 1);
        assert_eq!(report.edges_committed, 1);
        assert_eq!(report.pending_remaining, 0);
        let commits = mutations.commits();
        assert_eq!(
            commits
                .iter()
                .map(|(_, paths)| paths.len())
                .collect::<Vec<_>>(),
            vec![10, 10, 5]
        );
        assert_eq!(
            commits[0].0.len(),
            1,
            "the t00-t24 edge rides the first batch that marks one endpoint"
        );
        assert_eq!(commits[0].0[0].track_a.0, "music/t00.flac");
        assert_eq!(commits[0].0[0].track_b.0, "music/t24.flac");
    }

    #[test]
    fn cancel_after_a_pending_lower_path_track_leaves_it_pending_for_the_next_run() {
        let raw = sequence(120, 21);
        // P sorts before the already-matched partner Q, so P's edge can only
        // be verified when Q is processed later in the streaming scan.
        let rows = [
            ("music/a_pending.flac", raw.as_slice(), false),
            ("music/b_matched.flac", raw.as_slice(), true),
        ];
        let store = query_store(&rows);
        let mutations = Mutations::new();
        let cancel = CancelToken::new();
        let report = match_pending(
            &BytesFingerprinter,
            &store,
            &mut mutations.clone(),
            VERSION,
            &cancel,
            &mut |done, _| {
                if done == 1 {
                    cancel.cancel();
                }
            },
        );
        assert!(report.cancelled);
        assert_eq!(report.matched, 0);
        assert_eq!(report.edges_committed, 0);
        assert_eq!(report.pending_remaining, 1);
        assert_eq!(
            mutations.commits(),
            [] as [(
                std::vec::Vec<riff_persistence::fingerprint::DuplicateEdge>,
                std::vec::Vec<riff_persistence::track::TrackId>
            ); 0]
        );
        let metadata = store.all_fingerprint_metadata().expect("metadata");
        let pending = metadata
            .iter()
            .find(|row| row.path.0 == "music/a_pending.flac")
            .expect("pending row");
        assert!(!pending.matched, "P stays pending matching");

        // The next clean run indexes the already-matched partner after P,
        // verifies the pair, and commits the edge with P's matched flag.
        let resumed = Mutations::new();
        let report = match_pending(
            &BytesFingerprinter,
            &store,
            &mut resumed.clone(),
            VERSION,
            &CancelToken::new(),
            &mut |_, _| {},
        );
        assert!(!report.cancelled);
        assert_eq!(report.failed, 0);
        assert_eq!(report.matched, 1);
        assert_eq!(report.verified_pairs, 1);
        assert_eq!(report.edges_committed, 1);
        assert_eq!(report.pending_remaining, 0);
        let commits = resumed.commits();
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].0.len(), 1);
        assert_eq!(commits[0].0[0].track_a.0, "music/a_pending.flac");
        assert_eq!(commits[0].0[0].track_b.0, "music/b_matched.flac");
        assert_eq!(
            commits[0].1,
            vec![TrackId("music/a_pending.flac".to_string())]
        );
    }

    #[test]
    fn a_decompress_failure_discards_buffered_matches_and_keeps_tracks_pending() {
        let raw = sequence(120, 22);
        let rows = [
            metadata("music/a_pending.flac", false),
            metadata("music/b_matched.flac", true),
            metadata("music/c_corrupt.flac", true),
        ];
        let store = StubFingerprintQueryStore::empty()
            .with_metadata(rows.to_vec())
            .with_blob(TrackId("music/a_pending.flac".to_string()), blob(&raw))
            .with_blob(TrackId("music/b_matched.flac".to_string()), blob(&raw))
            .with_blob(TrackId("music/c_corrupt.flac".to_string()), vec![0, 1, 2]);
        let mutations = Mutations::new();
        let report = match_pending(
            &BytesFingerprinter,
            &store,
            &mut mutations.clone(),
            VERSION,
            &CancelToken::new(),
            &mut |_, _| {},
        );
        assert!(!report.cancelled);
        assert_eq!(report.failed, 1, "the corrupt blob fails decompression");
        assert_eq!(report.matched, 0);
        assert_eq!(report.edges_committed, 0);
        assert_eq!(report.pending_remaining, 1);
        assert_eq!(
            mutations.commits(),
            [] as [(
                std::vec::Vec<riff_persistence::fingerprint::DuplicateEdge>,
                std::vec::Vec<riff_persistence::track::TrackId>
            ); 0]
        );
        let metadata = store.all_fingerprint_metadata().expect("metadata");
        assert!(
            !metadata
                .iter()
                .find(|row| row.path.0 == "music/a_pending.flac")
                .expect("pending row")
                .matched,
            "P stays pending after the failed scan"
        );

        // Once the store is healthy again, the clean run verifies P-Q.
        let other = sequence(120, 23);
        let clean = query_store(&[
            ("music/a_pending.flac", raw.as_slice(), false),
            ("music/b_matched.flac", raw.as_slice(), true),
            ("music/c_corrupt.flac", other.as_slice(), true),
        ]);
        let resumed = Mutations::new();
        let report = match_pending(
            &BytesFingerprinter,
            &clean,
            &mut resumed.clone(),
            VERSION,
            &CancelToken::new(),
            &mut |_, _| {},
        );
        assert_eq!(report.failed, 0);
        assert_eq!(report.matched, 1);
        assert_eq!(report.verified_pairs, 1);
        assert_eq!(report.edges_committed, 1);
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
            &CancelToken::new(),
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
            &CancelToken::new(),
            &mut |_, _| {},
        );
        assert_eq!(report.matched, 0);
        assert_eq!(
            mutations.commits(),
            [] as [(
                std::vec::Vec<riff_persistence::fingerprint::DuplicateEdge>,
                std::vec::Vec<riff_persistence::track::TrackId>
            ); 0]
        );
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
            &CancelToken::new(),
            &mut |_, _| {},
            &mut |a, b| seen.push((a.0.clone(), b.0.clone())),
        );
        assert_eq!(report.candidates, 1);
        assert_eq!(seen, vec![("music/a.flac".into(), "music/b.flac".into())]);
    }
}
