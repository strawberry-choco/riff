//! The Fingerprint Pass use case: one library-wide run of acoustic fingerprint
//! extraction, storing typed rows in the Application Store in batches.
//!
//! Selection is explicit and uses the fingerprint adapter's algorithm
//! version:
//!
//! - A Track is selected for fingerprinting when it has no
//!   `track_fingerprints` row, its row's `algorithm_version` is not the
//!   current one, or its stored `source_len` / `source_mtime_nanos` disagree
//!   with the file's current metadata.
//! - A row with `status = 'ready'` and `matched = 0` at the current version
//!   and matching source stamp is selected for matching only and is not
//!   decoded again.
//! - A `too_short` or `unreadable` row at the current version and matching
//!   source stamp is skipped; a changed file or a clear makes it selectable
//!   again.
//!
//! The pass decodes every selected Track regardless of tags, maps the typed
//! outcome to a [`FingerprintWrite`], and commits writes in batches of
//! [`FINGERPRINT_BATCH_SIZE`] through
//! [`FingerprintMutationStore::apply_fingerprint_batch`]. An interrupted pass
//! keeps every batch it already committed; resumption is running it again.
//!
//! Execution model: extraction is parallel and budgeted. Selected Tracks run
//! through [`run_ordered_parallel`] under one background permit per Track
//! from the shared [`WorkBudget`], while the pass itself — the coordinator —
//! owns every Store read and commit. Extraction workers touch only the shared
//! fingerprinter and source-stamp reader; a permit is never held across a
//! Store call. Results settle in work-list order and commit in the existing
//! durable batches, so out-of-order completion stores the same rows and
//! counts as the serial shape. Matching keeps the ADR 0023 streaming index
//! and all-or-nothing edge commit unchanged; it takes one background permit
//! for the whole match run. Cancellation is a [`CancelToken`]: dispatch stops,
//! in-flight extraction settles in order, and every committed batch stays.

use crate::app::duplicate_detection::matching::{MatchReport, match_pending};
use crate::app::errors::LibraryError;
use crate::app::pass_planner::{Eligibility, PassPlanner};
use crate::app::store::{
    FingerprintMetadata, FingerprintMutationStore, FingerprintQueryStore, FingerprintStatus,
    FingerprintWrite, LibraryQueryStore, StoreError,
};
use crate::app::traits::{AudioFingerprinter, FingerprintOutcome, RootAvailability};
use riff_load_balancer::app::cancel_token::CancelToken;
use riff_load_balancer::app::work_budget::{PermitError, WorkBudget};
use riff_load_balancer::app::work_runner::{RunControl, run_ordered_parallel};
use riff_persistence::track::TrackId;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

/// How many fingerprint rows share one durable store commit — the scan's and
/// the `ReplayGain` Pass's batch size, so an interrupted pass keeps every
/// batch it already committed.
pub const FINGERPRINT_BATCH_SIZE: usize = 10;

/// A source file's identity stamp: its size and its modification time in UTC
/// epoch nanoseconds. The Pass stores the stamp beside each fingerprint row so
/// a file replaced behind the same path is selected again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceStamp {
    /// Size of the source file in bytes.
    pub source_len: i64,
    /// Modification time in UTC epoch nanoseconds, or `None` when the
    /// platform reports a time outside the representable range.
    pub source_mtime_nanos: Option<i64>,
}

/// Reads the current source stamp of one Track's file. Injected so tests can
/// simulate a changed file without touching the filesystem; the production
/// implementation is [`file_source_stamp`]. `Sync` so parallel extraction
/// workers can share the one reader.
pub type SourceStampFn = Box<dyn Fn(&Path) -> Result<SourceStamp, LibraryError> + Send + Sync>;

/// Shared handle to the source-stamp reader the parallel extraction workers
/// clone; the pass widens the injected [`SourceStampFn`] into this.
type SharedSourceStampFn = Arc<dyn Fn(&Path) -> Result<SourceStamp, LibraryError> + Send + Sync>;

/// The production source-stamp reader: the file's size and modification time
/// in UTC epoch nanoseconds.
pub fn file_source_stamp(path: &Path) -> Result<SourceStamp, LibraryError> {
    let metadata = std::fs::metadata(path).map_err(|e| {
        LibraryError::Io(format!("cannot read metadata for {}: {e}", path.display()))
    })?;
    let source_len = i64::try_from(metadata.len()).unwrap_or(i64::MAX);
    let source_mtime_nanos = metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .and_then(|elapsed| i64::try_from(elapsed.as_nanos()).ok());
    Ok(SourceStamp {
        source_len,
        source_mtime_nanos,
    })
}

/// What one Track needs from a Fingerprint Pass, given its stored metadata
/// row and the file's current source stamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackFingerprintNeed {
    /// Decode the Track and store a new fingerprint row.
    Fingerprint,
    /// The current `ready` row is awaiting matching (`matched = 0`); never
    /// decode it again in this pass.
    MatchOnly,
    /// The current row needs no work (`ready` and matched, or a current
    /// `too_short` / `unreadable` row).
    Skip,
}

/// Classify one Track's stored fingerprint row against the current source
/// stamp and algorithm version.
///
/// `current_stamp` is `None` when the file's stamp could not be read (a
/// missing file, or a stamp read error); an existing row is then treated as
/// changed and selected for fingerprinting, where the decode reports the
/// failure. A `None` row is always selected for fingerprinting, so the stamp
/// is irrelevant for it.
pub fn fingerprint_need(
    row: Option<&FingerprintMetadata>,
    current_stamp: Option<SourceStamp>,
    algorithm_version: u32,
) -> TrackFingerprintNeed {
    let Some(row) = row else {
        return TrackFingerprintNeed::Fingerprint;
    };
    if row.algorithm_version != algorithm_version {
        return TrackFingerprintNeed::Fingerprint;
    }
    let Some(stamp) = current_stamp else {
        return TrackFingerprintNeed::Fingerprint;
    };
    if row.source_len != stamp.source_len || row.source_mtime_nanos != stamp.source_mtime_nanos {
        return TrackFingerprintNeed::Fingerprint;
    }
    match (row.status, row.matched) {
        (FingerprintStatus::Ready, false) => TrackFingerprintNeed::MatchOnly,
        (FingerprintStatus::Ready, true)
        | (FingerprintStatus::TooShort | FingerprintStatus::Unreadable, _) => {
            TrackFingerprintNeed::Skip
        }
    }
}

/// The result of selecting Tracks for one library-wide Fingerprint Pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FingerprintSelection {
    /// Tracks to decode and fingerprint: no row, an algorithm-version
    /// mismatch, or a changed source stamp.
    pub to_fingerprint: Vec<TrackId>,
    /// Tracks with a current `ready` row awaiting matching (`matched = 0`);
    /// selected for matching only and never decoded again by this pass.
    pub to_match: Vec<TrackId>,
    /// Tracks whose current row needs no work (`ready` and matched, or a
    /// current `too_short` / `unreadable` row).
    pub skipped: usize,
    /// True when cancellation stopped selection before every Track was
    /// classified.
    pub cancelled: bool,
}

/// Which half of a Fingerprint Pass the progress counts describe.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FingerprintPhase {
    /// Decoding Tracks into fingerprints.
    #[default]
    Fingerprinting,
    /// Comparing stored fingerprints into verified duplicate edges.
    Matching,
}

/// How a finished or interrupted Fingerprint Pass reports.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FingerprintPassReport {
    /// Rows committed to the store, of every status.
    pub fingerprinted: usize,
    /// Committed rows whose status is `ready`.
    pub ready: usize,
    /// Committed rows whose status is `too_short`.
    pub too_short: usize,
    /// Committed rows whose status is `unreadable`.
    pub unreadable: usize,
    /// Tracks whose current row needed no work.
    pub skipped: usize,
    /// Tracks whose current `ready` row is still awaiting matching
    /// (`matched = 0`) after this pass, including rows committed ready in
    /// this pass. Zero when matching completed; non-zero when the pass was
    /// cancelled or a commit failed, so the next pass resumes them.
    pub match_pending: usize,
    /// Pending Tracks whose matching batch committed in this pass.
    pub matched: usize,
    /// Verified duplicate edges committed in this pass.
    pub edges_committed: usize,
    /// Tracks whose decode, stamp read, or batch commit failed.
    pub failed: usize,
    /// The first failure's reason, for the outcome report.
    pub first_failure: Option<String>,
    /// True when cancellation stopped the pass before it finished.
    pub cancelled: bool,
}

impl FingerprintPassReport {
    fn fail(&mut self, reason: String) {
        self.failed += 1;
        if self.first_failure.is_none() {
            self.first_failure = Some(reason);
        }
    }
}

/// Coverage counts for the Duplicate Tracks view and the Settings card.
///
/// Computed from the Tracks list and the stored fingerprint metadata without
/// loading any fingerprint BLOB and without statting the files: a row whose
/// `algorithm_version` is not the current one counts as pending
/// fingerprinting, and a source-stamp change is detected by the next Pass
/// rather than by this read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FingerprintCoverage {
    /// Every Track in the Library.
    pub total: usize,
    /// Current-version `ready` rows (matched or still awaiting matching).
    pub fingerprinted: usize,
    /// Current-version `ready` rows that matching has completed
    /// (`matched = 1`).
    pub matched: usize,
    /// Current-version `ready` rows still awaiting matching
    /// (`matched = 0`).
    pub pending_match: usize,
    /// Tracks with no row or a row at a stale `algorithm_version`.
    pub pending_fingerprint: usize,
    /// Current-version `too_short` rows.
    pub too_short: usize,
    /// Current-version `unreadable` rows.
    pub failed: usize,
}

/// Build [`FingerprintCoverage`] from the Library's Track ids and the stored
/// fingerprint metadata rows. Rows for paths outside `track_ids` are ignored
/// (the foreign key makes that impossible in a real store).
pub fn coverage_from_metadata(
    track_ids: &[TrackId],
    rows: &[FingerprintMetadata],
    algorithm_version: u32,
) -> FingerprintCoverage {
    let mut by_path: HashMap<&str, &FingerprintMetadata> = HashMap::with_capacity(rows.len());
    for row in rows {
        by_path.insert(row.path.0.as_str(), row);
    }
    let mut coverage = FingerprintCoverage {
        total: track_ids.len(),
        ..FingerprintCoverage::default()
    };
    for id in track_ids {
        match by_path.get(id.0.as_str()) {
            Some(row) if row.algorithm_version == algorithm_version => {
                match (row.status, row.matched) {
                    (FingerprintStatus::Ready, true) => {
                        coverage.fingerprinted += 1;
                        coverage.matched += 1;
                    }
                    (FingerprintStatus::Ready, false) => {
                        coverage.fingerprinted += 1;
                        coverage.pending_match += 1;
                    }
                    (FingerprintStatus::TooShort, _) => coverage.too_short += 1,
                    (FingerprintStatus::Unreadable, _) => coverage.failed += 1,
                }
            }
            _ => coverage.pending_fingerprint += 1,
        }
    }
    coverage
}

/// The Fingerprint Pass use case, over the ports it consumes. Construction is
/// manual injection; the worker that drives [`Self::run`] lives above this
/// seam.
pub struct FingerprintPass {
    fingerprinter: Arc<dyn AudioFingerprinter + Send + Sync>,
    queries: Box<dyn LibraryQueryStore + Send>,
    fingerprint_queries: Box<dyn FingerprintQueryStore + Send>,
    fingerprint_mutations: Box<dyn FingerprintMutationStore + Send>,
    algorithm_version: u32,
    source_stamp: SharedSourceStampFn,
    /// Whether a Track's Library Path is available right now; Tracks under an
    /// unavailable root are excluded from selection instead of being decoded
    /// or reported as failures.
    root_availability: Arc<dyn RootAvailability>,
}

impl FingerprintPass {
    /// Wire one pass over the ports it consumes. `algorithm_version` is the
    /// fingerprint adapter's `CURRENT_ALGORITHM_VERSION`, injected by the
    /// composition root so this crate never names the fingerprint engine;
    /// `source_stamp` reads each file's current size and modification time.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        fingerprinter: Box<dyn AudioFingerprinter + Send + Sync>,
        queries: Box<dyn LibraryQueryStore + Send>,
        fingerprint_queries: Box<dyn FingerprintQueryStore + Send>,
        fingerprint_mutations: Box<dyn FingerprintMutationStore + Send>,
        algorithm_version: u32,
        source_stamp: SourceStampFn,
        root_availability: Arc<dyn RootAvailability>,
    ) -> Self {
        Self {
            fingerprinter: Arc::from(fingerprinter),
            queries,
            fingerprint_queries,
            fingerprint_mutations,
            algorithm_version,
            source_stamp: Arc::from(source_stamp),
            root_availability,
        }
    }

    /// The algorithm version this pass selects and stamps rows with.
    #[must_use]
    pub fn algorithm_version(&self) -> u32 {
        self.algorithm_version
    }

    /// Select every Track's work for one library-wide pass, checking the
    /// cancel token at each Track boundary. Read errors are returned; the
    /// caller turns them into a report failure.
    pub fn select_library_wide(
        &self,
        cancel: &CancelToken,
    ) -> Result<FingerprintSelection, StoreError> {
        self.select_scoped(cancel, None, false)
    }

    /// Select one pass's work inside `scope`, checking the cancel token at
    /// each Track boundary. With `retry_failed`, only current-version
    /// `unreadable` rows are selected so the listener can retry the Tracks
    /// that could not be decoded; otherwise the normal selection rules apply.
    ///
    /// # Errors
    /// Propagates the store's listing or metadata reads.
    pub fn select_scoped(
        &self,
        cancel: &CancelToken,
        scope: Option<&Path>,
        retry_failed: bool,
    ) -> Result<FingerprintSelection, StoreError> {
        let rows = self.fingerprint_queries.all_fingerprint_metadata()?;
        let mut by_path: HashMap<&str, &FingerprintMetadata> = HashMap::with_capacity(rows.len());
        for row in &rows {
            by_path.insert(row.path.0.as_str(), row);
        }

        let planner = PassPlanner::new(
            self.queries.as_ref(),
            self.root_availability.as_ref(),
            cancel,
        )
        .in_scope(scope.map(Path::to_path_buf));
        let plan = planner.plan(|id| {
            let row = by_path.get(id.0.as_str()).copied();
            if retry_failed {
                let failed = row.is_some_and(|row| {
                    row.algorithm_version == self.algorithm_version
                        && row.status == FingerprintStatus::Unreadable
                });
                return if failed {
                    Eligibility::Target((id.clone(), TrackFingerprintNeed::Fingerprint))
                } else {
                    Eligibility::Skipped
                };
            }
            let need = match row {
                None => TrackFingerprintNeed::Fingerprint,
                Some(row) if row.algorithm_version != self.algorithm_version => {
                    TrackFingerprintNeed::Fingerprint
                }
                Some(row) => {
                    let stamp = (self.source_stamp)(Path::new(&id.0)).ok();
                    fingerprint_need(Some(row), stamp, self.algorithm_version)
                }
            };
            match need {
                TrackFingerprintNeed::Skip => Eligibility::Skipped,
                other => Eligibility::Target((id.clone(), other)),
            }
        })?;
        let mut selection = FingerprintSelection {
            skipped: plan.unavailable + plan.classified_skipped,
            cancelled: plan.cancelled,
            ..FingerprintSelection::default()
        };
        for (id, need) in plan.targets {
            match need {
                TrackFingerprintNeed::Fingerprint => selection.to_fingerprint.push(id),
                TrackFingerprintNeed::MatchOnly => selection.to_match.push(id),
                TrackFingerprintNeed::Skip => {}
            }
        }
        Ok(selection)
    }

    /// Run one library-wide pass to completion (or cancellation), reporting
    /// progress as `(done, total)` decode completions followed by matching
    /// progress over the Tracks still awaiting matching. Everything the pass
    /// already committed stays committed when it comes back cancelled or
    /// partial; a cancelled decode phase leaves its ready rows pending
    /// matching for the next run.
    #[allow(clippy::too_many_lines)]
    pub fn run(
        &mut self,
        cancel: &CancelToken,
        budget: &WorkBudget,
        mut progress: impl FnMut(usize, usize),
    ) -> FingerprintPassReport {
        self.run_scoped(cancel, budget, None, false, move |_, done, total| {
            progress(done, total);
        })
    }

    /// Run one pass inside `scope`, optionally retrying only the unreadable
    /// rows, and report `(phase, done, total)` progress. A `None` scope is
    /// the library-wide pass.
    #[allow(clippy::too_many_lines)]
    pub fn run_scoped(
        &mut self,
        cancel: &CancelToken,
        budget: &WorkBudget,
        scope: Option<&Path>,
        retry_failed: bool,
        mut progress: impl FnMut(FingerprintPhase, usize, usize),
    ) -> FingerprintPassReport {
        let mut report = FingerprintPassReport::default();
        let selection = match self.select_scoped(cancel, scope, retry_failed) {
            Ok(selection) => selection,
            Err(e) => {
                report.fail(format!("failed to select Tracks for fingerprinting: {e}"));
                return report;
            }
        };
        report.skipped = selection.skipped;
        report.match_pending = selection.to_match.len();
        if selection.cancelled {
            report.cancelled = true;
            return report;
        }

        let total = selection.to_fingerprint.len();
        progress(FingerprintPhase::Fingerprinting, 0, total);
        let algorithm_version = self.algorithm_version;
        let decode_cancelled;
        {
            let fingerprinter = Arc::clone(&self.fingerprinter);
            let source_stamp = Arc::clone(&self.source_stamp);
            let mut state = ExtractionState {
                mutations: self.fingerprint_mutations.as_mut(),
                report: &mut report,
                batch: Vec::with_capacity(FINGERPRINT_BATCH_SIZE),
                done: 0,
                total,
                progress: &mut progress,
            };
            let run = run_ordered_parallel(
                &selection.to_fingerprint,
                budget,
                cancel,
                &mut state,
                // Extraction only: read the source stamp and fingerprint the
                // file. No Store, no session lock; the runner holds the
                // background permit around this call and releases it before
                // the result reaches the coordinator.
                move |id| {
                    decode_track(&fingerprinter, source_stamp.as_ref(), algorithm_version, id)
                },
                // Results arrive in work-list order: count the completed
                // decode, advance progress, and commit durable batches.
                |state, _index, decoded| {
                    match decoded {
                        DecodeResult::Write(write) => {
                            state.batch.push(write);
                            state.done += 1;
                            (state.progress)(
                                FingerprintPhase::Fingerprinting,
                                state.done,
                                state.total,
                            );
                            if state.batch.len() >= FINGERPRINT_BATCH_SIZE {
                                flush_batch(state.mutations, &mut state.batch, state.report);
                            }
                        }
                        DecodeResult::Failed(reason) => state.report.fail(reason),
                    }
                    RunControl::Continue
                },
                |_state, _pause| RunControl::Continue,
            );
            // The settled partial batch commits at the end of the run —
            // including on cancellation, where everything already settled
            // stays committed, matching the serial batch loop.
            flush_batch(state.mutations, &mut state.batch, state.report);
            decode_cancelled = run.cancelled;
        }
        if decode_cancelled {
            report.cancelled = true;
        }
        if report.cancelled {
            // Rows committed ready in this pass are still pending matching;
            // leave them for the next run instead of matching a partial
            // selection.
            report.match_pending += report.ready;
            return report;
        }
        if cancel.is_cancelled() {
            report.cancelled = true;
            report.match_pending += report.ready;
            return report;
        }
        // Matching keeps the ADR 0023 streaming index and all-or-nothing
        // commit; it takes ONE background permit for the whole match run,
        // checked before and after the (cancellable) acquisition.
        let match_permit = match budget.acquire_background(cancel) {
            Ok(permit) => permit,
            Err(PermitError::Cancelled) => {
                report.cancelled = true;
                report.match_pending += report.ready;
                return report;
            }
        };
        if cancel.is_cancelled() {
            drop(match_permit);
            report.cancelled = true;
            report.match_pending += report.ready;
            return report;
        }
        // Matching runs on the coordinator thread at the normal scheduling
        // class: background QoS applies only to dedicated scoped background
        // workers, never to a coordinator that also serves interactive work.
        let match_report = match_pending(
            self.fingerprinter.as_ref(),
            self.fingerprint_queries.as_ref(),
            self.fingerprint_mutations.as_mut(),
            self.algorithm_version,
            cancel,
            &mut |match_done, match_total| {
                progress(FingerprintPhase::Matching, match_done, match_total);
            },
        );
        drop(match_permit);
        report.match_pending = match_report.pending_remaining;
        report.matched = match_report.matched;
        report.edges_committed = match_report.edges_committed;
        report.failed += match_report.failed;
        if report.first_failure.is_none() {
            report.first_failure = match_report.first_failure;
        }
        if match_report.cancelled {
            report.cancelled = true;
        }
        report
    }

    /// Match every current-version `ready` Track still awaiting matching,
    /// without decoding anything, while holding one background permit for
    /// the whole match run. The benchmark drives this seam to measure
    /// production matching.
    pub fn match_pending(
        &mut self,
        cancel: &CancelToken,
        budget: &WorkBudget,
        mut progress: impl FnMut(usize, usize),
    ) -> MatchReport {
        let cancelled = || MatchReport {
            cancelled: true,
            ..MatchReport::default()
        };
        if cancel.is_cancelled() {
            return cancelled();
        }
        let match_permit = match budget.acquire_background(cancel) {
            Ok(permit) => permit,
            Err(PermitError::Cancelled) => return cancelled(),
        };
        if cancel.is_cancelled() {
            drop(match_permit);
            return cancelled();
        }
        // Matching runs on the coordinator thread at the normal scheduling
        // class; it takes one background permit but never background QoS.
        let report = match_pending(
            self.fingerprinter.as_ref(),
            self.fingerprint_queries.as_ref(),
            self.fingerprint_mutations.as_mut(),
            self.algorithm_version,
            cancel,
            &mut progress,
        );
        drop(match_permit);
        report
    }

    /// Current coverage counts over the Library: one Track-id read and one
    /// BLOB-free metadata read.
    pub fn coverage(&self) -> Result<FingerprintCoverage, StoreError> {
        let ids = self.queries.all_track_ids()?;
        let rows = self.fingerprint_queries.all_fingerprint_metadata()?;
        Ok(coverage_from_metadata(&ids, &rows, self.algorithm_version))
    }

    /// Delete every stored fingerprint row under `root` (folder-prefix
    /// membership in the store), cascading incident duplicate edges through
    /// the schema foreign keys, and return the number of rows removed.
    ///
    /// The worker's serial clear command calls this after any in-flight pass
    /// has returned, so no fingerprint for the root can commit after the
    /// clear.
    pub fn clear_under(&mut self, root: &Path) -> Result<usize, StoreError> {
        self.fingerprint_mutations.clear_under(root)
    }
}

/// Nanoseconds of one measured duration, saturated at `i64::MAX`.
fn duration_nanos(duration: Duration) -> i64 {
    i64::try_from(duration.as_nanos()).unwrap_or(i64::MAX)
}

/// What one extraction work item produced.
enum DecodeResult {
    /// A row write built from the file's stamp and the typed outcome.
    Write(FingerprintWrite),
    /// A source-stamp or fingerprint adapter failure, already formatted.
    Failed(String),
}

/// One extraction work item: read the file's current stamp and fingerprint
/// it. Runs on a worker thread with no Store and no session lock.
fn decode_track(
    fingerprinter: &Arc<dyn AudioFingerprinter + Send + Sync>,
    source_stamp: &(dyn Fn(&Path) -> Result<SourceStamp, LibraryError> + Send + Sync),
    algorithm_version: u32,
    id: &TrackId,
) -> DecodeResult {
    let path = PathBuf::from(&id.0);
    let stamp = match source_stamp(&path) {
        Ok(stamp) => stamp,
        Err(e) => return DecodeResult::Failed(format!("{}: {e}", path.display())),
    };
    let outcome = match fingerprinter.fingerprint_track(&path) {
        Ok(outcome) => outcome,
        Err(e) => return DecodeResult::Failed(format!("{}: {e}", path.display())),
    };
    DecodeResult::Write(write_for(algorithm_version, id, stamp, outcome))
}

/// Map one typed fingerprint outcome and the file's stamp to the row write
/// the store persists.
fn write_for(
    algorithm_version: u32,
    id: &TrackId,
    stamp: SourceStamp,
    outcome: FingerprintOutcome,
) -> FingerprintWrite {
    match outcome {
        FingerprintOutcome::Ready(fp) => {
            debug_assert_eq!(
                fp.algorithm_version, algorithm_version,
                "the adapter and the pass share one algorithm version"
            );
            FingerprintWrite {
                path: id.clone(),
                algorithm_version,
                duration_nanos: Some(duration_nanos(fp.duration)),
                source_len: stamp.source_len,
                source_mtime_nanos: stamp.source_mtime_nanos,
                status: FingerprintStatus::Ready,
                fingerprint: Some(fp.compressed),
                error: None,
            }
        }
        FingerprintOutcome::TooShort { duration } => FingerprintWrite {
            path: id.clone(),
            algorithm_version,
            duration_nanos: Some(duration_nanos(duration)),
            source_len: stamp.source_len,
            source_mtime_nanos: stamp.source_mtime_nanos,
            status: FingerprintStatus::TooShort,
            fingerprint: None,
            error: None,
        },
        FingerprintOutcome::Unreadable { reason } => FingerprintWrite {
            path: id.clone(),
            algorithm_version,
            duration_nanos: None,
            source_len: stamp.source_len,
            source_mtime_nanos: stamp.source_mtime_nanos,
            status: FingerprintStatus::Unreadable,
            fingerprint: None,
            error: Some(reason),
        },
    }
}

/// Commit the queued rows as one durable store change and count the outcome.
/// A failed commit counts every row in the batch as failed and clears the
/// batch so the pass continues with the next Track.
fn flush_batch(
    mutations: &mut dyn FingerprintMutationStore,
    batch: &mut Vec<FingerprintWrite>,
    report: &mut FingerprintPassReport,
) {
    if batch.is_empty() {
        return;
    }
    let count = batch.len();
    match mutations.apply_fingerprint_batch(batch) {
        Ok(_) => {
            report.fingerprinted += count;
            for write in batch.iter() {
                match write.status {
                    FingerprintStatus::Ready => report.ready += 1,
                    FingerprintStatus::TooShort => report.too_short += 1,
                    FingerprintStatus::Unreadable => report.unreadable += 1,
                }
            }
        }
        Err(e) => {
            report.failed += count;
            if report.first_failure.is_none() {
                report.first_failure = Some(format!("failed to commit fingerprints: {e}"));
            }
        }
    }
    batch.clear();
}

/// Run state shared between the extraction result callback and the final
/// flush: coordinator-owned Store mutations, the pass report, the open
/// durable batch, and the progress callback.
struct ExtractionState<'a> {
    mutations: &'a mut dyn FingerprintMutationStore,
    report: &'a mut FingerprintPassReport,
    batch: Vec<FingerprintWrite>,
    done: usize,
    total: usize,
    progress: &'a mut dyn FnMut(FingerprintPhase, usize, usize),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::store::{DuplicateEdge, StoreGeneration};
    use crate::app::traits::TrackFingerprint;
    use crate::test_support::{AlwaysAvailable, FnRootAvailability, sequence, track};
    use riff_load_balancer::app::work_budget::{LoadProfile, LoadSample};
    use riff_load_balancer::test_support::RecordingThreadQos;
    use riff_persistence::test_support::{StubFingerprintQueryStore, StubLibraryQueryStore};
    use riff_persistence::track::TrackId;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Instant;

    const TEST_VERSION: u32 = 7;
    const LEN: i64 = 100;
    const MTIME: i64 = 200;

    fn default_stamp() -> SourceStamp {
        SourceStamp {
            source_len: LEN,
            source_mtime_nanos: Some(MTIME),
        }
    }

    fn stamp(len: i64, mtime: Option<i64>) -> SourceStamp {
        SourceStamp {
            source_len: len,
            source_mtime_nanos: mtime,
        }
    }

    fn library_of(ids: &[&str]) -> StubLibraryQueryStore {
        let all: Vec<String> = ids.iter().map(|id| (*id).to_string()).collect();
        let lookup = all.clone();
        let tree = all.clone();
        StubLibraryQueryStore::new(move |id| {
            lookup.iter().any(|p| p == &id.0).then(|| track(&id.0))
        })
        .with_all_track_ids(move || all.iter().cloned().map(TrackId).collect())
        .with_folder_tree_ids(move |root| {
            let root = root.to_string_lossy();
            tree.iter()
                .filter(|id| id.starts_with(root.as_ref()))
                .cloned()
                .map(TrackId)
                .collect()
        })
    }

    fn row(
        id: &str,
        status: FingerprintStatus,
        matched: bool,
        version: u32,
        stamp: SourceStamp,
    ) -> FingerprintMetadata {
        FingerprintMetadata {
            path: TrackId(id.to_string()),
            algorithm_version: version,
            duration_nanos: Some(1_000_000_000),
            source_len: stamp.source_len,
            source_mtime_nanos: stamp.source_mtime_nanos,
            status,
            error: None,
            matched,
            computed_at_nanos: 1,
        }
    }

    #[derive(Clone)]
    enum FakeOutcome {
        Ready {
            compressed: Vec<u8>,
            duration: Duration,
        },
        TooShort(Duration),
        Unreadable(String),
        Error(String),
    }

    #[derive(Default)]
    struct FakeState {
        outcomes: HashMap<String, FakeOutcome>,
        default_outcome: Option<FakeOutcome>,
        calls: Vec<String>,
        on_call: Option<Box<dyn Fn(usize) + Send + Sync>>,
    }

    #[derive(Clone)]
    struct FakeFingerprinter {
        state: Arc<Mutex<FakeState>>,
    }

    impl FakeFingerprinter {
        fn new() -> Self {
            Self {
                state: Arc::new(Mutex::new(FakeState {
                    default_outcome: Some(FakeOutcome::Ready {
                        compressed: vec![1, 2, 3],
                        duration: Duration::from_secs(15),
                    }),
                    ..FakeState::default()
                })),
            }
        }

        fn with_outcome(&self, id: &str, outcome: FakeOutcome) -> Self {
            self.state
                .lock()
                .unwrap()
                .outcomes
                .insert(id.to_string(), outcome);
            self.clone()
        }

        fn set_hook(&self, hook: Box<dyn Fn(usize) + Send + Sync>) {
            self.state.lock().unwrap().on_call = Some(hook);
        }

        fn calls(&self) -> Vec<String> {
            self.state.lock().unwrap().calls.clone()
        }
    }

    impl AudioFingerprinter for FakeFingerprinter {
        fn fingerprint_track(&self, path: &Path) -> Result<FingerprintOutcome, LibraryError> {
            let key = path.to_string_lossy().into_owned();
            let mut state = self.state.lock().unwrap();
            state.calls.push(key.clone());
            let index = state.calls.len();
            if let Some(hook) = &state.on_call {
                hook(index);
            }
            let outcome = state
                .outcomes
                .get(&key)
                .or(state.default_outcome.as_ref())
                .cloned()
                .expect("a default outcome is configured");
            drop(state);
            match outcome {
                FakeOutcome::Ready {
                    compressed,
                    duration,
                } => Ok(FingerprintOutcome::Ready(TrackFingerprint {
                    raw: vec![1, 2, 3, 4],
                    compressed,
                    duration,
                    algorithm_version: TEST_VERSION,
                })),
                FakeOutcome::TooShort(duration) => Ok(FingerprintOutcome::TooShort { duration }),
                FakeOutcome::Unreadable(reason) => Ok(FingerprintOutcome::Unreadable { reason }),
                FakeOutcome::Error(reason) => Err(LibraryError::Fingerprint(reason)),
            }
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

    #[derive(Default)]
    struct FakeMutations {
        batches: Vec<Vec<FingerprintWrite>>,
        match_batches: Vec<(Vec<DuplicateEdge>, Vec<TrackId>)>,
        generation: StoreGeneration,
        fail: bool,
    }

    #[derive(Clone)]
    struct SharedMutations(Arc<Mutex<FakeMutations>>);

    impl SharedMutations {
        fn new() -> Self {
            Self(Arc::new(Mutex::new(FakeMutations::default())))
        }

        fn failing() -> Self {
            Self(Arc::new(Mutex::new(FakeMutations {
                fail: true,
                ..FakeMutations::default()
            })))
        }

        fn batch_sizes(&self) -> Vec<usize> {
            self.0
                .lock()
                .unwrap()
                .batches
                .iter()
                .map(Vec::len)
                .collect()
        }

        fn batches(&self) -> Vec<Vec<FingerprintWrite>> {
            self.0.lock().unwrap().batches.clone()
        }

        fn match_batches(&self) -> Vec<(Vec<DuplicateEdge>, Vec<TrackId>)> {
            self.0.lock().unwrap().match_batches.clone()
        }

        fn generation(&self) -> StoreGeneration {
            self.0.lock().unwrap().generation.clone()
        }
    }

    impl FingerprintMutationStore for SharedMutations {
        fn apply_fingerprint_batch(
            &mut self,
            writes: &[FingerprintWrite],
        ) -> Result<usize, StoreError> {
            let mut state = self.0.lock().unwrap();
            if state.fail {
                return Err(StoreError::InvalidOperation("store is dead".to_string()));
            }
            if !writes.is_empty() {
                state.generation.bump();
                state.batches.push(writes.to_vec());
            }
            Ok(writes.len())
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
            if !edges.is_empty() || !matched_paths.is_empty() {
                state.generation.bump();
                state
                    .match_batches
                    .push((edges.to_vec(), matched_paths.to_vec()));
            }
            Ok(edges.len())
        }

        fn clear_under(&mut self, _root: &Path) -> Result<usize, StoreError> {
            Ok(0)
        }
    }

    fn stamps(entries: &[(&str, SourceStamp)]) -> SourceStampFn {
        let map: HashMap<String, SourceStamp> = entries
            .iter()
            .map(|(path, stamp)| ((*path).to_string(), *stamp))
            .collect();
        let map = Arc::new(map);
        Box::new(move |path: &Path| {
            map.get(&path.to_string_lossy().into_owned())
                .copied()
                .ok_or_else(|| LibraryError::Io(format!("missing stamp for {}", path.display())))
        })
    }

    fn uniform_stamps(ids: &[&str]) -> SourceStampFn {
        let entries: Vec<(&str, SourceStamp)> =
            ids.iter().map(|id| (*id, default_stamp())).collect();
        stamps(&entries)
    }

    struct Wired {
        pass: FingerprintPass,
        fingerprinter: FakeFingerprinter,
        mutations: SharedMutations,
    }

    fn wire(
        ids: &[&str],
        rows: Vec<FingerprintMetadata>,
        source_stamp: SourceStampFn,
        fingerprinter: FakeFingerprinter,
    ) -> Wired {
        let mutations = SharedMutations::new();
        let pass = FingerprintPass::new(
            Box::new(fingerprinter.clone()),
            Box::new(library_of(ids)),
            Box::new(StubFingerprintQueryStore::empty().with_metadata(rows)),
            Box::new(mutations.clone()),
            TEST_VERSION,
            source_stamp,
            Arc::new(AlwaysAvailable),
        );
        Wired {
            pass,
            fingerprinter,
            mutations,
        }
    }

    fn no_progress() -> impl FnMut(usize, usize) {
        |_, _| {}
    }

    /// One background permit and one worker: deterministic serial baseline.
    fn serial_budget() -> WorkBudget {
        WorkBudget::with_cores(LoadProfile::Light, 1)
    }

    /// `cores` background permits and worker threads, ignoring pressure.
    fn full_budget(cores: usize) -> WorkBudget {
        WorkBudget::with_cores(LoadProfile::Full, cores)
    }

    /// A Light budget whose pressure is saturated, so background permits are
    /// zero until the sample drops.
    fn zero_permit_budget() -> WorkBudget {
        let budget = WorkBudget::with_cores(LoadProfile::Light, 2);
        budget.set_sample(LoadSample::new(1.0, 1.0, 1.0));
        budget
    }

    #[derive(Default)]
    struct GateState {
        blocked: HashMap<String, bool>,
        calls: Vec<String>,
        completed: Vec<String>,
        active: usize,
        peak: usize,
    }

    /// A fingerprinter with per-path gates and concurrency/order probes.
    #[derive(Clone)]
    struct GateFingerprinter {
        state: Arc<Mutex<GateState>>,
        changed: Arc<Condvar>,
    }

    impl GateFingerprinter {
        fn new(blocked: &[&str]) -> Self {
            Self {
                state: Arc::new(Mutex::new(GateState {
                    blocked: blocked
                        .iter()
                        .map(|path| ((*path).to_string(), true))
                        .collect(),
                    ..GateState::default()
                })),
                changed: Arc::new(Condvar::new()),
            }
        }

        fn open(&self, path: &str) {
            self.state
                .lock()
                .unwrap()
                .blocked
                .insert(path.to_string(), false);
            self.changed.notify_all();
        }

        fn open_all(&self) {
            let mut state = self.state.lock().unwrap();
            for open in state.blocked.values_mut() {
                *open = false;
            }
            self.changed.notify_all();
        }

        fn wait_until(&self, mut ready: impl FnMut(&GateState) -> bool) -> bool {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut state = self.state.lock().unwrap();
            while !ready(&state) {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return false;
                }
                let (guard, timeout) = self
                    .changed
                    .wait_timeout(state, remaining.min(Duration::from_millis(50)))
                    .unwrap();
                state = guard;
                if timeout.timed_out() && Instant::now() >= deadline {
                    return false;
                }
            }
            true
        }

        fn wait_active(&self, expected: usize) -> bool {
            self.wait_until(|state| state.active == expected)
        }

        fn wait_completed(&self, path: &str) -> bool {
            self.wait_until(|state| state.completed.iter().any(|done| done == path))
        }

        fn calls(&self) -> Vec<String> {
            self.state.lock().unwrap().calls.clone()
        }

        fn peak(&self) -> usize {
            self.state.lock().unwrap().peak
        }
    }

    impl AudioFingerprinter for GateFingerprinter {
        fn fingerprint_track(&self, path: &Path) -> Result<FingerprintOutcome, LibraryError> {
            let key = path.to_string_lossy().into_owned();
            let mut state = self.state.lock().unwrap();
            state.calls.push(key.clone());
            state.active += 1;
            state.peak = state.peak.max(state.active);
            self.changed.notify_all();
            while state.blocked.get(&key).copied().unwrap_or(false) {
                let (guard, timeout) = self
                    .changed
                    .wait_timeout(state, Duration::from_secs(5))
                    .unwrap();
                state = guard;
                if timeout.timed_out() {
                    break;
                }
            }
            state.active -= 1;
            state.completed.push(key.clone());
            self.changed.notify_all();
            drop(state);
            Ok(FingerprintOutcome::Ready(TrackFingerprint {
                raw: vec![1, 2, 3],
                compressed: key.into_bytes(),
                duration: Duration::from_secs(15),
                algorithm_version: TEST_VERSION,
            }))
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

    fn gated_pass(
        ids: &[&str],
        fingerprinter: GateFingerprinter,
    ) -> (FingerprintPass, SharedMutations) {
        let mutations = SharedMutations::new();
        let pass = FingerprintPass::new(
            Box::new(fingerprinter),
            Box::new(library_of(ids)),
            Box::new(StubFingerprintQueryStore::empty()),
            Box::new(mutations.clone()),
            TEST_VERSION,
            uniform_stamps(ids),
            Arc::new(AlwaysAvailable),
        );
        (pass, mutations)
    }

    #[test]
    fn selection_skips_unavailable_roots_without_failures_or_classification() {
        let ids = ["music/online.flac", "offline/hidden.flac"];
        let fingerprinter = FakeFingerprinter::new();
        let mutations = SharedMutations::new();
        let availability = Arc::new(FnRootAvailability::new(|path: &Path| {
            !path.to_string_lossy().starts_with("offline/")
        }));
        let mut pass = FingerprintPass::new(
            Box::new(fingerprinter.clone()),
            Box::new(library_of(&ids)),
            Box::new(StubFingerprintQueryStore::empty()),
            Box::new(mutations.clone()),
            TEST_VERSION,
            uniform_stamps(&ids),
            availability,
        );
        let selection = pass
            .select_library_wide(&CancelToken::new())
            .expect("selection reads");
        assert_eq!(
            selection.to_fingerprint,
            vec![TrackId("music/online.flac".to_string())]
        );
        assert_eq!(
            selection.to_match,
            [] as [riff_persistence::track::TrackId; 0]
        );
        assert_eq!(
            selection.skipped, 1,
            "unavailable root is skipped, not classified"
        );

        let report = pass.run(&CancelToken::new(), &serial_budget(), no_progress());
        assert_eq!(report.failed, 0);
        assert_eq!(report.first_failure, None);
        assert_eq!(report.fingerprinted, 1);
        assert_eq!(report.skipped, 1);
        assert_eq!(
            fingerprinter.calls(),
            vec!["music/online.flac".to_string()],
            "only the available Track is decoded"
        );
        let written: Vec<String> = mutations
            .batches()
            .into_iter()
            .flatten()
            .map(|write| write.path.0)
            .collect();
        assert_eq!(written, vec!["music/online.flac".to_string()]);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn selection_classifies_missing_version_stamp_and_status_cases() {
        let ids = [
            "music/a.flac",
            "music/b.flac",
            "music/c.flac",
            "music/d.flac",
            "music/e.flac",
            "music/f.flac",
            "music/g.flac",
            "music/h.flac",
            "music/i.flac",
        ];
        let rows = vec![
            // b: current ready + matched → skip
            row(
                "music/b.flac",
                FingerprintStatus::Ready,
                true,
                TEST_VERSION,
                default_stamp(),
            ),
            // c: current ready + unmatched → match only
            row(
                "music/c.flac",
                FingerprintStatus::Ready,
                false,
                TEST_VERSION,
                default_stamp(),
            ),
            // d: current too_short → skip
            row(
                "music/d.flac",
                FingerprintStatus::TooShort,
                false,
                TEST_VERSION,
                default_stamp(),
            ),
            // e: current unreadable → skip
            row(
                "music/e.flac",
                FingerprintStatus::Unreadable,
                false,
                TEST_VERSION,
                default_stamp(),
            ),
            // f: stale algorithm version → fingerprint
            row(
                "music/f.flac",
                FingerprintStatus::Ready,
                true,
                TEST_VERSION - 1,
                default_stamp(),
            ),
            // g: current version, changed length → fingerprint
            row(
                "music/g.flac",
                FingerprintStatus::Ready,
                true,
                TEST_VERSION,
                stamp(LEN + 1, Some(MTIME)),
            ),
            // h: current version, changed mtime → fingerprint
            row(
                "music/h.flac",
                FingerprintStatus::Ready,
                true,
                TEST_VERSION,
                stamp(LEN, Some(MTIME + 1)),
            ),
            // i: current too_short row whose file changed → fingerprint
            row(
                "music/i.flac",
                FingerprintStatus::TooShort,
                false,
                TEST_VERSION,
                stamp(LEN + 3, Some(MTIME)),
            ),
        ];
        let source_stamp = stamps(&[
            ("music/b.flac", default_stamp()),
            ("music/c.flac", default_stamp()),
            ("music/d.flac", default_stamp()),
            ("music/e.flac", default_stamp()),
            ("music/f.flac", default_stamp()),
            ("music/g.flac", stamp(LEN, Some(MTIME))),
            ("music/h.flac", stamp(LEN, Some(MTIME))),
            ("music/i.flac", stamp(LEN + 2, Some(MTIME))),
        ]);
        let wired = wire(&ids, rows, source_stamp, FakeFingerprinter::new());

        let selection = wired
            .pass
            .select_library_wide(&CancelToken::new())
            .expect("selection reads the store");

        assert_eq!(
            selection.to_fingerprint,
            vec![
                TrackId("music/a.flac".to_string()),
                TrackId("music/f.flac".to_string()),
                TrackId("music/g.flac".to_string()),
                TrackId("music/h.flac".to_string()),
                TrackId("music/i.flac".to_string()),
            ]
        );
        assert_eq!(
            selection.to_match,
            vec![TrackId("music/c.flac".to_string())]
        );
        assert_eq!(selection.skipped, 3);
        assert!(!selection.cancelled);
        assert!(
            wired.fingerprinter.calls().is_empty(),
            "selection never decodes"
        );
    }

    #[test]
    fn a_library_wide_pass_decodes_every_selected_track_and_stores_typed_rows() {
        let ids = [
            "music/ready.flac",
            "music/short.flac",
            "music/bad.flac",
            "music/error.flac",
        ];
        let fingerprinter = FakeFingerprinter::new()
            .with_outcome(
                "music/ready.flac",
                FakeOutcome::Ready {
                    compressed: vec![9, 8, 7],
                    duration: Duration::from_secs(15),
                },
            )
            .with_outcome(
                "music/short.flac",
                FakeOutcome::TooShort(Duration::from_millis(800)),
            )
            .with_outcome(
                "music/bad.flac",
                FakeOutcome::Unreadable("decode failed".to_string()),
            )
            .with_outcome(
                "music/error.flac",
                FakeOutcome::Error("engine failed".to_string()),
            );
        let mut wired = wire(&ids, Vec::new(), uniform_stamps(&ids), fingerprinter);

        let report = wired
            .pass
            .run(&CancelToken::new(), &serial_budget(), no_progress());

        // Every selected path is decoded regardless of tags: the fixture
        // Tracks carry no metadata at all.
        let calls = wired.fingerprinter.calls();
        assert_eq!(
            calls,
            ids.iter().map(|id| (*id).to_string()).collect::<Vec<_>>()
        );
        assert_eq!(report.fingerprinted, 3);
        assert_eq!(report.ready, 1);
        assert_eq!(report.too_short, 1);
        assert_eq!(report.unreadable, 1);
        assert_eq!(report.failed, 1);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.match_pending, 0);
        assert!(!report.cancelled);
        assert!(report.first_failure.is_some());

        let writes = wired
            .mutations
            .batches()
            .into_iter()
            .next()
            .expect("one batch committed");
        assert_eq!(writes.len(), 3);
        let ready = writes
            .iter()
            .find(|write| write.path.0 == "music/ready.flac")
            .expect("ready row");
        assert_eq!(ready.status, FingerprintStatus::Ready);
        assert_eq!(ready.algorithm_version, TEST_VERSION);
        assert_eq!(ready.fingerprint.as_deref(), Some([9u8, 8, 7].as_slice()));
        assert_eq!(ready.duration_nanos, Some(15_000_000_000));
        assert_eq!(ready.source_len, LEN);
        assert_eq!(ready.source_mtime_nanos, Some(MTIME));
        assert_eq!(ready.error, None);

        let short = writes
            .iter()
            .find(|write| write.path.0 == "music/short.flac")
            .expect("short row");
        assert_eq!(short.status, FingerprintStatus::TooShort);
        assert_eq!(short.fingerprint, None);
        assert_eq!(short.duration_nanos, Some(800_000_000));

        let bad = writes
            .iter()
            .find(|write| write.path.0 == "music/bad.flac")
            .expect("unreadable row");
        assert_eq!(bad.status, FingerprintStatus::Unreadable);
        assert_eq!(bad.fingerprint, None);
        assert_eq!(bad.duration_nanos, None);
        assert_eq!(bad.error.as_deref(), Some("decode failed"));
    }

    #[test]
    fn commits_in_batches_of_ten_and_bumps_generation() {
        let ids: Vec<String> = (0..25).map(|i| format!("music/t{i:02}.flac")).collect();
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let mut wired = wire(
            &id_refs,
            Vec::new(),
            uniform_stamps(&id_refs),
            FakeFingerprinter::new(),
        );

        let report = wired
            .pass
            .run(&CancelToken::new(), &serial_budget(), no_progress());

        assert_eq!(report.fingerprinted, 25);
        assert_eq!(report.ready, 25);
        assert_eq!(wired.mutations.batch_sizes(), vec![10, 10, 5]);
        assert_eq!(
            wired.mutations.generation().current(),
            3,
            "one generation bump per committed batch"
        );
    }

    #[test]
    fn cancel_at_a_batch_boundary_keeps_the_committed_batches() {
        let ids: Vec<String> = (0..25).map(|i| format!("music/t{i:02}.flac")).collect();
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let cancel = CancelToken::new();
        let fingerprinter = FakeFingerprinter::new();
        let flag = cancel.clone();
        fingerprinter.set_hook(Box::new(move |call| {
            if call == 10 {
                flag.cancel();
            }
        }));
        let mut wired = wire(
            &id_refs,
            Vec::new(),
            uniform_stamps(&id_refs),
            fingerprinter,
        );

        let report = wired.pass.run(&cancel, &serial_budget(), no_progress());

        assert!(report.cancelled, "the pass reports its interruption");
        assert_eq!(report.fingerprinted, 10, "the first batch stayed committed");
        assert_eq!(wired.mutations.batch_sizes(), vec![10]);
        assert_eq!(wired.fingerprinter.calls().len(), 10);
    }

    #[test]
    fn cancel_mid_batch_flushes_the_partial_batch_and_stops() {
        let ids: Vec<String> = (0..25).map(|i| format!("music/t{i:02}.flac")).collect();
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let cancel = CancelToken::new();
        let fingerprinter = FakeFingerprinter::new();
        let flag = cancel.clone();
        fingerprinter.set_hook(Box::new(move |call| {
            if call == 3 {
                flag.cancel();
            }
        }));
        let mut wired = wire(
            &id_refs,
            Vec::new(),
            uniform_stamps(&id_refs),
            fingerprinter,
        );

        let report = wired.pass.run(&cancel, &serial_budget(), no_progress());

        assert!(report.cancelled);
        assert_eq!(report.fingerprinted, 3);
        assert_eq!(wired.mutations.batch_sizes(), vec![3]);
        assert_eq!(wired.fingerprinter.calls().len(), 3);
    }

    #[test]
    fn ready_unmatched_and_current_rows_are_not_decoded_again() {
        let ids = ["music/pending.flac", "music/done.flac", "music/short.flac"];
        let rows = vec![
            row(
                "music/pending.flac",
                FingerprintStatus::Ready,
                false,
                TEST_VERSION,
                default_stamp(),
            ),
            row(
                "music/done.flac",
                FingerprintStatus::Ready,
                true,
                TEST_VERSION,
                default_stamp(),
            ),
            row(
                "music/short.flac",
                FingerprintStatus::TooShort,
                false,
                TEST_VERSION,
                default_stamp(),
            ),
        ];
        let mut wired = wire(&ids, rows, uniform_stamps(&ids), FakeFingerprinter::new());

        let report = wired
            .pass
            .run(&CancelToken::new(), &serial_budget(), no_progress());

        assert!(wired.fingerprinter.calls().is_empty(), "nothing is decoded");
        assert_eq!(report.fingerprinted, 0);
        assert_eq!(report.skipped, 2);
        assert_eq!(report.match_pending, 1);
        assert_eq!(
            wired.mutations.batches(),
            [] as [std::vec::Vec<riff_persistence::fingerprint::FingerprintWrite>; 0]
        );
    }

    #[test]
    fn progress_counts_completed_decodes_and_failures_do_not_count() {
        let ids = [
            "music/a.flac",
            "music/b.flac",
            "music/c.flac",
            "music/d.flac",
        ];
        let fingerprinter = FakeFingerprinter::new()
            .with_outcome("music/b.flac", FakeOutcome::Error("boom".to_string()))
            .with_outcome(
                "music/d.flac",
                FakeOutcome::TooShort(Duration::from_millis(500)),
            );
        let mut wired = wire(&ids, Vec::new(), uniform_stamps(&ids), fingerprinter);
        let mut seen = Vec::new();

        let report = wired
            .pass
            .run(&CancelToken::new(), &serial_budget(), |done, total| {
                seen.push((done, total));
            });

        assert_eq!(seen.first(), Some(&(0, 4)));
        assert_eq!(seen.last(), Some(&(3, 4)));
        assert_eq!(seen, vec![(0, 4), (1, 4), (2, 4), (3, 4)]);
        assert_eq!(report.fingerprinted, 3);
        assert_eq!(report.failed, 1);
    }

    #[test]
    fn a_commit_failure_counts_the_whole_batch_and_records_the_reason() {
        let ids: Vec<String> = (0..10).map(|i| format!("music/t{i:02}.flac")).collect();
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let fingerprinter = FakeFingerprinter::new();
        let pass = FingerprintPass::new(
            Box::new(fingerprinter),
            Box::new(library_of(&id_refs)),
            Box::new(StubFingerprintQueryStore::empty()),
            Box::new(SharedMutations::failing()),
            TEST_VERSION,
            uniform_stamps(&id_refs),
            Arc::new(AlwaysAvailable),
        );
        let mut pass = pass;

        let report = pass.run(&CancelToken::new(), &serial_budget(), no_progress());

        assert_eq!(report.fingerprinted, 0);
        assert_eq!(report.ready, 0);
        assert_eq!(report.failed, 10);
        assert!(
            report
                .first_failure
                .as_deref()
                .is_some_and(|reason| reason.contains("failed to commit fingerprints"))
        );
    }

    #[test]
    fn a_stamp_read_failure_is_reported_and_leaves_no_row() {
        let ids = ["music/gone.flac"];
        let source_stamp: SourceStampFn =
            Box::new(|_| Err(LibraryError::Io("file vanished".to_string())));
        let mut wired = wire(&ids, Vec::new(), source_stamp, FakeFingerprinter::new());

        let report = wired
            .pass
            .run(&CancelToken::new(), &serial_budget(), no_progress());

        assert_eq!(report.failed, 1);
        assert_eq!(report.fingerprinted, 0);
        assert_eq!(wired.fingerprinter.calls(), [] as [std::string::String; 0]);
        assert_eq!(
            wired.mutations.batches(),
            [] as [std::vec::Vec<riff_persistence::fingerprint::FingerprintWrite>; 0]
        );
        assert!(
            report
                .first_failure
                .as_deref()
                .is_some_and(|reason| reason.contains("file vanished"))
        );
    }

    /// While no background permit is available, extraction waits without
    /// decoding anything; cancelling the token returns a cancelled report
    /// promptly and starts no work.
    #[test]
    fn extraction_waits_for_a_background_permit_and_cancels_promptly() {
        use std::sync::mpsc;
        use std::thread;

        let ids = ["music/a.flac"];
        let fingerprinter = GateFingerprinter::new(&[]);
        let gate = fingerprinter.clone();
        let (mut pass, mutations) = gated_pass(&ids, fingerprinter);
        let budget = zero_permit_budget();
        let cancel = CancelToken::new();
        let (done_tx, done_rx) = mpsc::channel();
        let flag = cancel.clone();
        let handle = thread::spawn(move || {
            let report = pass.run(&flag, &budget, |_, _| {});
            done_tx.send(report).expect("report channel is open");
        });

        assert!(
            done_rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "zero background permits must block extraction"
        );
        assert!(gate.calls().is_empty(), "nothing decodes before a permit");
        cancel.cancel();
        let report = done_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("cancelling the permit wait returns promptly");
        handle.join().expect("worker ends");
        assert!(report.cancelled);
        assert_eq!(report.fingerprinted, 0);
        assert_eq!(gate.calls(), [] as [std::string::String; 0]);
        assert_eq!(
            mutations.batches(),
            [] as [std::vec::Vec<riff_persistence::fingerprint::FingerprintWrite>; 0]
        );
    }

    #[test]
    fn extraction_runs_in_parallel_up_to_the_background_limit() {
        use std::thread;

        let ids = [
            "music/t0.flac",
            "music/t1.flac",
            "music/t2.flac",
            "music/t3.flac",
        ];
        let fingerprinter = GateFingerprinter::new(&ids);
        let gate = fingerprinter.clone();
        let (mut pass, mutations) = gated_pass(&ids, fingerprinter);
        let budget = full_budget(3);
        let cancel = CancelToken::new();
        let handle = thread::spawn(move || pass.run(&cancel, &budget, |_, _| {}));

        assert!(
            gate.wait_active(3),
            "three Tracks decode under three permits"
        );
        assert_eq!(gate.calls().len(), 3, "the fourth waits for a permit");
        gate.open_all();
        let report = handle.join().expect("worker ends");
        assert_eq!(gate.peak(), 3);
        assert_eq!(report.fingerprinted, 4);
        assert_eq!(report.ready, 4);
        assert_eq!(mutations.batch_sizes(), vec![4]);
    }

    #[test]
    fn light_profile_extraction_runs_one_track_at_a_time() {
        use std::thread;

        let ids = ["music/t0.flac", "music/t1.flac", "music/t2.flac"];
        let fingerprinter = GateFingerprinter::new(&ids);
        let gate = fingerprinter.clone();
        let (mut pass, mutations) = gated_pass(&ids, fingerprinter);
        let budget = WorkBudget::with_cores(LoadProfile::Light, 4);
        let cancel = CancelToken::new();
        let handle = thread::spawn(move || pass.run(&cancel, &budget, |_, _| {}));

        assert!(gate.wait_active(1), "the one permit is used");
        gate.open_all();
        let report = handle.join().expect("worker ends");
        assert_eq!(gate.peak(), 1, "Light allows one background permit");
        assert_eq!(report.fingerprinted, 3);
        assert_eq!(mutations.batch_sizes(), vec![3]);
    }

    #[test]
    fn out_of_order_completion_commits_in_work_list_order() {
        use std::thread;

        let ids = ["music/t0.flac", "music/t1.flac"];
        let fingerprinter = GateFingerprinter::new(&["music/t0.flac"]);
        let gate = fingerprinter.clone();
        let (mut pass, mutations) = gated_pass(&ids, fingerprinter);
        let budget = full_budget(2);
        let cancel = CancelToken::new();
        let handle = thread::spawn(move || pass.run(&cancel, &budget, |_, _| {}));

        assert!(
            gate.wait_completed("music/t1.flac"),
            "the later Track finishes first"
        );
        gate.open("music/t0.flac");
        let report = handle.join().expect("worker ends");
        assert!(!report.cancelled);
        assert_eq!(report.fingerprinted, 2);
        let batches = mutations.batches();
        assert_eq!(batches.len(), 1);
        let order: Vec<&str> = batches[0]
            .iter()
            .map(|write| write.path.0.as_str())
            .collect();
        assert_eq!(order, vec!["music/t0.flac", "music/t1.flac"]);
    }

    #[test]
    fn cancellation_stops_parallel_dispatch_and_keeps_settled_results() {
        use std::thread;

        let ids = [
            "music/t0.flac",
            "music/t1.flac",
            "music/t2.flac",
            "music/t3.flac",
            "music/t4.flac",
        ];
        let fingerprinter = GateFingerprinter::new(&ids);
        let gate = fingerprinter.clone();
        let (mut pass, mutations) = gated_pass(&ids, fingerprinter);
        let budget = full_budget(2);
        let cancel = CancelToken::new();
        let flag = cancel.clone();
        let handle = thread::spawn(move || pass.run(&flag, &budget, |_, _| {}));

        assert!(gate.wait_active(2), "two Tracks are in flight");
        cancel.cancel();
        gate.open_all();
        let report = handle.join().expect("worker ends");
        assert!(report.cancelled);
        assert_eq!(
            gate.calls(),
            vec!["music/t0.flac".to_string(), "music/t1.flac".to_string()],
            "no new Track is dispatched after cancellation"
        );
        assert_eq!(report.fingerprinted, 2, "the settled pair stays committed");
        assert_eq!(mutations.batch_sizes(), vec![2]);
    }

    fn ready_row(path: &str, matched: bool) -> FingerprintMetadata {
        row(
            path,
            FingerprintStatus::Ready,
            matched,
            TEST_VERSION,
            default_stamp(),
        )
    }

    fn ready_match_pass(ids: &[&str], mutations: &SharedMutations) -> FingerprintPass {
        let raw = sequence(120, 1);
        let blob = FakeFingerprinter::new()
            .compress_fingerprint(&raw)
            .expect("compress");
        let mut store = StubFingerprintQueryStore::empty()
            .with_metadata(ids.iter().map(|id| ready_row(id, false)).collect());
        for id in ids {
            store = store.with_blob(TrackId((*id).to_string()), blob.clone());
        }
        FingerprintPass::new(
            Box::new(FakeFingerprinter::new()),
            Box::new(library_of(ids)),
            Box::new(store),
            Box::new(mutations.clone()),
            TEST_VERSION,
            uniform_stamps(ids),
            Arc::new(AlwaysAvailable),
        )
    }

    #[test]
    fn match_pending_matches_ready_rows_without_decoding() {
        let raw = sequence(120, 1);
        let blob = FakeFingerprinter::new()
            .compress_fingerprint(&raw)
            .expect("compress");
        let ids = ["music/a.flac", "music/b.flac"];
        let fingerprinter = FakeFingerprinter::new();
        let mutations = SharedMutations::new();
        let mut pass = FingerprintPass::new(
            Box::new(fingerprinter.clone()),
            Box::new(library_of(&ids)),
            Box::new(
                StubFingerprintQueryStore::empty()
                    .with_metadata(vec![
                        ready_row("music/a.flac", false),
                        ready_row("music/b.flac", false),
                    ])
                    .with_blob(TrackId("music/a.flac".to_string()), blob.clone())
                    .with_blob(TrackId("music/b.flac".to_string()), blob),
            ),
            Box::new(mutations.clone()),
            TEST_VERSION,
            uniform_stamps(&ids),
            Arc::new(AlwaysAvailable),
        );

        let report = pass.match_pending(&CancelToken::new(), &serial_budget(), |_, _| {});

        assert!(fingerprinter.calls().is_empty(), "nothing is decoded");
        assert_eq!(report.verified_pairs, 1);
        assert_eq!(report.matched, 2);
        assert_eq!(report.pending_remaining, 0);
        let batches = mutations.match_batches();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].0.len(), 1);
        assert_eq!(batches[0].1.len(), 2);
    }

    #[test]
    fn match_pending_seam_waits_for_a_permit_until_pressure_drops() {
        use std::sync::mpsc;
        use std::thread;

        let ids = ["music/a.flac", "music/b.flac"];
        let mutations = SharedMutations::new();
        let mut pass = ready_match_pass(&ids, &mutations);
        let budget = zero_permit_budget();
        let worker_budget = budget.clone();
        let cancel = CancelToken::new();
        let flag = cancel.clone();
        let (done_tx, done_rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            let report = pass.match_pending(&flag, &worker_budget, |_, _| {});
            done_tx.send(report).expect("report channel is open");
        });

        assert!(
            done_rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "matching waits for its background permit"
        );
        budget.set_sample(LoadSample::ZERO);
        let report = done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("matching runs once a permit is available");
        handle.join().expect("worker ends");
        assert!(!report.cancelled);
        assert_eq!(report.matched, 2);
        assert_eq!(report.verified_pairs, 1);
        assert_eq!(mutations.match_batches().len(), 1);
    }

    #[test]
    fn match_pending_seam_returns_cancelled_promptly_while_waiting_for_a_permit() {
        use std::sync::mpsc;
        use std::thread;

        let ids = ["music/a.flac", "music/b.flac"];
        let mutations = SharedMutations::new();
        let mut pass = ready_match_pass(&ids, &mutations);
        let budget = zero_permit_budget();
        let cancel = CancelToken::new();
        let flag = cancel.clone();
        let (done_tx, done_rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            let report = pass.match_pending(&flag, &budget, |_, _| {});
            done_tx.send(report).expect("report channel is open");
        });

        assert!(
            done_rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "matching waits for its background permit"
        );
        cancel.cancel();
        let report = done_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("cancelling the permit wait returns promptly");
        handle.join().expect("worker ends");
        assert!(report.cancelled);
        assert_eq!(report.matched, 0);
        assert_eq!(
            mutations.match_batches(),
            [] as [(
                std::vec::Vec<riff_persistence::fingerprint::DuplicateEdge>,
                std::vec::Vec<riff_persistence::track::TrackId>
            ); 0]
        );
    }

    #[test]
    fn a_cancelled_decode_phase_leaves_ready_rows_pending_matching() {
        let ids = ["music/a.flac", "music/b.flac"];
        let cancel = CancelToken::new();
        let fingerprinter = FakeFingerprinter::new();
        let flag = cancel.clone();
        fingerprinter.set_hook(Box::new(move |call| {
            if call == 1 {
                flag.cancel();
            }
        }));
        let mut wired = wire(&ids, Vec::new(), uniform_stamps(&ids), fingerprinter);

        let report = wired.pass.run(&cancel, &serial_budget(), no_progress());

        assert!(report.cancelled);
        assert_eq!(report.fingerprinted, 1);
        assert_eq!(report.match_pending, 1, "the ready row awaits the next run");
        assert_eq!(report.matched, 0);
        assert_eq!(
            wired.mutations.match_batches(),
            [] as [(
                std::vec::Vec<riff_persistence::fingerprint::DuplicateEdge>,
                std::vec::Vec<riff_persistence::track::TrackId>
            ); 0]
        );
    }

    #[test]
    fn coverage_counts_fingerprinted_matched_pending_and_failed_tracks() {
        let ids = [
            "music/matched.flac",
            "music/unmatched.flac",
            "music/short.flac",
            "music/unreadable.flac",
            "music/stale.flac",
            "music/missing.flac",
        ];
        let rows = vec![
            row(
                "music/matched.flac",
                FingerprintStatus::Ready,
                true,
                TEST_VERSION,
                default_stamp(),
            ),
            row(
                "music/unmatched.flac",
                FingerprintStatus::Ready,
                false,
                TEST_VERSION,
                default_stamp(),
            ),
            row(
                "music/short.flac",
                FingerprintStatus::TooShort,
                false,
                TEST_VERSION,
                default_stamp(),
            ),
            row(
                "music/unreadable.flac",
                FingerprintStatus::Unreadable,
                false,
                TEST_VERSION,
                default_stamp(),
            ),
            row(
                "music/stale.flac",
                FingerprintStatus::Ready,
                true,
                TEST_VERSION - 1,
                default_stamp(),
            ),
        ];
        let wired = wire(&ids, rows, uniform_stamps(&ids), FakeFingerprinter::new());

        let coverage = wired.pass.coverage().expect("coverage reads the store");
        assert_eq!(
            coverage,
            FingerprintCoverage {
                total: 6,
                fingerprinted: 2,
                matched: 1,
                pending_match: 1,
                pending_fingerprint: 2,
                too_short: 1,
                failed: 1,
            }
        );
    }

    #[test]
    fn scoped_selection_and_retry_failed_target_only_their_tracks() {
        let ids = ["music-a/a.flac", "music-b/b.flac", "music-a/c.flac"];
        let wired = wire(
            &ids,
            Vec::new(),
            uniform_stamps(&ids),
            FakeFingerprinter::new(),
        );
        let selection = wired
            .pass
            .select_scoped(&CancelToken::new(), Some(Path::new("music-a")), false)
            .expect("scoped selection reads");
        assert_eq!(
            selection.to_fingerprint,
            vec![
                TrackId("music-a/a.flac".to_string()),
                TrackId("music-a/c.flac".to_string())
            ]
        );

        let rows = vec![
            row(
                "music-a/a.flac",
                FingerprintStatus::Unreadable,
                false,
                TEST_VERSION,
                default_stamp(),
            ),
            row(
                "music-b/b.flac",
                FingerprintStatus::Unreadable,
                false,
                TEST_VERSION,
                default_stamp(),
            ),
            row(
                "music-a/c.flac",
                FingerprintStatus::Ready,
                true,
                TEST_VERSION,
                default_stamp(),
            ),
        ];
        let retry = wire(&ids, rows, uniform_stamps(&ids), FakeFingerprinter::new());
        let retry_selection = retry
            .pass
            .select_scoped(&CancelToken::new(), Some(Path::new("music-a")), true)
            .expect("retry selection reads");
        assert_eq!(
            retry_selection.to_fingerprint,
            vec![TrackId("music-a/a.flac".to_string())],
            "retry selects only the scope's unreadable current-version tracks"
        );
    }

    #[test]
    fn run_scoped_decodes_only_the_scope_and_reports_the_phase() {
        let ids = ["music-a/a.flac", "music-b/b.flac"];
        let mut wired = wire(
            &ids,
            Vec::new(),
            uniform_stamps(&ids),
            FakeFingerprinter::new(),
        );
        let mut phases = Vec::new();
        let report = wired.pass.run_scoped(
            &CancelToken::new(),
            &serial_budget(),
            Some(Path::new("music-a")),
            false,
            |phase, done, total| phases.push((phase, done, total)),
        );
        assert_eq!(report.fingerprinted, 1);
        assert_eq!(wired.fingerprinter.calls(), vec!["music-a/a.flac"]);
        assert_eq!(
            phases.first().copied(),
            Some((FingerprintPhase::Fingerprinting, 0, 1)),
            "the pass opens in the Fingerprinting phase with the scope's total"
        );
    }

    #[test]
    fn fingerprint_matching_never_requests_background_qos_on_the_coordinator() {
        for profile in [LoadProfile::Light, LoadProfile::Balanced, LoadProfile::High] {
            let ids = ["music/a.flac", "music/b.flac"];
            let mutations = SharedMutations::new();
            let mut pass = ready_match_pass(&ids, &mutations);
            let recording = Arc::new(RecordingThreadQos::new());
            let budget = WorkBudget::with_cores(profile, 2).with_thread_qos(Arc::clone(&recording));

            let report = pass.match_pending(&CancelToken::new(), &budget, |_, _| {});

            assert!(!report.cancelled);
            assert_eq!(report.matched, 2);
            assert!(
                recording.calls().is_empty(),
                "{profile:?}: matching runs on the coordinator thread at normal class: {:?}",
                recording.calls()
            );
        }
    }
}
