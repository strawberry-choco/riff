//! The Fingerprint Pass service: the library app layer's Fingerprint Pass use
//! case behind a backend app-layer service seam (ADR 0006), on its own worker
//! thread with its own stop and cancel flags — spawned and joined by the
//! Composition Root.
//!
//! The front end ([`Fingerprints`]) has the shape every sibling pass service
//! shares: submit a command, poll the outcome, poll the progress. The worker
//! drains one command at a time to completion — a pass is long, and a second
//! pass queued behind a running one waits its turn. The command enum leaves
//! room for ticket 07's clear-under-root command to travel the same serial
//! channel, so only the worker thread can order a clear against an in-flight
//! pass.

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use riff_library::app::decode_lane::DecodeLane;
use riff_library::app::fingerprint_pass::{
    FingerprintPass, FingerprintPassReport, SourceStampFn, file_source_stamp,
};
use riff_library::app::store::{
    FingerprintMutationStore, FingerprintQueryStore, LibraryQueryStore,
};
use riff_library::app::traits::AudioFingerprinter;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::app::MutexExt;

/// How often the idle worker wakes to check its stop lever.
const WORKER_POLL: Duration = Duration::from_millis(10);

/// One command on the Fingerprint worker's serial channel.
///
/// [`Self::RunPass`] runs the library-wide Fingerprint Pass. The per-path
/// clear-under-root command (ticket 07) joins this enum so it travels the
/// same serial channel and cannot interleave with an in-flight pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FingerprintCommand {
    /// Run the library-wide Fingerprint Pass over every selected Track.
    RunPass,
}

/// The Fingerprint Pass front end: submit a pass command, poll its progress
/// and its outcome.
pub trait Fingerprints: Send {
    /// Queue one command. A command submitted while another runs waits its
    /// turn: the worker is serial.
    fn submit(&self, command: FingerprintCommand);

    /// Ask the running pass to stop at its next Track or batch boundary.
    /// Every batch it already committed stays committed; resumption is just
    /// running it again.
    fn cancel(&self);

    /// Whether a pass is currently running.
    fn is_running(&self) -> bool;

    /// Drain the settled outcome of the last pass, if one has finished.
    fn poll(&self) -> Option<FingerprintPassReport>;

    /// The running pass's `(done, total)` decode progress. `(0, 0)` while
    /// idle.
    fn poll_progress(&self) -> (usize, usize);
}

/// The [`Fingerprints`] front end over the channels the worker reads.
pub struct FingerprintService {
    request_tx: Sender<FingerprintCommand>,
    outcome_rx: Receiver<FingerprintPassReport>,
    cancel: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
}

impl Fingerprints for FingerprintService {
    fn submit(&self, command: FingerprintCommand) {
        let _ = self.request_tx.send(command);
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    fn poll(&self) -> Option<FingerprintPassReport> {
        self.outcome_rx.try_recv().ok()
    }

    fn poll_progress(&self) -> (usize, usize) {
        *self.progress.lock_or_recover()
    }
}

impl FingerprintService {
    /// Wire one service/worker pair over the given ports. `stop` ends the
    /// worker thread; `cancel` aborts the pass in flight; `progress` is the
    /// shared `(done, total)` cell the worker's pass writes and the front
    /// end's `poll_progress` reads — caller-supplied so whoever wires the
    /// runtime can hold the same cell the pass fills. `decode_lane` is the
    /// lane shared with the `ReplayGain` Pass so only one library-wide decode
    /// runs at a time; `algorithm_version` is the adapter's current version.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        fingerprinter: Box<dyn AudioFingerprinter + Send>,
        queries: Box<dyn LibraryQueryStore + Send>,
        fingerprint_queries: Box<dyn FingerprintQueryStore + Send>,
        fingerprint_mutations: Box<dyn FingerprintMutationStore + Send>,
        algorithm_version: u32,
        decode_lane: DecodeLane,
        cancel: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
        progress: Arc<Mutex<(usize, usize)>>,
    ) -> (Self, FingerprintWorker) {
        Self::with_source_stamp(
            fingerprinter,
            queries,
            fingerprint_queries,
            fingerprint_mutations,
            algorithm_version,
            decode_lane,
            cancel,
            stop,
            progress,
            Box::new(file_source_stamp),
        )
    }

    /// The same wiring with an injected source-stamp reader, so a test can
    /// simulate changed or vanishing files without touching the filesystem.
    #[allow(clippy::too_many_arguments)]
    fn with_source_stamp(
        fingerprinter: Box<dyn AudioFingerprinter + Send>,
        queries: Box<dyn LibraryQueryStore + Send>,
        fingerprint_queries: Box<dyn FingerprintQueryStore + Send>,
        fingerprint_mutations: Box<dyn FingerprintMutationStore + Send>,
        algorithm_version: u32,
        decode_lane: DecodeLane,
        cancel: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
        progress: Arc<Mutex<(usize, usize)>>,
        source_stamp: SourceStampFn,
    ) -> (Self, FingerprintWorker) {
        let (request_tx, request_rx) = unbounded();
        let (outcome_tx, outcome_rx) = unbounded();
        let running = Arc::new(AtomicBool::new(false));
        (
            Self {
                request_tx,
                outcome_rx,
                cancel: Arc::clone(&cancel),
                running: Arc::clone(&running),
                progress: Arc::clone(&progress),
            },
            FingerprintWorker {
                request_rx,
                outcome_tx,
                cancel,
                running,
                progress,
                stop,
                pass: FingerprintPass::new(
                    fingerprinter,
                    queries,
                    fingerprint_queries,
                    fingerprint_mutations,
                    algorithm_version,
                    source_stamp,
                    decode_lane,
                ),
            },
        )
    }
}

/// The blocking half: drains one command at a time to completion.
pub struct FingerprintWorker {
    request_rx: Receiver<FingerprintCommand>,
    outcome_tx: Sender<FingerprintPassReport>,
    cancel: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
    stop: Arc<AtomicBool>,
    pass: FingerprintPass,
}

impl FingerprintWorker {
    /// Serve commands until the stop lever is raised or the front end
    /// disconnects.
    pub fn run(mut self) {
        while !self.stop.load(Ordering::Relaxed) {
            match self.request_rx.recv_timeout(WORKER_POLL) {
                Ok(command) => {
                    // A stop raised while this command waited in the channel
                    // wins: do not start a pass the shutdown is already
                    // ending.
                    if self.stop.load(Ordering::Relaxed) {
                        break;
                    }
                    self.running.store(true, Ordering::Relaxed);
                    *self.progress.lock_or_recover() = (0, 0);
                    // A fresh pass starts uncancelled — a cancel that landed
                    // between submit and start must not eat it.
                    self.cancel.store(false, Ordering::Relaxed);
                    let report = match command {
                        FingerprintCommand::RunPass => {
                            self.pass.run(&self.cancel, |done, total| {
                                *self.progress.lock_or_recover() = (done, total);
                            })
                        }
                    };
                    self.running.store(false, Ordering::Relaxed);
                    let _ = self.outcome_tx.send(report);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use riff_library::app::errors::LibraryError;
    use riff_library::app::replaygain_pass::{PassCommand, ReplayGainPass};
    use riff_library::app::traits::{
        FingerprintOutcome, LoudnessAnalyzer, ReplayGainTags, ReplayGainWriter, TrackFingerprint,
        TrackLoudness,
    };
    use riff_persistence::test_support::{
        StubFingerprintMutationStore, StubFingerprintQueryStore, StubLibraryMutationStore,
        StubLibraryQueryStore,
    };
    use riff_persistence::track::{Track, TrackId, TrackMetadata};
    use std::path::Path;
    use std::thread;
    use std::time::Instant;

    const TEST_VERSION: u32 = 7;

    /// The fake fingerprinter: instant ready outcomes, plus an optional hook
    /// fired on every call so a test can sample the seam mid-pass
    /// deterministically (progress on call N, cancel on call N).
    struct FakeFingerprinter {
        on_call: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl FakeFingerprinter {
        fn new() -> Self {
            Self {
                on_call: Mutex::new(None),
                calls: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn calls(&self) -> Arc<Mutex<Vec<String>>> {
            Arc::clone(&self.calls)
        }

        fn set_hook(&self, hook: Box<dyn Fn() + Send + Sync>) {
            *self.on_call.lock().unwrap() = Some(hook);
        }
    }

    impl AudioFingerprinter for FakeFingerprinter {
        fn fingerprint_track(&self, path: &Path) -> Result<FingerprintOutcome, LibraryError> {
            self.calls
                .lock()
                .unwrap()
                .push(path.to_string_lossy().into_owned());
            if let Some(hook) = self.on_call.lock().unwrap().as_ref() {
                hook();
            }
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

    /// A library of `count` Tracks for the library-wide command.
    fn library_of(count: usize) -> StubLibraryQueryStore {
        let tracks: Arc<Vec<String>> =
            Arc::new((0..count).map(|i| format!("music/t{i:02}.flac")).collect());
        let ids = Arc::clone(&tracks);
        StubLibraryQueryStore::new(move |id| {
            tracks.contains(&id.0).then(|| {
                Track::fresh_scan(
                    TrackId(id.0.clone()),
                    std::path::PathBuf::from(&id.0),
                    TrackMetadata::default(),
                    None,
                    None,
                    None,
                    None,
                )
            })
        })
        .with_all_track_ids(move || ids.iter().cloned().map(TrackId).collect())
    }

    fn fixed_stamps() -> SourceStampFn {
        Box::new(|_| {
            Ok(riff_library::app::fingerprint_pass::SourceStamp {
                source_len: 100,
                source_mtime_nanos: Some(200),
            })
        })
    }

    /// The wired service over a real worker thread, with the shared
    /// `cancel`/`progress` cells kept back for hook arming.
    #[allow(clippy::type_complexity)]
    fn service_with(
        tracks: usize,
    ) -> (
        FingerprintService,
        Arc<Mutex<FakeFingerprinter>>,
        Arc<Mutex<Vec<String>>>,
        Arc<AtomicBool>,
        Arc<Mutex<(usize, usize)>>,
        thread::JoinHandle<()>,
        Arc<AtomicBool>,
    ) {
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0, 0)));
        let fingerprinter = Arc::new(Mutex::new(FakeFingerprinter::new()));
        let calls = fingerprinter.lock().unwrap().calls();
        let (service, worker) = FingerprintService::with_source_stamp(
            Box::new(Arc::clone(&fingerprinter)),
            Box::new(library_of(tracks)),
            Box::new(StubFingerprintQueryStore::empty()),
            Box::new(StubFingerprintMutationStore::new()),
            TEST_VERSION,
            DecodeLane::new(),
            Arc::clone(&cancel),
            Arc::clone(&stop),
            Arc::clone(&progress),
            fixed_stamps(),
        );
        let handle = thread::spawn(move || worker.run());
        (
            service,
            fingerprinter,
            calls,
            cancel,
            progress,
            handle,
            stop,
        )
    }

    /// Poll until the worker settles the outcome (bounded, so a broken seam
    /// fails the test instead of hanging it).
    fn wait_outcome(service: &FingerprintService) -> FingerprintPassReport {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(report) = service.poll() {
                return report;
            }
            assert!(Instant::now() < deadline, "the pass never settled");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_submitted_pass_runs_and_its_outcome_is_polled() {
        let (service, _fingerprinter, _calls, _cancel, _progress, handle, stop) = service_with(25);
        service.submit(FingerprintCommand::RunPass);

        let report = wait_outcome(&service);
        assert_eq!(report.fingerprinted, 25);
        assert_eq!(report.ready, 25);
        assert!(!service.is_running(), "the pass is over");

        stop.store(true, Ordering::Relaxed);
        handle.join().expect("the worker ends cleanly");
    }

    /// The running pass's progress is polled: call *n* of a 25-track pass
    /// samples `n − 1` completed decodes against the target.
    #[test]
    fn progress_counts_up_while_the_pass_runs() {
        let (service, fingerprinter, _calls, _cancel, progress, handle, stop) = service_with(25);
        let sampled: Arc<Mutex<Vec<(usize, usize)>>> = Arc::new(Mutex::new(Vec::new()));
        let probe = Arc::clone(&sampled);
        let cell = Arc::clone(&progress);
        fingerprinter.lock().unwrap().set_hook(Box::new(move || {
            probe.lock().unwrap().push(*cell.lock().unwrap());
        }));
        service.submit(FingerprintCommand::RunPass);

        let report = wait_outcome(&service);
        assert_eq!(report.fingerprinted, 25);

        let sampled = sampled.lock().unwrap();
        assert_eq!(sampled.len(), 25, "one sample per decode");
        assert_eq!(sampled[1], (1, 25), "call two sees one landed decode");
        assert_eq!(*sampled.last().unwrap(), (24, 25));

        stop.store(true, Ordering::Relaxed);
        handle.join().expect("the worker ends cleanly");
    }

    /// Cancelling stops the pass at its next boundary and keeps everything
    /// it already committed — the outcome says so.
    #[test]
    fn cancel_stops_a_running_pass_which_keeps_its_committed_batches() {
        let (service, fingerprinter, calls, cancel, _progress, handle, stop) = service_with(25);
        let flag = Arc::clone(&cancel);
        fingerprinter.lock().unwrap().set_hook(Box::new(move || {
            static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            if CALLS.fetch_add(1, Ordering::Relaxed) + 1 == 10 {
                flag.store(true, Ordering::Relaxed);
            }
        }));
        service.submit(FingerprintCommand::RunPass);

        let report = wait_outcome(&service);
        assert!(report.cancelled, "the pass reports its interruption");
        assert_eq!(
            report.fingerprinted, 10,
            "exactly the committed first batch"
        );
        assert_eq!(calls.lock().unwrap().len(), 10);

        stop.store(true, Ordering::Relaxed);
        handle.join().expect("the worker ends cleanly");
    }

    /// The stop lever ends an idle worker cleanly — the shutdown contract.
    #[test]
    fn the_stop_lever_ends_an_idle_worker() {
        let (service, _fingerprinter, _calls, _cancel, _progress, handle, stop) = service_with(3);
        assert!(!service.is_running());
        stop.store(true, Ordering::Relaxed);
        handle.join().expect("an idle worker ends on the lever");
        let _ = service;
    }

    // --- Shared decode lane with the ReplayGain Pass -----------------------

    struct BlockingAnalyzer {
        entered: Arc<Mutex<Option<std::sync::mpsc::Sender<()>>>>,
        release: Arc<Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
    }

    impl LoudnessAnalyzer for BlockingAnalyzer {
        fn measure_track(&self, _path: &Path) -> Result<TrackLoudness, LibraryError> {
            if let Some(tx) = self.entered.lock().unwrap().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = self.release.lock().unwrap().take() {
                let _ = rx.recv();
            }
            Ok(TrackLoudness {
                track_gain_db: -6.0,
                track_peak: 0.5,
            })
        }
    }

    struct NoopWriter;

    impl ReplayGainWriter for NoopWriter {
        fn write_replaygain(
            &self,
            _path: &Path,
            _tags: &ReplayGainTags,
        ) -> Result<(), LibraryError> {
            Ok(())
        }
    }

    /// The `ReplayGain` Pass and the Fingerprint Pass share one decode lane:
    /// while a `ReplayGain` pass is decoding, a submitted Fingerprint Pass waits
    /// for the lane and does not decode, and runs once the lane is released.
    #[test]
    fn replaygain_and_fingerprint_passes_share_one_decode_lane() {
        let lane = DecodeLane::new();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();

        // The ReplayGain service, holding the shared lane.
        let rg_stop = Arc::new(AtomicBool::new(false));
        let rg_cancel = Arc::new(AtomicBool::new(false));
        let analyzer = BlockingAnalyzer {
            entered: Arc::new(Mutex::new(Some(entered_tx))),
            release: Arc::new(Mutex::new(Some(release_rx))),
        };
        let mut rg_pass = ReplayGainPass::new(
            Box::new(analyzer),
            Box::new(NoopWriter),
            Box::new(library_of(1)),
            Box::new(StubLibraryMutationStore::default()),
            lane.clone(),
        );
        let rg_cancel_worker = Arc::clone(&rg_cancel);
        let rg_handle = thread::spawn(move || {
            // Mirror the worker's one-command loop with the shared cancel
            // flag, so the ReplayGain pass holds the lane while it decodes.
            rg_pass.run(
                &PassCommand::LibraryWide {
                    track_values: true,
                    album_values: false,
                    force: false,
                },
                &rg_cancel_worker,
                |_, _| {},
            );
        });

        // Wait until the ReplayGain pass is inside its decode.
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the ReplayGain pass started decoding");

        // The Fingerprint service, sharing the same lane.
        let fp_stop = Arc::new(AtomicBool::new(false));
        let fp_cancel = Arc::new(AtomicBool::new(false));
        let fp_progress = Arc::new(Mutex::new((0, 0)));
        let fingerprinter = Arc::new(Mutex::new(FakeFingerprinter::new()));
        let calls = fingerprinter.lock().unwrap().calls();
        let (service, worker) = FingerprintService::with_source_stamp(
            Box::new(Arc::clone(&fingerprinter)),
            Box::new(library_of(1)),
            Box::new(StubFingerprintQueryStore::empty()),
            Box::new(StubFingerprintMutationStore::new()),
            TEST_VERSION,
            lane.clone(),
            Arc::clone(&fp_cancel),
            Arc::clone(&fp_stop),
            Arc::clone(&fp_progress),
            fixed_stamps(),
        );
        let fp_handle = thread::spawn(move || worker.run());
        service.submit(FingerprintCommand::RunPass);

        // While the ReplayGain pass holds the lane, the Fingerprint Pass
        // waits: it has not decoded anything yet.
        thread::sleep(Duration::from_millis(100));
        assert!(
            calls.lock().unwrap().is_empty(),
            "the Fingerprint Pass must wait for the ReplayGain Pass's decode lane"
        );

        release_tx.send(()).expect("release the ReplayGain decode");
        rg_handle.join().expect("the ReplayGain pass ends");
        let report = wait_outcome(&service);
        assert_eq!(report.fingerprinted, 1);
        assert_eq!(calls.lock().unwrap().len(), 1);

        fp_stop.store(true, Ordering::Relaxed);
        fp_handle.join().expect("the worker ends cleanly");
        rg_stop.store(true, Ordering::Relaxed);
    }
}
