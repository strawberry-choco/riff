//! Cross-pass integration proof for the shared background-load coordination:
//! ReplayGain, Fidelity, and Fingerprint passes run together over one
//! `WorkBudget` and one root `CancelToken` tree, keep per-service progress and
//! ordered durable batches, stop at safe boundaries when cancelled, and join
//! cleanly on shutdown without a stuck permit wait.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};

use riff_backend::app::fidelity_service::{
    FidelityPassService, FidelityService, FidelityServicePorts,
};
use riff_backend::app::fingerprint_service::{
    FingerprintCommand, FingerprintService, FingerprintServicePorts, Fingerprints,
};
use riff_backend::app::pass_service::{PassService, PassServiceLevers, PassServicePorts, Passes};
use riff_library::app::errors::LibraryError;
use riff_library::app::fidelity_pass::{FidelityCommand, FidelityReport};
use riff_library::app::fingerprint_pass::FingerprintPassReport;
use riff_library::app::replaygain_pass::{PassCommand, PassReport};
use riff_library::app::traits::{
    AudioFingerprinter, FidelityAnalyzer, FidelitySourceStamps, FingerprintOutcome,
    LoudnessAnalyzer, SourceStamp, TrackAnalysis, TrackFingerprint, TrackLoudness,
};
use riff_library::test_support::{AlwaysAvailable, track};
use riff_load_balancer::app::cancel_token::CancelToken;
use riff_load_balancer::app::work_budget::{LoadProfile, WorkBudget};
use riff_load_balancer::domain::load::LoadSample;
use riff_persistence::errors::StoreError;
use riff_persistence::fidelity::{
    AudioCodec, FidelityFacts, FidelityStatus, FlaggedTrack, IntegrityOutcome, TrackFidelity,
};
use riff_persistence::fingerprint::{
    FingerprintMutationStore, FingerprintStatus, FingerprintWrite,
};
use riff_persistence::path_identity::PathIdentityPolicy;
use riff_persistence::playlist::PlaylistId;
use riff_persistence::store::{
    FidelityCoverage, FidelityStamp, FidelityStore, FullScanSummary, LibraryMutationStore,
    SmartPlaylistTree, StoreGeneration, TagEditCommit,
};
use riff_persistence::tag_edit::{ReplayGainTags, TagEdit};
use riff_persistence::test_support::{
    StubFingerprintQueryStore, StubLibraryQueryStore, StubStoreMaintenance,
};
use riff_persistence::track::{Track, TrackId};

const TEST_VERSION: u32 = 7;
const WAIT: Duration = Duration::from_secs(5);
const SHUTDOWN_WAIT: Duration = Duration::from_secs(5);

/// A gate that blocks one chosen Track path inside an analyzer or
/// fingerprinter until the test opens it. Calls for every other path pass
/// straight through, so the gate holds exactly one permit per service.
struct PathGate {
    blocked: Option<String>,
    entered: Sender<String>,
    open: Mutex<bool>,
    changed: Condvar,
}

/// The test half of a [`PathGate`]: the paths that reached the gate.
type GateProbe = (Arc<PathGate>, Receiver<String>);

fn path_gate(blocked: Option<&Path>) -> GateProbe {
    let (entered, entered_rx) = unbounded();
    (
        Arc::new(PathGate {
            blocked: blocked.map(|path| path.to_string_lossy().into_owned()),
            entered,
            open: Mutex::new(false),
            changed: Condvar::new(),
        }),
        entered_rx,
    )
}

impl PathGate {
    fn arrive(&self, path: &Path) {
        let Some(blocked) = &self.blocked else {
            return;
        };
        if path.to_string_lossy() != blocked.as_str() {
            return;
        }
        let _ = self.entered.send(blocked.clone());
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.changed.wait(open).unwrap();
        }
    }

    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.changed.notify_all();
    }
}

fn wait_entered(entered: &Receiver<String>, expected: &Path, what: &str) {
    let expected = expected.to_string_lossy().into_owned();
    let deadline = Instant::now() + WAIT;
    loop {
        match entered.recv_timeout(Duration::from_millis(20)) {
            Ok(path) if path == expected => return,
            Ok(path) => {
                assert!(
                    Instant::now() < deadline,
                    "{what} entered `{path}` instead of `{expected}`"
                );
            }
            Err(RecvTimeoutError::Timeout) => {
                assert!(
                    Instant::now() < deadline,
                    "never observed {what} enter the gated work unit"
                );
            }
            Err(RecvTimeoutError::Disconnected) => panic!("{what} gate disconnected"),
        }
    }
}

/// A counting loudness analyzer with an optional one-path gate.
struct GatedLoudness {
    gate: Arc<PathGate>,
    calls: Arc<AtomicUsize>,
}

impl LoudnessAnalyzer for GatedLoudness {
    fn measure_track(&self, path: &Path) -> Result<TrackLoudness, LibraryError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.gate.arrive(path);
        Ok(TrackLoudness {
            track_gain_db: -6.0,
            track_peak: 0.5,
        })
    }
}

/// A counting Fidelity analyzer with an optional one-path gate.
struct GatedFidelity {
    gate: Arc<PathGate>,
    calls: Arc<AtomicUsize>,
}

impl FidelityAnalyzer for GatedFidelity {
    fn analyze_track(&self, path: &Path) -> Result<TrackAnalysis, LibraryError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.gate.arrive(path);
        Ok(TrackAnalysis {
            status: FidelityStatus::Ready,
            facts: clean_facts(),
        })
    }
}

/// A clean set of measured facts: no finding rule fires, so `flagged == 0`.
fn clean_facts() -> FidelityFacts {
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

/// A counting fingerprinter with an optional one-path gate.
struct GatedFingerprinter {
    gate: Arc<PathGate>,
    calls: Arc<AtomicUsize>,
}

impl AudioFingerprinter for GatedFingerprinter {
    fn fingerprint_track(&self, path: &Path) -> Result<FingerprintOutcome, LibraryError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.gate.arrive(path);
        Ok(FingerprintOutcome::Ready(TrackFingerprint {
            raw: vec![1, 2, 3],
            compressed: vec![1, 2, 3],
            duration: Duration::from_secs(15),
            algorithm_version: TEST_VERSION,
        }))
    }

    fn compress_fingerprint(&self, raw: &[u32]) -> Result<Vec<u8>, LibraryError> {
        Ok(raw
            .iter()
            .map(|value| u8::try_from(*value).unwrap_or(0))
            .collect())
    }

    fn decompress_fingerprint(&self, compressed: &[u8]) -> Result<Vec<u32>, LibraryError> {
        Ok(compressed.iter().map(|value| u32::from(*value)).collect())
    }
}

/// The Fidelity source stamps: every Track is always new, so every Track is
/// selected for a library-wide pass.
struct FixedStamps;

impl FidelitySourceStamps for FixedStamps {
    fn stamp(&self, _path: &Path) -> Result<SourceStamp, LibraryError> {
        Ok(SourceStamp {
            len: 100,
            mtime_nanos: 200,
        })
    }
}

/// Records each `ReplayGain` durable batch in commit order.
#[derive(Default)]
struct RecordingLibraryMutations {
    batches: Vec<Vec<Track>>,
}

impl LibraryMutationStore for RecordingLibraryMutations {
    fn apply_scan_batch(&mut self, _tracks: &[Track]) -> Result<usize, StoreError> {
        Ok(0)
    }

    fn record_track_played(
        &mut self,
        _id: &TrackId,
        _played_at: SystemTime,
    ) -> Result<bool, StoreError> {
        Ok(false)
    }

    fn set_track_favorite(&mut self, _id: &TrackId, _favorite: bool) -> Result<bool, StoreError> {
        Ok(false)
    }

    fn apply_tag_edit(
        &mut self,
        _id: &TrackId,
        _edit: &TagEdit,
        _replaygain: &ReplayGainTags,
    ) -> Result<TagEditCommit, StoreError> {
        Ok(TagEditCommit::Unchanged)
    }

    fn apply_replaygain_batch(&mut self, tracks: &[Track]) -> Result<usize, StoreError> {
        self.batches.push(tracks.to_vec());
        Ok(tracks.len())
    }

    fn recompute_track_path_keys(
        &mut self,
        _policy: PathIdentityPolicy,
    ) -> Result<usize, StoreError> {
        Ok(0)
    }

    fn rebuild_track_path_keys(&mut self) -> Result<usize, StoreError> {
        Ok(0)
    }

    fn remove_library_path(&mut self, _root: &Path) -> Result<usize, StoreError> {
        Ok(0)
    }

    fn clear_library(&mut self) -> Result<usize, StoreError> {
        Ok(0)
    }

    fn record_full_scan_completed(&mut self, _summary: FullScanSummary) -> Result<(), StoreError> {
        Ok(())
    }

    fn stamp_metadata_version(&mut self, _version: u32) -> Result<(), StoreError> {
        Ok(())
    }

    fn save_smart_playlist(
        &mut self,
        _id: Option<&PlaylistId>,
        _name: &str,
        _tree: &SmartPlaylistTree,
    ) -> Result<PlaylistId, StoreError> {
        Ok(PlaylistId(String::new()))
    }

    fn rename_smart_playlist(
        &mut self,
        _id: &PlaylistId,
        _new_name: &str,
    ) -> Result<bool, StoreError> {
        Ok(false)
    }

    fn delete_smart_playlist(&mut self, _id: &PlaylistId) -> Result<bool, StoreError> {
        Ok(false)
    }

    fn duplicate_smart_playlist(
        &mut self,
        _id: &PlaylistId,
    ) -> Result<Option<PlaylistId>, StoreError> {
        Ok(None)
    }
}

/// Records each Fidelity durable batch in commit order.
struct RecordingFidelityStore {
    batches: Arc<Mutex<Vec<Vec<TrackFidelity>>>>,
    generation: StoreGeneration,
}

impl FidelityStore for RecordingFidelityStore {
    fn upsert_fidelity_batch(&self, rows: &[TrackFidelity]) -> Result<(), StoreError> {
        if !rows.is_empty() {
            self.batches.lock().unwrap().push(rows.to_vec());
            self.generation.bump();
        }
        Ok(())
    }

    fn track_fidelity(&self, _id: &TrackId) -> Result<Option<TrackFidelity>, StoreError> {
        Ok(None)
    }

    fn fidelity_coverage(&self, _analysis_version: u32) -> Result<FidelityCoverage, StoreError> {
        Ok(FidelityCoverage::default())
    }

    fn fidelity_stamps(
        &self,
        _analysis_version: u32,
    ) -> Result<HashMap<TrackId, FidelityStamp>, StoreError> {
        Ok(HashMap::new())
    }

    fn flagged_rows(&self, _analysis_version: u32) -> Result<Vec<FlaggedTrack>, StoreError> {
        Ok(Vec::new())
    }

    fn fidelity_generation(&self) -> StoreGeneration {
        self.generation.clone()
    }
}

/// Records each Fingerprint durable batch in commit order.
#[derive(Default)]
struct RecordingFingerprintMutations {
    batches: Vec<Vec<FingerprintWrite>>,
}

impl FingerprintMutationStore for RecordingFingerprintMutations {
    fn apply_fingerprint_batch(
        &mut self,
        writes: &[FingerprintWrite],
    ) -> Result<usize, StoreError> {
        if !writes.is_empty() {
            self.batches.push(writes.to_vec());
        }
        Ok(writes.len())
    }

    fn apply_match_batch(
        &mut self,
        _edges: &[riff_persistence::fingerprint::DuplicateEdge],
        _matched_paths: &[TrackId],
    ) -> Result<usize, StoreError> {
        Ok(0)
    }

    fn clear_under(&mut self, _root: &Path) -> Result<usize, StoreError> {
        Ok(0)
    }
}

/// A worker thread plus the cells that control and observe it.
struct Worker {
    stop: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
    handle: Option<JoinHandle<()>>,
}

impl Worker {
    fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn lock_progress(cell: &Arc<Mutex<(usize, usize)>>) -> (usize, usize) {
    *cell.lock().unwrap()
}

fn spawn_replaygain(
    budget: &WorkBudget,
    root: &CancelToken,
    paths: &[PathBuf],
    gate: Arc<PathGate>,
    calls: Arc<AtomicUsize>,
    mutations: Arc<Mutex<RecordingLibraryMutations>>,
) -> (PassService, Worker) {
    let stop = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(Mutex::new((0, 0)));
    let (service, worker) = PassService::new(
        PassServicePorts {
            analyzer: Box::new(GatedLoudness { gate, calls }),
            queries: Box::new(library_of(paths)),
            mutations: Box::new(mutations),
            root_availability: Arc::new(AlwaysAvailable),
            work_budget: budget.clone(),
        },
        PassServiceLevers::new(Arc::clone(&stop), Arc::clone(&progress), root.child()),
    );
    let handle = thread::spawn(move || worker.run());
    (
        service,
        Worker {
            stop,
            progress,
            handle: Some(handle),
        },
    )
}

fn spawn_fidelity(
    budget: &WorkBudget,
    root: &CancelToken,
    paths: &[PathBuf],
    gate: Arc<PathGate>,
    calls: Arc<AtomicUsize>,
    fidelity_store: RecordingFidelityStore,
) -> (FidelityPassService, Worker) {
    let stop = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(Mutex::new((0, 0)));
    let (service, worker) = FidelityPassService::new(
        FidelityServicePorts {
            analyzer: Box::new(GatedFidelity { gate, calls }),
            source_stamps: Box::new(FixedStamps),
            queries: Box::new(library_of(paths)),
            fidelity_store: Box::new(fidelity_store),
            root_availability: Arc::new(AlwaysAvailable),
            work_budget: budget.clone(),

            deep_scanner: None,
        },
        PassServiceLevers::new(Arc::clone(&stop), Arc::clone(&progress), root.child()),
    );
    let handle = thread::spawn(move || worker.run());
    (
        service,
        Worker {
            stop,
            progress,
            handle: Some(handle),
        },
    )
}

fn spawn_fingerprint(
    budget: &WorkBudget,
    root: &CancelToken,
    paths: &[PathBuf],
    gate: Arc<PathGate>,
    calls: Arc<AtomicUsize>,
    mutations: Arc<Mutex<RecordingFingerprintMutations>>,
) -> (FingerprintService, Worker) {
    let stop = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(Mutex::new((0, 0)));
    let (service, worker) = FingerprintService::new(
        FingerprintServicePorts {
            fingerprinter: Box::new(GatedFingerprinter { gate, calls }),
            queries: Box::new(library_of(paths)),
            fingerprint_queries: Box::new(StubFingerprintQueryStore::empty()),
            fingerprint_mutations: Box::new(mutations),
            maintenance: Box::new(StubStoreMaintenance),
            algorithm_version: TEST_VERSION,
            budget: budget.clone(),
            root_availability: Arc::new(AlwaysAvailable),
        },
        PassServiceLevers::new(Arc::clone(&stop), Arc::clone(&progress), root.child()),
    );
    let handle = thread::spawn(move || worker.run());
    (
        service,
        Worker {
            stop,
            progress,
            handle: Some(handle),
        },
    )
}

fn library_of(paths: &[PathBuf]) -> StubLibraryQueryStore {
    let tracks: Vec<Track> = paths
        .iter()
        .map(|path| track(&path.to_string_lossy()))
        .collect();
    let ids: Vec<TrackId> = paths
        .iter()
        .map(|path| TrackId(path.to_string_lossy().into_owned()))
        .collect();
    let lookup = tracks.clone();
    StubLibraryQueryStore::new(move |id| lookup.iter().find(|track| track.id == *id).cloned())
        .with_all_track_ids(move || ids.clone())
}

fn make_track_files(dir: &tempfile::TempDir, count: usize) -> Vec<PathBuf> {
    let music = dir.path().join("music");
    fs::create_dir_all(&music).expect("create fixture directory");
    (0..count)
        .map(|index| {
            let path = music.join(format!("t{index:02}.flac"));
            fs::write(&path, [0u8; 8]).expect("write track fixture");
            path
        })
        .collect()
}

fn expected_paths(paths: &[PathBuf]) -> Vec<String> {
    paths
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

fn replaygain_batch_paths(batches: &[Vec<Track>]) -> Vec<Vec<String>> {
    batches
        .iter()
        .map(|batch| {
            batch
                .iter()
                .map(|track| track.file_path.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        })
        .collect()
}

fn fidelity_batch_paths(batches: &[Vec<TrackFidelity>]) -> Vec<Vec<String>> {
    batches
        .iter()
        .map(|batch| {
            batch
                .iter()
                .map(|row| row.path.0.clone())
                .collect::<Vec<_>>()
        })
        .collect()
}

fn fingerprint_batch_paths(batches: &[Vec<FingerprintWrite>]) -> Vec<Vec<String>> {
    batches
        .iter()
        .map(|batch| {
            batch
                .iter()
                .map(|write| write.path.0.clone())
                .collect::<Vec<_>>()
        })
        .collect()
}

fn flatten(batches: &[Vec<String>]) -> Vec<String> {
    batches.iter().flatten().cloned().collect()
}

fn wait_replaygain_report(service: &PassService) -> PassReport {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(report) = service.poll() {
            return report;
        }
        assert!(
            Instant::now() < deadline,
            "the ReplayGain pass did not settle within the bound"
        );
        thread::sleep(Duration::from_millis(2));
    }
}

fn wait_fidelity_report(service: &FidelityPassService) -> FidelityReport {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(report) = service.poll() {
            return report;
        }
        assert!(
            Instant::now() < deadline,
            "the Fidelity pass did not settle within the bound"
        );
        thread::sleep(Duration::from_millis(2));
    }
}

fn wait_fingerprint_report(service: &FingerprintService) -> FingerprintPassReport {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(report) = service.poll() {
            return report;
        }
        assert!(
            Instant::now() < deadline,
            "the Fingerprint pass did not settle within the bound"
        );
        thread::sleep(Duration::from_millis(2));
    }
}

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    loop {
        if ready() {
            return;
        }
        assert!(Instant::now() < deadline, "never observed {what}");
        thread::sleep(Duration::from_millis(2));
    }
}

/// Raise every stop lever, cancel the one root token, and join every worker
/// within `timeout`. A worker stuck in a permit wait or otherwise wedged fails
/// the join budget instead of hanging the suite.
fn shutdown_combined(root: &CancelToken, workers: &mut [Worker], timeout: Duration) {
    for worker in workers.iter() {
        worker.stop();
    }
    root.cancel();
    let handles: Vec<JoinHandle<()>> = workers
        .iter_mut()
        .filter_map(|worker| worker.handle.take())
        .collect();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let joiner = thread::spawn(move || {
        for handle in handles {
            handle.join().expect("worker joins cleanly");
        }
        let _ = done_tx.send(());
    });
    assert!(
        done_rx.recv_timeout(timeout).is_ok(),
        "a background worker did not exit within {timeout:?}; it is stuck in its permit wait \
         or stop path"
    );
    joiner.join().expect("joiner thread completes");
}

/// All three passes run together under one shared budget: with three
/// background permits each service is inside its own work unit at the same
/// time, progress stays per-service and monotonic, reports keep their
/// meanings, and each service commits ordered durable batches.
#[test]
#[allow(clippy::too_many_lines)]
fn three_passes_run_concurrently_under_one_shared_budget_and_commit_ordered_batches() {
    let dir = tempfile::tempdir().expect("temp dir");
    let all_paths = make_track_files(&dir, 12);
    let rg_paths = &all_paths[..12];
    let fid_paths = &all_paths[..11];
    let fp_paths = &all_paths[..10];

    let budget = WorkBudget::with_cores(LoadProfile::Full, 3);
    assert_eq!(budget.background_limit(), 3, "three shared permits");
    let root = CancelToken::new();

    let (rg_gate, rg_entered) = path_gate(Some(&rg_paths[0]));
    let (fid_gate, fid_entered) = path_gate(Some(&fid_paths[0]));
    let (fp_gate, fp_entered) = path_gate(Some(&fp_paths[0]));
    let rg_calls = Arc::new(AtomicUsize::new(0));
    let fid_calls = Arc::new(AtomicUsize::new(0));
    let fp_calls = Arc::new(AtomicUsize::new(0));
    let rg_recorder = Arc::new(Mutex::new(RecordingLibraryMutations::default()));
    let fid_batches = Arc::new(Mutex::new(Vec::new()));
    let fp_recorder = Arc::new(Mutex::new(RecordingFingerprintMutations::default()));

    let (rg, rg_worker) = spawn_replaygain(
        &budget,
        &root,
        rg_paths,
        Arc::clone(&rg_gate),
        Arc::clone(&rg_calls),
        Arc::clone(&rg_recorder),
    );
    let (fid, fid_worker) = spawn_fidelity(
        &budget,
        &root,
        fid_paths,
        Arc::clone(&fid_gate),
        Arc::clone(&fid_calls),
        RecordingFidelityStore {
            batches: Arc::clone(&fid_batches),
            generation: StoreGeneration::new(),
        },
    );
    let (fp, fp_worker) = spawn_fingerprint(
        &budget,
        &root,
        fp_paths,
        Arc::clone(&fp_gate),
        Arc::clone(&fp_calls),
        Arc::clone(&fp_recorder),
    );

    rg.submit(PassCommand::LibraryWide {
        track_values: true,
        album_values: false,
        force: false,
    });
    fid.submit(FidelityCommand::LibraryWide {
        force: false,
        deep_verify: false,
    });
    fp.submit(FingerprintCommand::RunPass);

    wait_entered(&rg_entered, &rg_paths[0], "the ReplayGain analyzer");
    wait_entered(&fid_entered, &fid_paths[0], "the Fidelity analyzer");
    wait_entered(&fp_entered, &fp_paths[0], "the Fingerprint extractor");

    // All three gated calls entered before any was released: each service is
    // inside its own work unit under one of the three shared permits, so the
    // passes do not exclude each other.
    assert!(
        rg.poll().is_none() && fid.poll().is_none() && fp.poll().is_none(),
        "all three passes are still inside their work unit, not finished"
    );
    assert!(rg.is_running() && fid.is_running() && fp.is_running());

    // Progress cells are per-service: each reports its own total while the
    // first work item is held.
    assert_eq!(lock_progress(&rg_worker.progress), (0, 12));
    assert_eq!(lock_progress(&fid_worker.progress), (0, 11));
    assert_eq!(lock_progress(&fp_worker.progress), (0, 10));

    rg_gate.open();
    fid_gate.open();
    fp_gate.open();

    let deadline = Instant::now() + WAIT;
    let mut rg_last = 0usize;
    let mut fid_last = 0usize;
    let mut fp_last = 0usize;
    let (mut rg_report, mut fid_report, mut fp_report) = (None, None, None);
    loop {
        for (progress, expected_total, last) in [
            (&rg_worker.progress, 12usize, &mut rg_last),
            (&fid_worker.progress, 11usize, &mut fid_last),
            (&fp_worker.progress, 10usize, &mut fp_last),
        ] {
            let (done, total) = lock_progress(progress);
            assert_eq!(
                total, expected_total,
                "each service's progress stays its own work list"
            );
            assert!(
                done >= *last && done <= expected_total,
                "progress is monotonic and bounded: {done} after {} of {expected_total}",
                *last
            );
            *last = done;
        }
        if rg_report.is_none() {
            rg_report = rg.poll();
        }
        if fid_report.is_none() {
            fid_report = fid.poll();
        }
        if fp_report.is_none() {
            fp_report = fp.poll();
        }
        if rg_report.is_some() && fid_report.is_some() && fp_report.is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "one of the three passes did not settle within the bound"
        );
        thread::sleep(Duration::from_millis(2));
    }

    assert_eq!(lock_progress(&rg_worker.progress), (12, 12));
    assert_eq!(lock_progress(&fid_worker.progress), (11, 11));
    assert_eq!(lock_progress(&fp_worker.progress), (10, 10));

    let rg_report = rg_report.expect("ReplayGain report");
    assert_eq!(rg_report.measured, 12);
    assert_eq!(rg_report.skipped, 0);
    assert_eq!(rg_report.failed, 0);
    assert_eq!(rg_report.first_failure, None);
    assert!(!rg_report.cancelled);

    let fid_report = fid_report.expect("Fidelity report");
    assert!(fid_report.library_wide);
    assert_eq!(fid_report.analyzed, 11);
    assert_eq!(fid_report.skipped, 0);
    assert_eq!(fid_report.failed, 0);
    assert_eq!(fid_report.flagged, 0);
    assert_eq!(fid_report.first_failure, None);
    assert!(!fid_report.cancelled);

    let fp_report = fp_report.expect("Fingerprint report");
    assert_eq!(fp_report.fingerprinted, 10);
    assert_eq!(fp_report.ready, 10);
    assert_eq!(fp_report.too_short, 0);
    assert_eq!(fp_report.unreadable, 0);
    assert_eq!(fp_report.skipped, 0);
    assert_eq!(fp_report.failed, 0);
    assert_eq!(fp_report.first_failure, None);
    assert!(!fp_report.cancelled);

    assert_eq!(rg_calls.load(Ordering::SeqCst), 12);
    assert_eq!(fid_calls.load(Ordering::SeqCst), 11);
    assert_eq!(fp_calls.load(Ordering::SeqCst), 10);

    // Each service commits ordered durable batches in its own work-list order:
    // full 10-Track batches followed by the partial tail.
    let rg_batches = { rg_recorder.lock().unwrap().batches.clone() };
    assert_eq!(
        replaygain_batch_paths(&rg_batches)
            .iter()
            .map(Vec::len)
            .collect::<Vec<_>>(),
        vec![10, 2],
        "ReplayGain commits 10-Track durable batches in work-list order"
    );
    assert_eq!(
        flatten(&replaygain_batch_paths(&rg_batches)),
        expected_paths(rg_paths)
    );
    assert!(
        rg_batches
            .iter()
            .flatten()
            .all(|track| track.metadata.replaygain_track_gain.is_some()),
        "every committed ReplayGain Track carries its measured value"
    );

    let fid_batches = { fid_batches.lock().unwrap().clone() };
    assert_eq!(
        fidelity_batch_paths(&fid_batches)
            .iter()
            .map(Vec::len)
            .collect::<Vec<_>>(),
        vec![10, 1],
        "Fidelity commits 10-Track durable batches in work-list order"
    );
    assert_eq!(
        flatten(&fidelity_batch_paths(&fid_batches)),
        expected_paths(fid_paths)
    );
    assert!(
        fid_batches
            .iter()
            .flatten()
            .all(|row| row.status == FidelityStatus::Ready && row.finding_mask == 0),
        "every committed Fidelity row is a clean Ready Passport"
    );

    let fp_batches = { fp_recorder.lock().unwrap().batches.clone() };
    assert_eq!(
        fingerprint_batch_paths(&fp_batches)
            .iter()
            .map(Vec::len)
            .collect::<Vec<_>>(),
        vec![10],
        "Fingerprint commits its 10-Track durable batch in work-list order"
    );
    assert_eq!(
        flatten(&fingerprint_batch_paths(&fp_batches)),
        expected_paths(fp_paths)
    );
    assert!(
        fp_batches.iter().flatten().all(|write| {
            write.status == FingerprintStatus::Ready
                && write.algorithm_version == TEST_VERSION
                && write
                    .fingerprint
                    .as_ref()
                    .is_some_and(|blob| !blob.is_empty())
        }),
        "every committed Fingerprint row is a ready current-version row"
    );

    shutdown_combined(
        &root,
        &mut [rg_worker, fid_worker, fp_worker],
        SHUTDOWN_WAIT,
    );
}

/// Cancelling all three passes while each holds a work unit at the 11th Track
/// stops them at that safe boundary, keeps every already-committed batch
/// (including the completed 10-Track batch), drains the in-flight item, and
/// joins every worker cleanly.
#[test]
#[allow(clippy::too_many_lines)]
fn cancelling_all_three_passes_keeps_committed_batches_and_joins_cleanly() {
    let dir = tempfile::tempdir().expect("temp dir");
    let all_paths = make_track_files(&dir, 20);
    let rg_paths = &all_paths[..20];
    let fid_paths = &all_paths[..19];
    let fp_paths = &all_paths[..18];

    let budget = WorkBudget::with_cores(LoadProfile::Full, 3);
    let root = CancelToken::new();

    let (rg_gate, rg_entered) = path_gate(Some(&rg_paths[10]));
    let (fid_gate, fid_entered) = path_gate(Some(&fid_paths[10]));
    let (fp_gate, fp_entered) = path_gate(Some(&fp_paths[10]));
    let rg_calls = Arc::new(AtomicUsize::new(0));
    let fid_calls = Arc::new(AtomicUsize::new(0));
    let fp_calls = Arc::new(AtomicUsize::new(0));
    let rg_recorder = Arc::new(Mutex::new(RecordingLibraryMutations::default()));
    let fid_batches = Arc::new(Mutex::new(Vec::new()));
    let fp_recorder = Arc::new(Mutex::new(RecordingFingerprintMutations::default()));

    let (rg, rg_worker) = spawn_replaygain(
        &budget,
        &root,
        rg_paths,
        Arc::clone(&rg_gate),
        Arc::clone(&rg_calls),
        Arc::clone(&rg_recorder),
    );
    let (fid, fid_worker) = spawn_fidelity(
        &budget,
        &root,
        fid_paths,
        Arc::clone(&fid_gate),
        Arc::clone(&fid_calls),
        RecordingFidelityStore {
            batches: Arc::clone(&fid_batches),
            generation: StoreGeneration::new(),
        },
    );
    let (fp, fp_worker) = spawn_fingerprint(
        &budget,
        &root,
        fp_paths,
        Arc::clone(&fp_gate),
        Arc::clone(&fp_calls),
        Arc::clone(&fp_recorder),
    );

    rg.submit(PassCommand::LibraryWide {
        track_values: true,
        album_values: false,
        force: false,
    });
    fid.submit(FidelityCommand::LibraryWide {
        force: false,
        deep_verify: false,
    });
    fp.submit(FingerprintCommand::RunPass);

    wait_entered(&rg_entered, &rg_paths[10], "the ReplayGain analyzer");
    wait_entered(&fid_entered, &fid_paths[10], "the Fidelity analyzer");
    wait_entered(&fp_entered, &fp_paths[10], "the Fingerprint extractor");

    // The completed first 10 Tracks settled and committed before the gated
    // 11th Track was released.
    wait_until("each service's first committed batch", || {
        !rg_recorder.lock().unwrap().batches.is_empty()
            && !fid_batches.lock().unwrap().is_empty()
            && !fp_recorder.lock().unwrap().batches.is_empty()
    });
    assert_eq!(lock_progress(&rg_worker.progress), (10, 20));
    assert_eq!(lock_progress(&fid_worker.progress), (10, 19));
    assert_eq!(lock_progress(&fp_worker.progress), (10, 18));

    let rg_first = rg_recorder.lock().unwrap().batches[0].clone();
    let fid_first = fid_batches.lock().unwrap()[0].clone();
    let fp_first = fp_recorder.lock().unwrap().batches[0].clone();
    assert_eq!(rg_first.len(), 10);
    assert_eq!(fid_first.len(), 10);
    assert_eq!(fp_first.len(), 10);
    assert_eq!(
        replaygain_batch_paths(std::slice::from_ref(&rg_first))[0],
        expected_paths(&rg_paths[..10])
    );
    assert_eq!(
        fidelity_batch_paths(std::slice::from_ref(&fid_first))[0],
        expected_paths(&fid_paths[..10])
    );
    assert_eq!(
        fingerprint_batch_paths(std::slice::from_ref(&fp_first))[0],
        expected_paths(&fp_paths[..10])
    );

    // Per-service cancels target each active background run; the blocked work
    // units finish when their gates open, then no fresh item starts.
    rg.cancel();
    fid.cancel();
    fp.cancel();
    let cancelled_at = Instant::now();
    rg_gate.open();
    fid_gate.open();
    fp_gate.open();

    let rg_report = wait_replaygain_report(&rg);
    let fid_report = wait_fidelity_report(&fid);
    let fp_report = wait_fingerprint_report(&fp);
    assert!(
        cancelled_at.elapsed() < Duration::from_secs(2),
        "all three cancelled passes settled promptly"
    );
    assert!(rg_report.cancelled, "ReplayGain reports cancellation");
    assert!(fid_report.cancelled, "Fidelity reports cancellation");
    assert!(fp_report.cancelled, "Fingerprint reports cancellation");
    assert_eq!(rg_report.failed, 0);
    assert_eq!(rg_report.first_failure, None);
    assert_eq!(fid_report.failed, 0);
    assert_eq!(fid_report.first_failure, None);
    assert_eq!(fp_report.failed, 0);
    assert_eq!(fp_report.first_failure, None);

    // Every committed batch stays committed, in work-list order: the complete
    // first batch plus at most the settled batch prefix. The first batch was
    // captured before cancellation and is still the first batch.
    let rg_batches = { rg_recorder.lock().unwrap().batches.clone() };
    let fid_batches_after = { fid_batches.lock().unwrap().clone() };
    let fp_batches_after = { fp_recorder.lock().unwrap().batches.clone() };

    assert_eq!(
        replaygain_batch_paths(std::slice::from_ref(&rg_batches[0])),
        replaygain_batch_paths(std::slice::from_ref(&rg_first))
    );
    assert_eq!(
        fidelity_batch_paths(std::slice::from_ref(&fid_batches_after[0])),
        fidelity_batch_paths(std::slice::from_ref(&fid_first))
    );
    assert_eq!(
        fingerprint_batch_paths(std::slice::from_ref(&fp_batches_after[0])),
        fingerprint_batch_paths(std::slice::from_ref(&fp_first))
    );

    for (name, batches, expected, total) in [
        (
            "ReplayGain",
            replaygain_batch_paths(&rg_batches),
            expected_paths(rg_paths),
            rg_paths.len(),
        ),
        (
            "Fidelity",
            fidelity_batch_paths(&fid_batches_after),
            expected_paths(fid_paths),
            fid_paths.len(),
        ),
        (
            "Fingerprint",
            fingerprint_batch_paths(&fp_batches_after),
            expected_paths(fp_paths),
            fp_paths.len(),
        ),
    ] {
        let committed = flatten(&batches);
        assert!(
            committed.len() > 10 && committed.len() <= total,
            "{name}: first batch kept and at most the whole list committed, got {} of {total}",
            committed.len()
        );
        assert_eq!(
            committed,
            expected[..committed.len()],
            "{name}: committed rows are an ordered prefix of the work list"
        );
        assert!(
            batches[0].len() == 10 && batches[1..].iter().all(|batch| batch.len() <= 10),
            "{name}: durable batches stay at most 10 Tracks"
        );
    }

    // Reports and per-service progress agree with the committed prefix.
    let rg_committed = flatten(&replaygain_batch_paths(&rg_batches)).len();
    let fid_committed = flatten(&fidelity_batch_paths(&fid_batches_after)).len();
    let fp_committed = flatten(&fingerprint_batch_paths(&fp_batches_after)).len();
    assert_eq!(rg_report.measured, rg_committed);
    assert_eq!(rg_report.skipped, 0);
    assert_eq!(fid_report.analyzed, fid_committed);
    assert_eq!(fid_report.skipped, 0);
    assert_eq!(fid_report.flagged, 0);
    assert_eq!(fp_report.fingerprinted, fp_committed);
    assert_eq!(fp_report.ready, fp_committed);
    assert_eq!(fp_report.match_pending, fp_committed);
    assert_eq!(fp_report.matched, 0);
    assert_eq!(fp_report.skipped, 0);
    assert_eq!(lock_progress(&rg_worker.progress), (rg_committed, 20));
    assert_eq!(lock_progress(&fid_worker.progress), (fid_committed, 19));
    assert_eq!(lock_progress(&fp_worker.progress), (fp_committed, 18));
    assert_eq!(rg_calls.load(Ordering::SeqCst), rg_committed);
    assert_eq!(fid_calls.load(Ordering::SeqCst), fid_committed);
    assert_eq!(fp_calls.load(Ordering::SeqCst), fp_committed);

    // Combined shutdown raises the stop levers, cancels the root token, and
    // joins every worker within the bound.
    shutdown_combined(
        &root,
        &mut [rg_worker, fid_worker, fp_worker],
        SHUTDOWN_WAIT,
    );
}

/// With zero background permits every pass waits at the permit acquisition.
/// Combined shutdown — raise stop levers plus cancel the root token — aborts
/// all three waits promptly, joins every worker inside the bound, and leaves
/// each service reporting a cancelled pass with no analysis run.
#[test]
fn zero_permit_budget_aborts_all_three_waits_and_joins_on_shutdown() {
    let dir = tempfile::tempdir().expect("temp dir");
    let all_paths = make_track_files(&dir, 3);
    let rg_paths = &all_paths[..3];
    let fid_paths = &all_paths[..2];
    let fp_paths = &all_paths[..1];

    let budget = WorkBudget::with_cores(LoadProfile::Light, 4);
    budget.set_sample(LoadSample::new(1.0, 1.0, 1.0));
    assert_eq!(budget.background_limit(), 0, "Light under full pressure");
    let root = CancelToken::new();

    let (rg_gate, _rg_entered) = path_gate(None);
    let (fid_gate, _fid_entered) = path_gate(None);
    let (fp_gate, _fp_entered) = path_gate(None);
    let rg_calls = Arc::new(AtomicUsize::new(0));
    let fid_calls = Arc::new(AtomicUsize::new(0));
    let fp_calls = Arc::new(AtomicUsize::new(0));
    let rg_recorder = Arc::new(Mutex::new(RecordingLibraryMutations::default()));
    let fid_batches = Arc::new(Mutex::new(Vec::new()));
    let fp_recorder = Arc::new(Mutex::new(RecordingFingerprintMutations::default()));

    let (rg, rg_worker) = spawn_replaygain(
        &budget,
        &root,
        rg_paths,
        rg_gate,
        Arc::clone(&rg_calls),
        Arc::clone(&rg_recorder),
    );
    let (fid, fid_worker) = spawn_fidelity(
        &budget,
        &root,
        fid_paths,
        fid_gate,
        Arc::clone(&fid_calls),
        RecordingFidelityStore {
            batches: Arc::clone(&fid_batches),
            generation: StoreGeneration::new(),
        },
    );
    let (fp, fp_worker) = spawn_fingerprint(
        &budget,
        &root,
        fp_paths,
        fp_gate,
        Arc::clone(&fp_calls),
        Arc::clone(&fp_recorder),
    );

    rg.submit(PassCommand::LibraryWide {
        track_values: true,
        album_values: false,
        force: false,
    });
    fid.submit(FidelityCommand::LibraryWide {
        force: false,
        deep_verify: false,
    });
    fp.submit(FingerprintCommand::RunPass);

    // Each pass planned its work list and reported its own total before
    // waiting for a background permit.
    wait_until("ReplayGain waiting with its progress total", || {
        lock_progress(&rg_worker.progress) == (0, 3) && rg.is_running()
    });
    wait_until("Fidelity waiting with its progress total", || {
        lock_progress(&fid_worker.progress) == (0, 2) && fid.is_running()
    });
    wait_until("Fingerprint waiting with its progress total", || {
        lock_progress(&fp_worker.progress) == (0, 1) && fp.is_running()
    });
    assert_eq!(rg_calls.load(Ordering::SeqCst), 0);
    assert_eq!(fid_calls.load(Ordering::SeqCst), 0);
    assert_eq!(fp_calls.load(Ordering::SeqCst), 0);
    assert!(rg.poll().is_none() && fid.poll().is_none() && fp.poll().is_none());

    let started = Instant::now();
    shutdown_combined(
        &root,
        &mut [rg_worker, fid_worker, fp_worker],
        SHUTDOWN_WAIT,
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "zero-permit waits abort promptly on shutdown, took {:?}",
        started.elapsed()
    );

    let rg_report = rg
        .poll()
        .expect("ReplayGain published its cancelled report");
    assert!(rg_report.cancelled);
    assert_eq!(rg_report.measured, 0);
    assert_eq!(rg_report.failed, 0);
    let fid_report = fid.poll().expect("Fidelity published its cancelled report");
    assert!(fid_report.library_wide);
    assert!(fid_report.cancelled);
    assert_eq!(fid_report.analyzed, 0);
    assert_eq!(fid_report.failed, 0);
    let fp_report = fp
        .poll()
        .expect("Fingerprint published its cancelled report");
    assert!(fp_report.cancelled);
    assert_eq!(fp_report.fingerprinted, 0);
    assert_eq!(fp_report.ready, 0);
    assert_eq!(fp_report.failed, 0);
    assert_eq!(fp_report.match_pending, 0);
    assert_eq!(rg_calls.load(Ordering::SeqCst), 0);
    assert_eq!(fid_calls.load(Ordering::SeqCst), 0);
    assert_eq!(fp_calls.load(Ordering::SeqCst), 0);
    assert!(rg_recorder.lock().unwrap().batches.is_empty());
    assert!(fid_batches.lock().unwrap().is_empty());
    assert!(fp_recorder.lock().unwrap().batches.is_empty());
}
