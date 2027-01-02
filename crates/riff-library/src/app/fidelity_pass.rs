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

use crate::app::fidelity::{
    DEEP_FIDELITY_VERSION, FIDELITY_ANALYSIS_VERSION, FindingInput, finding_mask,
};
use crate::app::pass_planner::{Eligibility, PassPlanner};
use crate::app::traits::{
    DeepFidelityScanner, DeepScanOptions, DeepScanResult, FidelityAnalyzer, FidelitySourceStamps,
    RootAvailability, SourceStamp, TrackAnalysis,
};
use riff_load_balancer::app::cancel_token::CancelToken;
use riff_load_balancer::app::work_budget::{PermitError, WorkBudget};
use riff_load_balancer::app::work_runner::{RunControl, WorkPause, run_ordered_parallel};
use riff_persistence::fidelity::{DeepFidelityOutcome, FidelityStatus, TrackFidelity};
use riff_persistence::store::{FidelityStamp, FidelityStore, LibraryQueryStore};
use riff_persistence::track::TrackId;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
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
    /// Analyze the whole Library, skipping fresh Tracks unless `force`, then
    /// — when `deep_verify` is set, the fast phase was not cancelled, and a
    /// deep scanner is attached — run the deep verification phase.
    LibraryWide { force: bool, deep_verify: bool },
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
    /// Tracks the deep phase scanned and stored an outcome for.
    pub deep_analyzed: usize,
    /// Tracks the deep phase skipped: fresh deep rows, lossy codecs, failed
    /// or missing Passports, unavailable Library Paths.
    pub deep_skipped: usize,
    /// Tracks whose deep scan failed (a scanner error, a stamp failure, or a
    /// store failure); the fast Passport is left unchanged.
    pub deep_failed: usize,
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
    /// The deep verification scanner, when the build carries the
    /// `deep-fidelity` feature. `None` in a build without it: the deep phase
    /// never runs and no `deep_verify` command does anything extra.
    deep_scanner: Option<Arc<dyn DeepFidelityScanner + Send + Sync>>,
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
            deep_scanner: None,
        }
    }

    /// Attach a deep verification scanner: the library-wide pass then runs
    /// the deep phase after the fast phase when the command asks for it.
    #[must_use]
    pub fn with_deep_scanner(
        mut self,
        scanner: Arc<dyn DeepFidelityScanner + Send + Sync>,
    ) -> Self {
        self.deep_scanner = Some(scanner);
        self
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
            FidelityCommand::LibraryWide { force, deep_verify } => {
                self.run_library_wide_background(
                    *force,
                    cancel,
                    budget,
                    progress,
                    &mut report,
                    on_boundary,
                );
                if *deep_verify
                    && !report.cancelled
                    && let Some(scanner) = self.deep_scanner.as_ref()
                {
                    self.run_deep_phase(
                        scanner,
                        cancel,
                        budget,
                        progress,
                        &mut report,
                        on_boundary,
                    );
                }
            }
        }
        report
    }

    /// Analyze the Library in path order, skipping fresh Tracks unless
    /// `force`, on the shared budget: parallel analysis through
    /// [`run_ordered_parallel`], coordinator-owned commits in path order in
    /// durable batches, and an interactive yield at every work-unit boundary.
    ///
    /// The fast phase always loads the stored freshness stamps — even under
    /// `force` — so a fast write on an unchanged source stamp preserves the
    /// row's fresh deep outcome and recomputes the combined mask; a source
    /// stamp change clears the deep fields.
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
        let stored = match self
            .fidelity_store
            .fidelity_stamps(FIDELITY_ANALYSIS_VERSION)
        {
            Ok(stamps) => stamps,
            Err(error) => {
                report.record_failure(error.detail().to_owned());
                return;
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
            stored: Some(stored),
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
                let prior = state
                    .stored
                    .as_ref()
                    .and_then(|stored| stored.get(&id).copied());
                let row = match work {
                    FidelityWork::Analyzed { stamp, analysis } => match analysis {
                        Ok(analysis) => ready_row(&id, stamp, analysis, prior),
                        Err(error) => {
                            let reason = error.detail().to_owned();
                            state.report.record_failure(reason.clone());
                            failed_row(&id, stamp.len, stamp.mtime_nanos, reason, prior)
                        }
                    },
                    FidelityWork::StampFailed { reason } => {
                        state.report.record_failure(reason.clone());
                        failed_row(&id, 0, 0, reason, prior)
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

    /// Run the deep verification phase after the fast phase: plan over every
    /// Track in path order, deep-scan the eligible ones in parallel under the
    /// shared background budget, and merge each outcome into the Track's
    /// current fast row.
    ///
    /// Eligibility: a current-version fast Passport at
    /// [`FIDELITY_ANALYSIS_VERSION`] whose status is `Ready` or `Silent` and
    /// whose codec is lossless, under an available Library Path. Tracks with
    /// no current Passport, a `Failed` Passport, a lossy codec, an unavailable
    /// path, or a fresh deep outcome are skipped. The planning is independent
    /// of the fast phase's work list, so a fast phase that found nothing to do
    /// still deep-scans the Library's fresh lossless Tracks.
    ///
    /// A deep result write merges into the current fast row: it re-reads the
    /// row, verifies it is still at the current analysis version and its
    /// source stamp still equals the stamp the scan was planned for, and only
    /// then sets the deep fields and recomputes the combined finding mask,
    /// preserving the fast facts, status, error, and `computed_at_nanos`. A
    /// scanner error writes no outcome and leaves the deep stamp unset so the
    /// next pass retries; the fast row is never changed and the failure is
    /// reported.
    #[allow(clippy::too_many_lines)]
    fn run_deep_phase(
        &self,
        scanner: &Arc<dyn DeepFidelityScanner + Send + Sync>,
        cancel: &CancelToken,
        budget: &WorkBudget,
        progress: &mut dyn FnMut(usize, usize),
        report: &mut FidelityReport,
        on_boundary: &mut dyn FnMut(&Self, &WorkPause),
    ) {
        // The deep phase plans independently: every Track is classified from
        // its stored Passport's summary stamp (status, codec losslessness, and
        // deep freshness) without loading full Passport rows.
        let stored = match self
            .fidelity_store
            .fidelity_stamps(FIDELITY_ANALYSIS_VERSION)
        {
            Ok(stamps) => stamps,
            Err(error) => {
                report.record_failure(error.detail().to_owned());
                return;
            }
        };
        let planner = PassPlanner::new(
            self.queries.as_ref(),
            self.root_availability.as_ref(),
            cancel,
        )
        .in_path_order();
        let plan = match planner.plan(|id| {
            let Some(stamp) = stored.get(id) else {
                // No current-version Passport: nothing to verify.
                return Eligibility::Skipped;
            };
            if !matches!(stamp.status, FidelityStatus::Ready | FidelityStatus::Silent) {
                return Eligibility::Skipped;
            }
            if !stamp.codec_lossless {
                return Eligibility::Skipped;
            }
            // A fresh deep row (outcome present, current deep version, and
            // the source stamp still matches the file) is skipped.
            let deep_fresh = stamp.deep_outcome.is_some()
                && stamp.deep_version == Some(DEEP_FIDELITY_VERSION)
                && match self.source_stamps.stamp(Path::new(&id.0)) {
                    Ok(current) => {
                        current.len == stamp.source_len
                            && current.mtime_nanos == stamp.source_mtime_nanos
                    }
                    Err(_) => false,
                };
            if deep_fresh {
                Eligibility::Skipped
            } else {
                Eligibility::Target(id.clone())
            }
        }) {
            Ok(plan) => plan,
            Err(error) => {
                report.record_failure(error.detail().to_owned());
                return;
            }
        };
        // Tracks under an unavailable Library Path are excluded before any
        // classification and are not deep-scanned: an unplugged drive never
        // produces deep-scan failures. Unavailable Tracks and classified skips
        // both count as deep skips.
        report.deep_skipped += plan.skipped();
        if plan.cancelled {
            report.cancelled = true;
            return;
        }
        let work = plan.targets;
        let total = work.len();
        progress(0, total);
        if total == 0 {
            return;
        }
        let scanner = Arc::clone(scanner);
        let stamps = Arc::clone(&self.source_stamps);

        let mut state = DeepRunState {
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
            // Work closure: the source-stamp read and the scanner call for
            // one Track, and nothing else — no Store, no session lock. The
            // runner holds the background permit around this call and drops
            // it before the result is delivered. The scan observes the same
            // cancel token the run is under and reports its own progress
            // through a local atomic (the shared `(done, total)` callback
            // belongs to the coordinator).
            |id| {
                let path = Path::new(&id.0);
                let outcome = match stamps.stamp(path) {
                    Ok(stamp) => {
                        let progress_atomic = Arc::new(AtomicU32::new(0));
                        let progress_for_scan = Arc::clone(&progress_atomic);
                        let mut report_progress = move |thousandths: u32| {
                            progress_for_scan.store(thousandths, Ordering::Relaxed);
                        };
                        let scan = scanner.scan(
                            path,
                            DeepScanOptions {
                                cancel,
                                deadline: None,
                                progress: &mut report_progress,
                            },
                        );
                        DeepWork::Scanned { stamp, scan }
                    }
                    Err(error) => DeepWork::StampFailed {
                        reason: error.detail().to_owned(),
                    },
                };
                (id.clone(), outcome)
            },
            // Results arrive in path (work-list) order: merge each settled
            // outcome into the current fast row, commit in durable batches of
            // the same size, and tally the deep counts.
            |state, _index, (id, work)| {
                match work {
                    DeepWork::Scanned { stamp, scan } => match scan {
                        Ok(result) => state.record_scan(&id, stamp, result),
                        Err(error) => state.record_failure(&id, error.detail().to_owned()),
                    },
                    DeepWork::StampFailed { reason } => {
                        state.record_failure(&id, reason);
                    }
                }
                state.done += 1;
                (state.progress)(state.done, state.total);
                if state.batch.len() >= FIDELITY_BATCH_SIZE
                    && !state.pass.flush_deep(&mut state.batch, state.report)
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
        let DeepRunState {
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
            pass.flush_deep(&mut batch, report);
        }
    }

    /// Commit one deep batch (rows already merged with the fast row) and
    /// tally the deep counts. A store failure records the reason and reports
    /// `false`, stopping the deep phase.
    fn flush_deep(&self, batch: &mut Vec<DeepWrite>, report: &mut FidelityReport) -> bool {
        if batch.is_empty() {
            return true;
        }
        let rows: Vec<TrackFidelity> = batch.clone();
        match self.fidelity_store.upsert_fidelity_batch(&rows) {
            Ok(()) => {
                report.deep_analyzed += batch.len();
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
        // A targeted command never runs choon, but an unchanged source stamp
        // still preserves the row's existing fresh deep outcome (and recomputes
        // the combined mask), so re-analyzing a Track's fast facts does not
        // throw away a paid-for deep scan. The row's current stamp is the
        // `prior` a fast write carries forward.
        let prior = match self.fidelity_store.track_fidelity(id) {
            Ok(Some(row)) => Some(FidelityStamp {
                analysis_version: row.analysis_version,
                source_len: row.source_len,
                source_mtime_nanos: row.source_mtime_nanos,
                status: row.status,
                codec_lossless: row
                    .facts
                    .as_ref()
                    .is_some_and(|facts| facts.codec.is_lossless()),
                deep_outcome: row.deep_outcome,
                deep_version: row.deep_version,
                deep_scanned_at_nanos: row.deep_scanned_at_nanos,
            }),
            Ok(None) | Err(_) => None,
        };
        let path = track.file_path.as_path();
        let stamp = match self.source_stamps.stamp(path) {
            Ok(stamp) => stamp,
            Err(error) => {
                let reason = error.detail().to_owned();
                self.write_failed_row(id, 0, 0, reason, prior, report);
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
                let row = ready_row(id, stamp, analysis, prior);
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
                self.write_failed_row(id, stamp.len, stamp.mtime_nanos, reason, prior, report);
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
        prior: Option<FidelityStamp>,
        report: &mut FidelityReport,
    ) {
        let row = failed_row(id, source_len, source_mtime_nanos, reason.clone(), prior);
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

/// The deep outcome fields a fast write carries forward: the stored deep
/// outcome and version when the stored source stamp still matches `stamp`
/// (and the deep outcome is fresh for the current deep version), or `None`
/// when the source stamp changed so a replaced file is never paired with a
/// stale deep outcome.
fn carried_deep_fields(
    prior: Option<FidelityStamp>,
    stamp: SourceStamp,
) -> (Option<DeepFidelityOutcome>, Option<u32>, Option<i64>) {
    match prior {
        Some(prior)
            if prior.source_len == stamp.len
                && prior.source_mtime_nanos == stamp.mtime_nanos
                && prior.deep_version == Some(DEEP_FIDELITY_VERSION) =>
        {
            (
                prior.deep_outcome,
                prior.deep_version,
                prior.deep_scanned_at_nanos,
            )
        }
        _ => (None, None, None),
    }
}

/// Build one `Ready` or `Silent` row with the analysis facts, stamp, and the
/// finding mask the pure rules derive from the status, facts, and any carried
/// deep outcome.
fn ready_row(
    id: &TrackId,
    stamp: SourceStamp,
    analysis: TrackAnalysis,
    prior: Option<FidelityStamp>,
) -> TrackFidelity {
    debug_assert!(
        matches!(
            analysis.status,
            FidelityStatus::Ready | FidelityStatus::Silent
        ),
        "the analyzer returns only Ready or Silent"
    );
    let (deep_outcome, deep_version, deep_scanned_at_nanos) = carried_deep_fields(prior, stamp);
    let finding_mask = finding_mask(&FindingInput {
        status: analysis.status,
        facts: Some(&analysis.facts),
        error: None,
        deep_outcome,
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
        deep_outcome,
        deep_version,
        deep_scanned_at_nanos,
    }
}

/// Build one `Failed` row with no facts, the failure reason, and the
/// `Unreadable` mask bit. The caller records the reason on its report.
///
/// The deep fields follow the same rule as a successful fast write: a fast
/// failure on an unchanged source stamp preserves a fresh deep outcome and
/// recomputes the mask (which is the pure `findings()` result for a Failed
/// row, `Unreadable` only); a source-stamp change clears them.
fn failed_row(
    id: &TrackId,
    source_len: u64,
    source_mtime_nanos: i64,
    reason: String,
    prior: Option<FidelityStamp>,
) -> TrackFidelity {
    let (deep_outcome, deep_version, deep_scanned_at_nanos) = carried_deep_fields(
        prior,
        SourceStamp {
            len: source_len,
            mtime_nanos: source_mtime_nanos,
        },
    );
    // A Failed row's mask is exactly the pure rules' result: `Unreadable`
    // only. `findings()` returns that before it reads the deep outcome, so
    // carrying a deep outcome here never changes the mask.
    let finding_mask = finding_mask(&FindingInput {
        status: FidelityStatus::Failed,
        facts: None,
        error: Some(&reason),
        deep_outcome,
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
        deep_outcome,
        deep_version,
        deep_scanned_at_nanos,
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
    /// The stored freshness stamps the fast phase loaded, keyed by path, so a
    /// fast write can carry forward an unchanged source stamp's deep outcome.
    stored: Option<HashMap<TrackId, FidelityStamp>>,
}

/// What one deep work item produced: the scanner and source-stamp calls only,
/// delivered in path order to the coordinator.
enum DeepWork {
    /// The stamp read succeeded and the scanner ran.
    Scanned {
        stamp: SourceStamp,
        scan: Result<DeepScanResult, crate::app::errors::LibraryError>,
    },
    /// The stamp read failed before any scanner call.
    StampFailed { reason: String },
}

/// One deep row ready to commit: the merged row.
type DeepWrite = TrackFidelity;

/// Run state shared by the deep phase's coordinator closures: the pass (for
/// the Store merge read and commit), the report, the stored freshness stamps
/// (the deep phase's own read of the current fast rows), and the settled
/// work-list-order batch.
struct DeepRunState<'a> {
    pass: &'a FidelityPass,
    report: &'a mut FidelityReport,
    batch: Vec<DeepWrite>,
    done: usize,
    total: usize,
    progress: &'a mut dyn FnMut(usize, usize),
    store_failed: bool,
}

impl DeepRunState<'_> {
    /// Merge one scanner result into the Track's current fast row and queue
    /// it for the durable batch. A scanner error records a deep failure with
    /// no outcome and no deep stamp; the fast row is never changed.
    ///
    /// The merge re-reads the current row: it writes only when the row is
    /// still at the current analysis version and its source stamp still
    /// equals the stamp the scan was planned for. Otherwise the Track's
    /// Passport changed underneath the deep scan (a fast re-analysis or a
    /// replaced file) and the deep result is dropped for the next pass.
    fn record_scan(&mut self, id: &TrackId, stamp: SourceStamp, result: DeepScanResult) {
        let current = match self.pass.fidelity_store.track_fidelity(id) {
            Ok(Some(row)) => row,
            Ok(None) => {
                // The Track was removed between planning and settling: drop
                // the result, count it as a deep skip (nothing was scanned
                // for a row that no longer exists).
                self.report.deep_skipped += 1;
                return;
            }
            Err(error) => {
                self.record_failure(id, error.detail().to_owned());
                return;
            }
        };
        if current.analysis_version != FIDELITY_ANALYSIS_VERSION
            || current.source_len != stamp.len
            || current.source_mtime_nanos != stamp.mtime_nanos
        {
            // The fast row moved underneath the deep scan (a new analysis
            // version or a changed source file): the deep result is stale and
            // is not written; the next pass re-plans from the current stamp.
            self.report.deep_skipped += 1;
            return;
        }
        let finding_mask = finding_mask(&FindingInput {
            status: current.status,
            facts: current.facts.as_ref(),
            error: current.error.as_deref(),
            deep_outcome: Some(result.outcome),
        });
        let mut row = current;
        row.finding_mask = finding_mask;
        row.deep_outcome = Some(result.outcome);
        row.deep_version = Some(DEEP_FIDELITY_VERSION);
        row.deep_scanned_at_nanos = Some(now_nanos());
        self.batch.push(row);
    }

    /// Record a deep scan failure: no outcome is written, the deep stamp
    /// stays unset so the next pass retries, the failure is reported, and the
    /// fast Passport is never changed.
    fn record_failure(&mut self, _id: &TrackId, reason: String) {
        self.report.deep_failed += 1;
        self.report.record_failure(reason);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::errors::LibraryError;
    use crate::app::fidelity::Finding;
    use crate::app::traits::{SourceStamp, TrackAnalysis};
    use crate::test_support::{AlwaysAvailable, FnRootAvailability, track};
    use crossbeam_channel::{Receiver, Sender, unbounded};
    use riff_load_balancer::app::work_budget::LoadProfile;
    use riff_load_balancer::test_support::RecordingThreadQos;
    use riff_persistence::errors::StoreError;
    use riff_persistence::fidelity::{
        AudioCodec, FidelityFacts, FlaggedTrack, IntegrityOutcome, TrackFidelity,
    };
    use riff_persistence::store::{FidelityCoverage, FidelityStamp, StoreGeneration};
    use riff_persistence::test_support::{
        StubLibraryQueryStore, fidelity_coverage_of, fidelity_stamps_of, minimal_flagged_entry,
    };
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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

        fn flagged_rows(&self, analysis_version: u32) -> Result<Vec<FlaggedTrack>, StoreError> {
            let rows = self.rows.lock().unwrap();
            let mut flagged: Vec<FlaggedTrack> = rows
                .values()
                .filter(|row| row.analysis_version == analysis_version)
                .filter(|row| row.finding_mask != 0 || row.status == FidelityStatus::Failed)
                .map(minimal_flagged_entry)
                .collect();
            flagged.sort_by(|a, b| a.track.id.0.cmp(&b.track.id.0));
            Ok(flagged)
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
            cutoff_hz: Some(22_050.0),
            cutoff_stability_share: Some(0.95),
            cutoff_spread_khz: Some(0.4),
            spectral_hole_density: Some(0.0),
            resample_fingerprint: None,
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
            &FidelityCommand::LibraryWide {
                force,
                deep_verify: false,
            },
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
            deep_outcome: None,
            deep_version: None,
            deep_scanned_at_nanos: None,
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
            deep_outcome: None,
            deep_version: None,
            deep_scanned_at_nanos: None,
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
            &FidelityCommand::LibraryWide {
                force: false,
                deep_verify: false,
            },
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
            &FidelityCommand::LibraryWide {
                force: false,
                deep_verify: false,
            },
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
            deep_outcome: None,
            deep_version: None,
            deep_scanned_at_nanos: None,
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
            &FidelityCommand::LibraryWide {
                force: false,
                deep_verify: false,
            },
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
            deep_outcome: None,
            deep_version: None,
            deep_scanned_at_nanos: None,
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
            &FidelityCommand::LibraryWide {
                force: false,
                deep_verify: false,
            },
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
            &FidelityCommand::LibraryWide {
                force: false,
                deep_verify: false,
            },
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
                &FidelityCommand::LibraryWide {
                    force: false,
                    deep_verify: false,
                },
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
            &FidelityCommand::LibraryWide {
                force: false,
                deep_verify: false,
            },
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
                &FidelityCommand::LibraryWide {
                    force: false,
                    deep_verify: false,
                },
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
                &FidelityCommand::LibraryWide {
                    force: false,
                    deep_verify: false,
                },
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

    // --- Deep verification phase ---------------------------------------------

    /// A fake deep scanner: records every path it scans and answers with a
    /// per-path result (a typed outcome or a failure).
    type DeepScanFn = Box<dyn Fn(&Path) -> Result<DeepScanResult, LibraryError> + Send + Sync>;

    struct FakeScanner {
        calls: Arc<Mutex<Vec<PathBuf>>>,
        run: DeepScanFn,
    }

    impl FakeScanner {
        fn always(
            result: Result<DeepScanResult, LibraryError>,
        ) -> (Self, Arc<Mutex<Vec<PathBuf>>>) {
            Self::per_path(move |_| result.clone())
        }

        fn per_path(
            run: impl Fn(&Path) -> Result<DeepScanResult, LibraryError> + Send + Sync + 'static,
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

    impl DeepFidelityScanner for FakeScanner {
        fn scan(
            &self,
            path: &Path,
            _options: DeepScanOptions<'_>,
        ) -> Result<DeepScanResult, LibraryError> {
            self.calls.lock().unwrap().push(path.to_path_buf());
            (self.run)(path)
        }
    }

    fn deep_result(outcome: DeepFidelityOutcome) -> DeepScanResult {
        DeepScanResult {
            outcome,
            evidence: crate::infra::ports::DeepEvidence {
                cutoff_hz: None,
                grid_found: outcome == DeepFidelityOutcome::LikelyTranscode,
            },
        }
    }

    /// A fresh (no deep outcome) current-version lossless `Ready` row at the
    /// given source stamp.
    fn ready_lossless_row(path: &str, len: u64, mtime: i64) -> TrackFidelity {
        TrackFidelity {
            path: TrackId(path.to_string()),
            analysis_version: FIDELITY_ANALYSIS_VERSION,
            source_len: len,
            source_mtime_nanos: mtime,
            status: FidelityStatus::Ready,
            error: None,
            facts: Some(facts()),
            computed_at_nanos: 1,
            finding_mask: 0,
            deep_outcome: None,
            deep_version: None,
            deep_scanned_at_nanos: None,
        }
    }

    /// A `Ready` row carrying a fresh deep outcome at the given version.
    fn deep_row(
        path: &str,
        len: u64,
        mtime: i64,
        outcome: DeepFidelityOutcome,
        deep_version: u32,
    ) -> TrackFidelity {
        let mut row = ready_lossless_row(path, len, mtime);
        row.deep_outcome = Some(outcome);
        row.deep_version = Some(deep_version);
        row.deep_scanned_at_nanos = Some(9);
        row.finding_mask = finding_mask(&FindingInput {
            status: FidelityStatus::Ready,
            facts: row.facts.as_ref(),
            error: None,
            deep_outcome: Some(outcome),
        });
        row
    }

    fn wired_deep(
        analyzer: FakeAnalyzer,
        stamps: FakeStamps,
        library: StubLibraryQueryStore,
        store: FakeStore,
        scanner: FakeScanner,
    ) -> FidelityPass {
        FidelityPass::new(
            Box::new(analyzer),
            Box::new(stamps),
            Box::new(library),
            Box::new(store),
            Arc::new(AlwaysAvailable),
        )
        .with_deep_scanner(Arc::new(scanner))
    }

    fn run_deep_wide(pass: &FidelityPass, force: bool, deep_verify: bool) -> FidelityReport {
        pass.run(
            &FidelityCommand::LibraryWide { force, deep_verify },
            &CancelToken::new(),
            &serial_budget(),
            &mut |_, _| {},
        )
    }

    #[test]
    fn deep_phase_scans_lossless_ready_rows_and_stores_the_outcome() {
        let (analyzer, _analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(100, 200);
        let store = FakeStore::default();
        store.seed(ready_lossless_row("music/a.flac", 100, 200));
        let (scanner, scan_calls) =
            FakeScanner::always(Ok(deep_result(DeepFidelityOutcome::LikelyTranscode)));
        let pass = wired_deep(
            analyzer,
            stamps,
            library_wide_of(&["music/a.flac"]),
            store.clone(),
            scanner,
        );

        let report = run_deep_wide(&pass, false, true);

        assert_eq!(report.deep_analyzed, 1);
        assert_eq!(report.deep_skipped, 0);
        assert_eq!(report.deep_failed, 0);
        assert_eq!(
            scan_calls.lock().unwrap().as_slice(),
            &[PathBuf::from("music/a.flac")],
            "the lossless Ready row is deep-scanned"
        );
        let row = store.row("music/a.flac").expect("row persisted");
        assert_eq!(row.deep_outcome, Some(DeepFidelityOutcome::LikelyTranscode));
        assert_eq!(row.deep_version, Some(DEEP_FIDELITY_VERSION));
        assert!(row.deep_scanned_at_nanos.is_some());
        assert_eq!(
            row.finding_mask,
            1 << 3,
            "deep likely-transcode adds the transcode bit"
        );
        assert_eq!(
            row.computed_at_nanos, 1,
            "the fast computed_at is preserved"
        );
        assert_eq!(row.status, FidelityStatus::Ready);
        assert_eq!(row.facts, Some(facts()), "fast facts are preserved");
    }

    #[test]
    fn deep_phase_skips_fresh_deep_rows() {
        let (analyzer, _analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(100, 200);
        let store = FakeStore::default();
        store.seed(deep_row(
            "music/fresh.flac",
            100,
            200,
            DeepFidelityOutcome::Consistent,
            DEEP_FIDELITY_VERSION,
        ));
        let (scanner, scan_calls) =
            FakeScanner::always(Ok(deep_result(DeepFidelityOutcome::Consistent)));
        let pass = wired_deep(
            analyzer,
            stamps,
            library_wide_of(&["music/fresh.flac"]),
            store.clone(),
            scanner,
        );

        let report = run_deep_wide(&pass, false, true);

        assert_eq!(report.deep_analyzed, 0);
        assert_eq!(report.deep_skipped, 1);
        assert!(
            scan_calls.lock().unwrap().is_empty(),
            "fresh deep row is skipped"
        );
    }

    #[test]
    fn deep_phase_rescans_a_row_whose_deep_version_is_stale() {
        let (analyzer, _analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(100, 200);
        let store = FakeStore::default();
        store.seed(deep_row(
            "music/old.flac",
            100,
            200,
            DeepFidelityOutcome::Consistent,
            DEEP_FIDELITY_VERSION - 1,
        ));
        let (scanner, scan_calls) =
            FakeScanner::always(Ok(deep_result(DeepFidelityOutcome::MixedSources)));
        let pass = wired_deep(
            analyzer,
            stamps,
            library_wide_of(&["music/old.flac"]),
            store.clone(),
            scanner,
        );

        let report = run_deep_wide(&pass, false, true);

        assert_eq!(report.deep_analyzed, 1);
        assert_eq!(scan_calls.lock().unwrap().len(), 1);
        assert_eq!(
            store.row("music/old.flac").unwrap().deep_version,
            Some(DEEP_FIDELITY_VERSION)
        );
    }

    #[test]
    fn a_failed_fast_write_preserves_a_fresh_deep_outcome_on_an_unchanged_stamp() {
        // A fast failure on an unchanged source stamp keeps the deep outcome
        // and recomputes the mask (which is `Unreadable` only), matching a
        // successful fast write's rule. A stamp change clears the deep fields.
        let (analyzer, _analyze_calls) = FakeAnalyzer::always(Err(LibraryError::Fidelity(
            "music/a.flac: decode failed".to_string(),
        )));
        let (stamps, _stamp_calls) = FakeStamps::ok(100, 200);
        let store = FakeStore::default();
        store.seed(deep_row(
            "music/a.flac",
            100,
            200,
            DeepFidelityOutcome::MixedSources,
            DEEP_FIDELITY_VERSION,
        ));
        let pass = wired_deep(
            analyzer,
            stamps,
            library_of(&["music/a.flac"]),
            store.clone(),
            FakeScanner::always(Ok(deep_result(DeepFidelityOutcome::Consistent))).0,
        );

        let report = run_track(&pass, "music/a.flac");

        assert_eq!(report.failed, 1);
        let row = store.row("music/a.flac").expect("failed row persisted");
        assert_eq!(row.status, FidelityStatus::Failed);
        assert_eq!(
            row.deep_outcome,
            Some(DeepFidelityOutcome::MixedSources),
            "deep outcome preserved"
        );
        assert_eq!(row.deep_version, Some(DEEP_FIDELITY_VERSION));
        assert_eq!(
            row.finding_mask,
            1 << 6,
            "a Failed row's mask is Unreadable only"
        );
    }

    #[test]
    fn a_failed_fast_write_clears_a_stale_deep_outcome_on_a_changed_stamp() {
        let (analyzer, _analyze_calls) = FakeAnalyzer::always(Err(LibraryError::Fidelity(
            "music/a.flac: decode failed".to_string(),
        )));
        // The file's stamp (300, 400) differs from the row's stored stamp
        // (100, 200): the deep outcome is stale and must be cleared.
        let (stamps, _stamp_calls) = FakeStamps::ok(300, 400);
        let store = FakeStore::default();
        store.seed(deep_row(
            "music/a.flac",
            100,
            200,
            DeepFidelityOutcome::MixedSources,
            DEEP_FIDELITY_VERSION,
        ));
        let pass = wired_deep(
            analyzer,
            stamps,
            library_of(&["music/a.flac"]),
            store.clone(),
            FakeScanner::always(Ok(deep_result(DeepFidelityOutcome::Consistent))).0,
        );

        let report = run_track(&pass, "music/a.flac");

        assert_eq!(report.failed, 1);
        let row = store.row("music/a.flac").expect("failed row persisted");
        assert_eq!(
            row.deep_outcome, None,
            "a stamp change clears the deep outcome"
        );
        assert_eq!(row.deep_version, None);
        assert_eq!(row.finding_mask, 1 << 6);
    }

    #[test]
    fn deep_phase_skips_lossy_and_failed_passports() {
        let (analyzer, _analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(100, 200);
        let store = FakeStore::default();
        // A lossy Ready row.
        let mut lossy = ready_lossless_row("music/lossy.mp3", 100, 200);
        lossy.facts.as_mut().unwrap().codec = AudioCodec::Mp3;
        store.seed(lossy);
        // A failed row.
        store.seed(TrackFidelity {
            path: TrackId("music/failed.flac".to_string()),
            analysis_version: FIDELITY_ANALYSIS_VERSION,
            source_len: 100,
            source_mtime_nanos: 200,
            status: FidelityStatus::Failed,
            error: Some("boom".to_string()),
            facts: None,
            computed_at_nanos: 1,
            finding_mask: 1 << 6,
            deep_outcome: None,
            deep_version: None,
            deep_scanned_at_nanos: None,
        });
        let (scanner, scan_calls) =
            FakeScanner::always(Ok(deep_result(DeepFidelityOutcome::Consistent)));
        let pass = wired_deep(
            analyzer,
            stamps,
            library_wide_of(&["music/lossy.mp3", "music/failed.flac"]),
            store.clone(),
            scanner,
        );

        let report = run_deep_wide(&pass, false, true);

        assert_eq!(report.deep_analyzed, 0);
        assert_eq!(report.deep_skipped, 2);
        assert!(
            scan_calls.lock().unwrap().is_empty(),
            "no ineligible row is scanned"
        );
    }

    #[test]
    fn deep_phase_skips_a_source_stamp_change() {
        let (analyzer, _analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        // The row's stored stamp (100, 200) differs from the file's current
        // stamp (300, 400): the deep row is stale and re-planned.
        let (stamps, _stamp_calls) = FakeStamps::ok(300, 400);
        let store = FakeStore::default();
        store.seed(deep_row(
            "music/changed.flac",
            100,
            200,
            DeepFidelityOutcome::Consistent,
            DEEP_FIDELITY_VERSION,
        ));
        let (scanner, scan_calls) =
            FakeScanner::always(Ok(deep_result(DeepFidelityOutcome::LikelyTranscode)));
        let pass = wired_deep(
            analyzer,
            stamps,
            library_wide_of(&["music/changed.flac"]),
            store.clone(),
            scanner,
        );

        let report = run_deep_wide(&pass, false, true);

        assert_eq!(
            report.deep_analyzed, 1,
            "a changed stamp invalidates deep freshness"
        );
        assert_eq!(scan_calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn deep_phase_maps_outcomes_to_findings_and_bits() {
        for (outcome, expected_mask) in [
            (DeepFidelityOutcome::LikelyTranscode, 1 << 3),
            (DeepFidelityOutcome::MixedSources, 1 << 8),
            (DeepFidelityOutcome::PossiblyLossy, 0),
            (DeepFidelityOutcome::Inconclusive, 0),
            (DeepFidelityOutcome::Consistent, 0),
        ] {
            let (analyzer, _analyze_calls) =
                FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
            let (stamps, _stamp_calls) = FakeStamps::ok(100, 200);
            let store = FakeStore::default();
            store.seed(ready_lossless_row("music/a.flac", 100, 200));
            let (scanner, _calls) = FakeScanner::always(Ok(deep_result(outcome)));
            let pass = wired_deep(
                analyzer,
                stamps,
                library_wide_of(&["music/a.flac"]),
                store.clone(),
                scanner,
            );

            let report = run_deep_wide(&pass, false, true);

            assert_eq!(report.deep_analyzed, 1, "outcome {outcome:?}");
            let row = store.row("music/a.flac").expect("row persisted");
            assert_eq!(row.deep_outcome, Some(outcome));
            assert_eq!(row.finding_mask, expected_mask, "outcome {outcome:?}");
        }
    }

    #[test]
    fn deep_scanner_error_leaves_the_fast_row_intact_and_the_deep_stamp_unset() {
        let (analyzer, _analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(100, 200);
        let store = FakeStore::default();
        store.seed(ready_lossless_row("music/a.flac", 100, 200));
        let (scanner, scan_calls) = FakeScanner::always(Err(LibraryError::Fidelity(
            "music/a.flac: could not open the file".to_string(),
        )));
        let pass = wired_deep(
            analyzer,
            stamps,
            library_wide_of(&["music/a.flac"]),
            store.clone(),
            scanner,
        );

        let report = run_deep_wide(&pass, false, true);

        assert_eq!(scan_calls.lock().unwrap().len(), 1);
        assert_eq!(report.deep_failed, 1);
        assert_eq!(report.deep_analyzed, 0);
        assert!(report.first_failure.is_some(), "the failure is reported");
        let row = store.row("music/a.flac").expect("fast row intact");
        assert_eq!(row.status, FidelityStatus::Ready);
        assert_eq!(row.facts, Some(facts()), "fast facts are untouched");
        assert_eq!(
            row.computed_at_nanos, 1,
            "the fast computed_at is untouched"
        );
        assert_eq!(row.deep_outcome, None, "no outcome is written");
        assert_eq!(row.deep_version, None, "the deep stamp stays unset");
        assert_eq!(row.deep_scanned_at_nanos, None);
    }

    #[test]
    fn deep_write_recomputes_the_combined_mask_over_fast_findings() {
        let (analyzer, _analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(100, 200);
        let store = FakeStore::default();
        // A fast row carrying a Clipped finding (bit 0) and a spectrum
        // transcode (bit 3): the deep likely-transcode merges into bit 3.
        let mut row = ready_lossless_row("music/a.flac", 100, 200);
        let mut flagged = facts();
        flagged.clipped_samples = 12;
        flagged.clipped_runs = 2;
        flagged.cutoff_hz = Some(16_900.0);
        flagged.edge_db_per_octave = Some(120.0);
        flagged.dead_zone_share = Some(0.97);
        flagged.cutoff_stability_share = Some(0.97);
        flagged.cutoff_spread_khz = Some(0.3);
        row.facts = Some(flagged);
        row.finding_mask = finding_mask(&FindingInput {
            status: FidelityStatus::Ready,
            facts: row.facts.as_ref(),
            error: None,
            deep_outcome: None,
        });
        assert_eq!(row.finding_mask, (1 << 0) | (1 << 3));
        store.seed(row);
        let (scanner, _calls) =
            FakeScanner::always(Ok(deep_result(DeepFidelityOutcome::LikelyTranscode)));
        let pass = wired_deep(
            analyzer,
            stamps,
            library_wide_of(&["music/a.flac"]),
            store.clone(),
            scanner,
        );

        let report = run_deep_wide(&pass, false, true);

        assert_eq!(report.deep_analyzed, 1);
        let row = store.row("music/a.flac").unwrap();
        assert_eq!(
            row.finding_mask,
            (1 << 0) | (1 << 3),
            "the combined mask keeps the fast bits and one transcode bit"
        );
    }

    #[test]
    fn deep_phase_is_cancelled_by_the_library_wide_token() {
        let (analyzer, _analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(100, 200);
        let store = FakeStore::default();
        store.seed(ready_lossless_row("music/a.flac", 100, 200));
        store.seed(ready_lossless_row("music/b.flac", 100, 200));
        let (scanner, scan_calls) =
            FakeScanner::always(Ok(deep_result(DeepFidelityOutcome::Consistent)));
        let pass = wired_deep(
            analyzer,
            stamps,
            library_wide_of(&["music/a.flac", "music/b.flac"]),
            store.clone(),
            scanner,
        );
        let cancel = CancelToken::new();
        cancel.cancel();

        let report = pass.run(
            &FidelityCommand::LibraryWide {
                force: false,
                deep_verify: true,
            },
            &cancel,
            &serial_budget(),
            &mut |_, _| {},
        );

        assert!(report.cancelled);
        assert_eq!(report.deep_analyzed, 0);
        assert!(scan_calls.lock().unwrap().is_empty());
    }

    #[test]
    fn a_fast_phase_with_zero_targets_still_runs_the_deep_phase() {
        let (analyzer, analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(100, 200);
        let store = FakeStore::default();
        // The fast row is fresh (current version, matching stamp), so the
        // fast phase has zero targets, but it has no deep outcome yet.
        store.seed(ready_lossless_row("music/fresh.flac", 100, 200));
        let (scanner, scan_calls) =
            FakeScanner::always(Ok(deep_result(DeepFidelityOutcome::Consistent)));
        let pass = wired_deep(
            analyzer,
            stamps,
            library_wide_of(&["music/fresh.flac"]),
            store.clone(),
            scanner,
        );

        let report = run_deep_wide(&pass, false, true);

        assert_eq!(report.analyzed, 0, "the fast phase did nothing");
        assert_eq!(report.skipped, 1);
        assert!(analyze_calls.lock().unwrap().is_empty());
        assert_eq!(report.deep_analyzed, 1, "the deep phase still ran");
        assert_eq!(scan_calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_fast_write_preserves_a_fresh_deep_outcome_and_clears_it_on_stamp_change() {
        let (analyzer, _analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        // Fast phase re-analyzes (force) on the unchanged stamp: the fresh
        // deep outcome survives and the combined mask is recomputed.
        let (stamps, _stamp_calls) = FakeStamps::ok(100, 200);
        let store = FakeStore::default();
        store.seed(deep_row(
            "music/keep.flac",
            100,
            200,
            DeepFidelityOutcome::MixedSources,
            DEEP_FIDELITY_VERSION,
        ));
        let (scanner, scan_calls) =
            FakeScanner::always(Ok(deep_result(DeepFidelityOutcome::Consistent)));
        let pass = wired_deep(
            analyzer,
            stamps,
            library_wide_of(&["music/keep.flac"]),
            store.clone(),
            scanner,
        );

        let report = run_deep_wide(&pass, true, true);

        assert_eq!(
            report.deep_analyzed, 0,
            "the fresh deep row is not re-scanned"
        );
        assert_eq!(report.deep_skipped, 1);
        assert!(scan_calls.lock().unwrap().is_empty());
        let row = store.row("music/keep.flac").unwrap();
        assert_eq!(
            row.deep_outcome,
            Some(DeepFidelityOutcome::MixedSources),
            "deep outcome preserved"
        );
        assert_eq!(row.finding_mask, 1 << 8, "the combined mask is recomputed");

        // A changed stamp clears the deep fields.
        let (analyzer2, _analyze_calls2) =
            FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps2, _stamp_calls2) = FakeStamps::ok(300, 400);
        let store2 = FakeStore::default();
        store2.seed(deep_row(
            "music/change.flac",
            100,
            200,
            DeepFidelityOutcome::MixedSources,
            DEEP_FIDELITY_VERSION,
        ));
        let (scanner2, _calls2) =
            FakeScanner::always(Ok(deep_result(DeepFidelityOutcome::Consistent)));
        let pass2 = wired_deep(
            analyzer2,
            stamps2,
            library_wide_of(&["music/change.flac"]),
            store2.clone(),
            scanner2,
        );

        let report2 = run_deep_wide(&pass2, true, false);

        assert_eq!(report2.analyzed, 1);
        let row2 = store2.row("music/change.flac").unwrap();
        assert_eq!(
            row2.deep_outcome, None,
            "a stamp change clears the deep outcome"
        );
        assert_eq!(row2.deep_version, None);
        assert_eq!(row2.finding_mask, 0);
    }

    #[test]
    fn deep_phase_yields_to_a_targeted_track_at_a_work_unit_boundary() {
        let (analyzer, _analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(100, 200);
        let store = FakeStore::default();
        store.seed(ready_lossless_row("music/a.flac", 100, 200));
        let (scanner, _scan_calls) =
            FakeScanner::always(Ok(deep_result(DeepFidelityOutcome::Consistent)));
        let pass = wired_deep(
            analyzer,
            stamps,
            library_wide_of(&["music/a.flac"]),
            store.clone(),
            scanner,
        );
        let targeted_runs = Arc::new(AtomicUsize::new(0));
        let targeted_runs_for_boundary = Arc::clone(&targeted_runs);
        let boundary_calls = Arc::new(AtomicUsize::new(0));
        let boundary_calls_for_boundary = Arc::clone(&boundary_calls);
        let ran_targeted = Arc::new(AtomicBool::new(false));
        let ran_targeted_for_boundary = Arc::clone(&ran_targeted);
        let cancel = CancelToken::new();
        let budget = serial_budget();

        let report = pass.run_with_boundary(
            &FidelityCommand::LibraryWide {
                force: false,
                deep_verify: true,
            },
            &cancel,
            &budget,
            &mut |_, _| {},
            &mut |pass, pause| {
                // Run one targeted Track command at the first boundary, exactly
                // like the service's boundary hook does. The boundary fires
                // once per phase (the fast phase's empty run and the deep
                // phase's run), so the guard runs exactly one targeted command.
                boundary_calls_for_boundary.fetch_add(1, Ordering::SeqCst);
                if !ran_targeted_for_boundary.swap(true, Ordering::SeqCst) {
                    targeted_runs_for_boundary.fetch_add(1, Ordering::SeqCst);
                    pause.pause();
                    let token = cancel.child();
                    pass.run_track_interactive(
                        &TrackId("music/a.flac".to_string()),
                        &token,
                        &budget,
                    );
                    pause.resume();
                }
            },
        );

        assert_eq!(
            targeted_runs.load(Ordering::SeqCst),
            1,
            "the boundary ran one targeted command"
        );
        assert!(
            boundary_calls.load(Ordering::SeqCst) >= 1,
            "the boundary fired at work-unit boundaries"
        );
        assert_eq!(report.deep_analyzed, 1);
    }

    #[test]
    fn deep_phase_counts_are_reported() {
        let (analyzer, _analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(100, 200);
        let store = FakeStore::default();
        store.seed(ready_lossless_row("music/a.flac", 100, 200));
        store.seed(ready_lossless_row("music/b.flac", 100, 200));
        let (scanner, _calls) = FakeScanner::per_path(|path| {
            if path.ends_with("a.flac") {
                Ok(deep_result(DeepFidelityOutcome::LikelyTranscode))
            } else {
                Err(LibraryError::Fidelity(
                    "music/b.flac: could not open the file".to_string(),
                ))
            }
        });
        let pass = wired_deep(
            analyzer,
            stamps,
            library_wide_of(&["music/a.flac", "music/b.flac"]),
            store.clone(),
            scanner,
        );

        let report = run_deep_wide(&pass, false, true);

        assert_eq!(report.deep_analyzed, 1);
        assert_eq!(report.deep_failed, 1);
        assert_eq!(report.deep_skipped, 0);
        assert!(report.first_failure.is_some());
    }

    #[test]
    fn deep_phase_progress_reports_deep_work() {
        let (analyzer, _analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(100, 200);
        let store = FakeStore::default();
        // Both fast rows are fresh, so the fast phase has zero targets; the
        // deep phase still plans them and reports its own work list.
        store.seed(ready_lossless_row("music/a.flac", 100, 200));
        store.seed(ready_lossless_row("music/b.flac", 100, 200));
        let (scanner, _calls) =
            FakeScanner::always(Ok(deep_result(DeepFidelityOutcome::Consistent)));
        let pass = wired_deep(
            analyzer,
            stamps,
            library_wide_of(&["music/a.flac", "music/b.flac"]),
            store.clone(),
            scanner,
        );
        let progress: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

        let report = pass.run(
            &FidelityCommand::LibraryWide {
                force: false,
                deep_verify: true,
            },
            &CancelToken::new(),
            &serial_budget(),
            &mut |done, total| progress.lock().unwrap().push((done, total)),
        );

        assert_eq!(report.deep_analyzed, 2);
        assert_eq!(
            *progress.lock().unwrap(),
            [(0, 0), (0, 2), (1, 2), (2, 2)],
            "the fast phase reports no work, then the deep phase reports its own (done, total)"
        );
    }

    #[test]
    fn a_targeted_track_command_never_runs_the_deep_scanner() {
        let (analyzer, _analyze_calls) = FakeAnalyzer::always(Ok(analysis(FidelityStatus::Ready)));
        let (stamps, _stamp_calls) = FakeStamps::ok(100, 200);
        let store = FakeStore::default();
        store.seed(ready_lossless_row("music/a.flac", 100, 200));
        let (scanner, scan_calls) =
            FakeScanner::always(Ok(deep_result(DeepFidelityOutcome::LikelyTranscode)));
        let pass = wired_deep(
            analyzer,
            stamps,
            library_of(&["music/a.flac"]),
            store.clone(),
            scanner,
        );

        let report = run_track(&pass, "music/a.flac");

        assert_eq!(report.analyzed, 1);
        assert!(
            scan_calls.lock().unwrap().is_empty(),
            "targeted commands never deep-scan"
        );
        assert_eq!(report.deep_analyzed, 0);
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
