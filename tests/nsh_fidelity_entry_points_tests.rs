//! Fidelity entry points: the Track menu's `Analyze Fidelity` and `Inspect
//! Fidelity` items, the missing playlist entry that carries neither, and the
//! pressable Properties `FIDELITY` block with the shared focus ring, driven
//! headless over the real shell and the mock runtime.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::{MockRuntime, mock_runtime};
use crossbeam_channel::unbounded;
use nsh_core::NodeId;
use nsh_core::element::desktop::popup_menu;
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use riff_backend::app::FidelityCommand;
use riff_backend::app::events::BackendEvents;
use riff_backend::app::preferences::Preferences;
use riff_backend::app::state::{LibrarySession, PlaybackSession};
use riff_backend::app::store::{
    AudioCodec, FidelityFacts, FidelityStatus, IntegrityOutcome, TrackFidelity,
};
use riff_backend::app::transport::ChannelTransport;
use riff_backend::app::views::SessionViews;
use riff_backend::domain::{PlaybackCommand, Playlist, PlaylistId, Track, TrackId, TrackMetadata};
use riff_gui_bridge::menus::track::{TrackMenuSubject, track_menu_items};
use riff_gui_bridge::{UiModel, install};
use riff_gui_theme::Palette;
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;
use riff_library::app::fidelity::FIDELITY_ANALYSIS_VERSION;

use crate::MutexExt;
use crate::mocks::{FakeTagEdits, MockLibraryQueryStore, MockSettingsStore, RecordingFidelity};
use crate::nsh_bridge_tests::spawn_command_applier;
use crate::nsh_fidelity_pane_tests::next_computed_at;
use crate::nsh_flow_tests::FlowPlaylists;
use crate::{
    BorderMap, border_observer, bounds_of, id_text, open_properties, probe_button, read_log,
    ring_color, seed_button, text_of, top_border, top_border_width, wait_text,
};

const ALPHA: &str = "/music/probe/alpha.flac";
const BETA: &str = "/music/probe/beta.flac";
const MISSING: &str = "/music/probe/missing.wav";
const ARTIST: &str = "Probe Artist";
const PLAYLIST: &str = "probe-list";

fn probe_track(name: &str, id: &str) -> Track {
    Track::fresh_scan(
        TrackId(id.to_owned()),
        PathBuf::from(id),
        TrackMetadata {
            title: Some(format!("Probe {name}")),
            artist: Some(ARTIST.to_owned()),
            album: Some("Probe Album".to_owned()),
            genre: Some("Ambient".to_owned()),
            year: Some(2024),
            ..TrackMetadata::default()
        },
        Some(Duration::from_secs(180)),
        Some(44_100),
        Some(2),
        None,
    )
}

fn ready_row(id: &str) -> TrackFidelity {
    let facts = FidelityFacts {
        codec: AudioCodec::Flac,
        sample_rate: 96_000,
        channels: 2,
        bit_depth: Some(24),
        bitrate_bps: None,
        loudness_lufs: Some(-14.2),
        true_peak_dbtp: Some(-0.4),
        sample_peak_dbfs: Some(-1.0),
        loudness_range_lu: Some(6.1),
        plr_lu: Some(13.8),
        clipped_samples: 12,
        clipped_runs: 2,
        bandwidth_hz: Some(21_400.0),
        edge_db_per_octave: Some(30.0),
        dead_zone_share: Some(0.5),
        cutoff_hz: None,
        cutoff_stability_share: None,
        cutoff_spread_khz: None,
        spectral_hole_density: None,
        resample_fingerprint: None,
        effective_bit_depth: Some(24),
        expected_frames: None,
        decoded_frames: 100,
        integrity: IntegrityOutcome::Verified,
    };
    TrackFidelity {
        path: TrackId(id.to_owned()),
        analysis_version: FIDELITY_ANALYSIS_VERSION,
        source_len: 52_428_800,
        source_mtime_nanos: 1,
        status: FidelityStatus::Ready,
        error: None,
        facts: Some(facts),
        computed_at_nanos: next_computed_at(),
        finding_mask: 1,
        deep_outcome: None,
        deep_version: None,
        deep_scanned_at_nanos: None, // Clipped: the fixture's facts carry clipping evidence.
    }
}

fn stale_row(id: &str) -> TrackFidelity {
    let mut row = ready_row(id);
    row.analysis_version = FIDELITY_ANALYSIS_VERSION.saturating_sub(1);
    row
}

#[component]
fn FidelityEntryProbeApp() -> impl IntoElement {
    let alpha = probe_track("Alpha", ALPHA);
    let beta = probe_track("Beta", BETA);
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(
        cmd_rx,
        Arc::clone(&playback),
        vec![alpha.id.clone(), beta.id.clone()],
    );

    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (_change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);

    let library = Arc::new(Mutex::new(LibrarySession::default()));
    let settings_store = MockSettingsStore::default();
    let preferences = Preferences::hydrate(
        &playback,
        &library,
        &settings_store,
        &ChannelTransport::new(unbounded::<PlaybackCommand>().0),
    );

    let store = riff_persistence::test_support::StubFidelityStore::default();
    let query = MockLibraryQueryStore {
        library: HashMap::from([
            (alpha.id.clone(), alpha.clone()),
            (beta.id.clone(), beta.clone()),
        ]),
        flat: vec![alpha.clone(), beta.clone()],
        library_counts: riff_persistence::store::LibraryCounts {
            tracks: 2,
            artists: 1,
            albums: 1,
            genres: 1,
        },
        ..MockLibraryQueryStore::default()
    };
    let mut playlist = Playlist::new(PlaylistId(PLAYLIST.to_owned()), "Probe Mix".to_owned());
    playlist.tracks = vec![
        alpha.id.clone(),
        TrackId(MISSING.to_owned()),
        beta.id.clone(),
    ];
    let playlists = FlowPlaylists::seeded(vec![playlist], vec![alpha.clone(), beta.clone()]);
    let views = SessionViews::new(
        Box::new(query),
        Box::new(playlists.clone()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(store.clone()),
    );
    let fidelity = RecordingFidelity::default();

    let runtime = mock_runtime(MockRuntime {
        playback,
        library,
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        settings: Box::new(settings_store),
        playlists: Box::new(playlists),
        session_views: views,
        tag_edits: Box::new(FakeTagEdits::new()),
        fidelity: Arc::new(fidelity.clone()),
        ..Default::default()
    });

    let model = stored(UiModel::new(runtime, None));
    install(model);
    let state = model.with(|m| m.signals());

    let alpha_id = alpha.id.clone();
    let beta_id = beta.id.clone();
    let log = signal(String::new());
    let submitted_handle = fidelity.clone();
    let state_line = signal("state 0 ".to_owned());
    let state_seq = signal(0u64);

    view()
        .flex_1()
        .flex_col()
        .child(riff_gui_shell::install(model, riff_gui::composition::surfaces()))
        .child(probe_button("probe-select-alpha", {
            let id = alpha_id.clone();
            move || state.selection.set(Some(id.clone()))
        }))
        .child(probe_button("probe-select-beta", {
            let id = beta_id.clone();
            move || state.selection.set(Some(id.clone()))
        }))
        .child(probe_button("probe-open-menu-beta", {
            let id = beta_id.clone();
            move || {
                let subject = TrackMenuSubject {
                    id: id.clone(),
                    favorite: false,
                    resolved: true,
                    playlist: None,
                    entry_position: None,
                };
                drop(popup_menu(track_menu_items(model, &subject)));
            }
        }))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-ready-alpha",
            alpha_id.clone(),
            ready_row,
        ))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-ready-beta",
            beta_id.clone(),
            ready_row,
        ))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-stale-alpha",
            alpha_id.clone(),
            stale_row,
        ))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-stale-beta",
            beta_id.clone(),
            stale_row,
        ))
        .child(probe_button("probe-read-submitted", move || {
            let entries = submitted_handle.submitted.lock_or_recover();
            let line = if entries.is_empty() {
                "submitted:none".to_owned()
            } else {
                let ids: Vec<String> = entries
                    .iter()
                    .map(|command| match command {
                        FidelityCommand::Track(id) => short_path(id),
                        FidelityCommand::LibraryWide { .. } => "library-wide".to_owned(),
                    })
                    .collect();
                format!("submitted:{}", ids.join(","))
            };
            log.set(line);
        }))
        .child(probe_button("probe-read-state", move || {
            let next = state_seq.get() + 1;
            state_seq.set(next);
            let nav = state.nav.get();
            let selection = state
                .selection
                .get()
                .map_or_else(|| "-".to_owned(), |id| short_path(&id));
            let line = format!(
                "state {next} chrome left={} left_open={} view={:?} path={} open_list={} folder={} | right={} right_open={} | sel={}",
                state.left_tab.get().id(),
                state.left_pane_open.get(),
                nav.view_mode,
                nav.browser_path.len(),
                nav.open.is_some(),
                state.folder_selected.get().is_some(),
                state.right_tab.get().id(),
                state.properties_open.get(),
                selection,
            );
            state_line.set(line);
        }))
        .child(text(move || log.get()).test_id("probe-log").role_label())
        .child(
            text(move || state_line.get())
                .test_id("probe-state")
                .role_label(),
        )
}

fn short_path(id: &TrackId) -> String {
    id.0.rsplit('/').next().unwrap_or(&id.0).to_owned()
}

fn probe_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<FidelityEntryProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(1600.0));
    config
}

fn start_probe() -> Headless {
    let mut app = Headless::start(probe_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("id:track-row").unwrap();
    app
}

fn read_state(app: &mut Headless) -> String {
    let previous = text_of(app, "id:probe-state");
    let previous_seq = previous
        .split_whitespace()
        .nth(1)
        .and_then(|seq| seq.parse::<u64>().ok())
        .unwrap_or(0);
    let wanted = format!("state {} ", previous_seq + 1);
    app.press("id:probe-read-state").unwrap();
    let wanted_owned = wanted.clone();
    app.wait_until(
        "the probe state refreshes",
        Duration::from_secs(5),
        move |screen| {
            id_text(screen, "id:probe-state").is_some_and(|line| line.starts_with(&wanted_owned))
        },
    )
    .unwrap_or_else(|error| panic!("{error}"));
    text_of(app, "id:probe-state")
}

/// The state line's chrome fields: the left tab, left pane, stage view and
/// path, opened list and folder selection, without the right-tab or
/// selected-Track fields.
fn chrome(state: &str) -> &str {
    let body = state.split_once("chrome ").map_or(state, |(_, rest)| rest);
    body.split(" | right=").next().unwrap_or(body)
}

fn open_menu_for_beta(app: &mut Headless) {
    app.press("id:probe-open-menu-beta").unwrap();
}

fn start_probe_and_select_alpha() -> Headless {
    let mut app = start_probe();
    app.press("id:probe-select-alpha").unwrap();
    app
}

fn wait_analyzing(app: &mut Headless) {
    app.wait_for("id:fidelity-analyzing").unwrap();
}

/// Wait for a Ready report's facts to land. The default view paints the
/// `Measurements` disclosure row with its count; the measured rows sit
/// behind it.
fn wait_ready_row(app: &mut Headless) {
    app.wait_for("id:fidelity-measurements-toggle").unwrap();
    wait_text(app, "id:fidelity-measurements-count", "12 values");
}

fn fidelity_row_count(app: &Headless) -> usize {
    app.screen().count("id:fidelity-row").unwrap_or(0)
}

fn assert_fidelity_open(app: &Headless) {
    assert!(
        app.screen().selected("id:rail-tab-fidelity").unwrap(),
        "the Fidelity right tab is active"
    );
    assert!(
        app.screen().matches("id:fidelity-pane").unwrap_or(false),
        "the right pane is unfolded on the Fidelity pane"
    );
}

#[test]
fn resolved_track_menu_lists_fidelity_items_after_measure_replaygain() {
    let mut app = start_probe();
    app.right_click("id:track-row >> nth=0").unwrap();
    let menu = app.menu().expect("right-click opens the Track menu");
    let labels: Vec<&str> = menu.iter().map(|entry| entry.label.as_str()).collect();
    let at = |label: &str| {
        labels
            .iter()
            .position(|item| *item == label)
            .unwrap_or_else(|| panic!("the Track menu carries `{label}`, got {labels:?}"))
    };
    let measure = at("Measure ReplayGain");
    assert_eq!(
        labels.get(measure + 1),
        Some(&"Analyze Fidelity"),
        "Analyze Fidelity follows Measure ReplayGain, got {labels:?}"
    );
    assert_eq!(
        labels.get(measure + 2),
        Some(&"Inspect Fidelity"),
        "Inspect Fidelity follows Analyze Fidelity, got {labels:?}"
    );
}

#[test]
fn both_fidelity_menu_items_select_their_track_before_opening_the_pane() {
    for item in ["Analyze Fidelity", "Inspect Fidelity"] {
        let mut app = start_probe_and_select_alpha();
        let baseline = read_state(&mut app);
        assert!(
            baseline.contains("sel=alpha.flac"),
            "baseline selects alpha"
        );

        open_menu_for_beta(&mut app);
        app.choose_menu_item(item).unwrap();
        app.wait_for("id:fidelity-pane").unwrap();
        wait_text(&mut app, "id:fidelity-track-title", "Probe Beta");
        assert_fidelity_open(&app);

        let after = read_state(&mut app);
        assert_eq!(
            chrome(&after),
            chrome(&baseline),
            "`{item}` leaves the left tab, stage and other selection state alone"
        );
        assert!(
            after.contains("sel=beta.flac"),
            "`{item}` selects its Track first: {after}"
        );
        read_log(&mut app, "probe-read-submitted", "submitted:beta.flac");
    }
}

#[test]
fn analyze_fidelity_submits_unconditionally_even_with_a_current_passport() {
    let mut app = start_probe_and_select_alpha();
    app.press("id:probe-seed-ready-beta").unwrap();
    let baseline = read_state(&mut app);

    open_menu_for_beta(&mut app);
    app.choose_menu_item("Analyze Fidelity").unwrap();
    wait_analyzing(&mut app);
    assert_fidelity_open(&app);
    assert_eq!(
        fidelity_row_count(&app),
        0,
        "the analyzing state replaces the current Passport's facts"
    );
    read_log(&mut app, "probe-read-submitted", "submitted:beta.flac");
    let after = read_state(&mut app);
    assert_eq!(chrome(&after), chrome(&baseline));
    assert!(after.contains("sel=beta.flac"));
}

#[test]
fn inspect_fidelity_shows_a_current_passport_without_reanalysis() {
    let mut app = start_probe_and_select_alpha();
    app.press("id:probe-seed-ready-beta").unwrap();
    let baseline = read_state(&mut app);

    open_menu_for_beta(&mut app);
    app.choose_menu_item("Inspect Fidelity").unwrap();
    wait_ready_row(&mut app);
    assert_fidelity_open(&app);
    wait_text(&mut app, "id:fidelity-track-title", "Probe Beta");
    assert_eq!(
        app.screen().count("id:fidelity-analyzing").unwrap_or(0),
        0,
        "a current Passport shows without the analyzing state"
    );
    read_log(&mut app, "probe-read-submitted", "submitted:none");
    let after = read_state(&mut app);
    assert_eq!(chrome(&after), chrome(&baseline));
    assert!(after.contains("sel=beta.flac"));
}

#[test]
fn inspect_fidelity_submits_for_missing_and_stale_passports() {
    for (name, seed) in [
        ("missing", None),
        ("stale", Some("id:probe-seed-stale-beta")),
    ] {
        let mut app = start_probe_and_select_alpha();
        if let Some(seed) = seed {
            app.press(seed).unwrap();
        }
        let baseline = read_state(&mut app);

        open_menu_for_beta(&mut app);
        app.choose_menu_item("Inspect Fidelity").unwrap();
        wait_analyzing(&mut app);
        assert_fidelity_open(&app);
        assert_eq!(
            fidelity_row_count(&app),
            0,
            "{name} has no current Passport to show"
        );
        read_log(&mut app, "probe-read-submitted", "submitted:beta.flac");
        let after = read_state(&mut app);
        assert_eq!(chrome(&after), chrome(&baseline));
        assert!(after.contains("sel=beta.flac"));
    }
}

#[test]
fn missing_playlist_entry_has_neither_fidelity_menu_item() {
    let mut app = start_probe();
    app.press("id:rail-tab-playlists").unwrap();
    app.wait_for("id:playlists-pane").unwrap();
    app.wait_for("id:nav-list-probe-list").unwrap();
    app.press("id:nav-list-probe-list").unwrap();
    app.wait_for("id:playlist-missing").unwrap();

    app.right_click("id:playlist-missing").unwrap();
    let menu = app.menu().expect("the missing entry's menu opens");
    let labels: Vec<&str> = menu.iter().map(|entry| entry.label.as_str()).collect();
    assert!(
        labels.contains(&"Remove from Playlist"),
        "the missing entry still removes from its playlist, got {labels:?}"
    );
    for absent in ["Analyze Fidelity", "Inspect Fidelity"] {
        assert!(
            !labels.contains(&absent),
            "a missing playlist entry carries no `{absent}`, got {labels:?}"
        );
    }
    app.close_menu().unwrap();

    app.right_click("id:playlist-list >> id:track-row >> nth=0")
        .unwrap();
    let menu = app
        .menu()
        .expect("the resolved playlist entry's menu opens");
    let labels: Vec<&str> = menu.iter().map(|entry| entry.label.as_str()).collect();
    let measure = labels
        .iter()
        .position(|item| *item == "Measure ReplayGain")
        .unwrap_or_else(|| {
            panic!("resolved playlist entry has Measure ReplayGain, got {labels:?}")
        });
    assert_eq!(labels.get(measure + 1), Some(&"Analyze Fidelity"));
    assert_eq!(labels.get(measure + 2), Some(&"Inspect Fidelity"));
}

#[test]
fn properties_fidelity_press_opens_the_report_and_analyzes_only_without_a_current_passport() {
    for (name, seed, expects_analysis) in [
        ("missing", None, true),
        ("stale", Some("id:probe-seed-stale-alpha"), true),
        ("current", Some("id:probe-seed-ready-alpha"), false),
    ] {
        let mut app = start_probe_and_select_alpha();
        if let Some(seed) = seed {
            app.press(seed).unwrap();
        }
        open_properties(&mut app);
        app.wait_for("id:inspector-fidelity").unwrap();
        let baseline = read_state(&mut app);

        app.press("id:inspector-fidelity").unwrap();
        if expects_analysis {
            wait_analyzing(&mut app);
            read_log(&mut app, "probe-read-submitted", "submitted:alpha.flac");
        } else {
            wait_ready_row(&mut app);
            assert_eq!(
                app.screen().count("id:fidelity-analyzing").unwrap_or(0),
                0,
                "{name}: a current Passport shows without analyzing"
            );
            read_log(&mut app, "probe-read-submitted", "submitted:none");
        }
        assert_fidelity_open(&app);
        assert_eq!(
            app.screen().count("id:inspector").unwrap_or(0),
            0,
            "{name}: the right pane switched from Properties to Fidelity"
        );

        let after = read_state(&mut app);
        assert_eq!(
            chrome(&after),
            chrome(&baseline),
            "{name}: the press leaves the left tab, stage and other selection state alone"
        );
        assert!(after.contains("sel=alpha.flac"));
    }
}

// --- Shared focus ring on the Properties `FIDELITY` block -------------------

fn tab_until_ring(
    app: &mut Headless,
    borders: &BorderMap,
    selector: &str,
    expected: u32,
) -> NodeId {
    for _ in 0..300 {
        app.press_key("tab").unwrap();
        let id = app.screen().id(selector).unwrap();
        if top_border(borders, id) == expected {
            return id;
        }
    }
    panic!("Tab never painted the focus ring on {selector}");
}

#[test]
fn properties_fidelity_block_is_a_tab_stop_with_the_shared_focus_ring() {
    let mut app = start_probe_and_select_alpha();
    open_properties(&mut app);
    app.wait_for("id:inspector-fidelity").unwrap();
    let borders = border_observer(&mut app);
    let expected = ring_color(Palette::dark());
    let block = app.screen().id("id:inspector-fidelity").unwrap();
    let bounds = bounds_of(&app, block);
    assert_ne!(
        top_border(&borders, block),
        expected,
        "the block rests without the focus ring"
    );

    let focused = tab_until_ring(&mut app, &borders, "id:inspector-fidelity", expected);
    assert_eq!(
        top_border(&borders, focused),
        expected,
        "the FIDELITY block paints the shared focus ring token"
    );
    assert_eq!(
        top_border_width(&borders, focused),
        tokens::BORDER_HAIRLINE,
        "the focus ring is the shared hairline"
    );
    assert_eq!(
        bounds_of(&app, focused),
        bounds,
        "the reserved ring keeps the block's geometry"
    );
}
