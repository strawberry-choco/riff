//! N3's backend bridge, driven headless over the mock runtime.
//!
//! The bridge's concrete `AppRuntime` composes over this crate's mock ports
//! directly (every field is a port handle the `composed_shell` twin already
//! wires), so no seam was invented: the test component below builds the
//! runtime from the mocks, the pump (`riff_gui_bridge::install`) is
//! installed once, and `nsh_testing::Headless` drives the buttons and reads
//! the readout the way a user would.
//!
//! The one engine-side stand-in: the mock runtime's playback "engine" is a
//! command-applier thread (the session semantics of `Play`/`Seek`/`Next`/
//! `AddToQueue` written straight onto the shared session). The real
//! `AudioEngine` over `MockAudioOutput` has no consumer backpressure — its
//! decode loop drains the whole scripted track to EOF in milliseconds and
//! `TrackEnded` parks playback — so the `Playing` state it produces is
//! unobservable at a readout. The bridge path under test (command → session
//! → pump → signal) is unchanged by that substitution; the real engine's own
//! semantics stay with `app_tests`' engine-loop suite.
//!
//! Every assertion below is a readout change, and the pump is the only
//! writer of the signals the readout renders (P0 correction 20: writes
//! happen strictly outside the `stored` borrow — this suite is the
//! regression gate; a write inside the borrow panics the engine thread and
//! fails every test here).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::{MockRuntime, mock_runtime};
use crossbeam_channel::{Receiver, unbounded};
use nsh_base::button;
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use riff_backend::app::cover_service::ClearCacheOutcome;
use riff_backend::app::events::BackendEvents;
use riff_backend::app::fingerprint_service::ClearReport;
use riff_backend::app::replaygain_pass::PassReport;
use riff_backend::app::state::{LibrarySession, PlaybackQueue, PlaybackSession, PlaybackState};
use riff_backend::app::store::{FidelityStore, LibraryCounts, LibraryMutationStore, StoreChanged};
use riff_backend::app::transport::{ChannelTransport, Transport};
use riff_backend::app::update_check::{UpdateCheck, UpdateCheckOutcome, run_update_check_worker};
use riff_backend::app::views::SessionViews;
use riff_backend::app::worker_channel::worker_channel;
use riff_backend::domain::messages::{CommonKey, DetailMessage};
use riff_backend::domain::{PlaybackCommand, Track, TrackId};
use riff_gui_bridge::{UiModel, install};
use riff_gui_model::UpdateCheckState;
use riff_gui_screens::library::search;
use riff_infra::store::SqliteStore;
use riff_library::app::fidelity::FIDELITY_ANALYSIS_VERSION;
use riff_persistence::fidelity::{FidelityStatus, TrackFidelity};

use crate::MutexExt;
use crate::mocks::{
    FakeTagEdits, MockLibraryQueryStore, MockPlaylistStore, MockScans, MockSettingsStore,
    RecordingCovers, RecordingFingerprints, RecordingPasses, SettingsCall,
};
use crate::test_utils::create_test_track_with_metadata;

// --- The mock runtime ------------------------------------------------------

/// How long the applier's tracks "are", so a seek has a total to clamp
/// against the way the engine's decoder-provided duration would.
const PROBE_TRACK_DURATION: Duration = Duration::from_secs(120);

/// The two tracks the mock store carries: titles and artists the readout
/// renders, so the tests can assert on words, not ids.
pub(crate) fn probe_tracks() -> (Track, Track) {
    let one = create_test_track_with_metadata(
        "/music/probe/one.wav",
        "/music/probe/one.wav",
        "Probe Artist",
        "Probe One",
        "Probe Album",
    );
    let two = create_test_track_with_metadata(
        "/music/probe/two.wav",
        "/music/probe/two.wav",
        "Probe Artist",
        "Probe Two",
        "Probe Album",
    );
    (one, two)
}

/// The mock runtime's playback engine: drain commands and write their
/// session semantics. Runs parked forever on its own thread, exactly like
/// `app_tests`' engine harness leaves its own.
pub(crate) fn spawn_command_applier(
    cmd_rx: Receiver<PlaybackCommand>,
    state: Arc<Mutex<PlaybackSession>>,
    library_ids: Vec<TrackId>,
) {
    std::thread::spawn(move || {
        while let Ok(command) = cmd_rx.recv() {
            let mut session = state.lock_or_recover();
            match command {
                PlaybackCommand::Play(id) | PlaybackCommand::PlayAlbum(id) => {
                    session.queue = PlaybackQueue::new(vec![id]);
                    session.current_position.total = Some(PROBE_TRACK_DURATION);
                    session.playback_state = PlaybackState::Playing;
                }
                PlaybackCommand::PlayRandom => {
                    let pick = library_ids
                        .first()
                        .cloned()
                        .expect("the probe library is never empty");
                    session.queue = PlaybackQueue::new(vec![pick]);
                    session.current_position.total = Some(PROBE_TRACK_DURATION);
                    session.playback_state = PlaybackState::Playing;
                }
                PlaybackCommand::Pause => session.playback_state = PlaybackState::Paused,
                PlaybackCommand::Resume => session.playback_state = PlaybackState::Playing,
                PlaybackCommand::Stop => session.playback_state = PlaybackState::Stopped,
                PlaybackCommand::Seek(target) => session.current_position.current = target,
                PlaybackCommand::SetVolume(volume) => session.current_volume = volume,
                PlaybackCommand::Next => {
                    session.queue.current_index = session
                        .queue
                        .current_index
                        .and_then(|index| index.checked_add(1))
                        .filter(|index| *index < session.queue.tracks.len());
                }
                PlaybackCommand::Previous => {
                    session.queue.current_index = session
                        .queue
                        .current_index
                        .and_then(|index| index.checked_sub(1));
                }
                PlaybackCommand::PlayNext(id) => {
                    let at = session.queue.current_index.map_or(0, |index| index + 1);
                    session.queue.tracks.insert(at, id);
                }
                PlaybackCommand::AddToQueue(id) => {
                    session.queue.tracks.push(id);
                }
                PlaybackCommand::AddMany(ids) => session.queue.tracks.extend(ids),
                // The three upcoming-scoped edits ride the domain methods,
                // exactly like the production engine arms — the applier's
                // duplicates of the simpler commands are the harness's
                // shortcut, not a second implementation to drift.
                PlaybackCommand::ClearUpcoming => session.queue.clear_upcoming(),
                PlaybackCommand::RemoveUpcoming(position) => {
                    let _ = session.queue.remove_upcoming(position);
                }
                PlaybackCommand::PromoteUpcoming(position) => {
                    let _ = session.queue.promote_upcoming(position);
                }
                PlaybackCommand::PlayPause => match session.playback_state {
                    PlaybackState::Playing => session.playback_state = PlaybackState::Paused,
                    _ => session.playback_state = PlaybackState::Playing,
                },
            }
        }
    });
}

/// One scripted reply for [`FakeUpdateCheck`].
#[derive(Clone)]
enum FakeReply {
    /// The port settles with this outcome.
    Outcome(UpdateCheckOutcome),
    /// Simulates a timeout or transport error, which the production adapter
    /// reduces to `Unavailable` (and debug-logs) before it reaches the port.
    Timeout,
}

/// The headless test's fake `UpdateCheck` port.
///
/// Every `check()` call blocks on a gate until the test releases it, so the
/// intermediate `Checking` state is deterministic to observe before the
/// settled outcome reaches the pump. No network is ever touched.
#[derive(Clone)]
struct FakeUpdateCheck {
    next: Arc<Mutex<FakeReply>>,
    gate: Arc<(Mutex<bool>, Condvar)>,
    calls: Arc<AtomicUsize>,
    errors: Arc<AtomicUsize>,
}

impl FakeUpdateCheck {
    fn new() -> Self {
        Self {
            next: Arc::new(Mutex::new(FakeReply::Outcome(UpdateCheckOutcome::UpToDate))),
            gate: Arc::new((Mutex::new(false), Condvar::new())),
            calls: Arc::new(AtomicUsize::new(0)),
            errors: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Script the next reply and close the gate so the next request parks in
    /// `check()` until [`Self::release`].
    fn arm(&self, reply: FakeReply) {
        *self.next.lock_or_recover() = reply;
        let (lock, _) = &*self.gate;
        *lock.lock_or_recover() = false;
    }

    /// Open the gate so the parked `check()` call returns its scripted reply.
    fn release(&self) {
        let (lock, gate) = &*self.gate;
        *lock.lock_or_recover() = true;
        gate.notify_all();
    }
}

impl UpdateCheck for FakeUpdateCheck {
    fn check(&self) -> UpdateCheckOutcome {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let (lock, gate) = &*self.gate;
        let mut released = lock.lock_or_recover();
        while !*released {
            released = gate
                .wait(released)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        drop(released);
        match &*self.next.lock_or_recover() {
            FakeReply::Outcome(outcome) => outcome.clone(),
            FakeReply::Timeout => {
                self.errors.fetch_add(1, Ordering::SeqCst);
                UpdateCheckOutcome::Unavailable
            }
        }
    }
}

/// The test component: the mock runtime, the pump, and the readout-plus-
/// triggers UI. Everything lives on the engine thread (nsh signals are
/// `!Send`); the test thread asserts only through the screen.
#[component]
pub(crate) fn BridgeProbeApp() -> impl IntoElement {
    let (one, two) = probe_tracks();
    let library_ids = vec![one.id.clone(), two.id.clone()];

    // The playback session the pump reads; starts at half volume so a
    // volume step moves the scalar row the settings commit diffs.
    let playback = Arc::new(Mutex::new(PlaybackSession {
        current_volume: 0.5,
        ..PlaybackSession::default()
    }));

    // The command channel: the UI transport and the applier share it, the
    // same shape the Composition Root wires. The session-coupled transport
    // methods (`seek`, `set_volume`) run against the shared session, so the
    // trigger buttons hold their own `Arc` clones of it.
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), library_ids.clone());
    let session_for_playpause = Arc::clone(&playback);
    let session_for_seek = Arc::clone(&playback);
    let session_for_volume = Arc::clone(&playback);

    // The event inbox, with the two channels the store-side effects ride:
    // the store's Library and Fidelity generations and the coordinator's
    // notices. The triggers below send on them the way the real store and
    // coordinator do.
    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (change_tx, notice_tx) = crate::subscribe_backend_events(&backend_events);

    // A scratch real store behind the Fidelity trigger: a direct
    // `upsert_fidelity_batch` commits and sends `StoreChanged::Fidelity`
    // onto the same inbox channel the pump drains. Seeding its Track sends
    // one Library change, drained before the runtime is built so the
    // readout's revision starts at zero like a settled Library.
    let fidelity_dir = tempfile::tempdir().expect("fidelity scratch dir");
    let mut fidelity_store =
        SqliteStore::open_and_migrate(&fidelity_dir.path().join("riff.sqlite3"), change_tx.clone())
            .expect("fidelity scratch store opens");
    fidelity_store
        .apply_scan_batch(std::slice::from_ref(&one))
        .expect("the probe track seeds the fidelity store");
    let _ = backend_events.lock_or_recover().events();
    let fidelity_row = TrackFidelity {
        path: one.id.clone(),
        analysis_version: FIDELITY_ANALYSIS_VERSION,
        source_len: 0,
        source_mtime_nanos: 0,
        status: FidelityStatus::Failed,
        error: Some("probe".to_owned()),
        facts: None,
        computed_at_nanos: 1,
        finding_mask: 1 << 6,
        deep_outcome: None,
        deep_version: None,
        deep_scanned_at_nanos: None,
    };

    // The mock stores. The playlist generation handle is shared with the
    // component so its trigger can move it; the settings log is shared so
    // the readout can show what the pump's diff-commit landed.
    let query = MockLibraryQueryStore {
        library: [(one.id.clone(), one.clone()), (two.id.clone(), two.clone())]
            .into_iter()
            .collect(),
        flat: vec![one.clone(), two.clone()],
        library_counts: LibraryCounts {
            tracks: 2,
            artists: 1,
            albums: 1,
            genres: 1,
        },
        ..MockLibraryQueryStore::default()
    };
    let playlist = MockPlaylistStore::default();
    let playlist_gen = playlist.generation.clone();
    let settings_log: Arc<Mutex<Vec<SettingsCall>>> = Arc::new(Mutex::new(Vec::new()));
    let settings_log_line = Arc::clone(&settings_log);

    let views = SessionViews::new(
        Box::new(query),
        Box::new(playlist.clone()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );

    // The scan front end, kept as a handle so a trigger can queue the
    // outcomes the pump will poll.
    let scans = MockScans::default();
    let scans_progress = scans.clone();
    let scans_complete = scans.clone();
    let scans_manual = scans_complete.clone();
    let scans_fail = scans.clone();
    let scans_fail_manual = scans_fail.clone();
    let covers = RecordingCovers::new();
    let covers_line = covers.clone();
    let passes = RecordingPasses::default();
    let passes_line = passes.clone();
    let fingerprints = RecordingFingerprints::default();
    let fingerprints_line = fingerprints.clone();
    let library = Arc::new(Mutex::new(LibrarySession::default()));
    let library_for_flag = Arc::clone(&library);

    // The manual update check: the fake port runs on the real worker loop
    // and channel the Composition Root wires, so the test drives the port →
    // channel → pump path with no network. The gate makes `Checking`
    // observable before the outcome is released.
    let fake_update = FakeUpdateCheck::new();
    let update_calls = Arc::clone(&fake_update.calls);
    let update_errors = Arc::clone(&fake_update.errors);
    let update_port: Box<dyn UpdateCheck> = Box::new(fake_update.clone());
    let (update_checks, update_check_endpoint) = worker_channel::<(), UpdateCheckOutcome>();
    let update_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let update_stop_worker = Arc::clone(&update_stop);
    let _update_worker = std::thread::spawn(move || {
        run_update_check_worker(update_port, update_check_endpoint, &update_stop_worker);
    });

    let runtime = mock_runtime(MockRuntime {
        playback,
        library,
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx.clone())),
        scans: Box::new(scans),
        settings: Box::new(MockSettingsStore::with_shared_calls(settings_log)),
        playlists: Box::new(playlist),
        session_views: views,
        tag_edits: Box::new(FakeTagEdits::new()),
        passes: Box::new(passes),
        fingerprints: Box::new(fingerprints),
        covers: Box::new(covers),
        update_checks: Box::new(update_checks),
        ..Default::default()
    });

    // The bridge, exactly as the app builds it: model, pump, signal handles.
    let model = stored(UiModel::new(runtime, None));
    install(model);
    let state = model.with(|m| m.signals());
    let update_sig = state.update_check;
    let update_model = model;
    let update_arm_up_to_date = fake_update.clone();
    let update_arm_available = fake_update.clone();
    let update_arm_unavailable = fake_update.clone();
    let update_arm_timeout = fake_update.clone();
    let update_release = fake_update;
    let playback_sig = state.playback;
    let library_sig = state.library_revision;
    let playlist_sig = state.playlist_revision;
    let fidelity_sig = state.fidelity_revision;
    let covers_sig = state.covers;
    let notices_sig = state.notices;
    let toasts_sig = state.toasts;
    let list_revision_sig = state.list_revision;
    let cache_status_sig = state.cache_status;
    let pass_status_sig = state.pass_status;
    let pass_progress_sig = state.pass_progress;
    let fingerprint_status_sig = state.fingerprint_status;
    let fingerprint_progress_sig = state.fingerprint_progress;
    let model_for_query = model;
    let covers_ok = covers_line.clone();
    let covers_fail = covers_line;
    let passes_clean = passes_line.clone();
    let passes_skipped = passes_line.clone();
    let passes_cancelled = passes_line.clone();
    let passes_failed = passes_line.clone();
    let passes_progress = passes_line;
    let fingerprints_clean = fingerprints_line.clone();
    let fingerprints_failed = fingerprints_line.clone();
    let fingerprints_clear = fingerprints_line.clone();
    let fingerprints_clear_empty = fingerprints_line.clone();
    let fingerprints_progress = fingerprints_line;

    let transport = ChannelTransport::new(cmd_tx.clone());
    let transport_playpause = transport.clone();
    let transport_next = transport.clone();
    let transport_seek = transport.clone();
    let transport_add = transport.clone();
    let transport_volume = transport.clone();
    let add_target = library_ids[1].clone();
    let change_tx_lib = change_tx.clone();
    let notice_tx_line = notice_tx.clone();

    view()
        .flex_1()
        .flex_col()
        .gap_2()
        .p(px(16.0))
        .child(
            text(move || {
                let v = playback_sig.get();
                let duration = v
                    .duration_secs
                    .map_or("--".to_owned(), |d| format!("{d:.1}"));
                format!(
                    "{} pos {:.1} dur {duration} vol {:.2} muted {}",
                    state_word(v.state),
                    v.position_secs,
                    v.volume,
                    v.muted,
                )
            })
            .test_id("playback"),
        )
        .child(
            text(move || {
                let v = playback_sig.get();
                format!(
                    "queue {} of {} now {}",
                    v.queue_index,
                    v.queue_len,
                    v.current.as_ref().map_or_else(
                        || "nothing".to_owned(),
                        |track| track.metadata.title.clone().unwrap_or_default()
                    ),
                )
            })
            .test_id("queue"),
        )
        .child(
            text(move || {
                format!(
                    "lib {} pl {} fid {} covers {}",
                    library_sig.get(),
                    playlist_sig.get(),
                    fidelity_sig.get(),
                    covers_sig.get(),
                )
            })
            .test_id("revisions"),
        )
        .child(
            text(move || format!("list revision {}", list_revision_sig.get()))
                .test_id("list-revisions"),
        )
        .child(
            // The settings-commit count rides the volume read: a binding
            // re-runs only when a signal it reads changes (P0 correction
            // 21), and the volume is what a settings write moves.
            text(move || {
                let commits = settings_log_line
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .filter(|call| matches!(call, SettingsCall::Scalars))
                    .count();
                format!("vol {:.2} store {commits}", playback_sig.get().volume)
            })
            .test_id("store"),
        )
        .child(
            text(move || {
                notices_sig.get().last().map_or_else(
                    || "no notices".to_owned(),
                    |notice| format!("notice {}", riff_gui_bridge::toasts::notice_text(notice)),
                )
            })
            .test_id("notice"),
        )
        .child(
            text(move || {
                let toasts = toasts_sig.get();
                toasts.last().map_or_else(
                    || "no toasts".to_owned(),
                    |toast| {
                        format!(
                            "toast {:?} {} {} in {}",
                            toast.severity,
                            toast.title,
                            toast.body,
                            toasts.len()
                        )
                    },
                )
            })
            .test_id("toasts"),
        )
        .child(
            text(move || {
                cache_status_sig.get().map_or_else(
                    || "cache none".to_owned(),
                    |status| format!("cache {status}"),
                )
            })
            .test_id("cache-status"),
        )
        .child(
            text(move || {
                pass_status_sig
                    .get()
                    .map_or_else(|| "pass none".to_owned(), |status| format!("pass {status}"))
            })
            .test_id("pass-status"),
        )
        .child(
            text(move || {
                let (done, total) = pass_progress_sig.get();
                format!("progress {done}/{total}")
            })
            .test_id("pass-progress"),
        )
        .child(
            text(move || {
                fingerprint_status_sig.get().map_or_else(
                    || "fingerprint none".to_owned(),
                    |status| format!("fingerprint {status}"),
                )
            })
            .test_id("fingerprint-status"),
        )
        .child(
            text(move || {
                let (done, total) = fingerprint_progress_sig.get();
                format!("fingerprint-progress {done}/{total}")
            })
            .test_id("fingerprint-progress"),
        )
        .child(
            text(move || match update_sig.get() {
                UpdateCheckState::Idle => "update Idle".to_owned(),
                UpdateCheckState::Checking => "update Checking".to_owned(),
                UpdateCheckState::UpToDate => "update UpToDate".to_owned(),
                UpdateCheckState::Available { version } => format!("update Available {version}"),
                UpdateCheckState::Unavailable => "update Unavailable".to_owned(),
            })
            .test_id("update-state"),
        )
        .child(
            // Subscribes to the state signal so each transition re-runs this
            // binding and reads the fake's atomics fresh.
            text(move || {
                let _ = update_sig.get();
                format!(
                    "update-calls {} update-errors {}",
                    update_calls.load(Ordering::SeqCst),
                    update_errors.load(Ordering::SeqCst),
                )
            })
            .test_id("update-counts"),
        )
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(
                    button()
                        .test_id("play")
                        .on_press(move || transport.play_random())
                        .child(text("Play")),
                )
                .child(
                    button()
                        .test_id("playpause")
                        .on_press(move || {
                            transport_playpause
                                .play_pause(&session_for_playpause.lock_or_recover());
                        })
                        .child(text("PlayPause")),
                )
                .child(
                    button()
                        .test_id("next")
                        .on_press(move || transport_next.next())
                        .child(text("Next")),
                )
                .child(
                    button()
                        .test_id("seek")
                        .on_press(move || {
                            transport_seek.seek(&session_for_seek.lock_or_recover(), 1.0);
                        })
                        .child(text("Seek")),
                )
                .child(
                    button()
                        .test_id("add")
                        .on_press(move || transport_add.add_to_queue(add_target.clone()))
                        .child(text("Add")),
                )
                .child(
                    button()
                        .test_id("vol-up")
                        .on_press(move || {
                            transport_volume
                                .set_volume(&mut session_for_volume.lock_or_recover(), 0.6);
                        })
                        .child(text("VolUp")),
                )
                .child(
                    button()
                        .test_id("lib-change")
                        .on_press(move || {
                            let _ = change_tx_lib.send(StoreChanged::Library(3));
                        })
                        .child(text("LibChange")),
                )
                .child(
                    button()
                        .test_id("playlist-change")
                        .on_press(move || {
                            playlist_gen.bump();
                        })
                        .child(text("PlaylistChange")),
                )
                .child(
                    button()
                        .test_id("fidelity-change")
                        .on_press(move || {
                            let _keep = &fidelity_dir;
                            let _ = fidelity_store
                                .upsert_fidelity_batch(std::slice::from_ref(&fidelity_row));
                        })
                        .child(text("FidelityChange")),
                )
                .child(
                    button()
                        .test_id("notice")
                        .on_press(move || {
                            let _ = notice_tx_line.send(DetailMessage::new(
                                CommonKey::PlaybackError,
                                "the engine said something",
                            ));
                        })
                        .child(text("Notice")),
                )
                .child(
                    button()
                        .test_id("query")
                        .on_press(move || search::query_input(model_for_query, "probe"))
                        .child(text("Query")),
                )
                .child(
                    button()
                        .test_id("scan-progress")
                        .on_press(move || {
                            scans_progress.queue(riff_backend::app::ScanOutcome::Progress {
                                path: std::path::PathBuf::from("/music"),
                                files_found: 1_234,
                            });
                        })
                        .child(text("ScanProgress")),
                )
                .child(
                    button()
                        .test_id("scan-complete")
                        .on_press(move || {
                            scans_complete.queue(riff_backend::app::ScanOutcome::Complete {
                                path: std::path::PathBuf::from("/music"),
                                total_files: 1_234,
                                trigger: riff_backend::app::ScanTrigger::Automatic,
                            });
                        })
                        .child(text("ScanComplete")),
                )
                .child(
                    button()
                        .test_id("scan-complete-manual")
                        .on_press(move || {
                            scans_manual.queue(riff_backend::app::ScanOutcome::Complete {
                                path: std::path::PathBuf::from("/music"),
                                total_files: 111,
                                trigger: riff_backend::app::ScanTrigger::Manual,
                            });
                        })
                        .child(text("ScanCompleteManual")),
                )
                .child(
                    button()
                        .test_id("notifications-off")
                        .on_press(move || {
                            library_for_flag
                                .lock_or_recover()
                                .ui_flags
                                .system_notifications = false;
                        })
                        .child(text("NotificationsOff")),
                )
                .child(
                    button()
                        .test_id("scan-fail")
                        .on_press(move || {
                            scans_fail.queue(riff_backend::app::ScanOutcome::Failed {
                                path: std::path::PathBuf::from("/music"),
                                reason: "disk unavailable".to_owned(),
                                trigger: riff_backend::app::ScanTrigger::Automatic,
                            });
                        })
                        .child(text("ScanFail")),
                )
                .child(
                    button()
                        .test_id("scan-fail-manual")
                        .on_press(move || {
                            scans_fail_manual.queue(riff_backend::app::ScanOutcome::Failed {
                                path: std::path::PathBuf::from("/music"),
                                reason: "disk unavailable".to_owned(),
                                trigger: riff_backend::app::ScanTrigger::Manual,
                            });
                        })
                        .child(text("ScanFailManual")),
                )
                .child(
                    button()
                        .test_id("clear-ok")
                        .on_press(move || covers_ok.serve_clear(ClearCacheOutcome::Cleared))
                        .child(text("ClearOk")),
                )
                .child(
                    button()
                        .test_id("clear-fail")
                        .on_press(move || {
                            covers_fail.serve_clear(ClearCacheOutcome::Failed {
                                reason: "the disk is busy".to_owned(),
                            });
                        })
                        .child(text("ClearFail")),
                )
                .child(
                    button()
                        .test_id("pass-clean")
                        .on_press(move || {
                            passes_clean.serve_report(PassReport {
                                measured: 4,
                                skipped: 0,
                                ..PassReport::default()
                            });
                        })
                        .child(text("PassClean")),
                )
                .child(
                    button()
                        .test_id("pass-skipped")
                        .on_press(move || {
                            passes_skipped.serve_report(PassReport {
                                measured: 3,
                                skipped: 2,
                                ..PassReport::default()
                            });
                        })
                        .child(text("PassSkipped")),
                )
                .child(
                    button()
                        .test_id("pass-cancelled")
                        .on_press(move || {
                            passes_cancelled.serve_report(PassReport {
                                measured: 2,
                                skipped: 0,
                                cancelled: true,
                                ..PassReport::default()
                            });
                        })
                        .child(text("PassCancelled")),
                )
                .child(
                    button()
                        .test_id("pass-failed")
                        .on_press(move || {
                            passes_failed.serve_report(PassReport {
                                measured: 1,
                                skipped: 0,
                                failed: 1,
                                first_failure: Some("unreadable".to_owned()),
                                ..PassReport::default()
                            });
                        })
                        .child(text("PassFailed")),
                )
                .child(
                    button()
                        .test_id("pass-progress")
                        .on_press(move || passes_progress.serve_progress(3, 10))
                        .child(text("PassProgress")),
                )
                .child(
                    button()
                        .test_id("fingerprint-clean")
                        .on_press(move || {
                            fingerprints_clean.serve_report(
                                riff_backend::app::fingerprint_pass::FingerprintPassReport {
                                    fingerprinted: 3,
                                    ready: 2,
                                    too_short: 1,
                                    ..Default::default()
                                },
                            );
                        })
                        .child(text("FingerprintClean")),
                )
                .child(
                    button()
                        .test_id("fingerprint-failed")
                        .on_press(move || {
                            fingerprints_failed.serve_report(
                                riff_backend::app::fingerprint_pass::FingerprintPassReport {
                                    fingerprinted: 1,
                                    ready: 1,
                                    failed: 1,
                                    match_pending: 2,
                                    cancelled: true,
                                    first_failure: Some("unreadable".to_owned()),
                                    ..Default::default()
                                },
                            );
                        })
                        .child(text("FingerprintFailed")),
                )
                .child(
                    button()
                        .test_id("fingerprint-progress")
                        .on_press(move || fingerprints_progress.serve_progress(4, 10))
                        .child(text("FingerprintProgress")),
                )
                .child(
                    button()
                        .test_id("fingerprint-clear")
                        .on_press(move || {
                            fingerprints_clear.serve_clear(ClearReport {
                                root: std::path::PathBuf::from("/music-a"),
                                removed_tracks: 3,
                                bytes_reclaimed: 393_216,
                                vacuum_batches: 3,
                                error: None,
                            });
                        })
                        .child(text("FingerprintClear")),
                )
                .child(
                    button()
                        .test_id("fingerprint-clear-empty")
                        .on_press(move || {
                            fingerprints_clear_empty.serve_clear(ClearReport {
                                root: std::path::PathBuf::from("/music-b"),
                                removed_tracks: 0,
                                bytes_reclaimed: 0,
                                vacuum_batches: 0,
                                error: None,
                            });
                        })
                        .child(text("FingerprintClearEmpty")),
                )
                .child(
                    button()
                        .test_id("update-arm-up-to-date")
                        .on_press(move || {
                            update_arm_up_to_date
                                .arm(FakeReply::Outcome(UpdateCheckOutcome::UpToDate));
                            riff_gui_bridge::update_check::request(update_model, state);
                        })
                        .child(text("UpdateUpToDate")),
                )
                .child(
                    button()
                        .test_id("update-arm-available")
                        .on_press(move || {
                            update_arm_available.arm(FakeReply::Outcome(
                                UpdateCheckOutcome::Available {
                                    version: "0.4.0".to_owned(),
                                },
                            ));
                            riff_gui_bridge::update_check::request(update_model, state);
                        })
                        .child(text("UpdateAvailable")),
                )
                .child(
                    button()
                        .test_id("update-arm-unavailable")
                        .on_press(move || {
                            update_arm_unavailable
                                .arm(FakeReply::Outcome(UpdateCheckOutcome::Unavailable));
                            riff_gui_bridge::update_check::request(update_model, state);
                        })
                        .child(text("UpdateUnavailable")),
                )
                .child(
                    button()
                        .test_id("update-arm-timeout")
                        .on_press(move || {
                            update_arm_timeout.arm(FakeReply::Timeout);
                            riff_gui_bridge::update_check::request(update_model, state);
                        })
                        .child(text("UpdateTimeout")),
                )
                .child(
                    button()
                        .test_id("update-check")
                        .on_press(move || {
                            riff_gui_bridge::update_check::request(update_model, state);
                        })
                        .child(text("UpdateCheck")),
                )
                .child(
                    button()
                        .test_id("update-release")
                        .on_press(move || update_release.release())
                        .child(text("UpdateRelease")),
                )
                .child(
                    button()
                        .test_id("update-settings-entered")
                        .on_press(move || riff_gui_bridge::settings::entered(state))
                        .child(text("UpdateSettingsEntered")),
                ),
        )
}

fn state_word(state: PlaybackState) -> &'static str {
    match state {
        PlaybackState::Playing => "playing",
        PlaybackState::Paused => "paused",
        PlaybackState::Stopped => "stopped",
    }
}

// --- The tests -------------------------------------------------------------

/// Start the probe headless and wait for its first stopped readout.
fn start_probe() -> Headless {
    let mut app = Headless::start(EngineConfig::new(crate::windowed_root::<BridgeProbeApp>()))
        .expect("headless probe starts");
    app.wait_for("text:/^stopped/").expect("initial readout");
    app
}

/// The probe on a manual clock, so `run_for` can skip real time and prove a
/// toast lifetime.
fn start_probe_manual() -> Headless {
    let mut config = EngineConfig::new(crate::windowed_root::<BridgeProbeApp>());
    config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::now());
    let mut app = Headless::start(config).expect("headless probe starts");
    app.wait_for("text:/^stopped/").expect("initial readout");
    app
}

#[test]
fn scan_outcomes_settle_toasts() {
    let mut app = start_probe();

    app.press("id:scan-progress").unwrap();
    // Progress is a live line, not a settled event: it pushes no toast.
    app.wait_for("text:/^no toasts$/")
        .expect("progress settles nothing");

    app.press("id:scan-complete").unwrap();
    app.wait_for("text:/toast Success Scan complete 1234 tracks in \\/music/")
        .expect("completion is one success toast");

    app.press("id:scan-fail").unwrap();
    app.wait_for("text:/toast Error Scan failed disk unavailable/")
        .expect("failure is one error toast");
}

#[test]
fn a_manual_scan_notification_skips_the_in_app_toast() {
    let mut app = start_probe_manual();
    app.wait_for("text:/^no toasts$/")
        .expect("empty toast slot");

    app.press("id:scan-complete-manual")
        .expect("manual scan outcome");
    app.run_for(Duration::from_millis(100)).unwrap();
    app.wait_for("text:/^no toasts$/")
        .expect("the OS notification replaces the in-app card");

    app.press("id:scan-complete")
        .expect("automatic scan outcome");
    app.wait_for("text:/toast Success Scan complete 1234 tracks in \\/music/")
        .expect("automatic scan still settles a card");
    app.run_for(Duration::from_millis(100)).unwrap();
    app.wait_for("text:/toast Success Scan complete 1234 tracks in \\/music/")
        .expect("the manual card never arrived late");
}

#[test]
fn a_manual_scan_keeps_its_in_app_toast_when_notifications_are_off() {
    let mut app = start_probe();
    app.press("id:notifications-off")
        .expect("turn system notifications off");
    app.press("id:scan-complete-manual")
        .expect("manual scan outcome");
    app.wait_for("text:/toast Success Scan complete 111 tracks in \\/music/")
        .expect("the in-app card is the fallback");
}

#[test]
fn a_manual_scan_failure_keeps_its_error_toast() {
    let mut app = start_probe();
    app.press("id:scan-fail-manual")
        .expect("manual scan failure");
    app.wait_for("text:/toast Error Scan failed disk unavailable/")
        .expect("the reason stays readable in the app");
}

#[test]
fn a_play_command_changes_the_playback_view_within_one_pump_tick() {
    let mut app = start_probe();

    app.press("id:play").expect("play presses");
    // The readout renders the signal, and the pump is its only writer: the
    // playing state can appear here only through a pump tick that read the
    // session the applier moved.
    app.wait_for("text:/^playing/").expect("playing in a tick");
    app.wait_for("text:/queue 0 of 1/").expect("queue filled");
}

#[test]
fn pause_resume_seek_round_trip_through_the_pump() {
    let mut app = start_probe();

    app.press("id:play").expect("play presses");
    app.wait_for("text:/^playing/").expect("playing");
    app.press("id:playpause").expect("pause presses");
    app.wait_for("text:/^paused/").expect("paused");
    app.press("id:playpause").expect("resume presses");
    app.wait_for("text:/^playing/").expect("playing again");

    app.press("id:seek").expect("seek presses");
    app.wait_for("text:/pos 1\\./")
        .expect("position at the seek target");
}

#[test]
fn a_queue_change_from_the_engine_lands_in_the_signal() {
    let mut app = start_probe();

    app.press("id:play").expect("play presses");
    app.wait_for("text:/queue 0 of 1/")
        .expect("one-track queue");

    app.press("id:add").expect("add presses");
    app.wait_for("text:/queue 0 of 2/")
        .expect("queue grew to two");

    app.press("id:next").expect("next presses");
    app.wait_for("text:/queue 1 of 2/").expect("index advanced");
}

#[test]
fn library_and_playlist_revisions_move_with_their_generations() {
    let mut app = start_probe();

    // The priming tick lands the first projections, so the readout starts at
    // lib 0 (no event yet) and pl 1 (first playlist load).
    app.wait_for("text:/lib 0/")
        .expect("library revision starts at 0");
    app.wait_for("text:/pl 1/")
        .expect("playlist revision primed");

    app.wait_for("text:/list revision 1/")
        .expect("the priming build announced once");

    // A committed Library mutation (the favorite toggle is the standing
    // case) resets the warm row window and announces through the same
    // revision the search retarget uses.
    app.press("id:lib-change").expect("lib trigger presses");
    app.wait_for("text:/lib 3/")
        .expect("library generation landed");
    app.wait_for("text:/list revision 2/")
        .expect("the library mutation reset the row window");

    app.press("id:playlist-change")
        .expect("playlist trigger presses");
    app.wait_for("text:/pl 2/")
        .expect("playlist generation landed");
}

/// The search retarget's announcement: the needle's write mutates no store,
/// so the pump cannot see it through a generation — it re-stamps the row
/// window's query, drops the rows and bumps the list revision, the same
/// seam a committed Library mutation and a sort change announce through.
/// A direct store write commits a Passport row and its `StoreChanged::Fidelity`
/// reaches the pump through the event inbox, moving the fidelity revision
/// signal once per committed generation.
#[test]
fn fidelity_revision_moves_with_direct_store_writes() {
    let mut app = start_probe();
    app.wait_for("text:/lib 0 pl 1 fid 0/")
        .expect("the revisions start at their settled defaults");

    app.press("id:fidelity-change")
        .expect("the fidelity trigger presses");
    app.wait_for("text:/fid 1/")
        .expect("the first committed fidelity generation landed");

    app.press("id:fidelity-change")
        .expect("the fidelity trigger presses again");
    app.wait_for("text:/fid 2/")
        .expect("the second committed fidelity generation landed");
}

#[test]
fn a_search_write_bumps_the_list_revision_through_the_window_reset() {
    let mut app = start_probe();
    app.wait_for("text:/list revision 1/")
        .expect("the priming build announced once");

    app.press("id:query").unwrap();
    app.wait_for("text:/list revision 2/")
        .expect("the needle's retarget announced");
}

#[test]
fn notices_reach_the_signal() {
    let mut app = start_probe();
    app.wait_for("text:/no notices/")
        .expect("empty notice slot");

    app.press("id:notice").expect("notice trigger presses");
    app.wait_for("text:/notice Playback error: the engine said something/")
        .expect("notice landed in the signal");
}

/// The same drained notice also becomes one persistent Error toast, titled
/// by its source, with the bare detail as its body. It stays after six
/// seconds of frames: Error has no deadline.
#[test]
fn a_playback_notice_becomes_a_persistent_error_toast() {
    let mut app = start_probe_manual();
    app.wait_for("text:/no toasts/").expect("empty toast slot");

    app.press("id:notice").expect("notice trigger presses");
    app.wait_for("text:/toast Error Playback error the engine said something in 1/")
        .expect("the notice landed as one Error toast");

    app.run_for(Duration::from_secs(6)).unwrap();
    app.wait_for("text:/toast Error Playback error the engine said something in 1/")
        .expect("an Error toast has no expiry");
}

/// A cleared thumbnail cache keeps its inline verdict and adds a Success
/// toast. A second identical outcome leaves the inline string untouched, yet
/// the toast still refreshes: it outlives the first card's five seconds.
#[test]
fn a_cleared_cache_updates_the_inline_status_and_refreshes_its_toast() {
    let mut app = start_probe_manual();
    app.wait_for("text:/^cache none$/")
        .expect("empty cache status");

    app.press("id:clear-ok").expect("clear outcome");
    app.wait_for("text:/^cache Thumbnail cache cleared$/")
        .expect("inline status landed");
    app.wait_for("text:/toast Success Thumbnail cache cleared Thumbnail cache cleared in 1/")
        .expect("success toast landed");

    app.run_for(Duration::from_secs(4)).unwrap();
    app.press("id:clear-ok").expect("same clear outcome again");
    app.wait_for("text:/toast Success Thumbnail cache cleared Thumbnail cache cleared in 1/")
        .expect("the identical outcome refreshed the toast");
    app.run_for(Duration::from_secs(2)).unwrap();
    app.wait_for("text:/toast Success Thumbnail cache cleared Thumbnail cache cleared in 1/")
        .expect("the toast outlived the first card's five seconds");
    app.run_for(Duration::from_secs(3)).unwrap();
    app.wait_for("text:/no toasts/")
        .expect("the refreshed lifetime ended");
}

/// A failed clear keeps the reason inline and settles a sticky Error toast
/// with the same sentence.
#[test]
fn a_failed_cache_clear_keeps_the_reason_inline_and_in_a_sticky_error_toast() {
    let mut app = start_probe_manual();
    app.press("id:clear-fail").expect("failed clear outcome");
    app.wait_for("text:/^cache Could not clear the thumbnail cache: the disk is busy$/")
        .expect("inline reason landed");
    app.wait_for(
        "text:/toast Error Thumbnail cache cleared Could not clear the thumbnail cache: the disk is busy in 1/",
    )
    .expect("error toast landed with the reason");

    app.run_for(Duration::from_secs(6)).unwrap();
    app.wait_for("text:/toast Error Thumbnail cache cleared/")
        .expect("an Error toast has no expiry");
}

/// The Fingerprint Pass reports progress and settles its status line and
/// toast through the pump, mirroring the ReplayGain pass.
#[test]
fn fingerprint_pass_progress_and_outcomes_reach_the_signals() {
    let mut app = start_probe();
    app.wait_for("text:/^fingerprint none$/")
        .expect("empty fingerprint status");
    app.wait_for("text:/^fingerprint-progress 0\\/0$/")
        .expect("idle fingerprint progress");

    app.press("id:fingerprint-progress")
        .expect("fingerprint progress moves");
    app.wait_for("text:/^fingerprint-progress 4\\/10$/")
        .expect("fingerprint progress landed");

    app.press("id:fingerprint-clean")
        .expect("clean fingerprint report");
    app.wait_for("text:/^fingerprint Fingerprint pass: analyzed 3, skipped 0, failed 0$/")
        .expect("fingerprint status landed");
    app.wait_for(
        "text:/toast Success Fingerprint pass complete 3 analyzed \\(2 ready, 1 too short, 0 unreadable\\), 0 skipped in 1/",
    )
    .expect("fingerprint success toast landed");

    app.press("id:fingerprint-failed")
        .expect("failed fingerprint report");
    app.wait_for(
        "text:/^fingerprint Fingerprint pass: analyzed 1, skipped 0, failed 1, pending match 2 \\(cancelled\\): unreadable$/",
    )
    .expect("fingerprint failure status landed");
    app.wait_for(
        "text:/toast Warning Fingerprint pass complete 1 analyzed \\(1 ready, 0 too short, 0 unreadable\\), 0 skipped in 1/",
    )
    .expect("fingerprint warning toast landed");
}

/// A per-path clear outcome lands on the fingerprint status line and settles
/// as a toast; an empty clear reports that there was nothing to clear.
#[test]
fn fingerprint_clear_outcomes_reach_the_status_and_toasts() {
    let mut app = start_probe();
    app.wait_for("text:/^fingerprint none$/")
        .expect("empty fingerprint status");

    app.press("id:fingerprint-clear").expect("clear outcome");
    app.wait_for(
        "text:/^fingerprint Cleared analysis data for 3 tracks \\(reclaimed 384\\.0 KB\\)$/",
    )
    .expect("clear status landed");
    app.wait_for(
        "text:/toast Success Analysis data cleared Cleared analysis data for 3 tracks \\(reclaimed 384\\.0 KB\\) in 1/",
    )
    .expect("clear success toast landed");

    app.press("id:fingerprint-clear-empty")
        .expect("empty clear outcome");
    app.wait_for("text:/^fingerprint Nothing to clear for this folder$/")
        .expect("nothing-to-clear status landed");
    app.wait_for("text:/toast Info Analysis data cleared Nothing to clear for this folder in 2/")
        .expect("nothing-to-clear info toast landed");
}

/// A pass with nothing skipped settles Success with both counts, while the
/// inline progress and status keep their own updates.
#[test]
fn a_clean_replaygain_pass_reports_success_with_its_counts() {
    let mut app = start_probe();
    app.wait_for("text:/^pass none$/")
        .expect("empty pass status");
    app.wait_for("text:/^progress 0\\/0$/")
        .expect("idle progress");

    app.press("id:pass-progress").expect("progress moves");
    app.wait_for("text:/^progress 3\\/10$/")
        .expect("inline progress landed");

    app.press("id:pass-clean").expect("clean report");
    app.wait_for("text:/^pass ReplayGain pass: measured 4, skipped 0, failed 0$/")
        .expect("inline status landed");
    app.wait_for("text:/toast Success ReplayGain complete 4 analyzed, 0 skipped in 1/")
        .expect("success toast landed");
}

/// Skips make the settled pass a Warning, not a Success, and the toast still
/// carries the measured/skipped counts while the inline line carries all
/// three counters.
#[test]
fn a_pass_that_skipped_tracks_warns_with_both_counts() {
    let mut app = start_probe();
    app.press("id:pass-skipped").expect("skipped report");
    app.wait_for("text:/toast Warning ReplayGain complete 3 analyzed, 2 skipped in 1/")
        .expect("warning toast landed");
    app.wait_for("text:/^pass ReplayGain pass: measured 3, skipped 2, failed 0$/")
        .expect("inline status landed");
}

/// A cancelled or failed pass warns too, so neither reads as success.
#[test]
fn cancelled_and_failed_passes_warn_instead_of_reading_as_success() {
    let mut app = start_probe();

    app.press("id:pass-cancelled").expect("cancelled report");
    app.wait_for("text:/toast Warning ReplayGain complete 2 analyzed, 0 skipped/")
        .expect("cancelled pass warned");
    app.wait_for("text:/^pass ReplayGain pass: measured 2, skipped 0, failed 0 \\(cancelled\\)$/")
        .expect("cancelled inline status landed");

    app.press("id:pass-failed").expect("failed report");
    app.wait_for("text:/toast Warning ReplayGain complete 1 analyzed, 0 skipped in 2/")
        .expect("failed pass warned");
    app.wait_for("text:/^pass ReplayGain pass: measured 1, skipped 0, failed 1: unreadable$/")
        .expect("failed inline status landed");
}

/// The manual update check drives `Idle -> Checking -> result` through the
/// real worker channel and pump with a fake port: every settled outcome,
/// a timeout/error reduced to `Unavailable`, the in-flight double-press
/// guard, and the Settings-entry clear are all asserted from the readout.
#[test]
fn update_check_moves_idle_checking_result_through_the_pump() {
    let mut app = start_probe();
    app.wait_for("text:/^update Idle$/")
        .expect("the About check starts idle");
    app.wait_for("text:/^update-calls 0 update-errors 0$/")
        .expect("no request yet");

    // Up to date: the in-flight `Checking` state is observable while the
    // fake port is parked, and a second press is ignored.
    app.press("id:update-arm-up-to-date")
        .expect("arm up-to-date");
    app.wait_for("text:/^update Checking$/")
        .expect("Checking while the check is in flight");
    app.press("id:update-check")
        .expect("second press while checking");
    app.press("id:update-release").expect("release up-to-date");
    app.wait_for("text:/^update UpToDate$/")
        .expect("up-to-date outcome landed");
    app.wait_for("text:/^update-calls 1 update-errors 0$/")
        .expect("the in-flight press was ignored");
    app.wait_for("text:/^no toasts$/")
        .expect("the update check raises no toast");

    // A newer version lands normalized on the state signal.
    app.press("id:update-arm-available").expect("arm available");
    app.wait_for("text:/^update Checking$/")
        .expect("Checking for the second check");
    app.press("id:update-release").expect("release available");
    app.wait_for("text:/^update Available 0\\.4\\.0$/")
        .expect("available outcome landed");

    // A port-level failure maps to Unavailable.
    app.press("id:update-arm-unavailable")
        .expect("arm unavailable");
    app.wait_for("text:/^update Checking$/")
        .expect("Checking for the third check");
    app.press("id:update-release").expect("release unavailable");
    app.wait_for("text:/^update Unavailable$/")
        .expect("unavailable outcome landed");

    // A timeout/transport error is reduced to Unavailable too, and counted
    // by the fake so the error path is distinct from the plain outcome.
    app.press("id:update-arm-timeout").expect("arm timeout");
    app.wait_for("text:/^update Checking$/")
        .expect("Checking for the timeout check");
    app.press("id:update-release").expect("release timeout");
    app.wait_for("text:/^update Unavailable$/")
        .expect("timeout outcome landed as unavailable");
    app.wait_for("text:/^update-calls 4 update-errors 1$/")
        .expect("four checks, one timeout error");
    app.wait_for("text:/^no toasts$/")
        .expect("no failure toast is ever raised");

    // Leaving Settings clears the page-local state back to Idle.
    app.press("id:update-settings-entered")
        .expect("settings entered clears the state");
    app.wait_for("text:/^update Idle$/")
        .expect("update state cleared on Settings entry/leave");
}

#[test]
fn a_volume_write_round_trips_to_the_store_through_commit_if_changed() {
    let mut app = start_probe();

    // The priming commit: the mock's `Preferences` was never hydrated, so
    // the first tick's diff against the default row saves once.
    app.wait_for("text:/vol 0.50 store 1/")
        .expect("priming commit counted");

    app.press("id:vol-up").expect("volume presses");
    app.wait_for("text:/vol 0.60 store 2/")
        .expect("the settings write committed");
}
