//! The targeted Fidelity Pass: turn one Track into one stored Fidelity
//! Passport.
//!
//! `FidelityCommand::Track(id)` always analyzes that Track and overwrites its
//! row; it never skips based on freshness. A successful decode stores a
//! `Ready` or `Silent` row at [`FIDELITY_ANALYSIS_VERSION`] with the file's
//! source stamp and the clock timestamp. A decode failure or a source-stamp
//! failure stores a `Failed` row with no facts and the reason; a stamp failure
//! uses zero length and mtime so a vanished file is retried next time. A
//! missing Track writes no row and reports [`MISSING_TRACK_REASON`]. A store
//! failure reports the error and leaves no partial row.
//!
//! The worker that drives [`FidelityPass::run`] lives above this seam in
//! `riff-backend`; this crate owns only the command, the report, and the
//! rule set over the ports it consumes.

use crate::app::fidelity::FIDELITY_ANALYSIS_VERSION;
use crate::app::traits::{FidelityAnalyzer, FidelitySourceStamps};
use riff_persistence::fidelity::{FidelityStatus, TrackFidelity};
use riff_persistence::store::{FidelityStore, LibraryQueryStore};
use riff_persistence::track::TrackId;
use std::time::{SystemTime, UNIX_EPOCH};

/// The reason reported when the requested Track is no longer in the Library.
const MISSING_TRACK_REASON: &str = "Track is no longer in the Library";

/// One command the targeted Fidelity Pass handles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FidelityCommand {
    /// Analyze this Track and overwrite its Fidelity Passport row.
    Track(TrackId),
}

/// The settled outcome of one targeted Fidelity Pass command.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FidelityReport {
    /// Tracks whose analysis produced a stored `Ready` or `Silent` row.
    pub analyzed: usize,
    /// Tracks whose analysis produced a stored `Failed` row.
    pub failed: usize,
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
    analyzer: Box<dyn FidelityAnalyzer>,
    source_stamps: Box<dyn FidelitySourceStamps>,
    queries: Box<dyn LibraryQueryStore + Send>,
    fidelity_store: Box<dyn FidelityStore>,
}

impl FidelityPass {
    /// Wire one targeted pass over the analyzer, the source-stamp reader, the
    /// Library query port, and the Fidelity store.
    pub fn new(
        analyzer: Box<dyn FidelityAnalyzer>,
        source_stamps: Box<dyn FidelitySourceStamps>,
        queries: Box<dyn LibraryQueryStore + Send>,
        fidelity_store: Box<dyn FidelityStore>,
    ) -> Self {
        Self {
            analyzer,
            source_stamps,
            queries,
            fidelity_store,
        }
    }

    /// Run one targeted command to completion and report its outcome.
    pub fn run(&self, command: &FidelityCommand) -> FidelityReport {
        let mut report = FidelityReport::default();
        match command {
            FidelityCommand::Track(id) => self.run_track(id, &mut report),
        }
        report
    }

    /// Analyze one Track, overwrite its Passport row, and count the outcome.
    fn run_track(&self, id: &TrackId, report: &mut FidelityReport) {
        let track = match self.queries.get_track(id) {
            Ok(Some(track)) => track,
            Ok(None) => {
                report.record_failure(MISSING_TRACK_REASON.to_string());
                return;
            }
            Err(error) => {
                report.record_failure(error.to_string());
                return;
            }
        };
        let path = track.file_path.as_path();
        let stamp = match self.source_stamps.stamp(path) {
            Ok(stamp) => stamp,
            Err(error) => {
                let reason = error.to_string();
                self.write_failed_row(id, 0, 0, reason, report);
                return;
            }
        };
        match self.analyzer.analyze_track(path) {
            Ok(analysis) => {
                debug_assert!(
                    matches!(
                        analysis.status,
                        FidelityStatus::Ready | FidelityStatus::Silent
                    ),
                    "the analyzer returns only Ready or Silent"
                );
                let row = TrackFidelity {
                    path: id.clone(),
                    analysis_version: FIDELITY_ANALYSIS_VERSION,
                    source_len: stamp.len,
                    source_mtime_nanos: stamp.mtime_nanos,
                    status: analysis.status,
                    error: None,
                    facts: Some(analysis.facts),
                    computed_at_nanos: now_nanos(),
                };
                match self
                    .fidelity_store
                    .upsert_fidelity_batch(std::slice::from_ref(&row))
                {
                    Ok(()) => report.analyzed += 1,
                    Err(error) => report.record_failure(error.to_string()),
                }
            }
            Err(error) => {
                let reason = error.to_string();
                self.write_failed_row(id, stamp.len, stamp.mtime_nanos, reason, report);
            }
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
        let row = TrackFidelity {
            path: id.clone(),
            analysis_version: FIDELITY_ANALYSIS_VERSION,
            source_len,
            source_mtime_nanos,
            status: FidelityStatus::Failed,
            error: Some(reason.clone()),
            facts: None,
            computed_at_nanos: now_nanos(),
        };
        match self
            .fidelity_store
            .upsert_fidelity_batch(std::slice::from_ref(&row))
        {
            Ok(()) => {
                report.failed += 1;
                report.record_failure(reason);
            }
            Err(error) => report.record_failure(error.to_string()),
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::errors::LibraryError;
    use crate::app::traits::{SourceStamp, TrackAnalysis};
    use riff_persistence::errors::StoreError;
    use riff_persistence::fidelity::{AudioCodec, FidelityFacts, IntegrityOutcome, TrackFidelity};
    use riff_persistence::store::{FidelityCoverage, StoreGeneration};
    use riff_persistence::test_support::StubLibraryQueryStore;
    use riff_persistence::track::{Track, TrackMetadata};
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    type AnalyzeResult = Result<TrackAnalysis, LibraryError>;
    type StampFn = Box<dyn Fn(&Path) -> Result<SourceStamp, LibraryError> + Send + Sync>;

    struct FakeAnalyzer {
        calls: Arc<Mutex<Vec<PathBuf>>>,
        run: Box<dyn Fn(&Path) -> AnalyzeResult + Send + Sync>,
    }

    impl FakeAnalyzer {
        fn always(result: AnalyzeResult) -> (Self, Arc<Mutex<Vec<PathBuf>>>) {
            let calls = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    calls: Arc::clone(&calls),
                    run: Box::new(move |_| result.clone()),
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
            let calls = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    calls: Arc::clone(&calls),
                    stamp: Box::new(move |_| Ok(SourceStamp { len, mtime_nanos })),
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
        rows: Arc<Mutex<HashMap<String, TrackFidelity>>>,
        batches: Arc<Mutex<Vec<Vec<TrackFidelity>>>>,
        fail: Option<String>,
    }

    impl FakeStore {
        fn failing(reason: &str) -> Self {
            Self {
                fail: Some(reason.to_string()),
                ..Self::default()
            }
        }

        fn row(&self, path: &str) -> Option<TrackFidelity> {
            self.rows.lock().unwrap().get(path).cloned()
        }

        fn batches(&self) -> Vec<Vec<TrackFidelity>> {
            self.batches.lock().unwrap().clone()
        }
    }

    impl FidelityStore for FakeStore {
        fn upsert_fidelity_batch(&self, rows: &[TrackFidelity]) -> Result<(), StoreError> {
            if let Some(reason) = &self.fail {
                return Err(StoreError::InvalidOperation(reason.clone()));
            }
            self.batches.lock().unwrap().push(rows.to_vec());
            let mut stored = self.rows.lock().unwrap();
            for row in rows {
                stored.insert(row.path.0.clone(), row.clone());
            }
            Ok(())
        }

        fn track_fidelity(&self, id: &TrackId) -> Result<Option<TrackFidelity>, StoreError> {
            Ok(self.rows.lock().unwrap().get(&id.0).cloned())
        }

        fn fidelity_coverage(&self, analysis_version: u32) -> Result<FidelityCoverage, StoreError> {
            let rows = self.rows.lock().unwrap();
            let mut coverage = FidelityCoverage {
                total: rows.len(),
                ..FidelityCoverage::default()
            };
            for row in rows.values() {
                if row.analysis_version != analysis_version {
                    continue;
                }
                match row.status {
                    FidelityStatus::Ready => coverage.ready += 1,
                    FidelityStatus::Silent => coverage.silent += 1,
                    FidelityStatus::Failed => coverage.failed += 1,
                }
            }
            coverage.unanalyzed =
                coverage.total - coverage.ready - coverage.silent - coverage.failed;
            Ok(coverage)
        }

        fn fidelity_generation(&self) -> StoreGeneration {
            StoreGeneration::new()
        }
    }

    fn track(id: &str) -> Track {
        Track::fresh_scan(
            TrackId(id.to_string()),
            PathBuf::from(id),
            TrackMetadata::default(),
            None,
            None,
            None,
            None,
        )
    }

    fn library_of(ids: &[&str]) -> StubLibraryQueryStore {
        let ids: Vec<String> = ids.iter().map(|id| (*id).to_string()).collect();
        StubLibraryQueryStore::new(move |id| {
            ids.iter().any(|known| known == &id.0).then(|| track(&id.0))
        })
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

    fn wired(
        analyzer: FakeAnalyzer,
        stamps: FakeStamps,
        library: StubLibraryQueryStore,
        store: FakeStore,
    ) -> FidelityPass {
        FidelityPass::new(
            Box::new(analyzer),
            Box::new(stamps),
            Box::new(library),
            Box::new(store),
        )
    }

    fn run_track(pass: &FidelityPass, id: &str) -> FidelityReport {
        pass.run(&FidelityCommand::Track(TrackId(id.to_string())))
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
        };
        let store = FakeStore::default();
        store
            .rows
            .lock()
            .unwrap()
            .insert("music/a.flac".to_string(), existing);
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
        assert_eq!(
            row.error.as_deref(),
            Some("Fidelity error: music/a.flac: decode failed")
        );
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
}
