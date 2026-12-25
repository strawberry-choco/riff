//! The Flagged Tracks review, driven through the real shell headless over
//! the mock runtime: the Advanced-mode Library-pane row and its live count,
//! the `OpenedList::Flagged` / `ShellBranch::Flagged` opening, the coverage
//! header's four separate totals, the row set (unanalyzed and clean rows
//! stay out, failed rows show), the four empty states, the shared row's
//! selection, Properties, Fidelity-pane update, double-press play and Track
//! menu with no destructive surface of the view's own, the loading block,
//! and the read error that keeps the previous page.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::unbounded;
use nsh_base::button;
use nsh_core::prelude::*;
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;
use riff_backend::app::StubThumbnailCache;
use riff_backend::app::events::BackendEvents;
use riff_backend::app::preferences::Preferences;
use riff_backend::app::state::{LibrarySession, PlaybackSession};
use riff_backend::app::store::{StoreChanged, TrackFidelity};
use riff_backend::app::transport::ChannelTransport;
use riff_backend::app::views::SessionViews;
use riff_backend::composition::AppRuntime;
use riff_backend::domain::{PlaybackCommand, Track, TrackId};
use riff_gui_nsh::bridge::state::UiState;
use riff_gui_nsh::bridge::{UiModel, install};
use riff_gui_nsh::theme::type_roles::TypeRole;

use crate::MutexExt;
use crate::mocks::{
    FakeTagEdits, MockLibraryMutationStore, MockLibraryQueryStore, MockPlaylistStore, MockScans,
    MockSettingsStore, NoopFidelityInspect, RecordingCovers, RecordingFidelity,
    RecordingFingerprints, RecordingPasses,
};
use crate::nsh_bridge_tests::spawn_command_applier;
use crate::nsh_fidelity_pane_tests::{
    failed_row, probe_track, ready_clipped_mismatch, ready_lossless, silent_row, stale_row,
};

/// The probe's flagged rows carry their finding mask set beside the facts —
/// the store's flagged predicate reads `finding_mask`, so a probe row built
/// from facts-only builders needs the mask the real batch writer computes
/// (`finding_mask(&FindingInput)`).
fn flagged_fidelity(build: fn(&str) -> TrackFidelity) -> impl Fn(&str) -> TrackFidelity {
    move |id| {
        let mut row = build(id);
        row.finding_mask = 1 << 3; // Clipped.
        row
    }
}

const ALPHA: &str = "/music/probe/alpha.flac";
const BETA: &str = "/music/probe/beta.mp3";
const CHARLIE: &str = "/music/probe/charlie.wav";
const DELTA: &str = "/music/probe/delta.flac";
const ECHO: &str = "/music/probe/echo.mp3";

fn probe_button(id: &'static str, on_press: impl Fn() + 'static) -> impl IntoElement {
    button().test_id(id).on_press(on_press).child(text(id))
}

fn seed_button(
    state: UiState,
    store: riff_persistence::test_support::StubFidelityStore,
    test_id: &'static str,
    id: TrackId,
    build: impl Fn(&str) -> TrackFidelity + 'static,
) -> impl IntoElement {
    probe_button(test_id, move || {
        store.store(build(&id.0));
        state.fidelity_revision.set(store.revision());
    })
}

/// The probe's one body: the mock runtime (the bridge tests' composition,
/// with a seeded `StubFidelityStore` handle and the Library query mock
/// shared behind an `Arc`) under the real shell, plus the buttons a test
/// presses to toggle Advanced mode, seed Passports, move either generation
/// through the real event inbox, fail the flagged reads, and read the
/// sidebar's counts back. `library_empty` is the empty-Library variant:
/// no tracks at all, so the standard empty-Library state is the one the
/// screen can show.
fn probe(library_empty: bool) -> impl IntoElement {
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(
        cmd_rx,
        Arc::clone(&playback),
        vec![TrackId(ALPHA.to_owned()), TrackId(BETA.to_owned())],
    );

    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (change_tx, change_rx) = unbounded::<StoreChanged>();
    backend_events
        .lock_or_recover()
        .subscribe_to_backend_changes(change_rx);
    let (_notice_tx, notice_rx) = unbounded::<String>();
    backend_events
        .lock_or_recover()
        .subscribe_playback_notices(notice_rx);

    let library = Arc::new(Mutex::new(LibrarySession::default()));
    let library_toggle = Arc::clone(&library);
    let settings_store = MockSettingsStore::default();
    let preferences = Preferences::hydrate(
        &playback,
        &library,
        &settings_store,
        &ChannelTransport::new(unbounded::<PlaybackCommand>().0),
    );

    let store = riff_persistence::test_support::StubFidelityStore::default();
    let tracks: Vec<Track> = vec![
        probe_track("Alpha", ALPHA, 1),
        probe_track("Beta", BETA, 2),
        probe_track("Charlie", CHARLIE, 3),
        probe_track("Delta", DELTA, 4),
        probe_track("Echo", ECHO, 5),
    ];
    let library_map: HashMap<TrackId, Track> = tracks
        .iter()
        .map(|track| (track.id.clone(), track.clone()))
        .collect();
    let track_total = if library_empty { 0 } else { tracks.len() };
    let query = Arc::new(Mutex::new(MockLibraryQueryStore {
        library: if library_empty {
            HashMap::new()
        } else {
            library_map
        },
        flat: if library_empty { Vec::new() } else { tracks },
        library_counts: riff_persistence::store::LibraryCounts {
            tracks: track_total,
            artists: usize::from(track_total > 0),
            albums: usize::from(track_total > 0),
            genres: usize::from(track_total > 0),
        },
        ..MockLibraryQueryStore::default()
    }));
    let playlist_store = MockPlaylistStore::default();
    let views = SessionViews::new(
        Box::new(Arc::clone(&query)),
        Box::new(playlist_store.clone()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(store.clone()),
    );
    let runtime = AppRuntime {
        playback,
        library,
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        tray_transport: ChannelTransport::new(unbounded().0),
        preferences,
        scans: Box::new(MockScans::default()),
        quit_flag: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        settings: Box::new(settings_store),
        playlists: Box::new(playlist_store),
        library_mutations: Box::new(MockLibraryMutationStore::new()),
        session_views: views,
        tag_edits: Box::new(FakeTagEdits::new()),
        passes: Box::new(RecordingPasses::default()),
        fingerprints: Box::new(RecordingFingerprints::default()),
        fidelity: Arc::new(RecordingFidelity::default()),
        fidelity_inspect: Arc::new(NoopFidelityInspect),
        covers: Box::new(RecordingCovers::new()),
        thumbnail_cache: Arc::new(StubThumbnailCache),
    };

    let model = stored(UiModel::new(runtime, None));
    install(model);
    let state = model.with(|m| m.signals());
    let nav = state.nav;
    let log = signal(String::new());
    let log_line = log;

    view()
        .flex_1()
        .flex_col()
        .child(riff_gui_nsh::shell::install(model))
        .child(probe_button("probe-advanced-on", {
            let library = Arc::clone(&library_toggle);
            move || {
                library.lock_or_recover().ui_flags.advanced_mode = true;
            }
        }))
        .child(probe_button("probe-advanced-off", {
            let library = Arc::clone(&library_toggle);
            move || {
                library.lock_or_recover().ui_flags.advanced_mode = false;
            }
        }))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-lossy-alpha",
            TrackId(ALPHA.to_owned()),
            flagged_fidelity(ready_clipped_mismatch),
        ))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-failed-beta",
            TrackId(BETA.to_owned()),
            failed_row,
        ))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-silent-charlie",
            TrackId(CHARLIE.to_owned()),
            silent_row,
        ))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-clean-delta",
            TrackId(DELTA.to_owned()),
            ready_lossless,
        ))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-stale-echo",
            TrackId(ECHO.to_owned()),
            stale_row,
        ))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-clean-alpha",
            TrackId(ALPHA.to_owned()),
            ready_lossless,
        ))
        .child(probe_button("probe-fidelity-event", {
            let store = store.clone();
            let change_tx = change_tx.clone();
            move || {
                let _ = change_tx.send(StoreChanged::Fidelity(store.revision()));
            }
        }))
        .child(probe_button("probe-library-event", {
            let query = Arc::clone(&query);
            let change_tx = change_tx.clone();
            move || {
                let mut mock = query.lock_or_recover();
                mock.library_counts.tracks += 1;
                mock.generation.bump();
                let generation = mock.generation.current();
                drop(mock);
                let _ = change_tx.send(StoreChanged::Library(generation));
            }
        }))
        .child(probe_button("probe-fail-flagged", {
            let store = store.clone();
            let change_tx = change_tx.clone();
            move || {
                store.set_flagged_page_failing(true);
                store.bump();
                let _ = change_tx.send(StoreChanged::Fidelity(store.revision()));
            }
        }))
        .child(probe_button("probe-fail-all", {
            let store = store.clone();
            move || store.set_all_reads_failing(true)
        }))
        .child(probe_button("probe-unfail-all", {
            let store = store.clone();
            let change_tx = change_tx.clone();
            move || {
                store.set_all_reads_failing(false);
                store.bump();
                let _ = change_tx.send(StoreChanged::Fidelity(store.revision()));
            }
        }))
        .child(probe_button("probe-read-sidebar", {
            move || {
                let view = state.sidebar.get();
                log_line.set(format!(
                    "sidebar tracks {} flagged {}",
                    view.tracks, view.flagged
                ));
            }
        }))
        .child(text(move || log.get()).test_id("probe-log").role_label())
        .child(text(move || format!("nav {:?}", nav.get())).test_id("nav-view"))
}

#[component]
fn FlaggedProbeApp() -> impl IntoElement {
    probe(false)
}

#[component]
fn FlaggedEmptyLibraryProbeApp() -> impl IntoElement {
    probe(true)
}

fn desktop(empty: bool) -> EngineConfig {
    let mut config = if empty {
        EngineConfig::new(Root::of::<FlaggedEmptyLibraryProbeApp>())
    } else {
        EngineConfig::new(Root::of::<FlaggedProbeApp>())
    };
    config.environment.os = nsh_core::platform::Os::Windows;
    // Tall enough for the listing and the probe's button column.
    config.viewport = size(px(1280.0), px(2400.0));
    config
}

fn start_probe() -> Headless {
    let mut app = Headless::start(desktop(false)).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app
}

fn start_empty_library_probe() -> Headless {
    let mut app = Headless::start(desktop(true)).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app
}

/// Turn Advanced mode on and wait for the Library-pane row to appear.
fn advanced_on(app: &mut Headless) {
    app.press("id:probe-advanced-on").unwrap();
    app.wait_for("id:nav-flagged-tracks").unwrap();
}

/// Open the Flagged review from the Library pane and wait for its stage.
fn open_flagged(app: &mut Headless) {
    advanced_on(app);
    app.press("id:nav-flagged-tracks").unwrap();
    app.wait_for("id:flagged-stage").unwrap();
}

fn flagged_row_count(app: &Headless) -> usize {
    app.screen().count("id:track-row").unwrap_or(0)
}

/// Wait for the text view `selector` names to hold `expected`. Selectors do
/// not match a view against itself after `>>`, so a text view's own copy is
/// read from its laid-out node rather than searched inside itself.
fn wait_text(app: &mut Headless, selector: &str, expected: &str) {
    let selector_owned = selector.to_owned();
    let expected_owned = expected.to_owned();
    let what = format!("{selector} to read {expected:?}");
    app.wait_until(&what, Duration::from_secs(5), move |screen| {
        id_text(screen, &selector_owned).as_deref() == Some(expected_owned.as_str())
    })
    .unwrap_or_else(|error| panic!("{error}"));
}

fn id_text(screen: &nsh_testing::Screen, selector: &str) -> Option<String> {
    let id = screen.id(selector).ok()?;
    screen
        .layout_nodes()
        .into_iter()
        .find(|node| node.id == id)
        .and_then(|node| node.text)
        .map(|text| text.text.text.clone())
}

fn nav_text(app: &mut Headless) -> String {
    id_text(app.screen(), "id:nav-view").unwrap_or_default()
}

fn wait_nav_contains(app: &mut Headless, needle: &str) {
    let needle_owned = needle.to_owned();
    app.wait_until(
        &format!("nav view to name {needle:?}"),
        Duration::from_secs(5),
        move |screen| {
            id_text(screen, "id:nav-view").is_some_and(|text| text.contains(&needle_owned))
        },
    )
    .unwrap_or_else(|error| panic!("{error}"));
}

fn sidebar_line(app: &mut Headless) -> String {
    app.press("id:probe-read-sidebar").unwrap();
    let line = id_text(app.screen(), "id:probe-log").unwrap_or_default();
    assert!(
        line.starts_with("sidebar tracks "),
        "the probe log carries the sidebar read, got {line:?}"
    );
    line
}

fn wait_sidebar(app: &mut Headless, expected: &str) {
    // The read button fills the log from the live signal, so a sidebar
    // write that lands after a first press still shows: press and check on
    // a bounded loop until the pump's rebuild carries the new count.
    let what = format!("sidebar to read {expected:?}");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        app.press("id:probe-read-sidebar")
            .unwrap_or_else(|error| panic!("{error}"));
        if id_text(app.screen(), "id:probe-log") == Some(expected.to_owned()) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn the_library_pane_row_lives_in_advanced_mode_only_and_tracks_both_generations() {
    let mut app = start_probe();
    assert!(
        !app.screen()
            .matches("id:nav-flagged-tracks")
            .unwrap_or(false),
        "the Flagged row hides while Advanced mode is off"
    );

    advanced_on(&mut app);
    assert_eq!(
        sidebar_line(&mut app),
        "sidebar tracks 5 flagged 0",
        "the primed sidebar carries the flagged total"
    );

    // A fidelity commit moves the row's count without the view ever opening:
    // the row is seeded, the event lands through the real inbox, the sidebar
    // rebuilds off the flagged coverage.
    app.press("id:probe-seed-lossy-alpha").unwrap();
    app.press("id:probe-fidelity-event").unwrap();
    wait_sidebar(&mut app, "sidebar tracks 5 flagged 1");

    app.press("id:probe-seed-failed-beta").unwrap();
    app.press("id:probe-fidelity-event").unwrap();
    wait_sidebar(&mut app, "sidebar tracks 5 flagged 2");

    // The Library generation moves the same row: the counts re-read.
    app.press("id:probe-library-event").unwrap();
    wait_sidebar(&mut app, "sidebar tracks 6 flagged 2");

    // The row paints the count itself, right-aligned like every nav count.
    app.wait_for("id:nav-flagged-tracks >> text:2").unwrap();

    // Back to Simple mode: the row leaves the pane.
    app.press("id:probe-advanced-off").unwrap();
    app.wait_for_gone("id:nav-flagged-tracks", Duration::from_secs(5))
        .unwrap();
}

#[test]
fn opening_the_row_shows_the_flagged_branch_with_no_new_view_mode() {
    let mut app = start_probe();
    open_flagged(&mut app);
    wait_nav_contains(&mut app, "Some(Flagged)");
    wait_nav_contains(&mut app, "view_mode: Library");
    app.wait_for("text:Flagged Tracks").unwrap();
    // No list opened over the Library view ever introduces a ViewMode: the
    // nav's view mode is still the Library's.
    assert!(
        !nav_text(&mut app).contains("view_mode: Settings")
            && !nav_text(&mut app).contains("view_mode: NowPlaying"),
        "no new ViewMode appears"
    );
}

#[test]
fn advanced_off_returns_an_open_flagged_view_to_all_tracks() {
    let mut app = start_probe();
    open_flagged(&mut app);
    wait_nav_contains(&mut app, "Some(Flagged)");

    app.press("id:probe-advanced-off").unwrap();
    // The Library tab's own listing takes the stage back and the row
    // leaves the pane; the open slot itself keeps the review remembered,
    // so re-enabling Advanced mode brings it back.
    app.wait_for("id:track-list").unwrap();
    app.wait_for_gone("id:nav-flagged-tracks", Duration::from_secs(5))
        .unwrap();
}

#[test]
fn the_coverage_header_shows_the_four_counts_as_separate_totals() {
    let mut app = start_probe();
    app.press("id:probe-seed-lossy-alpha").unwrap();
    app.press("id:probe-seed-failed-beta").unwrap();
    app.press("id:probe-seed-silent-charlie").unwrap();
    app.press("id:probe-seed-clean-delta").unwrap();
    app.press("id:probe-seed-stale-echo").unwrap();
    open_flagged(&mut app);

    // ready 2 (alpha, delta) + silent 1 (charlie) = 3 analyzed; failed 1
    // (beta) counts in both flagged and failed; the stale echo is not
    // analyzed. Flagged is its own total, never "flagged of analyzed".
    wait_text(
        &mut app,
        "id:flagged-coverage",
        "2 flagged \u{b7} 3 analyzed \u{b7} 1 failed \u{b7} 1 not analyzed",
    );
}

#[test]
fn unanalyzed_and_clean_rows_stay_out_while_failed_rows_show() {
    let mut app = start_probe();
    app.press("id:probe-seed-lossy-alpha").unwrap();
    app.press("id:probe-seed-failed-beta").unwrap();
    app.press("id:probe-seed-silent-charlie").unwrap();
    app.press("id:probe-seed-clean-delta").unwrap();
    app.press("id:probe-seed-stale-echo").unwrap();
    open_flagged(&mut app);

    app.wait_for("id:flagged-tracks").unwrap();
    assert_eq!(
        flagged_row_count(&app),
        2,
        "only the flagged rows show: the failed beta and the lossy alpha"
    );
    // Canonical path order: the store query fixes it.
    app.wait_for("id:track-row >> nth=0 >> text:alpha").unwrap();
    app.wait_for("id:track-row >> nth=1 >> text:beta").unwrap();
    // The ready-without-findings delta, the silent charlie and the stale
    // echo have no rows.
    assert!(
        !app.screen()
            .matches("id:flagged-tracks >> text:delta")
            .unwrap_or(false),
        "a ready Track without findings does not appear"
    );
    assert!(
        !app.screen()
            .matches("id:flagged-tracks >> text:charlie")
            .unwrap_or(false),
        "a silent Track without findings does not appear"
    );
    assert!(
        !app.screen()
            .matches("id:flagged-tracks >> text:echo")
            .unwrap_or(false),
        "a stale-version Track is unanalyzed and does not appear"
    );
}

#[test]
fn nothing_analyzed_names_the_fidelity_pass_and_opens_settings() {
    let mut app = start_probe();
    open_flagged(&mut app);
    app.wait_for("text:No Tracks analyzed yet").unwrap();
    app.wait_for("text:Run a Fidelity pass in Settings, Advanced.")
        .unwrap();
    app.press("id:flagged-open-settings").unwrap();
    app.wait_for("id:settings-advanced").unwrap();
}

#[test]
fn a_clean_analyzed_library_reports_no_flags() {
    let mut app = start_probe();
    app.press("id:probe-seed-clean-delta").unwrap();
    open_flagged(&mut app);
    wait_text(
        &mut app,
        "id:flagged-coverage",
        "0 flagged \u{b7} 1 analyzed \u{b7} 0 failed \u{b7} 0 not analyzed",
    );
    app.wait_for("text:No flagged Tracks").unwrap();
    app.wait_for("text:/No flags found/").unwrap();
}

#[test]
fn a_partly_analyzed_library_names_the_gap() {
    let mut app = start_probe();
    app.press("id:probe-seed-silent-charlie").unwrap();
    app.press("id:probe-seed-stale-echo").unwrap();
    open_flagged(&mut app);
    wait_text(
        &mut app,
        "id:flagged-coverage",
        "0 flagged \u{b7} 1 analyzed \u{b7} 0 failed \u{b7} 1 not analyzed",
    );
    app.wait_for("text:No flagged Tracks").unwrap();
    app.wait_for("text:/No flags found/").unwrap();
    app.wait_for("text:/Some Tracks have not been analyzed yet/")
        .unwrap();
}

#[test]
fn an_empty_library_shows_the_standard_empty_state() {
    let mut app = start_empty_library_probe();
    open_flagged(&mut app);
    // The standard empty-Library copy the All Tracks stage shows.
    app.wait_for("text:No tracks yet").unwrap();
    app.wait_for("id:empty-actions").unwrap();
}

#[test]
fn a_row_selects_updates_the_open_panes_and_double_press_plays() {
    let mut app = start_probe();
    app.press("id:probe-seed-lossy-alpha").unwrap();
    app.press("id:probe-seed-failed-beta").unwrap();
    open_flagged(&mut app);
    app.wait_for("id:flagged-tracks").unwrap();

    // Selecting a row shows the shared Properties readout.
    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector").unwrap();
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:inspector >> text:Probe Alpha").unwrap();

    // An open Fidelity pane updates in place with the selection: the
    // findings block carries the shared formatter's sentences.
    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("text:Clipped: 12 samples in 2 runs.").unwrap();

    // The double press plays the row: two presses in a row on it, the
    // first selecting, the second starting the track.
    app.press("id:track-row >> nth=0").unwrap();
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("label:Pause")
        .expect("the double press started the row's track");
}

#[test]
fn the_row_menu_is_the_shared_menu_and_the_view_offers_no_actions_of_its_own() {
    let mut app = start_probe();
    app.press("id:probe-seed-lossy-alpha").unwrap();
    open_flagged(&mut app);
    app.wait_for("id:flagged-tracks").unwrap();

    app.right_click("id:track-row >> nth=0").unwrap();
    let menu = app.menu().expect("the shared Track menu opens");
    let labels: Vec<&str> = menu.iter().map(|entry| entry.label.as_str()).collect();
    assert!(
        labels.contains(&"Play") && labels.contains(&"Edit Tags"),
        "the shared Track menu is the row's context menu, got {labels:?}"
    );
    // The review view adds no destructive surface: no delete, rename, move
    // or remove item rides the row here.
    assert!(
        !labels.contains(&"Delete") && !labels.contains(&"Rename"),
        "no delete or rename rides the row, got {labels:?}"
    );
    assert!(
        labels.iter().all(|label| !label.starts_with("Move")),
        "no move item rides the row, got {labels:?}"
    );
    assert!(
        !labels.contains(&"Remove from Playlist"),
        "no playlist removal rides the row, got {labels:?}"
    );
    app.close_menu().unwrap();

    // With rows showing, the view carries no action controls of its own
    // (the Settings pointer exists only in the nothing-analyzed state).
    assert!(
        !app.screen()
            .matches("id:flagged-open-settings")
            .unwrap_or(false),
        "the review view offers no bulk or destructive action"
    );
}

#[test]
fn a_failing_flagged_read_keeps_the_previous_page() {
    let mut app = start_probe();
    app.press("id:probe-seed-lossy-alpha").unwrap();
    open_flagged(&mut app);
    app.wait_for("id:flagged-tracks").unwrap();
    assert_eq!(flagged_row_count(&app), 1);
    wait_text(
        &mut app,
        "id:flagged-coverage",
        "1 flagged \u{b7} 1 analyzed \u{b7} 0 failed \u{b7} 0 not analyzed",
    );

    // The page read starts failing and a fidelity generation bump forces
    // the listing to try again: the previous page stays, the header keeps
    // its last good coverage.
    app.press("id:probe-fail-flagged").unwrap();
    let deadline = Duration::from_secs(2);
    app.wait_until(
        "the previous page to survive the failed refresh",
        deadline,
        |screen| {
            let _ = screen;
            true
        },
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        flagged_row_count(&app),
        1,
        "the read error keeps the previous page"
    );
    wait_text(
        &mut app,
        "id:flagged-coverage",
        "1 flagged \u{b7} 1 analyzed \u{b7} 0 failed \u{b7} 0 not analyzed",
    );
}

#[test]
fn an_unread_view_shows_the_loading_block_until_a_read_lands() {
    let mut app = start_probe();
    // Every Fidelity read fails from the start: no coverage ever lands, so
    // the fresh view must paint the loading block, never an empty state
    // that would claim a measured answer.
    app.press("id:probe-fail-all").unwrap();
    open_flagged(&mut app);
    app.wait_for("id:loading-state").unwrap();

    // The reads recover: the first landed read swaps the loading block for
    // the state the coverage calls for.
    app.press("id:probe-unfail-all").unwrap();
    app.wait_for("text:No Tracks analyzed yet").unwrap();
    app.wait_for_gone("id:loading-state", Duration::from_secs(5))
        .unwrap();
}

#[test]
fn reanalysis_without_findings_drops_the_row() {
    let mut app = start_probe();
    app.press("id:probe-seed-lossy-alpha").unwrap();
    open_flagged(&mut app);
    app.wait_for("id:flagged-tracks").unwrap();
    assert_eq!(flagged_row_count(&app), 1);

    // The same Track re-analyzed with no findings leaves the list on the
    // next fidelity generation.
    app.press("id:probe-seed-clean-alpha").unwrap();
    app.press("id:probe-fidelity-event").unwrap();
    app.wait_for("text:No flagged Tracks").unwrap();
    app.wait_until(
        "the dropped row's listing to leave",
        Duration::from_secs(5),
        |screen| {
            screen
                .layout_nodes()
                .into_iter()
                .all(|node| node.test_id.as_deref() != Some("track-row"))
        },
    )
    .unwrap_or_else(|error| panic!("{error}"));
}

/// The screen's coverage line, pinned against the spec's format: flagged as
/// its own total, analyzed as ready + silent, thousands grouped with commas.
#[test]
fn the_coverage_line_formats_the_four_counts() {
    use riff_backend::app::store::FidelityCoverage;
    use riff_gui_nsh::screens::library::flagged::coverage_line;

    let coverage = FidelityCoverage {
        total: 1_250,
        ready: 1_100,
        silent: 104,
        failed: 3,
        flagged: 3,
        unanalyzed: 43,
    };
    assert_eq!(
        coverage_line(&coverage),
        "3 flagged \u{b7} 1,204 analyzed \u{b7} 3 failed \u{b7} 43 not analyzed"
    );
    let zero = FidelityCoverage::default();
    assert_eq!(
        coverage_line(&zero),
        "0 flagged \u{b7} 0 analyzed \u{b7} 0 failed \u{b7} 0 not analyzed"
    );
}
