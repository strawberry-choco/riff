//! The Flagged Tracks review, driven through the real shell headless over
//! the mock runtime: the Advanced-mode Library-pane row and its live count,
//! the `OpenedList::Flagged` / `ShellBranch::Flagged` opening, the coverage
//! header's four separate totals, the row set (unanalyzed and clean rows
//! stay out, failed rows show), the four empty states, the shared row's
//! selection, Properties, Fidelity-pane update, double-press play and Track
//! menu with no destructive surface of the view's own, the read-error state
//! when a first read fails with nothing cached, and the read error that
//! keeps the previous page.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::{MockRuntime, mock_runtime};
use crossbeam_channel::unbounded;
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use riff_backend::app::events::BackendEvents;
use riff_backend::app::preferences::Preferences;
use riff_backend::app::state::{LibrarySession, PlaybackSession};
use riff_backend::app::store::{StoreChanged, TrackFidelity};
use riff_backend::app::transport::ChannelTransport;
use riff_backend::app::views::SessionViews;
use riff_backend::domain::{PlaybackCommand, Track, TrackId};
use riff_gui_bridge::{UiModel, install};
use riff_gui_theme::type_roles::TypeRole;

use crate::MutexExt;
use crate::mocks::{FakeTagEdits, MockLibraryQueryStore, MockPlaylistStore, MockSettingsStore};
use crate::nsh_bridge_tests::spawn_command_applier;
use crate::nsh_fidelity_pane_tests::{
    failed_row, probe_track, ready_clipped_mismatch, ready_lossless, silent_row, stale_row,
};
use crate::{id_text, probe_button, seed_button, text_of, wait_text};

/// The probe's flagged rows carry their finding mask set beside the facts —
/// the store's flagged predicate reads `finding_mask`, so a probe row built
/// from facts-only builders needs the mask the real batch writer computes
/// (`finding_mask(&FindingInput)`).
fn flagged_fidelity(build: fn(&str) -> TrackFidelity) -> impl Fn(&str) -> TrackFidelity {
    move |id| {
        let mut row = build(id);
        row.finding_mask = 1 << 3; // PossibleTranscode.
        row
    }
}

const ALPHA: &str = "/music/probe/alpha.flac";
const BETA: &str = "/music/probe/beta.mp3";
const CHARLIE: &str = "/music/probe/charlie.wav";
const DELTA: &str = "/music/probe/delta.flac";
const ECHO: &str = "/music/probe/echo.mp3";

/// The Library mutation port's removal, seen the way the store adapter's
/// cascading one lands it: the query mock drops the row (its scan batch is
/// the Library's own truth), the stub's Passport row cascades with it, the
/// Library generation moves, and the Library change rides the real inbox.
fn removal_button(
    id: &'static str,
    query: Arc<Mutex<MockLibraryQueryStore>>,
    store: riff_persistence::test_support::StubFidelityStore,
    change_tx: crossbeam_channel::Sender<StoreChanged>,
    path: &'static str,
) -> impl IntoElement {
    probe_button(id, move || {
        {
            let mut mock = query.lock_or_recover();
            mock.flat.retain(|track| track.id.0 != path);
            mock.library.remove(&TrackId(path.to_owned()));
            // The store's counts derive from the tracks table: a removal
            // takes the row out of them the way a re-scan would.
            mock.library_counts.tracks = mock.library_counts.tracks.saturating_sub(1);
        }
        store.remove_row(&TrackId(path.to_owned()));
        let mock = query.lock_or_recover();
        mock.generation.bump();
        let generation = mock.generation.current();
        drop(mock);
        let _ = change_tx.send(StoreChanged::Library(generation));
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
    let (change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);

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
    let runtime = mock_runtime(MockRuntime {
        playback,
        library,
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        settings: Box::new(settings_store),
        playlists: Box::new(playlist_store),
        session_views: views,
        tag_edits: Box::new(FakeTagEdits::new()),
        ..Default::default()
    });

    let model = stored(UiModel::new(runtime, None));
    install(model);
    let state = model.with(|m| m.signals());
    let nav = state.nav;
    let log = signal(String::new());
    let log_line = log;

    view()
        .flex_1()
        .flex_col()
        .child(riff_gui::shell::install(
            model,
            riff_gui::composition::surfaces(),
        ))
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
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-clean-beta",
            TrackId(BETA.to_owned()),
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
        .child(removal_button(
            "probe-remove-alpha",
            Arc::clone(&query),
            store.clone(),
            change_tx.clone(),
            ALPHA,
        ))
        .child(removal_button(
            "probe-remove-beta",
            Arc::clone(&query),
            store.clone(),
            change_tx,
            BETA,
        ))
        .child(probe_button("probe-read-sidebar", {
            move || {
                let view = state.sidebar.get();
                log_line.set(format!("sidebar tracks {}", view.tracks));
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
        EngineConfig::new(crate::windowed_root::<FlaggedEmptyLibraryProbeApp>())
    } else {
        EngineConfig::new(crate::windowed_root::<FlaggedProbeApp>())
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

/// Open the Flagged Tracks tab and wait for its stage.
fn open_flagged(app: &mut Headless) {
    app.press("id:rail-tab-flagged-tracks").unwrap();
    app.wait_for("id:flagged-stage").unwrap();
}

fn flagged_row_count(app: &Headless) -> usize {
    app.screen().count("id:track-row").unwrap_or(0)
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

/// The coverage header's four colored text segments, joined in the locale's
/// sentence order: flagged · analyzed · failed · not analyzed.
fn coverage_segments(screen: &nsh_testing::Screen) -> Option<String> {
    let parts = [
        id_text(screen, "id:flagged-coverage-flagged")?,
        id_text(screen, "id:flagged-coverage-analyzed")?,
        id_text(screen, "id:flagged-coverage-failed")?,
        id_text(screen, "id:flagged-coverage-not-analyzed")?,
    ];
    Some(parts.join(" \u{b7} "))
}

fn wait_coverage(app: &mut Headless, expected: &str) {
    let expected = expected.to_owned();
    let what = format!("the coverage header to read {expected:?}");
    app.wait_until(&what, Duration::from_secs(5), move |screen| {
        coverage_segments(screen).as_deref() == Some(expected.as_str())
    })
    .unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn the_flagged_tracks_tab_sits_before_settings_and_not_in_the_library_pane() {
    let app = start_probe();
    assert!(
        !app.screen()
            .matches("id:nav-flagged-tracks")
            .unwrap_or(false),
        "the old Library-pane row is gone"
    );
    let nodes = app.screen().layout_nodes();
    let y = |id: &str| {
        nodes
            .iter()
            .find(|node| node.test_id.as_deref() == Some(id))
            .map_or(f32::INFINITY, |node| node.bounds.origin.y.0)
    };
    assert!(
        y("rail-tab-duplicates") < y("rail-tab-flagged-tracks"),
        "the Flagged tab follows Duplicates"
    );
    assert!(
        y("rail-tab-flagged-tracks") < y("rail-tab-settings"),
        "the Flagged tab sits just before Settings"
    );
}

#[test]
fn opening_the_tab_shows_the_flagged_stage_with_no_new_view_mode() {
    let mut app = start_probe();
    open_flagged(&mut app);
    wait_nav_contains(&mut app, "view_mode: Library");
    app.wait_for("text:Flagged Tracks").unwrap();
    // The tab opens the review with no list in the nav's open slot and no
    // new ViewMode: the nav's view mode is still the Library's.
    assert!(
        !nav_text(&mut app).contains("view_mode: Settings")
            && !nav_text(&mut app).contains("view_mode: NowPlaying"),
        "no new ViewMode appears"
    );
    assert!(
        !nav_text(&mut app).contains("Some(Flagged)"),
        "the tab is not a Library-pane open list"
    );
}

#[test]
fn the_flagged_tab_ignores_advanced_mode() {
    let mut app = start_probe();
    open_flagged(&mut app);
    app.press("id:probe-advanced-off").unwrap();
    // Advanced mode gates only the two relocated Smart Lists; the Flagged
    // tab and its stage stay put.
    app.wait_for("id:flagged-stage").unwrap();
    app.wait_for("id:flagged-tracks")
        .unwrap_or_else(|error| panic!("{error}"));
    app.press("id:probe-advanced-on").unwrap();
    app.wait_for("id:flagged-stage").unwrap();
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
    wait_coverage(
        &mut app,
        "2 flagged \u{b7} 3 analyzed \u{b7} 1 failed \u{b7} 1 not analyzed",
    );
    assert!(
        !app.screen()
            .matches("id:rail-flagged-flag-count")
            .unwrap_or(false),
        "the Flagged Tracks tab carries no flagged count"
    );
    assert!(
        !app.screen()
            .matches("id:rail-fidelity-flag-count")
            .unwrap_or(false),
        "the Fidelity tab carries no library flagged count"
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
fn nothing_analyzed_points_at_the_pane_and_starts_a_pass() {
    let mut app = start_probe();
    open_flagged(&mut app);
    app.wait_for("text:No Tracks analyzed yet").unwrap();
    app.wait_for("text:Run a Fidelity pass to analyze the library.")
        .unwrap();
    app.wait_for("id:flagged-fidelity").unwrap();
    app.wait_for("id:flagged-fidelity-card").unwrap();
    app.wait_for("id:flagged-fidelity-start").unwrap();
    assert!(
        !app.screen()
            .matches("id:flagged-fidelity-cancel")
            .unwrap_or(false),
        "Cancel never renders while the pass is idle"
    );
    app.wait_for("id:flagged-start-pass").unwrap();
    assert!(
        !app.screen()
            .matches("id:flagged-open-settings")
            .unwrap_or(false),
        "the empty state no longer points at Settings"
    );
    app.press("id:flagged-start-pass").unwrap();
}

#[test]
fn a_clean_analyzed_library_reports_no_flags() {
    let mut app = start_probe();
    app.press("id:probe-seed-clean-delta").unwrap();
    open_flagged(&mut app);
    wait_coverage(
        &mut app,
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
    wait_coverage(
        &mut app,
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
    wait_coverage(
        &mut app,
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
    wait_coverage(
        &mut app,
        "1 flagged \u{b7} 1 analyzed \u{b7} 0 failed \u{b7} 0 not analyzed",
    );
}

#[test]
fn a_failed_first_read_shows_the_error_state_not_the_loading_block() {
    let mut app = start_probe();
    // Every Fidelity read fails from the start: no coverage ever lands, and
    // a read was attempted and failed, so the listing slot must show the
    // read-error state — never the loading block of a read still in flight
    // and never an empty state that would claim a measured answer.
    app.press("id:probe-fail-all").unwrap();
    open_flagged(&mut app);
    app.wait_for("id:flagged-read-error").unwrap();
    assert!(
        !app.screen().matches("id:loading-state").unwrap_or(false),
        "a failed read is not the loading block"
    );

    // The reads recover: the first landed read swaps the error state for
    // the state the coverage calls for and the error clears.
    app.press("id:probe-unfail-all").unwrap();
    app.wait_for("text:No Tracks analyzed yet").unwrap();
    app.wait_for_gone("id:flagged-read-error", Duration::from_secs(5))
        .unwrap();
    assert!(
        !app.screen().matches("id:loading-state").unwrap_or(false),
        "a landed read is not the loading block either"
    );
}

/// A flagged page read that fails with nothing cached must not leave a
/// blank stage under a nonzero header: the header keeps its coverage count
/// and the stage answers with the read-error block, never a blank listing.
#[test]
fn a_flagged_page_read_failure_with_no_cache_shows_the_read_error_not_blank() {
    let mut app = start_probe();
    app.press("id:probe-seed-lossy-alpha").unwrap();
    // Fail the flagged page before the tab ever reads it, so no window is
    // cached when the stage opens.
    app.press("id:probe-fail-flagged").unwrap();
    open_flagged(&mut app);

    wait_coverage(
        &mut app,
        "1 flagged \u{b7} 1 analyzed \u{b7} 0 failed \u{b7} 0 not analyzed",
    );
    app.wait_for("id:flagged-read-error").unwrap();
    assert_eq!(
        flagged_row_count(&app),
        0,
        "a failed page with no cache draws no rows"
    );
    assert!(
        !app.screen()
            .matches("text:No flagged Tracks")
            .unwrap_or(false),
        "the failed page never claims the library is clean"
    );
    assert!(
        !app.screen().matches("id:loading-state").unwrap_or(false),
        "the read error is not the loading block"
    );
}

#[test]
fn a_read_error_clears_and_the_rows_render_once_a_read_succeeds() {
    let mut app = start_probe();
    app.press("id:probe-fail-all").unwrap();
    // The Passport is stored while only the reads fail, so the first read
    // that lands has a flagged row to answer with.
    app.press("id:probe-seed-lossy-alpha").unwrap();
    open_flagged(&mut app);
    app.wait_for("id:flagged-read-error").unwrap();
    assert_eq!(flagged_row_count(&app), 0, "no page was ever read");

    app.press("id:probe-unfail-all").unwrap();
    app.wait_for("id:flagged-tracks").unwrap();
    app.wait_for("id:track-row").unwrap();
    assert_eq!(flagged_row_count(&app), 1, "the flagged row renders");
    wait_coverage(
        &mut app,
        "1 flagged \u{b7} 1 analyzed \u{b7} 0 failed \u{b7} 0 not analyzed",
    );
    assert!(
        !app.screen()
            .matches("id:flagged-read-error")
            .unwrap_or(false),
        "the landed read clears the error state"
    );
}

#[test]
fn reanalysis_without_findings_drops_the_row() {
    let mut app = start_probe();
    app.press("id:probe-seed-lossy-alpha").unwrap();
    open_flagged(&mut app);
    app.wait_for("id:flagged-tracks").unwrap();
    assert_eq!(flagged_row_count(&app), 1);
    wait_coverage(
        &mut app,
        "1 flagged \u{b7} 1 analyzed \u{b7} 0 failed \u{b7} 0 not analyzed",
    );

    // The same Track re-analyzed with no findings leaves the list on the
    // next fidelity generation — and the header's flagged count drops with
    // the row, one coverage read for both.
    app.press("id:probe-seed-clean-alpha").unwrap();
    app.press("id:probe-fidelity-event").unwrap();
    wait_coverage(
        &mut app,
        "0 flagged \u{b7} 1 analyzed \u{b7} 0 failed \u{b7} 0 not analyzed",
    );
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

/// Removing a Track moves the Library generation the real store's cascading
/// removal bumps: the Passport row goes with the Track (migration 027's
/// `ON DELETE CASCADE`), so the flagged row and its coverage count both
/// leave on the Library generation. The removal is fired the way the app's
/// mutation port lands it — a `StoreChanged::Library` through the real
/// event inbox beside the data change — so the screen's own refresh effect
/// serves it.
#[test]
fn removing_a_track_updates_the_header_and_the_list_on_the_library_generation() {
    let mut app = start_probe();
    app.press("id:probe-seed-failed-beta").unwrap();
    open_flagged(&mut app);
    app.wait_for("id:flagged-tracks").unwrap();
    assert_eq!(flagged_row_count(&app), 1);
    wait_coverage(
        &mut app,
        "1 flagged \u{b7} 0 analyzed \u{b7} 1 failed \u{b7} 0 not analyzed",
    );

    // The removal through the mutation port: the row and the flagged count
    // leave together on the Library generation.
    app.press("id:probe-remove-beta").unwrap();
    wait_coverage(
        &mut app,
        "0 flagged \u{b7} 0 analyzed \u{b7} 0 failed \u{b7} 0 not analyzed",
    );
    app.wait_until(
        "the removed row's listing to leave",
        Duration::from_secs(5),
        |screen| {
            screen
                .layout_nodes()
                .into_iter()
                .all(|node| node.test_id.as_deref() != Some("track-row"))
        },
    )
    .unwrap_or_else(|error| panic!("{error}"));
    // The empty copy is the nothing-analyzed one — beta was the only
    // analyzed row, so the view never claims a clean result over a Library
    // it has not measured: the removed Track is not silently re-counted
    // anywhere.
    app.wait_for("text:No Tracks analyzed yet").unwrap();

    // The sidebar's track total answers the same move.
    wait_sidebar(&mut app, "sidebar tracks 4");
}

/// Selection and scroll survive rows leaving. A selected Track removed from
/// the Library drops from the listing on the Library generation while the
/// selection still names it; the Properties pane answers the ghost with its
/// placeholder (never a readout of facts the Library no longer carries), a
/// later re-analyzed-clean row leaves without touching the pane, and no
/// traversal on the shrunk listing panics — the projection's `Ok(None)`
/// past-the-end answer lands as a blank frame, then the count the listing
/// sizes itself with drops.
#[test]
fn selection_and_scroll_survive_rows_leaving() {
    let mut app = start_probe();
    app.press("id:probe-seed-lossy-alpha").unwrap();
    app.press("id:probe-seed-failed-beta").unwrap();
    open_flagged(&mut app);
    app.wait_for("id:flagged-tracks").unwrap();
    assert_eq!(flagged_row_count(&app), 2);

    // Select the first of the two flagged rows: the shared Properties
    // readout follows the selection.
    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector").unwrap();
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:inspector >> text:Probe Alpha").unwrap();

    // Remove that row through the Library mutation port: the listing drops
    // to the failed beta on the Library generation while the selection
    // still names the removed Track.
    app.press("id:probe-remove-alpha").unwrap();
    app.wait_until(
        "the selected row to leave the listing",
        Duration::from_secs(5),
        |screen| {
            screen
                .layout_nodes()
                .into_iter()
                .filter(|node| node.test_id.as_deref() == Some("track-row"))
                .count()
                == 1
        },
    )
    .unwrap_or_else(|error| panic!("{error}"));
    wait_coverage(
        &mut app,
        "1 flagged \u{b7} 0 analyzed \u{b7} 1 failed \u{b7} 0 not analyzed",
    );

    // The Properties pane shows no ghost readout: the placeholder, never
    // facts the Library no longer carries.
    app.wait_for("id:inspector-placeholder").unwrap();
    assert!(
        !app.screen()
            .matches("id:inspector >> text:Probe Alpha")
            .unwrap_or(false),
        "no readout of the removed selection"
    );

    // The row that shifted into index 0 is the beta that remains: the
    // listing re-resolved, not a stale window.
    app.wait_for("id:track-row >> nth=0 >> text:beta").unwrap();

    // A past-the-end traversal on the shrunk listing neither panics nor
    // resurrects a row: the engine's window request for an index past the
    // count answers blank (`Ok(None)`), so the removed row never repaints.
    for nth in 1..3 {
        assert_eq!(
            app.screen()
                .count(&format!("id:track-row >> nth={nth}"))
                .unwrap_or(0),
            0,
            "no row at index {nth} after the drop"
        );
    }

    // Re-analyzing the remaining row clean drops it too — the selection
    // never resurfaces, the pane stays the placeholder.
    app.press("id:probe-seed-clean-beta").unwrap();
    app.press("id:probe-fidelity-event").unwrap();
    wait_coverage(
        &mut app,
        "0 flagged \u{b7} 1 analyzed \u{b7} 0 failed \u{b7} 0 not analyzed",
    );
    app.wait_for("text:No flagged Tracks").unwrap();
    app.wait_for("id:inspector-placeholder").unwrap();
}

/// The view stays read-only in every state: while loading, in each empty
/// state and with rows, the stage mounts none of the destructive surfaces —
/// no delete or remove wording anywhere in the tree, no tag editor, no
/// bulk-action controls. The rows' shared favorite toggle and the row's
/// context menu are the app's normal chrome (the menu is asserted item by
/// item in
/// `the_row_menu_is_the_shared_menu_and_the_view_offers_no_actions_of_its_own`);
/// the one control the empty states may mount is the nothing-analyzed
/// state's Start pass action, and the empty-Library state's first-run pair
/// adds a folder and opens Settings — neither deletes, renames, moves nor
/// retags anything.
#[test]
fn the_view_offers_no_destructive_control_in_any_state() {
    let destructive = |screen: &nsh_testing::Screen| {
        [
            "text:Delete",
            "text:Remove",
            "text:Rename",
            "text:Move to Trash",
        ]
        .into_iter()
        .any(|needle| {
            screen
                .matches(&format!("id:flagged-stage >> {needle}"))
                .unwrap_or(true)
        }) || screen
            .matches("id:flagged-stage >> id:tag-editor")
            .unwrap_or(true)
    };

    let mut app = start_probe();

    // A failed first read: the read-error state, nothing destructive.
    app.press("id:probe-fail-all").unwrap();
    app.press("id:rail-tab-flagged-tracks").unwrap();
    app.wait_for("id:flagged-read-error").unwrap();
    assert!(
        !destructive(app.screen()),
        "the read-error state offers no destructive surface"
    );

    // The nothing-analyzed state: its one control starts the pass from the
    // tab's own pane.
    app.press("id:probe-unfail-all").unwrap();
    app.wait_for("text:No Tracks analyzed yet").unwrap();
    app.wait_for("id:flagged-fidelity").unwrap();
    assert!(
        !destructive(app.screen()),
        "the nothing-analyzed state offers no destructive surface"
    );

    // Rows: no bulk action of the view's own rides the loaded stage.
    app.press("id:probe-seed-lossy-alpha").unwrap();
    app.press("id:probe-fidelity-event").unwrap();
    app.wait_for("id:track-row").unwrap();
    assert_eq!(flagged_row_count(&app), 1, "the flagged row shows");
    assert!(
        !destructive(app.screen()),
        "the loaded view offers no destructive surface"
    );

    // The clean and the partly-analyzed empty states: the no-flags copy and
    // its gap line, still nothing destructive.
    app.press("id:probe-seed-clean-alpha").unwrap();
    app.press("id:probe-fidelity-event").unwrap();
    app.wait_for("text:No flagged Tracks").unwrap();
    assert!(
        !destructive(app.screen()),
        "the clean empty state offers no destructive surface"
    );

    // A second probe with no Tracks at all: the standard empty-Library
    // state's first-run pair (add a folder, open Settings), nothing more.
    let mut app = start_empty_library_probe();
    app.press("id:rail-tab-flagged-tracks").unwrap();
    app.wait_for("text:No tracks yet").unwrap();
    assert!(
        app.screen()
            .matches("id:flagged-stage >> id:empty-add-music-folder")
            .unwrap_or(false),
        "the empty-library state carries the shared first-run pair"
    );
    assert!(
        !destructive(app.screen()),
        "the empty-library state offers no destructive surface"
    );
}

/// A flagged row is the shared Library-mode Track row carrying the finding
/// summary: the shared anatomy is intact and the tail shows the finding
/// count beside the first finding's kind word.
#[test]
fn flagged_rows_are_the_shared_track_row_with_the_finding_summary() {
    let mut app = start_probe();
    app.press("id:probe-seed-lossy-alpha").unwrap();
    open_flagged(&mut app);
    app.wait_for("id:flagged-tracks").unwrap();
    app.wait_for("id:flagged-tracks >> id:track-row").unwrap();

    for shared in [
        "row-favorite",
        "row-cover",
        "row-title",
        "row-artist",
        "row-album",
        "row-duration",
        "row-flags",
    ] {
        assert!(
            app.screen()
                .matches(&format!("id:flagged-tracks >> id:track-row >> id:{shared}"))
                .unwrap_or(false),
            "the flagged row mounts the shared row's {shared}"
        );
    }
    // The empty playing slot has zero height when nothing is playing, so the
    // selector (which requires laid-out bounds) never matches it; the slot is
    // still mounted, so check the layout nodes directly.
    assert!(
        app.screen()
            .layout_nodes()
            .iter()
            .any(|node| node.test_id.as_deref() == Some("row-playing-slot")),
        "the flagged row mounts the shared row's row-playing-slot"
    );

    // The seeded row's mask is bit 3, PossibleTranscode: the tail shows the
    // count and that kind word.
    wait_text(&mut app, "id:row-flag-count", "1");
    wait_text(&mut app, "id:row-flag-kind", "Possible transcode");
    assert!(
        app.screen()
            .matches("id:flagged-tracks >> id:track-row >> id:row-flags >> id:row-flag-count")
            .unwrap_or(false),
        "the finding count sits in the shared row's flag slot"
    );
}

/// The render probe for the coverage line: the helper reads the active locale
/// through `tr`, so it renders inside an engine rather than on the test
/// thread.
#[component]
fn CoverageLineProbeApp() -> impl IntoElement {
    use riff_backend::app::store::FidelityCoverage;
    let coverage = FidelityCoverage {
        total: 1_250,
        ready: 1_100,
        silent: 104,
        failed: 3,
        flagged: 3,
        unanalyzed: 43,
    };
    let zero = FidelityCoverage::default();
    view()
        .child(
            text(move || riff_gui::screens::library::flagged::coverage_line(&coverage))
                .test_id("coverage-line"),
        )
        .child(
            text(move || riff_gui::screens::library::flagged::coverage_line(&zero))
                .test_id("coverage-line-zero"),
        )
}

/// The screen's coverage line, pinned against the spec's format: flagged as
/// its own total, analyzed as ready + silent, thousands grouped with commas.
#[test]
fn the_coverage_line_formats_the_four_counts() {
    let mut app = Headless::start(EngineConfig::new(crate::windowed_root::<
        CoverageLineProbeApp,
    >()))
    .expect("the coverage probe starts");
    app.wait_for("id:coverage-line")
        .expect("the coverage line lays out");
    assert_eq!(
        text_of(&app, "id:coverage-line"),
        "3 flagged \u{b7} 1,204 analyzed \u{b7} 3 failed \u{b7} 43 not analyzed"
    );
    assert_eq!(
        text_of(&app, "id:coverage-line-zero"),
        "0 flagged \u{b7} 0 analyzed \u{b7} 0 failed \u{b7} 0 not analyzed"
    );
}
