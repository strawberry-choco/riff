//! Layout regressions headless: the real shell over the mock runtime, read
//! through `nsh_testing`'s laid-out boxes rather than a screenshot. The first
//! case is the Properties pane's art block: the cover takes the panel's width
//! and the height its own aspect ratio asks for, so the whole art shows and the
//! readout below it starts under the displayed cover, not under a fixed box
//! the art would be cropped into.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
/// The displayed path of a probe root: `canonicalize` prefixes Windows paths
/// with the `\\?\` verbatim form; the picker card renders without it.
fn displayed_path(path: &std::path::Path) -> String {
    let mut display = path.display().to_string();
    if let Some(rest) = display.strip_prefix(r"\\?\") {
        display = rest.to_owned();
    }
    display
}

use crate::{MockRuntime, mock_runtime};
use crossbeam_channel::{Sender, unbounded};
use nsh_base::button;
use nsh_core::Command;
use nsh_core::ViewKind;
use nsh_core::prelude::*;
use nsh_engine::{EngineConfig, Root};
use nsh_testing::{Headless, LayoutNode};
use riff_backend::app::cover_service::ClearCacheOutcome;
use riff_backend::app::events::{BackendEvents, NoticePayload, NoticeSeverity, NoticeSource};
use riff_backend::app::preferences::Preferences;
use riff_backend::app::replaygain_pass::PassReport;
use riff_backend::app::state::{LibrarySession, PlaybackSession};
use riff_backend::app::store::StoreChanged;
use riff_backend::app::traits::DecodedCover;
use riff_backend::app::transport::ChannelTransport;
use riff_backend::app::views::SessionViews;
use riff_backend::domain::messages::{CommonKey, DetailMessage, Message};
use riff_backend::domain::{PlaybackCommand, Track, TrackId};
use riff_gui_bridge::state::UiState;
use riff_gui_bridge::{UiModel, install};
use riff_gui_theme::tokens;
use riff_library::app::scan_service::{ScanOutcome, ScanTrigger, Scans};

use crate::mocks::{
    MockLibraryQueryStore, MockPlaylistStore, MockScans, MockSettingsStore, RecordingCovers,
    RecordingPasses,
};
use crate::nsh_bridge_tests::{probe_tracks, spawn_command_applier};

/// One decoded square cover at the service's card box.
fn card_cover() -> DecodedCover {
    DecodedCover {
        rgba: vec![0x80; 200 * 200 * 4],
        width: 200,
        height: 200,
    }
}

struct ProbePorts {
    library: LibrarySession,
    store: MockLibraryQueryStore,
    scans: MockScans,
    covers: RecordingCovers,
    passes: RecordingPasses,
}

struct ProbeRuntime {
    model: Stored<UiModel>,
    state: UiState,
    scans: MockScans,
    covers: RecordingCovers,
    passes: RecordingPasses,
    change_tx: Sender<StoreChanged>,
    notice_tx: Sender<DetailMessage>,
}

/// The one mock runtime behind the layout and scan probes: the bridge
/// tests' composition. The probes differ only in their seeded ports and
/// controls; the model is installed here and the caller mounts the shell.
fn probe_runtime(ports: ProbePorts) -> ProbeRuntime {
    let ProbePorts {
        library,
        store,
        scans,
        covers,
        passes,
    } = ports;
    let library_ids: Vec<TrackId> = store.flat.iter().map(|track| track.id.clone()).collect();
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), library_ids);

    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (change_tx, notice_tx) = crate::subscribe_backend_events(&backend_events);

    let library = Arc::new(Mutex::new(library));
    let settings_store = MockSettingsStore::default();
    let preferences = Preferences::hydrate(
        &playback,
        &library,
        &settings_store,
        &ChannelTransport::new(unbounded().0),
    );
    let views = SessionViews::new(
        Box::new(store),
        Box::new(MockPlaylistStore::default()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );

    let runtime = mock_runtime(MockRuntime {
        playback,
        library,
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        scans: Box::new(scans.clone()),
        settings: Box::new(settings_store),
        session_views: views,
        passes: Box::new(passes.clone()),
        covers: Box::new(covers.clone()),
        ..Default::default()
    });

    let model = stored(UiModel::new(runtime, None));
    install(model);
    let state = model.with(|m| m.signals());
    ProbeRuntime {
        model,
        state,
        scans,
        covers,
        passes,
        change_tx,
        notice_tx,
    }
}

/// The shell over the mock runtime, with the Cover Service answering every
/// request so the Properties pane's tile takes its real image branch.
#[component]
pub(crate) fn LayoutProbeApp() -> impl IntoElement {
    let (one, two) = probe_tracks();
    let tracks = vec![one, two];
    let library_map: std::collections::HashMap<TrackId, Track> = tracks
        .iter()
        .map(|track| (track.id.clone(), track.clone()))
        .collect();
    // One artist holding one album holding both tracks, so the browse
    // columns reach their Tracks stage and its header.
    let album_tracks = tracks.clone();
    let store = MockLibraryQueryStore {
        library: library_map,
        flat: tracks,
        artists: vec![riff_backend::domain::Artist {
            name: "Probe Artist".to_owned(),
            albums: vec!["Probe Album".to_owned()],
        }],
        albums: vec![riff_backend::domain::Album {
            title: "Probe Album".to_owned(),
            artist: "Probe Artist".to_owned(),
            tracks: album_tracks.iter().map(|track| track.id.clone()).collect(),
            year: None,
            genre: None,
        }],
        album_tracks,
        library_counts: riff_persistence::store::LibraryCounts {
            tracks: 2,
            artists: 1,
            albums: 1,
            genres: 1,
        },
        ..MockLibraryQueryStore::default()
    };
    let mut covers = RecordingCovers::new();
    covers.answer_every_request(Some(card_cover()));
    let probe = probe_runtime(ProbePorts {
        library: LibrarySession::default(),
        store,
        scans: MockScans::default(),
        covers,
        passes: RecordingPasses::default(),
    });
    view()
        .flex_1()
        .flex_col()
        .child(riff_gui::shell::install(
            probe.model,
            riff_gui::composition::surfaces(),
        ))
        .child(toast_controls(
            probe.model,
            probe.state,
            probe.covers,
            probe.passes,
            probe.notice_tx,
        ))
}

/// The toast probes: visible press targets that push through the production
/// writers, plus a readout of the queue's severity/title/body so a test can
/// assert what the stack holds without a screenshot. An absolute overlay, so
/// the shell's own geometry is untouched.
fn toast_controls(
    model: Stored<UiModel>,
    state: UiState,
    covers: RecordingCovers,
    passes: RecordingPasses,
    notice_tx: Sender<DetailMessage>,
) -> impl IntoElement {
    let accepted = std::env::temp_dir();
    let refused = std::env::temp_dir().join("riff-toast-probe-missing-folder");
    let covers_ok = covers.clone();
    let covers_fail = covers;
    let passes_clean = passes.clone();
    let passes_skipped = passes.clone();
    let passes_progress = passes;
    view()
        .absolute()
        .left(px(0.0))
        .top(px(0.0))
        .flex_row()
        .gap_2()
        .child(
            button()
                .test_id("toast-success")
                .on_press(move || {
                    riff_gui_bridge::toasts::push(
                        state,
                        NoticeSeverity::Success,
                        "Folder added",
                        "probe folder \u{00b7} scanning".to_owned(),
                    );
                })
                .child(text("S")),
        )
        .child(
            button()
                .test_id("toast-warning")
                .on_press(move || {
                    riff_gui_bridge::toasts::push(
                        state,
                        NoticeSeverity::Warning,
                        "Library scan",
                        "scan stopped".to_owned(),
                    );
                })
                .child(text("W")),
        )
        .child(
            button()
                .test_id("toast-error")
                .on_press(move || {
                    riff_gui_bridge::toasts::push(
                        state,
                        NoticeSeverity::Error,
                        "Playback error",
                        "Track not found".to_owned(),
                    );
                })
                .child(text("E")),
        )
        .child(
            button()
                .test_id("toast-info")
                .on_press(move || {
                    riff_gui_bridge::toasts::push(
                        state,
                        NoticeSeverity::Info,
                        "System",
                        "fourth toast".to_owned(),
                    );
                })
                .child(text("I")),
        )
        .child(
            button()
                .test_id("add-folder")
                .on_press(move || {
                    let _ = riff_gui::platform::library_paths::accept_paths(
                        model,
                        state,
                        std::slice::from_ref(&accepted),
                    );
                })
                .child(text("A")),
        )
        .child(
            button()
                .test_id("refuse-folder")
                .on_press(move || {
                    let _ = riff_gui::platform::library_paths::accept_paths(
                        model,
                        state,
                        std::slice::from_ref(&refused),
                    );
                })
                .child(text("R")),
        )
        .child(
            button()
                .test_id("serve-clear-ok")
                .on_press(move || covers_ok.serve_clear(ClearCacheOutcome::Cleared))
                .child(text("CO")),
        )
        .child(
            button()
                .test_id("serve-clear-fail")
                .on_press(move || {
                    covers_fail.serve_clear(ClearCacheOutcome::Failed {
                        reason: "the disk is busy".to_owned(),
                    });
                })
                .child(text("CF")),
        )
        .child(
            button()
                .test_id("serve-pass-progress")
                .on_press(move || passes_progress.serve_progress(3, 10))
                .child(text("PP")),
        )
        .child(
            button()
                .test_id("serve-pass-clean")
                .on_press(move || {
                    passes_clean.serve_report(PassReport {
                        measured: 4,
                        skipped: 0,
                        ..PassReport::default()
                    });
                })
                .child(text("PC")),
        )
        .child(
            button()
                .test_id("serve-pass-skipped")
                .on_press(move || {
                    passes_skipped.serve_report(PassReport {
                        measured: 3,
                        skipped: 2,
                        ..PassReport::default()
                    });
                })
                .child(text("PS")),
        )
        .child(
            button()
                .test_id("picker-fail")
                .on_press(move || {
                    riff_gui::platform::library_paths::report_picker_failure(state, &"no display");
                })
                .child(text("PF")),
        )
        .child(
            button()
                .test_id("notice-playback-error")
                .on_press(move || {
                    let _ = notice_tx.send(DetailMessage::new(
                        CommonKey::PlaybackError,
                        "the stage says no",
                    ));
                })
                .child(text("N")),
        )
        .child(
            button()
                .test_id("notice-localized")
                .on_press(move || {
                    riff_gui_bridge::toasts::notice(
                        state,
                        &NoticePayload::Keyed {
                            severity: NoticeSeverity::Info,
                            source: NoticeSource::System,
                            message: Message::new(CommonKey::PlaybackHistoryFailed)
                                .arg("detail", "boom"),
                        },
                    );
                })
                .child(text("NL")),
        )
        .children(
            [
                ("notice-playback", NoticeSource::Playback),
                ("notice-scan", NoticeSource::Scan),
                ("notice-tagedit", NoticeSource::TagEdit),
                ("notice-library", NoticeSource::Library),
                ("notice-settings", NoticeSource::Settings),
                ("notice-system", NoticeSource::System),
                ("notice-replaygain", NoticeSource::ReplayGain),
                ("notice-fingerprint", NoticeSource::Fingerprint),
            ]
            .into_iter()
            .map(|(test_id, source)| {
                button()
                    .test_id(test_id)
                    .on_press(move || {
                        let notice = if source == NoticeSource::Playback {
                            NoticePayload::PlaybackError {
                                severity: NoticeSeverity::Warning,
                                source,
                                message: DetailMessage::new(
                                    CommonKey::PlaybackError,
                                    format!("probe {source:?}"),
                                ),
                            }
                        } else {
                            NoticePayload::Keyed {
                                severity: NoticeSeverity::Warning,
                                source,
                                message: Message::new(CommonKey::DetailOnly)
                                    .arg("detail", format!("probe {source:?}")),
                            }
                        };
                        riff_gui_bridge::toasts::notice(state, &notice);
                    })
                    .child(text("N"))
            }),
        )
        .child(toast_readout(state))
        .child(toast_expiry_readout(state))
        .child(error_text_readout())
}

/// Both error types rendered through the frontend's keyed renderer, with the
/// third-party detail kept verbatim. Always present so a locale change
/// re-renders it through the same ambient lookup the UI uses.
fn error_text_readout() -> impl IntoElement {
    text(move || {
        let library =
            riff_library::app::errors::LibraryError::MetadataRead("decoder text".to_owned());
        let playback = riff_playback::app::errors::PlaybackError::Decode("decoder text".to_owned());
        format!(
            "{} | {}",
            riff_gui_model::i18n::error_text(&library.to_detail()),
            riff_gui_model::i18n::error_text(&playback.to_detail())
        )
    })
    .test_id("error-text-readout")
}

/// The toast queue as text: severity, title and body per card.
fn toast_readout(state: UiState) -> impl IntoElement {
    text(move || {
        let toasts = state.toasts.get();
        if toasts.is_empty() {
            "toasts none".to_owned()
        } else {
            toasts
                .iter()
                .map(|toast| format!("{:?}:{}:{}", toast.severity, toast.title, toast.body))
                .collect::<Vec<_>>()
                .join(" | ")
        }
    })
    .test_id("toast-readout")
}

/// The newest card's lifetime as text: `true` while it has a deadline.
fn toast_expiry_readout(state: UiState) -> impl IntoElement {
    text(move || {
        state.toasts.get().last().map_or_else(
            || "expires none".to_owned(),
            |toast| format!("expires {}", toast.expires.is_some()),
        )
    })
    .test_id("toast-expiry")
}

fn layout_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<LayoutProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

/// The same desktop on a manual clock, so a toast lifetime can be skipped
/// with `run_for` instead of slept.
fn layout_desktop_manual() -> EngineConfig {
    let mut config = layout_desktop();
    config.clock = nsh_core::time::Clock::manual(SystemTime::now());
    config
}

// --- The scan-outcome probes ----------------------------------------------
//
// The scan outcomes' toasts and the post-scan freshness refresh. The probe
// registers two roots and offers buttons that model the folder picker and
// the watcher: a picker request marks a root in flight, a watcher scan
// marks one without a `request`, and the outcome buttons publish
// `Progress`/`Complete`/`Failed`.

/// The probe's fixed wall clock, anchored so the Settings freshness row's
/// relative time is deterministic.
fn scan_now() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000)
}

const SCAN_ROOT: &str = "/music/scan-probe";
const WATCH_ROOT: &str = "/music/watch-probe";
const SCAN_FILES: usize = 120;
const SCAN_FILES_MORE: usize = 240;
const WATCH_FILES: usize = 7;

/// An existing directory the picker accepts, canonicalized the way
/// `accept_paths` registers it.
fn picker_probe_path() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("riff-scan-picker-probe-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    std::fs::canonicalize(&dir).unwrap_or(dir)
}

#[component]
pub(crate) fn ScanProbeApp() -> impl IntoElement {
    scan_probe()
}

/// The post-scan refresh probe: the store's last-scan stamp lives in a
/// shared cell, so the control can move it and bump the Library generation
/// the way a completed scan records its summary. The Settings freshness row
/// reads the real system clock, so the stamps are real-time.
#[component]
pub(crate) fn ScanRefreshProbeApp() -> impl IntoElement {
    let initial = Some(SystemTime::now() - Duration::from_secs(30));
    scan_probe_with(initial, Some(Arc::new(Mutex::new(initial))))
}

/// The shell over a scan-capable mock runtime, with the controls the scan
/// tests press.
fn scan_probe() -> impl IntoElement {
    scan_probe_with(None, None)
}

fn scan_probe_with(
    last_scan: Option<SystemTime>,
    last_scan_shared: Option<Arc<Mutex<Option<SystemTime>>>>,
) -> impl IntoElement {
    let (one, two) = probe_tracks();
    let tracks = vec![one, two];
    let library_map: std::collections::HashMap<TrackId, Track> = tracks
        .iter()
        .map(|track| (track.id.clone(), track.clone()))
        .collect();
    let store = MockLibraryQueryStore {
        library: library_map,
        flat: tracks,
        library_counts: riff_persistence::store::LibraryCounts {
            tracks: 2,
            artists: 1,
            albums: 1,
            genres: 1,
        },
        last_full_scan: last_scan,
        last_full_scan_shared: last_scan_shared.clone(),
        ..MockLibraryQueryStore::default()
    };
    let generation = store.generation.clone();

    let mut library_session = LibrarySession::default();
    let mut registration_settings = MockSettingsStore::default();
    for root in [SCAN_ROOT, WATCH_ROOT] {
        library_session
            .library_paths
            .register(PathBuf::from(root), &mut registration_settings);
    }

    let probe = probe_runtime(ProbePorts {
        library: library_session,
        store,
        scans: MockScans::default(),
        covers: RecordingCovers::new(),
        passes: RecordingPasses::default(),
    });
    view()
        .flex_1()
        .flex_col()
        .child(riff_gui::shell::install(
            probe.model,
            riff_gui::composition::surfaces(),
        ))
        .child(scan_controls(
            probe.model,
            probe.state,
            probe.scans,
            probe.change_tx,
            last_scan_shared,
            generation,
        ))
}

/// The buttons a scan test presses, plus the toast queue readout. An
/// absolute overlay, so the shell's geometry is untouched.
fn scan_controls(
    model: Stored<UiModel>,
    state: UiState,
    scans: MockScans,
    change_tx: Sender<StoreChanged>,
    last_scan_shared: Option<Arc<Mutex<Option<SystemTime>>>>,
    generation: riff_persistence::store::StoreGeneration,
) -> impl IntoElement {
    let root = PathBuf::from(SCAN_ROOT);
    let watched = PathBuf::from(WATCH_ROOT);

    let start = {
        let scans = scans.clone();
        let root = root.clone();
        move || {
            scans.set_scanning(root.clone(), true);
            Scans::request(&scans, root.clone());
        }
    };
    let progress = {
        let scans = scans.clone();
        let root = root.clone();
        move || {
            scans.queue(ScanOutcome::Progress {
                path: root.clone(),
                files_found: SCAN_FILES,
            });
        }
    };
    let progress_more = {
        let scans = scans.clone();
        let root = root.clone();
        move || {
            scans.queue(ScanOutcome::Progress {
                path: root.clone(),
                files_found: SCAN_FILES_MORE,
            });
        }
    };
    let complete = {
        let scans = scans.clone();
        let root = root.clone();
        move || {
            scans.set_scanning(root.clone(), false);
            scans.queue(ScanOutcome::Complete {
                path: root.clone(),
                total_files: SCAN_FILES,
                trigger: ScanTrigger::Automatic,
            });
        }
    };
    let failed = {
        let scans = scans.clone();
        let root = root.clone();
        move || {
            scans.set_scanning(root.clone(), false);
            scans.queue(ScanOutcome::Failed {
                path: root.clone(),
                reason: "disk on fire".to_owned(),
                trigger: ScanTrigger::Automatic,
            });
        }
    };
    let cancel = {
        let scans = scans.clone();
        let root = root.clone();
        move || scans.set_scanning(root.clone(), false)
    };
    let watch_start = {
        let scans = scans.clone();
        let watched = watched.clone();
        move || scans.set_scanning(watched.clone(), true)
    };
    let watch_complete = {
        let scans = scans.clone();
        let watched = watched.clone();
        move || {
            scans.set_scanning(watched.clone(), false);
            scans.queue(ScanOutcome::Complete {
                path: watched.clone(),
                total_files: WATCH_FILES,
                trigger: ScanTrigger::Automatic,
            });
        }
    };

    let picker = {
        let scans = scans.clone();
        move || {
            let folder = picker_probe_path();
            let _ = riff_gui::platform::library_paths::accept_paths(
                model,
                state,
                std::slice::from_ref(&folder),
            );
            scans.set_scanning(folder, true);
        }
    };
    let picker_progress = {
        let scans = scans.clone();
        move || {
            scans.queue(ScanOutcome::Progress {
                path: picker_probe_path(),
                files_found: 42,
            });
        }
    };
    let picker_complete = {
        let scans = scans.clone();
        move || {
            let folder = picker_probe_path();
            scans.set_scanning(folder.clone(), false);
            scans.queue(ScanOutcome::Complete {
                path: folder,
                total_files: 42,
                trigger: ScanTrigger::Manual,
            });
        }
    };

    let refresh = last_scan_shared.map(|stamp| {
        let scans = scans.clone();
        let root = root.clone();
        button()
            .test_id("scan-refresh")
            .on_press(move || {
                *crate::mocks::lock_cell(&stamp) =
                    Some(SystemTime::now() - Duration::from_secs(12 * 60));
                scans.set_scanning(root.clone(), false);
                scans.queue(ScanOutcome::Complete {
                    path: root.clone(),
                    total_files: SCAN_FILES,
                    trigger: ScanTrigger::Automatic,
                });
                let next = generation.bump();
                let _ = change_tx.send(StoreChanged::Library(next));
            })
            .child(text("R"))
    });

    let mut controls = view()
        .absolute()
        .left(px(0.0))
        .top(px(0.0))
        .flex_row()
        .gap_2()
        .child(scan_button("scan-start", "Start", start))
        .child(scan_button("scan-progress", "P", progress))
        .child(scan_button("scan-progress-more", "P2", progress_more))
        .child(scan_button("scan-complete", "C", complete))
        .child(scan_button("scan-fail", "F", failed))
        .child(scan_button("scan-cancel", "X", cancel))
        .child(scan_button("scan-watch-start", "W", watch_start))
        .child(scan_button("scan-watch-complete", "WC", watch_complete))
        .child(scan_button("scan-picker", "Pick", picker))
        .child(scan_button("scan-picker-progress", "PP", picker_progress))
        .child(scan_button("scan-picker-complete", "PC", picker_complete));
    if let Some(refresh) = refresh {
        controls = controls.child(refresh);
    }
    controls.child(toast_readout(state))
}

fn scan_button(
    test_id: &'static str,
    label: &'static str,
    press: impl Fn() + 'static,
) -> impl IntoElement {
    button().test_id(test_id).on_press(press).child(text(label))
}

/// The scan probes' desktop: the same window, on the fixed manual clock.
fn scan_desktop(root: Root) -> EngineConfig {
    let mut config = EngineConfig::new(root);
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config.clock = nsh_core::time::Clock::manual(scan_now());
    config
}

fn start_scan_probe() -> Headless {
    let mut app = Headless::start(scan_desktop(crate::windowed_root::<ScanProbeApp>())).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app
}

fn display_of(path: &str) -> String {
    PathBuf::from(path).display().to_string()
}

fn by_test_id<'a>(nodes: &'a [LayoutNode], test_id: &str) -> &'a LayoutNode {
    nodes
        .iter()
        .find(|node| node.test_id.as_deref() == Some(test_id))
        .unwrap_or_else(|| panic!("`{test_id}` is on screen"))
}

fn inside(nodes: &[LayoutNode], node: &LayoutNode, ancestor: &LayoutNode) -> bool {
    let mut parent = node.parent;
    loop {
        if parent == ancestor.id {
            return true;
        }
        let Some(next) = nodes.iter().find(|candidate| candidate.id == parent) else {
            return false;
        };
        if next.parent == parent {
            return false;
        }
        parent = next.parent;
    }
}

/// A rail tab and its label text node under `tab_id`.
fn tab_label<'a>(
    nodes: &'a [LayoutNode],
    tab_id: &str,
    label: &str,
) -> (&'a LayoutNode, &'a LayoutNode) {
    let tab = by_test_id(nodes, tab_id);
    let text = nodes
        .iter()
        .find(|node| {
            node.text
                .as_ref()
                .is_some_and(|text| text.text.text == label)
                && inside(nodes, node, tab)
        })
        .unwrap_or_else(|| panic!("{tab_id} lays out its `{label}` label"));
    (tab, text)
}

/// A rail tab's content-driven height at the preferred padding: top pad,
/// the unwrapped rotated label's layout width (its visual height), one-space
/// gap, icon, and bottom pad.
fn content_tab_height(nodes: &[LayoutNode], tab_id: &str, label: &str) -> f32 {
    let (_, label_node) = tab_label(nodes, tab_id, label);
    tokens::TOOL_TAB_PAD_Y * 2.0
        + tokens::ICON_INLINE
        + tokens::TOOL_TAB_ICON_GAP
        + label_node.bounds.size.width.0
}

/// The laid-out boxes of a rail tab's glyph and its label square. Layout
/// boxes leave transforms aside, so their vertical order is the face's child
/// order: the glyph below the square on the left rail, above it on the right.
fn tab_glyph_and_label_box(
    nodes: &[LayoutNode],
    tab_id: &str,
    label: &str,
) -> (LayoutBox, LayoutBox) {
    let (tab, label_node) = tab_label(nodes, tab_id, label);
    let slot = nodes
        .iter()
        .find(|node| node.parent == tab.id && inside(nodes, label_node, node))
        .unwrap_or_else(|| panic!("{tab_id} wraps its label in a slot"));
    let glyph = nodes
        .iter()
        .find(|node| {
            matches!(node.kind, ViewKind::Canvas | ViewKind::Image) && inside(nodes, node, tab)
        })
        .unwrap_or_else(|| panic!("{tab_id} lays out its glyph"));
    (box_of(glyph), box_of(slot))
}

#[test]
fn the_settings_page_caps_at_the_reading_measure() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();

    let measure = riff_gui_theme::tokens::SETTINGS_PAGE_MAX_W;
    let check = |app: &Headless, label: &str| {
        let nodes = app.screen().layout_nodes();
        let (root_left, _, root_right, _) = box_of(by_test_id(&nodes, "settings"));
        let (page_left, _, page_right, _) = box_of(by_test_id(&nodes, "settings-page"));
        let region = root_right - root_left;
        let expect = region.min(measure);
        let width = page_right - page_left;
        assert!(
            (width - expect).abs() < 1.5,
            "{label}: the page is {width} px wide in a {region} px stage (expected {expect})"
        );
        let center = (page_left + page_right) / 2.0;
        let region_center = (root_left + root_right) / 2.0;
        assert!(
            (center - region_center).abs() < 1.5,
            "{label}: the page's center {center} sits on the stage's {region_center}"
        );
    };

    check(&app, "at the default window");
    app.set_viewport(size(px(1600.0), px(800.0))).unwrap();
    check(&app, "at a wide window");
    app.set_viewport(size(px(900.0), px(800.0))).unwrap();
    check(&app, "at a narrow window");
}

/// The 800x600 floor keeps the 40 px rail and the 280 px Library pane in
/// flow, the six tabs stacked (the rail scrolls itself when they outgrow
/// the floor's content height), and the stage at the 440 px the design's
/// floor budget names.
#[test]
fn the_left_rail_fits_the_800x600_floor() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.set_viewport(size(px(800.0), px(600.0))).unwrap();
    app.wait_until(
        "the shell lays out at the 800 px floor with all six titled tabs present",
        Duration::from_secs(2),
        |screen| {
            let nodes = screen.layout_nodes();
            let at_floor = nodes.iter().any(|node| {
                node.test_id.as_deref() == Some("shell")
                    && (node.bounds.size.width.0 - 800.0).abs() < 0.5
            });
            let tabs_present = [
                "rail-tab-library",
                "rail-tab-smart-lists",
                "rail-tab-playlists",
                "rail-tab-duplicates",
                "rail-tab-flagged-tracks",
                "rail-tab-settings",
            ]
            .iter()
            .all(|id| {
                nodes
                    .iter()
                    .any(|node| node.test_id.as_deref() == Some(*id))
            });
            at_floor && tabs_present
        },
    )
    .unwrap();

    let nodes = app.screen().layout_nodes();
    let rail = box_of(by_test_id(&nodes, "left-rail"));
    let pane = box_of(by_test_id(&nodes, "library-pane"));
    let stage = box_of(by_test_id(&nodes, "library-stage"));
    let bar = box_of(by_test_id(&nodes, "player-bar"));
    let right_rail = box_of(by_test_id(&nodes, "right-rail"));
    assert_eq!(rail.2 - rail.0, 40.0, "the rail keeps its 40 px width");
    assert_eq!(pane.2 - pane.0, 280.0, "the pane keeps its 280 px width");
    assert_eq!(
        right_rail.2 - right_rail.0,
        40.0,
        "the right rail keeps its 40 px width"
    );
    assert!(
        (stage.2 - stage.0 - 440.0).abs() < 1.5,
        "the floor stage is {} px, expected 440 (left pane open, Properties folded)",
        stage.2 - stage.0
    );
    assert!(
        (stage.2 - right_rail.0).abs() < 1.5,
        "the stage ends at the right rail's left edge"
    );
    assert!(
        rail.3 <= bar.1 + 0.5,
        "the rail ends at the player bar's top"
    );

    for (id, label) in [
        ("rail-tab-library", "Library"),
        ("rail-tab-smart-lists", "Smart Lists"),
        ("rail-tab-playlists", "Playlists"),
        ("rail-tab-duplicates", "Duplicates"),
        ("rail-tab-flagged-tracks", "Flagged Tracks"),
        ("rail-tab-settings", "Settings"),
    ] {
        let tab = box_of(by_test_id(&nodes, id));
        let (_, label_node) = tab_label(&nodes, id, label);
        let content =
            tokens::ICON_INLINE + tokens::TOOL_TAB_ICON_GAP + label_node.bounds.size.width.0;
        let min_height = tokens::TOOL_TAB_PAD_MIN_Y * 2.0 + content;
        let max_height = tokens::TOOL_TAB_PAD_Y * 2.0 + content;
        let height = tab.3 - tab.1;
        assert_eq!(tab.2 - tab.0, 32.0, "{id} keeps its 32 px width");
        assert!(
            height >= min_height - 0.5 && height <= max_height + 0.5,
            "{id} compacts its padding to fit at the floor: {height} px in [{min_height}, {max_height}]"
        );
        assert!(
            tab.3 <= rail.3 + 500.0,
            "{id} is laid out inside the scrollable rail"
        );
    }
}

/// Every left-rail tab always lays out its rotated title on one unwrapped
/// line, and each tab's height follows that title's natural width instead of
/// a fixed box.
#[test]
fn tool_tab_titles_are_always_shown_on_one_line_and_size_the_tab_to_their_content() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();

    let assert_tab = |app: &Headless, tab_id: &str, label: &str| -> f32 {
        let nodes = app.screen().layout_nodes();
        let (tab, label_node) = tab_label(&nodes, tab_id, label);
        let text = label_node
            .text
            .as_ref()
            .expect("the label node carries text");
        assert!(
            text.text.no_wrap,
            "{label}: the rotated label must never wrap"
        );
        let line_height = label_node.bounds.size.height.0;
        assert!(
            line_height < tokens::TEXT_XS * 2.0,
            "{label}: laid out on one line, not wrapped ({line_height} px tall)"
        );
        assert_eq!(
            tab.bounds.size.width.0,
            tokens::TOOL_TAB_W,
            "{label}: the tab keeps its 32 px width"
        );
        let expected = content_tab_height(&nodes, tab_id, label);
        let height = tab.bounds.size.height.0;
        assert!(
            (height - expected).abs() < 0.5,
            "{label}: the tab is {height} px tall, following its {expected} px content"
        );
        height
    };

    let tabs = [
        ("rail-tab-library", "Library"),
        ("rail-tab-smart-lists", "Smart Lists"),
        ("rail-tab-playlists", "Playlists"),
        ("rail-tab-duplicates", "Duplicates"),
        ("rail-tab-flagged-tracks", "Flagged Tracks"),
        ("rail-tab-settings", "Settings"),
    ];
    let mut heights = Vec::new();
    for (tab_id, label) in tabs {
        heights.push(assert_tab(&app, tab_id, label));
        let (glyph, slot) = tab_glyph_and_label_box(&app.screen().layout_nodes(), tab_id, label);
        assert!(
            glyph.1 >= slot.3 - 0.5,
            "{label}: the glyph sits below the bottom-to-top label square ({glyph:?} vs {slot:?})"
        );
        assert_eq!(
            app.screen()
                .count(&format!("id:{tab_id} >> text:{label}"))
                .unwrap_or(0),
            1,
            "{label}: the title is displayed before its tab is active"
        );
    }
    let library = heights[0];
    let smart_lists = heights[1];
    let playlists = heights[2];
    let duplicates = heights[3];
    let settings = heights[5];
    let properties = assert_tab(&app, "rail-tab-properties", "Properties");

    assert!(
        library < smart_lists,
        "Smart Lists is taller than Library: {library} < {smart_lists}"
    );
    assert!(
        library < playlists && playlists < smart_lists,
        "Playlists sits between Library and Smart Lists: {library} < {playlists} < {smart_lists}"
    );
    assert!(
        duplicates > library,
        "Duplicates follows its own label width: {duplicates} > {library}"
    );
    assert!(
        settings > library,
        "Settings follows its own label width: {settings} > {library}"
    );
    assert!(
        properties > library,
        "Properties follows its own label width too: {properties} > {library}"
    );

    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-list-stage").unwrap();
    for ((tab_id, label), height) in tabs.into_iter().zip(heights.iter()) {
        assert!(
            (assert_tab(&app, tab_id, label) - height).abs() < 0.5,
            "{label}: the title and its content height stay put when another tab activates"
        );
        assert_eq!(
            app.screen()
                .count(&format!("id:{tab_id} >> text:{label}"))
                .unwrap_or(0),
            1,
            "{label}: the title stays displayed after switching tabs"
        );
    }
}

#[test]
fn the_properties_cover_keeps_its_ratio_and_the_title_stays_below_it() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector").unwrap();
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_until(
        "the Properties cover image arrives",
        Duration::from_secs(5),
        |screen| {
            let nodes = screen.layout_nodes();
            let cover = by_test_id(&nodes, "inspector-cover");
            nodes
                .iter()
                .any(|node| node.kind == ViewKind::Image && inside(&nodes, node, cover))
        },
    )
    .unwrap();

    let nodes = app.screen().layout_nodes();
    let cover = by_test_id(&nodes, "inspector-cover");
    let image = nodes
        .iter()
        .find(|node| node.kind == ViewKind::Image && inside(&nodes, node, cover))
        .expect("the cover image is inside the art block");
    let title = by_test_id(&nodes, "inspector-title");

    let image_width = image.bounds.size.width.0;
    let image_height = image.bounds.size.height.0;
    let block_width = cover.bounds.size.width.0;
    let block_height = cover.bounds.size.height.0;
    let image_bottom = image.bounds.origin.y.0 + image_height;
    let block_bottom = cover.bounds.origin.y.0 + block_height;
    let title_top = title.bounds.origin.y.0;

    // The card cover is 200×200, so at the panel's width it lays out square:
    // the whole art shows instead of being cropped top and bottom.
    assert!(
        (image_width - image_height).abs() < 0.5,
        "the square cover lays out {image_width}×{image_height}"
    );
    assert!(
        (image_width - block_width).abs() < 0.5,
        "the cover image is {image_width} px wide in a {block_width} px art block"
    );
    // The block takes the art's own height, so what follows starts under the
    // displayed cover rather than under a taller fixed box.
    assert!(
        (block_height - image_height).abs() < 0.5,
        "the art block is {block_height} px tall around a {image_height} px cover"
    );
    assert!(
        (block_bottom - image_bottom).abs() < 0.5,
        "the cover image ends at {image_bottom}, off the art block's {block_bottom}"
    );
    assert!(
        title_top >= block_bottom + 0.5,
        "the title starts at {title_top}, before the art block ends at {block_bottom}"
    );
}

/// A laid-out box, as `(left, top, right, bottom)`.
type LayoutBox = (f32, f32, f32, f32);

/// The node's laid-out box, as `(left, top, right, bottom)`.
fn box_of(node: &LayoutNode) -> LayoutBox {
    let origin = node.bounds.origin;
    (
        origin.x.0,
        origin.y.0,
        origin.x.0 + node.bounds.size.width.0,
        origin.y.0 + node.bounds.size.height.0,
    )
}

/// A header press takes that column's order, a second press reverses it, and
/// the arrow moves to the field that holds the listing — the strip says the
/// order once, never twice.
#[test]
fn a_header_press_takes_that_columns_order() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();

    // The flat listing opens in the file order, which has no column of its
    // own: the leading cell states it and no label carries an arrow.
    assert_eq!(
        app.screen().count("id:track-sort-label").unwrap(),
        1,
        "the file order shows in the leading cell"
    );
    assert_eq!(app.screen().count("text:Title \u{2191}").unwrap(), 0);

    app.press("id:header-artist").unwrap();
    app.wait_for("text:Artist \u{2191}").unwrap();
    assert_eq!(
        app.screen().count("id:track-sort-label").unwrap(),
        0,
        "a column carries the order now, so the leading cell is the menu alone"
    );

    app.press("id:header-artist").unwrap();
    app.wait_for("text:Artist \u{2193}").unwrap();

    // Another column takes the order, and the arrow leaves the first one.
    app.press("id:header-album").unwrap();
    app.wait_for("text:Album \u{2191}").unwrap();
    assert_eq!(app.screen().count("text:Artist \u{2193}").unwrap(), 0);

    app.press("id:header-time").unwrap();
    app.wait_for("text:Time \u{2191}").unwrap();
}

/// The first listing header names every column of the row beneath it, and
/// each label stands over the cells it names rather than floating in the
/// strip's corner.
#[test]
fn the_listing_header_names_every_column_of_the_row() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();

    let nodes = app.screen().layout_nodes();
    let header = by_test_id(&nodes, "sort-header");
    let title = by_test_id(&nodes, "header-title");
    let artist = by_test_id(&nodes, "header-artist");
    let album = by_test_id(&nodes, "header-album");
    let time = by_test_id(&nodes, "header-time");

    for (name, label) in [
        ("Title", title),
        ("Artist", artist),
        ("Album", album),
        ("Time", time),
    ] {
        assert!(
            inside(&nodes, label, header),
            "the {name} label sits inside the header strip"
        );
    }

    // The row's own cells are the columns the labels name: the boxes share
    // their left edges (Time its right edge, on the duration's digits).
    let row_title = by_test_id(&nodes, "row-title");
    let row_artist = by_test_id(&nodes, "row-artist");
    let row_album = by_test_id(&nodes, "row-album");
    let row_duration = by_test_id(&nodes, "row-duration");
    for (name, label, cell) in [
        ("Title", title, row_title),
        ("Artist", artist, row_artist),
        ("Album", album, row_album),
    ] {
        let (label_left, ..) = box_of(label);
        let (cell_left, ..) = box_of(cell);
        assert!(
            (label_left - cell_left).abs() < 1.5,
            "the {name} label starts at {label_left}, its column at {cell_left}"
        );
    }
    let (.., label_right, _) = box_of(time);
    let (.., duration_right, _) = box_of(row_duration);
    assert!(
        (label_right - duration_right).abs() < 1.5,
        "the Time label ends at {label_right}, the durations at {duration_right}"
    );
}

/// The text columns share the row's leftover width by role, not equally: the
/// title takes the most room, the artist next, the album least — the same
/// 2.2/1.2/1.0 factors the header grows by — so a long title truncates later
/// than an equal split allowed while a short album stops holding a third.
#[test]
fn the_library_row_weights_its_text_columns_by_role() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();

    let nodes = app.screen().layout_nodes();
    let widths = ["row-title", "row-artist", "row-album"].map(|test_id| {
        let (left, _, right, _) = box_of(by_test_id(&nodes, test_id));
        right - left
    });
    let [title, artist, album] = widths;

    assert!(
        title > artist && artist > album,
        "the title takes the most room, then the artist, then the album: {widths:?}"
    );
    let unit = (title + artist + album) / (2.2 + 1.2 + 1.0);
    for (name, width, factor) in [
        ("title", title, 2.2),
        ("artist", artist, 1.2),
        ("album", album, 1.0),
    ] {
        assert!(
            (width - factor * unit).abs() < 2.0,
            "the {name} cell is {width} px, the {factor} factor gives {}",
            factor * unit
        );
    }
}

/// An album's track column heads with the number, the title and the time —
/// the cells its rows fill — and names no artist or album column it does not
/// draw.
#[test]
fn the_album_listing_header_heads_the_number_title_and_time() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:nav-artists").unwrap();
    app.press("id:nav-artists").unwrap();
    app.wait_for("id:column-artists >> id:entity-row").unwrap();
    app.press("id:column-artists >> id:entity-row >> nth=0")
        .unwrap();
    app.wait_for("id:column-artist-albums >> id:entity-row")
        .unwrap();
    app.press("id:column-artist-albums >> id:entity-row >> nth=0")
        .unwrap();
    app.wait_for("id:column-tracks >> id:row-title").unwrap();

    let nodes = app.screen().layout_nodes();
    let number = by_test_id(&nodes, "header-number");
    let title = by_test_id(&nodes, "header-title");
    let time = by_test_id(&nodes, "header-time");
    let row_number = by_test_id(&nodes, "row-number");
    let row_title = by_test_id(&nodes, "row-title");
    let row_duration = by_test_id(&nodes, "row-duration");

    let (.., number_right, _) = box_of(number);
    let (.., cell_right, _) = box_of(row_number);
    assert!(
        (number_right - cell_right).abs() < 1.5,
        "the # label ends at {number_right}, the numbers at {cell_right}"
    );
    let (title_left, ..) = box_of(title);
    let (row_title_left, ..) = box_of(row_title);
    assert!(
        (title_left - row_title_left).abs() < 1.5,
        "the Title label starts at {title_left}, the titles at {row_title_left}"
    );
    let (.., time_right, _) = box_of(time);
    let (.., duration_right, _) = box_of(row_duration);
    assert!(
        (time_right - duration_right).abs() < 1.5,
        "the Time label ends at {time_right}, the durations at {duration_right}"
    );

    assert_eq!(
        app.screen().count("id:header-artist").unwrap(),
        0,
        "an album's column draws no artist cells, so its header names none"
    );
}

/// Up Next floats over the stage: opening it must leave the listing its full
/// height, and the panel must hang above the bar inside the stage's flank.
#[test]
fn the_queue_panel_floats_over_the_stage_without_resizing_it() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();

    let closed = box_of(by_test_id(&app.screen().layout_nodes(), "library-stage"));
    app.press("id:queue-toggle").unwrap();
    app.wait_for("id:queue-panel").unwrap();
    let nodes = app.screen().layout_nodes();
    let open = box_of(by_test_id(&nodes, "library-stage"));

    assert!(
        (open.3 - closed.3).abs() < 0.5,
        "the stage ends at {} with the queue open, {} with it closed",
        open.3,
        closed.3
    );

    let panel = box_of(by_test_id(&nodes, "queue-panel"));
    let bar = box_of(by_test_id(&nodes, "player-bar"));
    assert!(
        panel.3 <= bar.1 + 0.5,
        "the panel's bottom {} clears the bar's top {}",
        panel.3,
        bar.1
    );
    assert!(
        panel.0 >= open.0 && panel.2 <= open.2,
        "the panel [{}, {}] lies inside the stage's [{}, {}]",
        panel.0,
        panel.2,
        open.0,
        open.2
    );
    assert!(
        panel.1 >= open.1 && panel.3 <= open.3,
        "the panel [{}, {}] covers the stage's lower flank [{}, {}]",
        panel.1,
        panel.3,
        open.1,
        open.3
    );
}

/// The keyboard sheet's card takes its declared height, so the scroll body
/// gets the remainder instead of collapsing under a content-sized column.
/// The reference shows its groups and rows, not just its header.
#[test]
fn the_shortcut_sheet_card_lays_out_its_height_and_shows_rows() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.set_viewport(size(px(1200.0), px(830.0))).unwrap();
    app.press_key("f1").unwrap();
    app.wait_for("id:shortcut-sheet-card")
        .expect("F1 opens the shortcut sheet card");

    let nodes = app.screen().layout_nodes();
    let card = box_of(by_test_id(&nodes, "shortcut-sheet-card"));
    let body = box_of(by_test_id(&nodes, "shortcut-sheet-body"));

    assert!(
        card.3 - card.1 >= 500.0,
        "the sheet card lays out {} px tall, short of the 540 px token",
        card.3 - card.1
    );
    assert!(
        body.3 - body.1 > 200.0,
        "the scroll body is {} px tall, so the rows below it are clipped",
        body.3 - body.1
    );

    let rows = nodes
        .iter()
        .filter(|node| node.test_id.as_deref() == Some("shortcut-row"))
        .filter(|node| {
            let (left, top, right, bottom) = box_of(node);
            bottom - top > 0.0
                && left >= card.0
                && right <= card.2
                && top >= card.1
                && bottom <= card.3
        })
        .count();
    assert!(
        rows >= 4,
        "only {rows} shortcut rows lay out inside the card, so most keys are invisible"
    );
}

/// Now Playing with nothing playing draws no Up Next block, so the floating
/// panel stays down there and the bar drops its toggle. One empty sentence,
/// no queue copy.
#[test]
fn empty_now_playing_shows_nothing_playing_without_a_queue_block() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:queue-toggle").unwrap();
    app.wait_for("id:queue-panel").unwrap();

    app.press("id:now-playing-toggle").unwrap();
    app.wait_for("id:now-playing").unwrap();

    assert_eq!(
        app.screen().count("id:queue-panel").unwrap(),
        0,
        "the floating panel is down on Now Playing"
    );
    assert_eq!(
        app.screen().count("id:now-playing-up-next").unwrap(),
        0,
        "the hidden Up Next block leaves no empty container"
    );
    assert_eq!(
        app.screen()
            .count("id:now-playing >> text:Nothing playing")
            .unwrap(),
        1,
        "the empty screen keeps its one empty sentence"
    );
    assert_eq!(
        app.screen().count("text:Queue is empty").unwrap(),
        0,
        "the hidden Up Next block contributes no queue copy"
    );
    assert_eq!(
        app.screen().count("id:queue-toggle").unwrap(),
        0,
        "the bar does not offer a panel the screen has no room for"
    );
}

/// The Now Playing stage asks for the hero cover itself — the bar only asks
/// for the thumbnail — and its Up Next block sits on the stage's centered
/// column rather than stretching across it.
#[test]
fn the_now_playing_hero_shows_the_cover_and_up_next_is_centered() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    app.press("id:track-row >> nth=0").unwrap();
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:player-bar >> text:Probe One").unwrap();

    app.press("id:now-playing-toggle").unwrap();
    app.wait_for("id:now-playing").unwrap();

    app.wait_until(
        "the Now Playing hero cover image arrives",
        Duration::from_secs(5),
        |screen| {
            let nodes = screen.layout_nodes();
            let cover = by_test_id(&nodes, "now-playing-cover");
            nodes
                .iter()
                .any(|node| node.kind == ViewKind::Image && inside(&nodes, node, cover))
        },
    )
    .unwrap();

    let nodes = app.screen().layout_nodes();
    let stage = box_of(by_test_id(&nodes, "now-playing"));
    let up_next = box_of(by_test_id(&nodes, "now-playing-up-next"));
    let stage_center = (stage.0 + stage.2) / 2.0;
    let up_next_center = (up_next.0 + up_next.2) / 2.0;
    assert!(
        (up_next_center - stage_center).abs() < 0.5,
        "Up Next's center {up_next_center} sits on the stage's {stage_center}"
    );
    assert!(
        up_next.2 - up_next.0 <= 480.5,
        "Up Next is capped at 480 px, got {}",
        up_next.2 - up_next.0
    );
}

/// The title bar is painted in the palette the window shows: the strip's own
/// fill follows the theme, so a light window never keeps a dark strip.
#[test]
fn the_title_bar_follows_the_palette() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:titlebar").unwrap();
    let fill = |app: &Headless| {
        app.screen()
            .view_style("id:titlebar")
            .unwrap()
            .expect("the title bar is on screen")
            .background_color
    };
    let dark = fill(&app);
    assert_eq!(dark, Some(0x1615_14ff), "the dark strip");

    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    app.press("id:settings-page-appearance").unwrap();
    app.wait_for("id:settings-appearance").unwrap();
    app.press("id:settings-appearance-light").unwrap();

    let light = fill(&app);
    assert_eq!(
        light,
        Some(0xe9ea_ebff),
        "the light family's surface, not the dark strip the theme left behind"
    );
}

/// The 540px card must still fit inside the 800x600 floor. Its outer padding
/// leaves 552px of modal area, so the card may use the height but not exceed it.
#[test]
fn the_shortcut_sheet_fits_the_600px_floor() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.set_viewport(size(px(800.0), px(600.0))).unwrap();
    app.press_key("f1").unwrap();
    app.wait_for("id:shortcut-sheet-card").unwrap();

    let nodes = app.screen().layout_nodes();
    let card = box_of(by_test_id(&nodes, "shortcut-sheet-card"));
    let body = box_of(by_test_id(&nodes, "shortcut-sheet-body"));
    assert!(
        card.1 >= 0.0 && card.3 <= 600.0,
        "the sheet card spans {}..{} in a 600 px window",
        card.1,
        card.3
    );
    assert!(
        body.3 - body.1 > 100.0,
        "the scroll body is {} px tall at the floor",
        body.3 - body.1
    );
}

/// F13: the field rides the strip's own center, not the middle of two
/// unequal flanks — the caption reservation inflates the right flank, so a
/// field laid out between them drifted left. At a wide window the pill's
/// center sits on the strip's center, with the search glyph and the clear
/// control both inside the pill's own box.
#[test]
fn the_search_field_centers_on_the_window() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.set_viewport(size(px(1600.0), px(900.0))).unwrap();
    app.wait_for("id:track-row").unwrap();

    let nodes = app.screen().layout_nodes();
    let bar = by_test_id(&nodes, "titlebar");
    let field = by_test_id(&nodes, "search");
    let glyph = by_test_id(&nodes, "search-glyph");
    let (bar_left, _, bar_right, _) = box_of(bar);
    let (pill_left, _, pill_right, _) = box_of(field);
    let center = (pill_left + pill_right) / 2.0;
    let bar_center = (bar_left + bar_right) / 2.0;
    assert!(
        (center - bar_center).abs() < 1.0,
        "the field centers at {center}, the strip at {bar_center}"
    );

    let (glyph_left, _, glyph_right, _) = box_of(glyph);
    assert!(
        glyph_left >= pill_left && glyph_right <= pill_right,
        "the search glyph spans {glyph_left}..{glyph_right}, outside the pill's {pill_left}..{pill_right}"
    );

    // The 800x600 floor: the pill stays centered and the right flank controls
    // never slide under it; the old Details control is gone.
    app.set_viewport(size(px(800.0), px(600.0))).unwrap();
    let nodes = app.screen().layout_nodes();
    assert_eq!(
        app.screen().count("id:details-toggle").unwrap(),
        0,
        "the title bar's Details control is removed"
    );
    let bar = by_test_id(&nodes, "titlebar");
    let field = by_test_id(&nodes, "search");
    let shortcuts = by_test_id(&nodes, "shortcuts-open");
    let (bar_left, _, bar_right, _) = box_of(bar);
    let (floor_left, _, floor_right, _) = box_of(field);
    let floor_center = (floor_left + floor_right) / 2.0;
    let floor_bar_center = (bar_left + bar_right) / 2.0;
    assert!(
        (floor_center - floor_bar_center).abs() < 1.0,
        "at the floor the field centers at {floor_center}, the strip at {floor_bar_center}"
    );
    let (shortcuts_left, ..) = box_of(shortcuts);
    assert!(
        floor_right <= shortcuts_left,
        "the pill ends at {floor_right}, before Shortcuts at {shortcuts_left}"
    );
    assert_eq!(
        app.screen().count("id:settings-open").unwrap_or(0),
        0,
        "the title bar's Settings gear is removed"
    );
    assert_eq!(
        app.screen().count("id:tools-open").unwrap_or(0),
        0,
        "the title bar's Tools control is removed"
    );

    app.set_viewport(size(px(1600.0), px(900.0))).unwrap();
    app.type_text("id:search", "probe").unwrap();
    app.wait_for("id:search-clear")
        .expect("a query shows the clear control");
    let nodes = app.screen().layout_nodes();
    let field = by_test_id(&nodes, "search");
    let (pill_left, _, pill_right, _) = box_of(field);
    let clear = by_test_id(&nodes, "search-clear");
    let (clear_left, _, clear_right, _) = box_of(clear);
    assert!(
        clear_left >= pill_left && clear_right <= pill_right,
        "the clear control spans {clear_left}..{clear_right}, outside the pill's {pill_left}..{pill_right}"
    );
}

/// F5: typing exposes a clear control that takes the Escape path's write,
/// remounts the native field empty, restores the full listing and hands the
/// field back focused — the `Ctrl+K` hint stays hidden, since an empty
/// focused field is exactly when it must not show.
#[test]
fn the_clear_control_clears_and_keeps_focus() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();

    app.type_text("id:search", "probe").unwrap();
    app.wait_for("id:search-clear")
        .expect("the field carries a query");
    app.wait_for_gone("text:Probe One", Duration::from_secs(2))
        .expect("the needle filters the listing");

    app.press("id:search-clear").unwrap();
    app.wait_for("text:Probe One")
        .expect("the clear restores the full listing");
    app.wait_for("text:Probe Two").expect("every row returns");
    assert_eq!(
        app.screen().input_text("id:search").unwrap(),
        Some(""),
        "the clear remounts the native field empty"
    );
    app.wait_for_gone("id:search-clear", Duration::from_secs(2))
        .expect("an empty query hides the clear control");

    // The remount dropped the native field's focus; the clear control asks
    // for it back, so a plain keystroke lands in the field again.
    app.press_key("x").unwrap();
    app.wait_for("id:search-clear")
        .expect("the refocused field takes the next keystroke");
    assert_eq!(
        app.screen().input_text("id:search").unwrap(),
        Some("x"),
        "the field holds the focus the remount dropped"
    );
}
fn start_toast_probe() -> Headless {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app
}

fn start_toast_probe_manual() -> Headless {
    let mut app = Headless::start(layout_desktop_manual()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app
}

fn count_test_id(app: &Headless, test_id: &str) -> usize {
    app.screen()
        .layout_nodes()
        .iter()
        .filter(|node| node.test_id.as_deref() == Some(test_id))
        .count()
}

fn text_of(app: &Headless, test_id: &str) -> String {
    let nodes = app.screen().layout_nodes();
    by_test_id(&nodes, test_id)
        .text
        .as_ref()
        .map_or_else(String::new, |text| text.text.text.clone())
}

/// The empty stack is no card at all: no card, no dismiss target, and the
/// traversal has no toast slot.
#[test]
fn an_empty_toast_stack_paints_no_card() {
    let mut app = start_toast_probe();
    app.wait_for("id:toast-readout").unwrap();
    assert_eq!(count_test_id(&app, "toast-card"), 0);
    assert!(app.screen().id("id:toast-dismiss").is_err());
    assert_eq!(count_test_id(&app, "toast-stack"), 1);
    assert_eq!(text_of(&app, "toast-readout"), "toasts none");
}

/// One card: 320 px wide, 16 px from the stage's right edge and 16 px above
/// the player bar, with its title, body, and dismiss control on screen.
#[test]
fn a_toast_card_is_320_wide_and_inset_16() {
    let mut app = start_toast_probe();
    app.press("id:toast-success").unwrap();
    app.wait_for("id:toast-card").unwrap();
    app.wait_for("text:/probe folder/").unwrap();
    app.wait_for("label:Success, Folder added, probe folder \u{00b7} scanning")
        .unwrap();

    let nodes = app.screen().layout_nodes();
    let card = by_test_id(&nodes, "toast-card");
    let stage = by_test_id(&nodes, "library-stage");
    let bar = box_of(by_test_id(&nodes, "player-bar"));
    let (left, _top, right, bottom) = box_of(card);
    let (stage_left, _stage_top, stage_right, stage_bottom) = box_of(stage);
    assert!((right - left - 320.0).abs() < 0.5, "the card is 320 wide");
    assert!(
        (stage_right - right - 16.0).abs() < 0.5,
        "the card sits 16 px from the stage's right edge"
    );
    assert!(
        (stage_bottom - bottom - 16.0).abs() < 0.5,
        "the card sits 16 px above the stage's bottom edge"
    );
    assert!(
        (bar.1 - bottom - 16.0).abs() < 0.5,
        "the stage's bottom is the player bar's top"
    );
    assert!(stage_left < left);
    assert!(count_test_id(&app, "toast-dismiss") == 1);
    assert_eq!(text_of(&app, "toast-title"), "Folder added");
    assert!(text_of(&app, "toast-body").contains("probe folder"));
}

/// The dismiss control removes its own card; the stack returns to empty.
#[test]
fn the_dismiss_control_removes_its_card() {
    let mut app = start_toast_probe();
    app.press("id:toast-success").unwrap();
    app.wait_for("id:toast-card").unwrap();
    app.press("id:toast-dismiss").unwrap();
    app.wait_for_gone("id:toast-card", Duration::from_secs(2))
        .unwrap();
    app.wait_for("text:/toasts none/").unwrap();
}

/// Hover freezes the countdown: six seconds pass while the pointer rests on
/// the card and it stays; moving the pointer away resumes the remaining time
/// and the same six seconds later it is gone.
#[test]
fn hovering_a_toast_pauses_its_expiry() {
    let mut app = start_toast_probe_manual();
    app.press("id:toast-success").unwrap();
    app.wait_for("id:toast-card").unwrap();

    app.hover("id:toast-card").unwrap();
    app.run_for(Duration::from_secs(6)).unwrap();
    assert_eq!(
        count_test_id(&app, "toast-card"),
        1,
        "the hovered card outlives its five-second deadline"
    );

    app.hover("id:player-bar").unwrap();
    app.run_for(Duration::from_secs(6)).unwrap();
    app.wait_for_gone("id:toast-card", Duration::from_secs(2))
        .expect("unhovering resumed the lifetime");
}

/// Opening Up Next lifts the stack above the panel: the same card moves up
/// by the panel height plus the standard 8 px gap.
#[test]
fn the_open_queue_lifts_the_stack_clear_of_its_panel() {
    let mut app = start_toast_probe();
    app.press("id:toast-success").unwrap();
    app.wait_for("id:toast-card").unwrap();
    let low = box_of(by_test_id(&app.screen().layout_nodes(), "toast-card")).3;

    app.press("id:queue-toggle").unwrap();
    app.wait_for("id:queue-panel").unwrap();
    let high = box_of(by_test_id(&app.screen().layout_nodes(), "toast-card")).3;

    assert!(
        (low - high - 288.0).abs() < 0.5,
        "the open queue lifted the card by {}, not 288",
        low - high
    );
}

/// The cap is three: the fourth toast evicts the oldest non-Error and the
/// Error survives.
#[test]
fn the_stack_caps_at_three_evicting_the_oldest_non_error() {
    let mut app = start_toast_probe();
    for trigger in [
        "toast-success",
        "toast-warning",
        "toast-error",
        "toast-info",
    ] {
        app.press(&format!("id:{trigger}")).unwrap();
    }
    app.wait_for("text:/fourth toast/").unwrap();
    assert_eq!(count_test_id(&app, "toast-card"), 3);
    let readout = text_of(&app, "toast-readout");
    assert!(
        !readout.contains("Folder added"),
        "the oldest non-Error left"
    );
    assert!(readout.contains("Warning:Library scan"));
    assert!(readout.contains("Error:Playback error"));
    assert!(readout.contains("Info:System"));
}

/// The two folder outcomes: acceptance is a Success, a refusal a Warning.
#[test]
fn folder_outcomes_become_success_and_warning_toasts() {
    let mut app = start_toast_probe();
    app.press("id:add-folder").unwrap();
    app.wait_for("text:/Success:Folder added:/").unwrap();

    app.press("id:refuse-folder").unwrap();
    app.wait_for("text:/Warning:Folder not added:Path does not exist:/")
        .unwrap();
}

/// Over Settings → Advanced, the cache clear and the ReplayGain pass keep
/// their inline status and also settle a toast: the ticket's golden is this
/// laid-out proof, because the repo has no image harness.
#[test]
fn settings_outcomes_settle_toasts_over_their_inline_status() {
    let mut app = start_toast_probe();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-page-advanced").unwrap();
    app.press("id:settings-page-advanced").unwrap();
    app.wait_for("id:settings-advanced").unwrap();
    app.wait_for("id:settings-advanced-cache").unwrap();

    // The real Clear control, then the service's settled verdict: both the
    // inline line and a Success toast.
    app.press("id:settings-clear-thumbnails").unwrap();
    app.press("id:serve-clear-ok").unwrap();
    app.wait_for("id:settings-cache-status").unwrap();
    app.wait_for("text:/Success:Thumbnail cache cleared:Thumbnail cache cleared/")
        .unwrap();
    assert_eq!(
        text_of(&app, "settings-cache-status"),
        "Thumbnail cache cleared"
    );
    assert!(count_test_id(&app, "toast-card") >= 1);

    app.press("id:serve-clear-fail").unwrap();
    app.wait_for(
        "text:/Error:Thumbnail cache cleared:Could not clear the thumbnail cache: the disk is busy/",
    )
    .unwrap();
    assert_eq!(
        text_of(&app, "settings-cache-status"),
        "Could not clear the thumbnail cache: the disk is busy"
    );

    // Inline progress during the pass, then its two settled outcomes.
    app.press("id:serve-pass-progress").unwrap();
    app.wait_for("text:/3\\/10/").unwrap();
    assert_eq!(text_of(&app, "settings-pass-progress"), "3/10");

    app.press("id:serve-pass-clean").unwrap();
    app.wait_for("text:/Success:ReplayGain complete:4 analyzed, 0 skipped/")
        .unwrap();
    assert_eq!(
        text_of(&app, "settings-pass-status"),
        "ReplayGain pass: measured 4, skipped 0, failed 0"
    );

    app.press("id:serve-pass-skipped").unwrap();
    app.wait_for("text:/Warning:ReplayGain complete:3 analyzed, 2 skipped/")
        .unwrap();
    assert_eq!(
        text_of(&app, "settings-pass-status"),
        "ReplayGain pass: measured 3, skipped 2, failed 0"
    );
}

/// The ticket's "one toast of each severity" golden, as cards: three stack,
/// with three distinct titles beside their severity words. The glyph mapping
/// (check, triangle, octagon) is asserted in `shell::toasts`' unit test, since
/// the layout tree carries no icon content.
#[test]
fn three_severities_stack_as_three_cards_with_distinct_titles() {
    let mut app = start_toast_probe();
    for trigger in ["toast-success", "toast-warning", "toast-error"] {
        app.press(&format!("id:{trigger}")).unwrap();
    }
    app.wait_for("id:toast-card").unwrap();
    assert_eq!(count_test_id(&app, "toast-card"), 3);

    let nodes = app.screen().layout_nodes();
    let mut titles: Vec<String> = nodes
        .iter()
        .filter(|node| node.test_id.as_deref() == Some("toast-title"))
        .filter_map(|node| node.text.as_ref().map(|text| text.text.text.clone()))
        .collect();
    titles.sort();
    assert_eq!(
        titles,
        ["Folder added", "Library scan", "Playback error"],
        "one title per severity"
    );

    let readout = text_of(&app, "toast-readout");
    for pair in [
        "Success:Folder added",
        "Warning:Library scan",
        "Error:Playback error",
    ] {
        assert!(readout.contains(pair), "{pair} in {readout}");
    }
}

/// The picker's failure is one Warning toast titled "Folder picker failed"
/// whose body carries the platform error and the typed-path fallback.
#[test]
fn a_picker_failure_becomes_a_warning_toast_with_the_typed_path_fallback() {
    // The keyed body's English dictionary text: the platform error carried
    // untranslated beside the typed-path fallback sentence.
    use riff_backend::domain::messages::MenusKey;
    let body = riff_gui_model::i18n::translations().translate(
        "en",
        MenusKey::ToastPickerFailedBody.as_str(),
        &[("detail", "no display".to_owned())],
    );
    assert!(body.contains("no display"), "the platform error is carried");
    assert!(body.contains("Type the path in Settings \u{2192} Library"));

    let mut app = start_toast_probe();
    app.press("id:picker-fail").unwrap();
    app.wait_for("text:/Warning:Folder picker failed:The folder picker could not open \\(no display\\)\\. Type the path in Settings \u{2192} Library\\./")
        .unwrap();
    assert_eq!(text_of(&app, "toast-expiry"), "expires true");
}

/// A notice renders its title and body from typed keys in the active locale:
/// a synthetic Polish dictionary proves both halves come through the key
/// path, not from an English fixture string.
#[test]
fn a_notice_renders_from_keys_in_a_non_english_locale() {
    use std::collections::HashMap;

    let polish = HashMap::from([
        ("common.source.system".to_owned(), "System PL".to_owned()),
        (
            "common.notice.playback_history_failed".to_owned(),
            "Nie udało się zapisać historii odtwarzania: %{detail}".to_owned(),
        ),
    ]);
    let translations =
        riff_gui_model::i18n::translations().extend(HashMap::from([("pl".to_owned(), polish)]));
    let mut config = EngineConfig::new(
        nsh_testing::windowed_root::<LayoutProbeApp>().translations(translations),
    );
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config.environment.locale =
        nsh_core::platform::Locale::parse("pl").expect("a parseable locale");
    config.environment.locale_settings.languages =
        nsh_core::platform::Languages::parse(["pl"]).expect("one preferred language");

    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:notice-localized").unwrap();
    app.wait_for("text:/Info:System PL:Nie udało się zapisać historii odtwarzania: boom/")
        .expect("the notice renders both halves in Polish");
    assert!(
        !text_of(&app, "toast-readout").contains("Failed to record play history"),
        "the English fixture string must not leak"
    );
}

/// Both a library error and a playback error render the active locale's
/// keyed sentence with the decoder's detail left untranslated inside it.
#[test]
fn errors_render_from_keys_with_the_detail_untranslated_in_a_non_english_locale() {
    use std::collections::HashMap;

    let polish = HashMap::from([
        (
            "common.error.metadata_read".to_owned(),
            "Błąd odczytu metadanych: %{detail}".to_owned(),
        ),
        (
            "common.error.decode".to_owned(),
            "Błąd dekodowania: %{detail}".to_owned(),
        ),
    ]);
    let translations =
        riff_gui_model::i18n::translations().extend(HashMap::from([("pl".to_owned(), polish)]));
    let mut config = EngineConfig::new(
        nsh_testing::windowed_root::<LayoutProbeApp>().translations(translations),
    );
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config.environment.locale =
        nsh_core::platform::Locale::parse("pl").expect("a parseable locale");
    config.environment.locale_settings.languages =
        nsh_core::platform::Languages::parse(["pl"]).expect("one preferred language");

    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.wait_for("text:Błąd odczytu metadanych: decoder text | Błąd dekodowania: decoder text")
        .expect("both keyed sentences render in Polish with the detail verbatim");
}

/// A backend playback notice becomes an Error toast and never reaches the
/// titlebar: the chrome strip has no event slot.
#[test]
fn a_playback_notice_toasts_without_reaching_the_titlebar() {
    let mut app = start_toast_probe();
    app.press("id:notice-playback-error").unwrap();
    app.wait_for("text:/Error:Playback error:the stage says no/")
        .unwrap();
    assert!(app.screen().id("id:status").is_err(), "no status slot");
}

/// Every backend notice source routes through the one registry: severity is
/// carried, the title names the source, and the Warning lifetime is set.
#[test]
fn every_notice_source_routes_through_the_toast_registry() {
    let mut app = start_toast_probe();
    for (id, title) in [
        ("notice-playback", "Playback error"),
        ("notice-scan", "Library scan"),
        ("notice-tagedit", "Tags"),
        ("notice-library", "Library"),
        ("notice-settings", "Settings"),
        ("notice-system", "System"),
        ("notice-replaygain", "ReplayGain"),
    ] {
        app.press(&format!("id:{id}")).unwrap();
        app.wait_for(&format!("text:/Warning:{title}:probe /"))
            .unwrap();
        assert_eq!(
            text_of(&app, "toast-expiry"),
            "expires true",
            "{title} is a Warning with an eight-second lifetime"
        );
    }
}

/// The title bar is the chrome strip only: no status slot that could carry
/// toast or notice text.
#[test]
fn the_titlebar_paints_no_toast_text() {
    let mut app = start_toast_probe();
    app.press("id:toast-error").unwrap();
    app.wait_for("id:toast-card").unwrap();
    assert!(app.screen().id("id:status").is_err(), "no status slot");
}

// --- Scan outcomes --------------------------------------------------------

/// A picker scan: the accepted root is registered and its completion goes to
/// the OS notification, so the stack keeps only the picker's own "Folder
/// added" card.
#[test]
fn a_picker_scan_skips_its_completion_toast() {
    let picker = picker_probe_path();
    let displayed = displayed_path(&picker);
    let mut app = start_scan_probe();

    app.press("id:scan-picker").unwrap();
    app.press("id:scan-picker-progress").unwrap();
    app.press("id:scan-picker-complete").unwrap();
    app.run_for(Duration::from_millis(100)).unwrap();

    // The picker's own "Folder added" card only: the manual completion is
    // routed to the OS notification.
    assert_eq!(count_test_id(&app, "toast-card"), 1);
    let readout = text_of(&app, "toast-readout");
    assert!(
        readout.contains("Folder added"),
        "the picker's own card remains: {readout}"
    );
    assert!(
        !readout.contains("Scan complete"),
        "the manual completion adds no card: {readout}"
    );
    assert!(
        readout.contains(&displayed),
        "the picker card names the accepted root: {readout}"
    );
}

/// A scan's progress stays out of the UI entirely; only its completion
/// settles one Success toast with the total.
#[test]
fn a_scan_progresses_to_completion_with_a_success_toast() {
    let root = display_of(SCAN_ROOT);
    let mut app = start_scan_probe();

    app.press("id:scan-start").unwrap();
    app.press("id:scan-progress").unwrap();
    assert_eq!(
        count_test_id(&app, "toast-card"),
        0,
        "progress stays out of the stack"
    );

    app.press("id:scan-progress-more").unwrap();
    assert_eq!(
        count_test_id(&app, "toast-card"),
        0,
        "a second batch still adds no card"
    );

    app.press("id:scan-complete").unwrap();
    app.wait_until(
        "the scan completion toast",
        Duration::from_secs(3),
        |screen| {
            screen.texts().iter().any(|text| {
                text.contains("Success:Scan complete:120 tracks in") && text.contains(&root)
            })
        },
    )
    .unwrap();
    assert_eq!(count_test_id(&app, "toast-card"), 1);
    assert_eq!(
        text_of(&app, "toast-readout"),
        format!("Success:Scan complete:120 tracks in {root}")
    );
}

/// A failed scan reports the service's reason as a persistent Error.
#[test]
fn a_failed_scan_reports_an_error_toast_that_persists() {
    let mut app = start_scan_probe();
    app.press("id:scan-start").unwrap();
    app.press("id:scan-progress").unwrap();

    app.press("id:scan-fail").unwrap();
    app.wait_for("text:/Error:Scan failed:disk on fire/")
        .unwrap();
    assert_eq!(count_test_id(&app, "toast-card"), 1);

    app.run_for(Duration::from_secs(6)).unwrap();
    assert!(
        text_of(&app, "toast-readout").contains("Error:Scan failed:disk on fire"),
        "an Error toast never expires"
    );
}

/// A cancelled scan publishes no outcome and no toast.
#[test]
fn a_cancelled_scan_publishes_no_toast() {
    let mut app = start_scan_probe();
    app.press("id:scan-start").unwrap();
    app.press("id:scan-progress").unwrap();

    app.press("id:scan-cancel").unwrap();
    assert_eq!(count_test_id(&app, "toast-card"), 0);
    assert_eq!(text_of(&app, "toast-readout"), "toasts none");
}

/// A watcher scan requests nothing; its completion toasts the total.
#[test]
fn a_watcher_scan_completes_with_a_toast() {
    let root = display_of(WATCH_ROOT);
    let mut app = start_scan_probe();

    app.press("id:scan-watch-start").unwrap();
    app.press("id:scan-watch-complete").unwrap();
    app.wait_until(
        "the watcher scan's completion toast",
        Duration::from_secs(3),
        |screen| {
            screen
                .texts()
                .iter()
                .any(|text| text.contains("Success:Scan complete:7 tracks in"))
        },
    )
    .unwrap();
    assert_eq!(count_test_id(&app, "toast-card"), 1);
    assert_eq!(
        text_of(&app, "toast-readout"),
        format!("Success:Scan complete:7 tracks in {root}")
    );
}

// --- Properties (ticket 05) -------------------------------------------------

/// The scripted layout addendum's grid: the shell stage at 1280x800 and
/// 800x600 with Properties folded and explicitly opened, in flow beside the
/// rails, with no resize auto-fold.
#[test]
fn properties_pane_widths_hold_at_the_desktop_and_the_800x600_floor() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    let stage_width = |app: &Headless| {
        let nodes = app.screen().layout_nodes();
        let (left, _, right, _) = box_of(by_test_id(&nodes, "library-stage"));
        right - left
    };
    let wait_stage = |app: &mut Headless, label: &str, expected: f32| {
        app.wait_until(label, Duration::from_secs(2), |screen| {
            let nodes = screen.layout_nodes();
            let (left, _, right, _) = box_of(by_test_id(&nodes, "library-stage"));
            ((right - left) - expected).abs() < 1.5
        })
        .unwrap_or_else(|error| panic!("{label}: {error}"));
    };

    wait_stage(&mut app, "the 1280x800 default stage", 920.0);
    assert_eq!(
        app.screen().count("id:inspector").unwrap(),
        0,
        "Properties starts folded at the desktop size"
    );
    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector").unwrap();
    wait_stage(&mut app, "open Properties at 1280x800", 620.0);
    {
        let nodes = app.screen().layout_nodes();
        let stage = box_of(by_test_id(&nodes, "library-stage"));
        let pane = box_of(by_test_id(&nodes, "inspector"));
        let rail = box_of(by_test_id(&nodes, "right-rail"));
        assert!((pane.2 - pane.0 - 300.0).abs() < 0.5);
        assert!(
            (stage.2 - pane.0).abs() < 1.5,
            "the pane sits right of the stage"
        );
        assert!(
            (pane.2 - rail.0).abs() < 1.5,
            "the pane sits left of the rail"
        );
    }

    app.set_viewport(size(px(800.0), px(600.0))).unwrap();
    app.wait_until(
        "the shell reaches the 800 px floor",
        Duration::from_secs(2),
        |screen| {
            screen.layout_nodes().iter().any(|node| {
                node.test_id.as_deref() == Some("shell")
                    && (node.bounds.size.width.0 - 800.0).abs() < 0.5
            })
        },
    )
    .unwrap();
    wait_stage(&mut app, "both panes open at the floor", 140.0);
    assert_eq!(
        app.screen().count("id:inspector").unwrap(),
        1,
        "resizing never auto-folds the explicitly open Properties pane"
    );

    app.press_key("ctrl+b").unwrap();
    wait_stage(&mut app, "left folded, Properties open at the floor", 420.0);
    app.press_key("ctrl+i").unwrap();
    app.wait_for_gone("id:inspector", Duration::from_secs(2))
        .unwrap();
    wait_stage(&mut app, "both folded at the floor", 720.0);
    app.press_key("ctrl+i").unwrap();
    app.wait_for("id:inspector").unwrap();
    wait_stage(&mut app, "Properties reopened at the floor", 420.0);
    app.press_key("ctrl+b").unwrap();
    wait_stage(&mut app, "both panes open again at the floor", 140.0);

    app.set_viewport(size(px(1280.0), px(800.0))).unwrap();
    app.wait_for("id:track-list").unwrap();
    wait_stage(&mut app, "back at 1280x800", 620.0);
    assert_eq!(
        app.screen().count("id:inspector").unwrap(),
        1,
        "the open pane stays open through a resize back up"
    );
    assert!(stage_width(&app) > 0.0);
}

/// The Properties header keeps one height across placeholder and readout,
/// and the shared placeholder centers its `Select track` title horizontally
/// with its start action inside the body.
#[test]
fn properties_header_height_is_stable_and_the_placeholder_centers() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector-placeholder").unwrap();

    let nodes = app.screen().layout_nodes();
    let header = box_of(by_test_id(&nodes, "inspector-header"));
    let body = box_of(by_test_id(&nodes, "inspector-body"));
    let title = box_of(by_test_id(&nodes, "inspector-placeholder"));
    let start = box_of(by_test_id(&nodes, "inspector-placeholder-start"));
    let header_h = header.3 - header.1;
    assert!(
        (header_h - riff_gui_theme::tokens::PROPERTIES_HEADER_H).abs() < 0.5,
        "the header is {header_h} px tall"
    );
    assert_eq!(
        text_of(&app, "inspector-placeholder"),
        "Select track",
        "the placeholder is the exact copy"
    );
    let title_cx = (title.0 + title.2) / 2.0;
    let body_cx = (body.0 + body.2) / 2.0;
    assert!(
        (title_cx - body_cx).abs() < 2.0,
        "the placeholder title centers horizontally on the body: {title:?} vs {body:?}"
    );
    assert!(
        title.0 >= body.0 - 0.5
            && title.2 <= body.2 + 0.5
            && title.1 >= body.1 - 0.5
            && title.3 <= body.3 + 0.5,
        "the placeholder title lies inside the body: {title:?} vs {body:?}"
    );
    assert!(
        start.0 >= body.0 - 0.5
            && start.2 <= body.2 + 0.5
            && start.1 >= body.1 - 0.5
            && start.3 <= body.3 + 0.5,
        "the placeholder start action lies inside the body: {start:?} vs {body:?}"
    );
    assert_eq!(
        app.screen().count("id:inspector-title").unwrap(),
        0,
        "the placeholder body shows no readout"
    );

    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:inspector-title").unwrap();
    app.wait_for("id:inspector-header >> text:TRACK").unwrap();
    let nodes = app.screen().layout_nodes();
    let readout_header = box_of(by_test_id(&nodes, "inspector-header"));
    assert!(
        ((readout_header.3 - readout_header.1) - header_h).abs() < 0.5,
        "the header height does not shift between placeholder and readout"
    );
}

/// Up Next anchors to the stage rectangle: 12 px insets, clamped to the
/// stage width at 1280x800 and the 800x600 floor, never covering the
/// Properties pane or either rail.
#[test]
fn up_next_anchors_to_the_stage_and_clamps_at_both_sizes() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.press("id:queue-toggle").unwrap();
    app.wait_for("id:queue-panel").unwrap();

    let assert_contained = |app: &Headless, label: &str| {
        let nodes = app.screen().layout_nodes();
        let panel = box_of(by_test_id(&nodes, "queue-panel"));
        let stage = box_of(by_test_id(&nodes, "library-stage"));
        let rail = box_of(by_test_id(&nodes, "right-rail"));
        let inset = riff_gui_theme::tokens::SPACE_LG;
        assert!(
            (stage.2 - panel.2 - inset).abs() < 1.5,
            "{label}: panel right {} is 12 px inside stage right {}",
            panel.2,
            stage.2
        );
        assert!(
            (stage.3 - panel.3 - inset).abs() < 1.5,
            "{label}: panel bottom {} is 12 px above stage bottom {}",
            panel.3,
            stage.3
        );
        assert!(
            panel.0 >= stage.0 + inset - 1.5 && panel.2 <= stage.2 - inset + 1.5,
            "{label}: panel [{}, {}] stays inside the stage [{}, {}]",
            panel.0,
            panel.2,
            stage.0,
            stage.2
        );
        assert!(
            panel.2 <= rail.0 + 0.5,
            "{label}: Up Next never reaches the right rail"
        );
        if let Some(pane) = nodes
            .iter()
            .find(|node| node.test_id.as_deref() == Some("inspector"))
        {
            let pane = box_of(pane);
            assert!(
                panel.2 <= pane.0 + 0.5,
                "{label}: Up Next never covers the Properties pane"
            );
        }
    };
    assert_contained(&app, "1280x800 default");
    {
        let nodes = app.screen().layout_nodes();
        let panel = box_of(by_test_id(&nodes, "queue-panel"));
        assert!((panel.2 - panel.0 - 360.0).abs() < 0.5);
    }

    app.set_viewport(size(px(800.0), px(600.0))).unwrap();
    app.wait_until(
        "the shell reaches the 800 px floor",
        Duration::from_secs(2),
        |screen| {
            screen.layout_nodes().iter().any(|node| {
                node.test_id.as_deref() == Some("shell")
                    && (node.bounds.size.width.0 - 800.0).abs() < 0.5
            })
        },
    )
    .unwrap();
    assert_contained(&app, "800x600 default");
    {
        let nodes = app.screen().layout_nodes();
        let panel = box_of(by_test_id(&nodes, "queue-panel"));
        assert!(
            (panel.2 - panel.0 - 360.0).abs() < 0.5,
            "the 360 px card fits the 440 px default floor stage"
        );
    }

    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector").unwrap();
    app.wait_until(
        "the queue card clamps to the 140 px stage minus insets",
        Duration::from_secs(2),
        |screen| {
            let nodes = screen.layout_nodes();
            nodes
                .iter()
                .find(|node| node.test_id.as_deref() == Some("queue-panel"))
                .is_some_and(|panel| (panel.bounds.size.width.0 - 116.0).abs() < 1.5)
        },
    )
    .expect("the card clamps to the stage width minus both 12 px insets");
    assert_contained(&app, "800x600 both panes open");
}

/// A completed scan records its summary through the store and bumps the
/// Library generation; the Settings freshness row reads the new stamp even
/// though the scan itself never wrote the signal.
#[test]
fn a_completed_scan_refreshes_the_last_scanned_readout() {
    let mut app =
        Headless::start(scan_desktop(crate::windowed_root::<ScanRefreshProbeApp>())).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    app.wait_for("text:just now")
        .expect("the seeded 30 s stamp reads fresh");

    app.press("id:scan-start").unwrap();
    app.press("id:scan-refresh").unwrap();
    app.wait_for("text:/Success:Scan complete:120 tracks in/")
        .expect("the completion still toasts");
    app.wait_for("text:12 minutes ago")
        .expect("the settings freshness row shows the recorded stamp");
    assert_eq!(text_of(&app, "library-last-scan"), "12 minutes ago");
}

/// The suite's visual baseline for the shipped tool-tab frame. There is no
/// PNG comparator in the nsh suite, so the baseline pins the laid-out boxes
/// and palette fills through the real shell at 1280x800 and 800x600 across
/// dark, light, High Contrast and Reduce Motion: the default folded
/// Properties state with Library open, both panes open, all five left tabs,
/// the Duplicates split, the Settings stage and pane, and the Properties
/// placeholder.
#[test]
fn tool_tab_visual_baseline_holds_across_sizes_palettes_and_motion() {
    use nsh_core::Checked;
    use riff_gui_theme::Palette;

    let mut app = Headless::start(layout_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();

    let resize = |app: &mut Headless, width: f32, height: f32| {
        app.set_viewport(size(px(width), px(height))).unwrap();
        app.wait_until(
            "the shell reaches the viewport size",
            Duration::from_secs(2),
            move |screen| {
                screen.layout_nodes().iter().any(|node| {
                    node.test_id.as_deref() == Some("shell")
                        && (node.bounds.size.width.0 - width).abs() < 0.5
                })
            },
        )
        .unwrap();
    };
    let box_of_id = |app: &Headless, id: &str| {
        let nodes = app.screen().layout_nodes();
        box_of(by_test_id(&nodes, id))
    };
    let stage_width = |app: &Headless, id: &str| {
        let (left, _, right, _) = box_of_id(app, id);
        right - left
    };
    let fill = |app: &Headless, id: &str| {
        app.screen()
            .view_style(&format!("id:{id}"))
            .unwrap()
            .unwrap_or_else(|| panic!("{id} is on screen"))
            .background_color
    };
    let expect_fill = |app: &Headless, id: &str, hsla: nsh_core::color::Hsla, label: &str| {
        assert_eq!(
            fill(app, id),
            Some(nsh_core::Color::from(hsla).0),
            "{label}: `{id}` fill"
        );
    };

    let configs = [
        ("dark", "settings-appearance-dark", Palette::dark(), false),
        (
            "light",
            "settings-appearance-light",
            Palette::light(),
            false,
        ),
        (
            "high contrast",
            "settings-appearance-dark-high-contrast",
            Palette::dark().high_contrast(),
            false,
        ),
        (
            "reduce motion",
            "settings-appearance-dark",
            Palette::dark(),
            true,
        ),
    ];
    let sizes = [(1280.0_f32, 800.0_f32), (800.0, 600.0)];

    for (config, appearance_id, palette, reduce_motion) in configs {
        app.press("id:rail-tab-settings").unwrap();
        app.wait_for("id:settings-pane").unwrap();
        app.wait_for("id:settings").unwrap();
        app.press("id:settings-page-appearance").unwrap();
        app.wait_for("id:settings-appearance").unwrap();
        app.press(&format!("id:{appearance_id}")).unwrap();

        let toggle = "id:settings-reduce-motion-toggle";
        let checked = app.screen().accessibility_state(toggle).unwrap().checked;
        let want_checked = if reduce_motion {
            Checked::True
        } else {
            Checked::False
        };
        if checked != Some(want_checked) {
            app.press(toggle).unwrap();
        }
        assert_eq!(
            app.screen().accessibility_state(toggle).unwrap().checked,
            Some(want_checked),
            "{config}: Reduce Motion state"
        );

        for (width, height) in sizes {
            resize(&mut app, width, height);
            if !app.screen().matches("id:settings-pane").unwrap_or(false) {
                app.press("id:rail-tab-settings").unwrap();
                app.wait_for("id:settings-pane").unwrap();
                app.wait_for("id:settings").unwrap();
            }
            let label = format!("{config} {width:.0}x{height:.0}");

            let titlebar = box_of_id(&app, "titlebar");
            let player_bar = box_of_id(&app, "player-bar");
            let left_rail = box_of_id(&app, "left-rail");
            let right_rail = box_of_id(&app, "right-rail");
            assert_eq!(titlebar.3 - titlebar.1, 56.0, "{label}: titlebar height");
            assert_eq!(
                player_bar.3 - player_bar.1,
                88.0,
                "{label}: player bar height"
            );
            assert_eq!(left_rail.2 - left_rail.0, 40.0, "{label}: left rail width");
            assert_eq!(
                right_rail.2 - right_rail.0,
                40.0,
                "{label}: right rail width"
            );

            // Settings stage and pane while the Appearance page is open.
            let settings_pane = box_of_id(&app, "settings-pane");
            assert_eq!(
                settings_pane.2 - settings_pane.0,
                280.0,
                "{label}: Settings pane width"
            );
            assert!(
                (stage_width(&app, "settings") - (width - 360.0)).abs() < 1.5,
                "{label}: Settings stage width"
            );
            expect_fill(&app, "titlebar", palette.surface, &label);
            // The left rail's surface paints on the scroll wrapper; its
            // `left-rail` test id names the scrolling strip inside.
            expect_fill(&app, "rail-shell", palette.surface, &label);
            expect_fill(&app, "right-rail", palette.surface, &label);
            expect_fill(&app, "settings-pane", palette.surface, &label);
            expect_fill(&app, "settings", palette.surface_row, &label);
            expect_fill(&app, "rail-tab-settings", palette.surface_3, &label);

            // Duplicates split: 280px pane and the elastic stage beside it.
            app.press("id:rail-tab-duplicates").unwrap();
            app.wait_for("id:duplicates-pane").unwrap();
            app.wait_for("id:duplicate-stage").unwrap();
            let duplicates_pane = box_of_id(&app, "duplicates-pane");
            assert_eq!(
                duplicates_pane.2 - duplicates_pane.0,
                280.0,
                "{label}: Duplicates pane width"
            );
            assert!(
                (stage_width(&app, "duplicate-stage") - (width - 360.0)).abs() < 1.5,
                "{label}: Duplicates stage width"
            );
            expect_fill(&app, "duplicates-pane", palette.surface, &label);
            expect_fill(&app, "duplicate-stage", palette.surface_row, &label);

            // The remaining tabs keep the pane and stage in flow.
            for (tab, pane_id, stage_id) in [
                ("rail-tab-smart-lists", "smart-lists-pane", "library-stage"),
                (
                    "rail-tab-playlists",
                    "playlists-pane",
                    "playlists-empty-stage",
                ),
                ("rail-tab-library", "library-pane", "library-stage"),
            ] {
                app.press(&format!("id:{tab}")).unwrap();
                app.wait_for(&format!("id:{pane_id}")).unwrap();
                app.wait_for(&format!("id:{stage_id}")).unwrap();
                let pane = box_of_id(&app, pane_id);
                assert_eq!(pane.2 - pane.0, 280.0, "{label}: {pane_id} width");
                assert!(
                    (stage_width(&app, stage_id) - (width - 360.0)).abs() < 1.5,
                    "{label}: {stage_id} width"
                );
                expect_fill(&app, pane_id, palette.surface, &label);
                expect_fill(&app, stage_id, palette.surface_row, &label);
                expect_fill(&app, tab, palette.surface_3, &label);
            }

            // Default folded Properties with Library open, then both panes
            // open on the centered `Select track` placeholder.
            assert_eq!(
                count_test_id(&app, "inspector"),
                0,
                "{label}: Properties starts folded"
            );
            expect_fill(&app, "library-pane", palette.surface, &label);
            expect_fill(&app, "library-stage", palette.surface_row, &label);
            assert_eq!(
                stage_width(&app, "library-stage"),
                width - 360.0,
                "{label}: folded Properties leaves the full stage"
            );

            app.press("id:rail-tab-properties").unwrap();
            app.wait_for("id:inspector").unwrap();
            app.wait_for("id:inspector-placeholder").unwrap();
            let properties = box_of_id(&app, "inspector");
            assert_eq!(
                properties.2 - properties.0,
                300.0,
                "{label}: Properties width"
            );
            assert!(
                (stage_width(&app, "library-stage") - (width - 660.0)).abs() < 1.5,
                "{label}: both open panes leave the stage in flow"
            );
            assert_eq!(
                text_of(&app, "inspector-placeholder"),
                "Select track",
                "{label}: placeholder copy"
            );
            expect_fill(&app, "inspector", palette.surface, &label);
            app.press("id:rail-tab-properties").unwrap();
            app.wait_for_gone("id:inspector", Duration::from_secs(2))
                .unwrap();
            assert_eq!(
                stage_width(&app, "library-stage"),
                width - 360.0,
                "{label}: folding Properties restores the stage"
            );
        }
    }
    riff_gui_theme::motion::set_reduce_motion(false);
}

/// Open Properties on the probe's first track and wait until its card cover
/// has arrived, so the art block arms its press target.
fn open_properties_cover(app: &mut Headless) {
    app.wait_for("id:track-row").unwrap();
    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector").unwrap();
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_until(
        "the Properties cover image arrives",
        Duration::from_secs(5),
        |screen| {
            let nodes = screen.layout_nodes();
            let Some(cover) = nodes
                .iter()
                .find(|node| node.test_id.as_deref() == Some("inspector-cover"))
            else {
                return false;
            };
            nodes
                .iter()
                .any(|node| node.kind == ViewKind::Image && inside(&nodes, node, cover))
        },
    )
    .unwrap();
    app.wait_for("id:inspector-cover-open").unwrap();
}

/// The popup's enlarged cover image has arrived inside its own block.
fn popup_cover_arrived(screen: &nsh_testing::Screen) -> bool {
    let nodes = screen.layout_nodes();
    let Some(block) = nodes
        .iter()
        .find(|node| node.test_id.as_deref() == Some("cover-popup-image"))
    else {
        return false;
    };
    nodes
        .iter()
        .any(|node| node.kind == ViewKind::Image && inside(&nodes, node, block))
}

#[test]
fn pressing_the_properties_cover_opens_the_enlarged_popup_with_the_image() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    open_properties_cover(&mut app);

    assert_eq!(
        app.screen().count("id:cover-popup").unwrap_or(0),
        0,
        "the popup stays closed until the cover is pressed"
    );
    let panel_image = {
        let nodes = app.screen().layout_nodes();
        let cover = by_test_id(&nodes, "inspector-cover");
        nodes
            .iter()
            .find(|node| node.kind == ViewKind::Image && inside(&nodes, node, cover))
            .map(box_of)
            .expect("the Properties cover image is laid out")
    };

    app.press("id:inspector-cover-open").unwrap();
    app.wait_for("id:cover-popup").unwrap();
    app.wait_for("id:cover-popup >> text:Cover")
        .expect("the cover popup names itself");
    app.wait_until(
        "the cover popup's enlarged image arrives",
        Duration::from_secs(5),
        popup_cover_arrived,
    )
    .expect("the popup requests the hero cover box and paints it");

    // Close takes the keyboard focus, like the other shell sheets.
    let close = app.screen().id("id:cover-popup-close").unwrap();
    app.wait_until(
        "the cover popup's Close control takes the keyboard focus",
        Duration::from_secs(3),
        move |screen| {
            screen
                .commands()
                .iter()
                .any(|(id, command)| *id == close && *command == Command::Focus)
        },
    )
    .expect("focus starts inside the popup, on Close");

    let nodes = app.screen().layout_nodes();
    let card = box_of(by_test_id(&nodes, "cover-popup-card"));
    let popup_block = by_test_id(&nodes, "cover-popup-image");
    let popup_image = nodes
        .iter()
        .find(|node| node.kind == ViewKind::Image && inside(&nodes, node, popup_block))
        .map(box_of)
        .expect("the popup cover image is laid out");
    assert!(
        (card.2 - card.0 - tokens::COVER_POPUP_W).abs() < 0.5,
        "the popup card takes the popup width token: {card:?}"
    );
    assert!(
        (card.3 - card.1 - tokens::COVER_POPUP_H).abs() < 0.5,
        "the popup card takes the popup height token: {card:?}"
    );
    assert!(
        (popup_image.2 - popup_image.0 - tokens::COVER_POPUP_IMAGE).abs() < 1.5,
        "the enlarged image fills the popup's image box: {popup_image:?}"
    );
    assert!(
        popup_image.2 - popup_image.0 > panel_image.2 - panel_image.0,
        "the popup image is larger than the Properties cover"
    );
    assert_eq!(
        app.screen().count("id:inspector-cover").unwrap(),
        1,
        "the Properties cover stays mounted under the popup"
    );
}

#[test]
fn the_cover_popup_closes_on_escape_and_close_and_stands_down_global_keys() {
    let mut app = Headless::start(layout_desktop()).unwrap();
    open_properties_cover(&mut app);

    app.press("id:inspector-cover-open").unwrap();
    app.wait_for("id:cover-popup").unwrap();

    // While the popup covers the app, F1 opens nothing over it: only one
    // sheet is ever visible.
    app.press_key("f1").unwrap();
    app.settle();
    assert!(
        app.screen().id("id:shortcut-sheet").is_err(),
        "F1 is refused while the cover popup is open"
    );
    app.press_key("shift+/").unwrap();
    app.settle();
    assert!(
        app.screen().id("id:shortcut-sheet").is_err(),
        "`?` is refused while the cover popup is open"
    );

    // Escape closes only the popup: Properties and its cover stay.
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:cover-popup", Duration::from_secs(2))
        .expect("Escape closes the cover popup");
    app.wait_for("id:inspector-cover-open").unwrap();
    assert!(
        app.screen().matches("id:inspector").unwrap_or(false),
        "Escape closes the popup before Properties"
    );

    // Close dismisses it the same way, without folding Properties.
    app.press("id:inspector-cover-open").unwrap();
    app.wait_for("id:cover-popup").unwrap();
    app.press("id:cover-popup-close").unwrap();
    app.wait_for_gone("id:cover-popup", Duration::from_secs(2))
        .expect("the Close control closes the cover popup");
    app.wait_for("id:inspector-cover-open").unwrap();
}
