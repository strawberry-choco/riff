//! Properties' Fidelity Passport readout: the `FIDELITY` section between
//! `TAGS` and `DETAILS` on a Track readout, driven through the real shell
//! headless. Covers unanalyzed, Ready (lossless and lossy), Silent, Failed
//! and Mismatch rows, the absence on Album/Artist/Genre readouts, and the
//! repaint when the fidelity revision moves.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::{MockRuntime, mock_runtime};
use crossbeam_channel::unbounded;
use nsh_base::button;
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use riff_backend::app::events::BackendEvents;
use riff_backend::app::preferences::Preferences;
use riff_backend::app::state::{BrowserSelection, LibrarySession, PlaybackSession};
use riff_backend::app::store::{
    AudioCodec, FidelityFacts, FidelityStatus, IntegrityOutcome, LibraryCounts, TrackFidelity,
};
use riff_backend::app::transport::ChannelTransport;
use riff_backend::app::views::SessionViews;
use riff_backend::domain::{
    Album, Artist, GenreCount, PlaybackCommand, Track, TrackId, TrackMetadata,
};
use riff_gui_bridge::{UiModel, install};
use riff_library::app::fidelity::FIDELITY_ANALYSIS_VERSION;

use crate::mocks::{FakeTagEdits, MockLibraryQueryStore, MockPlaylistStore, MockSettingsStore};
use crate::nsh_bridge_tests::spawn_command_applier;
use crate::nsh_fidelity_pane_tests::{base_facts, next_computed_at};

fn probe_track(name: &str, sample_rate: Option<u32>, channels: Option<u16>) -> Track {
    Track::fresh_scan(
        TrackId(format!("/music/probe/{name}.flac")),
        PathBuf::from(format!("/music/probe/{name}.flac")),
        TrackMetadata {
            title: Some(format!("Probe {name}")),
            artist: Some("Probe Artist".to_owned()),
            album: Some("Probe Album".to_owned()),
            genre: Some("Ambient".to_owned()),
            year: Some(2024),
            ..TrackMetadata::default()
        },
        Some(Duration::from_secs(180)),
        sample_rate,
        channels,
        None,
    )
}

fn probe_tracks() -> (Track, Track) {
    (
        probe_track("scanned", Some(44_100), Some(2)),
        probe_track("unscanned", None, None),
    )
}

fn row(
    id: &TrackId,
    status: FidelityStatus,
    facts: Option<FidelityFacts>,
    error: Option<&str>,
) -> TrackFidelity {
    TrackFidelity {
        path: id.clone(),
        analysis_version: FIDELITY_ANALYSIS_VERSION,
        source_len: 1024,
        source_mtime_nanos: 1,
        status,
        error: error.map(str::to_owned),
        facts,
        computed_at_nanos: next_computed_at(),
        finding_mask: match status {
            FidelityStatus::Failed => 1 << 6, // Unreadable.
            _ => 0,
        },
        deep_outcome: None,
        deep_version: None,
        deep_scanned_at_nanos: None,
    }
}

fn ready_lossless(id: &TrackId) -> TrackFidelity {
    let mut facts = base_facts(
        AudioCodec::Flac,
        96_000,
        2,
        Some(24),
        None,
        IntegrityOutcome::Verified,
    );
    facts.loudness_lufs = Some(-14.2);
    facts.true_peak_dbtp = Some(-0.4);
    facts.loudness_range_lu = Some(6.1);
    facts.plr_lu = Some(13.8);
    facts.bandwidth_hz = Some(21_400.0);
    row(id, FidelityStatus::Ready, Some(facts), None)
}

fn ready_lossy(id: &TrackId) -> TrackFidelity {
    let mut facts = base_facts(
        AudioCodec::Mp3,
        44_100,
        2,
        None,
        Some(192_000),
        IntegrityOutcome::NotApplicable,
    );
    facts.loudness_lufs = Some(-9.5);
    facts.loudness_range_lu = Some(4.2);
    row(id, FidelityStatus::Ready, Some(facts), None)
}

fn ready_mismatch(id: &TrackId) -> TrackFidelity {
    row(
        id,
        FidelityStatus::Ready,
        Some(base_facts(
            AudioCodec::Flac,
            48_000,
            1,
            Some(16),
            None,
            IntegrityOutcome::Mismatch,
        )),
        None,
    )
}

fn silent(id: &TrackId) -> TrackFidelity {
    row(
        id,
        FidelityStatus::Silent,
        Some(base_facts(
            AudioCodec::Flac,
            44_100,
            2,
            Some(16),
            None,
            IntegrityOutcome::NoChecksum,
        )),
        None,
    )
}

/// Two findings at once: clipped samples and a checksum mismatch. The Flags
/// row reads the first sentence as its value and puts the count over both
/// sentences in its tooltip.
fn ready_clipped_mismatch(id: &TrackId) -> TrackFidelity {
    let mut facts = base_facts(
        AudioCodec::Flac,
        48_000,
        1,
        Some(16),
        None,
        IntegrityOutcome::Mismatch,
    );
    facts.clipped_samples = 12;
    facts.clipped_runs = 2;
    row(id, FidelityStatus::Ready, Some(facts), None)
}

/// A lossless 48 kHz row that satisfies the transcode rule and no other
/// finding: bandwidth below `TRANSCODE_CUTOFF_HZ`, an edge at or above
/// `TRANSCODE_MIN_EDGE_DB_PER_OCTAVE` and a dead-zone share at or above
/// `TRANSCODE_MIN_DEAD_ZONE_SHARE`. The sample rate stays at 48 kHz so the
/// upscale rule (above 48 kHz) never fires.
pub(crate) fn possible_transcode(id: &TrackId) -> TrackFidelity {
    let mut facts = base_facts(
        AudioCodec::Flac,
        48_000,
        2,
        Some(16),
        None,
        IntegrityOutcome::Verified,
    );
    facts.bandwidth_hz = Some(18_000.0);
    facts.cutoff_hz = Some(18_000.0);
    facts.edge_db_per_octave = Some(72.5);
    facts.dead_zone_share = Some(0.82);
    facts.cutoff_stability_share = Some(0.9);
    facts.cutoff_spread_khz = Some(0.3);
    facts.effective_bit_depth = Some(16);
    row(id, FidelityStatus::Ready, Some(facts), None)
}

/// A lossless 96 kHz row that satisfies the upscale rule and no other: a
/// bandwidth at or below `UPSCALE_MAX_BANDWIDTH_HZ` and below
/// `UPSCALE_MAX_BANDWIDTH_FRACTION_OF_NYQUIST` of Nyquist, with a dead-zone
/// share at or above `UPSCALE_MIN_DEAD_ZONE_SHARE`.
pub(crate) fn possible_upscale(id: &TrackId) -> TrackFidelity {
    let mut facts = base_facts(
        AudioCodec::Flac,
        96_000,
        2,
        Some(24),
        None,
        IntegrityOutcome::Verified,
    );
    facts.bandwidth_hz = Some(28_000.0);
    facts.cutoff_hz = Some(28_000.0);
    facts.edge_db_per_octave = Some(45.0);
    facts.dead_zone_share = Some(0.75);
    facts.effective_bit_depth = Some(24);
    row(id, FidelityStatus::Ready, Some(facts), None)
}

/// A lossless 44.1 kHz row that satisfies only the inflated-bit-depth rule:
/// declared 24-bit over an effective 16-bit.
pub(crate) fn possible_inflated(id: &TrackId) -> TrackFidelity {
    let mut facts = base_facts(
        AudioCodec::Flac,
        44_100,
        2,
        Some(24),
        None,
        IntegrityOutcome::Verified,
    );
    facts.effective_bit_depth = Some(16);
    row(id, FidelityStatus::Ready, Some(facts), None)
}

fn failed(id: &TrackId) -> TrackFidelity {
    row(
        id,
        FidelityStatus::Failed,
        None,
        Some("decode failed: unsupported header"),
    )
}

/// The headless probe: the real shell over the mock runtime, plus buttons
/// that move the selection and the fidelity row the way the Track menu and a
/// committed analysis would.
#[component]
fn FidelityProbeApp() -> impl IntoElement {
    let (scanned, unscanned) = probe_tracks();

    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), vec![scanned.id.clone()]);

    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (_change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);

    let library = Arc::new(Mutex::new(LibrarySession::default()));
    let mut settings_store = MockSettingsStore::default();
    settings_store.state.scalars.properties_open = true;
    let preferences = Preferences::hydrate(
        &playback,
        &library,
        &settings_store,
        &ChannelTransport::new(unbounded::<PlaybackCommand>().0),
    );

    let store = riff_persistence::test_support::StubFidelityStore::default();
    let query = MockLibraryQueryStore {
        library: HashMap::from([
            (scanned.id.clone(), scanned.clone()),
            (unscanned.id.clone(), unscanned.clone()),
        ]),
        flat: vec![scanned.clone(), unscanned.clone()],
        artists: vec![Artist {
            name: "Probe Artist".to_owned(),
            albums: vec!["Probe Album".to_owned()],
        }],
        albums: vec![Album {
            title: "Probe Album".to_owned(),
            artist: "Probe Artist".to_owned(),
            tracks: vec![scanned.id.clone()],
            year: Some(2024),
            genre: Some("Ambient".to_owned()),
        }],
        album_tracks: vec![scanned.clone()],
        genre_counts: vec![GenreCount {
            genre: "Ambient".to_owned(),
            tracks: 1,
        }],
        library_counts: LibraryCounts {
            tracks: 2,
            artists: 1,
            albums: 1,
            genres: 1,
        },
        ..MockLibraryQueryStore::default()
    };
    let playlist_store = MockPlaylistStore::default();
    let views = SessionViews::new(
        Box::new(query),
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

    let scanned_id = scanned.id.clone();
    let unscanned_id = unscanned.id.clone();
    let row_id = scanned.id.clone();

    view()
        .flex_1()
        .flex_col()
        .child(riff_gui_shell::install(
            model,
            riff_gui::composition::surfaces(),
        ))
        .child(
            button()
                .test_id("probe-select-scanned")
                .on_press(move || {
                    let mut nav = state.nav.get();
                    nav.browser_path.clear();
                    state.nav.set(nav);
                    state.selection.set(Some(scanned_id.clone()));
                })
                .child(text("select scanned")),
        )
        .child(
            button()
                .test_id("probe-select-unscanned")
                .on_press(move || {
                    let mut nav = state.nav.get();
                    nav.browser_path.clear();
                    state.nav.set(nav);
                    state.selection.set(Some(unscanned_id.clone()));
                })
                .child(text("select unscanned")),
        )
        .child(
            button()
                .test_id("probe-select-album")
                .on_press(move || {
                    state.selection.set(None);
                    let mut nav = state.nav.get();
                    nav.browser_path = vec![BrowserSelection::Album {
                        artist: "Probe Artist".to_owned(),
                        title: "Probe Album".to_owned(),
                    }];
                    state.nav.set(nav);
                })
                .child(text("select album")),
        )
        .child(
            button()
                .test_id("probe-select-artist")
                .on_press(move || {
                    state.selection.set(None);
                    let mut nav = state.nav.get();
                    nav.browser_path = vec![BrowserSelection::Artist("Probe Artist".to_owned())];
                    state.nav.set(nav);
                })
                .child(text("select artist")),
        )
        .child(
            button()
                .test_id("probe-select-genre")
                .on_press(move || {
                    state.selection.set(None);
                    let mut nav = state.nav.get();
                    nav.browser_path = vec![BrowserSelection::Genre("Ambient".to_owned())];
                    state.nav.set(nav);
                })
                .child(text("select genre")),
        )
        .child(seed_row_button(
            state,
            store.clone(),
            "probe-row-ready-lossless",
            row_id.clone(),
            ready_lossless,
        ))
        .child(seed_row_button(
            state,
            store.clone(),
            "probe-row-ready-lossy",
            row_id.clone(),
            ready_lossy,
        ))
        .child(seed_row_button(
            state,
            store.clone(),
            "probe-row-mismatch",
            row_id.clone(),
            ready_mismatch,
        ))
        .child(seed_row_button(
            state,
            store.clone(),
            "probe-row-clipped-mismatch",
            row_id.clone(),
            ready_clipped_mismatch,
        ))
        .child(seed_row_button(
            state,
            store.clone(),
            "probe-row-transcode",
            row_id.clone(),
            possible_transcode,
        ))
        .child(seed_row_button(
            state,
            store.clone(),
            "probe-row-upscale",
            row_id.clone(),
            possible_upscale,
        ))
        .child(seed_row_button(
            state,
            store.clone(),
            "probe-row-inflated",
            row_id.clone(),
            possible_inflated,
        ))
        .child(seed_row_button(
            state,
            store.clone(),
            "probe-row-silent",
            row_id.clone(),
            silent,
        ))
        .child(seed_row_button(
            state,
            store.clone(),
            "probe-row-failed",
            row_id.clone(),
            failed,
        ))
}

/// One probe button that stores a fixture row and moves the fidelity revision
/// the way the pump does on `BackendEvent::FidelityChanged`.
fn seed_row_button(
    state: riff_gui_bridge::state::UiState,
    store: riff_persistence::test_support::StubFidelityStore,
    test_id: &'static str,
    id: TrackId,
    build: fn(&TrackId) -> TrackFidelity,
) -> impl IntoElement {
    button()
        .test_id(test_id)
        .on_press(move || {
            store.store(build(&id));
            state.fidelity_revision.set(store.revision());
        })
        .child(text(test_id))
}

fn probe_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<FidelityProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

fn start_probe() -> Headless {
    let mut app = Headless::start(probe_desktop()).unwrap();
    app.wait_for("id:inspector").unwrap();
    app
}

fn wait_value(app: &mut Headless, row: usize, value: &str) {
    let selector = format!("id:inspector-fidelity-row >> nth={row} >> text:{value}");
    app.wait_for(&selector)
        .unwrap_or_else(|_| panic!("expected row {row} to read {value:?}"));
}

fn wait_label(app: &mut Headless, row: usize, label: &str) {
    let selector = format!("id:inspector-fidelity-row >> nth={row} >> text:{label}");
    app.wait_for(&selector)
        .unwrap_or_else(|_| panic!("expected row {row} to be labelled {label:?}"));
}

fn row_count(app: &Headless) -> usize {
    app.screen().count("id:inspector-fidelity-row").unwrap()
}

/// The laid-out text under one node by selector: a tooltip is a container
/// view, so its copy lives on the text view inside it, joined in layout
/// order when the bubble holds more than one line.
fn node_text(app: &Headless, selector: &str) -> String {
    let id = app.screen().id(selector).expect("the node lays out");
    let nodes = app.screen().layout_nodes();
    let mut text = String::new();
    let mut frontier = vec![id];
    while let Some(current) = frontier.pop() {
        for node in &nodes {
            if node.parent == current {
                frontier.push(node.id);
                if let Some(inner) = &node.text {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(inner.text.text.trim());
                }
            }
        }
    }
    text
}

fn has_label(app: &Headless, label: &str) -> bool {
    app.screen()
        .matches(&format!("id:inspector-fidelity >> text:{label}"))
        .unwrap_or(false)
}

fn section_order(app: &Headless) -> (usize, usize, usize) {
    let texts = app.screen().texts();
    let at = |label: &str| {
        texts
            .iter()
            .position(|text| text.trim() == label)
            .unwrap_or_else(|| panic!("{label} is rendered; texts: {texts:?}"))
    };
    (at("TAGS"), at("FIDELITY"), at("DETAILS"))
}
#[test]
fn unanalyzed_track_shows_scanned_format_facts_between_tags_and_details() {
    let mut app = start_probe();
    app.press("id:probe-select-scanned").unwrap();
    app.wait_for("id:inspector-fidelity").unwrap();
    app.wait_for("id:inspector-details").unwrap();

    assert_eq!(row_count(&app), 1);
    wait_label(&mut app, 0, "Format");
    wait_value(&mut app, 0, "44.1 kHz \u{b7} stereo \u{b7} not analyzed");
    for absent in [
        "Volume",
        "Peak level",
        "Highest audible frequency",
        "Integrity",
        "Flags",
    ] {
        assert!(
            !has_label(&app, absent),
            "{absent} is absent when unanalyzed"
        );
    }
    assert_eq!(
        app.screen().count("id:inspector-fidelity-chevron").unwrap(),
        1,
        "the section header carries the trailing chevron"
    );
    let (tags, fidelity, details) = section_order(&app);
    assert!(
        tags < fidelity && fidelity < details,
        "FIDELITY sits between TAGS and DETAILS"
    );
}

#[test]
fn unanalyzed_track_without_scanned_facts_reads_not_analyzed() {
    let mut app = start_probe();
    app.press("id:probe-select-unscanned").unwrap();
    app.wait_for("id:inspector-fidelity").unwrap();

    assert_eq!(row_count(&app), 1);
    wait_label(&mut app, 0, "Format");
    wait_value(&mut app, 0, "Not analyzed");
    assert!(!has_label(&app, "Flags"), "unanalyzed has no Flags row");
}

#[test]
fn ready_lossless_row_renders_every_signal_and_integrity_fact() {
    let mut app = start_probe();
    app.press("id:probe-select-scanned").unwrap();
    app.press("id:probe-row-ready-lossless").unwrap();
    app.wait_for("id:inspector-fidelity").unwrap();

    assert_eq!(
        row_count(&app),
        6,
        "the five measured rows plus the Flags row"
    );
    wait_label(&mut app, 0, "Format");
    wait_value(
        &mut app,
        0,
        "FLAC \u{b7} 24-bit \u{b7} 96 kHz \u{b7} stereo",
    );
    wait_label(&mut app, 1, "Volume");
    wait_value(&mut app, 1, "-14.2 LUFS");
    wait_label(&mut app, 2, "Peak level");
    wait_value(&mut app, 2, "-0.4 dBTP");
    wait_label(&mut app, 3, "Highest audible frequency");
    wait_value(&mut app, 3, "21.4 kHz");
    wait_label(&mut app, 4, "Integrity");
    wait_value(&mut app, 4, "Checksum verified");
    wait_label(&mut app, 5, "Flags");
    wait_value(&mut app, 5, "None");

    // A clean read is not a certificate: the tooltip carries the no-certificate note.
    app.hover("id:inspector-fidelity-row >> nth=5 >> text:None")
        .unwrap();
    app.wait_for("id:inspector-fidelity-tooltip").unwrap();
    assert_eq!(
        node_text(&app, "id:inspector-fidelity-tooltip"),
        "A clean spectrum is not a certificate of lossless provenance."
    );
    app.press("id:probe-select-scanned").unwrap();
}

#[test]
fn ready_lossy_row_omits_lossless_parts_and_reads_not_measured_and_not_applicable() {
    let mut app = start_probe();
    app.press("id:probe-select-scanned").unwrap();
    app.press("id:probe-row-ready-lossy").unwrap();
    app.wait_for("id:inspector-fidelity").unwrap();

    assert_eq!(
        row_count(&app),
        6,
        "the five measured rows plus the Flags row"
    );
    wait_label(&mut app, 0, "Format");
    wait_value(
        &mut app,
        0,
        "MP3 \u{b7} 192 kbps \u{b7} 44.1 kHz \u{b7} stereo",
    );
    wait_label(&mut app, 1, "Volume");
    wait_value(&mut app, 1, "-9.5 LUFS");
    wait_label(&mut app, 2, "Peak level");
    wait_value(&mut app, 2, "Not measured");
    wait_label(&mut app, 3, "Highest audible frequency");
    wait_value(&mut app, 3, "Not measured");
    wait_label(&mut app, 4, "Integrity");
    wait_value(&mut app, 4, "Not applicable");
    wait_label(&mut app, 5, "Flags");
    wait_value(&mut app, 5, "None");
}

#[test]
fn ready_mismatch_reads_checksum_mismatch_with_a_mono_channel_word() {
    let mut app = start_probe();
    app.press("id:probe-select-scanned").unwrap();
    app.press("id:probe-row-mismatch").unwrap();
    app.wait_for("id:inspector-fidelity").unwrap();

    wait_value(&mut app, 0, "FLAC \u{b7} 16-bit \u{b7} 48 kHz \u{b7} mono");
    wait_label(&mut app, 4, "Integrity");
    wait_value(&mut app, 4, "Checksum mismatch");
    // The mismatch is a fact in ink, never amber or a status colour, and it
    // never replaces the Integrity row: both the fact and the sentence show.
    wait_label(&mut app, 5, "Flags");
    wait_value(
        &mut app,
        5,
        "FLAC checksum mismatch. The audio does not match the checksum the encoder wrote.",
    );
    // The selected Track's finding lifts a dot onto the Fidelity rail tab.
    app.wait_for("id:rail-fidelity-flag-dot").unwrap();
}

#[test]
fn multiple_findings_read_the_first_sentence_with_every_sentence_in_the_tooltip() {
    let mut app = start_probe();
    app.press("id:probe-select-scanned").unwrap();
    app.press("id:probe-row-clipped-mismatch").unwrap();
    app.wait_for("id:inspector-fidelity").unwrap();

    assert_eq!(row_count(&app), 6);
    wait_label(&mut app, 5, "Flags");
    wait_value(&mut app, 5, "Clipped: 12 samples in 2 runs.");

    app.hover("id:inspector-fidelity-row >> nth=5 >> text:Clipped: 12 samples in 2 runs.")
        .unwrap();
    app.wait_for("id:inspector-fidelity-tooltip").unwrap();
    assert_eq!(
        node_text(&app, "id:inspector-fidelity-tooltip"),
        "2 flags\nClipped: 12 samples in 2 runs.\nFLAC checksum mismatch. The audio does not match the checksum the encoder wrote."
    );
}

const TRANSCODE_RULE: &str = "Rule: the spectrum stops below 19.5 kHz, the edge is at or above 60 dB per octave, and the dead-zone share is at or above 70%. Measured: 18.0 kHz, 72.5 dB per octave, 82%.";
const UPSCALE_RULE: &str = "Rule: bandwidth at or below 30 kHz and below 90% of Nyquist, dead-zone share at or above 70%. Measured: 28.0 kHz in a 96 kHz file, dead-zone share 75%.";
const BAND_LIMITED_NOTE: &str = "A genuinely band-limited master \u{2014} a dark acoustic recording or a vintage source \u{2014} can look the same. This is evidence, not proof.";

#[test]
fn transcode_tooltip_carries_the_rule_line_and_band_limited_note() {
    let mut app = start_probe();
    app.press("id:probe-select-scanned").unwrap();
    app.press("id:probe-row-transcode").unwrap();
    app.wait_for("id:inspector-fidelity").unwrap();

    assert_eq!(row_count(&app), 6);
    wait_label(&mut app, 5, "Flags");
    wait_value(
        &mut app,
        5,
        "Possible transcode: the spectrum stops near 18.0 kHz. A lossless file at 48 kHz should carry content to 24.0 kHz.",
    );
    app.hover(
        "id:inspector-fidelity-row >> nth=5 >> text:Possible transcode: the spectrum stops near 18.0 kHz. A lossless file at 48 kHz should carry content to 24.0 kHz.",
    )
    .unwrap();
    app.wait_for("id:inspector-fidelity-tooltip").unwrap();
    assert_eq!(
        node_text(&app, "id:inspector-fidelity-tooltip"),
        format!(
            "Possible transcode: the spectrum stops near 18.0 kHz. A lossless file at 48 kHz should carry content to 24.0 kHz.\n{TRANSCODE_RULE}\n{BAND_LIMITED_NOTE}"
        )
    );
}

#[test]
fn upscale_tooltip_carries_the_rule_line_and_band_limited_note() {
    let mut app = start_probe();
    app.press("id:probe-select-scanned").unwrap();
    app.press("id:probe-row-upscale").unwrap();
    app.wait_for("id:inspector-fidelity").unwrap();

    assert_eq!(row_count(&app), 6);
    wait_label(&mut app, 5, "Flags");
    wait_value(
        &mut app,
        5,
        "Possible upscale: little content above 28.0 kHz in a 96 kHz file. Real content in a 96 kHz file reaches past 30 kHz.",
    );
    app.hover(
        "id:inspector-fidelity-row >> nth=5 >> text:Possible upscale: little content above 28.0 kHz in a 96 kHz file. Real content in a 96 kHz file reaches past 30 kHz.",
    )
    .unwrap();
    app.wait_for("id:inspector-fidelity-tooltip").unwrap();
    assert_eq!(
        node_text(&app, "id:inspector-fidelity-tooltip"),
        format!(
            "Possible upscale: little content above 28.0 kHz in a 96 kHz file. Real content in a 96 kHz file reaches past 30 kHz.\n{UPSCALE_RULE}\n{BAND_LIMITED_NOTE}"
        )
    );
}

#[test]
fn inflated_bit_depth_tooltip_carries_the_rule_line_and_no_note() {
    let mut app = start_probe();
    app.press("id:probe-select-scanned").unwrap();
    app.press("id:probe-row-inflated").unwrap();
    app.wait_for("id:inspector-fidelity").unwrap();

    wait_value(
        &mut app,
        5,
        "Possible inflated bit depth: 24-bit container using about 16 bits. Only about 16 of the 24 declared bits carry audio.",
    );
    app.hover(
        "id:inspector-fidelity-row >> nth=5 >> text:Possible inflated bit depth: 24-bit container using about 16 bits. Only about 16 of the 24 declared bits carry audio.",
    )
    .unwrap();
    app.wait_for("id:inspector-fidelity-tooltip").unwrap();
    assert_eq!(
        node_text(&app, "id:inspector-fidelity-tooltip"),
        "Possible inflated bit depth: 24-bit container using about 16 bits. Only about 16 of the 24 declared bits carry audio.\nRule: declared bits above 16-bit and effective bits at or below 16-bit. Measured: 24-bit declared, 16-bit effective."
    );
}

#[test]
fn silent_row_keeps_format_and_integrity_and_drops_numeric_rows() {
    let mut app = start_probe();
    app.press("id:probe-select-scanned").unwrap();
    app.press("id:probe-row-silent").unwrap();
    app.wait_for("id:inspector-fidelity").unwrap();

    assert_eq!(
        row_count(&app),
        3,
        "Format and Integrity plus the Flags row"
    );
    wait_label(&mut app, 0, "Format");
    wait_value(
        &mut app,
        0,
        "FLAC \u{b7} 16-bit \u{b7} 44.1 kHz \u{b7} stereo",
    );
    wait_label(&mut app, 1, "Integrity");
    wait_value(&mut app, 1, "No checksum");
    wait_label(&mut app, 2, "Flags");
    wait_value(&mut app, 2, "None");
    for absent in ["Volume", "Peak level", "Highest audible frequency"] {
        assert!(!has_label(&app, absent), "silent row omits {absent}");
    }
}

#[test]
fn failed_row_shows_could_not_analyze_with_the_stored_error_in_a_tooltip() {
    let mut app = start_probe();
    app.press("id:probe-select-scanned").unwrap();
    app.press("id:probe-row-failed").unwrap();
    app.wait_for("id:inspector-fidelity").unwrap();

    assert_eq!(
        row_count(&app),
        1,
        "the Status row carries the Flags wording; a second row would say it twice"
    );
    wait_label(&mut app, 0, "Status");
    wait_value(&mut app, 0, "Could not analyze");
    for absent in [
        "Format",
        "Volume",
        "Peak level",
        "Highest audible frequency",
        "Integrity",
        "Flags",
    ] {
        assert!(!has_label(&app, absent), "failed row omits {absent}");
    }

    app.wait_for_gone("id:inspector-fidelity-tooltip", Duration::from_millis(500))
        .expect("the error tooltip waits for the pointer");
    app.hover("id:inspector-fidelity-row >> nth=0 >> text:Could not analyze")
        .unwrap();
    app.wait_for("id:inspector-fidelity-tooltip >> text:decode failed: unsupported header")
        .expect("the tooltip carries the stored error");
}

#[test]
fn album_artist_and_genre_readouts_carry_no_fidelity_section() {
    let mut app = start_probe();

    app.press("id:probe-select-album").unwrap();
    app.wait_for("id:inspector >> text:ALBUM").unwrap();
    assert_eq!(
        app.screen().count("id:inspector-fidelity").unwrap(),
        0,
        "album readout has no Fidelity section"
    );

    app.press("id:probe-select-artist").unwrap();
    app.wait_for("id:inspector >> text:ARTIST").unwrap();
    assert_eq!(
        app.screen().count("id:inspector-fidelity").unwrap(),
        0,
        "artist readout has no Fidelity section"
    );

    app.press("id:probe-select-genre").unwrap();
    app.wait_for("id:inspector >> text:GENRE").unwrap();
    assert_eq!(
        app.screen().count("id:inspector-fidelity").unwrap(),
        0,
        "genre readout has no Fidelity section"
    );
}

#[test]
fn moving_the_fidelity_revision_repaints_the_section() {
    let mut app = start_probe();
    app.press("id:probe-select-scanned").unwrap();
    app.wait_for("id:inspector-fidelity").unwrap();
    wait_value(&mut app, 0, "44.1 kHz \u{b7} stereo \u{b7} not analyzed");

    app.press("id:probe-row-ready-lossless").unwrap();
    wait_value(
        &mut app,
        0,
        "FLAC \u{b7} 24-bit \u{b7} 96 kHz \u{b7} stereo",
    );
    wait_value(&mut app, 1, "-14.2 LUFS");

    app.press("id:probe-row-silent").unwrap();
    wait_value(
        &mut app,
        0,
        "FLAC \u{b7} 16-bit \u{b7} 44.1 kHz \u{b7} stereo",
    );
    wait_label(&mut app, 1, "Integrity");
    wait_value(&mut app, 1, "No checksum");
    assert_eq!(
        row_count(&app),
        3,
        "the repaint replaces the Ready rows with the Silent shape plus Flags"
    );
    wait_label(&mut app, 2, "Flags");
    wait_value(&mut app, 2, "None");
}

#[test]
fn placeholder_reads_select_track_and_carries_the_start_pass_action() {
    let mut app = start_probe();
    app.wait_for("id:inspector-placeholder").unwrap();
    assert_eq!(
        crate::text_of(&app, "id:inspector-placeholder"),
        "Select track"
    );
    app.wait_for("id:inspector-placeholder-start").unwrap();
    app.press("id:inspector-placeholder-start").unwrap();
}
