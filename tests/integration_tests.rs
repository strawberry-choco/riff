#[cfg(test)]
mod tests {
    use crate::app::MutexExt;
    use crate::app::state::PlaybackSession;
    use crate::domain::{PlaybackCommand, PlaybackState, TrackId};
    use crossbeam_channel::unbounded;
    use std::sync::{Arc, Mutex};

    #[test]
    fn test_app_state_mutex_safety() {
        let state = Arc::new(Mutex::new(PlaybackSession::default()));

        // Verify the initial state on the main thread before any mutation.
        {
            let s = state.lock_or_recover();
            assert_eq!(s.playback_state, PlaybackState::Stopped);
            assert!(crate::test_utils::float_close(s.current_volume, 1.0));
        }

        // Spawn a thread that mutates the shared state through the mutex.
        let state_clone = state.clone();
        let handle = std::thread::spawn(move || {
            let mut s = state_clone.lock_or_recover();
            s.playback_state = PlaybackState::Playing;
            s.current_volume = 0.8;
        });

        // Wait for the other thread to complete (the guard above is dropped, so
        // the spawned thread can acquire the lock and finish).
        handle.join().unwrap();

        // Verify the changes from the other thread are visible.
        let s = state.lock_or_recover();
        assert_eq!(s.playback_state, PlaybackState::Playing);
        assert!(crate::test_utils::float_close(s.current_volume, 0.8));
    }

    #[test]
    fn test_playback_command_channel() {
        let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
        let (_update_tx, _update_rx) = unbounded::<crate::domain::PlaybackUpdate>();

        // Test sending and receiving commands
        let track_id = TrackId("test.mp3".to_string());
        let cmd = PlaybackCommand::Play(track_id.clone());

        assert!(cmd_tx.send(cmd).is_ok());

        if let Ok(received_cmd) = cmd_rx.recv() {
            match received_cmd {
                PlaybackCommand::Play(received_id) => {
                    assert_eq!(received_id, track_id);
                }
                _ => panic!("Unexpected command type"),
            }
        } else {
            panic!("Failed to receive command");
        }
    }

    #[test]
    fn test_library_scan_service_drives_a_real_scan_end_to_end() {
        // The former channel-simulation is gone: the Library Scan lives
        // behind the Scan Service seam (ADR 0006), so this drives the real
        // service pair end to end — real walker over dummy files, real
        // SQLite Application Store in a scratch dir, worker on its own
        // thread, exactly like the composition root wires it.
        use crate::mocks::MockMetadataReader;
        use riff_backend::app::scan_service::{ScanOutcome, ScanService, ScanTrigger, Scans};
        use riff_backend::app::store::LibraryQueryStore;
        use riff_infra::filesystem::AudioFileScanner;
        use riff_infra::store::SqliteStore;
        use riff_persistence::store::ScanOptions;
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("riff.sqlite3");
        let (changes_tx, _changes_rx) =
            crossbeam_channel::unbounded::<riff_backend::app::store::StoreChanged>();
        let store = SqliteStore::open_and_migrate(&db_path, changes_tx)
            .expect("fresh store must open and migrate");
        let mutations = store.clone();
        let queries = store;

        let root = dir.path().join("music");
        std::fs::create_dir_all(&root).unwrap();
        for i in 0..3 {
            std::fs::write(root.join(format!("song_{i}.mp3")), b"dummy audio").unwrap();
        }

        let scanner = AudioFileScanner::new();
        let (scans, worker) = ScanService::new(
            Box::new(MockMetadataReader::default()),
            Box::new(queries.clone()),
            Box::new(mutations),
            Arc::new(riff_library::test_support::AlwaysAvailable),
            riff_load_balancer::app::cancel_token::CancelToken::new(),
            riff_load_balancer::app::work_budget::WorkBudget::default(),
            crate::inert_stop_flag(),
            move |path, cancel, budget| scanner.scan(path, &ScanOptions::default(), cancel, budget),
        );
        std::thread::spawn(move || worker.run());

        assert!(!scans.is_scanning(&root), "nothing requested yet");
        scans.request(root.clone());

        // Drain outcomes until the Complete for this root lands (bounded so
        // a wedged worker fails the test instead of hanging it).
        let start = Instant::now();
        let mut outcomes: Vec<ScanOutcome> = Vec::new();
        let complete = loop {
            outcomes.extend(scans.poll());
            if let Some(pos) = outcomes.iter().position(
                |o| matches!(o, ScanOutcome::Complete { path, .. } if path.as_path() == root),
            ) {
                break outcomes.remove(pos);
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "worker never completed the scan; got {outcomes:?}"
            );
            std::thread::sleep(Duration::from_millis(2));
        };

        // The walk, the durable commits, and the outcome stream all line up.
        assert_eq!(
            complete,
            ScanOutcome::Complete {
                path: root.clone(),
                total_files: 3,
                trigger: ScanTrigger::Automatic,
            }
        );
        assert!(!scans.is_scanning(&root), "the scan ended");
        assert_eq!(
            queries
                .tracks_page(riff_persistence::store::TrackListOrder::default(), 0, 10)
                .unwrap()
                .total(),
            3,
            "every discovered file committed durably"
        );
        assert!(
            outcomes
                .iter()
                .any(|o| matches!(o, ScanOutcome::Progress { files_found: 3, .. })),
            "progress was reported before completion: {outcomes:?}"
        );
    }

    /// Wire a real Library Scan Service pair over mocks whose walk returns
    /// instantly (every request publishes one `Complete`), run the worker on
    /// its own thread exactly like the composition root, and return the
    /// front-end handle.
    fn instant_scan_service() -> (
        riff_backend::app::scan_service::ScanService,
        crossbeam_channel::Receiver<Vec<std::path::PathBuf>>,
    ) {
        use crate::mocks::{MockLibraryMutationStore, MockLibraryQueryStore, MockMetadataReader};
        use riff_backend::app::scan_service::ScanService;
        use std::path::PathBuf;

        let (_watch_tx, watch_rx) = unbounded::<Vec<PathBuf>>();
        let (scans, worker) = ScanService::new(
            Box::new(MockMetadataReader::default()),
            Box::new(MockLibraryQueryStore::default()),
            Box::new(MockLibraryMutationStore::new()),
            Arc::new(riff_library::test_support::AlwaysAvailable),
            riff_load_balancer::app::cancel_token::CancelToken::new(),
            riff_load_balancer::app::work_budget::WorkBudget::default(),
            crate::inert_stop_flag(),
            move |_path, _cancel, _budget| Vec::new(),
        );
        std::thread::spawn(move || worker.run());
        (scans, watch_rx)
    }

    /// Drain scan outcomes into `outcomes` until `expected` `Complete`
    /// outcomes for `root` have landed in total. Bounded so a wedged worker
    /// fails the test instead of hanging it.
    fn drain_until_completes(
        scans: &riff_backend::app::scan_service::ScanService,
        root: &std::path::Path,
        expected: usize,
        budget: std::time::Duration,
        outcomes: &mut Vec<riff_backend::app::scan_service::ScanOutcome>,
    ) {
        use riff_backend::app::scan_service::{ScanOutcome, Scans};
        use std::time::{Duration, Instant};

        let start = Instant::now();
        loop {
            outcomes.extend(scans.poll());
            let completes = outcomes
                .iter()
                .filter(
                    |o| matches!(o, ScanOutcome::Complete { path, .. } if path.as_path() == root),
                )
                .count();
            if completes >= expected {
                return;
            }
            assert!(
                start.elapsed() < budget,
                "only {completes}/{expected} completes for {root:?}; got {outcomes:?}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Wire a real Library Scan Service pair whose walk blocks until the
    /// returned release channel fires (to hold a scan open mid-flight),
    /// running the worker on its own thread like the composition root.
    fn gated_scan_service() -> (
        riff_backend::app::scan_service::ScanService,
        crossbeam_channel::Sender<()>,
    ) {
        use crate::mocks::{MockLibraryMutationStore, MockLibraryQueryStore, MockMetadataReader};
        use riff_backend::app::scan_service::ScanService;

        let (release_tx, release_rx) = unbounded::<()>();
        let (scans, worker) = ScanService::new(
            Box::new(MockMetadataReader::default()),
            Box::new(MockLibraryQueryStore::default()),
            Box::new(MockLibraryMutationStore::new()),
            Arc::new(riff_library::test_support::AlwaysAvailable),
            riff_load_balancer::app::cancel_token::CancelToken::new(),
            riff_load_balancer::app::work_budget::WorkBudget::default(),
            crate::inert_stop_flag(),
            move |_path, _cancel, _budget| {
                let _ = release_rx.recv();
                Vec::new()
            },
        );
        std::thread::spawn(move || worker.run());
        (scans, release_tx)
    }

    /// A [`LibraryPaths`] over a real watcher with `root` registered and
    /// watched. Returns the module, the scratch dir backing it (must outlive
    /// the module), and the canonicalized root.
    fn watched_paths(
        scans: riff_backend::app::scan_service::ScanService,
    ) -> (
        riff_backend::app::library_paths::LibraryPaths,
        tempfile::TempDir,
        std::path::PathBuf,
    ) {
        use riff_backend::app::library_paths::LibraryPaths;
        use riff_infra::filesystem::FilesystemWatcher;

        let dir = tempfile::tempdir().unwrap();
        let root = std::path::PathBuf::from(riff_backend::app::peel_verbatim_prefix(
            &dir.path().canonicalize().unwrap().to_string_lossy(),
        ));
        // The event channel stays idle: tests feed synthetic batches that
        // stand in for debouncer flushes arriving over the boundary.
        let watcher = FilesystemWatcher::new(unbounded().0).expect("watcher must build");
        let mut paths = LibraryPaths::default();
        paths.install_watcher(Some(Box::new(watcher)), scans);
        let mut settings = crate::mocks::MockSettingsStore::default();
        paths.register(root.clone(), &mut settings);
        paths.set_watch(&root, true, &mut settings);
        (paths, dir, root)
    }

    /// How many `Complete` outcomes in `outcomes` finished for `root`.
    fn completes_for(
        outcomes: &[riff_backend::app::scan_service::ScanOutcome],
        root: &std::path::Path,
    ) -> usize {
        use riff_backend::app::scan_service::ScanOutcome;
        outcomes
            .iter()
            .filter(|o| matches!(o, ScanOutcome::Complete { path, .. } if path.as_path() == root))
            .count()
    }

    #[test]
    fn test_library_paths_requests_rescan_immediately_per_debounced_batch() {
        let (scans, _watch_rx) = instant_scan_service();
        let (mut paths, _dir, root) = watched_paths(scans.clone());

        // ONE debounced burst: several paths under the same root.
        let batch = vec![root.join("album").join("a.mp3"), root.join("b.mp3")];
        paths.on_fs_events(&batch);

        // The batch was already debounced upstream, so the rescan decision
        // must happen NOW — no `poll()`, no second quiet-window wait.
        let mut outcomes = Vec::new();
        drain_until_completes(
            &scans,
            &root,
            1,
            std::time::Duration::from_secs(10),
            &mut outcomes,
        );
        assert_eq!(completes_for(&outcomes, &root), 1);
    }

    #[test]
    fn test_library_paths_burst_in_one_batch_triggers_exactly_one_rescan() {
        let (scans, _watch_rx) = instant_scan_service();
        let (mut paths, _dir, root) = watched_paths(scans.clone());

        // A whole-album drop lands as one debounced flush of many paths.
        let batch: Vec<std::path::PathBuf> = (0..5)
            .map(|i| root.join(format!("track_{i}.mp3")))
            .collect();
        paths.on_fs_events(&batch);

        let mut outcomes = Vec::new();
        drain_until_completes(
            &scans,
            &root,
            1,
            std::time::Duration::from_secs(10),
            &mut outcomes,
        );
        assert_eq!(
            completes_for(&outcomes, &root),
            1,
            "one coalesced burst must trigger exactly one rescan"
        );
    }

    #[test]
    fn test_library_paths_separate_batches_trigger_separate_rescans() {
        let (scans, _watch_rx) = instant_scan_service();
        let (mut paths, _dir, root) = watched_paths(scans.clone());

        // Two bursts separated outside the debounce window arrive as two
        // distinct batches; each drives its own rescan decision.
        let mut outcomes = Vec::new();
        paths.on_fs_events(&[root.join("first.mp3")]);
        drain_until_completes(
            &scans,
            &root,
            1,
            std::time::Duration::from_secs(10),
            &mut outcomes,
        );

        paths.on_fs_events(&[root.join("second.mp3")]);
        drain_until_completes(
            &scans,
            &root,
            2,
            std::time::Duration::from_secs(10),
            &mut outcomes,
        );
        assert_eq!(
            completes_for(&outcomes, &root),
            2,
            "batches outside the window must trigger separate rescans"
        );
    }

    #[test]
    fn test_library_paths_overlapping_roots_match_in_registration_order() {
        use riff_backend::app::scan_service::Scans;
        use std::time::Duration;

        let (scans, _watch_rx) = instant_scan_service();
        let (mut paths, _dir, outer) = watched_paths(scans.clone());
        let inner = outer.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        let inner = std::path::PathBuf::from(riff_backend::app::peel_verbatim_prefix(
            &inner.canonicalize().unwrap().to_string_lossy(),
        ));
        let mut settings = crate::mocks::MockSettingsStore::default();
        paths.register(inner.clone(), &mut settings);
        paths.set_watch(&inner, true, &mut settings);

        // The changed path lies under both enabled roots. The first match in
        // registration order wins, so only the outer root is rescanned.
        paths.on_fs_events(&[inner.join("song.mp3")]);
        let mut outcomes = Vec::new();
        drain_until_completes(&scans, &outer, 1, Duration::from_secs(10), &mut outcomes);
        std::thread::sleep(Duration::from_millis(300));
        outcomes.extend(scans.poll());
        assert_eq!(completes_for(&outcomes, &outer), 1);
        assert_eq!(
            completes_for(&outcomes, &inner),
            0,
            "an overlapping changed path makes one rescan decision, for the first \
             registered enabled root"
        );
    }

    #[test]
    fn test_library_paths_changes_during_scan_defer_one_follow_up() {
        use riff_backend::app::scan_service::Scans;
        use std::time::{Duration, Instant};

        let (scans, release) = gated_scan_service();
        let (mut paths, _dir, root) = watched_paths(scans.clone());

        // Start a scan and hold it open mid-walk.
        paths.on_fs_events(&[root.join("initial.mp3")]);
        let start = Instant::now();
        while !scans.is_scanning(&root) {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "scan never started"
            );
            std::thread::sleep(Duration::from_millis(2));
        }

        // A multi-path burst lands while the scan runs: exactly one
        // follow-up rescan is remembered for when it ends.
        paths.on_fs_events(&[
            root.join("mid_1.mp3"),
            root.join("mid_2.mp3"),
            root.join("mid_3.mp3"),
        ]);

        release.send(()).expect("walk released");
        let mut outcomes = Vec::new();
        drain_until_completes(&scans, &root, 1, Duration::from_secs(10), &mut outcomes);

        // The UI's per-frame poll fires the single deferred follow-up; the
        // gated walk needs one more release to finish it.
        paths.poll();
        release.send(()).expect("follow-up walk released");
        drain_until_completes(&scans, &root, 2, Duration::from_secs(10), &mut outcomes);
        assert_eq!(
            completes_for(&outcomes, &root),
            2,
            "mid-scan changes must collapse into exactly one follow-up"
        );
    }

    #[test]
    fn test_library_paths_stop_watching_drops_pending_follow_up() {
        use riff_backend::app::scan_service::Scans;
        use std::time::{Duration, Instant};

        let (scans, release) = gated_scan_service();
        let (mut paths, _dir, root) = watched_paths(scans.clone());

        paths.on_fs_events(&[root.join("initial.mp3")]);
        let start = Instant::now();
        while !scans.is_scanning(&root) {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "scan never started"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        paths.on_fs_events(&[root.join("deferred.mp3")]);

        release.send(()).expect("walk released");
        let mut outcomes = Vec::new();
        drain_until_completes(&scans, &root, 1, Duration::from_secs(10), &mut outcomes);

        // Unwatching the root removes its pending state: no follow-up ever
        // fires, even though changes landed mid-scan.
        let mut settings = crate::mocks::MockSettingsStore::default();
        paths.set_watch(&root, false, &mut settings);
        paths.poll();
        std::thread::sleep(Duration::from_millis(300));
        outcomes.extend(scans.poll());
        assert_eq!(
            completes_for(&outcomes, &root),
            1,
            "unwatch must remove the pending follow-up"
        );
    }

    #[test]
    fn test_library_paths_unwatchable_root_reports_warning_diagnostic() {
        use riff_backend::app::state::WatchState;

        let (scans, _watch_rx) = instant_scan_service();
        let (mut paths, dir, _root) = watched_paths(scans);

        // A nonexistent path cannot be watched; the failed start becomes the
        // UI's `WatchState::Warning` diagnostic, the same fact read from the
        // surviving public operation.
        let missing = dir.path().join("does-not-exist");
        let mut settings = crate::mocks::MockSettingsStore::default();
        paths.set_watch(&missing, true, &mut settings);

        match paths.watch_state(&missing) {
            WatchState::Warning(reason) => assert!(
                reason.contains("Watch failed") && reason.len() > "Watch failed".len(),
                "warning diagnostic must carry the reason: {reason}"
            ),
            other => panic!("an unwatchable root must be a Warning, got {other:?}"),
        }
    }

    #[test]
    fn test_audio_buffer_simulation() {
        // Simulate audio buffer operations (the real output buffer is
        // `Arc<Mutex<VecDeque<f32>>>`, so we mirror the element type here).
        use std::collections::VecDeque;
        use std::sync::{Arc, Mutex};

        let buffer = Arc::new(Mutex::new(VecDeque::<f32>::new()));
        let samples = [0.1, 0.2, 0.3, 0.4];

        // Simulate writing samples
        {
            let mut buf = buffer.lock_or_recover();
            buf.extend(samples.iter());
        }

        // Simulate reading samples
        {
            let buf = buffer.lock_or_recover();
            assert_eq!(buf.len(), 4);
            assert!(crate::test_utils::float_close(buf[0], 0.1));
            assert!(crate::test_utils::float_close(buf[3], 0.4));
        }
    }
}

/// End-to-end proof for the Composition Root seam (backend-crate-split
/// issue 08): one constructor call wires real adapters into real ports,
/// spawns the worker threads, and the frontend-facing handles observe the
/// results through their existing public seams — never through internals.
#[cfg(test)]
mod composition_root_tests {
    use crate::app::MutexExt;
    use crate::domain::TrackId;
    use riff_backend::app::events::{BackendEvent, NoticeSeverity, NoticeSource};
    use riff_backend::app::scan_service::ScanOutcome;
    use riff_backend::app::tag_edit_service::TagEditRequest;
    use riff_backend::app::traits::TagEdit;
    use riff_backend::composition::{AppRuntime, RuntimeLifecycle};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    /// How long any single shutdown may take before this suite calls it
    /// wedged. Generous next to the 10 ms poll the workers return on, so a
    /// loaded machine does not turn a slow join into a failure.
    const SHUTDOWN_BUDGET: Duration = Duration::from_secs(10);

    /// Write a tiny but fully valid PCM WAV file (0.1 s of mono 8 kHz audio)
    /// so the real scanner and metadata-reader adapters have a real audio
    /// file to work on.
    fn write_minimal_wav(path: &Path) {
        const SAMPLES: u32 = 800; // 0.1 s at 8 kHz
        let data_size = SAMPLES * 2; // 16-bit mono
        let mut bytes = Vec::with_capacity(44 + data_size as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
        bytes.extend_from_slice(&8000u32.to_le_bytes()); // sample rate
        bytes.extend_from_slice(&16000u32.to_le_bytes()); // byte rate
        bytes.extend_from_slice(&2u16.to_le_bytes()); // block align
        bytes.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_size.to_le_bytes());
        for i in 0..SAMPLES {
            let sample = ((i % 100) as i16).wrapping_mul(64);
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(path, bytes).expect("temp WAV fixture must be writable");
    }

    /// Poll `probe` until it yields a value, bounded so a wedged worker
    /// thread fails the test instead of hanging it.
    fn poll_until<T>(budget: Duration, what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
        let start = Instant::now();
        loop {
            if let Some(value) = probe() {
                return value;
            }
            assert!(
                start.elapsed() < budget,
                "never observed {what} within budget"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Shuts a spawned runtime's worker threads down on the way out of scope,
    /// panics included.
    ///
    /// A test that spawns real worker threads must never leave them running
    /// for the next test in the same process, and an assertion failure in the
    /// middle of a test body would otherwise skip the shutdown entirely.
    struct LifecycleGuard(RuntimeLifecycle);

    impl Drop for LifecycleGuard {
        fn drop(&mut self) {
            self.0.shutdown();
        }
    }

    /// Run `shutdown` on a helper thread and wait for it to return within
    /// [`SHUTDOWN_BUDGET`].
    ///
    /// A wedged join then fails the calling test with a message naming the
    /// join order, instead of hanging the suite with no output at all.
    fn shutdown_within_budget(mut lifecycle: RuntimeLifecycle, what: &str) {
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            lifecycle.shutdown();
            let _ = done_tx.send(());
        });
        assert!(
            done_rx.recv_timeout(SHUTDOWN_BUDGET).is_ok(),
            "{what}: shutdown() never returned within {SHUTDOWN_BUDGET:?}, so at least one \
             worker thread is still running. Workers are joined in dependency order — audio \
             engine, playback coordinator, library scan worker, tag-edit worker, cover worker, \
             filesystem-event forwarder — so the first stage still running is the one that hung"
        );
    }

    /// Shutting down while a scan root and every analysis pass are queued or
    /// running raises the stop levers, cancels the one root `CancelToken` (so
    /// pending permit waits and in-flight work abort), and joins every worker
    /// — including the load monitor — inside the bounded shutdown budget.
    #[test]
    fn test_shutdown_cancels_and_joins_all_background_workers_within_budget() {
        use riff_backend::app::FidelityCommand;
        use riff_backend::app::fingerprint_service::FingerprintCommand;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("riff.sqlite3");
        let music = dir.path().join("music");
        std::fs::create_dir_all(&music).unwrap();
        for i in 0..25 {
            write_minimal_wav(&music.join(format!("song_{i:02}.wav")));
        }

        let (mut rt, lifecycle) =
            AppRuntime::spawn(&db_path).expect("runtime must spawn over a fresh store");

        // Put real work on every background seam: a multi-batch scan root, a
        // library-wide ReplayGain pass, a library-wide Fidelity pass, the
        // Fingerprint Pass, and a Fidelity inspection. Shutdown must cancel
        // the root token so any permit wait returns promptly and every worker
        // joins inside the budget.
        rt.scans.request(music.clone());
        rt.passes
            .submit(riff_backend::app::PassCommand::LibraryWide {
                track_values: true,
                album_values: true,
                force: false,
            });
        rt.fidelity.submit(FidelityCommand::LibraryWide {
            force: false,
            deep_verify: false,
        });
        rt.fingerprints.submit(FingerprintCommand::RunPass);
        rt.fidelity_inspect
            .inspect(TrackId::from_path(&music.join("song_00.wav")));

        shutdown_within_budget(
            lifecycle,
            "a runtime with a scan and every analysis pass queued",
        );

        // The interrupted work leaves the store consistent and readable.
        let counts = rt.session_views.sidebar_counts(1);
        assert!(counts.tracks <= 25);
        assert_eq!(
            rt.session_views
                .track_count("", riff_backend::app::state::TrackSort::default()),
            counts.tracks,
            "the store stays consistent after shutdown cancelled the scan and passes"
        );
    }

    /// The Settings Library pane's persisted scan options flow through the
    /// real composition into the scan pipeline (design-handoff issue 12):
    /// disabled formats are never indexed, hidden entries are skipped, and
    /// the completed scan records its summary for the pane's LAST FULL SCAN
    /// card. No restart, no extra wiring — the pane writes the store, the
    /// scan worker reads it.
    #[test]
    fn test_persisted_scan_options_drive_the_real_scan_pipeline() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("riff.sqlite3");
        let music = dir.path().join("music");
        let hidden = music.join(".hidden");
        std::fs::create_dir_all(&hidden).unwrap();
        write_minimal_wav(&music.join("kept.wav"));
        write_minimal_wav(&music.join("dropped.mp3"));
        write_minimal_wav(&hidden.join("buried.wav"));

        let (mut rt, lifecycle) =
            AppRuntime::spawn(&db_path).expect("runtime must spawn over a fresh store");
        let _lifecycle = LifecycleGuard(lifecycle);

        // The pane's persisted options: index WAV only, keep the historical
        // skip-hidden default.
        rt.settings
            .save_scalars(&riff_backend::app::state::ScalarSettings {
                scan_formats: vec!["wav".to_string()],
                ..Default::default()
            })
            .expect("saving the scan options must work");

        rt.scans.request(music.clone());
        poll_until(Duration::from_secs(10), "scan Complete", || {
            rt.scans.poll().into_iter().any(|outcome| {
                matches!(outcome, ScanOutcome::Complete { ref path, .. } if path.as_path() == music)
            })
            .then_some(())
        });

        // Only the enabled format inside the walk got indexed; the hidden
        // directory stayed out.
        let counts = rt.session_views.sidebar_counts(1);
        assert_eq!(
            counts.tracks, 1,
            "disabled formats and hidden entries are not indexed"
        );

        // The completed scan's summary is what the pane's LAST FULL SCAN
        // card renders.
        let summary = rt
            .session_views
            .last_full_scan_summary()
            .expect("a completed scan records its summary");
        assert_eq!(
            summary.files, 1,
            "the summary counts what the walk discovered"
        );
        assert_eq!(summary.errors, 0, "real audio files index cleanly");
    }

    #[test]
    fn test_composition_root_spawns_real_adapters_and_worker_threads_run() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("riff.sqlite3");
        let music = dir.path().join("music");
        std::fs::create_dir_all(&music).unwrap();
        write_minimal_wav(&music.join("song_a.wav"));
        write_minimal_wav(&music.join("song_b.wav"));

        // The seam under test: one spawn over a scratch Application Store.
        let (mut rt, lifecycle) =
            AppRuntime::spawn(&db_path).expect("runtime must spawn over a fresh store");
        let _lifecycle = LifecycleGuard(lifecycle);

        // The audio pipeline runs: a Play command for a missing track travels
        // the UI transport into the audio-engine thread, comes back as a
        // playback error, and lands on the event inbox as a typed notice
        // relayed by the coordinator thread.
        rt.ui_transport
            .play(TrackId("missing-track.mp3".to_string()));
        let notice = poll_until(
            Duration::from_secs(10),
            "typed playback error notice",
            || {
                rt.backend_events
                    .lock_or_recover()
                    .events()
                    .into_iter()
                    .find_map(|ev| match ev {
                        BackendEvent::TypedNotice(payload)
                            if payload.source() == NoticeSource::Playback =>
                        {
                            Some(payload)
                        }
                        _ => None,
                    })
            },
        );
        assert_eq!(notice.severity(), NoticeSeverity::Error);
        assert!(
            matches!(
                notice,
                riff_backend::app::events::NoticePayload::PlaybackError { .. }
            ),
            "the playback failure arrives as the typed playback-error variant: {notice:?}"
        );

        // The scan pipeline runs: real walker, real metadata reader, and
        // real durable SQLite commits on the scan-worker thread, driven
        // through the same `Scans` seam the UI holds.
        rt.scans.request(music.clone());
        let total = poll_until(Duration::from_secs(10), "scan complete", || {
            rt.scans
                .poll()
                .into_iter()
                .find_map(|outcome| match outcome {
                    ScanOutcome::Complete {
                        path, total_files, ..
                    } if path == music => Some(total_files),
                    _ => None,
                })
        });
        assert_eq!(total, 2, "every fixture file discovered");

        // The read seam observes the committed scan through the store's
        // session generations, and the event inbox relays the library change
        // the store announced on its change channel.
        poll_until(
            Duration::from_secs(10),
            "committed tracks in SessionViews",
            || {
                (rt.session_views
                    .track_count("", riff_backend::app::state::TrackSort::default())
                    == 2)
                    .then_some(())
            },
        );
        poll_until(
            Duration::from_secs(10),
            "LibraryChanged on the event inbox",
            || {
                rt.backend_events
                    .lock_or_recover()
                    .events()
                    .into_iter()
                    .any(|ev| matches!(ev, BackendEvent::LibraryChanged { .. }))
                    .then_some(())
            },
        );
    }

    /// A Library Path's Watch State is honoured on the restore edge: a relaunch
    /// over a store that recorded `Enabled` has that root being watched by the
    /// time `spawn` returns — no frame drawn, no window open, and the real
    /// `notify` watcher rather than a stand-in.
    ///
    /// `Enabled` is only reachable by a `start_watching` that succeeded, so
    /// this asserts the watcher is running and not merely that a row was read.
    #[test]
    fn test_a_relaunched_watched_library_path_is_watched_before_any_frame_is_drawn() {
        use riff_backend::app::state::WatchState;
        use riff_backend::app::store::SettingsStore;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("riff.sqlite3");
        let music = dir.path().join("music");
        std::fs::create_dir_all(&music).unwrap();

        // The previous run's store: the user watched this folder, so its
        // Watch State row says so.
        {
            let (changes_tx, _changes_rx) = crossbeam_channel::unbounded();
            let store = riff_infra::store::SqliteStore::open_and_migrate(&db_path, changes_tx)
                .expect("scratch store must open");
            let mut settings: Box<dyn SettingsStore> = Box::new(store);
            settings
                .save_library_paths(std::slice::from_ref(&music))
                .expect("the Library Path row must save");
            settings
                .save_watch_states(&std::collections::HashMap::from([(
                    music.clone(),
                    WatchState::Enabled,
                )]))
                .expect("the Watch State row must save");
        }

        let (rt, lifecycle) =
            AppRuntime::spawn(&db_path).expect("runtime must spawn over the store just written");
        let _lifecycle = LifecycleGuard(lifecycle);

        assert_eq!(
            rt.library
                .lock_or_recover()
                .library_paths
                .watch_state(&music),
            WatchState::Enabled,
            "the restored Watch State is a live verdict, and the runtime reached it without \
             any frame being drawn"
        );
    }

    /// The runtime owns thread death as well as birth: `shutdown` ends every
    /// worker it spawned and waits for each one to return.
    #[test]
    fn test_shutdown_joins_every_worker_thread() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("riff.sqlite3");

        // The runtime half stays alive across the shutdown. That is the
        // realistic case — the window closes while the handles the app
        // rendered with still exist — and the one where a worker could
        // deadlock on state the frontend still holds.
        let (_rt, lifecycle) =
            AppRuntime::spawn(&db_path).expect("runtime must spawn over a fresh store");

        shutdown_within_budget(lifecycle, "a freshly spawned runtime");
    }

    /// The Composition Root wires the real Fidelity analyzer, file source
    /// stamps, shared store handle, and targeted pass into the analysis worker
    /// exposed on `AppRuntime.fidelity`.
    #[test]
    fn test_composition_root_runs_targeted_fidelity_analysis_through_the_real_worker() {
        use riff_backend::app::FidelityCommand;
        use riff_persistence::fidelity::FidelityStatus;
        use riff_persistence::store::FidelityStore;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("riff.sqlite3");
        let music = dir.path().join("music");
        std::fs::create_dir_all(&music).unwrap();
        let wav = music.join("song.wav");
        write_minimal_wav(&wav);

        let (rt, lifecycle) =
            AppRuntime::spawn(&db_path).expect("runtime must spawn over a fresh store");
        let _lifecycle = LifecycleGuard(lifecycle);

        rt.scans.request(music.clone());
        poll_until(Duration::from_secs(10), "scan Complete", || {
            rt.scans
                .poll()
                .into_iter()
                .any(|outcome| {
                    matches!(outcome, ScanOutcome::Complete { ref path, .. } if path.as_path() == music)
                })
                .then_some(())
        });

        let track_id = TrackId::from_path(&wav);
        rt.fidelity.submit(FidelityCommand::Track(track_id.clone()));
        let report = poll_until(
            Duration::from_secs(30),
            "targeted fidelity analysis outcome",
            || rt.fidelity.poll(),
        );
        assert_eq!(report.analyzed, 1);
        assert_eq!(report.failed, 0);
        assert_eq!(report.first_failure, None);
        assert!(
            !rt.fidelity.is_running(),
            "the worker is idle after the command"
        );

        // The row landed through the shared store handle, readable from a
        // fresh connection over the same database file.
        let (changes_tx, changes_rx) = crossbeam_channel::unbounded();
        let store = riff_infra::store::SqliteStore::open_and_migrate(&db_path, changes_tx)
            .expect("the store reopens");
        drop(changes_rx);
        let row = store
            .track_fidelity(&track_id)
            .expect("the fidelity row reads")
            .expect("the targeted run stored a row");
        assert_eq!(row.status, FidelityStatus::Ready);
        assert_eq!(
            row.analysis_version,
            riff_library::app::fidelity::FIDELITY_ANALYSIS_VERSION
        );
        assert_eq!(
            row.source_len,
            std::fs::metadata(&wav).expect("fixture metadata").len()
        );
        assert!(row.facts.is_some(), "a Ready row carries its facts");
    }

    /// A missing Track reports the missing reason through the real worker and
    /// store, and the fidelity worker joins on shutdown like every other one.
    #[test]
    fn test_shutdown_joins_the_fidelity_worker_after_a_command() {
        use riff_backend::app::FidelityCommand;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("riff.sqlite3");
        let (rt, lifecycle) =
            AppRuntime::spawn(&db_path).expect("runtime must spawn over a fresh store");

        rt.fidelity
            .submit(FidelityCommand::Track(TrackId("missing.wav".to_string())));
        let report = poll_until(
            Duration::from_secs(10),
            "missing-track fidelity outcome",
            || rt.fidelity.poll(),
        );
        assert_eq!(report.analyzed, 0);
        assert_eq!(report.failed, 0);
        assert_eq!(
            report.first_failure.as_deref(),
            Some("Track is no longer in the Library")
        );

        shutdown_within_budget(lifecycle, "a runtime with the fidelity worker");
    }

    /// Every join handle is `Option`-wrapped and taken before it is joined, so
    /// shutting down twice is not an error and not a second join.
    #[test]
    fn test_second_shutdown_is_a_no_op() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("riff.sqlite3");
        let (_rt, mut lifecycle) =
            AppRuntime::spawn(&db_path).expect("runtime must spawn over a fresh store");

        lifecycle.shutdown();

        // Anything other than an immediate return fails here — a double-join
        // panic, or simply blocking on a handle that is already joined.
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            lifecycle.shutdown();
            let _ = done_tx.send(());
        });
        assert!(
            done_rx.recv_timeout(SHUTDOWN_BUDGET).is_ok(),
            "a second shutdown() must return immediately: every join handle has already been \
             taken, so there is nothing left to wait on"
        );
    }

    /// Cancelling a scan in flight must not roll work back. The domain
    /// contract is durability per batch — the batches that committed stay —
    /// so this asserts consistency, not a count.
    #[test]
    fn test_scan_in_flight_during_shutdown_keeps_its_committed_batches() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("riff.sqlite3");
        let music = dir.path().join("music");
        std::fs::create_dir_all(&music).unwrap();
        // More files than one ~10-track batch, so a cancellation can land at a
        // batch boundary rather than after the whole walk.
        for i in 0..25 {
            write_minimal_wav(&music.join(format!("song_{i:02}.wav")));
        }

        let (mut rt, lifecycle) =
            AppRuntime::spawn(&db_path).expect("runtime must spawn over a fresh store");

        // Request the scan and shut down immediately. Whichever side wins the
        // race, shutdown must return and the store must still be usable.
        rt.scans.request(music.clone());

        shutdown_within_budget(lifecycle, "a runtime with a scan in flight");

        let counts = rt.session_views.sidebar_counts(1);
        assert!(
            counts.tracks <= 25,
            "an interrupted scan cannot have committed more tracks than the fixture holds, \
             got {}",
            counts.tracks
        );
        assert_eq!(
            rt.session_views
                .track_count("", riff_backend::app::state::TrackSort::default()),
            counts.tracks,
            "the store stays consistent after a shutdown that raced a scan: the sidebar count \
             and the track list must still agree"
        );
    }

    /// The Fingerprint Pass runs over the real composition: scanned Tracks
    /// are decoded by the real `chromaprint-next` adapter, stored as typed
    /// rows, and reported through the `Fingerprints` seam. A short clip lands
    /// as `too_short`; a current pass skips both; replacing a file's bytes
    /// makes its changed stamp select it again and land as `unreadable`.
    #[test]
    fn test_composition_root_runs_the_fingerprint_pass_and_stores_typed_rows() {
        use riff_backend::app::fingerprint_service::FingerprintCommand;
        use riff_persistence::fingerprint::{FingerprintQueryStore, FingerprintStatus};
        use riff_persistence::store::LibraryQueryStore;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("riff.sqlite3");
        let music = dir.path().join("music");
        std::fs::create_dir_all(&music).unwrap();
        // Real encoded fixtures from the committed Gate 0 corpus: a 15 s FLAC
        // and a 0.8 s clip below the fingerprint minimum. The scan indexes
        // both (their metadata reads cleanly), so one pass produces `ready`
        // and `too_short`.
        let corpus =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/duplicate-detection/audio");
        let main_path = music.join("main.flac");
        std::fs::copy(corpus.join("main.flac"), &main_path).expect("copy the FLAC fixture");
        std::fs::copy(corpus.join("too_short.flac"), music.join("too_short.flac"))
            .expect("copy the short fixture");

        let (rt, lifecycle) =
            AppRuntime::spawn(&db_path).expect("runtime must spawn over a fresh store");
        let _lifecycle = LifecycleGuard(lifecycle);

        rt.scans.request(music.clone());
        poll_until(Duration::from_secs(10), "scan Complete", || {
            rt.scans
                .poll()
                .into_iter()
                .any(|outcome| matches!(outcome, ScanOutcome::Complete { ref path, .. } if path.as_path() == music))
                .then_some(())
        });

        rt.fingerprints.submit(FingerprintCommand::RunPass);
        let report = poll_until(Duration::from_secs(30), "fingerprint pass outcome", || {
            rt.fingerprints.poll()
        });
        assert_eq!(report.fingerprinted, 2, "both Tracks analyzed");
        assert_eq!(report.ready, 1, "the FLAC fixture produced a fingerprint");
        assert_eq!(report.too_short, 1, "the short clip is too_short");
        assert_eq!(report.unreadable, 0);
        assert_eq!(report.failed, 0);
        assert_eq!(report.matched, 1, "the pass also matched the ready row");
        assert_eq!(report.match_pending, 0);
        assert!(!report.cancelled);

        // The rows are in the store with the typed statuses, readable through
        // a fresh handle over the same DB.
        let (changes_tx, changes_rx) = crossbeam_channel::unbounded();
        let store = riff_infra::store::SqliteStore::open_and_migrate(&db_path, changes_tx)
            .expect("the store reopens");
        drop(changes_rx);
        let ids = store.all_track_ids().expect("track ids");
        assert_eq!(ids.len(), 2);
        let flac_id = TrackId::from_path(&main_path);
        let record = store
            .fingerprint_record(&flac_id)
            .expect("record read")
            .expect("ready row exists");
        assert_eq!(record.status, FingerprintStatus::Ready);
        assert!(record.fingerprint.is_some_and(|blob| !blob.is_empty()));
        assert!(record.matched, "the pass completed matching for the row");
        let short_id = TrackId::from_path(&music.join("too_short.flac"));
        let short = store
            .fingerprint_record(&short_id)
            .expect("record read")
            .expect("too_short row exists");
        assert_eq!(short.status, FingerprintStatus::TooShort);
        assert!(short.fingerprint.is_none());

        // A second pass decodes nothing: the current `ready` row is already
        // matched and the current `too_short` row is skipped.
        rt.fingerprints.submit(FingerprintCommand::RunPass);
        let second = poll_until(Duration::from_secs(10), "second pass outcome", || {
            rt.fingerprints.poll()
        });
        assert_eq!(second.fingerprinted, 0);
        assert_eq!(second.match_pending, 0);
        assert_eq!(second.skipped, 2);

        // Replacing the file behind the same path changes its source stamp:
        // only that Track is selected again, and the corrupt bytes land as
        // `unreadable` replacing the old ready row.
        std::fs::copy(corpus.join("corrupt.mp3"), &main_path)
            .expect("replace the FLAC fixture with corrupt bytes");
        rt.fingerprints.submit(FingerprintCommand::RunPass);
        let third = poll_until(Duration::from_secs(10), "third pass outcome", || {
            rt.fingerprints.poll()
        });
        assert_eq!(third.fingerprinted, 1, "only the changed Track is analyzed");
        assert_eq!(third.unreadable, 1);
        assert_eq!(third.skipped, 1, "the unchanged too_short row is skipped");
        let replaced = store
            .fingerprint_record(&flac_id)
            .expect("record read")
            .expect("unreadable row replaced the ready row");
        assert_eq!(replaced.status, FingerprintStatus::Unreadable);
        assert!(replaced.error.is_some());
        assert!(replaced.fingerprint.is_none());
        assert!(!replaced.matched);
    }

    /// The UI keeps its front-end handles after shutdown, and a frame can
    /// still run before the process exits. Each seam must answer — never
    /// block, never panic. The workers are only ever poked through those
    /// seams, so this is also the check that no front end reaches into a
    /// worker that is already gone.
    #[test]
    fn test_service_front_ends_do_not_hang_after_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("riff.sqlite3");
        let (rt, mut lifecycle) =
            AppRuntime::spawn(&db_path).expect("runtime must spawn over a fresh store");

        lifecycle.shutdown();

        let scans = rt.scans;
        let tag_edits = rt.tag_edits;
        let covers = rt.covers;
        let fingerprints = rt.fingerprints;

        // Run on a helper thread so a wedged front end fails this test rather
        // than hanging the suite.
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let nowhere = PathBuf::from("/riff/shutdown/does/not/exist");

            scans.request(nowhere.clone());
            let _ = scans.poll();

            tag_edits.submit(TagEditRequest {
                track_id: TrackId("gone.wav".to_string()),
                edit: TagEdit::default(),
                replaygain: Default::default(),
            });
            let _ = tag_edits.poll();

            let track_id = TrackId("gone.wav".to_string());
            covers.request(
                track_id,
                nowhere,
                riff_library::app::traits::RequestedSize {
                    width: 64,
                    height: 64,
                },
            );
            let _ = covers.poll();

            fingerprints
                .submit(riff_backend::app::fingerprint_service::FingerprintCommand::RunPass);
            fingerprints.cancel();
            let _ = fingerprints.is_running();
            let _ = fingerprints.poll_progress();
            let _ = fingerprints.poll();
            let _ = fingerprints.poll_clear();

            let _ = done_tx.send(());
        });

        assert!(
            done_rx.recv_timeout(SHUTDOWN_BUDGET).is_ok(),
            "the scan, tag-edit, cover and fingerprint front ends must all return after \
             shutdown; one of them is still blocked, which means it is waiting on a worker \
             that has already exited"
        );
    }
}
