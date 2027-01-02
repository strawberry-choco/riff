//! The Fidelity Pass: turn Tracks into stored Fidelity Passports.
//!
//! `FidelityCommand::Track(id)` analyzes that Track and overwrites its row;
//! it never skips based on freshness, but a Track whose Library Path is
//! unavailable is not analyzed: no failed Passport row is written, and the
//! report carries the unavailable reason as a skip. `FidelityCommand::LibraryWide`
//! plans over every Track in path order, skipping fresh Tracks and Tracks
//! under an unavailable Library Path, and analyzes the rest in durable batches
//! of [`FIDELITY_BATCH_SIZE`]. Unavailable Tracks are never analyzed or
//! reported as failures, and the progress total counts only eligible Tracks.
//!
//! A successful decode stores a `Ready` or `Silent` row at
//! [`FIDELITY_ANALYSIS_VERSION`] with the file's source stamp and the clock
//! timestamp. A decode failure or a source-stamp failure stores a `Failed`
//! row with no facts and the reason; a stamp failure uses zero length and
//! mtime so a vanished file is retried next time. A missing Track writes no
//! row and reports [`MISSING_TRACK_REASON`]. A store failure stops a
//! library-wide pass after the batches already committed and leaves no
//! partial row.
//!
//! The worker that drives [`FidelityPass::run`] lives above this seam in
//! `riff-backend`; this crate owns only the command, the report, and the
//! rule set over the ports it consumes.
//!
//! Execution model: the library-wide command analyzes Tracks in parallel
//! through [`run_ordered_parallel`] under one background [`WorkBudget`]
//! permit per Track, while the pass — the coordinator — owns every Store
//! read and commit. Workers hold no Store and no session lock. Results
//! settle in path (work-list) order and commit in the existing durable
//! batches of [`FIDELITY_BATCH_SIZE`], so the stored rows and the report
//! counts match the serial shape exactly. A targeted Track command is
//! **interactive**: it takes one permit from the fixed interactive reserve,
//! and a running library-wide pass can yield to it at a work-unit boundary
//! ([`FidelityPass::run_with_boundary`]) without disturbing its own progress.

use crate::app::fidelity::{FIDELITY_ANALYSIS_VERSION, FindingInput, finding_mask};
use crate::app::pass_planner::{Eligibility, PassPlanner};
use crate::app::traits::{
    FidelityAnalyzer, FidelitySourceStamps, RootAvailability, SourceStamp, TrackAnalysis,
};
use riff_load_balancer::app::cancel_token::CancelToken;
use riff_load_balancer::app::work_budget::{PermitError, WorkBudget};
use riff_load_balancer::app::work_runner::{RunControl, WorkPause, run_ordered_parallel};
use riff_persistence::fidelity::{FidelityStatus, TrackFidelity};
use riff_persistence::store::{FidelityStore, LibraryQueryStore};
use riff_persistence::track::TrackId;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// The reason reported when the requested Track is no longer in the Library.
const MISSING_TRACK_REASON: &str = "Track is no longer in the Library";

/// How many Tracks share one durable store commit.
pub const FIDELITY_BATCH_SIZE: usize = 10;

/// One command the Fidelity Pass handles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FidelityCommand {
    /// Analyze this Track and overwrite its Fidelity Passport row.
    Track(TrackId),
    /// Analyze the whole Library, skipping fresh Tracks unless `force`.
    LibraryWide { force: bool },
}

/// The settled outcome of one Fidelity Pass command.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FidelityReport {
    /// Whether the command was a library-wide pass.
    pub library_wide: bool,
    /// Tracks whose analysis produced a stored `Ready` or `Silent` row.
    pub analyzed: usize,
    /// Fresh Tracks skipped by a library-wide pass.
    pub skipped: usize,
    /// Tracks whose analysis produced a stored `Failed` row.
    pub failed: usize,
    /// Tracks whose stored row carries a non-zero finding mask or a failed
    /// analysis, so a Failed Track counts in both `failed` and `flagged`.
    pub flagged: usize,
    /// Whether the pass stopped at a cancellation check.
    pub cancelled: bool,
    /// The first failure's reason, for the outcome report.
    pub first_failure: Option<String>,
}

impl FidelityReport {
    /// Record the first failure's reason without overwriting an earlier one.
    fn record_failure(&mut self, reason: String) {
        if self.first_failure.is_none() {
            self.first_failure = Some(reason);
        }
    }
}

/// The targeted Fidelity Pass use case over the ports it consumes.
/// Construction is manual injection; the worker that drives
/// [`Self::run`] lives above this seam.
pub struct FidelityPass {
    analyzer: Arc<dyn FidelityAnalyzer + Send + Sync>,
    source_stamps: Arc<dyn FidelitySourceStamps + Send + Sync>,
    queries: Box<dyn LibraryQueryStore + Send>,
    fidelity_store: Box<dyn FidelityStore>,
    /// Whether a Track's Library Path is available right now; Tracks under an
    /// unavailable root are never analyzed or written as failed Passports.
    root_availability: Arc<dyn RootAvailability>,
}

impl FidelityPass {
    /// Wire one targeted pass over the analyzer, the source-stamp reader, the
    /// Library query port, and the Fidelity store. The analyzer and stamp
    /// reader are shared with the parallel workers, so both are `Sync`.
    pub fn new(
        analyzer: Box<dyn FidelityAnalyzer + Send + Sync>,
        source_stamps: Box<dyn FidelitySourceStamps + Send + Sync>,
        queries: Box<dyn LibraryQueryStore + Send>,
        fidelity_store: Box<dyn FidelityStore>,
        root_availability: Arc<dyn RootAvailability>,
    ) -> Self {
        Self {
            analyzer: Arc::from(analyzer),
            source_stamps: Arc::from(source_stamps),
            queries,
            fidelity_store,
            root_availability,
        }
    }

    /// Run one command to completion (or cancellation), reporting progress as
    /// `(done, total)` over the work list. A targeted command reports no
    /// progress; a library-wide pass reports its work-list progress.
    ///
    /// The plain form: the command runs with no interactive yield — the
    /// boundary hook sees nothing to run. The service seam drives the
    /// yielding form through [`Self::run_with_boundary`].
    pub fn run(
        &self,
        command: &FidelityCommand,
        cancel: &CancelToken,
        budget: &WorkBudget,
        progress: &mut dyn FnMut(usize, usize),
    ) -> FidelityReport {
        self.run_with_boundary(command, cancel, budget, progress, &mut |_, _| {})
    }

    /// Run one command with the coordinator yielding at every work-unit
    /// boundary: the runner pauses background dispatch and `on_boundary` may
    /// run one queued interactive Track command on this same pass (shared
    /// analyzer, coordinator-owned Store mutations) under its own cancel
    /// token, then resume the library-wide run. `progress` reports only the
    /// library-wide run; an interleaved command never writes it.
    pub fn run_with_boundary(
        &self,
        command: &FidelityCommand,
        cancel: &CancelToken,
        budget: &WorkBudget,
        progress: &mut dyn FnMut(usize, usize),
        on_boundary: &mut dyn FnMut(&Self, &WorkPause),
    ) -> FidelityReport {
        let mut report = FidelityReport {
            library_wide: matches!(command, FidelityCommand::LibraryWide { .. }),
            ..FidelityReport::default()
        };
        match command {
            FidelityCommand::Track(id) => {
                self.run_track_interactive_into(id, cancel, budget, &mut report);
            }
            FidelityCommand::LibraryWide { force } => {
                self.run_library_wide_background(
                    *force,
                    cancel,
                    budget,
                    progress,
                    &mut report,
                    on_boundary,
                );
            }
        }
        report
    }

    /// Analyze the Library in path order, skipping fresh Tracks unless
    /// `force`, on the shared budget: parallel analysis through
    /// [`run_ordered_parallel`], coordinator-owned commits in path order in
    /// durable batches, and an interactive yield at every work-unit boundary.
    #[allow(clippy::too_many_lines)]
    fn run_library_wide_background(
        &self,
        force: bool,
        cancel: &CancelToken,
        budget: &WorkBudget,
        progress: &mut dyn FnMut(usize, usize),
        report: &mut FidelityReport,
        on_boundary: &mut dyn FnMut(&Self, &WorkPause),
    ) {
        let stored = if force {
            HashMap::new()
        } else {
            match self
                .fidelity_store
                .fidelity_stamps(FIDELITY_ANALYSIS_VERSION)
            {
                Ok(stamps) => stamps,
                Err(error) => {
                    report.record_failure(error.detail().to_owned());
                    return;
                }
            }
        };

        let planner = PassPlanner::new(
            self.queries.as_ref(),
            self.root_availability.as_ref(),
            cancel,
        )
        .in_path_order();
        let plan = match planner.plan(|id| {
            if force {
                return Eligibility::Target(id.clone());
            }
            let Some(stored_stamp) = stored.get(id) else {
                return Eligibility::Target(id.clone());
            };
            if stored_stamp.analysis_version != FIDELITY_ANALYSIS_VERSION {
                return Eligibility::Target(id.clone());
            }
            match self.source_stamps.stamp(Path::new(&id.0)) {
                Ok(stamp)
                    if stamp.len == stored_stamp.source_len
                        && stamp.mtime_nanos == stored_stamp.source_mtime_nanos =>
                {
                    Eligibility::Skipped
                }
                Ok(_) | Err(_) => Eligibility::Target(id.clone()),
            }
        }) {
            Ok(plan) => plan,
            Err(error) => {
                report.record_failure(error.detail().to_owned());
                return;
            }
        };
        // Tracks under an unavailable Library Path are excluded from
        // eligibility: not analyzed, not stamped, not failures, and not
        // counted as fresh skips.
        report.skipped += plan.classified_skipped;
        if plan.cancelled {
            report.cancelled = true;
            return;
        }
        let work = plan.targets;
        let total = work.len();
        progress(0, total);
        let analyzer = Arc::clone(&self.analyzer);
        let stamps = Arc::clone(&self.source_stamps);

        let mut state = FidelityRunState {
            pass: self,
            report,
            batch: Vec::new(),
            done: 0,
            total,
            progress,
            store_failed: false,
        };
        let run = run_ordered_parallel(
            &work,
            budget,
            cancel,
            &mut state,
            // Work closure: the source-stamp read and the analyzer call for
            // one Track, and nothing else — no Store, no session lock. The
            // runner holds the background permit around this call and drops
            // it before the result is delivered.
            |id| {
                let path = Path::new(&id.0);
                let outcome = match stamps.stamp(path) {
                    Ok(stamp) => FidelityWork::Analyzed {
                        stamp,
                        analysis: analyzer.analyze_track(path),
                    },
                    Err(error) => FidelityWork::StampFailed {
                        reason: error.detail().to_owned(),
                    },
                };
                (id.clone(), outcome)
            },
            // Results arrive in path (work-list) order: build the row, record
            // its failure, and commit settled batches in durable order.
            |state, _index, (id, work)| {
                let row = match work {
                    FidelityWork::Analyzed { stamp, analysis } => match analysis {
                        Ok(analysis) => ready_row(&id, stamp, analysis),
                        Err(error) => {
                            let reason = error.detail().to_owned();
                            state.report.record_failure(reason.clone());
                            failed_row(&id, stamp.len, stamp.mtime_nanos, reason)
                        }
                    },
                    FidelityWork::StampFailed { reason } => {
                        state.report.record_failure(reason.clone());
                        failed_row(&id, 0, 0, reason)
                    }
                };
                state.batch.push(row);
                state.done += 1;
                (state.progress)(state.done, state.total);
                if state.batch.len() >= FIDELITY_BATCH_SIZE
                    && !state.pass.flush(&mut state.batch, state.report)
                {
                    state.store_failed = true;
                    return RunControl::Stop;
                }
                RunControl::Continue
            },
            |state, pause| {
                (on_boundary)(state.pass, pause);
                RunControl::Continue
            },
        );
        let FidelityRunState {
            pass,
            report,
            mut batch,
            store_failed,
            ..
        } = state;
        if run.cancelled {
            report.cancelled = true;
        }
        if !store_failed {
            // The settled partial batch commits at the end of the run —
            // including on cancellation, where every completed Track stays
            // stored — matching the serial batch loop.
            pass.flush(&mut batch, report);
        }
    }

    /// Commit one batch and tally the rows it stored. A store failure
    /// records the reason and reports `false`, stopping the pass.
    fn flush(&self, batch: &mut Vec<TrackFidelity>, report: &mut FidelityReport) -> bool {
        if batch.is_empty() {
            return true;
        }
        match self.fidelity_store.upsert_fidelity_batch(batch) {
            Ok(()) => {
                for row in batch.iter() {
                    match row.status {
                        FidelityStatus::Ready | FidelityStatus::Silent => report.analyzed += 1,
                        FidelityStatus::Failed => report.failed += 1,
                    }
                    if row.finding_mask != 0 || row.status == FidelityStatus::Failed {
                        report.flagged += 1;
                    }
                }
                batch.clear();
                true
            }
            Err(error) => {
                report.record_failure(error.detail().to_owned());
                batch.clear();
                false
            }
        }
    }

    /// The interactive targeted Track command: analyze one Track, overwrite
    /// its Passport row, and count the outcome. A permit from the fixed
    /// interactive reserve guards the analyzer call only — it is released
    /// before any Store write, a cancelled waiter never starts the analyzer,
    /// and a cancelled command commits no row.
    ///
    /// A Track under an unavailable Library Path is skipped cleanly instead of
    /// being analyzed (or written as a failed Passport): nothing is stored and
    /// the report carries the unavailable reason on `first_failure` with
    /// `failed == 0`, so the UI can show why without turning a disconnected
    /// volume into an analysis failure.
    pub fn run_track_interactive(
        &self,
        id: &TrackId,
        cancel: &CancelToken,
        budget: &WorkBudget,
    ) -> FidelityReport {
        let mut report = FidelityReport::default();
        self.run_track_interactive_into(id, cancel, budget, &mut report);
        report
    }

    fn run_track_interactive_into(
        &self,
        id: &TrackId,
        cancel: &CancelToken,
        budget: &WorkBudget,
        report: &mut FidelityReport,
    ) {
        if !self.root_availability.is_path_available(Path::new(&id.0)) {
            report.skipped += 1;
            report.record_failure(format!("Library Path unavailable: {}", id.0));
            return;
        }
        let track = match self.queries.get_track(id) {
            Ok(Some(track)) => track,
            Ok(None) => {
                report.record_failure(MISSING_TRACK_REASON.to_string());
                return;
            }
            Err(error) => {
                report.record_failure(error.detail().to_owned());
                return;
            }
        };
        if cancel.is_cancelled() {
            report.cancelled = true;
            return;
        }
        let path = track.file_path.as_path();
        let stamp = match self.source_stamps.stamp(path) {
            Ok(stamp) => stamp,
            Err(error) => {
                let reason = error.detail().to_owned();
                self.write_failed_row(id, 0, 0, reason, report);
                return;
            }
        };
        let permit = match budget.acquire_interactive(cancel) {
            Ok(permit) => permit,
            Err(PermitError::Cancelled) => {
                report.cancelled = true;
                return;
            }
        };
        if cancel.is_cancelled() {
            drop(permit);
            report.cancelled = true;
            return;
        }
        let analysis = self.analyzer.analyze_track(path);
        drop(permit);
        match analysis {
            Ok(analysis) => {
                let row = ready_row(id, stamp, analysis);
                match self
                    .fidelity_store
                    .upsert_fidelity_batch(std::slice::from_ref(&row))
                {
                    Ok(()) => {
                        report.analyzed += 1;
                        if row.finding_mask != 0 {
                            report.flagged += 1;
                        }
                    }
                    Err(error) => report.record_failure(error.detail().to_owned()),
                }
            }
            Err(error) => {
                let reason = error.detail().to_owned();
                self.write_failed_row(id, stamp.len, stamp.mtime_nanos, reason, report);
            }
        }
        if cancel.is_cancelled() {
            report.cancelled = true;
        }
    }

    /// Persist one `Failed` row with no facts and the failure reason, then
    /// count it only when the store accepted the row.
    fn write_failed_row(
        &self,
        id: &TrackId,
        source_len: u64,
        source_mtime_nanos: i64,
        reason: String,
        report: &mut FidelityReport,
    ) {
        let row = failed_row(id, source_len, source_mtime_nanos, reason.clone());
        match self
            .fidelity_store
            .upsert_fidelity_batch(std::slice::from_ref(&row))
        {
            Ok(()) => {
                report.failed += 1;
                report.flagged += 1;
                report.record_failure(reason);
            }
            Err(error) => report.record_failure(error.detail().to_owned()),
        }
    }
}

/// Build one `Ready` or `Silent` row with the analysis facts, stamp, and the
/// finding mask the pure rules derive from the status and facts.
fn ready_row(id: &TrackId, stamp: SourceStamp, analysis: TrackAnalysis) -> TrackFidelity {
    debug_assert!(
        matches!(
            analysis.status,
            FidelityStatus::Ready | FidelityStatus::Silent
        ),
        "the analyzer returns only Ready or Silent"
    );
    let finding_mask = finding_mask(&FindingInput {
        status: analysis.status,
        facts: Some(&analysis.facts),
        error: None,
    });
    TrackFidelity {
        path: id.clone(),
        analysis_version: FIDELITY_ANALYSIS_VERSION,
        source_len: stamp.len,
        source_mtime_nanos: stamp.mtime_nanos,
        status: analysis.status,
        error: None,
        facts: Some(analysis.facts),
        computed_at_nanos: now_nanos(),
        finding_mask,
    }
}

/// Build one `Failed` row with no facts, the failure reason, and the
/// `Unreadable` mask bit. The caller records the reason on its report.
fn failed_row(
    id: &TrackId,
    source_len: u64,
    source_mtime_nanos: i64,
    reason: String,
) -> TrackFidelity {
    let finding_mask = finding_mask(&FindingInput {
        status: FidelityStatus::Failed,
        facts: None,
        error: Some(&reason),
    });
    TrackFidelity {
        path: id.clone(),
        analysis_version: FIDELITY_ANALYSIS_VERSION,
        source_len,
        source_mtime_nanos,
        status: FidelityStatus::Failed,
        error: Some(reason),
        facts: None,
        computed_at_nanos: now_nanos(),
        finding_mask,
    }
}

/// The current UTC time in epoch nanoseconds, saturating at zero when the
/// system clock is before the epoch or the value cannot be represented.
fn now_nanos() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_nanos()).ok())
        .unwrap_or(0)
}

/// What one parallel library-wide work item produced: the analyzer and
/// source-stamp calls only, delivered in path order to the coordinator.
// A winning analysis carries the full facts; the enum is transient per work
// item, so the extra bytes cost less than boxing every result.
#[allow(clippy::large_enum_variant)]
enum FidelityWork {
    /// The stamp read succeeded and the analyzer ran.
    Analyzed {
        stamp: SourceStamp,
        analysis: Result<TrackAnalysis, crate::app::errors::LibraryError>,
    },
    /// The stamp read failed before any analyzer call.
    StampFailed { reason: String },
}

/// Run state shared by the parallel library-wide run's coordinator closures:
/// the pass (for Store commits), the report, and the settled work-list-order
/// batch.
struct FidelityRunState<'a> {
    pass: &'a FidelityPass,
    report: &'a mut FidelityReport,
    batch: Vec<TrackFidelity>,
    done: usize,
    total: usize,
    progress: &'a mut dyn FnMut(usize, usize),
    store_failed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::errors::LibraryError;
    use crate::app::fidelity::Finding;
    use crate::app::traits::{SourceStamp, TrackAnalysis};
    use crate::test_support::{AlwaysAvailable, FnRootAvailability, listing_window, track};
    use crossbeam_channel::{Receiver, Sender, unbounded};
    use riff_load_balancer::app::work_budget::LoadProfile;
    use riff_load_balancer::test_support::RecordingThreadQos;
    use riff_persistence::errors::StoreError;
    use riff_persistence::fidelity::{
        AudioCodec, FidelityFacts, FlaggedTrack, IntegrityOutcome, TrackFidelity,
    };
    use riff_persistence::store::{
        FidelityCoverage, FidelityStamp, ListingWindow, StoreGeneration,
    };
    use riff_persistence::test_support::{
        StubLibraryQueryStore, fidelity_coverage_of, fidelity_stamps_of, minimal_flagged_entry,
    };
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    type AnalyzeResult = Result<TrackAnalysis, LibraryError>;
    type StampFn = Box<dyn Fn(&Path) -> Result<SourceStamp, LibraryError> + Send + Sync>;

    struct FakeAnalyzer {
        calls: Arc<Mutex<Vec<PathBuf>>>,
        run: Box<dyn Fn(&Path) -> AnalyzeResult + Send + Sync>,
    }

    impl FakeAnalyzer {
        fn always(result: AnalyzeResult) -> (Self, Arc<Mutex<Vec<PathBuf>>>) {
            Self::per_path(move |_| result.clone())
        }

        fn per_path(
            run: impl Fn(&Path) -> AnalyzeResult + Send + Sync + 'static,
        ) -> (Self, Arc<Mutex<Vec<PathBuf>>>) {
            let calls = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    calls: Arc::clone(&calls),
                    run: Box::new(run),
                },
                calls,
            )
        }
    }

    impl FidelityAnalyzer for FakeAnalyzer {
        fn analyze_track(&self, path: &Path) -> AnalyzeResult {
            self.calls.lock().unwrap().push(path.to_path_buf());
            (self.run)(path)
        }
    }

    struct FakeStamps {
        calls: Arc<Mutex<Vec<PathBuf>>>,
        stamp: StampFn,
    }

    impl FakeStamps {
        fn ok(len: u64, mtime_nanos: i64) -> (Self, Arc<Mutex<Vec<PathBuf>>>) {
            Self::per_path(move |_| Ok(SourceStamp { len, mtime_nanos }))
        }

        fn per_path(
            stamp: impl Fn(&Path) -> Result<SourceStamp, LibraryError> + Send + Sync + 'static,
        ) -> (Self, Arc<Mutex<Vec<PathBuf>>>) {
            let calls = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    calls: Arc::clone(&calls),
                    stamp: Box::new(stamp),
                },
                calls,
            )
        }

        fn failing(reason: &str) -> Self {
            let reason = reason.to_string();
            Self {
                calls: Arc::new(Mutex::new(Vec::new())),
                stamp: Box::new(move |path| {
                    Err(LibraryError::Fidelity(format!(
                        "{}: {reason}",
                        path.display()
                    )))
                }),
            }
        }
    }

    impl FidelitySourceStamps for FakeStamps {
        fn stamp(&self, path: &Path) -> Result<SourceStamp, LibraryError> {
            self.calls.lock().unwrap().push(path.to_path_buf());
            (self.stamp)(path)
        }
    }

    #[derive(Clone, Default)]
    struct FakeStore {
        rows: Arc<Mutex<HashMap<TrackId, TrackFidelity>>>,
        batches: Arc<Mutex<Vec<Vec<TrackFidelity>>>>,
        fail: Option<String>,
        fail_on_attempt: Option<usize>,
        attempts: Arc<Mutex<usize>>,
    }

    impl FakeStore {
        fn failing(reason: &str) -> Self {
            Self {
                fail: Some(reason.to_string()),
                ..Self::default()
            }
        }

        fn failing_on_attempt(reason: &str, attempt: usize) -> Self {
            Self {
                fail_on_attempt: Some(attempt),
                ..Self::failing(reason)
            }
        }

        fn row(&self, path: &str) -> Option<TrackFidelity> {
            self.rows
                .lock()
                .unwrap()
                .get(&TrackId(path.to_string()))
                .cloned()
        }

        fn batches(&self) -> Vec<Vec<TrackFidelity>> {
            self.batches.lock().unwrap().clone()
        }

        fn seed(&self, row: TrackFidelity) {
            self.rows.lock().unwrap().insert(row.path.clone(), row);
        }
    }

    impl FidelityStore for FakeStore {
        fn upsert_fidelity_batch(&self, rows: &[TrackFidelity]) -> Result<(), StoreError> {
            let attempt = {
                let mut attempts = self.attempts.lock().unwrap();
                let attempt = *attempts;
                *attempts += 1;
                attempt
            };
            if self.fail_on_attempt == Some(attempt) {
                return Err(StoreError::InvalidOperation(
                    self.fail.clone().unwrap_or_default(),
                ));
            }
            if self.fail.is_some() && self.fail_on_attempt.is_none() {
                return Err(StoreError::InvalidOperation(
                    self.fail.clone().unwrap_or_default(),
                ));
            }
            self.batches.lock().unwrap().push(rows.to_vec());
            let mut stored = self.rows.lock().unwrap();
            for row in rows {
                stored.insert(row.path.clone(), row.clone());
            }
            Ok(())
        }

        fn track_fidelity(&self, id: &TrackId) -> Result<Option<TrackFidelity>, StoreError> {
            Ok(self.rows.lock().unwrap().get(id).cloned())
        }

        fn fidelity_coverage(&self, analysis_version: u32) -> Result<FidelityCoverage, StoreError> {
            Ok(fidelity_coverage_of(
                &self.rows.lock().unwrap(),
                analysis_version,
            ))
        }

        fn fidelity_stamps(
            &self,
            analysis_version: u32,
        ) -> Result<HashMap<TrackId, FidelityStamp>, StoreError> {
            Ok(fidelity_stamps_of(
                &self.rows.lock().unwrap(),
                analysis_version,
            ))
        }

        fn flagged_page(
            &self,
            analysis_version: u32,
            window: ListingWindow,
            limit: usize,
        ) -> Result<Vec<FlaggedTrack>, StoreError> {
            let rows = self.rows.lock().unwrap();
            let mut flagged: Vec<FlaggedTrack> = rows
                .values()
                .filter(|row| row.analysis_version == analysis_version)
                .filter(|row| row.finding_mask != 0 || row.status == FidelityStatus::Failed)
                .map(minimal_flagged_entry)
                .collect();
            flagged.sort_by(|a, b| a.track.id.0.cmp(&b.track.id.0));
            Ok(listing_window(&flagged, &window, limit, |row| {
                row.track.id.0.as_str()
            }))
        }

        fn flagged_keys_page(
            &self,
            analysis_version: u32,
            window: ListingWindow,
            limit: usize,
        ) -> Result<Vec<String>, StoreError> {
            let rows = self.rows.lock().unwrap();
            let mut flagged: Vec<String> = rows
                .values()
                .filter(|row| row.analysis_version == analysis_version)
                .filter(|row| row.finding_mask != 0 || row.status == FidelityStatus::Failed)
                .map(|row| row.path.0.clone())
                .collect();
            flagged.sort();
            Ok(listing_window(&flagged, &window, limit, String::as_str))
        }

        fn fidelity_generation(&self) -> StoreGeneration {
            StoreGeneration::new()
        }
    }

    fn library_of(ids: &[&str]) -> StubLibraryQueryStore {
        let ids: Vec<String> = ids.iter().map(|id| (*id).to_string()).collect();
        StubLibraryQueryStore::new(move |id| {
            ids.iter().any(|known| known == &id.0).then(|| track(&id.0))
        })
    }

    fn library_wide_of(ids: &[&str]) -> StubLibraryQueryStore {
        let all: Vec<TrackId> = ids.iter().map(|id| TrackId((*id).to_string())).collect();
        library_of(ids).with_all_track_ids(move || all.clone())
    }

    fn facts() -> FidelityFacts {
        FidelityFacts {
            codec: AudioCodec::Flac,
            sample_rate: 44_100,
            channels: 2,
            bit_depth: Some(16),
            bitrate_bps: None,
            loudness_lufs: Some(-14.0),
            true_peak_dbtp: Some(-1.0),
            sample_peak_dbfs: Some(-1.2),
            loudness_range_lu: Some(6.0),
            plr_lu: Some(13.0),
            clipped_samples: 0,
            clipped_runs: 0,
            bandwidth_hz: Some(20_000.0),
            edge_db_per_octave: Some(120.0),
            dead_zone_share: Some(0.0),
            effective_bit_depth: Some(16),
            expected_frames: Some(441_000),
            decoded_frames: 441_000,
            integrity: IntegrityOutcome::Verified,
        }
    }

    fn analysis(status: FidelityStatus) -> TrackAnalysis {
        TrackAnalysis {
            status,
            facts: facts(),
        }
    }

    fn wired<A: FidelityAnalyzer + Send + Sync + 'static>(
        analyzer: A,
        stamps: FakeStamps,
        library: StubLibraryQueryStore,
        store: FakeStore,
    ) -> FidelityPass {
        wired_with_availability(analyzer, stamps, library, store, Arc::new(AlwaysAvailable))
    }

    fn wired_with_availability<A: FidelityAnalyzer + Send + Sync + 'static>(
        analyzer: A,
        stamps: FakeStamps,
        library: StubLibraryQueryStore,
        store: FakeStore,
        root_availability: Arc<dyn RootAvailability>,
    ) -> FidelityPass {
        FidelityPass::new(
            Box::new(analyzer),
            Box::new(stamps),
            Box::new(library),
            Box::new(store),
            root_availability,
        )
    }

    /// A deterministic single-core budget: one worker and one background
    /// permit, so the parallel pass behaves serially for exact-count tests.
    fn serial_budget() -> WorkBudget {
        WorkBudget::with_cores(LoadProfile::Light, 1)
    }

    fn run_track(pass: &FidelityPass, id: &str) -> FidelityReport {
        pass.run(
            &FidelityCommand::Track(TrackId(id.to_string())),
            &CancelToken::new(),
            &serial_budget(),
            &mut |_, _| {},
        )
    }

    fn run_wide(pass: &FidelityPass, force: bool) -> FidelityReport {
        pass.run(
            &FidelityCommand::LibraryWide { force },
            &CancelToken::new(),
            &serial_budget(),
            &mut |_, _| {},
        )
    }

    #[test]
    fn unavailable_roots_are_skipped_by_library_wide_and_targeted_commands() {
        let (analyzer, calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, stamp_calls) = FakeStamps::ok(1_234, 5_678);
        let store = FakeStore::default();
        let availability = Arc::new(FnRootAvailability::new(|path: &std::path::Path| {
            !path.to_string_lossy().starts_with("offline/")
        }));
        let pass = wired_with_availability(
            analyzer,
            stamps,
            library_wide_of(&["music/online.flac", "offline/hidden.flac"]),
            store.clone(),
            availability,
        );

        let report = run_wide(&pass, false);
        assert_eq!(report.analyzed, 1);
        assert_eq!(report.failed, 0);
        assert_eq!(report.flagged, 0);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.first_failure, None);
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            &[PathBuf::from("music/online.flac")],
            "only the available Track is decoded"
        );
        assert_eq!(
            stamp_calls.lock().unwrap().as_slice(),
            &[PathBuf::from("music/online.flac")],
            "the unavailable Track is never statted"
        );
        assert!(store.row("music/online.flac").is_some());
        assert!(
            store.row("offline/hidden.flac").is_none(),
            "no Passport row is written for an unavailable root"
        );

        let targeted_store = FakeStore::default();
        let (targeted_analyzer, targeted_calls) =
            FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let availability = Arc::new(FnRootAvailability::new(|_path: &std::path::Path| false));
        let targeted = wired_with_availability(
            targeted_analyzer,
            FakeStamps::ok(1, 2).0,
            library_of(&["offline/hidden.flac"]),
            targeted_store.clone(),
            availability,
        );
        let targeted_report = run_track(&targeted, "offline/hidden.flac");
        assert_eq!(targeted_report.analyzed, 0);
        assert_eq!(targeted_report.failed, 0);
        assert_eq!(targeted_report.flagged, 0);
        assert_eq!(targeted_report.skipped, 1);
        assert_eq!(
            targeted_report.first_failure.as_deref(),
            Some("Library Path unavailable: offline/hidden.flac"),
            "the targeted report carries a clean skip reason, not an analysis failure"
        );
        assert!(targeted_calls.lock().unwrap().is_empty());
        assert_eq!(
            targeted_store.batches(),
            [] as [std::vec::Vec<riff_persistence::fidelity::TrackFidelity>; 0]
        );
    }

    #[test]
    fn a_ready_analysis_stores_a_current_version_row_with_stamp_and_counts_analyzed() {
        let (analyzer, calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, stamp_calls) = FakeStamps::ok(1_234, 5_678);
        let store = FakeStore::default();
        let pass = wired(
            analyzer,
            stamps,
            library_of(&["music/a.flac"]),
            store.clone(),
        );
        let before = now_nanos();
        let report = run_track(&pass, "music/a.flac");
        let after = now_nanos();

        assert_eq!(report.analyzed, 1);
        assert_eq!(report.failed, 0);
        assert_eq!(report.first_failure, None);
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            &[PathBuf::from("music/a.flac")]
        );
        assert_eq!(
            stamp_calls.lock().unwrap().as_slice(),
            &[PathBuf::from("music/a.flac")]
        );

        let batches = store.batches();
        assert_eq!(batches.len(), 1, "one one-row batch committed");
        assert_eq!(batches[0].len(), 1);
        let row = store.row("music/a.flac").expect("row persisted");
        assert_eq!(row.path, TrackId("music/a.flac".to_string()));
        assert_eq!(row.analysis_version, FIDELITY_ANALYSIS_VERSION);
        assert_eq!(row.source_len, 1_234);
        assert_eq!(row.source_mtime_nanos, 5_678);
        assert_eq!(row.status, FidelityStatus::Ready);
        assert_eq!(row.error, None);
        assert_eq!(row.facts, Some(facts()));
        assert!(
            row.computed_at_nanos >= before && row.computed_at_nanos <= after,
            "computed timestamp comes from the system clock"
        );
    }

    #[test]
    fn a_silent_analysis_counts_as_analyzed_and_stores_its_facts() {
        let (analyzer, _calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Silent)));
        let (stamps, _stamp_calls) = FakeStamps::ok(2_048, 9_999);
        let store = FakeStore::default();
        let pass = wired(
            analyzer,
            stamps,
            library_of(&["music/silent.flac"]),
            store.clone(),
        );

        let report = run_track(&pass, "music/silent.flac");

        assert_eq!(report.analyzed, 1);
        assert_eq!(report.failed, 0);
        assert_eq!(report.first_failure, None);
        let row = store.row("music/silent.flac").expect("row persisted");
        assert_eq!(row.status, FidelityStatus::Silent);
        assert_eq!(row.facts, Some(facts()));
        assert_eq!(row.source_len, 2_048);
        assert_eq!(row.source_mtime_nanos, 9_999);
        assert_eq!(row.analysis_version, FIDELITY_ANALYSIS_VERSION);
    }

    #[test]
    fn a_current_version_row_is_still_analyzed_and_overwritten() {
        let existing = TrackFidelity {
            path: TrackId("music/a.flac".to_string()),
            analysis_version: FIDELITY_ANALYSIS_VERSION,
            source_len: 1_234,
            source_mtime_nanos: 5_678,
            status: FidelityStatus::Ready,
            error: None,
            facts: Some(facts()),
            computed_at_nanos: 42,
            finding_mask: 0,
        };
        let store = FakeStore::default();
        store.seed(existing);
        let (analyzer, calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(1_234, 5_678);
        let pass = wired(
            analyzer,
            stamps,
            library_of(&["music/a.flac"]),
            store.clone(),
        );

        let report = run_track(&pass, "music/a.flac");

        assert_eq!(calls.lock().unwrap().len(), 1, "never skipped as fresh");
        assert_eq!(report.analyzed, 1);
        let row = store.row("music/a.flac").expect("row overwritten");
        assert!(row.computed_at_nanos > 42, "the row was overwritten");
        assert_eq!(store.batches().len(), 1);
    }

    #[test]
    fn an_analyzer_error_becomes_a_failed_row_with_the_stamp_error_and_no_facts() {
        let (analyzer, _calls) = FakeAnalyzer::always(Err(LibraryError::Fidelity(
            "music/a.flac: decode failed".to_string(),
        )));
        let (stamps, _stamp_calls) = FakeStamps::ok(4_321, 8_765);
        let store = FakeStore::default();
        let pass = wired(
            analyzer,
            stamps,
            library_of(&["music/a.flac"]),
            store.clone(),
        );

        let report = run_track(&pass, "music/a.flac");

        assert_eq!(report.analyzed, 0);
        assert_eq!(report.failed, 1);
        assert!(
            report
                .first_failure
                .as_deref()
                .is_some_and(|reason| reason.contains("decode failed"))
        );
        let batches = store.batches();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].len(), 1);
        let row = store.row("music/a.flac").expect("failed row persisted");
        assert_eq!(row.status, FidelityStatus::Failed);
        assert_eq!(row.facts, None);
        assert_eq!(row.error.as_deref(), Some("music/a.flac: decode failed"));
        assert_eq!(row.source_len, 4_321);
        assert_eq!(row.source_mtime_nanos, 8_765);
        assert_eq!(row.analysis_version, FIDELITY_ANALYSIS_VERSION);
        assert!(row.computed_at_nanos > 0);
    }

    #[test]
    fn a_source_stamp_failure_becomes_a_failed_row_with_zero_stamps() {
        let (analyzer, analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let store = FakeStore::default();
        let pass = wired(
            analyzer,
            FakeStamps::failing("cannot read metadata: gone"),
            library_of(&["music/vanished.flac"]),
            store.clone(),
        );

        let report = run_track(&pass, "music/vanished.flac");

        assert!(analyze_calls.lock().unwrap().is_empty(), "never decoded");
        assert_eq!(report.analyzed, 0);
        assert_eq!(report.failed, 1);
        assert!(
            report
                .first_failure
                .as_deref()
                .is_some_and(|reason| reason.contains("cannot read metadata: gone"))
        );
        let row = store
            .row("music/vanished.flac")
            .expect("failed row persisted");
        assert_eq!(row.status, FidelityStatus::Failed);
        assert_eq!(row.facts, None);
        assert!(
            row.error
                .as_deref()
                .is_some_and(|reason| reason.contains("cannot read metadata: gone")),
            "error names the metadata reason"
        );
        assert_eq!(row.source_len, 0);
        assert_eq!(row.source_mtime_nanos, 0);
        assert_eq!(row.analysis_version, FIDELITY_ANALYSIS_VERSION);
        assert!(row.computed_at_nanos > 0);
    }

    #[test]
    fn a_missing_track_writes_no_row_and_reports_the_missing_reason() {
        let (analyzer, analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let store = FakeStore::default();
        let pass = wired(
            analyzer,
            FakeStamps::failing("stamp must not be read"),
            StubLibraryQueryStore::empty(),
            store.clone(),
        );

        let report = run_track(&pass, "music/gone.flac");

        assert_eq!(report.analyzed, 0);
        assert_eq!(report.failed, 0);
        assert_eq!(
            report.first_failure.as_deref(),
            Some("Track is no longer in the Library")
        );
        assert!(store.batches().is_empty(), "no row was written");
        assert!(store.row("music/gone.flac").is_none());
        assert!(analyze_calls.lock().unwrap().is_empty());
    }

    #[test]
    fn a_store_error_reports_the_failure_and_leaves_no_partial_row() {
        let (analyzer, _calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(1_234, 5_678);
        let store = FakeStore::failing("disk full");
        let pass = wired(
            analyzer,
            stamps,
            library_of(&["music/a.flac"]),
            store.clone(),
        );

        let report = run_track(&pass, "music/a.flac");

        assert_eq!(report.analyzed, 0);
        assert_eq!(report.failed, 0);
        assert!(
            report
                .first_failure
                .as_deref()
                .is_some_and(|reason| reason.contains("disk full"))
        );
        assert!(store.row("music/a.flac").is_none(), "no partial row");
        assert!(store.batches().is_empty(), "no batch committed");
    }

    #[test]
    fn a_failed_row_that_the_store_rejects_reports_no_partial_row() {
        let (analyzer, _calls) =
            FakeAnalyzer::always(Err(LibraryError::Fidelity("decode failed".to_string())));
        let (stamps, _stamp_calls) = FakeStamps::ok(1_234, 5_678);
        let store = FakeStore::failing("write rejected");
        let pass = wired(
            analyzer,
            stamps,
            library_of(&["music/a.flac"]),
            store.clone(),
        );

        let report = run_track(&pass, "music/a.flac");

        assert_eq!(report.analyzed, 0);
        assert_eq!(report.failed, 0, "a rejected failed row is not counted");
        assert!(
            report
                .first_failure
                .as_deref()
                .is_some_and(|reason| reason.contains("write rejected"))
        );
        assert!(store.row("music/a.flac").is_none());
    }

    fn seeded_row(path: &str, analysis_version: u32, len: u64, mtime: i64) -> TrackFidelity {
        TrackFidelity {
            path: TrackId(path.to_string()),
            analysis_version,
            source_len: len,
            source_mtime_nanos: mtime,
            status: FidelityStatus::Ready,
            error: None,
            facts: Some(facts()),
            computed_at_nanos: 1,
            finding_mask: 0,
        }
    }

    #[test]
    fn a_fresh_library_wide_pass_skips_every_track_and_reports_no_work() {
        let ids = ["music/b.flac", "music/a.flac"];
        let store = FakeStore::default();
        for id in ids {
            store.seed(seeded_row(id, FIDELITY_ANALYSIS_VERSION, 100, 200));
        }
        let (analyzer, analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(100, 200);
        let pass = wired(analyzer, stamps, library_wide_of(&ids), store.clone());
        let progress: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

        let report = pass.run(
            &FidelityCommand::LibraryWide { force: false },
            &CancelToken::new(),
            &serial_budget(),
            &mut |done, total| progress.lock().unwrap().push((done, total)),
        );

        assert_eq!(report.analyzed, 0);
        assert_eq!(report.skipped, 2);
        assert_eq!(report.failed, 0);
        assert!(!report.cancelled);
        assert_eq!(report.first_failure, None);
        assert!(analyze_calls.lock().unwrap().is_empty());
        assert_eq!(
            store.batches(),
            [] as [std::vec::Vec<riff_persistence::fidelity::TrackFidelity>; 0]
        );
        assert_eq!(
            *progress.lock().unwrap(),
            [(0, 0)],
            "fresh Tracks are excluded from progress and total is zero"
        );
    }

    #[test]
    fn changed_stamps_stale_versions_and_missing_rows_are_work_in_path_order() {
        let ids = [
            "music/e.flac",
            "music/b.flac",
            "music/a.flac",
            "music/d.flac",
            "music/c.flac",
        ];
        let store = FakeStore::default();
        // a: fresh.
        store.seed(seeded_row(
            "music/a.flac",
            FIDELITY_ANALYSIS_VERSION,
            100,
            200,
        ));
        // b: changed length.
        store.seed(seeded_row(
            "music/b.flac",
            FIDELITY_ANALYSIS_VERSION,
            100,
            200,
        ));
        // c: stale analysis version.
        store.seed(seeded_row("music/c.flac", 0, 100, 200));
        // d: no row.
        // e: changed mtime.
        store.seed(seeded_row(
            "music/e.flac",
            FIDELITY_ANALYSIS_VERSION,
            100,
            200,
        ));

        let (analyzer, analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::per_path(|path| {
            let stamp = match path.to_string_lossy().as_ref() {
                "music/a.flac" | "music/c.flac" => SourceStamp {
                    len: 100,
                    mtime_nanos: 200,
                },
                "music/b.flac" => SourceStamp {
                    len: 101,
                    mtime_nanos: 200,
                },
                "music/e.flac" => SourceStamp {
                    len: 100,
                    mtime_nanos: 201,
                },
                _ => SourceStamp {
                    len: 50,
                    mtime_nanos: 60,
                },
            };
            Ok(stamp)
        });
        let pass = wired(analyzer, stamps, library_wide_of(&ids), store.clone());
        let progress: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

        let report = pass.run(
            &FidelityCommand::LibraryWide { force: false },
            &CancelToken::new(),
            &serial_budget(),
            &mut |done, total| progress.lock().unwrap().push((done, total)),
        );

        assert_eq!(report.analyzed, 4);
        assert_eq!(report.skipped, 1);
        assert_eq!(report.failed, 0);
        assert!(!report.cancelled);
        assert_eq!(report.first_failure, None);
        let calls: Vec<String> = analyze_calls
            .lock()
            .unwrap()
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            calls,
            [
                "music/b.flac",
                "music/c.flac",
                "music/d.flac",
                "music/e.flac"
            ],
            "work runs in path order and fresh Track a is skipped"
        );
        let batches = store.batches();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].len(), 4);
        assert_eq!(
            store.row("music/b.flac").unwrap().source_len,
            101,
            "changed-length row stores its current stamp"
        );
        assert_eq!(
            store.row("music/e.flac").unwrap().source_mtime_nanos,
            201,
            "changed-mtime row stores its current stamp"
        );
        assert_eq!(
            *progress.lock().unwrap(),
            [(0, 4), (1, 4), (2, 4), (3, 4), (4, 4)]
        );
    }

    #[test]
    fn force_makes_every_track_work_even_when_fresh() {
        let ids = ["music/b.flac", "music/a.flac"];
        let store = FakeStore::default();
        store.seed(seeded_row(
            "music/a.flac",
            FIDELITY_ANALYSIS_VERSION,
            100,
            200,
        ));
        store.seed(seeded_row(
            "music/b.flac",
            FIDELITY_ANALYSIS_VERSION,
            100,
            200,
        ));
        let (analyzer, analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(100, 200);
        let pass = wired(analyzer, stamps, library_wide_of(&ids), store.clone());

        let report = run_wide(&pass, true);

        assert_eq!(report.analyzed, 2);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.failed, 0);
        let calls: Vec<String> = analyze_calls
            .lock()
            .unwrap()
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        assert_eq!(calls, ["music/a.flac", "music/b.flac"]);
        assert_eq!(store.batches().len(), 1);
        assert_eq!(store.batches()[0].len(), 2);
    }

    #[test]
    fn unreadable_metadata_is_work_and_writes_zero_stamp_failed_rows() {
        let ids = ["music/current.flac", "music/missing.flac"];
        let store = FakeStore::default();
        store.seed(seeded_row(
            "music/current.flac",
            FIDELITY_ANALYSIS_VERSION,
            100,
            200,
        ));
        let (analyzer, analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let stamps = FakeStamps::failing("cannot read metadata");
        let pass = wired(analyzer, stamps, library_wide_of(&ids), store.clone());

        let report = run_wide(&pass, false);

        assert!(analyze_calls.lock().unwrap().is_empty(), "never decoded");
        assert_eq!(report.analyzed, 0);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.failed, 2);
        assert!(
            report
                .first_failure
                .as_deref()
                .is_some_and(|reason| reason.contains("cannot read metadata"))
        );
        for id in ids {
            let row = store.row(id).expect("failed row persisted");
            assert_eq!(row.status, FidelityStatus::Failed);
            assert_eq!(row.facts, None);
            assert_eq!(row.source_len, 0);
            assert_eq!(row.source_mtime_nanos, 0);
            assert!(
                row.error
                    .as_deref()
                    .is_some_and(|reason| reason.contains("cannot read metadata"))
            );
        }
        assert_eq!(store.batches().len(), 1);
        assert_eq!(store.batches()[0].len(), 2);
    }

    #[test]
    fn an_analyzer_error_becomes_a_failed_row_and_the_pass_continues() {
        let ids = ["music/a.flac", "music/b.flac", "music/c.flac"];
        let store = FakeStore::default();
        let (analyzer, analyze_calls) =
            FakeAnalyzer::per_path(|path| match path.to_string_lossy().as_ref() {
                "music/a.flac" => Ok(analysis(FidelityStatus::Ready)),
                "music/b.flac" => Err(LibraryError::Fidelity("decode failed".to_string())),
                _ => Ok(analysis(FidelityStatus::Silent)),
            });
        let (stamps, _stamp_calls) = FakeStamps::ok(10, 20);
        let pass = wired(analyzer, stamps, library_wide_of(&ids), store.clone());

        let report = run_wide(&pass, false);

        assert_eq!(report.analyzed, 2);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.failed, 1);
        assert!(!report.cancelled);
        assert!(
            report
                .first_failure
                .as_deref()
                .is_some_and(|reason| reason.contains("decode failed"))
        );
        assert_eq!(analyze_calls.lock().unwrap().len(), 3);
        let batches = store.batches();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].len(), 3);
        let ready = store.row("music/a.flac").unwrap();
        assert_eq!(ready.status, FidelityStatus::Ready);
        assert!(ready.facts.is_some());
        let failed = store.row("music/b.flac").unwrap();
        assert_eq!(failed.status, FidelityStatus::Failed);
        assert_eq!(failed.facts, None);
        assert_eq!(failed.error.as_deref(), Some("decode failed"));
        assert_eq!(failed.source_len, 10);
        assert_eq!(failed.source_mtime_nanos, 20);
        let silent = store.row("music/c.flac").unwrap();
        assert_eq!(silent.status, FidelityStatus::Silent);
        assert!(silent.facts.is_some());
    }

    #[test]
    fn a_failed_row_is_skipped_when_current_and_force_retries_it() {
        let ids = ["music/a.flac"];
        let store = FakeStore::default();
        store.seed(TrackFidelity {
            path: TrackId("music/a.flac".to_string()),
            analysis_version: FIDELITY_ANALYSIS_VERSION,
            source_len: 10,
            source_mtime_nanos: 20,
            status: FidelityStatus::Failed,
            error: Some("old decode error".to_string()),
            facts: None,
            computed_at_nanos: 1,
            finding_mask: Finding::Unreadable {
                reason: String::new(),
            }
            .mask_bit(),
        });
        let (analyzer, analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(10, 20);
        let pass = wired(analyzer, stamps, library_wide_of(&ids), store.clone());

        let skipped = run_wide(&pass, false);
        assert_eq!(skipped.skipped, 1);
        assert_eq!(skipped.analyzed, 0);
        assert_eq!(skipped.failed, 0);
        assert!(analyze_calls.lock().unwrap().is_empty());
        assert_eq!(
            store.row("music/a.flac").unwrap().status,
            FidelityStatus::Failed
        );

        let retried = run_wide(&pass, true);
        assert_eq!(retried.skipped, 0);
        assert_eq!(retried.analyzed, 1);
        assert_eq!(analyze_calls.lock().unwrap().len(), 1);
        assert_eq!(
            store.row("music/a.flac").unwrap().status,
            FidelityStatus::Ready
        );
    }

    #[test]
    fn a_store_error_stops_the_pass_keeping_earlier_batches() {
        let ids: Vec<String> = (0..12).map(|i| format!("music/t{i:02}.flac")).collect();
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let store = FakeStore::failing_on_attempt("disk full", 1);
        let (analyzer, analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(10, 20);
        let pass = wired(analyzer, stamps, library_wide_of(&id_refs), store.clone());

        let report = run_wide(&pass, false);

        assert_eq!(report.analyzed, 10, "only the first committed batch counts");
        assert_eq!(report.skipped, 0);
        assert_eq!(report.failed, 0);
        assert!(!report.cancelled);
        assert!(
            report
                .first_failure
                .as_deref()
                .is_some_and(|reason| reason.contains("disk full"))
        );
        assert_eq!(
            store.batches().len(),
            1,
            "nothing flushed after the failure"
        );
        assert_eq!(store.batches()[0].len(), 10);
        assert!(store.row("music/t09.flac").is_some());
        assert!(store.row("music/t10.flac").is_none());
        // Every committed Track was analyzed; the parallel dispatcher may
        // also have claimed the trailing two before the stop landed, so the
        // call count is bounded rather than pinned.
        assert!(
            analyze_calls.lock().unwrap().len() >= 10,
            "the committed ten were analyzed"
        );
    }

    #[test]
    fn cancellation_mid_batch_flushes_the_current_batch_and_stops() {
        let ids: Vec<String> = (0..25).map(|i| format!("music/t{i:02}.flac")).collect();
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let cancel = CancelToken::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let flag = cancel.clone();
        let counter = Arc::clone(&calls);
        let (analyzer, analyze_calls) = FakeAnalyzer::per_path(move |_| {
            if counter.fetch_add(1, Ordering::Relaxed) + 1 == 3 {
                flag.cancel();
            }
            Ok(analysis(FidelityStatus::Ready))
        });
        let (stamps, _stamp_calls) = FakeStamps::ok(10, 20);
        let store = FakeStore::default();
        let pass = wired(analyzer, stamps, library_wide_of(&id_refs), store.clone());

        let report = pass.run(
            &FidelityCommand::LibraryWide { force: false },
            &cancel,
            &serial_budget(),
            &mut |_, _| {},
        );

        assert!(report.cancelled);
        assert_eq!(report.analyzed, 3);
        assert_eq!(report.failed, 0);
        assert_eq!(report.skipped, 0);
        assert_eq!(analyze_calls.lock().unwrap().len(), 3);
        assert_eq!(store.batches().len(), 1);
        assert_eq!(store.batches()[0].len(), 3);
        assert!(store.row("music/t02.flac").is_some());
        assert!(store.row("music/t03.flac").is_none());
    }

    /// Clipping evidence the default `facts()` does not carry: 412 samples in
    /// 7 runs above the clip threshold, so `ready_row` derives a non-zero mask
    /// (bit 0 `Clipped`) and the row is flagged.
    fn flagged_facts() -> FidelityFacts {
        FidelityFacts {
            clipped_samples: 412,
            clipped_runs: 7,
            ..facts()
        }
    }

    #[test]
    fn ready_and_silent_rows_store_the_mask_the_rules_derive() {
        let (analyzer, _calls) = FakeAnalyzer::per_path(|path| {
            let mut result = analysis(FidelityStatus::Ready);
            result.facts = match path.to_string_lossy().as_ref() {
                "music/clean.flac" => facts(),
                "music/clipped.flac" => flagged_facts(),
                _ => unreachable!("only two paths are wired"),
            };
            Ok(result)
        });
        let (stamps, _stamp_calls) = FakeStamps::ok(10, 20);
        let store = FakeStore::default();
        let pass = wired(
            analyzer,
            stamps,
            library_wide_of(&["music/clean.flac", "music/clipped.flac"]),
            store.clone(),
        );

        let report = run_wide(&pass, false);

        assert_eq!(report.analyzed, 2);
        assert_eq!(report.flagged, 1, "only the clipped row is flagged");
        let clean = store.row("music/clean.flac").expect("clean row stored");
        assert_eq!(clean.finding_mask, 0, "no evidence, no mask bits");
        let clipped = store.row("music/clipped.flac").expect("row stored");
        assert_eq!(
            clipped.finding_mask,
            1 << 0,
            "the mask is the Clipped bit, derived from the stored facts"
        );
        assert_eq!(
            clipped.facts.as_ref().map(|facts| facts.clipped_samples),
            Some(412),
            "the stored facts are the mask's evidence"
        );
    }

    #[test]
    fn a_silent_row_stores_a_zero_mask() {
        let (analyzer, _calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Silent)));
        let (stamps, _stamp_calls) = FakeStamps::ok(10, 20);
        let store = FakeStore::default();
        let pass = wired(
            analyzer,
            stamps,
            library_of(&["music/silent.flac"]),
            store.clone(),
        );

        let report = run_track(&pass, "music/silent.flac");

        assert_eq!(report.analyzed, 1);
        assert_eq!(report.flagged, 0);
        let row = store.row("music/silent.flac").expect("row stored");
        assert_eq!(row.status, FidelityStatus::Silent);
        assert_eq!(row.finding_mask, 0, "silence is evidence of nothing");
    }

    #[test]
    fn a_failed_row_stores_the_unreadable_bit_and_counts_flagged() {
        let (analyzer, _calls) = FakeAnalyzer::always(Err(LibraryError::Fidelity(
            "music/a.flac: decode failed: bad header".to_string(),
        )));
        let (stamps, _stamp_calls) = FakeStamps::ok(10, 20);
        let store = FakeStore::default();
        let pass = wired(
            analyzer,
            stamps,
            library_of(&["music/a.flac"]),
            store.clone(),
        );

        let report = run_track(&pass, "music/a.flac");

        assert_eq!(report.analyzed, 0);
        assert_eq!(report.failed, 1);
        assert_eq!(
            report.flagged, 1,
            "a Failed row counts in both failed and flagged"
        );
        let row = store.row("music/a.flac").expect("failed row stored");
        assert_eq!(row.status, FidelityStatus::Failed);
        assert_eq!(row.facts, None);
        assert_eq!(
            row.error.as_deref(),
            Some("music/a.flac: decode failed: bad header")
        );
        assert_eq!(
            row.finding_mask,
            1 << 6,
            "the Unreadable bit is derived from Failed plus the reason"
        );
    }

    #[test]
    fn a_targeted_command_writes_the_mask_for_a_flagged_ready_row() {
        let (analyzer, _calls) = FakeAnalyzer::always(Ok(TrackAnalysis {
            status: FidelityStatus::Ready,
            facts: flagged_facts(),
        }));
        let (stamps, _stamp_calls) = FakeStamps::ok(10, 20);
        let store = FakeStore::default();
        let pass = wired(
            analyzer,
            stamps,
            library_of(&["music/a.flac"]),
            store.clone(),
        );

        let report = run_track(&pass, "music/a.flac");

        assert_eq!(report.analyzed, 1);
        assert_eq!(report.flagged, 1);
        let row = store.row("music/a.flac").expect("row stored");
        assert_eq!(
            row.finding_mask,
            1 << 0,
            "a targeted write carries the mask"
        );
    }

    #[test]
    fn a_version_1_passport_is_work_and_is_rewritten_at_the_new_version_with_its_mask() {
        let store = FakeStore::default();
        // A version-1 row at the current source stamp: coverage treats it as
        // unanalyzed and the pass treats it as work.
        store.seed(TrackFidelity {
            path: TrackId("music/old.flac".to_string()),
            analysis_version: FIDELITY_ANALYSIS_VERSION - 1,
            source_len: 10,
            source_mtime_nanos: 20,
            status: FidelityStatus::Ready,
            error: None,
            facts: Some(flagged_facts()),
            computed_at_nanos: 1,
            finding_mask: 0,
        });
        let (analyzer, analyze_calls) = FakeAnalyzer::always(Ok(TrackAnalysis {
            status: FidelityStatus::Ready,
            facts: flagged_facts(),
        }));
        let (stamps, _stamp_calls) = FakeStamps::ok(10, 20);
        let pass = wired(
            analyzer,
            stamps,
            library_wide_of(&["music/old.flac"]),
            store.clone(),
        );

        let report = run_wide(&pass, false);

        assert_eq!(
            report.skipped, 0,
            "a stale-version row is work, never skipped as fresh"
        );
        assert_eq!(report.analyzed, 1);
        assert_eq!(analyze_calls.lock().unwrap().len(), 1, "re-analyzed");
        let row = store.row("music/old.flac").expect("row rewritten");
        assert_eq!(
            row.analysis_version, FIDELITY_ANALYSIS_VERSION,
            "the rewrite stamps the current version"
        );
        assert_eq!(
            row.finding_mask,
            1 << 0,
            "the rewritten row carries its mask; no analyzer-skipping backfill"
        );
        assert!(row.computed_at_nanos > 1, "the row was actually rewritten");
    }

    #[test]
    fn cancellation_before_a_batch_flush_stops_without_analyzing_the_rest() {
        let ids: Vec<String> = (0..25).map(|i| format!("music/t{i:02}.flac")).collect();
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let cancel = CancelToken::new();
        let counter = Arc::new(AtomicUsize::new(0));
        let flag = cancel.clone();
        let calls = Arc::clone(&counter);
        let (analyzer, analyze_calls) = FakeAnalyzer::per_path(move |_| {
            if calls.fetch_add(1, Ordering::Relaxed) + 1 == 10 {
                flag.cancel();
            }
            Ok(analysis(FidelityStatus::Ready))
        });
        let (stamps, _stamp_calls) = FakeStamps::ok(10, 20);
        let store = FakeStore::default();
        let pass = wired(analyzer, stamps, library_wide_of(&id_refs), store.clone());

        let report = pass.run(
            &FidelityCommand::LibraryWide { force: false },
            &cancel,
            &serial_budget(),
            &mut |_, _| {},
        );

        assert!(report.cancelled);
        assert_eq!(report.analyzed, 10);
        assert_eq!(analyze_calls.lock().unwrap().len(), 10);
        assert_eq!(store.batches().len(), 1);
        assert_eq!(store.batches()[0].len(), 10);
    }

    /// A boundary hook handed the pass mid-run can run one interactive Track
    /// command on the same pass object: the interleaved Track's row lands,
    /// and the library-wide pass keeps its own counts and progress.
    #[test]
    fn a_boundary_hook_runs_an_interactive_track_command_mid_pass() {
        let (analyzer, _calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(10, 20);
        let store = FakeStore::default();
        let pass = wired(
            analyzer,
            stamps,
            library_wide_of(&["music/a.flac", "music/b.flac", "music/c.flac"]),
            store.clone(),
        );
        let budget = serial_budget();
        let mut progress = Vec::new();
        let mut interleaved: Option<FidelityReport> = None;
        let mut hook = |pass: &FidelityPass, _pause: &WorkPause| {
            if interleaved.is_none() {
                interleaved = Some(pass.run_track_interactive(
                    &TrackId("music/b.flac".to_string()),
                    &CancelToken::new(),
                    &budget,
                ));
            }
        };
        let report = pass.run_with_boundary(
            &FidelityCommand::LibraryWide { force: false },
            &CancelToken::new(),
            &budget,
            &mut |done, total| progress.push((done, total)),
            &mut hook,
        );

        let interleaved = interleaved.expect("the boundary hook ran");
        assert_eq!(interleaved.analyzed, 1);
        assert!(
            !interleaved.library_wide,
            "the interleaved command is targeted"
        );
        assert_eq!(report.analyzed, 3, "the library-wide pass kept its counts");
        assert_eq!(report.failed, 0);
        assert_eq!(progress.first(), Some(&(0, 3)));
        assert_eq!(progress.last(), Some(&(3, 3)));
        assert!(store.row("music/b.flac").is_some());
    }

    struct ConcurrencyProbe {
        active: Arc<AtomicUsize>,
        peak: Arc<AtomicUsize>,
        entered_tx: Sender<String>,
        release_rx: Receiver<()>,
    }

    impl FidelityAnalyzer for ConcurrencyProbe {
        fn analyze_track(&self, path: &Path) -> AnalyzeResult {
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(active, Ordering::SeqCst);
            let _ = self.entered_tx.send(path.to_string_lossy().into_owned());
            let _ = self.release_rx.recv();
            self.active.fetch_sub(1, Ordering::SeqCst);
            Ok(analysis(FidelityStatus::Ready))
        }
    }

    fn assert_library_wide_peak_concurrency(profile: LoadProfile, cores: usize, expected: usize) {
        let budget = WorkBudget::with_cores(profile, cores);
        assert_eq!(
            budget.background_limit(),
            expected,
            "{profile:?} on {cores} cores grants {expected} background permits"
        );
        let ids: Vec<String> = (0..6).map(|i| format!("music/conc{i:02}.flac")).collect();
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let (entered_tx, entered_rx) = unbounded();
        let (release_tx, release_rx) = unbounded();
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let analyzer = ConcurrencyProbe {
            active: Arc::clone(&active),
            peak: Arc::clone(&peak),
            entered_tx,
            release_rx,
        };
        let (stamps, _stamp_calls) = FakeStamps::ok(10, 20);
        let store = FakeStore::default();
        let pass = wired(analyzer, stamps, library_wide_of(&id_refs), store);
        let (done_tx, done_rx) = unbounded();
        thread::spawn(move || {
            let report = pass.run(
                &FidelityCommand::LibraryWide { force: false },
                &CancelToken::new(),
                &budget,
                &mut |_, _| {},
            );
            let _ = done_tx.send(report);
        });

        for _ in 0..expected {
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("a Track enters the analyzer");
        }
        assert!(
            entered_rx.recv_timeout(Duration::from_millis(100)).is_err(),
            "no Track starts beyond the {expected} background permits"
        );
        for _ in 0..ids.len() {
            release_tx.send(()).expect("release one analysis");
        }
        let report = done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the library-wide pass settles");
        assert_eq!(report.analyzed, ids.len());
        assert_eq!(report.failed, 0);
        assert_eq!(report.skipped, 0);
        assert_eq!(
            peak.load(Ordering::SeqCst),
            expected,
            "{profile:?} analysis must peak at the background permit limit"
        );
        assert_eq!(active.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn library_wide_pass_analyzes_tracks_concurrently_within_the_background_permit_limit() {
        assert_library_wide_peak_concurrency(LoadProfile::Full, 4, 4);
        assert_library_wide_peak_concurrency(LoadProfile::Balanced, 4, 2);
        assert_library_wide_peak_concurrency(LoadProfile::Light, 4, 1);
    }

    type AnalyzeFn = fn(&str) -> AnalyzeResult;

    struct PerPathGateAnalyzer {
        completions: Arc<Mutex<Vec<String>>>,
        entered_tx: Sender<String>,
        gates: Mutex<HashMap<String, Receiver<()>>>,
        analyze: AnalyzeFn,
    }

    impl FidelityAnalyzer for PerPathGateAnalyzer {
        fn analyze_track(&self, path: &Path) -> AnalyzeResult {
            let key = path.to_string_lossy().into_owned();
            let _ = self.entered_tx.send(key.clone());
            let gate = self.gates.lock().unwrap().remove(&key);
            if let Some(release) = gate {
                let _ = release.recv();
            }
            self.completions.lock().unwrap().push(key.clone());
            (self.analyze)(&key)
        }
    }

    #[allow(clippy::type_complexity)]
    fn gated_analyzer_for(
        gated_paths: &[&str],
        analyze: AnalyzeFn,
    ) -> (
        PerPathGateAnalyzer,
        Receiver<String>,
        HashMap<String, Sender<()>>,
        Arc<Mutex<Vec<String>>>,
    ) {
        let (entered_tx, entered_rx) = unbounded();
        let mut path_gates = HashMap::new();
        let mut release_senders = HashMap::new();
        for path in gated_paths {
            let (release_tx, release_rx) = unbounded();
            path_gates.insert((*path).to_string(), release_rx);
            release_senders.insert((*path).to_string(), release_tx);
        }
        let completions = Arc::new(Mutex::new(Vec::new()));
        (
            PerPathGateAnalyzer {
                completions: Arc::clone(&completions),
                entered_tx,
                gates: Mutex::new(path_gates),
                analyze,
            },
            entered_rx,
            release_senders,
            completions,
        )
    }

    fn parity_analysis(path: &str) -> AnalyzeResult {
        let index: u8 = path
            .trim_start_matches("music/t")
            .trim_end_matches(".flac")
            .parse()
            .expect("test path carries an index");
        match index {
            1 => {
                let mut result = analysis(FidelityStatus::Ready);
                result.facts = flagged_facts();
                Ok(result)
            }
            2 => Ok(analysis(FidelityStatus::Silent)),
            3 => Err(LibraryError::Fidelity(format!("{path}: decode failed"))),
            _ => {
                let mut result = analysis(FidelityStatus::Ready);
                result.facts.sample_rate = 44_100 + u32::from(index) * 100;
                Ok(result)
            }
        }
    }

    fn parity_stamps() -> FakeStamps {
        FakeStamps::per_path(|path| {
            let name = path.to_string_lossy();
            let index: u8 = name
                .trim_start_matches("music/t")
                .trim_end_matches(".flac")
                .parse()
                .expect("test path carries an index");
            Ok(SourceStamp {
                len: 1_000 + u64::from(index),
                mtime_nanos: 2_000 + i64::from(index),
            })
        })
        .0
    }

    fn comparable_row(row: &TrackFidelity) -> TrackFidelity {
        let mut comparable = row.clone();
        comparable.computed_at_nanos = 0;
        comparable
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn out_of_order_completion_keeps_commit_order_rows_and_report_matching_serial() {
        let ids: Vec<String> = (0..12).map(|i| format!("music/t{i:02}.flac")).collect();
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();

        let control_store = FakeStore::default();
        let control_pass = wired(
            FakeAnalyzer::per_path(|path| parity_analysis(path.to_string_lossy().as_ref())).0,
            parity_stamps(),
            library_wide_of(&id_refs),
            control_store.clone(),
        );
        let control_progress = Mutex::new(Vec::new());
        let control_before = now_nanos();
        let control = control_pass.run(
            &FidelityCommand::LibraryWide { force: false },
            &CancelToken::new(),
            &serial_budget(),
            &mut |done, total| control_progress.lock().unwrap().push((done, total)),
        );
        let control_after = now_nanos();

        let gated = [
            "music/t00.flac",
            "music/t01.flac",
            "music/t02.flac",
            "music/t03.flac",
        ];
        let (analyzer, entered_rx, release_tx, completions) =
            gated_analyzer_for(&gated, parity_analysis);
        let parallel_store = FakeStore::default();
        let parallel_pass = wired(
            analyzer,
            parity_stamps(),
            library_wide_of(&id_refs),
            parallel_store.clone(),
        );
        let parallel_budget = WorkBudget::with_cores(LoadProfile::Full, 4);
        assert_eq!(parallel_budget.background_limit(), 4);
        let parallel_progress = Arc::new(Mutex::new(Vec::new()));
        let progress_sink = Arc::clone(&parallel_progress);
        let (done_tx, done_rx) = unbounded();
        thread::spawn(move || {
            let mut record = |done: usize, total: usize| {
                progress_sink.lock().unwrap().push((done, total));
            };
            let report = parallel_pass.run(
                &FidelityCommand::LibraryWide { force: false },
                &CancelToken::new(),
                &parallel_budget,
                &mut record,
            );
            let _ = done_tx.send(report);
        });

        let mut started = Vec::new();
        for _ in 0..4 {
            started.push(
                entered_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("a gated Track enters the analyzer"),
            );
        }
        started.sort();
        assert_eq!(
            started,
            gated
                .iter()
                .map(|path| (*path).to_string())
                .collect::<Vec<_>>(),
            "the first four path-order Tracks are in flight together"
        );
        let parallel_before = now_nanos();
        // Complete t01 while t00 is still blocked: out of work-list order.
        release_tx["music/t01.flac"].send(()).expect("release t01");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !completions
            .lock()
            .unwrap()
            .iter()
            .any(|path| path == "music/t01.flac")
        {
            assert!(Instant::now() < deadline, "t01 never completed");
            thread::sleep(Duration::from_millis(1));
        }
        assert!(
            !completions
                .lock()
                .unwrap()
                .iter()
                .any(|path| path == "music/t00.flac"),
            "t00 is still blocked when t01 completes"
        );
        for path in ["music/t00.flac", "music/t02.flac", "music/t03.flac"] {
            release_tx[path].send(()).expect("release remaining gate");
        }
        let parallel = done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the parallel pass settles");
        let parallel_after = now_nanos();
        let recorded_completions = completions.lock().unwrap().clone();
        let t01_at = recorded_completions
            .iter()
            .position(|path| path == "music/t01.flac")
            .expect("t01 completed");
        let t00_at = recorded_completions
            .iter()
            .position(|path| path == "music/t00.flac")
            .expect("t00 completed");
        assert!(
            t01_at < t00_at,
            "t01 completed before t00, so completion order was out of work-list order"
        );

        assert_eq!(
            parallel, control,
            "report counts and first failure match the serial control"
        );
        assert_eq!(parallel.analyzed, 11);
        assert_eq!(parallel.failed, 1);
        assert_eq!(parallel.flagged, 2);
        assert_eq!(parallel.skipped, 0);
        assert!(!parallel.cancelled);

        let parallel_progress = parallel_progress.lock().unwrap().clone();
        let control_progress = control_progress.lock().unwrap().clone();
        assert_eq!(parallel_progress, control_progress);
        assert_eq!(parallel_progress.first(), Some(&(0, 12)));
        assert_eq!(parallel_progress.last(), Some(&(12, 12)));
        assert!(
            parallel_progress
                .windows(2)
                .all(|pair| pair[0].1 == pair[1].1 && pair[0].0 <= pair[1].0),
            "progress is monotonic with a fixed total"
        );

        let batch_paths = |store: &FakeStore| -> Vec<Vec<String>> {
            store
                .batches()
                .into_iter()
                .map(|batch| batch.into_iter().map(|row| row.path.0).collect())
                .collect()
        };
        let expected_batches = vec![ids[..10].to_vec(), ids[10..].to_vec()];
        assert_eq!(
            batch_paths(&parallel_store),
            expected_batches,
            "parallel commits stay in path-order 10-Track batches"
        );
        assert_eq!(batch_paths(&control_store), expected_batches);

        for id in &ids {
            let expected = control_store.row(id).expect("serial control row");
            let actual = parallel_store.row(id).expect("parallel row");
            assert!(
                actual.computed_at_nanos >= parallel_before
                    && actual.computed_at_nanos <= parallel_after,
                "computed_at_nanos comes from the parallel run for {id}"
            );
            assert!(
                expected.computed_at_nanos >= control_before
                    && expected.computed_at_nanos <= control_after,
                "computed_at_nanos comes from the control run for {id}"
            );
            assert_eq!(
                comparable_row(&actual),
                comparable_row(&expected),
                "the stored Passport for {id} matches the serial control"
            );
        }
        let clipped = parallel_store.row(&ids[1]).expect("flagged row");
        assert_eq!(clipped.finding_mask, 1 << 0);
        assert_eq!(
            clipped.facts.as_ref().map(|facts| facts.clipped_samples),
            Some(412)
        );
        let failed = parallel_store.row(&ids[3]).expect("failed row");
        assert_eq!(failed.finding_mask, 1 << 6);
    }

    struct CountingGateAnalyzer {
        calls: Arc<AtomicUsize>,
        entered_tx: Sender<String>,
        release_rx: Receiver<()>,
    }

    impl FidelityAnalyzer for CountingGateAnalyzer {
        fn analyze_track(&self, path: &Path) -> AnalyzeResult {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let _ = self.entered_tx.send(path.to_string_lossy().into_owned());
            let _ = self.release_rx.recv();
            Ok(analysis(FidelityStatus::Ready))
        }
    }

    #[test]
    fn parallel_cancellation_keeps_the_partial_batch_and_stops_new_tracks() {
        let ids: Vec<String> = (0..25).map(|i| format!("music/t{i:02}.flac")).collect();
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let (entered_tx, entered_rx) = unbounded();
        let (release_tx, release_rx) = unbounded();
        let calls = Arc::new(AtomicUsize::new(0));
        let analyzer = CountingGateAnalyzer {
            calls: Arc::clone(&calls),
            entered_tx,
            release_rx,
        };
        let (stamps, _stamp_calls) = FakeStamps::ok(10, 20);
        let store = FakeStore::default();
        let pass = wired(analyzer, stamps, library_wide_of(&id_refs), store.clone());
        let budget = WorkBudget::with_cores(LoadProfile::Full, 4);
        let cancel = CancelToken::new();
        let progress = Arc::new(Mutex::new(Vec::new()));
        let progress_sink = Arc::clone(&progress);
        let run_cancel = cancel.clone();
        let (done_tx, done_rx) = unbounded();
        thread::spawn(move || {
            let mut record = |done: usize, total: usize| {
                progress_sink.lock().unwrap().push((done, total));
            };
            let report = pass.run(
                &FidelityCommand::LibraryWide { force: false },
                &run_cancel,
                &budget,
                &mut record,
            );
            let _ = done_tx.send(report);
        });

        let mut started = Vec::new();
        for _ in 0..4 {
            started.push(
                entered_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("a Track enters the analyzer"),
            );
        }
        started.sort();
        assert_eq!(started, ids[..4].to_vec());
        cancel.cancel();
        for _ in 0..4 {
            release_tx.send(()).expect("release an in-flight analysis");
        }
        let report = done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the cancelled pass settles");

        assert!(report.cancelled);
        assert_eq!(
            report.analyzed, 4,
            "the in-flight Tracks settled and committed in one partial batch"
        );
        assert_eq!(report.failed, 0);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.first_failure, None);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            4,
            "no new Track starts after cancellation"
        );
        let batches = store.batches();
        assert_eq!(batches.len(), 1);
        let batch_paths: Vec<String> = batches[0].iter().map(|row| row.path.0.clone()).collect();
        assert_eq!(batch_paths, ids[..4], "the partial batch keeps path order");
        for id in &ids[4..] {
            assert!(
                store.row(id).is_none(),
                "unstarted Track {id} has no stored row"
            );
        }

        let progress = progress.lock().unwrap().clone();
        assert_eq!(progress.first(), Some(&(0, 25)));
        assert_eq!(progress.last(), Some(&(4, 25)));
        assert!(
            progress
                .windows(2)
                .all(|pair| pair[0].1 == pair[1].1 && pair[0].0 <= pair[1].0),
            "cancelled progress stayed monotonic with a fixed total"
        );
    }

    #[test]
    fn a_targeted_track_never_requests_background_thread_qos() {
        let recording = Arc::new(RecordingThreadQos::new());
        let budget = WorkBudget::with_cores(LoadProfile::Balanced, 4)
            .with_thread_qos(Arc::clone(&recording));
        let (analyzer, _calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let pass = wired(
            analyzer,
            FakeStamps::ok(1, 2).0,
            library_of(&["music/a.flac"]),
            FakeStore::default(),
        );

        let report = pass.run(
            &FidelityCommand::Track(TrackId("music/a.flac".to_string())),
            &CancelToken::new(),
            &budget,
            &mut |_, _| {},
        );

        assert_eq!(report.analyzed, 1);
        assert!(
            recording.calls().is_empty(),
            "interactive targeted work stays on the normal coordinator thread: {:?}",
            recording.calls()
        );
    }
}
