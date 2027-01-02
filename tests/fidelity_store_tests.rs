//! Fidelity Pass tests that need a real SQLite store.
//!
//! Moved out of `crates/riff-backend/src/app/fidelity_service.rs`'s
//! `#[cfg(test)]` module so no backend source file names `riff-infra`: the
//! Composition Root (`composition.rs`) is the one place that may name the
//! adapter crate, and the app layer's own tests construct no adapters. These
//! tests exercise the real `SqliteStore` through the production
//! `FidelityPassService` seam — the generation-isolation contract cannot be
//! shown against a stub, because the stub's generation handle is its own.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::unbounded;

use riff_backend::app::fidelity_service::{
    FidelityPassService, FidelityService, FidelityServicePorts,
};
use riff_backend::app::pass_service::PassServiceLevers;
use riff_infra::store::SqliteStore;
use riff_library::app::errors::LibraryError;
use riff_library::app::fidelity::FIDELITY_ANALYSIS_VERSION;
use riff_library::app::fidelity_pass::{FidelityCommand, FidelityReport};
use riff_library::app::traits::{
    FidelityAnalyzer, FidelitySourceStamps, SourceStamp, TrackAnalysis,
};
use riff_load_balancer::app::cancel_token::CancelToken;
use riff_load_balancer::app::work_budget::{LoadProfile, WorkBudget};
use riff_persistence::fidelity::{AudioCodec, FidelityFacts, FidelityStatus, IntegrityOutcome};
use riff_persistence::store::{
    FidelityStamp, FidelityStore, LibraryMutationStore, LibraryQueryStore, StoreChanged,
};
use riff_persistence::track::{Track, TrackId, TrackMetadata};

/// Fixed source stamps: every Track reads as unchanged, len 100, mtime 200.
struct FixedStamps;

impl FidelitySourceStamps for FixedStamps {
    fn stamp(&self, _path: &std::path::Path) -> Result<SourceStamp, LibraryError> {
        Ok(SourceStamp {
            len: 100,
            mtime_nanos: 200,
        })
    }
}

/// An immediate analyzer: records every call and returns Ready.
struct ImmediateAnalyzer {
    calls: Arc<Mutex<Vec<String>>>,
}

impl ImmediateAnalyzer {
    fn new() -> (Self, Arc<Mutex<Vec<String>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                calls: Arc::clone(&calls),
            },
            calls,
        )
    }
}

impl FidelityAnalyzer for ImmediateAnalyzer {
    fn analyze_track(&self, path: &std::path::Path) -> Result<TrackAnalysis, LibraryError> {
        self.calls
            .lock()
            .unwrap()
            .push(path.to_string_lossy().into_owned());
        Ok(ready_analysis())
    }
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

fn ready_analysis() -> TrackAnalysis {
    TrackAnalysis {
        status: FidelityStatus::Ready,
        facts: facts(),
    }
}

fn wait_report(service: &FidelityPassService) -> FidelityReport {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(report) = service.poll() {
            return report;
        }
        assert!(Instant::now() < deadline, "the command never settled");
        thread::sleep(Duration::from_millis(2));
    }
}

/// A real SQLite library pass writes its rows and bumps only the Fidelity
/// generation — the one store-side fact a stubbed fidelity store cannot show.
#[test]
fn a_real_sqlite_library_pass_writes_rows_and_bumps_only_the_fidelity_generation() {
    let dir = tempfile::tempdir().expect("temp dir");
    let db_path = dir.path().join("riff.sqlite3");
    let (changes_tx, changes_rx) = unbounded();
    let mut store = SqliteStore::open_and_migrate(&db_path, changes_tx).expect("store opens");
    let track_id = TrackId("music/a.flac".to_string());
    let track = Track::fresh_scan(
        track_id.clone(),
        PathBuf::from("music/a.flac"),
        TrackMetadata::default(),
        None,
        None,
        None,
        None,
    );
    store
        .apply_scan_batch(std::slice::from_ref(&track))
        .expect("seed track");
    while changes_rx.try_recv().is_ok() {}

    let library_generation = store.library_generation();
    let fidelity_generation = store.fidelity_generation();
    let library_before = library_generation.current();
    let fidelity_before = fidelity_generation.current();

    let stop = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(Mutex::new((0, 0)));
    let (analyzer, _calls) = ImmediateAnalyzer::new();
    let (service, worker) = FidelityPassService::new(
        FidelityServicePorts {
            analyzer: Box::new(analyzer),
            source_stamps: Box::new(FixedStamps),
            queries: Box::new(store.clone()),
            fidelity_store: Box::new(store.clone()),
            root_availability: Arc::new(riff_library::test_support::AlwaysAvailable),
            work_budget: WorkBudget::with_cores(LoadProfile::Light, 1),

            deep_scanner: None,
        },
        PassServiceLevers::new(Arc::clone(&stop), progress, CancelToken::new()),
    );
    let handle: JoinHandle<()> = thread::spawn(move || worker.run());
    service.submit(FidelityCommand::LibraryWide {
        force: false,
        deep_verify: false,
    });
    let report = wait_report(&service);
    stop.store(true, Ordering::Relaxed);
    handle.join().expect("worker joins");

    assert_eq!(report.analyzed, 1);
    assert_eq!(report.skipped, 0);
    assert_eq!(report.failed, 0);
    let row = store
        .track_fidelity(&track_id)
        .expect("read works")
        .expect("row written");
    assert_eq!(row.status, FidelityStatus::Ready);
    assert_eq!(row.source_len, 100);
    assert_eq!(row.source_mtime_nanos, 200);
    let stamps = store
        .fidelity_stamps(FIDELITY_ANALYSIS_VERSION)
        .expect("stamps read");
    assert_eq!(
        stamps.get(&track_id),
        Some(&FidelityStamp {
            analysis_version: FIDELITY_ANALYSIS_VERSION,
            source_len: 100,
            source_mtime_nanos: 200,
            status: FidelityStatus::Ready,
            codec_lossless: true,
            deep_outcome: None,
            deep_version: None,
            deep_scanned_at_nanos: None,
        })
    );
    assert_eq!(
        library_generation.current(),
        library_before,
        "a Fidelity write never bumps the Library generation"
    );
    assert_eq!(
        fidelity_generation.current(),
        fidelity_before + 1,
        "the committed batch bumps the Fidelity generation once"
    );
    let changes: Vec<StoreChanged> = std::iter::from_fn(|| changes_rx.try_recv().ok()).collect();
    assert!(
        changes
            .iter()
            .any(|change| matches!(change, StoreChanged::Fidelity(_))),
        "a Fidelity change notice lands: {changes:?}"
    );
    assert!(
        !changes
            .iter()
            .any(|change| matches!(change, StoreChanged::Library(_))),
        "no Library change notice lands: {changes:?}"
    );
}
