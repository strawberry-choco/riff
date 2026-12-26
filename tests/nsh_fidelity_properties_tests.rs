//! Properties' Fidelity Passport readout: the `FIDELITY` section between
//! `TAGS` and `DETAILS` on a Track readout, driven through the real shell
//! headless. Covers unanalyzed, Ready (lossless and lossy), Silent, Failed
//! and Mismatch rows, the absence on Album/Artist/Genre readouts, and the
//! repaint when the fidelity revision moves.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::unbounded;
use nsh_base::button;
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use riff_backend::app::StubThumbnailCache;
use riff_backend::app::events::BackendEvents;
use riff_backend::app::preferences::Preferences;
use riff_backend::app::state::{BrowserSelection, LibrarySession, PlaybackSession};
use riff_backend::app::store::{
    AudioCodec, FidelityFacts, FidelityStatus, IntegrityOutcome, LibraryCounts, StoreChanged,
    TrackFidelity,
};
use riff_backend::app::transport::ChannelTransport;
use riff_backend::app::views::SessionViews;
use riff_backend::composition::AppRuntime;
use riff_backend::domain::{
    Album, Artist, GenreCount, PlaybackCommand, Track, TrackId, TrackMetadata,
};
use riff_gui_nsh::bridge::{UiModel, install};
use riff_library::app::fidelity::FIDELITY_ANALYSIS_VERSION;

use crate::MutexExt;
use crate::mocks::{
    FakeTagEdits, MockLibraryMutationStore, MockLibraryQueryStore, MockPlaylistStore, MockScans,
    MockSettingsStore, RecordingCovers, RecordingFingerprints, RecordingPasses,
};
use crate::nsh_bridge_tests::spawn_command_applier;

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

fn facts(
    codec: AudioCodec,
    sample_rate: u32,
    channels: u16,
    bit_depth: Option<u16>,
    bitrate_bps: Option<u64>,
    integrity: IntegrityOutcome,
) -> FidelityFacts {
    FidelityFacts {
        codec,
        sample_rate,
        channels,
        bit_depth,
        bitrate_bps,
        loudness_lufs: None,
        true_peak_dbtp: None,
        sample_peak_dbfs: None,
        loudness_range_lu: None,
        plr_lu: None,
        clipped_samples: 0,
        clipped_runs: 0,
        bandwidth_hz: None,
        edge_db_per_octave: None,
        dead_zone_share: None,
        effective_bit_depth: None,
        expected_frames: None,
        decoded_frames: 0,
        integrity,
    }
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
    }
}

/// Each seeded row is newer than every row seeded before it, so a row written
/// after a targeted submission carries a timestamp newer than its baseline.
fn next_computed_at() -> i64 {
    static NEXT: AtomicI64 = AtomicI64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn ready_lossless(id: &TrackId) -> TrackFidelity {
    let mut facts = facts(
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
    let mut facts = facts(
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
        Some(facts(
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
        Some(facts(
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
/// row reads `2 flags` with both sentences in its tooltip.
fn ready_clipped_mismatch(id: &TrackId) -> TrackFidelity {
    let mut facts = facts(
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
    let (_change_tx, change_rx) = unbounded::<StoreChanged>();
    backend_events
        .lock_or_recover()
        .subscribe_to_backend_changes(change_rx);
    let (_notice_tx, notice_rx) = unbounded::<String>();
    backend_events
        .lock_or_recover()
        .subscribe_playback_notices(notice_rx);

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
        relocations: Box::new(crate::mocks::MockRelocations::default()),
        session_views: views,
        tag_edits: Box::new(FakeTagEdits::new()),
        passes: Box::new(RecordingPasses::default()),
        fingerprints: Box::new(RecordingFingerprints::default()),
        fidelity: Arc::new(crate::mocks::RecordingFidelity::default()),
        fidelity_inspect: Arc::new(crate::mocks::NoopFidelityInspect),
        covers: Box::new(RecordingCovers::new()),
        thumbnail_cache: Arc::new(StubThumbnailCache),
        volume_observer: Arc::new(riff_library::test_support::FakeVolumeObserver::default()),
    };

    let model = stored(UiModel::new(runtime, None));
    install(model);
    let state = model.with(|m| m.signals());

    let scanned_id = scanned.id.clone();
    let unscanned_id = unscanned.id.clone();
    let row_id = scanned.id.clone();

    view()
        .flex_1()
        .flex_col()
        .child(riff_gui_nsh::shell::install(model))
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
    state: riff_gui_nsh::bridge::state::UiState,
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
    let mut config = EngineConfig::new(nsh_testing::windowed_root::<FidelityProbeApp>());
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
    for absent in ["Loudness", "Dynamics", "Bandwidth", "Integrity", "Flags"] {
        assert!(
            !has_label(&app, absent),
            "{absent} is absent when unanalyzed"
        );
    }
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
    wait_label(&mut app, 1, "Loudness");
    wait_value(&mut app, 1, "-14.2 LUFS \u{b7} -0.4 dBTP");
    wait_label(&mut app, 2, "Dynamics");
    wait_value(&mut app, 2, "LRA 6.1 LU \u{b7} PLR 13.8 LU");
    wait_label(&mut app, 3, "Bandwidth");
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
    wait_value(
        &mut app,
        0,
        "MP3 \u{b7} 192 kbps \u{b7} 44.1 kHz \u{b7} stereo",
    );
    wait_value(&mut app, 1, "-9.5 LUFS \u{b7} Not measured");
    wait_value(&mut app, 2, "LRA 4.2 LU \u{b7} Not measured");
    wait_value(&mut app, 3, "Not measured");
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
}

#[test]
fn multiple_findings_read_two_flags_with_every_sentence_in_the_tooltip() {
    let mut app = start_probe();
    app.press("id:probe-select-scanned").unwrap();
    app.press("id:probe-row-clipped-mismatch").unwrap();
    app.wait_for("id:inspector-fidelity").unwrap();

    assert_eq!(row_count(&app), 6);
    wait_label(&mut app, 5, "Flags");
    wait_value(&mut app, 5, "2 flags");

    app.hover("id:inspector-fidelity-row >> nth=5 >> text:2 flags")
        .unwrap();
    app.wait_for("id:inspector-fidelity-tooltip").unwrap();
    assert_eq!(
        node_text(&app, "id:inspector-fidelity-tooltip"),
        "Clipped: 12 samples in 2 runs.\nFLAC checksum mismatch. The audio does not match the checksum the encoder wrote."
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
    for absent in ["Loudness", "Dynamics", "Bandwidth"] {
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
        "Loudness",
        "Dynamics",
        "Bandwidth",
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
    wait_value(&mut app, 1, "-14.2 LUFS \u{b7} -0.4 dBTP");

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
